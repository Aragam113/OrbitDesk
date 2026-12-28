//! Inspect wire delivery every quarter second and decoder health once per
//! second. React to congestion, never to the low bit rate of an easy-to-encode
//! static scene. The stream and NVENC session stay open as the rate changes.
use crate::flow::Deliveries;
use orbit_pcvr::{HZ, MIN_MBPS, rate_limit};
#[derive(Clone, Copy, Debug, Default)]
pub struct VideoSettings {
    pub hevc: bool,
    pub adaptive: bool,
    pub legacy_decoder: bool,
}
impl VideoSettings {
    pub fn limit(self, mbps: u32) -> u32 {
        let ceiling = if self.legacy_decoder {
            if self.hevc { 160 } else { 220 }
        } else {
            rate_limit(self.hevc)
        };
        mbps.clamp(MIN_MBPS, ceiling)
    }
}
#[derive(Default, Debug, Clone, Copy)]
pub(super) struct Feedback {
    pub rtt_ms: f32,
    pub loss_pct: f32,
    pub drops: u32,
    pub resets: u32,
    pub sent: u16,
    pub decoded: u16,
    pub backlog_ms: u16,
    pub delivery_ms: u16,
    pub skipped: u32,
}
pub(super) struct Governor {
    enabled: bool,
    cap: u32,
    current: u32,
    base: f32,
    warmup: u8,
    good: u8,
    bad: u8,
    last: Feedback,
    fast_hold: u8,
    reduced: bool,
    probing: bool,
}
impl Governor {
    pub fn new(cap: u32, enabled: bool) -> Self {
        Self {
            enabled,
            cap,
            current: cap,
            base: 0.,
            warmup: 2,
            good: 0,
            bad: 0,
            last: Feedback::default(),
            fast_hold: 0,
            reduced: false,
            probing: false,
        }
    }
    // Start high-rate adaptive streams at a measured stable rate while QUIC
    // opens its congestion window and the Android hardware decoder warms up.
    pub fn begin(cap: u32, enabled: bool) -> (Self, u32) {
        let mut g = Self::new(cap, enabled);
        if enabled && cap > orbit_pcvr::BALANCED_MBPS {
            g.current = orbit_pcvr::BALANCED_MBPS;
            g.probing = true;
            g.warmup = 1;
        }
        let rate = g.current;
        (g, rate)
    }
    pub fn configure(&mut self, cap: u32, enabled: bool) {
        if cap == self.cap && enabled == self.enabled {
            return;
        }
        let current = self.current;
        let last = self.last;
        let base = self.base;
        *self = Self::new(cap, enabled);
        self.last = last;
        self.base = base;
        if enabled {
            self.current = current.min(cap);
            self.probing = self.current < cap;
            self.warmup = 0;
        }
    }
    /// A fast response needs evidence from both the encoder queue and the
    /// link. A game running at half-rate and easy scenes must keep full detail.
    pub fn fast(
        &mut self,
        sample: Deliveries,
        resets: u32,
        rtt_ms: f32,
        elapsed_ms: u64,
        active: bool,
    ) -> Option<u32> {
        if !active || !self.enabled {
            self.fast_hold = 0;
            self.reduced = false;
            return None;
        }
        self.fast_hold = self.fast_hold.saturating_sub(1);
        if self.fast_hold != 0 || !(200..=600).contains(&elapsed_ms) {
            return None;
        }
        let blocked = sample.skipped.saturating_add(sample.stale);
        let slow = sample.count >= 3 && sample.p95_ms() >= 44;
        let inflated = rtt_ms - self.base.max(6.) >= 18.;
        // A group of late acknowledgements is a useful early warning even
        // before any frame is lost. A single IDR or a duplicate is not.
        let cluster = sample.late_cluster();
        let stalled = resets >= 2
            || (blocked >= 3 && (slow || inflated || resets != 0))
            || (resets != 0 && (slow || inflated));
        let lower = if stalled {
            let delivered = (sample.bytes * 8 / (elapsed_ms * 1000)).min(u32::MAX as u64) as u32;
            // Do not infer the capacity of an otherwise healthy path from
            // an isolated outage in a 250 ms sample.
            let min = self.current * if inflated || resets >= 2 { 55 } else { 72 } / 100;
            let max = self.current * 80 / 100;
            let target = if sample.count >= 4 {
                delivered.saturating_mul(92) / 100
            } else {
                self.current * 65 / 100
            };
            target.clamp(min, max)
        } else if cluster && (rtt_ms > self.base.max(5.) + 5. || sample.p95_ms() >= 44) {
            self.current * 88 / 100
        } else {
            return None;
        }
        .max(self.cap.min(32));
        if lower >= self.current {
            return None;
        }
        self.current = lower;
        self.probing = false;
        self.fast_hold = if stalled { 2 } else { 4 };
        self.reduced = true;
        self.good = 0;
        self.bad = 0;
        Some(lower)
    }
    pub fn next(&mut self, feedback: Feedback, active: bool) -> u32 {
        let f = feedback;
        let drops = f.drops.saturating_sub(self.last.drops);
        let resets = f.resets.saturating_sub(self.last.resets);
        self.last = f;
        let reduced = std::mem::take(&mut self.reduced);
        if !self.enabled {
            return self.cap;
        }
        if !active || (f.sent == 0 && resets == 0) {
            self.warmup = 2;
            self.good = 0;
            self.bad = 0;
            return self.current;
        }
        let rtt = f.rtt_ms.clamp(0.1, 500.);
        if self.base <= 0. {
            self.base = rtt.min(12.);
        }
        self.base = self.base.min(rtt);
        let excess = rtt - self.base;
        // Do not charge a second penalty for samples already handled by fast().
        if reduced {
            self.warmup = 0;
            return self.current;
        }
        let severe = resets >= 2
            || (f.delivery_ms >= 64 && f.skipped >= 5)
            || excess > 42.
            || (f.loss_pct >= 3. && excess > 12.)
            || (drops >= 8 && (excess > 9. || f.backlog_ms > 32));
        if self.warmup > 0 && !severe {
            self.warmup -= 1;
            return self.current;
        }
        let slow = f.sent.saturating_add(6) < HZ as u16;
        let decoder_slow = f.decoded > 0 && f.decoded.saturating_add(6) < f.sent;
        let congested = excess > 18.
            || (f.delivery_ms >= 40 && (f.skipped > 1 || excess > 8.))
            || resets > 0
            || (f.loss_pct > 0.8 && (slow || excess > 7.))
            || (drops >= 2 && (f.backlog_ms > 24 || decoder_slow))
            || (slow && excess > 10.);
        if severe || congested {
            self.probing = false;
            self.good = 0;
            self.bad = self.bad.saturating_add(1);
            if severe || self.bad >= 2 {
                let floor = self.cap.min(32);
                let percent = if severe && slow && (resets >= 2 || f.skipped >= 5) {
                    60
                } else if severe {
                    69
                } else {
                    83
                };
                self.current = (self.current * percent / 100).max(floor);
                self.bad = 0;
            }
        } else {
            self.bad = 0;
            if excess < 10.
                && f.loss_pct < 0.7
                && drops == 0
                && !decoder_slow
                && f.delivery_ms <= 36
                && f.skipped < 2
            {
                self.good += 1;
                if self.good >= if self.probing { 2 } else { 3 } {
                    let step = if self.probing {
                        (self.cap / 10).clamp(10, 30)
                    } else {
                        (self.cap / 12).max(5)
                    };
                    self.current = (self.current + step).min(self.cap);
                    self.probing &= self.current < self.cap;
                    self.good = 0;
                }
            } else {
                self.good = 0;
            }
        }
        self.current
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn healthy() -> Feedback {
        Feedback {
            rtt_ms: 4.,
            sent: 72,
            decoded: 72,
            ..Default::default()
        }
    }
    #[test]
    fn old_headsets_keep_their_approved_ceiling_after_mode_changes() {
        for (hevc, old, new) in [(true, 160, 240), (false, 220, 300)] {
            let mut profile = VideoSettings {
                hevc,
                adaptive: true,
                legacy_decoder: true,
            };
            assert_eq!(profile.limit(500), old);
            profile.legacy_decoder = false;
            assert_eq!(profile.limit(500), new);
            assert_eq!(profile.limit(67), 67);
        }
    }
    #[test]
    fn idle_or_low_complexity_is_not_congestion() {
        let mut g = Governor::new(140, true);
        for _ in 0..15 {
            assert_eq!(
                g.next(
                    Feedback {
                        sent: 33,
                        decoded: 33,
                        ..healthy()
                    },
                    true
                ),
                140
            );
        }
        for _ in 0..8 {
            assert_eq!(
                g.next(
                    Feedback {
                        rtt_ms: 65.,
                        loss_pct: 11.,
                        ..Default::default()
                    },
                    false
                ),
                140
            );
        }
        assert_eq!(g.next(healthy(), true), 140);
        assert_eq!(
            g.next(
                Feedback {
                    rtt_ms: 25.,
                    ..healthy()
                },
                true
            ),
            140
        );
    }
    #[test]
    fn backs_off_then_gradually_recovers_and_respects_user_changes() {
        let mut g = Governor::new(140, true);
        for _ in 0..4 {
            g.next(healthy(), true);
        }
        let loaded = Feedback {
            rtt_ms: 30.,
            ..healthy()
        };
        assert_eq!(g.next(loaded, true), 140);
        let mid = g.next(loaded, true);
        assert!((105..130).contains(&mid));
        let low = g.next(
            Feedback {
                resets: 3,
                ..healthy()
            },
            true,
        );
        assert!(low < mid);
        assert_eq!(g.next(healthy(), true), low);
        for _ in 0..40 {
            g.next(healthy(), true);
        }
        assert_eq!(g.current, 140);
        g.configure(56, false);
        for _ in 0..5 {
            assert_eq!(g.next(loaded, true), 56);
        }
        g.configure(20, true);
        for _ in 0..20 {
            assert_eq!(g.next(loaded, true), 20);
        }
    }
    #[test]
    fn weak_link_should_settle_before_the_next_big_keyframe() {
        let mut g = Governor::new(280, true);
        for _ in 0..4 {
            g.next(healthy(), true);
        }
        let mut trace = vec![];
        for step in 1..=2 {
            trace.push(g.next(
                Feedback {
                    sent: 27,
                    decoded: 25,
                    rtt_ms: 66.,
                    loss_pct: 3.1,
                    drops: 8 * step,
                    resets: 3 * step,
                    backlog_ms: 26,
                    delivery_ms: 0,
                    skipped: 0,
                },
                true,
            ));
        }
        assert!(
            trace[1] <= 105,
            "280 -> 80 Mbps link, still offering {trace:?}"
        );
    }
    #[test]
    fn fast_path_uses_confirmed_bytes_without_double_charging_the_same_stall() {
        let mut g = Governor::new(280, true);
        let mut congested = Deliveries::default();
        for _ in 0..10 {
            congested.record(std::time::Duration::from_millis(55), 250_000);
        }
        congested.skipped = 6; // 80 Mbps delivered over 250 ms
        assert_eq!(g.fast(congested, 0, 29., 250, false), None);
        assert_eq!(g.fast(congested, 0, 29., 250, true), Some(154));
        assert_eq!(g.fast(congested, 0, 29., 250, true), None);
        assert_eq!(g.fast(congested, 0, 29., 250, true), Some(84));
        assert_eq!(
            g.next(
                Feedback {
                    resets: 3,
                    skipped: 18,
                    delivery_ms: 59,
                    ..healthy()
                },
                true
            ),
            84
        );
        assert_eq!(g.fast(Deliveries::default(), 0, 4., 250, true), None);
        for _ in 0..36 {
            g.next(healthy(), true);
        }
        assert_eq!(g.current, 280);
        g.configure(260, false);
        assert_eq!(g.fast(congested, 2, 55., 250, true), None);
        assert_eq!(g.current, 260);
    }
    #[test]
    fn single_heavy_key_and_idle_gpu_are_not_network_pressure() {
        let mut g = Governor::new(220, true);
        for _ in 0..20 {
            let mut s = Deliveries::default();
            s.record(std::time::Duration::from_millis(80), 1_500_000);
            assert_eq!(g.fast(s, 0, 30., 250, true), None);
            assert_eq!(
                g.next(
                    Feedback {
                        delivery_ms: 80,
                        sent: 25,
                        decoded: 25,
                        ..healthy()
                    },
                    true
                ),
                220
            );
        }
    }
    #[test]
    fn slow_ack_cluster_reduces_the_limit_before_any_picture_is_lost() {
        let mut g = Governor::new(240, true);
        let mut sample = Deliveries::default();
        for _ in 0..10 {
            sample.record(std::time::Duration::from_millis(18), 350_000);
        }
        sample.record(std::time::Duration::from_millis(56), 500_000);
        assert_eq!(g.fast(sample, 0, 13., 250, true), None);
        for _ in 0..5 {
            sample.record(std::time::Duration::from_millis(45), 350_000);
        }
        assert!(matches!(g.fast(sample, 0, 13., 250, true), Some(200..=220)));
        assert_eq!(g.fast(sample, 0, 13., 250, true), None);
    }
    #[test]
    fn opening_burst_and_live_caps_are_bounded_without_limiting_fixed_profiles() {
        let (mut g, initial) = Governor::begin(240, true);
        assert_eq!(initial, 200);
        let trace: Vec<_> = (0..6).map(|_| g.next(healthy(), true)).collect();
        assert_eq!(trace, [200, 200, 224, 224, 240, 240]);
        g.configure(70, true);
        assert_eq!(g.next(healthy(), true), 70);
        g.configure(300, true);
        assert_eq!(g.next(healthy(), true), 70);
        for _ in 0..24 {
            g.next(healthy(), true);
        }
        assert_eq!(g.current, 300);
        assert_eq!(Governor::begin(300, false).1, 300);
        assert_eq!(Governor::begin(88, true).1, 88);
    }

    #[test]
    fn no_repeated_penalty_for_cumulative_counters() {
        let mut g = Governor::new(160, true);
        let f = Feedback {
            drops: 18,
            resets: 3,
            ..healthy()
        };
        let low = g.next(f, true);
        assert!(low < 160);
        for _ in 0..40 {
            g.next(f, true);
        }
        assert_eq!(g.current, 160);
    }
}
