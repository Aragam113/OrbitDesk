//! In-memory diagnostics for one stream. Only the driver can confirm a
//! skeleton. Receiving a Quest datagram alone must never light up a hand.
use orbit_pcvr::ipc::{DriverInput, HandStatus};

#[derive(Default, Debug, Clone, Copy)]
pub struct SessionReport {
    pub hands: [HandReport; 2],
    pub seconds: u32,
    pub slow_seconds: u32,
    pub fps_total: u64,
    pub resets: u32,
    last_seq: Option<u32>,
}
#[derive(Default, Debug, Clone, Copy)]
pub struct HandReport {
    pub live: HandStatus,
    pub native: bool,
    pub emulated: bool,
    pub touch: bool,
    pub rejected: bool,
    /// Valid optical skeleton followed by no pose. Count once per gap.
    pub gaps: u32,
    minimum: [u32; 5],
    maximum: [u32; 5],
}
impl HandReport {
    pub fn changed(&self) -> usize {
        self.maximum
            .iter()
            .zip(self.minimum)
            .filter(|(hi, lo)| hi.saturating_sub(*lo) >= 14)
            .count()
    }
    fn observe(&mut self, reading: HandStatus) {
        if self.live.measured() && !reading.measured() && reading.source != HandStatus::TOUCH {
            self.gaps = self.gaps.saturating_add(1);
        }
        self.live = reading;
        if reading.measured() {
            if !self.native && !self.emulated {
                self.minimum = reading.bend;
                self.maximum = reading.bend;
            } else {
                for (i, d) in reading.bend.into_iter().enumerate() {
                    self.minimum[i] = self.minimum[i].min(d);
                    self.maximum[i] = self.maximum[i].max(d);
                }
            }
        }
        self.touch |= reading.source == HandStatus::TOUCH;
        self.native |= reading.source == HandStatus::HAND;
        self.emulated |= reading.source == HandStatus::EMULATED;
        self.rejected |= reading.source == HandStatus::REJECTED;
    }
}
impl SessionReport {
    pub fn input(&mut self, ack: Option<DriverInput>) {
        let Some(ack) = ack else {
            self.clear_live();
            return;
        };
        if self.last_seq == Some(ack.seq) {
            return;
        }
        self.last_seq = Some(ack.seq);
        for (h, reading) in self.hands.iter_mut().zip(ack.hands) {
            h.observe(reading);
        }
    }
    pub fn video(&mut self, fps: u16, resets: u32) {
        self.seconds += 1;
        self.slow_seconds += u32::from(fps < 60);
        self.fps_total += u64::from(fps);
        self.resets = resets;
    }
    pub fn clear_live(&mut self) {
        self.last_seq = None;
        for h in &mut self.hands {
            h.live = Default::default();
        }
    }
    pub fn available(&self) -> bool {
        self.seconds > 0
            || self
                .hands
                .iter()
                .any(|h| h.native || h.emulated || h.touch || h.rejected)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn driver_only_counts_a_gap_once_and_never_counts_pause_or_touch() {
        let mut r = SessionReport::default();
        let mut d = DriverInput::default();
        for (i, source) in [
            HandStatus::HAND,
            0,
            0,
            HandStatus::HAND,
            HandStatus::TOUCH,
            HandStatus::HAND,
        ]
        .into_iter()
        .enumerate()
        {
            d.seq = i as u32;
            d.hands[0].source = source;
            d.hands[1].source = HandStatus::HAND;
            r.input(Some(d));
            r.input(Some(d));
        }
        r.input(None);
        d.seq += 1;
        d.hands[0].source = 0;
        r.input(Some(d));
        assert_eq!(r.hands.map(|h| h.gaps), [1, 0]);
    }

    #[test]
    fn touch_and_invalid_poses_do_not_count_as_finger_motion() {
        let mut r = SessionReport::default();
        assert!(!r.available());
        let h = &mut r.hands[0];
        let input = |source, bend| HandStatus { source, bend };
        h.observe(input(HandStatus::TOUCH, [0; 5]));
        h.observe(input(HandStatus::REJECTED, [90; 5]));
        h.observe(input(HandStatus::HAND, [60; 5]));
        assert_eq!(h.changed(), 0);
        h.observe(input(0, [0; 5]));
        h.observe(input(HandStatus::HAND, [62, 95, 60, 55, 5]));
        assert_eq!(h.changed(), 2);
        r.clear_live();
        assert_eq!(r.hands[0].live.source, 0);
        assert!(r.available() && r.hands[0].native && r.hands[0].rejected);
        assert_eq!(r.hands[0].changed(), 2);
        assert_eq!(r.hands[1].changed(), 0);
        r.video(72, 0);
        r.video(44, 1);
        assert_eq!((r.seconds, r.slow_seconds, r.resets), (2, 1, 1));
    }
}
