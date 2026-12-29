use anyhow::{Context, Result, bail, ensure};
use cpal::{
    FromSample, SampleFormat, SizedSample, Stream, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use orbit_wire::language::tr;
use parking_lot::Mutex;
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

struct Block {
    time: Instant,
    pcm: Vec<u8>,
}
impl Block {
    fn sample(&self, pos: usize, ch: usize) -> f32 {
        let n = pos * 4 + ch * 2;
        i16::from_le_bytes([self.pcm[n], self.pcm[n + 1]]) as f32 / 32768.
    }
}
#[derive(Default)]
struct Mixer {
    blocks: VecDeque<Block>,
    phase: u64,
    started: bool,
}
impl Mixer {
    fn add(&mut self, time: Instant, pcm: Vec<u8>) {
        if self.blocks.len() >= 12 {
            self.blocks.pop_front();
            self.started = false;
            self.phase = 0;
        }
        self.blocks.push_back(Block { time, pcm });
    }
    fn mix<T: SizedSample + FromSample<f32>>(
        &mut self,
        out: &mut [T],
        channels: usize,
        rate: u32,
        first: Instant,
        volume: f32,
    ) {
        let rate = rate as u64;
        out.fill(T::EQUILIBRIUM);
        let mut i = 0;
        while i < out.len() / channels {
            let Some(b) = self.blocks.front() else {
                self.phase = 0;
                self.started = false;
                break;
            };
            let count = b.pcm.len() / 4;
            if !self.started {
                let at = first + Duration::from_nanos(i as u64 * 1_000_000_000 / rate);
                let late = at.saturating_duration_since(b.time);
                if late > Duration::from_millis(95) {
                    self.blocks.pop_front();
                    self.phase = 0;
                    continue;
                }
                let wait = b.time.saturating_duration_since(at);
                if wait > Duration::from_millis(12) {
                    i += (wait.as_micros() as u64 * rate / 1_000_000).max(1) as usize;
                    continue;
                }
                self.started = true;
            }
            if self.phase >= count as u64 * rate {
                self.phase -= count as u64 * rate;
                self.started = false;
                self.blocks.pop_front();
                continue;
            }
            let pos = (self.phase / rate) as usize;
            let f = (self.phase % rate) as f32 / rate as f32;
            let interp = |ch| {
                let x = b.sample(pos, ch);
                let y = if pos + 1 < count {
                    b.sample(pos + 1, ch)
                } else {
                    self.blocks.get(1).map_or(x, |b| b.sample(0, ch))
                };
                ((y - x) * f + x) * volume
            };
            let (l, r) = (interp(0), interp(1));
            if channels == 1 {
                out[i] = T::from_sample((l + r) * 0.5);
            } else {
                out[i * channels] = T::from_sample(l);
                out[i * channels + 1] = T::from_sample(r);
            }
            i += 1;
            self.phase += 48_000;
        }
    }
}

#[derive(Default)]
pub(super) struct Sound {
    mix: Mutex<Mixer>,
    level: AtomicU32,
    pub failed: AtomicBool,
    pub ready: AtomicBool,
}
impl Sound {
    pub fn volume(&self, pct: u32) {
        self.level.store(pct.min(100), Ordering::Relaxed);
    }
    pub fn push(&self, time: Instant, pcm: Vec<u8>) {
        self.mix.lock().add(time, pcm);
    }
    // The session owns this guard. Dropping it closes the output even if
    // Windows has suspended all redraws of the launcher. CPAL streams remain
    // on the blocking thread where they were created.
    pub fn play(self: &Arc<Self>) -> std::sync::mpsc::Sender<()> {
        self.play_with(Self::start)
    }

    fn play_with<T: 'static>(
        self: &Arc<Self>,
        open: impl FnOnce(&Arc<Self>) -> Result<T> + Send + 'static,
    ) -> std::sync::mpsc::Sender<()> {
        let (guard, stop) = std::sync::mpsc::channel();
        let audio = self.clone();
        tokio::task::spawn_blocking(move || match open(&audio) {
            Ok(_device) => {
                audio.ready.store(true, Ordering::Release);
                let _ = stop.recv();
                audio.ready.store(false, Ordering::Release);
            }
            Err(_) => audio.failed.store(true, Ordering::Release),
        });
        guard
    }
    fn start(self: &Arc<Self>) -> Result<Stream> {
        let out = cpal::default_host()
            .default_output_device()
            .context(tr("no output device", "нет устройства вывода"))?;
        self.device(out)
    }
    pub fn clear(&self) {
        *self.mix.lock() = Mixer::default();
    }
    pub fn device(self: &Arc<Self>, out: cpal::Device) -> Result<Stream> {
        self.failed.store(false, Ordering::Relaxed);
        let cfg = out.default_output_config()?;
        let config = cfg.config();
        ensure!(
            (8_000..=384_000).contains(&config.sample_rate.0) && config.channels > 0,
            "audio format"
        );
        let s = match cfg.sample_format() {
            SampleFormat::F32 => self.open::<f32>(&out, &config)?,
            SampleFormat::I16 => self.open::<i16>(&out, &config)?,
            SampleFormat::I32 => self.open::<i32>(&out, &config)?,
            SampleFormat::U16 => self.open::<u16>(&out, &config)?,
            _ => bail!(tr(
                "unsupported device format",
                "формат устройства не поддерживается"
            )),
        };
        s.play()?;
        Ok(s)
    }
    fn open<T: SizedSample + FromSample<f32>>(
        self: &Arc<Self>,
        out: &cpal::Device,
        cfg: &StreamConfig,
    ) -> Result<Stream> {
        let mix = self.clone();
        let err = self.clone();
        let channels = usize::from(cfg.channels);
        let rate = cfg.sample_rate.0;
        Ok(out.build_output_stream(
            cfg,
            move |buf: &mut [T], info| {
                let ts = info.timestamp();
                let delay = ts
                    .playback
                    .duration_since(&ts.callback)
                    .unwrap_or_default()
                    .min(Duration::from_millis(100));
                let volume = mix.level.load(Ordering::Relaxed) as f32 / 100.;
                if let Some(mut q) = mix.mix.try_lock() {
                    q.mix(buf, channels, rate, Instant::now() + delay, volume);
                } else {
                    buf.fill(T::EQUILIBRIUM);
                }
            },
            move |_| {
                err.failed.store(true, Ordering::Relaxed);
            },
            None,
        )?)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn output_lifetime_does_not_depend_on_any_window_or_os_device() {
        let audio = Arc::new(Sound::default());
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let guard = audio.play_with(move |_| Ok(tx));
        tokio::time::timeout(Duration::from_secs(2), async {
            while !audio.ready.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(!audio.failed.load(Ordering::Acquire));
        drop(guard);
        assert!(
            tokio::time::timeout(Duration::from_secs(2), rx)
                .await
                .unwrap()
                .is_err()
        );
        assert!(!audio.ready.load(Ordering::Acquire));
    }

    #[test]
    fn stereo_resample_and_mute() {
        let t = Instant::now();
        let mut mix = Mixer::default();
        for i in 0..5 {
            mix.add(
                t + Duration::from_millis(i * 20),
                [0, 64, 0, 192].repeat(960),
            );
        }
        let mut samples = [0f32; 8820];
        mix.mix(&mut samples, 2, 44100, t, 0.5);
        assert!(
            samples
                .as_chunks::<2>()
                .0
                .iter()
                .all(|s| *s == [0.25, -0.25])
        );
        mix.add(t, [0, 64, 0, 192].repeat(960));
        mix.mix(&mut samples, 2, 48000, t, 0.0);
        assert!(samples.iter().all(|i| *i == 0.));
    }
    #[test]
    fn late_audio_is_not_replayed() {
        let mut mix = Mixer::default();
        let now = Instant::now();
        mix.add(now, [0, 70, 0, 70].repeat(960));
        let mut samples = [1f32; 4096];
        mix.mix(&mut samples, 2, 48000, now + Duration::from_secs(2), 1.);
        assert!(samples.iter().all(|i| *i == 0.));
    }
}
