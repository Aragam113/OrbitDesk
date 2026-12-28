//! PCVR frame matching. Decoders may omit output buffers. Match the timestamp
//! latched by SurfaceTexture, not the most recently queued input or output.
use orbit_pcvr::{Controller, View, buttons};
use std::collections::VecDeque;
use std::time::Duration;

/// Android may notify us of a release before the buffer can be latched.
/// Keep trying until the actual surface timestamp reaches that release.
pub fn needs_latch(released_us: u64, stamp: Duration) -> bool {
    released_us != 0 && u128::from(released_us) != stamp.as_micros()
}

/// Detect a decoder that accepts input but stops producing pictures. Time
/// spent paused, between scenes, or waiting for the first IDR is excluded.
#[derive(Default)]
pub struct DecoderWatch {
    blocked: Option<Duration>,
    attempts: VecDeque<Duration>,
}
impl DecoderWatch {
    pub fn stalled(&mut self, now: Duration, work: bool, output: bool) -> bool {
        if output || !work {
            self.blocked = None;
            return false;
        }
        let start = *self.blocked.get_or_insert(now);
        now.saturating_sub(start) >= Duration::from_millis(280)
    }
    pub fn retry(&mut self, now: Duration) -> bool {
        self.blocked = None;
        while self
            .attempts
            .front()
            .is_some_and(|&t| now.saturating_sub(t) >= Duration::from_secs(10))
        {
            self.attempts.pop_front();
        }
        if self.attempts.len() >= 2 {
            return false;
        }
        self.attempts.push_back(now);
        true
    }
}

