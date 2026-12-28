//! Captures only render audio, excluding this viewer and its children.
//! The network peer cannot enable it. Each connection owns a fresh local switch.
use orbit_wire::monitor::{self, PCM, SIZE, State};
use quinn::Connection;
use std::{
    sync::{
        Arc,
        atomic::{
            AtomicBool, AtomicI32, AtomicU8, AtomicU32,
            Ordering::{Acquire, Relaxed, Release},
        },
    },
    thread,
    time::{Duration, Instant},
};

use crate::output::{Route, Tap};

pub(super) struct PcAudio {
    // Odd requests enable, even requests disable. A quick off/on still
    // invalidates outstanding callbacks and renews this subscription.
    request: AtomicU32,
    volume: AtomicU32,
    stopped: AtomicBool,
    pub error: AtomicI32,
    pub ready: AtomicBool,
    pub level: AtomicU8,
    remote: parking_lot::Mutex<Option<(Instant, u32, monitor::Playout)>>,
    epoch: AtomicU32,
    #[cfg(test)]
    pub confirmed: AtomicU32,
    #[cfg(test)]
    pub fake: AtomicBool,
    #[cfg(test)]
    pub sent: AtomicU32,
}
impl Default for PcAudio {
    fn default() -> Self {
        Self {
            request: AtomicU32::new(0),
            volume: AtomicU32::new(75),
            stopped: AtomicBool::new(false),
            error: AtomicI32::new(0),
            ready: AtomicBool::new(false),
            level: AtomicU8::new(0),
            remote: parking_lot::Mutex::new(None),
            epoch: AtomicU32::new(0),
            #[cfg(test)]
            confirmed: AtomicU32::new(0),
            #[cfg(test)]
            fake: AtomicBool::new(false),
            #[cfg(test)]
            sent: AtomicU32::new(0),
        }
    }
}
pub(super) struct Lifetime(Arc<PcAudio>);
impl Drop for Lifetime {
    fn drop(&mut self) {
        self.0.stopped.store(true, Release);
        self.0.set(false);
    }
}
#[derive(Default)]
struct Packetizer {
    seq: u32,
    used: usize,
    quiet: u16,
    partial: Vec<u8>,
}
impl Packetizer {
    fn feed(
        &mut self,
        mut input: &[u8],
        volume: u32,
        mut submit: impl FnMut(u32, &[u8; PCM], u16),
    ) {
        self.partial.resize(PCM, 0);
        while !input.is_empty() {
            let take = (PCM - self.used).min(input.len());
            self.partial[self.used..self.used + take].copy_from_slice(&input[..take]);
            self.used += take;
            input = &input[take..];
            if self.used == PCM {
                let mut peak = 0;
                for sample in self.partial.as_mut_slice().as_chunks_mut::<2>().0 {
                    let v = (i32::from(i16::from_le_bytes(*sample)) * volume.min(100) as i32 / 100)
                        as i16;
                    peak = peak.max(v.unsigned_abs());
                    *sample = v.to_le_bytes();
                }
                // After 180 ms of digital silence the mixer can sleep. Do not
                // count intentionally unsent blocks as missing network data
                // when speech resumes within the receiver's stale window.
                self.quiet = if peak == 0 {
                    self.quiet.saturating_add(1)
                } else {
                    0
                };
                if self.quiet <= 36 {
                    submit(self.seq, self.partial.as_slice().try_into().unwrap(), peak);
                    self.seq = self.seq.wrapping_add(1);
                }
                self.used = 0;
            }
        }
    }
}
impl PcAudio {
    pub async fn reports(&self, link: &Connection, mic: Option<&super::mic::Mic>) {
        while let Ok(packet) = link.read_datagram().await {
            if let Some(input) = mic
                && packet.starts_with(b"ODM1")
            {
                input.accept(&packet);
                continue;
            }
            if let Some((epoch, value)) = monitor::Playout::read(&packet)
                && self.enabled()
                && self.epoch.load(Acquire) == epoch
                && self.ready.load(Acquire)
            {
                *self.remote.lock() = Some((Instant::now(), epoch, value));
                #[cfg(test)]
                if value == monitor::Playout::Playing {
                    self.confirmed.fetch_add(1, Relaxed);
                }
            }
        }
    }
    pub fn playout(&self) -> Option<monitor::Playout> {
        let (at, epoch, p) = (*self.remote.lock())?;
        (self.enabled()
            && self.epoch.load(Acquire) == epoch
            && at.elapsed() < Duration::from_secs(2))
        .then_some(p)
    }
    pub fn enabled(&self) -> bool {
        self.request.load(Acquire) & 1 != 0
    }
    pub fn set(&self, wanted: bool) {
        let changed = self.request.fetch_update(Release, Relaxed, |n| {
            if (n & 1 != 0) == wanted || wanted && self.stopped.load(Acquire) {
                None
            } else {
                Some(n.wrapping_add(1))
            }
        });
        if changed.is_ok() && !wanted {
            self.ready.store(false, Release);
            self.error.store(0, Relaxed);
            self.level.store(0, Relaxed);
            *self.remote.lock() = None;
        }
    }
    pub fn gain(&self) -> u32 {
        self.volume.load(Relaxed)
    }
    pub fn volume(&self, pct: u32) {
        self.volume.store(pct.min(100), Relaxed);
    }
    pub fn start(self: &Arc<Self>, connection: &Connection) -> Lifetime {
        let control = self.clone();
        let link = connection.clone();
        tokio::task::spawn_blocking(move || control.worker(&link));
        Lifetime(self.clone())
    }
    fn worker(&self, link: &Connection) {
        let mut epoch = 0u32;
        let mut applied = None;
        let mut state = State::Waiting;
        let mut capture = None;
        let mut codec = Packetizer::default();
        let mut chunk = [0u8; 19200];
        let mut last_note = None;
        let mut peak = 0u16;
        let mut meter = Instant::now();
        while !self.stopped.load(Acquire) && link.close_reason().is_none() {
            let current = self.request.load(Acquire);
            if applied != Some(current) {
                applied = Some(current);
                epoch = epoch.wrapping_add(1);
                last_note = None;
                peak = 0;
                self.epoch.store(epoch, Release);
                self.error.store(0, Relaxed);
                self.ready.store(false, Release);
                self.level.store(0, Relaxed);
                drop(capture.take());
                codec = Packetizer::default();
                if current & 1 == 0 {
                    state = State::Off;
                } else if link.max_datagram_size().is_none_or(|n| n < SIZE) {
                    state = State::Unavailable;
                    self.error.store(-1, Release);
                } else {
                    let peer = link.remote_address().ip();
                    #[cfg(test)]
                    let tap = if self.fake.load(Acquire) {
                        Tap::fixture(peer)
                    } else {
                        Tap::subscribe(peer, Route::Cast)
                    };
                    #[cfg(not(test))]
                    let tap = Tap::subscribe(peer, Route::Cast);
                    capture = Some(tap);
                    state = State::Enabled;
                }
                if self.stopped.load(Acquire) || self.request.load(Acquire) != current {
                    continue;
                }
                self.ready.store(state == State::Enabled, Release);
            }
            if last_note.is_none_or(|t: Instant| t.elapsed() >= Duration::from_millis(450)) {
                let _ = link.send_datagram(monitor::status(state, epoch));
                last_note = Some(Instant::now());
            }
            if state != State::Enabled {
                thread::sleep(Duration::from_millis(30));
                continue;
            }
            let Some(source) = &mut capture else { break };
            let n = match source.read(&mut chunk) {
                Ok(n) => n,
                Err(hr) => {
                    self.ready.store(false, Release);
                    self.error.store(hr, Release);
                    drop(capture.take());
                    state = State::Unavailable;
                    epoch = epoch.wrapping_add(1);
                    self.epoch.store(epoch, Release);
                    last_note = None;
                    continue;
                }
            };
            if self.request.load(Acquire) != current || self.stopped.load(Acquire) {
                continue;
            }
            codec.feed(&chunk[..n], self.gain(), |seq, pcm, level| {
                peak = peak.max(level);
                if self.request.load(Acquire) == current && !self.stopped.load(Acquire) {
                    let _sent = link.send_datagram(monitor::block(epoch, seq, pcm));
                    #[cfg(test)]
                    if _sent.is_ok() {
                        self.sent.fetch_add(1, Relaxed);
                    }
                }
            });
            if meter.elapsed() > Duration::from_millis(90) {
                self.level.store(
                    (u32::from(peak) * 100).div_ceil(32768).min(100) as u8,
                    Relaxed,
                );
                meter = Instant::now();
                peak = 0;
            }
        }
        self.ready.store(false, Release);
        self.level.store(0, Relaxed);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capture_is_local_opt_in_and_resets_with_session() {
        let control = Arc::new(PcAudio::default());
        assert!(!control.enabled());
        control.set(true);
        assert!(control.enabled());
        control.volume(125);
        assert_eq!(control.gain(), 100);
        let guard = Lifetime(control.clone());
        drop(guard);
        control.set(true);
        assert!(!control.enabled());
    }
    #[test]
    fn pauses_in_speech_do_not_add_phantom_packet_loss_or_delay() {
        let mut p = Packetizer::default();
        let mut seq = 0;
        p.feed(&[0; PCM].repeat(49), 75, |n, _, level| {
            assert_eq!(n, seq);
            assert_eq!(level, 0);
            seq += 1;
        });
        assert_eq!(seq, 36);
        p.feed(&[12; PCM], 75, |n, _, level| {
            assert_eq!(n, seq);
            assert!(level > 0);
            seq += 1;
        });
        assert_eq!(seq, 37);
    }
    #[test]
    fn s16le_preserves_channels_across_device_boundaries() {
        let mut p = Packetizer::default();
        let data = [0, 64, 0, 128].repeat(480);
        let mut count = 0;
        for slice in data.chunks(324) {
            p.feed(slice, 50, |n, pcm, peak| {
                assert_eq!(n, count);
                assert_eq!(peak, 16384);
                assert!(pcm.as_chunks::<4>().0.iter().all(|v| *v == [0, 32, 0, 192]));
                count += 1;
            });
        }
        assert_eq!(count, 2);
        p.feed(&data, 0, |_, pcm, peak| {
            assert_eq!(peak, 0);
            assert!(pcm.iter().all(|v| *v == 0));
        });
    }
}
