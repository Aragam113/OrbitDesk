use anyhow::{Context, Result, bail, ensure};
use egui::{Color32, ColorImage};
use openh264::{decoder::Decoder, formats::YUVSource, nal_units};
use orbit_wire::cast::Format;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

/// Parse just enough of each SPS to bound decoder allocation before invoking
/// the codec. The transmitter only sends 8-bit 4:2:0 progressive AVC.
struct Bits {
    raw: Vec<u8>,
    n: usize,
}
impl Bits {
    fn new(data: &[u8]) -> Self {
        let mut raw = Vec::with_capacity(data.len().min(512));
        let mut zero = 0;
        for &b in data.iter().take(512) {
            if b == 3 && zero == 2 {
                zero = 0;
                continue;
            }
            zero = if b == 0 { zero + 1 } else { 0 };
            raw.push(b);
        }
        Self { raw, n: 0 }
    }
    fn read(&mut self, n: usize) -> Result<u32> {
        let mut v = 0;
        for _ in 0..n {
            let byte = *self.raw.get(self.n / 8).context("incomplete SPS")?;
            v = v * 2 + u32::from((byte >> (7 - self.n % 8)) & 1);
            self.n += 1;
        }
        Ok(v)
    }
    fn ue(&mut self) -> Result<u32> {
        let mut n = 0;
        while self.read(1)? == 0 {
            n += 1;
            ensure!(n <= 24, "bad AVC value");
        }
        Ok((1 << n) - 1 + self.read(n)?)
    }
    fn check(mut self, format: Format) -> Result<()> {
        let profile = self.read(8)?;
        self.read(16)?;
        ensure!(self.ue()? <= 31, "bad sequence");
        match profile {
            66 | 77 | 88 => (),
            100 | 110 | 122 | 244 => {
                ensure!(
                    self.ue()? == 1 && self.ue()? == 0 && self.ue()? == 0,
                    "unsupported chroma or depth"
                );
                self.read(1)?;
                ensure!(self.read(1)? == 0, "custom quantizer not supported");
            }
            _ => bail!("unsupported H264 profile"),
        }
        ensure!(self.ue()? <= 12, "bad frame number");
        match self.ue()? {
            0 => ensure!(self.ue()? <= 12, "bad POC"),
            1 => {
                self.read(1)?;
                self.ue()?;
                self.ue()?;
                let count = self.ue()?;
                ensure!(count <= 255, "bad cycle");
                for _ in 0..count {
                    self.ue()?;
                }
            }
            2 => (),
            _ => bail!("bad POC type"),
        }
        ensure!(self.ue()? <= 16, "too many reference frames");
        self.read(1)?;
        let w = self.ue()? + 1;
        let h = self.ue()? + 1;
        ensure!(
            self.read(1)? == 1
                && w == u32::from(format.width).div_ceil(16)
                && h == u32::from(format.height).div_ceil(16),
            "stream dimensions do not match"
        );
        Ok(())
    }
}

pub(super) struct Video {
    decoder: Decoder,
    format: Format,
    has_sps: bool,
}
impl Video {
    pub fn new(format: Format) -> Result<Self> {
        Ok(Self {
            decoder: Decoder::new()?,
            format: format.validate()?,
            has_sps: false,
        })
    }
    pub fn decode(&mut self, data: &[u8], show: bool) -> Result<Option<ColorImage>> {
        let mut has_slice = false;
        for (i, nal) in nal_units(data).enumerate() {
            ensure!(i < 512, "too many AVC units");
            let body = nal
                .strip_prefix(&[0, 0, 0, 1])
                .or_else(|| nal.strip_prefix(&[0, 0, 1]))
                .context("AVC delimiter")?;
            let Some((&head, payload)) = body.split_first() else {
                continue;
            };
            match head & 31 {
                7 => {
                    Bits::new(payload).check(self.format)?;
                    self.has_sps = true;
                }
                1 | 5 => has_slice = true,
                6 | 8 | 9 | 10 | 11 | 12 => (),
                _ => bail!("unexpected H.264 unit"),
            }
        }
        ensure!(self.has_sps && has_slice, "no AVC picture");
        let Some(yuv) = self.decoder.decode(data)? else {
            return Ok(None);
        };
        let (w, h) = yuv.dimensions();
        ensure!(
            (w, h) == (self.format.width.into(), self.format.height.into()),
            "unexpected display size"
        );
        if !show {
            return Ok(None);
        }
        let mut img = ColorImage::filled([w, h], Color32::BLACK);
        yuv.write_rgba8(bytemuck::cast_slice_mut(&mut img.pixels));
        Ok(Some(img))
    }
}
#[derive(Default)]
pub(super) struct Frames {
    queue: VecDeque<(Instant, ColorImage)>,
}
impl Frames {
    pub fn insert(&mut self, time: Instant, img: ColorImage) {
        if self.queue.back().is_some_and(|(t, _)| time < *t) {
            self.queue.clear()
        }
        while self.queue.len() >= 6 {
            self.queue.pop_front();
        }
        self.queue.push_back((time, img));
    }
    pub fn present(&mut self, now: Instant) -> (Option<ColorImage>, Option<Duration>) {
        let mut img = None;
        while self.queue.front().is_some_and(|(t, _)| *t <= now) {
            img = self.queue.pop_front().map(|(_, i)| i);
        }
        (
            img,
            self.queue
                .front()
                .map(|(t, _)| t.saturating_duration_since(now)),
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_sps_no_decode() {
        let mut d = Video::new(Format {
            width: 1280,
            height: 720,
            fps: 30,
            audio: false,
            pc_sound: false,
            mic: false,
        })
        .unwrap();
        for bad in [&[0, 0, 1, 7, 0][..], &[0, 0, 1, 5, 0], &[1; 120]] {
            assert!(d.decode(bad, true).is_err());
        }
    }
    #[test]
    fn latest_frame_wins_even_with_window_minimized() {
        let mut q = Frames::default();
        let now = Instant::now();
        for i in 0..100 {
            q.insert(
                now + Duration::from_millis(i),
                ColorImage::filled([1, 1], Color32::from_gray(i as u8)),
            );
        }
        assert_eq!(q.queue.len(), 6);
        let (im, wait) = q.present(now + Duration::from_millis(97));
        assert_eq!(im.unwrap().pixels[0].r(), 97);
        assert_eq!(wait.unwrap(), Duration::from_millis(1));
    }
}
