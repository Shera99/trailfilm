//! Программная 3D-отрисовка без видеокарты: рельеф, дымка, линия маршрута и метка.
//! Считает на всех ядрах; кадр рисуется вдвое крупнее и уменьшается для сглаживания.

use glam::camera::rh::{proj::directx as proj, view};
use glam::{Mat4, Vec3, Vec4};
use rayon::prelude::*;

use crate::terrain::{Chunk, Mip, Terrain};

pub const FOV_Y: f32 = 55.0;
/// Во сколько раз крупнее рисуем по каждой стороне.
const SS: usize = 2;
/// Строк в одной полосе экрана, которую рисует один поток.
const BAND: usize = 48;
const HORIZON: [f32; 3] = [168.0, 196.0, 224.0];
const ZENITH: [f32; 3] = [128.0, 166.0, 214.0];

/// Положение камеры и дальности для одного кадра.
#[derive(Debug, Clone, Copy)]
pub struct Camera {
    pub eye: Vec3,
    pub target: Vec3,
    pub near: f32,
    pub far: f32,
    pub fog_start: f32,
    pub fog_end: f32,
}

impl Camera {
    pub fn matrix(&self, aspect: f32) -> Mat4 {
        proj::perspective(FOV_Y.to_radians(), aspect, self.near, self.far)
            * view::look_at_mat4(self.eye, self.target, Vec3::Y)
    }

    /// Точка на экране в долях (-1..1, y вверх); `None` позади камеры.
    pub fn project(&self, aspect: f32, p: Vec3) -> Option<(f32, f32)> {
        let c = self.matrix(aspect) * p.extend(1.0);
        (c.w > self.near).then(|| (c.x / c.w, c.y / c.w))
    }
}

/// Вершина на экране: координаты, 1/w и текстурные координаты, делённые на w.
#[derive(Clone, Copy)]
struct Corner {
    x: f32,
    y: f32,
    iw: f32,
    u: f32,
    v: f32,
}

#[derive(Clone, Copy)]
struct Triangle {
    corners: [Corner; 3],
    level: f32,
}

/// Вершина в пространстве отсечения.
#[derive(Clone, Copy)]
struct Clip {
    pos: Vec4,
    uv: [f32; 2],
}

/// Кусок экрана из треугольников одного куска рельефа.
struct Batch {
    top: f32,
    bottom: f32,
    triangles: Vec<Triangle>,
}

pub struct Renderer {
    width: usize,
    height: usize,
    color: Vec<[u8; 3]>,
    /// 1/w ближайшей поверхности; 0 — небо.
    depth: Vec<f32>,
    mask: Vec<u8>,
}

impl Renderer {
    /// `width` и `height` — размер готового кадра.
    pub fn new(width: u32, height: u32) -> Self {
        let (width, height) = (width as usize * SS, height as usize * SS);
        Self {
            width,
            height,
            color: vec![[0; 3]; width * height],
            depth: vec![0.0; width * height],
            mask: vec![0; width * height],
        }
    }

    pub fn aspect(&self) -> f32 {
        self.width as f32 / self.height as f32
    }

