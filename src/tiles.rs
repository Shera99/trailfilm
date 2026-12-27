//! Выбор плиток карты, их загрузка и кэш на диске.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rayon::prelude::*;

use crate::gpx::Point;

const DEM: &str = "https://s3.amazonaws.com/elevation-tiles-prod/terrarium";
// только слой 2016 года: более новые годы EOX запрещают использовать коммерчески
const IMAGERY: &str = "https://tiles.maps.eox.at/wmts/1.0.0/s2cloudless_3857/default/g";
const AGENT: &str = concat!("trailfilm/", env!("CARGO_PKG_VERSION"));

/// Квадрат плиток рельефа. Снимки берутся на ступень подробнее.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Area {
    pub zoom: u32,
    pub left: i64,
    pub top: i64,
    pub count: i64,
}

/// Дробные координаты плитки Меркатора.
pub fn project(lat: f64, lon: f64, zoom: u32) -> (f64, f64) {
    let n = f64::from(1u32 << zoom);
    let x = (lon + 180.0) / 360.0 * n;
    let y = (1.0 - lat.to_radians().tan().asinh() / std::f64::consts::PI) / 2.0 * n;
    (x, y)
}

/// Подбирает масштаб так, чтобы вокруг маршрута оставались окрестности.
pub fn area(points: &[Point]) -> Result<Area, String> {
    let fold = |f: fn(f64, f64) -> f64, start: f64, get: fn(&Point) -> f64| {
        points.iter().map(get).fold(start, f)
    };
    let north = fold(f64::max, -90.0, |p| p.lat);
    let south = fold(f64::min, 90.0, |p| p.lat);
    let east = fold(f64::max, -180.0, |p| p.lon);
    let west = fold(f64::min, 180.0, |p| p.lon);
    let mut zoom = 14;
    loop {
        let (x0, y0) = project(north, west, zoom);
        let (x1, y1) = project(south, east, zoom);
        let span = (x1 - x0).max(y1 - y0);
        if span <= 5.6 {
            let count = ((span * 2.3).ceil() as i64).max(8);
            return Ok(Area {
                zoom,
                left: ((x0 + x1) / 2.0 - count as f64 / 2.0).round() as i64,
                top: ((y0 + y1) / 2.0 - count as f64 / 2.0).round() as i64,
                count,
            });
        }
        if zoom == 6 {
            return Err("the route is too long: more than a few thousand kilometres across".into());
        }
        zoom -= 1;
    }
}

/// Папка кэша по обычаям системы.
pub fn default_cache() -> PathBuf {
    let var = |name| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|h| h.join("Library/Caches"))
    } else {
        var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|h| h.join(".cache")))
    };
    base.unwrap_or_else(std::env::temp_dir).join("trailfilm")
}

/// Загрузчик плиток. С `offline` берёт только то, что уже в кэше.
pub struct Store {
    cache: PathBuf,
    offline: bool,
    http: ureq::Agent,
}

/// Одна плитка: где взять и куда положить.
struct Job {
    url: String,
    file: PathBuf,
}

impl Store {
    pub fn new(cache: PathBuf, offline: bool) -> Self {
        let http = ureq::Agent::config_builder()
            .user_agent(AGENT)
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .into();
        Self { cache, offline, http }
    }

    /// Файл плитки высот. За краем карты по долготе номера заворачиваются.
    pub fn dem(&self, zoom: u32, x: i64, y: i64) -> PathBuf {
        let x = x.rem_euclid(1 << zoom);
        self.cache.join(format!("dem/{zoom}/{x}/{y}.png"))
    }

    /// Файл плитки снимка.
    pub fn imagery(&self, zoom: u32, x: i64, y: i64) -> PathBuf {
        let x = x.rem_euclid(1 << zoom);
        self.cache.join(format!("s2-2016/{zoom}/{x}/{y}.jpg"))
    }

