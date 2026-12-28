//! Align a second OpenXR hand source to the last directly seen palm.
use super::{Joint, Quat, Vec3};
#[derive(Clone, Copy, Default)]
pub struct Marker {
    pub position: Vec3,
    pub orientation: Option<Quat>,
}
#[derive(Clone, Copy, Default)]
pub struct Points {
    pub palm: Option<Marker>,
    pub wrist: Option<Marker>,
}
#[derive(Default)]
pub struct Fit(Option<(Joint, Points)>);
impl Fit {
    pub fn bind(&mut self, measured: Joint, pair: Points) {
        self.0 = Some((measured, pair));
    }
    pub fn palm(&self, pair: Points) -> Option<Joint> {
        let (measured, reference) = self.0?;
        // Use the relative change for the same landmark in the same source.
        // This cancels differences in neutral joint axes and wrist offsets.
        for (start, now) in [(reference.palm, pair.palm), (reference.wrist, pair.wrist)] {
            let Some((a, b)) = start.zip(now) else {
                continue;
            };
            if !a.position.is_finite()
                || !b.position.is_finite()
                || a.position.distance(measured.position) > 0.21
                || b.position.distance(a.position) > 1.3
            {
                continue;
            }
            let turn = match a.orientation.zip(b.orientation) {
                Some((p, q)) if p.is_normalized() && q.is_normalized() => {
                    (q * p.conjugate()).normalize()
                }
                _ => Quat::IDENTITY,
            };
            return Some(Joint {
                position: b.position + turn * (measured.position - a.position),
                orientation: (turn * measured.orientation).normalize(),
            });
        }
        // Some runtimes activate their secondary source only after a loss.
        // Never use an unpaired wrist as an absolute palm.
        let p = pair.palm?;
        (reference.palm.is_none()
            && p.position.is_finite()
            && p.position.distance(measured.position) <= 0.18)
            .then_some(Joint {
                position: p.position,
                orientation: p
                    .orientation
                    .filter(|q| q.is_normalized())
                    .unwrap_or(measured.orientation),
            })
    }
}

#[derive(Default)]
pub struct Sources {
    wide: Fit,
    backup: Fit,
    pub local: bool,
}
impl Sources {
    pub fn bind(&mut self, measured: Joint, wide: Points, backup: Option<Points>) {
        self.wide.bind(measured, wide);
        self.backup = Fit::default();
        if let Some(pair) = backup {
            self.backup.bind(measured, pair);
        }
        self.local = false;
    }
    pub fn choose(
        &mut self,
        wide: Points,
        backup: Option<Points>,
        accept: impl Fn(Joint) -> bool,
    ) -> Option<Joint> {
        self.local = false;
        let direct = self.wide.palm(wide);
        if direct.is_some_and(&accept) {
            return direct;
        }
        if let (Some((_, reference)), Some(mut pair)) = (&self.backup.0, backup) {
            // Backup may not introduce a new hand or use an unpaired palm.
            if reference.palm.is_none() {
                pair.palm = None;
            }
            if let Some(p) = self.backup.palm(pair)
                && accept(p)
            {
                self.local = true;
                return Some(p);
            }
        }
        // Let Delivery handle a discontinuity differently from a skipped read.
        direct
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_reserve_follows_a_paired_wrist_only_while_wide_is_missing_or_invalid() {
        let mut sources = Sources::default();
        let base = Joint {
            position: Vec3::new(0.18, 1.3, -0.5),
            orientation: Quat::IDENTITY,
        };
        let point = |x| Points {
            wrist: Some(Marker {
                position: base.position + Vec3::new(x, 0., 0.06),
                orientation: None,
            }),
            ..Default::default()
        };
        let empty = Points::default();
        let accept = |p: Joint| p.position.distance(base.position) < 0.18;
        assert!(sources.choose(empty, Some(point(0.)), accept).is_none());
        sources.bind(base, point(0.), Some(point(0.03)));
        let p = sources
            .choose(point(0.01), Some(point(0.07)), accept)
            .unwrap();
        assert!(!sources.local);
        assert!((p.position.x - base.position.x - 0.01).abs() < 0.0001);
        for unavailable in [empty, point(0.55)] {
            let p = sources
                .choose(unavailable, Some(point(0.07)), accept)
                .expect("dropped fallback");
            assert!(sources.local);
            assert!((p.position.x - base.position.x - 0.04).abs() < 0.0001);
        }
        sources.bind(base, point(0.), None);
        assert!(sources.choose(empty, Some(point(0.09)), accept).is_none());
        assert!(!sources.local);
    }
    #[test]
    fn a_wrist_without_a_valid_rotation_can_carry_the_last_hand() {
        let mut f = Fit::default();
        let real = Joint {
            position: Vec3::new(0.16, 1.3, -0.5),
            orientation: Quat::from_rotation_x(0.4),
        };
        let point = |x| Points {
            wrist: Some(Marker {
                position: real.position + Vec3::new(x, 0., 0.06),
                orientation: None,
            }),
            ..Default::default()
        };
        assert!(f.palm(point(0.)).is_none());
        f.bind(real, point(0.));
        let p = f.palm(point(0.08)).expect("lost valid wrist translation");
        assert!(p.position.distance(real.position + Vec3::X * 0.08) < 1.0e-5);
        assert_eq!(p.orientation, real.orientation);
        assert!(f.palm(Points::default()).is_none());
        assert!(f.palm(point(f32::NAN)).is_none());
    }
    #[test]
    fn wide_source_offset_and_axes_cannot_jump_at_handoff() {
        let mut f = Fit::default();
        let real = Joint {
            position: Vec3::new(-0.2, 1.3, -0.5),
            orientation: Quat::from_rotation_z(1.6),
        };
        let offset = Vec3::new(0.02, -0.03, 0.);
        let point = |q: Quat| Points {
            palm: Some(Marker {
                position: real.position + q * offset,
                orientation: Some(q * Quat::from_rotation_y(1.)),
            }),
            ..Default::default()
        };
        f.bind(real, point(Quat::IDENTITY));
        let rot = Quat::from_rotation_x(0.18);
        let p = f.palm(point(rot)).unwrap();
        assert!(p.position.distance(real.position) < 1.0e-5);
        assert!(p.orientation.angle_between(rot * real.orientation) < 0.001);
        let bad = Points {
            palm: Some(Marker {
                position: Vec3::ONE,
                orientation: Some(Quat::IDENTITY),
            }),
            wrist: None,
        };
        f.bind(real, bad);
        assert!(f.palm(bad).is_none());
    }
}
