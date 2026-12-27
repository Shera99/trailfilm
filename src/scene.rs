//! Раскадровка: общий вид маршрута → спуск к старту → пролёт → отъезд.

use glam::{Vec2, Vec3};

use crate::render::{Camera, Renderer};
use crate::route::Route;
use crate::terrain::Terrain;

/// Секунды общего вида в начале.
const INTRO: f64 = 2.5;
/// Секунды спуска к старту.
const DIVE: f64 = 2.0;
/// Секунды отъезда и паузы в конце.
const PULL: f64 = 3.0;
const HOLD: f64 = 2.0;
/// Наклон камеры в полёте и на общем виде, радианы.
const PITCH_NEAR: f32 = 0.46;
const PITCH_WIDE: f32 = 0.88;
const ORANGE: [u8; 3] = [255, 92, 13];

/// Что показывать в подписи к кадру.
#[derive(Debug, Clone, Copy)]
pub enum Stats {
    /// Итоги всего маршрута.
    Total,
    /// Пройдено к этому моменту: метры, высота, набор.
    Now { distance: f64, elevation: f64, gain: f64 },
}

fn smooth(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Кратчайший поворот от угла `from` к углу `to`.
fn turn(from: f32, to: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    (to - from + PI).rem_euclid(TAU) - PI
}

/// Ведёт камеру по кадрам. Кадры надо брать по порядку: движение сглаживается.
pub struct Director<'a> {
    terrain: &'a Terrain,
    route: &'a Route,
    flight: f64,
    fps: u32,
    centre: Vec3,
    /// Дальность камеры в полёте и на общем виде, метры.
    near_distance: f32,
    far_distance: f32,
    extent: f32,
    heading: Option<f32>,
    raise: Option<f32>,
}

impl<'a> Director<'a> {
    /// `flight` — секунды самого пролёта, `aspect` — ширина кадра к высоте.
    pub fn new(terrain: &'a Terrain, route: &'a Route, flight: f64, fps: u32, aspect: f32) -> Self {
        let size = route.high - route.low;
        let extent = size.x.max(size.y) * terrain.metres_per_sample;
        let middle = route.middle();
        let mut director = Self {
            terrain,
            route,
            flight,
            fps,
            centre: terrain.world(middle.x, middle.y, 0.0),
            // снимки из космоса — 10 м на точку: ближе этого склоны превращаются в кашу
            near_distance: (extent * 0.45).clamp(3000.0, 9000.0),
            far_distance: 0.0,
            extent,
            heading: None,
            raise: None,
        };
        // у коротких прогулок общий вид всё равно отходит дальше, чтобы было видно гору
        director.far_distance = director.fit(aspect).max(director.near_distance * 1.4);
        director
    }

    pub fn duration(&self) -> f64 {
        INTRO + DIVE + self.flight + PULL + HOLD
    }

    pub fn frames(&self) -> u32 {
        (self.duration() * f64::from(self.fps)).round() as u32
    }

    /// Самая близкая дальность, с которой весь маршрут помещается между подписями.
    fn fit(&self, aspect: f32) -> f32 {
        let angle = self.outward(0.0);
        let line = self.route.line(self.terrain, self.route.length(), 0.0);
        let points: Vec<Vec3> = line.into_iter().flatten().collect();
        let fits = |distance: f32| {
            let camera = self.camera(self.centre, angle, distance, PITCH_WIDE, 0.0);
            points.iter().step_by((points.len() / 600).max(1)).all(|&p| {
                camera
                    .project(aspect, p)
                    .is_some_and(|(x, y)| x.abs() < 0.86 && (-0.6..0.66).contains(&y))
            })
        };
        let (mut low, mut high) = (500.0f32, 1000.0f32);
        while !fits(high) && high < self.terrain.width() * 8.0 {
            high *= 1.5;
        }
        for _ in 0..20 {
            let middle = (low + high) / 2.0;
            if fits(middle) { high = middle } else { low = middle }
        }
        high
    }

    fn camera(&self, target: Vec3, angle: f32, distance: f32, pitch: f32, raise: f32) -> Camera {
        let direction = Vec3::new(angle.sin() * pitch.cos(), pitch.sin(), angle.cos() * pitch.cos());
        let mut eye = target + direction * distance;
        eye.y += raise;
        Camera {
            eye,
            target,
            near: distance * 0.02,
            far: distance * 6.0 + self.terrain.width() * 2.0,
            fog_start: distance * 1.35,
            fog_end: distance * 3.2,
        }
    }

    /// Угол, с которого смотрим на участок пути: снаружи, к середине маршрута.
    /// Там, где путь проходит через середину, смотрим на него сбоку.
    fn outward(&self, done: f64) -> f32 {
        let length = self.route.length();
        let middle = self.route.middle();
        let mut out = Vec2::ZERO;
        for k in -10..=10 {
            out += self.route.position(done + length * 0.012 * f64::from(k)).at - middle;
        }
        out /= 21.0;
        let travel = self.route.position(done + length * 0.1).at - self.route.position(done - length * 0.1).at;
        let mut side = travel.perp().normalize_or(Vec2::Y);
        let previous = self.heading.map_or(Vec2::Y, |a| Vec2::new(a.sin(), a.cos()));
        if side.dot(previous) < 0.0 {
            side = -side;
        }
        let size = self.route.high - self.route.low;
        let weight = (size.x.max(size.y) * 0.2 - out.length()).max(0.0);
        let direction = out + side * weight;
        direction.x.atan2(direction.y)
    }