    fn jobs(&self, area: Area) -> Vec<Job> {
        let mut jobs = Vec::new();
        for (x, y) in square(area.left, area.top, area.count) {
            if (0..1 << area.zoom).contains(&y) {
                let wrapped = x.rem_euclid(1 << area.zoom);
                jobs.push(Job {
                    url: format!("{DEM}/{}/{wrapped}/{y}.png", area.zoom),
                    file: self.dem(area.zoom, x, y),
                });
            }
        }
        let zoom = area.zoom + 1;
        for (x, y) in square(area.left * 2, area.top * 2, area.count * 2) {
            if (0..1 << zoom).contains(&y) {
                let wrapped = x.rem_euclid(1 << zoom);
                jobs.push(Job {
                    // у EOX в адресе сначала строка, потом столбец
                    url: format!("{IMAGERY}/{zoom}/{y}/{wrapped}.jpg"),
                    file: self.imagery(zoom, x, y),
                });
            }
        }
        jobs
    }

    /// Докачивает недостающие плитки и возвращает их число.
    pub fn fetch(&self, area: Area) -> Result<usize, String> {
        let missing: Vec<Job> = self.jobs(area).into_iter().filter(|j| !j.file.is_file()).collect();
        if missing.is_empty() {
            return Ok(0);
        }
        if self.offline {
            return Err(format!("{} map tiles are not in the cache; run without --offline", missing.len()));
        }
        eprintln!("downloading {} map tiles…", missing.len());
        // немного потоков, чтобы не нагружать бесплатные серверы
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(6)
            .build()
            .map_err(|e| e.to_string())?;
        pool.install(|| missing.par_iter().try_for_each(|job| self.download(job)))?;
        Ok(missing.len())
    }

    fn download(&self, job: &Job) -> Result<(), String> {
        let mut wait = Duration::from_millis(500);
        let mut attempt = 0;
        let bytes = loop {
            attempt += 1;
            let result = self.http.get(&job.url).call().and_then(|mut response| {
                response.body_mut().with_config().limit(4_000_000).read_to_vec()
            });
            match result {
                Ok(bytes) if image::guess_format(&bytes).is_ok() => break bytes,
                Ok(_) if attempt >= 4 => return Err(format!("{}: the server did not send an image", job.url)),
                Err(e) if attempt >= 4 => return Err(format!("{}: {e}", job.url)),
                _ => std::thread::sleep(wait),
            }
            wait *= 3;
        };
        write_atomically(&job.file, &bytes).map_err(|e| format!("cannot write {}: {e}", job.file.display()))
    }
}

/// Запись через временный файл: прерванная загрузка не оставит обрезанную плитку.
fn write_atomically(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let part = file.with_extension(format!("part{}", std::process::id()));
    std::fs::write(&part, bytes)?;
    std::fs::rename(&part, file)
}

fn square(left: i64, top: i64, count: i64) -> impl Iterator<Item = (i64, i64)> {
    (left..left + count).flat_map(move |x| (top..top + count).map(move |y| (x, y)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(lat: f64, lon: f64) -> Point {
        Point { lat, lon, ele: None, starts_segment: false }
    }

    #[test]
    fn short_walk_gets_the_finest_zoom() {
        let area = area(&[at(46.430, 13.739), at(46.436, 13.748)]).unwrap();
        assert_eq!((area.zoom, area.count), (14, 8));
    }

    #[test]
    fn long_route_gets_a_coarser_zoom_and_stays_bounded() {
        let area = area(&[at(45.77, 6.70), at(46.09, 7.12)]).unwrap();
        assert_eq!(area.zoom, 12);
        assert!((8..=13).contains(&area.count));
    }

    #[test]
    fn refuses_routes_around_the_world() {
        assert!(area(&[at(0.0, -170.0), at(0.0, 170.0)]).is_err());
    }

    #[test]
    fn offline_store_reports_missing_tiles() {
        let store = Store::new(std::env::temp_dir().join("trailfilm-none"), true);
        let err = store.fetch(Area { zoom: 9, left: 0, top: 0, count: 1 }).unwrap_err();
        assert!(err.contains("5 map tiles"), "{err}");
    }
}