    /// Небо и рельеф.
    pub fn terrain(&mut self, terrain: &Terrain, camera: &Camera) {
        let matrix = camera.matrix(self.aspect());
        let (width, height) = (self.width as f32, self.height as f32);
        let texture = terrain.mips[0].size as f32;
        let mut near_first: Vec<&Chunk> = terrain.chunks.iter().filter(|chunk| visible(chunk, &matrix)).collect();
        // от ближних к дальним: закрытые пиксели отсеиваются по глубине без чтения текстуры
        let away = |chunk: &Chunk| ((chunk.min + chunk.max) / 2.0).distance_squared(camera.eye);
        near_first.sort_by(|a, b| away(a).total_cmp(&away(b)));
        let batches: Vec<Batch> = near_first
            .par_iter()
            .map(|chunk| project_chunk(chunk, &matrix, camera.near, width, height, texture))
            .collect();

        let row = self.width;
        self.color
            .par_chunks_mut(row * BAND)
            .zip(self.depth.par_chunks_mut(row * BAND))
            .enumerate()
            .for_each(|(n, (color, depth))| {
                let top = n * BAND;
                let rows = color.len() / row;
                for (y, line) in color.chunks_mut(row).enumerate() {
                    let t = ((top + y) as f32 / height * 2.5).min(1.0);
                    let sky = std::array::from_fn(|c| (ZENITH[c] + (HORIZON[c] - ZENITH[c]) * t) as u8);
                    line.fill(sky);
                }
                depth.fill(0.0);
                let mut band = Band { color, depth, width: row, top, rows };
                for batch in &batches {
                    if batch.bottom < top as f32 || batch.top > (top + rows) as f32 {
                        continue;
                    }
                    for triangle in &batch.triangles {
                        band.fill(triangle, &terrain.mips, camera);
                    }
                }
            });
    }

    /// Ломаная по точкам сцены толщиной `thickness` (доля ширины кадра).
    /// Участки за горой не видны. `None` в списке разрывает линию.
    pub fn line(&mut self, camera: &Camera, points: &[Option<Vec3>], thickness: f32, color: [u8; 3], alpha: f32) {
        if alpha <= 0.0 || points.len() < 2 {
            return;
        }
        let matrix = camera.matrix(self.aspect());
        let radius = (self.width.min(self.height) as f32 * thickness / 2.0).max(1.0);
        let screen: Vec<Option<(f32, f32, f32)>> = points
            .iter()
            .map(|p| p.and_then(|p| to_screen(&matrix, p, camera.near, self.width, self.height)))
            .collect();
        self.mask.fill(0);
        for pair in screen.windows(2) {
            if let [Some(a), Some(b)] = pair {
                self.capsule(*a, *b, radius);
            }
        }
        self.color
            .par_iter_mut()
            .zip(self.mask.par_iter())
            .filter(|(_, m)| **m > 0)
            .for_each(|(pixel, _)| blend(pixel, color, alpha));
    }

    fn capsule(&mut self, a: (f32, f32, f32), b: (f32, f32, f32), radius: f32) {
        let clamp = |v: f32, max: usize| (v.max(0.0) as usize).min(max);
        let x0 = clamp(a.0.min(b.0) - radius, self.width);
        let x1 = clamp(a.0.max(b.0) + radius + 1.0, self.width);
        let y0 = clamp(a.1.min(b.1) - radius, self.height);
        let y1 = clamp(a.1.max(b.1) + radius + 1.0, self.height);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let length = (dx * dx + dy * dy).max(1e-6);
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = (x as f32 + 0.5 - a.0, y as f32 + 0.5 - a.1);
                let t = ((px * dx + py * dy) / length).clamp(0.0, 1.0);
                if (px - t * dx).powi(2) + (py - t * dy).powi(2) > radius * radius {
                    continue;
                }
                let i = y * self.width + x;
                // небольшой запас, чтобы лежащая на склоне линия не тонула в нём
                if (a.2 + (b.2 - a.2) * t) * 1.02 >= self.depth[i] {
                    self.mask[i] = 1;
                }
            }
        }
    }

    /// Круглая метка с тёмной обводкой поверх всего.
    pub fn marker(&mut self, camera: &Camera, p: Vec3, size: f32, color: [u8; 3]) {
        let matrix = camera.matrix(self.aspect());
        let Some((cx, cy, _)) = to_screen(&matrix, p, camera.near, self.width, self.height) else {
            return;
        };
        let radius = self.width.min(self.height) as f32 * size / 2.0;
        for (r, color) in [(radius * 1.35, [30, 30, 30]), (radius, color)] {
            let y0 = ((cy - r).max(0.0) as usize).min(self.height);
            let y1 = ((cy + r + 1.0).max(0.0) as usize).min(self.height);
            let x0 = ((cx - r).max(0.0) as usize).min(self.width);
            let x1 = ((cx + r + 1.0).max(0.0) as usize).min(self.width);
            for y in y0..y1 {
                for x in x0..x1 {
                    if (x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2) <= r * r {
                        self.color[y * self.width + x] = color;
                    }
                }
            }
        }
    }

    /// Уменьшает нарисованное до готового кадра RGBA.
    pub fn resolve(&self, out: &mut Vec<u8>) {
        let (w, h) = (self.width / SS, self.height / SS);
        out.resize(w * h * 4, 255);
        out.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
            for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                let mut sum = [0u32; 3];
                for dy in 0..SS {
                    for dx in 0..SS {
                        let p = self.color[(y * SS + dy) * self.width + x * SS + dx];
                        for c in 0..3 {
                            sum[c] += u32::from(p[c]);
                        }
                    }
                }
                for c in 0..3 {
                    pixel[c] = (sum[c] / (SS * SS) as u32) as u8;
                }
                pixel[3] = 255;
            }
        });
    }
}

