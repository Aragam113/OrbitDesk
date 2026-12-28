use std::time::{Duration, Instant};

/// Map the two Android monotonic timestamp streams onto one Windows playout
/// clock. Keep about three 20 ms audio packets in reserve for Wi-Fi jitter.
#[derive(Default)]
pub(super) struct Timeline {
    anchor: Option<(u64, Instant)>,
}
impl Timeline {
    pub fn schedule(&mut self, pts: u64, now: Instant) -> Instant {
        const LATENCY: Duration = Duration::from_millis(72);
        let (base, time) = self.anchor.unwrap_or((pts, now));
        let offset = Duration::from_micros(pts.abs_diff(base));
        let origin = if pts >= base {
            time.checked_add(offset)
        } else {
            time.checked_sub(offset)
        };
        // A sender can restart its clock after suspend. Never let a bogus
        // timestamp create an unbounded delay or a long catch-up period.
        let mapped = origin
            .filter(|t| {
                t.saturating_duration_since(now)
                    .max(now.saturating_duration_since(*t))
                    < Duration::from_millis(450)
            })
            .map(|t| t.min(now + Duration::from_millis(1)))
            .unwrap_or(now);
        self.anchor = Some((pts, mapped));
        mapped + LATENCY
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn presentation_tolerates_jitter_and_timestamp_discontinuity() {
        let mut clock = Timeline::default();
        let now = Instant::now();
        let a = clock.schedule(800000, now);
        let v = clock.schedule(810000, now + Duration::from_millis(38));
        assert_eq!(v - a, Duration::from_millis(10));
        for pts in [u64::MAX, 0, 5000000] {
            let target = clock.schedule(pts, now);
            assert!(target >= now && target - now <= Duration::from_millis(74));
        }
    }
}
