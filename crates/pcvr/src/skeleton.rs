//! One set of optical joints per predicted pose. The palm positions the
//! virtual device. Joints 1..25 are in its local frame, never in stage space.
//! Valve wants 31 parent-relative transforms, with scalar-first rotations.
use crate::{Controller, Tracking, buttons};
use bytemuck::{Pod, Zeroable};
use glam::{Quat, Vec3};
use std::f32::consts::{FRAC_PI_2, PI};

const SCALE: f32 = 64_000.;
const UNIT: f32 = i16::MAX as f32;
const BASE: [usize; 5] = [2, 6, 11, 16, 21];
const DISTAL: [usize; 5] = [4, 9, 14, 19, 24];

#[derive(Default, Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
#[repr(C)]
pub struct PackedHand {
    joints: [[i16; 7]; 25],
    anchor: [i16; 7],
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Joint {
    pub position: Vec3,
    pub orientation: Quat,
}
impl Joint {
    pub fn relative_to(self, parent: Self) -> Self {
        let q = parent.orientation.conjugate();
        Self {
            position: q * (self.position - parent.position),
            orientation: (q * self.orientation).normalize(),
        }
    }
}
impl PackedHand {
    /// One packet carries both the game pose and every joint in the
    /// same rigid frame. Half a unit is at most 7.813 micrometres per axis.
    pub fn pack(local: &[Joint; 25]) -> Option<Self> {
        Self::pack_at(local, palm_from_middle(local))
    }
    pub fn pack_at(local: &[Joint; 25], anchor: Joint) -> Option<Self> {
        let mut hand = Self::default();
        for (out, joint) in hand
            .joints
            .iter_mut()
            .chain([&mut hand.anchor])
            .zip(local.iter().chain([&anchor]))
        {
            if !(joint.position.is_finite()
                && joint.position.length_squared() < 0.45 * 0.45
                && joint.orientation.is_normalized())
            {
                return None;
            }
            out[..3].copy_from_slice(
                &joint
                    .position
                    .to_array()
                    .map(|n| (n * SCALE).round() as i16),
            );
            out[3..].copy_from_slice(
                &joint
                    .orientation
                    .to_array()
                    .map(|n| (n * UNIT).round() as i16),
            );
        }
        hand.valid().then_some(hand)
    }
    pub fn use_wrist(&mut self) {
        self.anchor = self.joints[0];
    }
    /// Calibrated palm (or wrist) relative to the raw virtual device.
    /// Rotation during a short gap must keep this pivot in place.
    pub fn anchor_position(&self) -> Vec3 {
        Vec3::from_array(std::array::from_fn(|i| f32::from(self.anchor[i]) / SCALE))
    }
    fn valid_joint(v: &[i16; 7], scale: f32) -> bool {
        let [x, y, z, a, b, c, d] = v.map(f32::from);
        x * x + y * y + z * z <= (0.45 * scale).powi(2)
            && ((a * a + b * b + c * c + d * d) / (UNIT * UNIT) - 1.).abs() < 0.0002
    }
    pub(super) fn valid(&self) -> bool {
        self.joints
            .iter()
            .chain([&self.anchor])
            .all(|v| Self::valid_joint(v, SCALE))
    }
    /// Receive v0.5.0–2 headset datagrams. Their last u16 is padding.
    pub(super) fn legacy(raw: &[u8]) -> Option<Self> {
        if raw.len() != 352 || raw[350..] != [0; 2] {
            return None;
        }
        if raw.iter().all(|v| *v == 0) {
            return Some(Self::default());
        }
        let old: [[i16; 7]; 25] = bytemuck::try_pod_read_unaligned(&raw[..350]).ok()?;
        if !old.iter().all(|v| Self::valid_joint(v, 10_000.)) {
            return None;
        }
        Self::pack(&old.map(|v| unpack_joint(v, 10_000.)))
    }
    /// Display-only estimate. Measure the turns along each finger so that
    /// rotating or translating the entire hand cannot move the indicators.
    pub fn bend(&self) -> Option<[u32; 5]> {
        if !self.valid() {
            return None;
        }
        let joints = self.unpack();
        Some(std::array::from_fn(|finger| {
            let start = BASE[finger] - 1;
            let end = DISTAL[finger] - 1;
            let mut radians = 0.;
            for pair in joints[start..=end].windows(2) {
                let a = pair[0].orientation * Vec3::NEG_Z;
                let b = pair[1].orientation * Vec3::NEG_Z;
                radians += a.dot(b).clamp(-1., 1.).acos();
            }
            let closed = if finger == 0 { 1.8 } else { 3.65 };
            (100. * (radians / closed).clamp(0., 1.)).round() as u32
        }))
    }
    fn unpack(&self) -> [Joint; 25] {
        self.joints.map(|v| unpack_joint(v, SCALE))
    }
}
fn unpack_joint(v: [i16; 7], scale: f32) -> Joint {
    let [x, y, z, a, b, c, d] = v.map(f32::from);
    Joint {
        position: Vec3::new(x, y, z) / scale,
        orientation: Quat::from_xyzw(a, b, c, d).normalize(),
    }
}
/// XR_EXT_hand_tracking defines palm at the midpoint of the middle
/// metacarpal. This is the fallback for packets with no measured palm.
fn palm_from_middle(joints: &[Joint; 25]) -> Joint {
    Joint {
        position: joints[10].position.lerp(joints[11].position, 0.5),
        orientation: joints[10].orientation,
    }
}

/// OpenXR describes the centre and the radius of the fingertip. OpenVR
/// endpoint bones lie on the outer surface. SteamVR subtracts the radius
/// again when exporting an XR_EXT_hand_tracking joint.
pub fn surface_tip(mut joint: Joint, radius: f32) -> Joint {
    if (0.001..=0.020).contains(&radius) {
        joint.position += joint.orientation * Vec3::NEG_Z * radius;
    }
    joint
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Bone {
    pub position: [f32; 4],
    pub wxyz: [f32; 4],
}
impl From<Joint> for Bone {
    fn from(j: Joint) -> Self {
        let [x, y, z, w] = j.orientation.to_array();
        Self {
            position: j.position.extend(1.).to_array(),
            wxyz: [w, x, y, z],
        }
    }
}

pub fn grip_origin(side: usize) -> Vec3 {
    Vec3::new(
        if side == 0 { 0.007 } else { -0.007 },
        -0.00182941,
        0.1019482,
    )
}
/// Keep the virtual Touch Plus grip on the palm and its tip parallel to
/// the user's pointer. The raw pose also parents the optical skeleton.
pub fn raw_from_aim(side: usize, palm: Vec3, aim: Quat) -> Joint {
    let orientation = (aim * Quat::from_rotation_x(37.4_f32.to_radians())).normalize();
    Joint {
        position: palm - orientation * grip_origin(side),
        orientation,
    }
}

fn parent(i: usize) -> usize {
    match i {
        0 | 1 | 26..=30 => 0,
        2 | 6 | 11 | 16 | 21 => 1,
        _ => i - 1,
    }
}
// OpenXR fingers extend along -Z. Valve's left/right fingers extend
// along +X/-X. The wrist frame has its own convention on each hand.
fn wrist_axes(side: usize) -> Quat {
    Quat::from_rotation_x(PI)
        * Quat::from_rotation_z(if side == 0 { -FRAC_PI_2 } else { FRAC_PI_2 })
}
fn finger_axes(side: usize) -> Quat {
    if side == 0 {
        Quat::from_rotation_y(FRAC_PI_2) * Quat::from_rotation_x(PI)
    } else {
        Quat::from_rotation_y(-FRAC_PI_2)
    }
}
fn aux_axes(side: usize) -> Quat {
    let s = if side == 0 { -FRAC_PI_2 } else { FRAC_PI_2 };
    wrist_axes(side) * Quat::from_rotation_y(s) * Quat::from_rotation_x(-s)
}
pub fn bones(sample: &Tracking, side: usize) -> Option<[Bone; 31]> {
    let c = sample.hands.get(side)?;
    let joints = if c.buttons & buttons::OPTICAL != 0 {
        let f = &sample.fingers[side];
        if !f.valid() {
            return None;
        }
        f.unpack()
    } else {
        estimated_grip(side, c)
    };
    Some(joint_bones(joints, side))
}

fn joint_bones(joints: [Joint; 25], side: usize) -> [Bone; 31] {
    let mut device = [Joint::default(); 31];
    let axes = finger_axes(side);
    for (i, j) in joints.iter().enumerate() {
        device[i + 1] = Joint {
            position: j.position,
            orientation: j.orientation * if i == 0 { wrist_axes(side) } else { axes },
        };
    }
    for (target, source) in device[26..].iter_mut().zip(DISTAL) {
        let j = joints[source - 1];
        *target = Joint {
            position: j.position,
            orientation: j.orientation * aux_axes(side),
        };
    }
    std::array::from_fn(|i| device[i].relative_to(device[parent(i)]).into())
}

/// Anatomy in our Touch device frame. The two thumbs point to opposite
/// sides of a flat palm. Device X is the palm normal with a per-side sign.
/// This is the same neutral orientation as the existing Touch skeleton.
/// It is independent of the model's physical openxr_grip transform.
pub fn touch_palm_axes(side: usize) -> Quat {
    let sign = if side == 0 { 1. } else { -1. };
    Quat::from_rotation_z(sign * FRAC_PI_2) * Quat::from_rotation_x(-0.2)
}

/// Anchor the game at the measured palm. Reparent the entire skeleton
/// to the same point, including its nonzero wrist transform. A game using
/// the skeletal wrist retains the original pose, and a game using only
/// the controller pose sees the hand centre instead of its heel.
#[repr(C)]
pub struct HandFrame {
    pub anchor: crate::Pose,
    pub skeleton: [Bone; 31],
    pub tip: [[f32; 4]; 3],
    pub grip: [[f32; 4]; 3],
    pub pointing: u32,
}
const _: () = assert!(size_of::<HandFrame>() == 1144);

fn matrix(j: Joint) -> [[f32; 4]; 3] {
    let m = glam::Mat3::from_quat(j.orientation).transpose();
    std::array::from_fn(|r| m.col(r).extend(j.position[r]).to_array())
}

pub fn hand_frame(t: &Tracking, side: usize) -> Option<HandFrame> {
    let c = t.hands.get(side)?;
    if c.buttons & (buttons::OPTICAL | buttons::TRACKED) != (buttons::OPTICAL | buttons::TRACKED)
        || !c.pose.valid()
        || !t.fingers[side].valid()
    {
        return None;
    }
    let joints = t.fingers[side].unpack();
    let measured = unpack_joint(t.fingers[side].anchor, SCALE);
    let palm_in_device = if c.buttons & buttons::PALM_AXES != 0 {
        Quat::IDENTITY
    } else {
        touch_palm_axes(side)
    };
    // Undo just the neutral local axes. Both bones and the pointer are
    // reparented to this frame, so the wrist and fingertips stay fixed in
    // the room. A rotation in tracking space would break sideways poses.
    let local = Joint {
        orientation: (measured.orientation * palm_in_device.conjugate()).normalize(),
        ..measured
    };
    let basis = Quat::from_array(c.pose.rotation).normalize();
    let offset = basis * local.position;
    let angular = Vec3::from_array(c.pose.angular);
    let velocity = Vec3::from_array(c.pose.velocity) + angular.cross(offset);
    let anchor = crate::Pose {
        position: (Vec3::from_array(c.pose.position) + offset).to_array(),
        rotation: (basis * local.orientation).normalize().to_array(),
        velocity: velocity.clamp_length_max(12.).to_array(),
        angular: c.pose.angular,
    };
    let palm = grip_origin(side);
    let tip = Joint {
        position: palm,
        orientation: Quat::from_rotation_x(-37.4_f32.to_radians()),
    }
    .relative_to(local);
    let grip = Joint {
        position: tip.position,
        orientation: palm_in_device,
    };
    let aligned = joints.map(|j| j.relative_to(local));
    let pointing = aligned[6].orientation.dot(aligned[8].orientation).abs() > 0.94
        && aligned[9].position.distance(aligned[6].position) > 0.041;
    Some(HandFrame {
        anchor,
        skeleton: joint_bones(aligned, side),
        tip: matrix(tip),
        grip: matrix(grip),
        pointing: u32::from(pointing),
    })
}

/// Touch only measures trigger, grip and capacitive contact. Estimate a
/// grasp when it is active instead of retaining the last optical gesture.
fn estimated_grip(side: usize, c: &Controller) -> [Joint; 25] {
    let sign = if side == 0 { 1. } else { -1. };
    let thumb_contact = c.buttons
        & (buttons::REST_TOUCH
            | buttons::STICK_TOUCH
            | buttons::PRIMARY_TOUCH
            | buttons::SECONDARY_TOUCH
            | buttons::PRIMARY
            | buttons::SECONDARY)
        != 0;
    let curls = [
        if thumb_contact { 0.88 } else { 0.15 },
        c.trigger.max(if c.buttons & buttons::TRIGGER_TOUCH != 0 {
            0.28
        } else {
            0.
        }),
        c.squeeze,
        c.squeeze,
        c.squeeze,
    ];
    let length_mm = [
        [34., 31., 24., 0.],
        [68., 42., 24., 18.],
        [66., 46., 26., 20.],
        [61., 43., 25., 19.],
        [54., 34., 20., 17.],
    ];
    let mut joints = [Joint::default(); 25];
    let basis = touch_palm_axes(side);
    let wrist = grip_origin(side) + basis * Vec3::Z * 0.048;
    joints[0] = Joint {
        position: wrist,
        orientation: basis,
    };
    for (finger, start) in BASE.into_iter().enumerate() {
        let thumb = finger == 0;
        let mut position = wrist
            + basis
                * Vec3::new(
                    sign * [0.022, 0.018, 0.005, -0.009, -0.021][finger],
                    if thumb { -0.013 } else { 0. },
                    -0.014,
                );
        let mut orientation =
            basis * Quat::from_rotation_y(sign * [-0.8, -0.11, 0., 0.09, 0.19][finger]);
        let curl = curls[finger];
        if thumb {
            orientation *= Quat::from_rotation_z(-sign * (0.6 + curl));
        }
        for (step, mm) in length_mm[finger]
            .into_iter()
            .enumerate()
            .take(if thumb { 3 } else { 4 })
        {
            let flex = if thumb {
                [0.45, 0.64, 0.49][step]
            } else {
                [0.03, 1.22, 1.45, 0.95][step]
            };
            orientation *= Quat::from_rotation_x(-flex * curl);
            joints[start - 1 + step] = Joint {
                position,
                orientation,
            };
            position += orientation * Vec3::NEG_Z * (mm * 0.001);
        }
        joints[start + if thumb { 2 } else { 3 }] = Joint {
            position,
            orientation,
        };
    }
    joints
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{in_epoch, scoped};
    #[test]
    fn optical_game_origin_can_change_without_moving_wrist_or_fingertips() {
        let mut t = optical();
        for side in 0..2 {
            let joints = t.fingers[side].unpack();
            let palm = Joint {
                position: Vec3::new(0.001, -0.009, 0.102),
                orientation: Quat::from_euler(glam::EulerRot::YXZ, 0.09, 0.21, -0.35),
            };
            t.fingers[side] = PackedHand::pack_at(&joints, palm).unwrap();
            t.hands[side].buttons |= buttons::PALM_AXES;
            let at_palm = hand_frame(&t, side).unwrap();
            assert!(Vec3::from_array(at_palm.anchor.position).distance(palm.position) < 0.00002);
            assert!(
                Quat::from_array(at_palm.anchor.rotation)
                    .dot(palm.orientation)
                    .abs()
                    > 0.999999
            );
            t.fingers[side].use_wrist();
            let at_wrist = hand_frame(&t, side).unwrap();
            for frame in [at_palm, at_wrist] {
                let mut world = [Joint {
                    position: frame.anchor.position.into(),
                    orientation: Quat::from_array(frame.anchor.rotation),
                }; 31];
                for (i, b) in frame.skeleton.into_iter().enumerate() {
                    let root = world[parent(i)];
                    let [w, x, y, z] = b.wxyz;
                    world[i] = Joint {
                        position: root.position + root.orientation * Vec3::from_slice(&b.position),
                        orientation: root.orientation * Quat::from_xyzw(x, y, z, w),
                    };
                    if (1..=25).contains(&i) {
                        assert!(world[i].position.distance(joints[i - 1].position) < 0.00002);
                    }
                }
            }
        }
    }

    #[test]
    fn decode_older_headsets_and_refuse_bad_or_truncated_palms() {
        let mut t = optical();
        t.hands[1] = Controller::default();
        t.fingers[1] = PackedHand::default();
        let data = t.encode();
        let prefix = 4 + std::mem::offset_of!(Tracking, fingers);
        assert!(data.starts_with(b"ODT3"));
        for n in 0..data.len() {
            assert!(Tracking::decode(&data[..n]).is_none());
        }
        let mut old = data[..prefix].to_vec();
        old[3] = b'2';
        let mut packed = t.fingers[0].joints;
        for v in &mut packed {
            for c in &mut v[..3] {
                *c = (f32::from(*c) * 10_000. / SCALE).round() as i16;
            }
        }
        old.extend_from_slice(bytemuck::bytes_of(&packed));
        old.extend_from_slice(&[0; 354]);
        assert_eq!(old.len(), 944);
        let converted = Tracking::decode(&old).unwrap();
        assert_eq!(converted.hands, t.hands);
        for (now, prior) in converted.fingers[0]
            .unpack()
            .iter()
            .zip(t.fingers[0].unpack())
        {
            assert!(now.position.distance(prior.position) < 0.00011);
        }
        old[prefix + 350] = 1;
        assert!(Tracking::decode(&old).is_none());
        old[prefix + 350] = 0;
        old[prefix + 352] = 1;
        assert!(Tracking::decode(&old).is_none());
    }
    fn optical() -> Tracking {
        let mut t = Tracking::default();
        for side in 0..2 {
            t.hands[side].buttons = buttons::TRACKED | buttons::OPTICAL;
            t.hands[side].trigger = 0.6;
            t.fingers[side] = PackedHand::pack(&estimated_grip(side, &t.hands[side])).unwrap();
        }
        t
    }
    // Same physical hand, first holding a Touch and then observed optically.
    // The controller action in the game and the local wrist orientation
    // should stay continuous across that change of input source.
    #[test]
    fn optical_action_has_touch_axes_for_an_identical_hand() {
        let mut worst = 0.0_f32;
        for side in 0..2 {
            for turn in [0., 0.47, 1.57, 2.95, -2.35] {
                let mut t = Tracking::default();
                let c = &mut t.hands[side];
                c.buttons = buttons::TRACKED;
                c.pose.position = [0.2, 1.29, -0.5];
                let actual = Quat::from_euler(glam::EulerRot::YXZ, -0.21, 0.45, turn);
                c.pose.rotation = actual.to_array();
                let joints = estimated_grip(side, c);
                let palm = Joint {
                    position: grip_origin(side),
                    orientation: joints[10].orientation,
                };
                let expected_position = Vec3::from_array(c.pose.position) + actual * palm.position;
                let touch_wrist = bones(&t, side).unwrap()[1];
                t.hands[side].buttons |= buttons::OPTICAL;
                t.fingers[side] = PackedHand::pack_at(&joints, palm).unwrap();
                let received = Tracking::decode(&t.encode()).unwrap();
                let frame = hand_frame(&received, side).unwrap();
                let position_error =
                    Vec3::from_array(frame.anchor.position).distance(expected_position) * 1000.;
                let delta = actual.conjugate() * Quat::from_array(frame.anchor.rotation);
                let diff = |q: Quat| (2. * q.xyz().length().atan2(q.w.abs())).to_degrees();
                let bone = |b: Bone| {
                    let [w, x, y, z] = b.wxyz;
                    Quat::from_xyzw(x, y, z, w)
                };
                let wrist_error = diff(bone(touch_wrist).conjugate() * bone(frame.skeleton[1]));
                let angle_error = diff(delta);
                println!(
                    "BASIS side={side} turn={turn:.2} position={position_error:.3}mm action={angle_error:.3}deg wrist={wrist_error:.3}deg"
                );
                assert!(position_error < 0.02);
                worst = worst.max(angle_error).max(wrist_error);
            }
        }
        assert!(worst < 0.015, "input switch rotated hand {worst:.3} deg");
    }

    #[test]
    fn game_anchor_tracks_metacarpal_center_and_tilt_without_dragging_joints() {
        let t = optical();
        for side in 0..2 {
            let joints = t.fingers[side].unpack();
            let base = hand_frame(&t, side).unwrap().anchor;
            let anchor = Vec3::from_array(base.position);
            let palm = joints[10].position.lerp(joints[11].position, 0.5);
            let anatomical = Quat::from_array(base.rotation) * touch_palm_axes(side);
            let pitch = anatomical.angle_between(joints[10].orientation);
            let offset = anchor.distance(palm);
            println!(
                "ANCHOR side={side} error {:.2} mm, tilt {:.2} deg",
                offset * 1000.,
                pitch.to_degrees()
            );
            assert!(offset < 0.00015 && pitch < 0.001);
        }
    }

    #[test]
    fn both_hands_fit_one_authenticated_datagram() {
        let t = optical();
        let data = scoped(t.encode(), Some(88));
        assert_eq!(data.len(), 972);
        assert!(data.len() < 1150);
        assert_eq!(
            Tracking::decode(in_epoch(&data, Some(88)).unwrap()),
            Some(t)
        );
        let mut bad = t;
        bad.fingers[1].joints[2] = [0; 7];
        assert!(Tracking::decode(&bad.encode()).is_none());
        bad.fingers[1].joints[2] = [i16::MIN; 7];
        assert!(!bad.valid());
        bad = t;
        bad.hands[0].buttons = buttons::OPTICAL;
        assert!(!bad.valid());
        bad = t;
        bad.hands[1].buttons = buttons::TRACKED;
        assert!(!bad.valid());
        bad = t;
        bad.fingers[0].anchor = [0; 7];
        assert!(!bad.valid());
        assert!(Tracking::decode(&t.encode()[..240]).is_none());
    }
    #[test]
    fn both_hand_chains_reconstruct_25_joints_and_aux_positions() {
        let t = optical();
        for side in 0..2 {
            let joints = estimated_grip(side, &t.hands[side]);
            let bones = bones(&t, side).unwrap();
            let mut absolute = [Joint::default(); 31];
            for (i, b) in bones.iter().enumerate() {
                let [x, y, z, h] = b.position;
                let [w, a, d, e] = b.wxyz;
                assert_eq!(h, 1.);
                let p = absolute[parent(i)];
                absolute[i] = Joint {
                    position: p.position + p.orientation * Vec3::new(x, y, z),
                    orientation: p.orientation * Quat::from_xyzw(a, d, e, w),
                };
                assert!(absolute[i].orientation.is_normalized());
                if i == 0 {
                    assert_eq!(absolute[i].position, Vec3::ZERO);
                    continue;
                }
                let j = if i < 26 { i } else { DISTAL[i - 26] };
                let expected = joints[j - 1];
                assert!(absolute[i].position.distance(expected.position) < 0.0001);
                if (2..26).contains(&i) {
                    let axis = if side == 0 { Vec3::X } else { Vec3::NEG_X };
                    assert!(
                        (absolute[i].orientation * axis - expected.orientation * Vec3::NEG_Z)
                            .length()
                            < 0.0002
                    );
                }
            }
        }
    }
    #[test]
    fn ray_and_grip_coincide_after_touch_profile_offsets() {
        for side in 0..2 {
            let palm = Vec3::new(0.1, 1.1, -0.4);
            let aim = Quat::from_rotation_y(0.7) * Quat::from_rotation_x(-0.3);
            let raw = raw_from_aim(side, palm, aim);
            assert!((raw.position + raw.orientation * grip_origin(side)).distance(palm) < 1e-6);
            let tip = raw.orientation * Quat::from_rotation_x(-37.4_f32.to_radians());
            assert!(tip.dot(aim).abs() > 0.99999);
        }
    }
    #[test]
    fn native_wrist_and_pointer_reconstruct_the_same_measured_hand() {
        let mut t = optical();
        for side in 0..2 {
            let palm = Vec3::new(-0.2 + 0.4 * side as f32, 1.3, -0.5);
            let joints = estimated_grip(side, &t.hands[side]).map(|mut j| {
                j.position += palm - grip_origin(side);
                j
            });
            let mut previous = None;
            for native_axes in [false, true] {
                if native_axes {
                    t.hands[side].buttons |= buttons::PALM_AXES;
                }
                for yaw in [-0.5, 0., 0.35] {
                    let aim = Quat::from_rotation_y(yaw) * Quat::from_rotation_x(0.13);
                    let raw = raw_from_aim(side, palm, aim);
                    t.hands[side].pose.position = raw.position.to_array();
                    t.hands[side].pose.rotation = raw.orientation.to_array();
                    t.fingers[side] =
                        PackedHand::pack(&joints.map(|j| j.relative_to(raw))).unwrap();
                    let f = hand_frame(&t, side).unwrap();
                    let q = Quat::from_array(f.anchor.rotation);
                    let base = Vec3::from_array(f.anchor.position);
                    let measured = palm_from_middle(&joints);
                    assert!(base.distance(measured.position) < 0.00015);
                    if native_axes {
                        assert!(q.dot(measured.orientation).abs() > 0.99999);
                    } else {
                        assert!(q.dot(Quat::IDENTITY).abs() > 0.99999);
                    }
                    // /pose/grip retains the anatomical axes for both raw frames.
                    for (column, axis) in [Vec3::X, Vec3::Y, Vec3::Z].into_iter().enumerate() {
                        let local = Vec3::from_array(f.grip.map(|row| row[column]));
                        assert!((q * local - measured.orientation * axis).length() < 0.00015);
                    }
                    let dir = Vec3::from_array(f.tip.map(|row| -row[2]));
                    assert!((q * dir - aim * Vec3::NEG_Z).length() < 0.0003);
                    let p = Vec3::from_array(f.grip.map(|row| row[3]));
                    assert!((base + q * p).distance(palm) < 0.0002);
                    let mut world = [Joint {
                        position: base,
                        orientation: q,
                    }; 31];
                    for (i, b) in f.skeleton.iter().enumerate() {
                        let root = world[parent(i)];
                        let [w, x, y, z] = b.wxyz;
                        world[i] = Joint {
                            position: root.position
                                + root.orientation * Vec3::from_slice(&b.position),
                            orientation: root.orientation * Quat::from_xyzw(x, y, z, w),
                        };
                        if (1..=25).contains(&i) {
                            assert!(world[i].position.distance(joints[i - 1].position) < 0.0002);
                        }
                    }
                    let bend = t.fingers[side].bend().unwrap();
                    if let Some(old) = previous {
                        assert!(bend.iter().zip(old).all(|(a, b)| a.abs_diff(b) <= 1));
                    }
                    previous = Some(bend);
                }
            }
        }
        assert!(hand_frame(&Tracking::default(), 0).is_none());
        assert!(hand_frame(&t, 2).is_none());
    }
    #[test]
    fn bend_indicators_do_not_follow_grip_or_motion_of_other_fingers() {
        for side in 0..2 {
            let mut t = optical();
            let a = t.fingers[side].bend().unwrap();
            assert!(a[1] > 45 && a[2..] == [0; 3]);
            t.hands[side].squeeze = 1.;
            let b = PackedHand::pack(&estimated_grip(side, &t.hands[side]))
                .unwrap()
                .bend()
                .unwrap();
            assert_eq!(a[..2], b[..2]);
            assert!(b[2..].iter().all(|n| *n > 90));
        }
    }

    #[test]
    fn fallback_fingers_respond_independently() {
        let mut t = Tracking::default();
        for side in 0..2 {
            let a = bones(&t, side).unwrap();
            t.hands[side].trigger = 1.;
            let b = bones(&t, side).unwrap();
            assert_ne!(a[7].wxyz, b[7].wxyz);
            assert_eq!(a[12].wxyz, b[12].wxyz);
            t.hands[side].squeeze = 1.;
            let c = bones(&t, side).unwrap();
            assert_ne!(b[12].wxyz, c[12].wxyz);
            assert_eq!(b[7].wxyz, c[7].wxyz);
        }
    }
}