    /// Доля пройденного пути: ровный ход с мягким разгоном и остановкой.
    fn progress(&self, time: f64) -> f64 {
        let p = ((time - INTRO - DIVE) / self.flight).clamp(0.0, 1.0);
        p * 0.75 + smooth(p) * 0.25
    }

    /// Рисует кадр в момент `time` и говорит, что написать поверх.
    pub fn draw(&mut self, renderer: &mut Renderer, time: f64) -> Stats {
        let fly_start = INTRO + DIVE;
        let fly_end = fly_start + self.flight;
        let done = self.route.length() * self.progress(time);
        let wide = (1.0 - smooth((time - INTRO) / DIVE)).max(smooth((time - fly_end) / PULL)) as f32;
        let fps = self.fps as f32;

        // точка слежения усреднена по куску пути, чтобы камера не дёргалась
        let mut focus = Vec3::ZERO;
        for k in -10..=10 {
            let p = self.route.position(done + self.route.length() * 0.004 * f64::from(k)).at;
            focus += self.terrain.world(p.x, p.y, 0.0);
        }
        focus /= 21.0;

        let wanted = self.outward(done);
        let heading = match self.heading {
            None => wanted,
            // не быстрее 0,6 радиана в секунду
            Some(a) => a + (turn(a, wanted) * (1.2 / fps)).clamp(-0.6 / fps, 0.6 / fps),
        };
        self.heading = Some(heading);
        let angle = heading + (time - fly_start) as f32 * 0.012;
        let target = focus.lerp(self.centre, wide);
        let distance = self.near_distance * (self.far_distance / self.near_distance).powf(wide);
        let pitch = PITCH_NEAR + (PITCH_WIDE - PITCH_NEAR) * wide;

        // склон не должен заслонять ни середину кадра, ни метку
        let marker = self.route.position(done).at;
        let lift = (self.extent * 0.002).max(9.0);
        let head = self.terrain.world(marker.x, marker.y, lift);
        let eye = self.camera(target, angle, distance, pitch, 0.0).eye;
        let mut need = 0.0f32;
        for goal in [target, head.lerp(target, wide)] {
            for k in 0..76 {
                let k = k as f32 * 0.0125;
                let p = eye.lerp(goal, k);
                let floor = self.terrain.ground(p) + self.near_distance * 0.05 * (1.0 - k);
                need = need.max(((floor - p.y) / (1.0 - k)).min(self.near_distance * 0.9));
            }
        }
        let raise = match self.raise {
            None => need,
            Some(r) => r + (need - r) * ((if need > r { 3.6 } else { 0.9 }) / fps).min(1.0),
        };
        self.raise = Some(raise);
        let camera = self.camera(target, angle, distance, pitch, raise);

        renderer.terrain(self.terrain, &camera);
        // в начале виден весь маршрут, перед стартом он гаснет и рисуется заново
        let ghost = 1.0 - smooth((time - INTRO) / 1.2);
        let length = self.route.length();
        let thickness = 0.007;
        let line_lift = (self.extent * 0.0006).max(3.0);
        if ghost > 0.0 {
            let whole = self.route.line(self.terrain, length, line_lift);
            renderer.line(&camera, &whole, thickness, ORANGE, ghost as f32);
        }
        if done > 0.0 {
            let walked = self.route.line(self.terrain, done, line_lift);
            renderer.line(&camera, &walked, thickness, ORANGE, 1.0);
        }
        if time >= fly_start - 0.5 {
            renderer.marker(&camera, head, 0.018, [255, 255, 255]);
        }

        if time < INTRO + 1.0 || time > fly_end + 0.5 {
            Stats::Total
        } else {
            let now = self.route.position(done);
            Stats::Now { distance: done, elevation: now.elevation, gain: now.gain }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpx::Point;
    use crate::terrain::cone;

    #[test]
    fn starts_and_ends_with_totals_and_counts_up_in_flight() {
        let terrain = cone();
        let points: Vec<Point> = (0..40)
            .map(|i| {
                let a = i as f64 / 40.0 * std::f64::consts::TAU;
                Point {
                    lat: 46.4335 + 0.004 * a.sin(),
                    lon: 13.7 + 0.006 * a.cos(),
                    ele: None,
                    starts_segment: i == 0,
                }
            })
            .collect();
        let route = Route::new(&points, &terrain);
        let mut renderer = Renderer::new(54, 96);
        let mut director = Director::new(&terrain, &route, 5.0, 10, renderer.aspect());
        assert_eq!(director.frames(), 145);
        assert!(matches!(director.draw(&mut renderer, 0.0), Stats::Total));
        let Stats::Now { distance, .. } = director.draw(&mut renderer, 7.0) else {
            panic!("в полёте нужны текущие значения");
        };
        assert!(distance > 0.0 && distance < route.length());
        assert!(matches!(director.draw(&mut renderer, 14.4), Stats::Total));
    }

    #[test]
    fn turns_the_short_way() {
        assert!((turn(3.0, -3.0) - 0.283).abs() < 0.001);
        assert!((turn(0.0, 1.0) - 1.0).abs() < 1e-6);
    }
}
