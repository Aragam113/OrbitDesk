//! PCVR source selection and gesture state. One filter per side. The
//! SteamVR skeleton is independent of pointer confidence or button state.
use glam::{Quat, Vec2, Vec3};
use orbit_pcvr::{
    Controller, Pose,
    buttons::*,
    skeleton::{Joint, PackedHand, raw_from_aim},
};
#[cfg(any(test, feature = "stream-lab", target_os = "android"))]
mod delivery;
#[cfg(any(test, feature = "stream-lab", target_os = "android"))]
pub use delivery::Delivery;
#[cfg(any(test, feature = "stream-lab", target_os = "android"))]
mod repair;
#[cfg(any(test, feature = "stream-lab", target_os = "android"))]
pub use repair::JointHistory;
#[cfg(any(test, feature = "stream-lab"))]
pub(crate) mod sweep;
#[cfg(any(test, target_os = "android"))]
pub(crate) mod wide;
#[cfg(any(test, target_os = "android"))]
mod window;
#[cfg(target_os = "android")]
pub use window::Window;

/// Meta can provide valid positions without a rotation for some segments.
/// Preserve every measured position, reconstruct orientation from the next
/// segment, and use the distal axis only for a single missing tip. Suppress
/// action inference when the tips themselves are incomplete.
#[derive(Clone, Copy)]
pub struct Measurement {
    pub positions: [Option<Vec3>; 26],
    pub rotations: [Option<Quat>; 26],
    pub tracked: [bool; 26],
}

