//! Metric coordinates and pointing logic, independent of OpenXR, GL and Windows.
//! OpenXR convention: right handed, +Y up, the viewer looks along -Z.
pub mod desks;
mod surfaces;
use glam::{Mat4, Quat, Vec2, Vec3};
use orbit_wire::{Button, Input, Point};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::f32::consts::PI;
pub use surfaces::{Curve, Handle, Resize, Target, pick};

#[derive(Clone, Copy, Debug, Default)]
pub struct Pose {
    pub position: Vec3,
    pub rotation: Quat,
}
impl Pose {
    pub fn matrix(self) -> Mat4 {
        Mat4::from_rotation_translation(self.rotation, self.position)
    }
    pub fn forward(self) -> Vec3 {
        self.rotation * Vec3::NEG_Z
    }
    pub fn yaw(self) -> Quat {
        let v = self.forward();
        if v.x * v.x + v.z * v.z < 0.0001 {
            return Quat::IDENTITY;
        }
        Quat::from_rotation_y((-v.x).atan2(-v.z))
    }
    pub fn upright(self) -> Self {
        Self {
            position: self.position,
            rotation: self.yaw(),
        }
    }
    pub fn damp(self, to: Self, seconds: f32) -> Self {
        let alpha = 1. - (-seconds.clamp(0., 0.2) * 56.).exp();
        Self {
            position: self.position.lerp(to.position, alpha),
            rotation: self.rotation.slerp(to.rotation, alpha),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Plane {
    pub pose: Pose,
    pub curve: Curve,
    pub size: Vec2,
}
#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub uv: Vec2,
    pub distance: f32,
}
impl Plane {
    /// Scale around the panel centre, preserving its aspect and world pose.
    pub fn scaled(self, factor: f32) -> Self {
        let aspect = self.size.x / self.size.y;
        if !factor.is_finite() || !(0.15..=6.).contains(&aspect) {
            return self;
        }
        let width = (self.size.x * factor).clamp(0.28, 4.2_f32.min(3.2 * aspect));
        Self {
            size: Vec2::new(width, width / aspect),
            ..self
        }
    }
    pub fn model(self) -> Mat4 {
        self.pose.matrix() * Mat4::from_scale(self.size.extend(1.))
    }
    pub fn menu(head: Pose, connected: bool) -> Self {
        let base = head.upright();
        let pitch = if connected { -0.21 } else { -0.05 };
        let rotation = base.rotation * Quat::from_rotation_x(pitch);
        let size = Vec2::new(1.44, 0.93);
        Self {
            pose: Pose {
                position: base.position + rotation * Vec3::new(0., 0., -1.28),
                rotation,
            },
            size,
            curve: Curve::Flat,
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Layout {
    #[default]
    Arc,
    Studio,
    Focus,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub layout: Layout,
    pub scale: f32,
    pub distance: f32,
    pub height: f32,
    pub left_handed: bool,
    pub volume: f32,
    pub dim: f32,
    pub hd_layer: bool,
    pub vr_fingers: bool,
    pub vr_wide: bool,
    pub vr_hands_only: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            layout: Layout::Arc,
            scale: 1.,
            distance: 2.1,
            height: 0.,
            left_handed: false,
            volume: 0.75,
            dim: 0.65,
            hd_layer: true,
            vr_fingers: true,
            vr_wide: true,
            vr_hands_only: false,
        }
    }
}
impl Settings {
    pub fn sanitize(&mut self) {
        fn bounded(x: &mut f32, min: f32, max: f32, default: f32) {
            *x = if x.is_finite() {
                x.clamp(min, max)
            } else {
                default
            }
        }
        bounded(&mut self.scale, 0.45, 1.8, 1.);
        bounded(&mut self.distance, 1.15, 4.5, 2.1);
        bounded(&mut self.height, -0.75, 0.75, 0.);
        bounded(&mut self.volume, 0., 1., 0.75);
        bounded(&mut self.dim, 0., 1., 0.65);
    }
}
/// Arrange on a tangent arc so even a portrait window has a usable neighbour.
pub fn arrange(head: Pose, aspects: &[f32], s: &Settings, primary: usize) -> Vec<Option<Plane>> {
    arrange_curved(head, aspects, s, primary, &[])
}
fn arrange_curved(
    head: Pose,
    aspects: &[f32],
    s: &Settings,
    primary: usize,
    curves: &[Curve],
) -> Vec<Option<Plane>> {
    if aspects.is_empty() {
        return Vec::new();
    }
    let primary = primary.min(aspects.len() - 1);
    let anchor = head.upright();
    let mut result = vec![None; aspects.len()];
    let distance = s.distance;
    let size = |i: usize| {
        let a = aspects[i].clamp(0.15, 6.);
        let h = (1.16 * s.scale)
            .min(2.55 * s.scale / a)
            .min(1.58 * distance / a);
        let f = if i != primary && s.layout == Layout::Studio {
            0.70
        } else {
            1.
        };
        Vec2::new(h * a, h) * f
    };
    let curve = |i: usize| curves.get(i).copied().unwrap_or_default();
    let half = |i| {
        let edge = curve(i).offset(size(i).x, 0.5);
        edge.x.atan2(distance - edge.z)
    };
    let mut side = 1.;
    for i in std::iter::once(primary).chain((0..aspects.len()).filter(|&i| i != primary)) {
        if i != primary && s.layout == Layout::Focus {
            continue;
        }
        let yaw = if i == primary {
            0.
        } else {
            side = -side;
            side * (half(primary) + half(i) + 0.028)
        };
        let rotation = anchor.rotation * Quat::from_rotation_y(yaw);
        let position = anchor.position + rotation * Vec3::new(0., s.height, -distance);
        result[i] = Some(Plane {
            pose: Pose { position, rotation },
            size: size(i),
            curve: curve(i),
        });
    }
    result
}
pub fn nearest(screens: &[Option<Plane>], ray: Pose) -> Option<(usize, Hit)> {
    screens
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.and_then(|q| q.hit(ray)).map(|h| (i, h)))
        .min_by(|a, b| a.1.distance.total_cmp(&b.1.distance))
}
#[derive(Clone, Copy, Debug)]
pub struct Grab {
    offset: Vec3,
    bias: Option<Quat>,
    curve: Curve,
    aspect: f32,
    depth: f32,
    width: f32,
}
/// A two-hand pinch scales about the panel centre using the physical distance
/// between hands. Computing from the initial pose avoids incremental drift.
#[derive(Clone, Copy, Debug)]
pub struct Stretch {
    original: Plane,
    mid: Vec3,
    span: f32,
}
impl Stretch {
    pub fn begin(original: Plane, a: Vec3, b: Vec3) -> Option<Self> {
        let span = a.distance(b);
        (a.is_finite() && b.is_finite() && span >= 0.075).then_some(Self {
            original,
            mid: (a + b) * 0.5,
            span,
        })
    }
    pub fn update(&self, a: Vec3, b: Vec3) -> Plane {
        if !a.is_finite() || !b.is_finite() {
            return self.original;
        }
        let mut out = self.original.scaled(a.distance(b) / self.span);
        out.pose.position += ((a + b) * 0.5 - self.mid).clamp_length_max(1.75);
        out
    }
}
impl Grab {
    pub fn begin(p: Plane, hit: Hit) -> Self {
        Self {
            offset: p.pose.rotation.conjugate() * (p.point(hit.uv) - p.pose.position) / p.size.x,
            bias: None,
            curve: p.curve,
            aspect: p.size.x / p.size.y,
            depth: hit.distance,
            width: p.size.x,
        }
    }
    /// Capture the exact contact, including a grip outside the picture. The
    /// initial orientation offset prevents an off-centre press from tilting it.
    pub fn at(p: Plane, ray: Pose, head: Pose, distance: f32) -> Self {
        let contact = ray.position + ray.forward() * distance;
        let mut g = Self::begin(
            p,
            Hit {
                uv: Vec2::splat(0.5),
                distance,
            },
        );
        g.bias = Some(Self::facing(contact, head).conjugate() * p.pose.rotation);
        g.offset = p.pose.rotation.conjugate() * (contact - p.pose.position) / p.size.x;
        g
    }
    fn facing(target: Vec3, head: Pose) -> Quat {
        let dir = (target - head.position).normalize_or_zero();
        if dir.x * dir.x + dir.z * dir.z < 1e-5 {
            return head.yaw();
        }
        Quat::from_rotation_y((-dir.x).atan2(-dir.z))
            * Quat::from_rotation_x(dir.y.clamp(-0.88, 0.88).asin())
    }
    pub fn update(&mut self, ray: Pose, head: Pose, stick: Vec2, dt: f32) -> Plane {
        let delta = dt.clamp(0., 0.05);
        if dead(stick.y) != 0. {
            self.depth = (self.depth + dead(stick.y) * delta * 1.6)
                .clamp(self.depth.min(0.45), self.depth.max(6.));
        }
        if dead(stick.x) != 0. {
            self.width = (self.width * (dead(stick.x) * delta).exp()).clamp(
                self.width.min(0.28),
                self.width.max(4.2_f32.min(3.2 * self.aspect)),
            );
        }
        let target = ray.position + ray.forward() * self.depth;
        let rotation =
            (Self::facing(target, head) * self.bias.unwrap_or(Quat::IDENTITY)).normalize();
        let mut p = Plane {
            pose: Pose {
                position: target,
                rotation,
            },
            size: Vec2::new(self.width, self.width / self.aspect),
            curve: self.curve,
        };
        p.pose.position -= rotation * self.offset * self.width;
        p
    }
}
fn dead(x: f32) -> f32 {
    if x.abs() < 0.22 { 0. } else { x.clamp(-1., 1.) }
}
/// Perspective projection from asymmetric OpenXR tangent angles for GLES [-1,1].
pub fn frustum(left: f32, right: f32, down: f32, up: f32) -> Mat4 {
    let (l, r, b, t) = (left.tan(), right.tan(), down.tan(), up.tan());
    let (n, f) = (0.045, 45.);
    Mat4::from_cols_array(&[
        2. / (r - l),
        0.,
        0.,
        0.,
        0.,
        2. / (t - b),
        0.,
        0.,
        (r + l) / (r - l),
        (t + b) / (t - b),
        -(f + n) / (f - n),
        -1.,
        0.,
        0.,
        -2. * f * n / (f - n),
        0.,
    ])
}

#[derive(Default)]
pub struct Pointer {
    down: bool,
    right: bool,
    last: Option<Point>,
    seq: u32,
    scroll: f32,
    captured: Option<u8>,
    dragged: bool,
}
#[derive(Default, Debug)]
pub struct Events {
    pub motion: Option<(u32, Point)>,
    pub reliable: Vec<Input>,
}
impl Pointer {
    pub fn held(&self) -> bool {
        self.down || self.right
    }
    /// Keep a click on its initial pixel while a hand closes. Switch to a
    /// free drag once displacement exceeds the dead zone, never filtering
    /// successive drag steps by that threshold. Units are streamed pixels.
    pub fn stabilize(&self, point: Point, size: [u16; 2], pressing: bool, natural: bool) -> Point {
        let Some(last) = self.last.filter(|p| p.panel == point.panel) else {
            return point;
        };
        let dx = point.x.abs_diff(last.x) as f32 * size[0] as f32 / 65535.;
        let dy = point.y.abs_diff(last.y) as f32 * size[1] as f32 / 65535.;
        let radius = if self.held() && !self.dragged {
            if natural { 10. } else { 6. }
        } else if pressing && !self.held() {
            if natural { 6. } else { 3.5 }
        } else if self.held() {
            0.3
        } else if natural {
            1.35
        } else {
            0.72
        };
        if dx * dx + dy * dy <= radius * radius {
            last
        } else {
            point
        }
    }
    pub fn release(&mut self) -> Option<Input> {
        let held = self.down || self.right;
        *self = Self {
            seq: self.seq,
            ..Self::default()
        };
        held.then_some(Input::ReleaseAll)
    }
    pub fn update(
        &mut self,
        hit: Option<Point>,
        trigger: f32,
        right: bool,
        stick: f32,
        dt: f32,
    ) -> Events {
        let mut out = Events::default();
        let hit = hit.filter(|p| self.captured.is_none_or(|id| id == p.panel));
        if let Some(at) = hit
            && Some(at) != self.last
        {
            if self.held() {
                self.dragged = true;
            }
            self.last = Some(at);
            self.seq = self.seq.wrapping_add(1);
            out.motion = Some((self.seq, at));
        }
        let down = trigger > if self.down { 0.32 } else { 0.68 };
        for (b, state, old) in [
            (Button::Left, down, self.down),
            (Button::Right, right, self.right),
        ] {
            if state != old
                && let Some(at) = if state { hit } else { self.last }
            {
                self.seq = self.seq.wrapping_add(1);
                out.reliable.push(Input::Button {
                    seq: self.seq,
                    at,
                    button: b,
                    down: state,
                });
                if b == Button::Left {
                    self.down = state
                } else {
                    self.right = state
                }
                self.captured = (self.down || self.right).then_some(at.panel);
                if self.captured.is_none() {
                    self.dragged = false;
                }
            }
        }
        if let Some(at) = hit
            && dead(stick) != 0.
        {
            self.scroll += stick * dt.clamp(0., 0.05) * 12.;
            if self.scroll.abs() >= 1. {
                let lines = self.scroll.trunc() as i8;
                self.scroll -= lines as f32;
                self.seq = self.seq.wrapping_add(1);
                out.reliable.push(Input::Wheel {
                    seq: self.seq,
                    at,
                    lines,
                });
            }
        } else {
            self.scroll = 0.
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stretch_is_proportional_and_reversible() {
        let p = arrange(Pose::default(), &[1.6], &Settings::default(), 0)[0].unwrap();
        let start = Vec3::X * 0.15;
        assert!(Stretch::begin(p, start, start).is_none());
        let s = Stretch::begin(p, -start, start).unwrap();
        let a = s.update(-start * 1.5 + Vec3::Y * 0.2, start * 1.5 + Vec3::Y * 0.2);
        assert!((a.size - p.size * 1.5).length() < 0.0001);
        assert!((a.pose.position - p.pose.position - Vec3::Y * 0.2).length() < 0.0001);
        let reset = s.update(-start, start);
        assert_eq!(reset.pose.position, p.pose.position);
        assert!(p.scaled(900.).size.x <= 4.2);
        assert!(p.scaled(0.).size.x >= 0.28);
    }
    #[test]
    fn uv_roundtrip_for_both_sides_and_centre() {
        let head = Pose {
            position: Vec3::new(-1., 1.4, 0.3),
            rotation: Quat::from_rotation_y(1.22),
        };
        let planes = arrange(head, &[1.777, 0.56, 2.4], &Settings::default(), 0);
        for (i, p) in planes.iter().enumerate() {
            for x in 1..10 {
                for y in 1..10 {
                    let uv = Vec2::new(x as f32 / 10., y as f32 / 10.);
                    let dir = (p.unwrap().point(uv) - head.position).normalize();
                    let (index, hit) = nearest(
                        &planes,
                        Pose {
                            rotation: Quat::from_rotation_arc(Vec3::NEG_Z, dir),
                            ..head
                        },
                    )
                    .unwrap();
                    assert_eq!(index, i);
                    assert!(uv.distance(hit.uv) < 0.0001);
                }
            }
        }
    }
    #[test]
    fn grab_anchors_the_selected_pixel() {
        let h = Pose::default();
        let p = arrange(h, &[1.5], &Settings::default(), 0)[0].unwrap();
        let hit = Hit {
            uv: Vec2::new(0.75, 0.25),
            distance: 2.1,
        };
        let mut g = Grab::begin(p, hit);
        let ray = Pose {
            rotation: Quat::from_rotation_y(0.37),
            ..h
        };
        let moved = g.update(ray, h, Vec2::ONE, 0.016);
        assert!(moved.hit(ray).unwrap().uv.distance(hit.uv) < 1e-5);
    }
    #[test]
    fn drag_release_outside_and_trigger_hysteresis() {
        let mut p = Pointer::default();
        let at = Some(Point::new(0, 0.25, 0.5));
        assert_eq!(p.update(at, 0.76, false, 0., 0.01).reliable.len(), 1);
        assert!(p.update(at, 0.5, false, 0., 0.01).reliable.is_empty());
        assert!(matches!(
            p.update(None, 0., false, 0., 0.01).reliable[..],
            [Input::Button { down: false, .. }]
        ));
        assert_eq!(p.release(), None)
    }
    #[test]
    fn click_stays_on_pixel_until_a_real_drag_begins() {
        let mut p = Pointer::default();
        let point = |x: f32| Point::new(0, x / 1920., 0.4);
        let decide = |p: &Pointer, x: f32| p.stabilize(point(x), [1920, 1080], true, false);
        p.update(Some(point(50.)), 0., false, 0., 0.02);
        let down = p.update(Some(decide(&p, 52.)), 1., false, 0., 0.02);
        assert!(matches!(down.reliable[..],[Input::Button{at,down:true,..}] if at==point(50.)));
        for delta in [3., -4., 2., 5.] {
            let next = decide(&p, 50. + delta);
            assert!(p.update(Some(next), 1., false, 0., 0.02).motion.is_none());
        }
        let up = p.update(Some(decide(&p, 54.)), 0., false, 0., 0.02);
        assert!(matches!(up.reliable[..],[Input::Button{at,down:false,..}] if at==point(50.)));
        p.update(Some(point(50.)), 1., false, 0., 0.02);
        for x in [59., 60., 61., 62., 63., 61.] {
            let next = decide(&p, x);
            assert_eq!(
                p.update(Some(next), 1., false, 0., 0.02).motion.unwrap().1,
                point(x)
            );
        }
        let other = Point::new(1, 0.5, 0.6);
        assert_eq!(p.stabilize(other, [1920, 1080], true, true), other);
        assert!(p.update(Some(other), 1., false, 0., 0.02).motion.is_none());
        assert_eq!(p.release(), Some(Input::ReleaseAll));
    }
    #[test]
    fn asymmetric_projection_maps_both_edges() {
        let f = frustum(-PI / 4., 0.6, -0.5, 0.7);
        let left = f.project_point3(Vec3::new(-1., 0., -1.));
        assert!((left.x + 1.).abs() < 1e-5);
        let right = f.project_point3(Vec3::new(0.6_f32.tan(), 0., -1.));
        assert!((right.x - 1.).abs() < 1e-5);
    }
}
