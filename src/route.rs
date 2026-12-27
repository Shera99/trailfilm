//! Маршрут на рельефе: расстояние, высота, набор и положение в любой точке пути.

use glam::{Vec2, Vec3};

use crate::gpx::{self, Point};
use crate::terrain::Terrain;

#[derive(Debug, Clone, Copy)]
struct Step {
    /// Положение на сетке высот.
    at: Vec2,
    /// Пройдено метров от старта.
    distance: f64,
    elevation: f64,
    /// Набрано высоты к этому месту, метры.
    gain: f64,
    starts_segment: bool,
}

/// Состояние в точке пути.
#[derive(Debug, Clone, Copy)]
pub struct Position {
    pub at: Vec2,
    pub elevation: f64,
    pub gain: f64,
}

pub struct Route {
    steps: Vec<Step>,
    /// Угол рамки с наименьшими координатами и противоположный.
    pub low: Vec2,
    pub high: Vec2,
}

/// Размах маршрута в метрах: большая сторона его рамки.
pub fn extent(points: &[Point]) -> f64 {
    let (mut south, mut north, mut west, mut east) = (90.0f64, -90.0f64, 180.0f64, -180.0f64);
    for p in points {
        south = south.min(p.lat);
        north = north.max(p.lat);
        west = west.min(p.lon);
        east = east.max(p.lon);
    }
    let corner = |lat, lon| Point { lat, lon, ele: None, starts_segment: false };
    let middle = (south + north) / 2.0;
    gpx::distance(&corner(south, west), &corner(north, west))
        .max(gpx::distance(&corner(middle, west), &corner(middle, east)))
}

impl Route {
    pub fn new(points: &[Point], terrain: &Terrain) -> Self {
        // без высот в файле берём их из рельефа, а он шумнее GPS — порог выше
        let from_file = points.iter().all(|p| p.ele.is_some());
        let noise = if from_file { 3.0 } else { 8.0 };
        let mut steps: Vec<Step> = Vec::with_capacity(points.len());
        let mut anchor = 0.0;
        for (i, p) in points.iter().enumerate() {
            let (x, y) = terrain.sample_of(p.lat, p.lon);
            let elevation = if from_file {
                p.ele.unwrap_or_default()
            } else {
                f64::from(terrain.elevation_at(x, y))
            };
            let (mut distance, mut gain) = (0.0, 0.0);
            if let Some(last) = steps.last() {
                distance = last.distance;
                gain = last.gain;
                if !p.starts_segment {
                    distance += gpx::distance(&points[i - 1], p);
                }
            }
            if i == 0 || p.starts_segment || elevation < anchor - noise {
                anchor = elevation;
            } else if elevation > anchor + noise {
                gain += elevation - anchor;
                anchor = elevation;
            }
            steps.push(Step { at: Vec2::new(x, y), distance, elevation, gain, starts_segment: p.starts_segment });
        }
        let low = steps.iter().fold(Vec2::MAX, |a, s| a.min(s.at));
        let high = steps.iter().fold(Vec2::MIN, |a, s| a.max(s.at));
        Self { steps, low, high }
    }

    pub fn length(&self) -> f64 {
        self.steps.last().map_or(0.0, |s| s.distance)
    }

    pub fn gain(&self) -> f64 {
        self.steps.last().map_or(0.0, |s| s.gain)
    }

    pub fn highest(&self) -> f64 {
        self.steps.iter().map(|s| s.elevation).fold(f64::MIN, f64::max)
    }

    pub fn middle(&self) -> Vec2 {
        (self.low + self.high) / 2.0
    }

    /// Где мы, пройдя `distance` метров.
    pub fn position(&self, distance: f64) -> Position {
        let distance = distance.clamp(0.0, self.length());
        let next = self
            .steps
            .partition_point(|s| s.distance < distance)
            .clamp(1, self.steps.len() - 1);
        let (a, b) = (self.steps[next - 1], self.steps[next]);
        let t = ((distance - a.distance) / (b.distance - a.distance).max(1e-6)).clamp(0.0, 1.0);
        Position {
            at: a.at.lerp(b.at, t as f32),
            elevation: a.elevation + (b.elevation - a.elevation) * t,
            gain: a.gain + (b.gain - a.gain) * t,
        }
    }

    /// Точки линии на рельефе до расстояния `until`; `None` — разрыв.
    /// Длинные отрезки дробятся, чтобы линия лежала на склонах.
    pub fn line(&self, terrain: &Terrain, until: f64, lift: f32) -> Vec<Option<Vec3>> {
        let spacing = 1.5f32;
        let mut out = Vec::with_capacity(self.steps.len() * 2);
        let mut last: Option<Vec2> = None;
        let push = |at: Vec2, out: &mut Vec<Option<Vec3>>| out.push(Some(terrain.world(at.x, at.y, lift)));
        for step in &self.steps {
            if step.distance > until {
                break;
            }
            if step.starts_segment {
                out.push(None);
                push(step.at, &mut out);
                last = Some(step.at);
                continue;
            }
            let from = last.unwrap_or(step.at);
            let length = from.distance(step.at);
            if length < spacing {
                continue; // частые точки GPS линию только утяжеляют
            }
            let pieces = (length / spacing).ceil() as usize;
            for k in 1..=pieces {
                push(from.lerp(step.at, k as f32 / pieces as f32), &mut out);
            }
            last = Some(step.at);
        }
        if until > 0.0 {
            push(self.position(until).at, &mut out);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain::cone;

    fn point(lat: f64, ele: Option<f64>, starts_segment: bool) -> Point {
        Point { lat, lon: 13.6600, ele, starts_segment }
    }

    #[test]
    fn counts_distance_and_gain_without_gps_noise() {
        let points = [
            point(46.4300, Some(100.0), true),
            point(46.4310, Some(102.0), false),
            point(46.4320, Some(200.0), false),
            point(46.4330, Some(199.0), false),
            point(46.4340, Some(150.0), false),
        ];
        let route = Route::new(&points, &cone());
        assert!((route.length() - 444.8).abs() < 2.0, "{}", route.length());
        assert_eq!(route.gain(), 100.0);
        assert_eq!(route.highest(), 200.0);
        assert_eq!(route.position(route.length()).elevation, 150.0);
        assert_eq!(route.position(-5.0).elevation, 100.0);
    }

    #[test]
    fn gap_between_segments_is_not_walked() {
        let points = [
            point(46.4300, None, true),
            point(46.4310, None, false),
            point(46.4400, None, true),
            point(46.4410, None, false),
        ];
        let terrain = cone();
        let route = Route::new(&points, &terrain);
        assert!((route.length() - 222.4).abs() < 1.0, "{}", route.length());
        let line = route.line(&terrain, route.length(), 5.0);
        assert_eq!(line.iter().filter(|p| p.is_none()).count(), 2);
        assert!(route.highest() >= 100.0, "высота берётся из рельефа");
    }
}
