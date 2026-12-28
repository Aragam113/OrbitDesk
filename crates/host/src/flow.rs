//! Application-level latency budget in addition to QUIC byte flow control.
//! Receipts have implicit ordinals on each ordered video stream. Losing a
//! receipt is harmless because the next reports the entire contiguous prefix.
use orbit_wire::media::Receipt;
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};
use tokio::{sync::watch, time::timeout};

/// Timestamp at datagram arrival, before the next render/encoder tick.
/// Sampling at the next call to ready() would count idle GPU time as Wi-Fi.
#[derive(Clone, Copy)]
pub(crate) struct Progress {
    receipt: Receipt,
    at: Instant,
}
impl Progress {
    pub fn publish(tx: &watch::Sender<Self>, receipt: Receipt) {
        // Repeated reports must never make the apparent arrival time later,
        // even while the sender is occupied with another large frame.
        tx.send_if_modified(|current| {
            let last = current.receipt;
            if last.generation == receipt.generation && last.through == receipt.through {
                if receipt.need_key && !last.need_key {
                    current.receipt.need_key = true;
                    return true;
                }
                return false;
            }
            *current = receipt.into();
            true
        });
    }
}
impl Default for Progress {
    fn default() -> Self {
        Receipt::default().into()
    }
}
impl From<Receipt> for Progress {
    fn from(receipt: Receipt) -> Self {
        Self {
            receipt,
            at: Instant::now(),
        }
    }
}

#[derive(Default, Debug, Clone, Copy)]
pub(crate) struct Deliveries {
    // Successful completion ages in 4 ms bins. The final bucket saturates.
    bins: [u16; 32],
    pub bytes: u64,
    pub count: u32,
    pub skipped: u32,
    pub stale: u32,
}
impl Deliveries {
    pub fn record(&mut self, time: Duration, bytes: usize) {
        let i = time.as_micros().saturating_sub(1) / 4000;
        let bin = &mut self.bins[i.min(31) as usize];
        *bin = bin.saturating_add(1);
        self.bytes += bytes as u64;
        self.count += 1;
    }
    pub fn merge(&mut self, other: Self) {
        self.bytes += other.bytes;
        self.count += other.count;
        self.skipped += other.skipped;
        self.stale += other.stale;
        for (total, x) in self.bins.iter_mut().zip(other.bins) {
            *total = total.saturating_add(x);
        }
    }
    pub fn late_cluster(&self) -> bool {
        // At least a quarter of eight or more samples above 32 ms.
        self.count >= 8
            && self.bins[8..].iter().map(|&n| u32::from(n)).sum::<u32>() * 4 >= self.count
    }
    pub fn p95_ms(self) -> u16 {
        if self.count == 0 {
            return 0;
        }
        let mut rank = (self.count * 95).div_ceil(100);
        for (i, n) in self.bins.into_iter().enumerate() {
            rank = rank.saturating_sub(n.into());
            if rank == 0 {
                return (i as u16 + 1) * 4;
            }
        }
        128
    }
}

pub enum Decision {
    Send,
    RequestKey,
    Reset,
}