fn blend(pixel: &mut [u8; 3], color: [u8; 3], alpha: f32) {
    for c in 0..3 {
        pixel[c] = (f32::from(pixel[c]) * (1.0 - alpha) + f32::from(color[c]) * alpha) as u8;
    }
}

fn to_screen(matrix: &Mat4, p: Vec3, near: f32, width: usize, height: usize) -> Option<(f32, f32, f32)> {
    let c = *matrix * p.extend(1.0);
    if c.w <= near {
        return None;
    }
    let iw = 1.0 / c.w;
    Some(((c.x * iw + 1.0) / 2.0 * width as f32, (1.0 - c.y * iw) / 2.0 * height as f32, iw))
}

/// Отбрасывает кусок, только если все углы его коробки за одной гранью обзора.
fn visible(chunk: &Chunk, matrix: &Mat4) -> bool {
    let mut outside = [true; 5];
    for i in 0..8 {
        let pick = |bit: usize, a: f32, b: f32| if i & bit == 0 { a } else { b };
        let corner = Vec3::new(
            pick(1, chunk.min.x, chunk.max.x),
            pick(2, chunk.min.y, chunk.max.y),
            pick(4, chunk.min.z, chunk.max.z),
        );
        let c = *matrix * corner.extend(1.0);
        for (out, inside) in outside.iter_mut().zip([c.x >= -c.w, c.x <= c.w, c.y >= -c.w, c.y <= c.w, c.w > 0.0]) {
            *out &= !inside;
        }
    }
    !outside.contains(&true)
}

fn project_chunk(chunk: &Chunk, matrix: &Mat4, near: f32, width: f32, height: f32, texture: f32) -> Batch {
    let points: Vec<Clip> = chunk
        .positions
        .iter()
        .zip(&chunk.uvs)
        .map(|(p, &uv)| Clip { pos: *matrix * p.extend(1.0), uv })
        .collect();
    let cols = chunk.cols;
    let rows = points.len() / cols;
    let mut batch = Batch {
        top: f32::MAX,
        bottom: f32::MIN,
        triangles: Vec::with_capacity((cols - 1) * (rows - 1) * 2),
    };
    let corner = |c: Clip| {
        let iw = 1.0 / c.pos.w;
        Corner {
            x: (c.pos.x * iw + 1.0) / 2.0 * width,
            y: (1.0 - c.pos.y * iw) / 2.0 * height,
            iw,
            u: c.uv[0] * iw,
            v: c.uv[1] * iw,
        }
    };
    let mut polygon = Vec::with_capacity(4);
    for j in 0..rows - 1 {
        for i in 0..cols - 1 {
            let a = j * cols + i;
            let (b, c, d) = (a + 1, a + cols, a + cols + 1);
            for triple in [[a, c, b], [b, c, d]] {
                clip_near(triple.map(|k| points[k]), near, &mut polygon);
                for k in 2..polygon.len() {
                    let three = [polygon[0], polygon[k - 1], polygon[k]];
                    let screen = three.map(corner);
                    let [p, q, r] = screen;
                    let area = (q.x - p.x) * (r.y - p.y) - (q.y - p.y) * (r.x - p.x);
                    let top = p.y.min(q.y).min(r.y);
                    let bottom = p.y.max(q.y).max(r.y);
                    let left = p.x.min(q.x).min(r.x);
                    let right = p.x.max(q.x).max(r.x);
                    if area.abs() < 1e-6 || bottom < 0.0 || top > height || right < 0.0 || left > width {
                        continue;
                    }
                    // сколько пикселей текстуры приходится на пиксель экрана
                    let [s, t, u] = three.map(|v| v.uv);
                    let texels = ((t[0] - s[0]) * (u[1] - s[1]) - (t[1] - s[1]) * (u[0] - s[0])).abs()
                        * texture
                        * texture;
                    let level = (0.5 * (texels / area.abs()).max(1.0).log2()).max(0.0);
                    batch.top = batch.top.min(top);
                    batch.bottom = batch.bottom.max(bottom);
                    batch.triangles.push(Triangle { corners: screen, level });
                }
            }
        }
    }
    batch
}

