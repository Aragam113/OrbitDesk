//! One metric surface for both eyes, laser picking, the stick pointer and
//! editor handles. Horizontal size means arc length, even when bent.
use super::{Hit, Plane, Pose};
use glam::{Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Curve {
    #[default]
    Flat,
    Gentle,
    Cinema,
}
impl Curve {
    pub fn angle(self) -> f32 {
        match self {
            Self::Flat => 0.,
            Self::Gentle => 36.0_f32.to_radians(),
            Self::Cinema => 66.0_f32.to_radians(),
        }
    }
    pub(super) fn offset(self, width: f32, u: f32) -> Vec3 {
        let arc = self.angle();
        if arc == 0. {
            return Vec3::X * (u * width);
        }
        let (s, c) = (u * arc).sin_cos();
        Vec3::new(s, 0., 1. - c) * (width / arc)
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Handle {
    Move,
    Left,
    Right,
    TopLeft,
    TopRight,
}
impl Handle {
    pub const CORNERS: [Self; 4] = [Self::Left, Self::Right, Self::TopLeft, Self::TopRight];
    pub const ALL: [Self; 5] = [
        Self::Move,
        Self::Left,
        Self::Right,
        Self::TopLeft,
        Self::TopRight,
    ];
    pub fn side(self) -> f32 {
        match self {
            Self::Move => 0.,
            Self::Left | Self::TopLeft => -1.,
            Self::Right | Self::TopRight => 1.,
        }
    }
    pub fn top(self) -> bool {
        matches!(self, Self::TopLeft | Self::TopRight)
    }
    pub fn uv(self) -> Vec2 {
        Vec2::new(0.5 + 0.5 * self.side(), if self.top() { 0. } else { 1. })
    }
}
impl Plane {
    pub fn point(self, uv: Vec2) -> Vec3 {
        let v = self.curve.offset(self.size.x, uv.x - 0.5) + Vec3::Y * ((0.5 - uv.y) * self.size.y);
        self.pose.position + self.pose.rotation * v
    }

    /// OpenXR's cylinder pose is its axis. Our pose is the centre pixel.
    pub fn compositor_pose(self) -> (Pose, f32) {
        let arc = self.curve.angle();
        let radius = if arc > 0. { self.size.x / arc } else { 0. };
        let mut pose = self.pose;
        pose.position += pose.rotation * Vec3::Z * radius;
        (pose, radius)
    }

    pub fn hit(self, ray: Pose) -> Option<Hit> {
        let inv = self.pose.rotation.conjugate();
        let start = inv * (ray.position - self.pose.position);
        let direction = inv * ray.forward();
        let arc = self.curve.angle();
        let (distance, x) = if arc == 0. {
            if direction.z >= -0.0001 {
                return None;
            }
            let d = -start.z / direction.z;
            (d, (start.x + direction.x * d) / self.size.x)
        } else {
            // Cylinder lies along +Y. The farther root is the inward-facing
            // surface. Reject the back and all of the unused circumference.
            let r = self.size.x / arc;
            let v = Vec2::new(start.x, start.z - r);
            let d = Vec2::new(direction.x, direction.z);
            let a = d.length_squared();
            let b = v.dot(d);
            let det = b * b - a * (v.length_squared() - r * r);
            if a < 1e-7 || det <= 1e-8 {
                return None;
            }
            let t = (-b + det.sqrt()) / a;
            let p = v + d * t;
            (t, p.x.atan2(-p.y) / arc)
        };
        if !(0.02..=20.).contains(&distance) {
            return None;
        }
        let y = -(start.y + direction.y * distance) / self.size.y;
        let uv = Vec2::splat(0.5) + Vec2::new(x, y);
        if !uv.cmpge(Vec2::splat(-0.00001)).all() || !uv.cmple(Vec2::splat(1.00001)).all() {
            return None;
        }
        Some(Hit {
            uv: uv.clamp(Vec2::ZERO, Vec2::ONE),
            distance,
        })
    }

    /// A comfortable hit region around each grip, extending *away* from
    /// the video so it cannot make a row of desktop pixels unreachable.
    pub fn handle(self, kind: Handle) -> Self {
        let side = kind.side();
        let rotation = self.pose.rotation * Quat::from_rotation_y(-0.5 * side * self.curve.angle());
        let (width, offset) = if kind == Handle::Move {
            (
                (self.size.x * 0.38).clamp(0.10, 0.42),
                Vec3::new(0., -0.054, 0.004),
            )
        } else {
            (
                0.124,
                Vec3::new(
                    -side * 0.021,
                    if kind.top() { 0.046 } else { -0.046 },
                    0.004,
                ),
            )
        };
        let position = self.point(kind.uv()) + rotation * offset;
        Self {
            pose: Pose { position, rotation },
            size: Vec2::new(width, 0.088),
            curve: Curve::Flat,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub panel: usize,
    pub handle: Option<Handle>,
    pub contact: Hit,
}
/// Choose the closest visible piece of geometry. A hidden control behind
/// another window must never steal a click from its foreground.
pub fn pick(screens: &[Option<Plane>], ray: Pose, locked: [bool; 3]) -> Option<Target> {
    let mut best: Option<Target> = None;
    for (panel, p) in screens.iter().enumerate() {
        let Some(p) = p else { continue };
        let mut test = |plane: Plane, handle: Option<Handle>| {
            if let Some(contact) = plane.hit(ray)
                && best.is_none_or(|t| contact.distance < t.contact.distance)
            {
                best = Some(Target {
                    panel,
                    handle,
                    contact,
                });
            }
        };
        test(*p, None);
        if !locked.get(panel).copied().unwrap_or(true) {
            for kind in Handle::ALL {
                test(p.handle(kind), Some(kind));
            }
        }
    }
    best
}

/// Scale about the corner diagonally opposite the held handle.
/// Compute from the original ray every frame, avoiding incremental drift.
#[derive(Clone, Copy, Debug)]
pub struct Resize {
    original: Plane,
    pivot: Vec3,
    contact: Vec3,
    diagonal: Vec3,
}
impl Resize {
    pub fn begin(original: Plane, kind: Handle, ray: Pose, distance: f32) -> Self {
        let pivot = original.point(Vec2::ONE - kind.uv());
        let diagonal = original.point(kind.uv()) - pivot;
        Self {
            original,
            pivot,
            contact: ray.position + ray.forward() * distance,
            diagonal,
        }
    }
    pub fn update(&self, ray: Pose) -> Option<Plane> {
        let dir = ray.forward();
        let normal = self.original.pose.rotation * Vec3::Z;
        let denom = dir.dot(normal);
        if denom > -0.035 {
            return None;
        }
        let t = (self.contact - ray.position).dot(normal) / denom;
        if !(0.02..=20.).contains(&t) {
            return None;
        }
        let delta = ray.position + dir * t - self.contact;
        let factor = 1. + delta.dot(self.diagonal) / self.diagonal.length_squared();
        if !factor.is_finite() {
            return None;
        }
        let mut p = self.original.scaled(factor);
        p.pose.position = self.pivot
            + (self.original.pose.position - self.pivot) * (p.size.x / self.original.size.x);
        Some(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Grab, Settings, arrange_curved};
    fn aim(from: Vec3, to: Vec3) -> Pose {
        Pose {
            position: from,
            rotation: Quat::from_rotation_arc(Vec3::NEG_Z, (to - from).normalize()),
        }
    }
    fn panels(curve: Curve) -> Vec<Option<Plane>> {
        arrange_curved(
            Pose::default(),
            &[1.78, 0.65, 2.4],
            &Settings::default(),
            0,
            &[curve; 3],
        )
    }
    #[test]
    fn exact_uv_on_cylinders_from_both_eyes_and_controller() {
        for curve in [Curve::Flat, Curve::Gentle, Curve::Cinema] {
            let screens = panels(curve);
            for from in [
                Vec3::ZERO,
                Vec3::X * 0.033,
                Vec3::NEG_X * 0.033,
                Vec3::new(0.12, -0.23, -0.18),
            ] {
                for (id, p) in screens.iter().enumerate() {
                    let p = p.unwrap();
                    for i in 0..=32 {
                        for j in 0..=8 {
                            let uv = Vec2::new(i as f32 / 32., j as f32 / 8.);
                            let xyz = p.point(uv);
                            let ray = aim(from, xyz);
                            let hit = p.hit(ray).unwrap();
                            assert!(uv.distance(hit.uv) < 2e-5, "{curve:?} {id} {uv:?} {hit:?}");
                            assert!((hit.distance - from.distance(xyz)).abs() < 2e-5);
                            if from == Vec3::ZERO {
                                let target = pick(&screens, ray, [false; 3]).unwrap();
                                assert_eq!((target.panel, target.handle), (id, None));
                            }
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn misses_do_not_wrap_onto_the_back_or_behind() {
        for curve in [Curve::Flat, Curve::Gentle, Curve::Cinema] {
            let p = panels(curve)[0].unwrap();
            let c = p.pose.position;
            assert!(p.hit(aim(c - Vec3::Z, c)).is_none());
            assert!(p.hit(aim(Vec3::ZERO, Vec3::Z)).is_none());
            assert!(p.hit(aim(Vec3::ZERO, Vec3::Y)).is_none());
            assert!(
                p.hit(aim(Vec3::ZERO, p.point(Vec2::new(1.05, 0.4))))
                    .is_none()
            );
        }
    }
    #[test]
    fn runtime_layer_tracks_the_picked_desktop() {
        for curve in [Curve::Flat, Curve::Gentle, Curve::Cinema] {
            for p in panels(curve).into_iter().flatten() {
                let (axis, r) = p.compositor_pose();
                for i in 0..=10 {
                    for j in 0..=5 {
                        let uv = Vec2::new(i as f32 / 10., j as f32 / 5.);
                        let angle = (uv.x - 0.5) * curve.angle();
                        let xz = if r > 0. {
                            Vec3::new(r * angle.sin(), 0., -r * angle.cos())
                        } else {
                            Vec3::X * p.size.x * (uv.x - 0.5)
                        };
                        let point = axis.position
                            + axis.rotation * (xz + Vec3::Y * (0.5 - uv.y) * p.size.y);
                        assert!(point.distance(p.point(uv)) < 2e-6);
                    }
                }
            }
        }
    }
    #[test]
    fn corner_scale_keeps_opposite_pixel_even_at_limit() {
        for curve in [Curve::Flat, Curve::Gentle, Curve::Cinema] {
            let p = panels(curve)[0].unwrap();
            for kind in Handle::CORNERS {
                let from = Vec3::new(0.12, -0.2, -0.35);
                let spot = p.handle(kind).pose.position;
                let ray = aim(from, spot);
                let pivot = p.point(Vec2::ONE - kind.uv());
                let op = Resize::begin(p, kind, ray, spot.distance(from));
                for factor in [1., 1.4, 0.6, 6., 0.07, 1.] {
                    let scaled = op
                        .update(aim(from, spot + op.diagonal * (factor - 1.)))
                        .unwrap();
                    assert!(scaled.size.distance(p.scaled(factor).size) < 2e-5);
                    assert!(scaled.point(Vec2::ONE - kind.uv()).distance(pivot) < 1e-5);
                }
            }
        }
    }
    #[test]
    fn no_jump_when_grabbing_a_lower_edge_or_a_pixel() {
        for screen in panels(Curve::Cinema).into_iter().flatten() {
            for spot in [
                screen.handle(Handle::Move).pose.position,
                screen.point(Vec2::new(0.84, 0.16)),
            ] {
                let ray = aim(Vec3::new(0.08, -0.21, -0.33), spot);
                let mut g = Grab::at(screen, ray, Pose::default(), ray.position.distance(spot));
                let moved = g.update(ray, Pose::default(), Vec2::ZERO, 0.014);
                assert!(screen.pose.position.distance(moved.pose.position) < 1e-5);
                assert!(screen.pose.rotation.dot(moved.pose.rotation).abs() > 0.99999);
            }
        }
    }
    #[test]
    fn handles_are_separate_lockable_and_occluded() {
        let mut screens = panels(Curve::Gentle);
        let p = screens[0].unwrap();
        for kind in Handle::ALL {
            let ray = aim(Vec3::ZERO, p.handle(kind).pose.position);
            assert_eq!(pick(&screens, ray, [false; 3]).unwrap().handle, Some(kind));
            assert_ne!(
                pick(&screens, ray, [true; 3]).and_then(|t| t.handle),
                Some(kind)
            );
        }
        let ray = aim(Vec3::ZERO, p.handle(Handle::Move).pose.position);
        screens[1] = Some(Plane {
            pose: Pose {
                position: ray.forward(),
                ..Pose::default()
            },
            ..p
        });
        let hit = pick(&screens, ray, [false; 3]).unwrap();
        assert_eq!((hit.panel, hit.handle), (1, None));
    }
}