pub struct Window {
    panel: u8,
    generation: u32,
    limit: usize,
    deadline_ms: [u64; 2],
    acked: u32,
    outstanding: VecDeque<(Instant, usize)>,
    pending_bytes: usize,
    stereo: bool,
    pub delivered: Deliveries,
    key_at: Option<usize>,
    need_key: bool,
}
impl Window {
    pub fn new(panel: u8, fps: u8) -> Self {
        let limit = (fps as usize * 80).div_ceil(1000).clamp(3, 8);
        Self {
            panel,
            generation: 0,
            limit,
            deadline_ms: [145, 340],
            acked: 0,
            outstanding: VecDeque::with_capacity(limit),
            pending_bytes: 0,
            stereo: false,
            delivered: Deliveries::default(),
            key_at: None,
            need_key: false,
        }
    }
    // Head tracking is interactive. At 72 Hz four outstanding frames
    // cover the measured 20–35 ms p95 ACK and leave one interval of slack.
    // The desktop retains its original, longer transfer budget.
    pub fn stereo(fps: u8) -> Self {
        let mut this = Self::new(0, fps);
        this.limit = (fps as usize * 50).div_ceil(1000).clamp(3, 5);
        this.deadline_ms = [82, 155];
        this.stereo = true;
        this
    }
    pub fn restart(&mut self, generation: u32) {
        self.generation = generation;
        self.acked = 0;
        self.outstanding.clear();
        self.pending_bytes = 0;
        self.need_key = false;
        self.key_at = None;
    }
    pub fn sent(&mut self, at: Instant, key: bool) {
        self.sent_bytes(at, key, 0)
    }
    pub fn sent_bytes(&mut self, at: Instant, key: bool, bytes: usize) {
        if key {
            self.need_key = false;
            self.key_at = Some(self.outstanding.len() + 1);
        }
        self.outstanding.push_back((at, bytes));
        self.pending_bytes += bytes;
    }
    fn receive(&mut self, progress: impl Into<Progress>) {
        let Progress { receipt: r, at } = progress.into();
        if r.panel != self.panel || r.generation != self.generation {
            return;
        }
        let n = r.through.wrapping_sub(self.acked) as usize;
        // The decoder may lose sync after the receipt but before the next
        // frame. A repeated ordinal can request a key, never free extra bytes.
        if n == 0 && r.need_key && self.key_at.is_none() {
            self.need_key = true;
        }
        if n == 0 || n > self.outstanding.len() {
            return;
        }
        self.key_at = self
            .key_at
            .and_then(|i| i.checked_sub(n))
            .filter(|&i| i != 0);
        // A cumulative ACK only timestamps the most recent packet. Older
        // packets may have been confirmed earlier by a lost datagram.
        let age = at.saturating_duration_since(self.outstanding[n - 1].0);
        let mut bytes = 0;
        for (_, size) in self.outstanding.drain(..n) {
            self.pending_bytes -= size;
            bytes += size;
        }
        if self.stereo {
            self.delivered.record(age, bytes);
        }
        self.acked = r.through;
        // One new IDR request is sufficient. No repeated restart on every
        // old receipt arriving while that picture is still in flight.
        self.need_key = r.need_key && self.key_at.is_none();
    }
    fn budget(&self) -> Option<Duration> {
        let (oldest, _) = self.outstanding.front()?;
        let limit = Duration::from_millis(self.deadline_ms[usize::from(self.key_at.is_some())]);
        Some(limit.saturating_sub(oldest.elapsed()))
    }
    pub async fn ready(&mut self, ack: &mut watch::Receiver<Progress>) -> Decision {
        self.ready_for(ack, 0, 0, false).await
    }
    /// Cap VR data in flight by playback time as well as by frame count.
    /// Always admit the first frame, even a large key after reconfiguration.
    pub async fn ready_for(
        &mut self,
        ack: &mut watch::Receiver<Progress>,
        bytes: usize,
        kbps: u32,
        key: bool,
    ) -> Decision {
        let cap = kbps.max(20_000) as usize * 48 / 8;
        loop {
            self.receive(*ack.borrow_and_update());
            let left = self.budget();
            if self.stereo && left.is_some_and(|d| d.is_zero()) {
                return Decision::Reset;
            }
            if self.need_key && !key {
                return Decision::RequestKey;
            }
            if self.outstanding.len() < self.limit
                && (!self.stereo
                    || self.outstanding.is_empty()
                    || self.pending_bytes.saturating_add(bytes) <= cap)
            {
                return Decision::Send;
            }
            let Some(left) = left else {
                return Decision::Send;
            };
            if left.is_zero() || !matches!(timeout(left, ack.changed()).await, Ok(Ok(()))) {
                return Decision::Reset;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn missing_ack_on_one_delta_never_releases_a_stale_burst() {
        let mut f = Window::stereo(72);
        f.restart(2);
        f.sent(Instant::now() - Duration::from_millis(100), false);
        let (_tx, mut rx) = watch::channel(Progress::default());
        assert!(matches!(f.ready(&mut rx).await, Decision::Reset));
    }
    #[tokio::test]
    async fn stereo_stops_stale_burst_earlier_than_the_desktop() {
        let mut stereo = Window::stereo(72);
        let mut desktop = Window::new(0, 72);
        let (_, mut rx) = watch::channel(Progress::default());
        let past = Instant::now() - Duration::from_millis(95);
        for pending in [&mut stereo, &mut desktop] {
            pending.restart(7);
            for _ in 0..4 {
                pending.sent(past, false);
            }
        }
        assert_eq!(stereo.budget(), Some(Duration::ZERO));
        assert!(matches!(stereo.ready(&mut rx).await, Decision::Reset));
        assert!(matches!(desktop.ready(&mut rx).await, Decision::Send));
        stereo.restart(8);
        for i in 0..4 {
            stereo.sent(if i == 3 { Instant::now() } else { past }, i == 0);
        }
        assert!(stereo.budget().is_some_and(|t| !t.is_zero()));
        stereo.receive(Receipt {
            panel: 0,
            generation: 8,
            through: 3,
            need_key: false,
        });
        assert!(matches!(stereo.ready(&mut rx).await, Decision::Send));
        assert_eq!(stereo.outstanding.len(), 1);
    }
    #[tokio::test]
    async fn byte_budget_releases_only_contiguous_progress_and_never_deadlocks_idr() {
        let mut f = Window::stereo(72);
        f.restart(9);
        let (tx, mut rx) = watch::channel(Progress::default());
        assert!(matches!(
            f.ready_for(&mut rx, 4_000_000, 20_000, true).await,
            Decision::Send
        ));
        f.sent_bytes(Instant::now(), true, 4_000_000);
        assert!(
            timeout(
                Duration::from_millis(3),
                f.ready_for(&mut rx, 60_000, 20_000, false)
            )
            .await
            .is_err()
        );
        let mut r = Receipt {
            panel: 0,
            generation: 9,
            through: 1,
            need_key: false,
        };
        tx.send_replace(r.into());
        assert!(matches!(
            f.ready_for(&mut rx, 60_000, 20_000, false).await,
            Decision::Send
        ));
        assert_eq!(f.pending_bytes, 0);
        f.sent_bytes(Instant::now(), false, 60_000);
        f.sent_bytes(Instant::now(), false, 57_000);
        r.through = 4;
        f.receive(r);
        assert_eq!(f.pending_bytes, 117_000);
        r.through = 2;
        tx.send_replace(r.into());
        assert!(matches!(
            f.ready_for(&mut rx, 63_000, 20_000, false).await,
            Decision::Send
        ));
        assert_eq!(f.pending_bytes, 57_000);
        f.restart(10);
        assert_eq!(f.pending_bytes, 0);
    }
    #[test]
    fn cumulative_ack_measures_latest_completion_without_gpu_wait() {
        let mut f = Window::stereo(72);
        f.restart(1);
        let now = Instant::now();
        f.sent_bytes(now - Duration::from_millis(120), true, 1_000_000);
        f.sent_bytes(now - Duration::from_millis(55), false, 300_000);
        let r = Receipt {
            panel: 0,
            generation: 1,
            through: 2,
            need_key: false,
        };
        f.receive(Progress {
            receipt: r,
            at: now - Duration::from_millis(50),
        });
        f.receive(r);
        assert_eq!(f.delivered.p95_ms(), 8);
        assert_eq!(f.delivered.count, 1);
        assert_eq!(f.delivered.bytes, 1_300_000);
        for _ in 0..18 {
            f.delivered.record(Duration::from_millis(1), 1000)
        }
        f.delivered.record(Duration::from_millis(140), 1000);
        assert_eq!(f.delivered.p95_ms(), 8);
    }

    #[tokio::test]
    async fn stale_or_forged_progress_cannot_open_another_feed() {
        let mut f = Window::new(0, 30);
        f.restart(4);
        for i in 0..3 {
            f.sent(Instant::now() - Duration::from_secs(2), i == 0);
        }
        let ack = Receipt {
            panel: 0,
            generation: 4,
            through: 3,
            need_key: false,
        };
        f.receive(Receipt { through: 4, ..ack });
        f.receive(Receipt { panel: 2, ..ack });
        f.receive(Receipt {
            generation: 3,
            ..ack
        });
        let (tx, mut rx) = watch::channel(Progress::default());
        assert!(matches!(f.ready(&mut rx).await, Decision::Reset));
        tx.send_replace(ack.into());
        assert!(matches!(f.ready(&mut rx).await, Decision::Send));
        assert!(f.outstanding.is_empty());
    }
    #[test]
    fn repeat_keeps_first_arrival_but_can_add_a_key_request() {
        let (tx, mut rx) = watch::channel(Progress::default());
        let r = Receipt {
            panel: 0,
            generation: 6,
            through: 9,
            need_key: false,
        };
        Progress::publish(&tx, r);
        let at = rx.borrow_and_update().at;
        Progress::publish(&tx, r);
        assert!(!rx.has_changed().unwrap());
        Progress::publish(
            &tx,
            Receipt {
                need_key: true,
                ..r
            },
        );
        assert!(rx.has_changed().unwrap());
        assert_eq!(rx.borrow().at, at);
        assert!(rx.borrow().receipt.need_key);
    }
    #[test]
    fn decoder_retry_requests_a_key_without_releasing_another_frame() {
        let mut f = Window::stereo(72);
        f.restart(7);
        let mut ack = Receipt {
            panel: 0,
            generation: 7,
            through: 1,
            need_key: false,
        };
        f.sent_bytes(Instant::now(), true, 5000);
        f.receive(ack);
        f.sent_bytes(Instant::now(), false, 1200);
        ack.need_key = true;
        f.receive(ack);
        assert!(f.need_key);
        assert_eq!(f.pending_bytes, 1200);
        f.sent_bytes(Instant::now(), true, 6000);
        f.receive(ack);
        assert!(!f.need_key);
        assert_eq!(f.pending_bytes, 7200);
    }
    #[test]
    fn cumulative_progress_and_key_recovery() {
        let mut f = Window::new(1, 90);
        f.restart(9);
        let ack = |through, need_key| Receipt {
            panel: 1,
            generation: 9,
            through,
            need_key,
        };
        for i in 0..8 {
            f.sent(Instant::now(), i == 0)
        }
        f.receive(ack(4, false));
        f.receive(ack(2, false));
        assert_eq!(f.outstanding.len(), 4);
        f.receive(ack(5, true));
        assert!(f.need_key);
        f.sent(Instant::now(), true);
        f.receive(ack(8, true));
        assert!(!f.need_key);
        f.receive(ack(9, false));
        assert!(f.key_at.is_none());
        f.restart(10);
        f.receive(ack(10, true));
        assert!(!f.need_key);
    }
}