/// Отрезает часть треугольника, оказавшуюся ближе ближней плоскости.
fn clip_near(triangle: [Clip; 3], near: f32, out: &mut Vec<Clip>) {
    out.clear();
    for i in 0..3 {
        let (a, b) = (triangle[i], triangle[(i + 1) % 3]);
        let (da, db) = (a.pos.w - near, b.pos.w - near);
        if da >= 0.0 {
            out.push(a);
        }
        if (da >= 0.0) != (db >= 0.0) {
            let t = da / (da - db);
            out.push(Clip {
                pos: a.pos + (b.pos - a.pos) * t,
                uv: std::array::from_fn(|c| a.uv[c] + (b.uv[c] - a.uv[c]) * t),
            });
        }
    }
}

fn sample(mip: &Mip, u: f32, v: f32) -> [f32; 3] {
    let last = mip.size - 1;
    let x = (u * mip.size as f32 - 0.5).clamp(0.0, last as f32);
    let y = (v * mip.size as f32 - 0.5).clamp(0.0, last as f32);
    let (i, j) = (x as usize, y as usize);
    let (fx, fy) = (x - i as f32, y - j as f32);
    let (i1, j1) = ((i + 1).min(last), (j + 1).min(last));
    let at = |x: usize, y: usize| mip.pixels[y * mip.size + x];
    let (a, b, c, d) = (at(i, j), at(i1, j), at(i, j1), at(i1, j1));
    std::array::from_fn(|k| {
        let low = f32::from(a[k]) + (f32::from(b[k]) - f32::from(a[k])) * fx;
        let high = f32::from(c[k]) + (f32::from(d[k]) - f32::from(c[k])) * fx;
        low + (high - low) * fy
    })
}

/// Горизонтальная полоса кадра.
struct Band<'a> {
    color: &'a mut [[u8; 3]],
    depth: &'a mut [f32],
    width: usize,
    top: usize,
    rows: usize,
}