#[derive(Default)]
pub struct Timestamps(VecDeque<(u64, View)>);
impl Timestamps {
    pub fn record(&mut self, pts_us: u64, view: View) {
        if self.0.len() >= 32 {
            self.0.pop_front();
        }
        self.0.push_back((pts_us, view));
    }
    pub fn latch(&mut self, stamp: Duration) -> Option<View> {
        let stamp = u64::try_from(stamp.as_micros()).ok()?;
        while self.0.front().is_some_and(|x| x.0 < stamp) {
            self.0.pop_front();
        }
        self.0.front().filter(|x| x.0 == stamp).map(|x| x.1)
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

#[derive(Default)]
pub struct History<T>(VecDeque<(u32, Duration, T)>);
impl<T: Copy> History<T> {
    pub fn push(&mut self, seq: u32, at: Duration, data: T) {
        if self.0.len() >= 48 {
            self.0.pop_front();
        }
        self.0.push_back((seq, at, data));
    }
    pub fn find(&self, seq: u32, now: Duration) -> Option<T> {
        let &(_, at, data) = self.0.iter().rev().find(|it| it.0 == seq)?;
        (now.checked_sub(at)? <= Duration::from_millis(260)).then_some(data)
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

#[derive(Default)]
pub struct ExitChord {
    held: f32,
    menu_held: f32,
    tap_left: f32,
}
impl ExitChord {
    // A held menu is a local escape. Only a short press reaches the
    // dashboard. Stretch it over several datagrams in case one is lost.
    pub fn update(&mut self, hands: &mut [Controller; 2], menu: bool, dt: f32) -> bool {
        let dt = dt.clamp(0., 0.06);
        hands[0].buttons &= !buttons::MENU;
        if menu {
            self.menu_held += dt;
            self.tap_left = 0.;
        } else if self.menu_held > 0. {
            self.tap_left = if self.menu_held < 1. { 0.09 } else { 0. };
            self.menu_held = 0.;
        }
        if self.tap_left > 0. {
            if hands[0].buttons & buttons::TRACKED != 0 {
                hands[0].buttons |= buttons::MENU;
            }
            self.tap_left -= dt;
        }
        let mask = buttons::STICK | buttons::TRACKED;
        if hands.iter().all(|h| h.buttons & mask == mask) {
            self.held += dt;
        } else {
            self.held = 0.;
        }
        self.menu_held >= 1.0 || self.held >= 1.5
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decoder_watch_excludes_idle_time_and_limits_retries() {
        let ms = Duration::from_millis;
        let mut w = DecoderWatch::default();
        for t in 0..800 {
            assert!(!w.stalled(ms(t), false, false));
        }
        assert!(!w.stalled(ms(810), true, false));
        assert!(!w.stalled(ms(1050), true, true));
        assert!(!w.stalled(ms(1060), true, false));
        assert!(w.stalled(ms(1340), true, false));
        assert!(w.retry(ms(1340)));
        assert!(w.retry(ms(2400)));
        assert!(!w.retry(ms(4600)));
        assert!(w.retry(ms(11340)));
    }
    #[test]
    fn surface_retries_until_the_actual_buffer_has_arrived() {
        assert!(!needs_latch(0, Duration::ZERO));
        assert!(needs_latch(8_000, Duration::from_micros(7_999)));
        assert!(!needs_latch(8_000, Duration::from_nanos(8_000_123)));
        assert!(needs_latch(20_000, Duration::from_micros(8_000)));
    }
    #[test]
    fn latched_stereo_uses_its_own_pose_after_frame_skips() {
        let mut frames = Timestamps::default();
        for seq in 0..42 {
            frames.record(
                seq as u64 * 1000,
                View {
                    seq,
                    rotation: orbit_pcvr::IDENTITY,
                },
            );
        }
        assert!(frames.latch(Duration::from_millis(1)).is_none());
        assert_eq!(frames.latch(Duration::from_millis(39)).unwrap().seq, 39);
        assert!(frames.latch(Duration::from_millis(38)).is_none());
        assert_eq!(frames.latch(Duration::from_millis(41)).unwrap().seq, 41);
        frames.clear();
        assert!(frames.latch(Duration::from_millis(41)).is_none());
    }
    #[test]
    fn late_or_pre_recenter_views_expire() {
        let mut h = History::default();
        h.push(2, Duration::ZERO, 9);
        assert_eq!(h.find(2, Duration::from_millis(74)), Some(9));
        assert_eq!(h.find(2, Duration::from_millis(500)), None);
        h.clear();
        assert_eq!(h.find(2, Duration::from_millis(74)), None);
    }
    #[test]
    fn tap_opens_dashboard_and_hold_is_not_forwarded() {
        let mut hands = [Controller {
            buttons: buttons::TRACKED,
            ..Default::default()
        }; 2];
        let mut exit = ExitChord::default();
        for _ in 0..15 {
            assert!(!exit.update(&mut hands, true, 0.014));
            assert_eq!(hands[0].buttons & buttons::MENU, 0);
        }
        let mut forwarded = 0;
        for _ in 0..12 {
            assert!(!exit.update(&mut hands, false, 0.014));
            forwarded += usize::from(hands[0].buttons & buttons::MENU != 0);
        }
        assert!((5..=8).contains(&forwarded));
        for n in 1..=72 {
            assert_eq!(exit.update(&mut hands, true, 0.014), n == 72);
            assert_eq!(hands[0].buttons & buttons::MENU, 0);
        }
        assert!(!exit.update(&mut hands, false, 0.014));
        assert_eq!(hands[0].buttons & buttons::MENU, 0);
    }
    #[test]
    fn exit_requires_continuous_two_hand_hold() {
        let mut exit = ExitChord::default();
        let mut hands = [Controller {
            buttons: buttons::TRACKED | buttons::STICK,
            ..Controller::default()
        }; 2];
        for _ in 0..90 {
            assert!(!exit.update(&mut hands, false, 1. / 72.));
        }
        hands[0].buttons = 0;
        assert!(!exit.update(&mut hands, false, 4.));
        hands[0] = hands[1];
        for _ in 0..100 {
            assert!(!exit.update(&mut hands, false, 1. / 72.));
        }
        assert!((0..10).any(|_| exit.update(&mut hands, false, 1. / 72.)));
    }
}
