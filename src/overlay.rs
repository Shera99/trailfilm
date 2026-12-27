//! Подписи поверх кадра: название, цифры и указание авторов карт.

use ab_glyph::{Font, FontRef, PxScale, ScaleFont, point};

use crate::scene::Stats;

/// Обязательные подписи авторов снимков и высот (полный список — в `--credits`).
const IMAGERY_CREDIT: &str = "EOxCloudless https://cloudless.eox.at by EOX IT Services GmbH";
const DATA_CREDIT: &str = "(Contains modified Copernicus Sentinel data 2016 & 2017) · Terrain Tiles on AWS";

/// Неизменные на весь ролик тексты и числа.
pub struct Caption {
    pub title: String,
    pub subtitle: String,
    pub length: f64,
    pub highest: f64,
    pub gain: f64,
    pub imperial: bool,
}

impl Caption {
    /// Три пары «значение, пояснение» для кадра.
    pub fn columns(&self, stats: Stats) -> [(String, &'static str); 3] {
        let (distance, elevation, gain, label) = match stats {
            Stats::Total => (self.length, self.highest, self.gain, "highest point"),
            Stats::Now { distance, elevation, gain } => (distance, elevation, gain, "altitude"),
        };
        let (length, unit) = if self.imperial { (1609.344, "mi") } else { (1000.0, "km") };
        let (scale, short) = if self.imperial { (3.28084, "ft") } else { (1.0, "m") };
        [
            (format!("{:.1} {unit}", distance / length), "distance"),
            (format!("{:.0} {short}", elevation * scale), label),
            (format!("+{:.0} {short}", gain * scale), "climbed"),
        ]
    }
}

/// Рисует в кадре RGBA.
pub struct Painter {
    font: FontRef<'static>,
    width: u32,
    height: u32,
}

impl Painter {
    pub fn new(width: u32, height: u32) -> Result<Self, String> {
        let font = FontRef::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT).map_err(|e| e.to_string())?;
        Ok(Self { font, width, height })
    }

    fn text_width(&self, text: &str, size: f32) -> f32 {
        let font = self.font.as_scaled(PxScale::from(size));
        let mut width = 0.0;
        let mut previous = None;
        for ch in text.chars() {
            let id = font.glyph_id(ch);
            width += previous.map_or(0.0, |p| font.kern(p, id)) + font.h_advance(id);
            previous = Some(id);
        }
        width
    }

    #[allow(clippy::too_many_arguments)]
    fn glyphs(&self, frame: &mut [u8], text: &str, x: f32, baseline: f32, size: f32, color: [u8; 3], alpha: f32) {
        let (w, h) = (self.width as i32, self.height as i32);
        let scale = PxScale::from(size);
        let font = self.font.as_scaled(scale);
        let mut at = x;
        let mut previous = None;
        for ch in text.chars() {
            let id = font.glyph_id(ch);
            at += previous.map_or(0.0, |p| font.kern(p, id));
            previous = Some(id);
            let glyph = id.with_scale_and_position(scale, point(at, baseline));
            at += font.h_advance(id);
            let Some(outline) = self.font.outline_glyph(glyph) else {
                continue;
            };
            let b = outline.px_bounds();
            outline.draw(|gx, gy, cover| {
                let (px, py) = (b.min.x as i32 + gx as i32, b.min.y as i32 + gy as i32);
                if px < 0 || py < 0 || px >= w || py >= h {
                    return;
                }
                let k = (cover * alpha).clamp(0.0, 1.0);
                let i = ((py * w + px) * 4) as usize;
                for c in 0..3 {
                    frame[i + c] = (f32::from(frame[i + c]) * (1.0 - k) + f32::from(color[c]) * k) as u8;
                }
            });
        }
    }