impl Measurement {
    // OpenXR palm -Z runs down the middle metacarpal and +Y points
    // through the back of the hand. Two different transverse lines must
    // agree before using that plane. No fingertips, curls or aim rays.
    fn knuckle_frame(&self, side: usize) -> Option<Quat> {
        if side > 1 || [1, 6, 7, 11, 12, 21, 22].iter().any(|&i| !self.tracked[i]) {
            return None;
        }
        let p = &self.positions;
        let middle = p[11]? - p[12]?;
        if !(0.028..=0.11).contains(&middle.length()) {
            return None;
        }
        let z = middle.try_normalize()?;
        if (p[1]? - p[12]?).try_normalize()?.dot(z) < 0.90 {
            return None;
        }
        let across = |a: usize, b: usize, min: f32| -> Option<Vec3> {
            let v = if side == 0 {
                p[a]? - p[b]?
            } else {
                p[b]? - p[a]?
            };
            let v = v - z * v.dot(z);
            (min..=0.110).contains(&v.length()).then(|| v.normalize())
        };
        let base = across(6, 21, 0.010)?;
        let top = across(7, 22, 0.030)?;
        if base.dot(top) < 0.96 {
            return None;
        }
        let x = (base + top * 2.).try_normalize()?;
        let y = z.cross(x).try_normalize()?;
        let frame = glam::Mat3::from_cols(y.cross(z), y, z);
        Some(Quat::from_mat3(&frame).normalize())
    }
    pub fn joints(&self, side: usize) -> Result<[Joint; 26], &'static str> {
        if ![0, 1, 6, 11, 16, 21].into_iter().any(|i| self.tracked[i]) {
            return Err("untracked");
        }
        let mut positions = self.positions.map(|p| p.filter(|p| p.is_finite()));
        let mut rotations = self.rotations.map(|q| q.filter(|q| q.is_normalized()));
        let wrist = positions[1].ok_or("wrist")?;
        if positions[0].is_none() {
            positions[0] = Some(wrist.lerp(positions[12].ok_or("palm")?, 0.55));
        }
        let geometry = self.knuckle_frame(side);
        let root = rotations[1].or(rotations[0]).or(geometry).ok_or("basis")?;
        rotations[1] = Some(root);
        if let Some(q) = geometry {
            let palm = rotations[0].unwrap_or(q);
            // Keep the runtime's precise orientation when the two estimates
            // agree. Smoothly prefer geometry only for a clear discrepancy.
            let error = palm.angle_between(q).to_degrees();
            let x = ((error - 7.) / 13.).clamp(0., 1.);
            let weight = x * x * (3. - 2. * x);
            let restored = if weight > 0. {
                palm.slerp(q, weight).normalize()
            } else {
                palm
            };
            rotations[0] = Some(restored);
            if weight > 0. && root.angle_between(palm) < 12f32.to_radians() {
                // Keep the anatomical wrist's local bend. Never apply the
                // same correction to already-correct finger joints.
                rotations[1] = Some((restored * palm.conjugate() * root).normalize());
            }
        }
        let mut joints = [Joint::default(); 26];
        for i in 0..26 {
            let tip = matches!(i, 5 | 10 | 15 | 20 | 25);
            let parent = match i {
                0 | 1 | 2 | 6 | 11 | 16 | 21 => 1,
                _ => i - 1,
            };
            let base = rotations[parent].unwrap_or(root);
            let position = match positions[i] {
                Some(p) => p,
                None if tip => {
                    let p = joints[parent].position;
                    let previous = joints[parent - 1].position;
                    let length = (p.distance(previous) * 0.82).clamp(0.010, 0.023);
                    p + (base * Vec3::NEG_Z) * length
                }
                None => return Err("joint"),
            };
            if position.distance_squared(wrist) > 0.34 * 0.34 {
                return Err("outlier");
            }
            let orientation = rotations[i].unwrap_or_else(|| {
                if i < 2 || tip {
                    return base;
                }
                let Some(dir) = positions[i + 1].and_then(|p| (p - position).try_normalize())
                else {
                    return base;
                };
                (Quat::from_rotation_arc(base * Vec3::NEG_Z, dir) * base).normalize()
            });
            rotations[i] = Some(orientation);
            joints[i] = Joint {
                position,
                orientation,
            };
        }
        Ok(joints)
    }
    pub fn all_tips(&self) -> bool {
        [5, 10, 15, 20, 25]
            .into_iter()
            .all(|i| self.positions[i].is_some_and(|p| p.is_finite()))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Optical {
    pub joints: [Joint; 26],
    pub motion: PalmMotion,
    pub aim: Option<Quat>,
    pub strengths: [f32; 4],
    pub reserved: bool,
    pub tip_radii: [f32; 5],
}
#[derive(Clone, Copy, Debug, Default)]
pub struct PalmMotion {
    pub linear: Option<Vec3>,
    pub angular: Option<Vec3>,
}
impl PalmMotion {
    // Both vectors are expressed at the palm, in the same tracking space
    // as the joints. Never let a bad velocity invalidate a good position.
    fn select(value: Option<Vec3>, difference: Vec3, max: f32) -> Vec3 {
        value
            .filter(|v| v.is_finite() && v.length_squared() <= max * max)
            .unwrap_or(difference)
    }
}
impl Optical {
    pub fn surface(&self) -> [Joint; 26] {
        let mut joints = self.joints;
        for (i, r) in [5, 10, 15, 20, 25].into_iter().zip(self.tip_radii) {
            joints[i] = orbit_pcvr::skeleton::surface_tip(joints[i], r);
        }
        joints
    }
    pub fn from_distances(joints: &[Joint; 26]) -> [f32; 4] {
        let span = joints[7]
            .position
            .distance(joints[22].position)
            .clamp(0.048, 0.085);
        [10, 15, 20, 25].map(|i| {
            let d = joints[i].position.distance(joints[5].position);
            ((0.67 * span - d) / (0.41 * span)).clamp(0., 1.)
        })
    }
}
#[derive(Clone, Copy, Default)]
pub struct Input {
    pub controller: Controller,
    pub fingers: PackedHand,
    pub menu: bool,
}
#[derive(Default)]
pub struct Selector {
    stable: f32,
    block: f32,
    pickup: f32,
    parked: bool,
    last_touch: Option<Pose>,
    last_analog: Option<[f32; 3]>,
    active: bool,
    last: Option<Quat>,
    previous_palm: Option<Joint>,
    gestures: Pinches,
}
impl Selector {
    pub fn suspend(&mut self) {
        // Only remember who had control. A paused or recentered hand must
        // not preserve a pose, gesture, filter, button or prediction.
        *self = Self {
            active: self.active,
            parked: self.active || self.parked,
            ..Default::default()
        };
    }
    pub fn sample(
        &mut self,
        side: usize,
        touch: Controller,
        hand: Option<Optical>,
        yaw: Quat,
        dt: f32,
    ) -> Input {
        let physical = Input {
            controller: touch,
            ..Default::default()
        };
        // Keep ownership independent of the render clock. A missed frame
        // resets the filter and releases gestures, but is not a Touch pickup.
        let dt = if !dt.is_finite() || !(0.0..0.095).contains(&dt) {
            let active = self.active;
            let parked = self.parked;
            *self = Self {
                active,
                parked,
                ..Default::default()
            };
            1. / 72.
        } else {
            dt.clamp(0.003, 0.05)
        };
        let tracked = touch.buttons & TRACKED != 0;
        // A controller left on a table may reappear, report contact or
        // briefly jump when the tracking origin is refined. Motion away
        // from a visible palm must not override its measured skeleton.
        let position = Vec3::from_array(touch.pose.position);
        let distance = hand.map(|h| h.joints[0].position.distance(position));
        let near = distance.is_some_and(|m| m < 0.085);
        let reacquired = self.active
            && hand.is_none()
            && self.last_touch.is_none()
            && self
                .previous_palm
                .is_none_or(|p| p.position.distance(position) > 0.18);
        if tracked && (distance.is_some_and(|m| m > 0.18) || reacquired) {
            self.parked = true;
        }
        // A controller known to be separate from this palm needs sustained
        // physical displacement. A single relocalization followed by a stale
        // velocity reading must not steal ownership in the middle of a swing.
        let displacement = self.last_touch.is_some_and(|old| {
            let delta = position - Vec3::from_array(old.position);
            let q = Quat::from_array(touch.pose.rotation);
            let last = Quat::from_array(old.rotation);
            let rotation = q.angle_between(last);
            ((0.001..=0.12).contains(&delta.length())
                && delta.dot(Vec3::from_array(touch.pose.velocity)) > 0.)
                || ((0.008..=0.8).contains(&rotation)
                    && Vec3::from_array(touch.pose.angular).length() > 1.4)
        });
        self.last_touch = tracked.then_some(touch.pose);
        let moving = Vec3::from_array(touch.pose.velocity).length() > 0.2
            || Vec3::from_array(touch.pose.angular).length() > 1.4;
        let separate = self.parked && !near;
        let threshold: f32 = if separate { 0.22 } else { 0.06 };
        let analog = [
            touch.trigger,
            touch.squeeze,
            Vec2::from_array(touch.stick).length(),
        ];
        let old = self.last_analog;
        self.last_analog = tracked.then_some(analog);
        // A preloaded axis on a table is not a new input. Recognise each
        // channel independently so a drifting stick cannot mask a trigger.
        let new_action = analog.iter().enumerate().any(|(i, &level)| {
            let limit = if i == 2 {
                threshold.max(0.12_f32)
            } else {
                threshold
            };
            level > limit
                && (!separate
                    || self.block > 0.
                    || (!self.active && hand.is_none())
                    || old.is_some_and(|p| p[i] <= limit || level - p[i] > 0.25))
        });
        let actuated = touch.buttons & (PRIMARY | SECONDARY | MENU | STICK) != 0 || new_action;
        self.pickup =
            if tracked && moving && (near || hand.is_none()) && (!separate || displacement) {
                self.pickup + dt
            } else {
                0.
            };
        if tracked && (actuated || self.pickup >= 0.055) {
            *self = Self {
                block: 0.25,
                ..Default::default()
            };
            return physical;
        }
        self.block = (self.block - dt).max(0.);
        let Some(h) = hand.filter(|_| !tracked || self.block == 0.) else {
            self.last = None;
            self.previous_palm = None;
            self.stable = 0.;
            self.gestures = Pinches::default();
            if self.active {
                // Never jump to an unattended controller on optical loss.
                return Input::default();
            }
            return physical;
        };
        self.stable += dt;
        if tracked && !self.active && self.stable < 0.12 {
            return physical;
        }
        let palm = h.joints[0];
        let mut aim = h.aim.unwrap_or(palm.orientation);
        if !aim.is_normalized() || !palm.orientation.is_normalized() || !palm.position.is_finite() {
            *self = Self::default();
            return Input::default();
        }
        // The finger ray can rotate independently of a resting palm. Smooth
        // only that rotation. Deriving device velocity from the moving ray
        // would make SteamVR extrapolate the entire skeleton sideways.
        let mut velocity = Vec3::ZERO;
        let mut angular = Vec3::ZERO;
        if let (Some(old), Some(last_palm)) = (self.last, self.previous_palm) {
            let move_m = palm.position.distance(last_palm.position);
            let angle = last_palm.orientation.angle_between(palm.orientation);
            if move_m < 0.18 && angle < 1.6 {
                let ray_turn = old.angle_between(aim);
                if ray_turn < 1.6 {
                    let b = 1. - (-dt * (46. + (ray_turn / dt).min(6.) * 36.)).exp();
                    aim = old.slerp(aim, b).normalize();
                }
                velocity = ((palm.position - last_palm.position) / dt).clamp_length_max(12.);
                let mut dq = palm.orientation * last_palm.orientation.conjugate();
                if dq.w < 0. {
                    dq = -dq;
                }
                angular = (dq.to_scaled_axis() / dt).clamp_length_max(35.);
            } else {
                self.gestures = Pinches::default();
            }
        }
        velocity = PalmMotion::select(h.motion.linear, velocity, 12.);
        angular = PalmMotion::select(h.motion.angular, angular, 35.);
        let raw = raw_from_aim(side, palm.position, aim);
        velocity += angular.cross(raw.position - palm.position);
        let surface = h.surface();
        let local = std::array::from_fn(|i| surface[i + 1].relative_to(raw));
        let Some(fingers) = PackedHand::pack_at(&local, palm.relative_to(raw)) else {
            *self = Self::default();
            return Input::default();
        };
        self.previous_palm = Some(palm);
        self.last = Some(aim);
        self.active = true;
        let mut result = Input {
            controller: Controller {
                pose: Pose {
                    position: raw.position.to_array(),
                    rotation: raw.orientation.to_array(),
                    velocity: velocity.to_array(),
                    angular: angular.to_array(),
                },
                buttons: TRACKED | OPTICAL,
                ..Default::default()
            },
            fingers,
            menu: false,
        };
        if h.reserved || h.strengths.iter().any(|x| !x.is_finite()) {
            self.gestures = Pinches::default();
        } else {
            self.gestures
                .update(&mut result, side, h.strengths, palm.position, yaw, dt);
        }
        result
    }
}
#[derive(Default)]
struct Pinches {
    ready: bool,
    open: f32,
    key: Option<usize>,
    elapsed: f32,
    origin: Vec3,
    yaw: Quat,
    dragging: bool,
    tap: f32,
}
impl Pinches {
    fn update(
        &mut self,
        out: &mut Input,
        side: usize,
        s: [f32; 4],
        palm: Vec3,
        yaw: Quat,
        dt: f32,
    ) {
        let c = &mut out.controller;
        // Require an open hand to arm after focus changes, tracking
        // loss, and system gestures. Reject ambiguous fist closures.
        if !self.ready {
            self.open = if s.iter().all(|v| *v < 0.44) {
                self.open + dt
            } else {
                0.
            };
            if self.open >= 0.045 {
                self.ready = true;
            }
        }
        if let Some(i) = self.key
            && s[i] < 0.46
        {
            let tap = i == 2 && !self.dragging && self.elapsed >= 0.035;
            *self = Self {
                tap: if tap { 0.09 } else { 0. },
                ..Default::default()
            };
        }
        if self.tap > 0. {
            self.tap -= dt;
            c.buttons |= PRIMARY | PRIMARY_TOUCH;
        }
        if !self.ready {
            return;
        }
        if self.key.is_none() {
            if s.iter().filter(|v| **v >= 0.80).count() != 1 {
                return;
            }
            self.key = s.iter().position(|v| *v >= 0.80);
            self.origin = palm;
            self.yaw = yaw;
            self.elapsed = 0.;
        }
        let Some(i) = self.key else {
            return;
        };
        self.elapsed += dt;
        if self.elapsed < 0.022 {
            return;
        }
        let amount = ((s[i] - 0.46) / 0.38).clamp(0., 1.);
        match i {
            0 => {
                c.trigger = amount;
                c.buttons |= TRIGGER_TOUCH;
            }
            1 => c.squeeze = amount,
            2 => {
                // Ring tap = X/A. Displace a held pinch to steer the
                // corresponding stick in the user's original view plane.
                let d = self.yaw.conjugate() * (palm - self.origin);
                let v = Vec2::new(d.x, d.y);
                if v.length() > 0.026 {
                    self.dragging = true;
                }
                if self.dragging {
                    let stick =
                        v.normalize_or_zero() * ((v.length() - 0.012) / 0.082).clamp(0., 1.);
                    c.stick = stick.to_array();
                    c.buttons |= STICK_TOUCH;
                }
            }
            3 if side == 0 => out.menu = self.elapsed >= 0.06,
            3 => c.buttons |= SECONDARY | SECONDARY_TOUCH,
            _ => {}
        }
    }
}
#[cfg(test)]
mod tests {
    use super::sweep::knuckles;
    use super::*;
    fn hand() -> Optical {
        let mut h = Optical {
            joints: [Joint::default(); 26],
            motion: PalmMotion::default(),
            aim: Some(Quat::IDENTITY),
            strengths: [0.; 4],
            reserved: false,
            tip_radii: [0.; 5],
        };
        for j in &mut h.joints {
            j.position = Vec3::new(0.1, 1.3, -0.5);
        }
        h
    }
    #[test]
    fn game_anchor_tracks_real_palm_with_a_resting_or_rotating_pointer() {
        let mut h = hand();
        let palm = Joint {
            position: Vec3::new(0.1, 1.3, -0.5),
            orientation: Quat::from_euler(glam::EulerRot::YXZ, 0.12, 0.30, -0.2),
        };
        h.joints[0] = palm;
        h.joints[1].position = palm.position + Vec3::Z * 0.048;
        h.joints[11].orientation = Quat::from_rotation_x(-0.2);
        h.tip_radii[1] = 0.008;
        let mut selector = Selector::default();
        for yaw in [0., 0.04, 0.1, -0.12, 0.17] {
            h.aim = Some(Quat::from_rotation_y(yaw));
            let out = sample(&mut selector, h);
            let mut t = orbit_pcvr::Tracking::default();
            t.hands[0] = out.controller;
            t.fingers[0] = out.fingers;
            let f = orbit_pcvr::skeleton::hand_frame(&t, 0).unwrap();
            let q = Quat::from_array(f.anchor.rotation);
            let world = Vec3::from_array(f.anchor.position);
            assert!(world.distance(palm.position) < 0.00002, "anchor {world:?}");
            let anatomical = q * orbit_pcvr::skeleton::touch_palm_axes(0);
            assert!(palm.orientation.dot(anatomical).abs() > 0.999999);
            assert!(Vec3::from_array(f.anchor.angular).length() < 0.001);
            assert!(Vec3::from_array(f.anchor.velocity).length() < 0.001);
            let real = world + q * Vec3::from_slice(&f.skeleton[1].position);
            assert!(real.distance(h.joints[1].position) < 0.00002);
            let tip = world + q * Vec3::from_array(f.tip.map(|r| r[3]));
            assert!(tip.distance(palm.position) < 0.00002);
            assert!(
                (h.surface()[10].position - h.joints[10].position - Vec3::NEG_Z * 0.008).length()
                    < 0.00001
            );
        }
    }
    fn sample(f: &mut Selector, h: Optical) -> Input {
        f.sample(0, Controller::default(), Some(h), Quat::IDENTITY, 1. / 72.)
    }
    fn armed() -> Selector {
        let mut f = Selector::default();
        for _ in 0..5 {
            sample(&mut f, hand());
        }
        f
    }

    fn game(input: Input, side: usize) -> Option<orbit_pcvr::skeleton::HandFrame> {
        let mut t = orbit_pcvr::Tracking::default();
        t.hands[side] = input.controller;
        t.fingers[side] = input.fingers;
        let received = orbit_pcvr::Tracking::decode(&t.encode()).expect("valid Quest packet");
        orbit_pcvr::skeleton::hand_frame(&received, side)
    }

    #[test]
    fn moving_bare_hand_survives_a_single_missing_camera_sample_in_steamvr() {
        for side in 0..2 {
            let mut s = Selector::default();
            let mut delivery = Delivery::default();
            let dt = 1. / 72.;
            let touch = Controller::default();
            let mut tick = |h: Option<Optical>| {
                let raw = s.sample(side, touch, h, Quat::IDENTITY, dt);
                delivery.finish(raw, h.ok_or("inactive").map(|v| v.joints[0]), None, dt)
            };
            let mut h = hand();
            h.joints = knuckles(side, Quat::IDENTITY, Quat::IDENTITY)
                .joints(side)
                .unwrap();
            for _ in 0..12 {
                for j in &mut h.joints {
                    j.position.x += 0.021;
                }
                tick(Some(h));
            }
            let before = game(tick(Some(h)), side).unwrap();
            let gap = tick(None);
            let bridged =
                game(gap, side).expect("one missed camera sample hid the hand in SteamVR");
            let moved =
                Vec3::from_array(bridged.anchor.position).distance(before.anchor.position.into());
            assert!(moved < 0.04);
            assert_eq!(gap.controller.buttons, TRACKED | OPTICAL);
            assert_eq!(gap.controller.trigger, 0.);
            assert_eq!(gap.controller.squeeze, 0.);
            assert_eq!(gap.controller.stick, [0.; 2]);
            assert!(!gap.menu);
            for _ in 0..8 {
                tick(None);
            }
            assert!(game(tick(None), side).is_none());
            assert!(game(tick(Some(h)), side).is_some());
        }
    }
    #[test]
    fn wide_motion_moves_the_last_real_skeleton_without_replaying_a_pinch() {
        let dt = 1. / 72.;
        let mut d = Delivery::default();
        let mut s = armed();
        let mut h = hand();
        h.strengths[0] = 1.;
        sample(&mut s, h);
        let x = sample(&mut s, h);
        assert!(x.controller.trigger > 0.95);
        let palm = h.joints[0];
        let gap = |d: &mut Delivery, p| d.finish(Input::default(), Err("untracked"), Some(p), dt);
        assert!(game(gap(&mut d, palm), 0).is_none());
        d.finish(x, Ok(palm), None, dt);
        for n in 1..=16 {
            let p = Joint {
                position: palm.position + Vec3::X * 0.022 * n as f32,
                orientation: Quat::from_rotation_y(0.048 * n as f32),
            };
            let estimate = gap(&mut d, p);
            let actual = game(estimate, 0).unwrap().anchor;
            assert!(
                Vec3::from_array(actual.position).distance(p.position) < 0.0001,
                "estimated wrist stopped on frame {n}"
            );
            assert_eq!(estimate.controller.buttons, TRACKED | OPTICAL);
            assert_eq!(estimate.controller.trigger, 0.);
            assert_eq!(estimate.fingers, x.fingers);
            assert!(!estimate.menu);
        }
        let mut far = palm;
        far.position.x += 10.;
        assert!(game(gap(&mut d, far), 0).is_none());
        d.finish(x, Ok(palm), None, dt);
        for _ in 0..28 {
            gap(&mut d, palm);
        }
        assert!(game(gap(&mut d, palm), 0).is_none());
        let back = d.finish(x, Ok(palm), None, dt);
        assert_eq!(back.controller, x.controller);
    }

    #[test]
    fn wrist_at_25hz_bridges_a_72hz_swing_then_yields_to_measured_fingers() {
        let dt = 1. / 72.;
        let mut sources = wide::Sources::default();
        let mut d = Delivery::default();
        let mut s = armed();
        let mut h = hand();
        h.strengths[0] = 1.;
        sample(&mut s, h);
        let active = sample(&mut s, h);
        assert!(active.controller.trigger > 0.95);
        let palm = h.joints[0];
        let wrist = |frame: usize| wide::Points {
            palm: None,
            wrist: Some(wide::Marker {
                position: palm.position + Vec3::new(0.06 * (frame * 25 / 72) as f32, -0.01, 0.06),
                orientation: None,
            }),
        };
        d.finish(active, Ok(palm), None, dt);
        sources.bind(palm, wide::Points::default(), Some(wrist(0)));
        for n in 1..=24 {
            let estimated = sources.choose(wide::Points::default(), Some(wrist(n)), |p| {
                d.accepts(p, dt)
            });
            let missing = s.sample(0, Controller::default(), None, Quat::IDENTITY, dt);
            let out = d.finish(missing, Err("untracked"), estimated, dt);
            let display = game(out, 0).unwrap().anchor;
            assert!(d.using_wide() && sources.local);
            assert!((display.position[0] - wrist(n).wrist.unwrap().position.x).abs() < 0.0001);
            assert_eq!(out.controller.buttons, TRACKED | OPTICAL);
            assert_eq!(out.controller.trigger, 0.);
            assert_eq!(out.fingers, active.fingers);
            assert!(!out.menu);
        }
        for j in &mut h.joints {
            j.position.x += 0.48;
        }
        let real = sample(&mut s, h);
        let back = d.finish(real, Ok(h.joints[0]), None, dt);
        assert!(!d.using_wide());
        assert_eq!(back.controller, real.controller);
        assert_eq!(back.controller.trigger, 0.);
    }

    #[test]
    fn intermittent_wide_samples_do_not_flicker_or_restart_the_timeout() {
        let dt = 1. / 72.;
        let mut d = Delivery::default();
        let h = hand();
        let x = sample(&mut armed(), h);
        let palm = h.joints[0];
        d.finish(x, Ok(palm), None, dt);
        let mut last = palm;
        // The first estimates arrive after two camera misses. After that
        // the secondary tracker reports at just 24 Hz, while display is 72.
        for n in 1..=25 {
            let estimate = (n % 3 == 0).then(|| {
                last.position.x += if n <= 12 { 0.21 } else { -0.21 };
                last.orientation = Quat::from_rotation_x(0.10 * n as f32);
                last
            });
            let out = d.finish(Input::default(), Err("inactive"), estimate, dt);
            let pose = game(out, 0)
                .unwrap_or_else(|| panic!("dropped on frame {n}"))
                .anchor;
            if n >= 3 {
                assert!(
                    Vec3::from_array(pose.position).distance(last.position) < 0.0001,
                    "lag on {n}"
                );
            }
            assert_eq!(out.controller.buttons, TRACKED | OPTICAL);
            assert!(!out.menu);
        }
        assert!(
            game(
                d.finish(Input::default(), Err("inactive"), Some(last), dt),
                0
            )
            .is_none()
        );
        d.finish(x, Ok(palm), None, dt);
        d.finish(Input::default(), Err("inactive"), Some(palm), dt);
        for _ in 0..4 {
            d.finish(Input::default(), Err("inactive"), None, dt);
        }
        assert!(!d.can_bridge());
    }

    #[test]
    fn first_frame_after_occlusion_carries_the_real_swing_velocity() {
        let mut s = armed();
        let mut h = hand();
        s.sample(0, Controller::default(), None, Quat::IDENTITY, 1. / 72.);
        let speed = Vec3::new(-3.2, 0.2, 0.4);
        let omega = Vec3::new(1.2, -4.5, 2.);
        h.motion = PalmMotion {
            linear: Some(speed),
            angular: Some(omega),
        };
        let pose = game(sample(&mut s, h), 0).unwrap().anchor;
        assert!(
            Vec3::from_array(pose.velocity).distance(speed) < 0.001,
            "lost the velocity on reacquisition"
        );
        assert!(Vec3::from_array(pose.angular).distance(omega) < 0.001);
        for j in &mut h.joints {
            j.position.x += 0.02;
        }
        h.motion = PalmMotion {
            linear: Some(Vec3::splat(f32::NAN)),
            angular: Some(Vec3::X * 200.),
        };
        let pose = game(sample(&mut s, h), 0).unwrap().anchor;
        assert!((pose.velocity[0] - 1.44).abs() < 0.001);
        assert_eq!(pose.angular, [0.; 3]);
    }

    #[test]
    fn fast_sweep_and_rotation_continue_through_one_miss_and_then_stop() {
        let dt = 1. / 72.;
        for side in 0..2 {
            let mut s = Selector::default();
            let mut delivery = Delivery::default();
            let mut h = hand();
            let mut observed = Input::default();
            let origin = h.joints[0].position;
            let speed = Vec3::new(2.8, 0.6, 0.);
            let omega = Vec3::new(0., 8., 0.);
            for n in 0..6 {
                let t = n as f32 * dt;
                let q = Quat::from_scaled_axis(omega * t);
                for j in &mut h.joints {
                    j.position = origin + speed * t;
                    j.orientation = q;
                }
                let x = s.sample(side, Controller::default(), Some(h), Quat::IDENTITY, dt);
                observed = delivery.finish(x, Ok(Joint::default()), None, dt);
            }
            let last = game(observed, side).unwrap().anchor;
            let mut at = Vec3::ZERO;
            for step in 1..=5 {
                let gap = delivery.finish(Input::default(), Err("inactive"), None, dt);
                let pose = game(gap, side).unwrap().anchor;
                at = Vec3::from_array(pose.position) - Vec3::from_array(last.position);
                if step == 1 {
                    assert!(
                        at.distance(speed * dt) < 0.002,
                        "fast stroke frozen: {at:?}"
                    );
                    let predicted =
                        Quat::from_scaled_axis(omega * dt) * Quat::from_array(last.rotation);
                    assert!(Quat::from_array(pose.rotation).angle_between(predicted) < 0.008);
                }
                assert!(at.length() <= 0.0801);
                if step >= 4 {
                    assert_eq!(pose.velocity, [0.; 3]);
                    assert_eq!(pose.angular, [0.; 3]);
                }
            }
            assert!(at.x > 0.04);
            assert!(
                game(
                    delivery.finish(Input::default(), Err("inactive"), None, dt),
                    side
                )
                .is_none()
            );
            for j in &mut h.joints {
                j.position = origin - Vec3::X * 0.23;
            }
            let snap = s.sample(side, Controller::default(), Some(h), Quat::IDENTITY, dt);
            let measured = game(delivery.finish(snap, Ok(Joint::default()), None, dt), side)
                .unwrap()
                .anchor;
            assert!(Vec3::from_array(measured.position).distance(h.joints[0].position) < 0.0001);
        }
    }

    #[test]
    fn gap_never_holds_pinch_menu_or_survives_a_handoff_or_pause() {
        let mut s = armed();
        let mut h = hand();
        h.strengths[0] = 1.;
        sample(&mut s, h);
        let mut live = sample(&mut s, h);
        assert!(live.controller.trigger > 0.9);
        live.controller.buttons |= PRIMARY | MENU | PALM_AXES;
        live.controller.squeeze = 1.;
        live.controller.stick = [0.2, 0.4];
        live.menu = true;
        let dt = 1. / 72.;
        let mut d = Delivery::default();
        d.finish(live, Ok(Joint::default()), None, dt);
        for _ in 0..5 {
            let x = d.finish(Input::default(), Err("untracked"), None, dt);
            assert_eq!(x.controller.buttons, TRACKED | OPTICAL | PALM_AXES);
            assert_eq!(
                (
                    x.menu,
                    x.controller.trigger,
                    x.controller.squeeze,
                    x.controller.stick
                ),
                (false, 0., 0., [0.; 2])
            );
            assert_eq!(x.fingers, live.fingers);
        }
        assert!(game(d.finish(Input::default(), Err("inactive"), None, dt), 0).is_none());
        for (cause, step) in [
            ("inactive", 0.2),
            ("inactive", f32::NAN),
            ("controller-source", dt),
            ("outlier", dt),
        ] {
            d.finish(live, Ok(Joint::default()), None, dt);
            assert!(game(d.finish(Input::default(), Err(cause), None, step), 0).is_none());
            assert!(game(d.finish(Input::default(), Err("inactive"), None, dt), 0).is_none());
        }
        d.finish(live, Ok(Joint::default()), None, dt);
        let mut touch = Input::default();
        touch.controller.buttons = TRACKED | PRIMARY;
        assert_eq!(
            d.finish(touch, Err("inactive"), None, dt).controller,
            touch.controller
        );
        assert!(game(d.finish(Input::default(), Err("inactive"), None, dt), 0).is_none());
    }

    #[test]
    fn optical_trigger_does_not_survive_loss_or_system_gesture() {
        let mut f = armed();
        let mut h = hand();
        h.strengths[0] = 1.;
        sample(&mut f, h);
        let hit = sample(&mut f, h);
        assert!(hit.controller.trigger > 0.99);
        assert_eq!(hit.controller.buttons, TRACKED | OPTICAL | TRIGGER_TOUCH);
        assert_ne!(hit.fingers, PackedHand::default());
        let lost = f.sample(0, Controller::default(), None, Quat::IDENTITY, 0.014);
        assert_eq!(lost.controller.buttons, 0);
        for _ in 0..8 {
            assert_eq!(sample(&mut f, h).controller.trigger, 0.);
        }
        for _ in 0..5 {
            sample(&mut f, hand());
        }
        h.reserved = true;
        for _ in 0..5 {
            let x = sample(&mut f, h);
            assert_eq!(x.controller.trigger, 0.);
            assert_eq!(x.controller.buttons, TRACKED | OPTICAL);
        }
        h.reserved = false;
        for _ in 0..4 {
            assert_eq!(sample(&mut f, h).controller.trigger, 0.);
        }
    }
    #[test]
    fn occluded_tip_preserves_other_fingers_without_false_pinch() {
        let mut data = Measurement {
            positions: std::array::from_fn(|i| Some(Vec3::new(0.05, 1.3, -0.5 - i as f32 * 0.006))),
            rotations: [Some(Quat::IDENTITY); 26],
            tracked: [true; 26],
        };
        data.positions[0] = None;
        data.positions[25] = None;
        data.rotations[8] = None;
        let joints = data.joints(0).unwrap();
        assert_eq!(joints[8].position, data.positions[8].unwrap());
        assert!(joints[8].orientation.is_normalized());
        assert!(joints[25].position.z < joints[24].position.z);
        assert!(!data.all_tips());
        data.tracked.fill(false);
        assert!(data.joints(0).is_err());
        data.tracked[1] = true;
        data.positions[13] = None;
        assert!(data.joints(0).is_err());
    }
    // The positions may describe a rotated hand while the two root
    // rotations report only one quarter of that movement.

    #[test]
    fn wrist_or_inner_joint_occlusion_does_not_hide_a_moving_palm_or_other_fingers() {
        use std::time::Duration;
        for side in 0..2 {
            for missing in [1, 2, 4, 7, 8, 11, 13, 14, 17, 22, 24] {
                let mut history = JointHistory::default();
                let base = knuckles(side, Quat::IDENTITY, Quat::IDENTITY);
                history.resolve(base, side, Duration::ZERO).unwrap();
                let q = Quat::from_rotation_y(0.39);
                let mut moving = knuckles(side, q, q);
                for p in moving.positions.iter_mut().flatten() {
                    *p += Vec3::new(0.124, -0.07, 0.02);
                }
                moving.positions[20].as_mut().unwrap().y += 0.016;
                let expected = moving.joints(side).unwrap();
                moving.positions[missing] = None;
                moving.rotations[missing] = None;
                moving.tracked[missing] = false;
                let actual = history
                    .resolve(moving, side, Duration::from_millis(28))
                    .unwrap();
                for (i, (a, b)) in actual.iter().zip(expected).enumerate() {
                    assert!(
                        a.position.distance(b.position) < 0.0001,
                        "side={side} lost={missing} changed={i}"
                    );
                }
                let mut h = hand();
                h.joints = actual;
                let x = Selector::default().sample(
                    side,
                    Controller::default(),
                    Some(h),
                    Quat::IDENTITY,
                    1. / 72.,
                );
                assert!(game(x, side).is_some());
            }
        }
    }

    #[test]
    fn repairs_expire_and_do_not_create_a_palm_out_of_untracked_data() {
        use std::time::Duration;
        let mut history = JointHistory::default();
        let mut m = knuckles(0, Quat::IDENTITY, Quat::IDENTITY);
        history.resolve(m, 0, Duration::ZERO).unwrap();
        for i in [8, 9, 17] {
            m.positions[i] = None;
            m.rotations[i] = None;
            m.tracked[i] = false;
        }
        for tick in 1..=6 {
            assert!(
                history
                    .resolve(m, 0, Duration::from_millis(tick * 14))
                    .is_ok()
            );
            assert!(history.repaired());
        }
        assert!(history.resolve(m, 0, Duration::from_millis(150)).is_err());
        m.tracked.fill(false);
        assert!(history.resolve(m, 0, Duration::from_millis(155)).is_err());
        let mut bad = knuckles(0, Quat::IDENTITY, Quat::IDENTITY);
        bad.positions[15] = Some(Vec3::splat(22.));
        assert_eq!(
            history
                .resolve(bad, 0, Duration::from_millis(160))
                .unwrap_err(),
            "outlier"
        );
        bad.positions[15] = None;
        let real = history.resolve(bad, 0, Duration::from_millis(175)).unwrap();
        assert!(!bad.all_tips());
        assert!(real[15].position.is_finite());
    }

    #[test]
    fn under_rotating_palm_follows_tracked_knuckles_without_altering_fingers() {
        for side in 0..2 {
            let sign = if side == 0 { 1. } else { -1. };
            let rest = Quat::from_euler(glam::EulerRot::YXZ, 0.22, -0.19, sign * 0.41);
            for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
                for degrees in [30f32, 60., 90., 165.] {
                    let rotation = |f: f32| {
                        rest * Quat::from_axis_angle(axis, sign * f * degrees.to_radians())
                    };
                    let true_q = rotation(1.);
                    let data = knuckles(side, true_q, rotation(0.25));
                    let joints = data.joints(side).unwrap();
                    for i in [0, 1] {
                        let miss = true_q.angle_between(joints[i].orientation).to_degrees();
                        assert!(
                            miss < 0.08,
                            "hand {side} joint {i} angle {degrees} deg lost {miss} deg"
                        );
                    }
                    for (i, j) in joints.iter().enumerate() {
                        assert_eq!(j.position, data.positions[i].unwrap());
                        if i >= 2 {
                            assert_eq!(j.orientation, data.rotations[i].unwrap());
                        }
                    }
                    let mut selector = Selector::default();
                    let mut h = hand();
                    h.joints = joints;
                    let result = selector.sample(
                        side,
                        Controller::default(),
                        Some(h),
                        Quat::IDENTITY,
                        1. / 72.,
                    );
                    let mut packet = orbit_pcvr::Tracking::default();
                    packet.hands[side] = result.controller;
                    packet.fingers[side] = result.fingers;
                    let base = orbit_pcvr::skeleton::hand_frame(&packet, side)
                        .unwrap()
                        .anchor;
                    let anatomical = Quat::from_array(base.rotation)
                        * orbit_pcvr::skeleton::touch_palm_axes(side);
                    assert!(anatomical.dot(true_q).abs() > 0.999999);
                }
            }
        }
    }

    #[test]
    fn do_not_replace_good_angles_or_trust_an_occluded_or_twisted_knuckle_row() {
        let measured = Quat::from_rotation_z(0.08);
        let reliable = knuckles(0, Quat::IDENTITY, measured);
        assert_eq!(reliable.joints(0).unwrap()[0].orientation, measured);
        let mut weak = knuckles(1, Quat::from_rotation_x(1.), measured);
        weak.tracked[7] = false;
        assert_eq!(weak.joints(1).unwrap()[0].orientation, measured);
        weak.tracked[7] = true;
        weak.positions.swap(7, 22);
        assert_eq!(weak.joints(1).unwrap()[0].orientation, measured);
    }

    #[test]
    fn menu_and_grip_distinct_from_trigger() {
        let mut f = armed();
        let mut h = hand();
        h.strengths[1] = 0.90;
        sample(&mut f, h);
        let c = sample(&mut f, h).controller;
        assert!(c.squeeze > 0.99 && c.trigger == 0.);
        h.strengths = [0., 0., 0., 1.];
        for _ in 0..10 {
            assert!(!sample(&mut f, h).menu);
        }
        for _ in 0..6 {
            sample(&mut f, hand());
        }
        for _ in 0..5 {
            sample(&mut f, h);
        }
        let result = sample(&mut f, h);
        assert!(result.menu);
        assert_eq!(result.controller.buttons, TRACKED | OPTICAL);
    }
    #[test]
    fn touch_takes_priority_but_idle_table_does_not() {
        let mut f = Selector::default();
        let mut c = Controller {
            buttons: TRACKED,
            ..Default::default()
        };
        let update = |f: &mut Selector, c| f.sample(1, c, Some(hand()), Quat::IDENTITY, 0.014);
        assert_eq!(update(&mut f, c).controller, c);
        for _ in 0..10 {
            update(&mut f, c);
        }
        assert_ne!(update(&mut f, c).controller.buttons & OPTICAL, 0);
        c.trigger = 1.;
        let picked = update(&mut f, c);
        assert_eq!(picked.controller, c);
        assert_eq!(picked.fingers, PackedHand::default());
        c.trigger = 0.;
        for _ in 0..12 {
            assert_eq!(update(&mut f, c).controller, c);
        }
    }
    #[test]
    fn focus_reset_does_not_assign_a_parked_controller_while_waiting_for_the_hand() {
        let mut s = armed();
        let mut h = hand();
        h.strengths[0] = 1.;
        sample(&mut s, h);
        assert!(sample(&mut s, h).controller.trigger > 0.95);
        // A system overlay, origin change or missed render may invalidate
        // poses several times before the first camera sample returns.
        for _ in 0..4 {
            s.suspend();
        }
        let mut parked = Controller {
            buttons: TRACKED | REST_TOUCH,
            ..Default::default()
        };
        parked.pose.position = [0.61, 0.8, 0.1];
        for _ in 0..361 {
            let out = s.sample(1, parked, None, Quat::IDENTITY, 1. / 72.);
            assert_eq!(out.controller.buttons, 0, "resumed onto unattended Touch");
            assert_eq!(out.fingers, PackedHand::default());
        }
        let back = s.sample(1, parked, Some(h), Quat::IDENTITY, 1. / 72.);
        assert!(game(back, 1).is_some());
        assert_eq!(back.controller.trigger, 0.);
        assert_eq!(back.controller.pose.velocity, [0.; 3]);
        parked.buttons |= PRIMARY;
        assert_eq!(
            s.sample(1, parked, None, Quat::IDENTITY, 1. / 72.)
                .controller,
            parked
        );
    }

    #[test]
    fn stationary_touch_with_unchanged_analog_input_does_not_own_an_optical_hand() {
        let mut s = armed();
        let mut parked = Controller {
            buttons: TRACKED,
            trigger: 0.38,
            stick: [-0.4, 0.],
            ..Default::default()
        };
        parked.pose.position = [0.79, 0.8, -0.5];
        for _ in 0..90 {
            let out = s.sample(0, parked, Some(hand()), Quat::IDENTITY, 1. / 72.);
            assert!(game(out, 0).is_some());
            assert_eq!(out.controller.trigger, 0.);
        }
        parked.trigger = 0.;
        s.sample(0, parked, Some(hand()), Quat::IDENTITY, 1. / 72.);
        parked.trigger = 0.95;
        assert_eq!(
            s.sample(0, parked, Some(hand()), Quat::IDENTITY, 1. / 72.)
                .controller,
            parked
        );
    }

    #[test]
    fn hands_free_tracking_survives_old_touch_and_a_missed_render_frame() {
        let mut f = armed();
        let mut c = Controller {
            buttons: TRACKED | REST_TOUCH,
            ..Default::default()
        };
        c.pose.position = [-0.7, 0.98, 0.0];
        let tick = |f: &mut Selector, c, h, dt| f.sample(0, c, h, Quat::IDENTITY, dt);
        // A controller left on the table gets a noisy velocity when Quest
        // relocalizes. It is far from the unobstructed palm.
        c.pose.velocity = [0.35, 0., 0.];
        assert_ne!(
            tick(&mut f, c, Some(hand()), 0.014).controller.buttons & OPTICAL,
            0
        );
        c.pose.velocity = [0.; 3];
        assert_ne!(
            tick(&mut f, c, Some(hand()), 0.11).controller.buttons & OPTICAL,
            0
        );
        // No button or pose is allowed to jump to the resting controller.
        assert_eq!(
            tick(&mut f, Controller::default(), None, 0.014)
                .controller
                .buttons,
            0
        );
        for _ in 0..50 {
            assert_eq!(tick(&mut f, c, None, 0.014).controller.buttons, 0);
        }
        let regained = tick(&mut f, c, Some(hand()), 0.014);
        assert_ne!(regained.controller.buttons & OPTICAL, 0);
        assert_eq!(regained.controller.trigger, 0.);
        c.squeeze = 0.8;
        assert_eq!(tick(&mut f, c, None, 0.014).controller, c);
    }

    #[test]
    fn optical_finger_motion_never_requires_a_pinch_button() {
        let mut f = armed();
        let mut h = hand();
        h.reserved = true;
        let before = sample(&mut f, h);
        for tip in [5, 10, 15, 20, 25] {
            let mut bend = h;
            bend.joints[tip].position.y -= 0.02;
            let after = sample(&mut f, bend);
            assert_eq!(after.controller, before.controller);
            assert_ne!(after.fingers, before.fingers);
        }
    }

    #[test]
    fn distant_touch_relocalization_cannot_steal_a_bare_hand_during_an_occlusion() {
        let dt = 1. / 72.;
        let mut s = Selector::default();
        let mut parked = Controller {
            buttons: TRACKED | REST_TOUCH,
            ..Default::default()
        };
        parked.pose.position = [-0.7, 0.83, 0.15];
        let mut d = Delivery::default();
        for _ in 0..15 {
            let x = s.sample(0, parked, Some(hand()), Quat::IDENTITY, dt);
            d.finish(x, Ok(Joint::default()), None, dt);
        }
        // A resting controller can reacquire an offset and a velocity.
        // Its raw pose stays on the table after the first glitch.
        parked.pose.position[0] += 0.12;
        parked.pose.velocity = [0.6, 0., 0.];
        for tick in 1..=5 {
            let x = s.sample(0, parked, None, Quat::IDENTITY, dt);
            let actual = d.finish(x, Err("inactive"), None, dt);
            assert!(
                game(actual, 0).is_some(),
                "parked Touch stole the role on gap frame {tick}"
            );
            assert_eq!(actual.controller.trigger, 0.);
        }
        let mut real = hand();
        real.strengths[0] = 1.;
        let found = s.sample(0, parked, Some(real), Quat::IDENTITY, dt);
        assert!(game(found, 0).is_some());
        assert_eq!(found.controller.trigger, 0.);
        parked.trigger = 0.8;
        let picked = s.sample(0, parked, None, Quat::IDENTITY, dt);
        assert_eq!(picked.controller, parked);
        assert_eq!(picked.fingers, PackedHand::default());
    }

    #[test]
    fn distant_touch_first_seen_during_a_miss_is_not_a_pickup() {
        let mut s = armed();
        let mut c = Controller {
            buttons: TRACKED,
            ..Default::default()
        };
        c.pose.position = [-0.75, 0.66, 0.25];
        c.pose.velocity = [0.45, 0., 0.];
        for _ in 0..7 {
            assert_eq!(
                s.sample(0, c, None, Quat::IDENTITY, 1. / 72.)
                    .controller
                    .buttons,
                0
            );
        }
        c.trigger = 1.;
        assert_eq!(s.sample(0, c, None, Quat::IDENTITY, 1. / 72.).controller, c);
    }

    #[test]
    fn putting_down_and_retrieving_touch_requires_real_movement_or_a_click() {
        let mut s = Selector::default();
        let dt = 1. / 72.;
        let mut touch = Controller {
            buttons: TRACKED | REST_TOUCH,
            trigger: 0.08,
            stick: [0.13, 0.],
            ..Default::default()
        };
        touch.pose.position = [0.6, 0.9, -0.7];
        for _ in 0..20 {
            s.sample(1, touch, Some(hand()), Quat::IDENTITY, dt);
        }
        assert!(game(s.sample(1, touch, Some(hand()), Quat::IDENTITY, dt), 1).is_some());
        touch.pose.velocity = [0., 0.8, 0.];
        for _ in 0..5 {
            touch.pose.position[1] += 0.8 * dt;
            s.sample(1, touch, None, Quat::IDENTITY, dt);
        }
        let picked = s.sample(1, touch, None, Quat::IDENTITY, dt);
        assert_eq!(picked.controller, touch);
        assert_eq!(picked.fingers, PackedHand::default());
        assert!(!picked.menu);
    }

    #[test]
    fn actual_touch_motion_returns_control_and_releases_pinch() {
        let mut f = armed();
        let mut h = hand();
        h.strengths[0] = 1.;
        sample(&mut f, h);
        assert!(sample(&mut f, h).controller.trigger > 0.9);
        let mut c = Controller {
            buttons: TRACKED,
            ..Default::default()
        };
        // A real pickup starts at the last measured palm, in tracking space.
        c.pose.position = h.joints[0].position.to_array();
        c.pose.velocity = [0.6, 0., 0.];
        assert_eq!(
            f.sample(0, c, None, Quat::IDENTITY, 0.014)
                .controller
                .buttons,
            0
        );
        for _ in 0..4 {
            f.sample(0, c, None, Quat::IDENTITY, 0.014);
        }
        let input = f.sample(0, c, None, Quat::IDENTITY, 0.014);
        assert_eq!(input.controller, c);
        assert_eq!(input.fingers, PackedHand::default());
        assert!(!input.menu);
    }

    #[test]
    fn resting_touch_with_capacitive_bits_cannot_hide_optical_fingers() {
        let mut f = Selector::default();
        let mut c = Controller {
            buttons: TRACKED | TRIGGER_TOUCH | REST_TOUCH,
            ..Default::default()
        };
        let mut h = hand();
        let mut result = Input::default();
        for _ in 0..48 {
            result = f.sample(0, c, Some(h), Quat::IDENTITY, 1. / 72.);
        }
        assert_ne!(
            result.controller.buttons & OPTICAL,
            0,
            "stationary capsense wins forever"
        );
        assert_ne!(result.fingers, PackedHand::default());
        h.strengths[0] = 1.;
        for _ in 0..4 {
            result = f.sample(0, c, Some(h), Quat::IDENTITY, 1. / 72.);
        }
        assert!(result.controller.trigger > 0.9);
        c.buttons |= PRIMARY;
        let result = f.sample(0, c, Some(h), Quat::IDENTITY, 1. / 72.);
        assert_eq!(result.controller, c);
    }

    #[test]
    fn stick_clutch_never_clicks_on_release() {
        let mut f = armed();
        let mut h = hand();
        h.strengths[2] = 1.;
        for _ in 0..5 {
            sample(&mut f, h);
        }
        for j in &mut h.joints {
            j.position.x += 0.1;
        }
        let pushed = sample(&mut f, h);
        assert_eq!(pushed.controller.stick, [1., 0.]);
        assert_eq!(sample(&mut f, hand()).controller.buttons, TRACKED | OPTICAL);
        let mut f = armed();
        for _ in 0..6 {
            sample(&mut f, h);
        }
        assert_ne!(sample(&mut f, hand()).controller.buttons & PRIMARY, 0);
    }
    #[test]
    fn missing_aim_retains_fingers_and_invalid_joints_drop_only_one_hand() {
        let mut f = armed();
        let mut h = hand();
        h.aim = None;
        assert_ne!(sample(&mut f, h).controller.buttons & OPTICAL, 0);
        h.joints[14].position.z = f32::NAN;
        assert_eq!(sample(&mut f, h).controller.buttons, 0);
    }
}
