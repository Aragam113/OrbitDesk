//! The only sink accepted for speech is an active, unambiguous virtual
//! cable with both ends present. There is deliberately no speaker fallback.
use super::{Arc, Duration, Instant, Mutex, Sound};
use anyhow::{Context, Result, ensure};
use cpal::traits::{DeviceTrait, HostTrait};
use orbit_wire::language::tr;
use orbit_wire::voice::State;
use std::sync::atomic::{
    AtomicBool, AtomicU8, AtomicU32,
    Ordering::{Acquire, Relaxed, Release},
};

fn is_cable(name: &str, input: bool) -> bool {
    let Some((label, interface)) = name.split_once(" (") else {
        return false;
    };
    if label != if input { "CABLE Output" } else { "CABLE Input" } {
        return false;
    }
    let interface = interface.strip_suffix(')').unwrap_or_default();
    let raw = interface
        .split_once("- ")
        .filter(|(p, _)| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        .map_or(interface, |(_, n)| n);
    raw == "VB-Audio Virtual Cable"
}
fn selected(input: bool) -> Result<cpal::Device> {
    let host = cpal::default_host();
    let devices: Vec<_> = if input {
        host.input_devices()?.collect()
    } else {
        host.output_devices()?.collect()
    };
    let mut matched = devices
        .into_iter()
        .filter(|dev| dev.name().is_ok_and(|s| is_cable(&s, input)));
    let out = matched
        .next()
        .context(tr("VB-CABLE not found", "VB-CABLE не найден"))?;
    ensure!(
        matched.next().is_none(),
        tr("Multiple VB-CABLE devices", "Несколько устройств VB-CABLE")
    );
    Ok(out)
}

#[derive(Default)]
struct Timing {
    sequence: Option<u32>,
    last: Option<Instant>,
    at: Option<Instant>,
    state: Option<State>,
}
#[derive(Default)]
pub(super) struct Mic {
    sound: Arc<Sound>,
    clock: Mutex<Timing>,
    stopped: AtomicBool,
    pub muted: AtomicBool,
    pub ready: AtomicBool,
    pub missing: AtomicBool,
    pub level: AtomicU8,
    pub received: AtomicU32,
    #[cfg(test)]
    pub muted_packets: AtomicU32,
    #[cfg(test)]
    pub sink_only: AtomicBool,
}
pub(super) struct Route(Arc<Mic>);
impl Drop for Route {
    fn drop(&mut self) {
        self.0.stopped.store(true, Release);
        self.0.mute(true);
    }
}
impl Mic {
    pub fn start(self: &Arc<Self>) -> Route {
        // Isolated Android tests exercise framing, timing and mute without ever
        // routing the fixture's audio into the user's Windows audio devices.
        #[cfg(test)]
        if self.sink_only.load(Acquire) {
            self.ready.store(true, Release);
            return Route(self.clone());
        }
        let control = self.clone();
        let _task = tokio::task::spawn_blocking(move || {
            while !control.stopped.load(Acquire) {
                let stream = selected(true)
                    .and_then(|_| selected(false))
                    .and_then(|dev| control.sound.device(dev));
                control.missing.store(stream.is_err(), Release);
                if let Ok(stream) = stream {
                    {
                        let mut timing = control.clock.lock();
                        control
                            .sound
                            .volume(if control.muted.load(Acquire) { 0 } else { 100 });
                        control.sound.clear();
                        timing.at = None;
                    }
                    control.ready.store(true, Release);
                    while !control.stopped.load(Acquire) && !control.sound.failed.load(Acquire) {
                        std::thread::sleep(Duration::from_millis(32));
                    }
                    control.ready.store(false, Release);
                    drop(stream);
                }
                for _ in 0..30 {
                    if control.stopped.load(Acquire) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(80));
                }
            }
        });
        Route(self.clone())
    }
    pub fn mute(&self, muted: bool) {
        let mut clock = self.clock.lock();
        self.muted.store(muted, Release);
        self.sound.volume(if muted { 0 } else { 100 });
        self.sound.clear();
        clock.at = None;
        self.level.store(0, Relaxed);
    }
    pub fn status(&self) -> Option<State> {
        let c = self.clock.lock();
        c.last
            .filter(|t| t.elapsed() < Duration::from_secs(2))
            .and(c.state)
    }
    pub fn accept(&self, packet: &[u8]) {
        let Some((n, tag, pcm)) = State::read(packet) else {
            return;
        };
        let now = Instant::now();
        let mut c = self.clock.lock();
        let distance = c.sequence.map_or(1, |prev| n.wrapping_sub(prev));
        if distance == 0 || distance >= 1 << 31 {
            return;
        }
        c.sequence = Some(n);
        c.last = Some(now);
        c.state = Some(tag);
        if tag != State::Speech {
            #[cfg(test)]
            if tag == State::Muted {
                self.muted_packets.fetch_add(1, Relaxed);
            }
            self.sound.clear();
            c.at = None;
            self.level.store(0, Relaxed);
            return;
        }
        self.received.fetch_add(1, Relaxed);
        if self.muted.load(Acquire) || !self.ready.load(Acquire) || self.stopped.load(Acquire) {
            return;
        }
        let period = Duration::from_millis(10);
        let target = now + Duration::from_millis(32);
        let predicted = c.at.map(|prev| prev + period * distance.min(8));
        let at = if let Some(predicted) = predicted
            && distance <= 5
            && predicted >= now
            && predicted <= now + Duration::from_millis(82)
        {
            predicted
        } else {
            self.sound.clear();
            target
        };
        c.at = Some(at);
        let mut stereo = Vec::with_capacity(pcm.len() * 2);
        let mut peak = 0u16;
        for sample in pcm.as_chunks::<2>().0 {
            peak = peak.max(i16::from_le_bytes(*sample).unsigned_abs());
            stereo.extend_from_slice(sample);
            stereo.extend_from_slice(sample);
        }
        let current = (u32::from(peak) * 100).div_ceil(32768) as u8;
        self.level.store(
            current.max(self.level.load(Relaxed).saturating_sub(2)),
            Relaxed,
        );
        self.sound.push(at, stereo);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_wire::voice::PCM;
    // Never open the default microphone. Inject a short diagnostic only into
    // the exact private cable pair and check its matching virtual input.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "Requires an isolated active VB-CABLE pair on Windows"]
    async fn virtual_cable_roundtrip() -> Result<()> {
        use cpal::SampleFormat;
        use cpal::traits::StreamTrait;
        use std::sync::atomic::AtomicUsize;
        let output = selected(true)?;
        let cfg = output.default_input_config()?;
        let config = cfg.config();
        let hz = config.sample_rate.0 as f32;
        let ch = config.channels as usize;
        let samples = Arc::new(AtomicUsize::new(0));
        let found = Arc::new(AtomicUsize::new(0));
        let s = samples.clone();
        let f = found.clone();
        let scan = move |sample: f32, index: usize, a: &mut f32, b: &mut f32| {
            let phase = std::f32::consts::TAU * 1000. * index as f32 / hz;
            *a += sample * phase.sin();
            *b += sample * phase.cos();
        };
        macro_rules! read {
            ($t:ty) => {
                output.build_input_stream(
                    &config,
                    move |buf: &[$t], _| {
                        use cpal::Sample;
                        let mut a = 0.;
                        let mut b = 0.;
                        for (i, p) in buf.chunks_exact(ch).enumerate() {
                            scan(p[0].to_sample::<f32>(), i, &mut a, &mut b);
                        }
                        let frames = buf.len() / ch;
                        if frames > 20 && a.hypot(b) / frames as f32 > 0.004 {
                            f.fetch_add(frames, Relaxed);
                        }
                        s.fetch_add(frames, Relaxed);
                    },
                    |_| {},
                    None,
                )?
            };
        }
        let monitor = match cfg.sample_format() {
            SampleFormat::F32 => read!(f32),
            SampleFormat::I16 => read!(i16),
            SampleFormat::I32 => read!(i32),
            _ => anyhow::bail!("unsupported cable config"),
        };
        monitor.play()?;
        let m = Arc::new(Mic::default());
        let _route = m.start();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !m.ready.load(Acquire) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await?;
        let start = tokio::time::Instant::now();
        let mut pulse = [0u8; PCM];
        for (i, p) in pulse.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let v = (1200. * (std::f32::consts::TAU * i as f32 / 48.).sin()) as i16;
            p.copy_from_slice(&v.to_le_bytes());
        }
        for i in 0u32..80 {
            tokio::time::sleep_until(start + Duration::from_millis(10 * i as u64)).await;
            m.accept(&State::Speech.encode(i, &pulse).unwrap());
        }
        tokio::time::sleep(Duration::from_millis(180)).await;
        let tone = found.load(Relaxed);
        m.mute(true);
        let quiet = tokio::time::Instant::now();
        for i in 0u32..32 {
            tokio::time::sleep_until(quiet + Duration::from_millis(10 * i as u64)).await;
            m.accept(&State::Speech.encode(i + 80, &pulse).unwrap());
        }
        let muted = found.load(Relaxed) - tone;
        println!(
            "VB-CABLE sample rate {hz}, active frames {tone}, muted frames {muted}, total {}",
            samples.load(Relaxed)
        );
        ensure!(
            tone as f32 > hz * 0.25 && muted == 0,
            "tone or mute mismatch"
        );
        Ok(())
    }
    #[test]
    fn no_speaker_fallback() {
        assert!(is_cable("CABLE Input (VB-Audio Virtual Cable)", false));
        assert!(is_cable("CABLE Output (2- VB-Audio Virtual Cable)", true));
        for other in [
            "Headphones (Oculus Virtual Audio Device)",
            "CABLE Input (VB-Audio Virtual Cable) copy",
            "CABLE In 16ch (VB-Audio Virtual Cable)",
            "CABLE Output (VB-Audio Virtual Cable)",
            "CABLE Input (Other)",
            "Speakers",
        ] {
            assert!(!is_cable(other, false));
        }
    }
    #[test]
    fn mute_or_late_data_cannot_unmute_the_microphone() {
        let m = Arc::new(Mic::default());
        m.ready.store(true, Release);
        m.mute(false);
        let block = |n| State::Speech.encode(n, &[32; PCM]).unwrap();
        m.accept(&block(7));
        assert!(m.level.load(Relaxed) > 0);
        m.accept(&State::Muted.encode(9, &[]).unwrap());
        m.accept(&block(8));
        assert_eq!(m.status(), Some(State::Muted));
        assert_eq!(m.level.load(Relaxed), 0);
        m.mute(true);
        m.accept(&block(10));
        assert_eq!(m.level.load(Relaxed), 0);
        m.mute(false);
        assert_eq!(m.level.load(Relaxed), 0);
        m.accept(&block(11));
        assert!(m.level.load(Relaxed) > 0);
        drop(Route(m.clone()));
        m.accept(&block(12));
        assert_eq!(m.level.load(Relaxed), 0);
    }
}
