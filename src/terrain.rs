//! Рельеф: высоты, текстура из снимков с подсветкой склонов и треугольная сетка.

use glam::Vec3;
use rayon::prelude::*;

use crate::tiles::{Area, Store, project};

const TILE: usize = 256;
/// Клеток сетки в одном куске: куски целиком отбрасываются, если не видны.
const CHUNK: usize = 64;

/// Уровень текстуры. Пиксели построчно, RGB.
pub struct Mip {
    pub size: usize,
    pub pixels: Vec<[u8; 3]>,
}

/// Кусок сетки: вершины `(cols × rows)` построчно и их координаты в текстуре (0..1).
pub struct Chunk {
    pub cols: usize,
    pub positions: Vec<Vec3>,
    pub uvs: Vec<[f32; 2]>,
    pub min: Vec3,
    pub max: Vec3,
}

pub struct Terrain {
    area: Area,
    /// Сторона сетки высот в отсчётах.
    pub size: usize,
    heights: Vec<f32>,
    /// Метров в одном отсчёте.
    pub metres_per_sample: f32,
    base: f32,
    exaggeration: f32,
    pub mips: Vec<Mip>,
    pub chunks: Vec<Chunk>,
}

/// Высота из цвета плитки формата Terrarium.
fn elevation(rgb: [u8; 3]) -> f32 {
    f32::from(rgb[0]) * 256.0 + f32::from(rgb[1]) + f32::from(rgb[2]) / 256.0 - 32768.0
}

fn read_tile(file: &std::path::Path) -> Result<image::RgbImage, String> {
    let broken = |e: image::ImageError| {
        // битая плитка из кэша скачается заново при следующем запуске
        let _ = std::fs::remove_file(file);
        format!("broken map tile {}: {e}", file.display())
    };
    let tile = image::open(file).map_err(broken)?.to_rgb8();
    if tile.dimensions() != (TILE as u32, TILE as u32) {
        return Err(format!("unexpected size of {}", file.display()));
    }
    Ok(tile)
}

/// Склеивает квадрат из `count × count` плиток. Плитки за полюсами остаются чёрными.
fn mosaic(zoom: u32, left: i64, top: i64, count: i64, path: impl Fn(i64, i64) -> std::path::PathBuf + Sync) -> Result<Vec<[u8; 3]>, String> {
    let side = count as usize * TILE;
    let mut pixels = vec![[0u8; 3]; side * side];
    pixels
        .par_chunks_mut(side * TILE)
        .enumerate()
        .try_for_each(|(row, strip)| {
            let y = top + row as i64;
            if !(0..1 << zoom).contains(&y) {
                return Ok(());
            }
            for column in 0..count as usize {
                let tile = read_tile(&path(left + column as i64, y))?;
                for (line, source) in tile.as_raw().chunks_exact(TILE * 3).enumerate() {
                    let from = line * side + column * TILE;
                    for (to, rgb) in strip[from..from + TILE].iter_mut().zip(source.chunks_exact(3)) {
                        *to = [rgb[0], rgb[1], rgb[2]];
                    }
                }
            }
            Ok::<(), String>(())
        })?;
    Ok(pixels)
}

fn hash(x: usize, y: usize) -> f32 {
    let h = (x as u32).wrapping_mul(374_761_393).wrapping_add((y as u32).wrapping_mul(668_265_263));
    let h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    ((h ^ (h >> 16)) & 1023) as f32 / 1023.0
}

/// Плавный шум: мелкая фактура, чтобы вблизи снимок не выглядел мылом.
fn noise(x: f32, y: f32) -> f32 {
    let (i, j) = (x as usize, y as usize);
    let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
    let (u, v) = (smooth(x - i as f32), smooth(y - j as f32));
    let low = hash(i, j) * (1.0 - u) + hash(i + 1, j) * u;
    let high = hash(i, j + 1) * (1.0 - u) + hash(i + 1, j + 1) * u;
    low * (1.0 - v) + high * v
}

