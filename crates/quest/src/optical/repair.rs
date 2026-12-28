//! Fill a few missing points in a *currently tracked* hand. A successful
//! repair never refreshes its reference. No prior in a different space.
use super::{Joint, Measurement};
use std::time::Duration;

struct Reference {
    at: Duration,
    joints: [Joint; 26],
    valid: [bool; 26],
}
#[derive(Default)]
pub struct JointHistory {
    reference: Option<Reference>,
    repaired: bool,
}
impl JointHistory {
    pub fn repaired(&self) -> bool {
        self.repaired
    }
    pub fn resolve(
        &mut self,
        mut data: Measurement,
        side: usize,
        now: Duration,
    ) -> Result<[Joint; 26], &'static str> {
        self.repaired = false;
        let real: [bool; 26] = std::array::from_fn(|i| {
            data.tracked[i] && data.positions[i].is_some_and(|p| p.is_finite())
        });
        let strong = [0, 1, 6, 7, 11, 12, 16, 17, 21, 22]
            .iter()
            .filter(|&&i| real[i])
            .count()
            >= 4;
        let reason = match data.joints(side) {
            Ok(joints) => {
                if strong && (real[0] || real[1]) {
                    self.reference = Some(Reference {
                        at: now,
                        joints,
                        valid: real,
                    });
                }
                return Ok(joints);
            }
            Err(reason @ ("joint" | "wrist" | "palm")) if strong => reason,
            Err(e) => return Err(e),
        };
        let prev = self
            .reference
            .as_ref()
            .filter(|reference| {
                now.checked_sub(reference.at)
                    .is_some_and(|age| age <= Duration::from_millis(110))
            })
            .ok_or(reason)?;
        let mut count = 0;
        for i in 1..26 {
            // Tips have their own geometric fallback. Never substitute
            // a corrupt (NaN/outlier) measurement for a visibility loss.
            if matches!(i, 5 | 10 | 15 | 20 | 25) || data.positions[i].is_some() {
                continue;
            }
            count += 1;
            if count > 4 || !prev.valid[i] {
                return Err(reason);
            }
            let parent = match i {
                1 | 2 | 6 | 11 | 16 | 21 => 0,
                _ => i - 1,
            };
            // Express the last measured segment in a fresh parent frame.
            // A missing parent cannot be used to extrapolate another joint.
            let anchor = [parent, 0, 1]
                .into_iter()
                .find(|&j| {
                    real[j] && prev.valid[j] && data.rotations[j].is_some_and(|q| q.is_normalized())
                })
                .ok_or(reason)?;
            let base = data.positions[anchor].ok_or(reason)?;
            let orientation = data.rotations[anchor].ok_or(reason)?;
            let local = prev.joints[i].relative_to(prev.joints[anchor]);
            data.positions[i] = Some(base + orientation * local.position);
            data.rotations[i].get_or_insert_with(|| (orientation * local.orientation).normalize());
            data.tracked[i] = false;
        }
        let resolved = data.joints(side)?;
        self.repaired = count > 0;
        Ok(resolved)
    }
}