impl Band<'_> {
    fn fill(&mut self, triangle: &Triangle, mips: &[Mip], camera: &Camera) {
        let [a, b, c] = triangle.corners;
        let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
        let y0 = (a.y.min(b.y).min(c.y).floor().max(self.top as f32)) as usize;
        let y1 = (a.y.max(b.y).max(c.y).ceil().min((self.top + self.rows) as f32)).max(0.0) as usize;
        let x0 = a.x.min(b.x).min(c.x).floor().max(0.0) as usize;
        let x1 = (a.x.max(b.x).max(c.x).ceil().min(self.width as f32)).max(0.0) as usize;
        if y0 >= y1 || x0 >= x1 {
            return;
        }
        let level = (triangle.level.round() as usize).min(mips.len() - 1);
        let mip = &mips[level];
        let inverse = 1.0 / area;
        for y in y0..y1 {
            let py = y as f32 + 0.5;
            let row = (y - self.top) * self.width;
            for x in x0..x1 {
                let px = x as f32 + 0.5;
                let wa = ((b.x - px) * (c.y - py) - (b.y - py) * (c.x - px)) * inverse;
                let wb = ((c.x - px) * (a.y - py) - (c.y - py) * (a.x - px)) * inverse;
                let wc = 1.0 - wa - wb;
                // крошечный допуск закрывает щели между соседними треугольниками
                if wa < -1e-4 || wb < -1e-4 || wc < -1e-4 {
                    continue;
                }
                let iw = wa * a.iw + wb * b.iw + wc * c.iw;
                let i = row + x;
                if iw <= self.depth[i] {
                    continue;
                }
                let w = 1.0 / iw;
                let u = (wa * a.u + wb * b.u + wc * c.u) * w;
                let v = (wa * a.v + wb * b.v + wc * c.v) * w;
                let texel = sample(mip, u, v);
                let fog = ((w - camera.fog_start) / (camera.fog_end - camera.fog_start)).clamp(0.0, 1.0);
                self.depth[i] = iw;
                self.color[i] = std::array::from_fn(|k| (texel[k] + (HORIZON[k] - texel[k]) * fog) as u8);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain::cone;

    fn camera() -> Camera {
        Camera {
            eye: Vec3::new(0.0, 1400.0, 2200.0),
            target: Vec3::new(0.0, 500.0, 0.0),
            near: 20.0,
            far: 20_000.0,
            fog_start: 8000.0,
            fog_end: 12_000.0,
        }
    }

    fn pixel(frame: &[u8], width: usize, x: usize, y: usize) -> [u8; 3] {
        let i = (y * width + x) * 4;
        [frame[i], frame[i + 1], frame[i + 2]]
    }

    #[test]
    fn draws_ground_below_sky() {
        let mut renderer = Renderer::new(90, 160);
        renderer.terrain(&cone(), &camera());
        let mut frame = Vec::new();
        renderer.resolve(&mut frame);
        let sky = pixel(&frame, 90, 45, 0);
        let ground = pixel(&frame, 90, 45, 100);
        assert!(sky[2] > sky[1], "{sky:?}");
        assert!(ground[1] > ground[2], "{ground:?}");
    }

    #[test]
    fn mountain_hides_the_line_behind_it_but_not_in_front() {
        let terrain = cone();
        let red = [255, 0, 0];
        let count = |z: f32| {
            let mut renderer = Renderer::new(90, 160);
            renderer.terrain(&terrain, &camera());
            let points: Vec<_> = (-5..=5)
                .map(|i| {
                    let p = Vec3::new(i as f32 * 20.0, 0.0, z);
                    Some(Vec3::new(p.x, terrain.ground(p) + 10.0, p.z))
                })
                .collect();
            renderer.line(&camera(), &points, 0.02, red, 1.0);
            renderer.color.iter().filter(|&&p| p == red).count()
        };
        assert!(count(500.0) > 50);
        assert_eq!(count(-600.0), 0);
    }

    #[test]
    fn clipping_keeps_only_what_is_in_front() {
        let vertex = |w: f32| Clip { pos: Vec4::new(0.0, 0.0, 0.0, w), uv: [0.0, 0.0] };
        let mut out = Vec::new();
        clip_near([vertex(10.0), vertex(10.0), vertex(10.0)], 1.0, &mut out);
        assert_eq!(out.len(), 3);
        clip_near([vertex(10.0), vertex(-5.0), vertex(-5.0)], 1.0, &mut out);
        assert_eq!(out.len(), 3);
        clip_near([vertex(10.0), vertex(10.0), vertex(-5.0)], 1.0, &mut out);
        assert_eq!(out.len(), 4);
        clip_near([vertex(-1.0), vertex(-1.0), vertex(-1.0)], 1.0, &mut out);
        assert!(out.is_empty());
    }
}