    /// Текст по центру `x` с тенью; не влезающий по ширине уменьшается.
    /// `bold` имитирует жирное начертание двойным проходом.
    #[allow(clippy::too_many_arguments)]
    fn centred(&self, frame: &mut [u8], text: &str, x: f32, baseline: f32, size: f32, room: f32, bold: bool) {
        let size = size.min(size * room / self.text_width(text, size).max(1.0));
        let x = x - self.text_width(text, size) / 2.0;
        let shadow = (size * 0.06).max(1.0);
        self.glyphs(frame, text, x + shadow, baseline + shadow, size, [0, 0, 0], 0.75);
        self.glyphs(frame, text, x, baseline, size, [255, 255, 255], 1.0);
        if bold {
            self.glyphs(frame, text, x + size * 0.028, baseline, size, [255, 255, 255], 1.0);
        }
    }

    /// Затемняет полосы сверху и снизу, чтобы текст читался на снегу и небе.
    fn shade(&self, frame: &mut [u8], reach: f32) {
        let height = self.height as f32;
        for (y, row) in frame.chunks_exact_mut(self.width as usize * 4).enumerate() {
            let from_edge = (y as f32).min(height - y as f32);
            let k = 1.0 - 0.45 * (1.0 - from_edge / reach).max(0.0);
            if k < 1.0 {
                for pixel in row.chunks_exact_mut(4) {
                    for c in &mut pixel[..3] {
                        *c = (f32::from(*c) * k) as u8;
                    }
                }
            }
        }
    }

    pub fn draw(&self, frame: &mut [u8], caption: &Caption, stats: Stats) {
        let (width, height) = (self.width as f32, self.height as f32);
        // всё меряем от короткой стороны: так верстка годится для любого формата
        let unit = width.min(height) / 1080.0;
        let middle = width / 2.0;
        let room = width * 0.92;
        self.shade(frame, 320.0 * unit);
        self.centred(frame, &caption.title, middle, 170.0 * unit, 76.0 * unit, room, true);
        self.centred(frame, &caption.subtitle, middle, 228.0 * unit, 38.0 * unit, room, false);
        let spread = width.min(1400.0 * unit);
        for (i, (value, label)) in caption.columns(stats).iter().enumerate() {
            let x = middle + spread * (i as f32 - 1.0) / 3.0;
            self.centred(frame, value, x, height - 170.0 * unit, 60.0 * unit, spread / 3.3, true);
            self.centred(frame, label, x, height - 130.0 * unit, 30.0 * unit, spread / 3.3, false);
        }
        self.centred(frame, IMAGERY_CREDIT, middle, height - 66.0 * unit, 22.0 * unit, room, false);
        self.centred(frame, DATA_CREDIT, middle, height - 36.0 * unit, 22.0 * unit, room, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caption(imperial: bool) -> Caption {
        Caption {
            title: "Walk".into(),
            subtitle: String::new(),
            length: 16_093.44,
            highest: 1000.0,
            gain: 100.0,
            imperial,
        }
    }

    #[test]
    fn formats_both_unit_systems() {
        let metric = caption(false).columns(Stats::Total);
        assert_eq!(metric[0].0, "16.1 km");
        assert_eq!(metric[1], ("1000 m".into(), "highest point"));
        let imperial = caption(true).columns(Stats::Now { distance: 1609.344, elevation: 100.0, gain: 10.0 });
        assert_eq!(imperial[0].0, "1.0 mi");
        assert_eq!(imperial[1], ("328 ft".into(), "altitude"));
        assert_eq!(imperial[2].0, "+33 ft");
    }

    #[test]
    fn long_title_stays_inside_the_frame() {
        let painter = Painter::new(200, 360).unwrap();
        let mut frame = vec![0u8; 200 * 360 * 4];
        let mut long = caption(false);
        long.title = "A very long name of a very long walk in the mountains".into();
        painter.draw(&mut frame, &long, Stats::Total);
        let lit = |x: usize| (0..60).any(|y| frame[(y * 200 + x) * 4] > 200);
        assert!(!lit(0) && !lit(199));
        assert!((10..190).any(lit));
    }
}