fn halve(mip: &Mip) -> Mip {
    let size = mip.size / 2;
    let mut pixels = vec![[0u8; 3]; size * size];
    pixels.par_chunks_mut(size).enumerate().for_each(|(y, row)| {
        for (x, out) in row.iter_mut().enumerate() {
            let at = |dx, dy| mip.pixels[(y * 2 + dy) * mip.size + x * 2 + dx];
            let four = [at(0, 0), at(1, 0), at(0, 1), at(1, 1)];
            for c in 0..3 {
                out[c] = (four.iter().map(|p| u16::from(p[c])).sum::<u16>() / 4) as u8;
            }
        }
    });
    Mip { size, pixels }
}

impl Terrain {
    /// Собирает рельеф из плиток, уже лежащих в кэше.
    pub fn load(store: &Store, area: Area, exaggeration: f32) -> Result<Self, String> {
        let dem = mosaic(area.zoom, area.left, area.top, area.count, |x, y| store.dem(area.zoom, x, y))?;
        let zoom = area.zoom + 1;
        let imagery = mosaic(zoom, area.left * 2, area.top * 2, area.count * 2, |x, y| store.imagery(zoom, x, y))?;
        let size = area.count as usize * TILE;
        // дно океана не нужно: ниже берегов Мёртвого моря всё считаем ровным
        let heights = dem.iter().map(|&p| elevation(p).max(-430.0)).collect();
        Ok(Self::build(area, size, heights, imagery, exaggeration))
    }

    /// Строит подсвеченную текстуру и сетку. `texture` вдвое подробнее высот.
    pub fn build(area: Area, size: usize, heights: Vec<f32>, mut texture: Vec<[u8; 3]>, exaggeration: f32) -> Self {
        let middle = area.top as f64 + area.count as f64 / 2.0;
        let n = f64::from(1u32 << area.zoom);
        let latitude = (std::f64::consts::PI * (1.0 - 2.0 * middle / n)).sinh().atan();
        let metres_per_sample = (40_075_016.686 * latitude.cos() / (TILE as f64 * n)) as f32;
        let metres_per_sample = metres_per_sample * (area.count as usize * TILE) as f32 / size as f32;
        let base = heights.iter().copied().fold(f32::MAX, f32::min);
        let mut terrain = Self {
            area,
            size,
            heights,
            metres_per_sample,
            base,
            exaggeration,
            mips: Vec::new(),
            chunks: Vec::new(),
        };
        terrain.shade(&mut texture);
        let mut mips = vec![Mip { size: size * 2, pixels: texture }];
        while mips[mips.len() - 1].size > 64 {
            mips.push(halve(&mips[mips.len() - 1]));
        }
        terrain.mips = mips;
        terrain.chunks = terrain.mesh();
        terrain
    }

    /// Подсветка склонов, лёгкая коррекция цвета и фактура прямо в текстуре.
    fn shade(&self, texture: &mut [[u8; 3]]) {
        let sun = Vec3::new(-0.6, 0.65, -0.45).normalize();
        let size = self.size;
        let light: Vec<f32> = (0..size * size)
            .into_par_iter()
            .map(|i| {
                let (x, y) = ((i % size) as f32, (i / size) as f32);
                let dx = self.height(x + 1.0, y) - self.height(x - 1.0, y);
                let dz = self.height(x, y + 1.0) - self.height(x, y - 1.0);
                let normal = Vec3::new(-dx, 2.0 * self.metres_per_sample, -dz).normalize();
                0.55 + 0.72 * normal.dot(sun).max(0.0)
            })
            .collect();
        texture.par_chunks_mut(size * 2).enumerate().for_each(|(y, row)| {
            for (x, pixel) in row.iter_mut().enumerate() {
                let grain = 1.0 + 0.14 * (noise(x as f32 / 3.0, y as f32 / 3.0) - 0.5);
                let k = light[(y / 2) * size + x / 2] * grain;
                for c in pixel {
                    let v = (f32::from(*c) / 255.0 - 0.5) * 1.08 + 0.53;
                    *c = (v * k * 255.0).clamp(0.0, 255.0) as u8;
                }
            }
        });
    }

