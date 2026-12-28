//! One gate per approved source. Only an unchanged window identity may
//! return from a transient interruption. A replacement needs new consent.
use super::{Area, Interruption, Quality};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub shown: bool,
    pub quality: Quality,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            shown: true,
            quality: Quality::Native,
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Change {
    pub panel: u8,
    pub through: u32,
    pub state: Result<Area, Interruption>,
}
pub(super) struct Gate {
    panel: u8,
    tx: mpsc::Sender<Change>,
    last: Option<Result<Area, Interruption>>,
    pending: Option<(i32, i32, Instant)>,
}
impl Gate {
    pub fn new(panel: u8, tx: mpsc::Sender<Change>) -> Self {
        Self {
            panel,
            tx,
            last: None,
            pending: None,
        }
    }
    /// Ignore position changes. A moving or resizing Windows window can
    /// produce a new client rectangle every tick during a drag.
    pub fn inspect(
        &mut self,
        expected: Area,
        found: Result<Area, Interruption>,
        now: Instant,
    ) -> Result<Area, Interruption> {
        let ready = match found {
            Err(issue) => Err(issue),
            Ok(a) if a.width == expected.width && a.height == expected.height => Ok(a),
            Ok(a) => {
                let stable = self.pending.is_some_and(|(w, h, since)| {
                    w == a.width
                        && h == a.height
                        && now.saturating_duration_since(since) >= Duration::from_millis(220)
                });
                if !stable {
                    if self
                        .pending
                        .is_none_or(|(w, h, _)| w != a.width || h != a.height)
                    {
                        self.pending = Some((a.width, a.height, now));
                    }
                    return Err(Interruption::Resizing);
                }
                Ok(a)
            }
        };
        self.pending = None;
        ready
    }
    pub async fn change(
        &mut self,
        through: u32,
        state: Result<Area, Interruption>,
    ) -> anyhow::Result<()> {
        if self.last == Some(state) {
            return Ok(());
        }
        self.tx
            .send(Change {
                panel: self.panel,
                through,
                state,
            })
            .await?;
        self.last = Some(state);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn area(width: i32) -> Area {
        Area {
            left: -1900,
            top: 15,
            width,
            height: 800,
        }
    }
    #[tokio::test]
    async fn resize_waits_for_stable_dimensions_without_flooding_control() {
        let (tx, mut rx) = mpsc::channel(8);
        let mut gate = Gate::new(1, tx);
        let base = area(1200);
        let time = Instant::now();
        for n in 0..15 {
            let found = area(1205 + n * 10);
            let state = gate.inspect(base, Ok(found), time + Duration::from_millis(n as u64 * 40));
            assert_eq!(state, Err(Interruption::Resizing));
            gate.change(7, state).await.unwrap();
        }
        let m = rx.recv().await.unwrap();
        assert_eq!(
            (m.panel, m.through, m.state),
            (1, 7, Err(Interruption::Resizing))
        );
        assert!(rx.try_recv().is_err());
        let final_size = area(1345);
        let ready = gate.inspect(base, Ok(final_size), time + Duration::from_millis(800));
        assert_eq!(ready, Ok(final_size));
        gate.change(8, ready).await.unwrap();
        assert_eq!(rx.recv().await.unwrap().state, Ok(final_size));
        let moved = Area {
            left: 100,
            ..final_size
        };
        assert_eq!(gate.inspect(final_size, Ok(moved), time), Ok(moved));
    }
    #[test]
    fn hidden_window_can_return_but_closed_or_protected_is_final() {
        let (tx, _) = mpsc::channel(1);
        let mut gate = Gate::new(2, tx);
        let t = Instant::now();
        let same = area(1100);
        assert!(
            !gate
                .inspect(same, Err(Interruption::Minimized), t)
                .unwrap_err()
                .terminal()
        );
        assert_eq!(gate.inspect(same, Ok(same), t), Ok(same));
        for err in [
            Interruption::Closed,
            Interruption::Protected,
            Interruption::DisplayChanged,
            Interruption::Capture,
        ] {
            assert!(gate.inspect(same, Err(err), t).unwrap_err().terminal());
        }
    }
}
