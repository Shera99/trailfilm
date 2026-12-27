//! Кодирование H.264 (OpenH264) и упаковка в MP4. Внешние программы не нужны.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::JoinHandle;

use mp4::{AvcConfig, MediaConfig, Mp4Config, Mp4Sample, Mp4Writer, TrackConfig, TrackType};
use openh264::OpenH264API;
use openh264::encoder::{
    Encoder, EncoderConfig, FrameRate, IntraFramePeriod, QpRange, RateControlMode, VuiConfig,
};
use openh264::formats::{RgbaSliceU8, YUVBuffer};

/// Видео пишется в отдельном потоке, чтобы кодирование не тормозило рисование.
pub struct Video {
    frames: Option<SyncSender<Vec<u8>>>,
    worker: Option<JoinHandle<Result<(), String>>>,
}

/// Разрезает поток Annex B на NAL-блоки без стартовых кодов.
fn nal_units(stream: &[u8]) -> Vec<&[u8]> {
    let starts: Vec<usize> = stream
        .windows(3)
        .enumerate()
        .filter(|(_, w)| *w == [0, 0, 1])
        .map(|(i, _)| i + 3)
        .collect();
    starts
        .iter()
        .enumerate()
        .map(|(k, &from)| {
            let mut to = starts.get(k + 1).map_or(stream.len(), |next| next - 3);
            while to > from && stream[to - 1] == 0 {
                to -= 1;
            }
            &stream[from..to]
        })
        .filter(|nal| !nal.is_empty())
        .collect()
}

fn encode(
    path: &Path,
    width: u32,
    height: u32,
    fps: u32,
    frames: impl Iterator<Item = Vec<u8>>,
) -> Result<(), String> {
    let text = |e: &dyn std::fmt::Display| e.to_string();
    // Постоянное качество: размер файла зависит от сложности картинки.
    let config = EncoderConfig::new()
        .max_frame_rate(FrameRate::from_hz(fps as f32))
        .rate_control_mode(RateControlMode::Off)
        .qp(QpRange::new(20, 24))
        .intra_frame_period(IntraFramePeriod::from_num_frames(fps * 2))
        .skip_frames(false)
        .vui(VuiConfig::bt601());
    let mut encoder =
        Encoder::with_api_config(OpenH264API::from_source(), config).map_err(|e| text(&e))?;

    let file = File::create(path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    let brands = ["isom", "iso2", "avc1", "mp41"].map(|b| b.parse().expect("four-letter brand"));
    let mut mp4 = Mp4Writer::write_start(
        BufWriter::new(file),
        &Mp4Config {
            major_brand: brands[0],
            minor_version: 512,
            compatible_brands: brands.to_vec(),
            timescale: 1000,
        },
    )
    .map_err(|e| text(&e))?;

    let mut yuv = YUVBuffer::new(width as usize, height as usize);
    let mut track = false;
    let (mut sps, mut pps) = (Vec::new(), Vec::new());
    for (n, rgba) in frames.enumerate() {
        yuv.read_rgb8(RgbaSliceU8::new(&rgba, (width as usize, height as usize)));
        let stream = encoder.encode(&yuv).map_err(|e| text(&e))?.to_vec();
        let mut sample = Vec::with_capacity(stream.len());
        let mut key = false;
        for nal in nal_units(&stream) {
            match nal[0] & 0x1f {
                7 => sps = nal.to_vec(),
                8 => pps = nal.to_vec(),
                kind => {
                    key |= kind == 5;
                    sample.extend_from_slice(&(nal.len() as u32).to_be_bytes());
                    sample.extend_from_slice(nal);
                }
            }
        }
        if !track {
            if sps.is_empty() || pps.is_empty() {
                return Err("the encoder did not produce a video header".into());
            }
            mp4.add_track(&TrackConfig {
                track_type: TrackType::Video,
                timescale: fps * 1000,
                language: "und".into(),
                media_conf: MediaConfig::AvcConfig(AvcConfig {
                    width: width as u16,
                    height: height as u16,
                    seq_param_set: sps.clone(),
                    pic_param_set: pps.clone(),
                }),
            })
            .map_err(|e| text(&e))?;
            track = true;
        }
        mp4.write_sample(
            1,
            &Mp4Sample {
                start_time: n as u64 * 1000,
                duration: 1000,
                rendering_offset: 0,
                is_sync: key,
                bytes: sample.into(),
            },
        )
        .map_err(|e| text(&e))?;
    }
    mp4.write_end().map_err(|e| text(&e))?;
    mp4.into_writer().into_inner().map_err(|e| e.to_string())?;
    Ok(())
}

impl Video {
    pub fn create(path: &Path, width: u32, height: u32, fps: u32) -> Self {
        let (tx, rx) = sync_channel::<Vec<u8>>(4);
        let path = path.to_path_buf();
        let worker = std::thread::spawn(move || encode(&path, width, height, fps, rx.into_iter()));
        Self {
            frames: Some(tx),
            worker: Some(worker),
        }
    }

    /// Отправляет кадр RGBA на кодирование.
    pub fn push(&mut self, rgba: &[u8]) -> Result<(), String> {
        let sent = self
            .frames
            .as_ref()
            .is_some_and(|tx| tx.send(rgba.to_vec()).is_ok());
        if sent { Ok(()) } else { self.close() }
    }

    fn close(&mut self) -> Result<(), String> {
        self.frames = None;
        match self.worker.take() {
            Some(w) => w.join().map_err(|_| "video encoder crashed".to_string())?,
            None => Err("video encoder stopped".into()),
        }
    }

    pub fn finish(mut self) -> Result<(), String> {
        self.close()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_annex_b() {
        let s = [
            0, 0, 0, 1, 0x67, 1, 2, 0, 0, 0, 1, 0x68, 3, 0, 0, 1, 0x65, 4,
        ];
        assert_eq!(
            nal_units(&s),
            [&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 4][..]]
        );
    }
}