    fn mesh(&self) -> Vec<Chunk> {
        let step = (self.size / 1600).max(1);
        let vertices = (self.size - 1) / step + 1;
        let cells = vertices - 1;
        let starts: Vec<(usize, usize)> = (0..cells)
            .step_by(CHUNK)
            .flat_map(|j| (0..cells).step_by(CHUNK).map(move |i| (i, j)))
            .collect();
        starts
            .into_par_iter()
            .map(|(i0, j0)| {
                let cols = CHUNK.min(cells - i0) + 1;
                let rows = CHUNK.min(cells - j0) + 1;
                let mut positions = Vec::with_capacity(cols * rows);
                let mut uvs = Vec::with_capacity(cols * rows);
                let (mut min, mut max) = (Vec3::MAX, Vec3::MIN);
                for j in j0..j0 + rows {
                    for i in i0..i0 + cols {
                        let (x, y) = ((i * step) as f32, (j * step) as f32);
                        let p = self.world(x, y, 0.0);
                        min = min.min(p);
                        max = max.max(p);
                        positions.push(p);
                        uvs.push([x / self.size as f32, y / self.size as f32]);
                    }
                }
                Chunk { cols, positions, uvs, min, max }
            })
            .collect()
    }

    /// Координаты точки на сетке высот (в отсчётах).
    pub fn sample_of(&self, lat: f64, lon: f64) -> (f32, f32) {
        let (x, y) = project(lat, lon, self.area.zoom);
        let per_tile = self.size as f64 / self.area.count as f64;
        (((x - self.area.left as f64) * per_tile) as f32, ((y - self.area.top as f64) * per_tile) as f32)
    }

    /// Настоящая высота над уровнем моря, метры.
    pub fn elevation_at(&self, x: f32, y: f32) -> f32 {
        let last = (self.size - 2) as f32;
        let (x, y) = (x.clamp(0.0, last), y.clamp(0.0, last));
        let (i, j) = (x as usize, y as usize);
        let (fx, fy) = (x - i as f32, y - j as f32);
        let at = |di, dj| self.heights[(j + dj) * self.size + i + di];
        let low = at(0, 0) * (1.0 - fx) + at(1, 0) * fx;
        let high = at(0, 1) * (1.0 - fx) + at(1, 1) * fx;
        low * (1.0 - fy) + high * fy
    }

    /// Высота в сцене: от самой низкой точки, с подъёмом гор.
    pub fn height(&self, x: f32, y: f32) -> f32 {
        (self.elevation_at(x, y) - self.base) * self.exaggeration
    }

    /// Точка сцены: x на восток, y вверх, z на юг, начало в середине карты.
    pub fn world(&self, x: f32, y: f32, lift: f32) -> Vec3 {
        let half = self.size as f32 / 2.0;
        let m = self.metres_per_sample;
        Vec3::new((x - half) * m, self.height(x, y) + lift, (y - half) * m)
    }

    /// Высота земли под точкой сцены.
    pub fn ground(&self, p: Vec3) -> f32 {
        let half = self.size as f32 / 2.0;
        self.height(p.x / self.metres_per_sample + half, p.z / self.metres_per_sample + half)
    }

    /// Ширина всей карты, метры.
    pub fn width(&self) -> f32 {
        self.size as f32 * self.metres_per_sample
    }
}

/// Маленький искусственный рельеф для проверок: конус посреди равнины.
#[cfg(test)]
pub fn cone() -> Terrain {
    let size = 256usize;
    let heights = (0..size * size)
        .map(|i| {
            let (x, y) = ((i % size) as f32 - 128.0, (i / size) as f32 - 128.0);
            (1000.0 - x.hypot(y) * 12.0).max(100.0)
        })
        .collect();
    let area = Area { zoom: 14, left: 8813, top: 5796, count: 1 };
    Terrain::build(area, size, heights, vec![[90, 130, 70]; size * size * 4], 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_terrarium_colours() {
        assert_eq!(elevation([128, 0, 0]), 0.0);
        assert_eq!(elevation([134, 29, 128]), 1565.5);
    }

    #[test]
    fn cone_has_a_summit_in_the_middle() {
        let t = cone();
        assert_eq!(t.elevation_at(128.0, 128.0), 1000.0);
        assert_eq!(t.world(128.0, 128.0, 5.0), Vec3::new(0.0, 905.0, 0.0));
        assert_eq!(t.ground(Vec3::ZERO), 900.0);
        assert_eq!(t.chunks.len(), 16);
    }
}
