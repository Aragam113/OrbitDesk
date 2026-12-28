use glam::{Quat, Vec3};
use orbit_pcvr::{
    Tracking, buttons,
    skeleton::{Joint, PackedHand, raw_from_aim},
};
// Tilt and translate the whole tracked hand. Pointer and head are independent.
// Keep joint targets in room space. This avoids comparing a driver convention
// with its own inverse and catches a tilt even if all finger lengths match.
pub fn specimen(side: usize, posture: usize, time: f32) -> [Joint; 26] {
    let sign = if side == 0 { 1. } else { -1. };
    let (pitch, yaw, roll, height) = [
        (0., 0., 0., 0.),
        (0.32, -0.5, 1.45, 0.18),
        (-0.60, 0.20, -0.73, 0.02),
        (0.85, 0.57, 0.25, 0.23),
        (-0.24, -0.38, 2.71, 0.29),
    ][posture];
    let rotation = Quat::from_euler(glam::EulerRot::YXZ, sign * yaw, pitch, sign * roll);
    let wrist = Vec3::new(
        -sign * (0.20 + 0.22 * height),
        1.30 + height,
        -0.43 + 0.31 * height,
    );
    let mut joints = [Joint::default(); 26];
    joints[1] = Joint {
        position: wrist,
        orientation: rotation,
    };
    for (finger, start) in [2, 6, 11, 16, 21].into_iter().enumerate() {
        let curl = if finger == 1 && posture == 0 {
            0.65 + 0.60 * (time * 6.).sin()
        } else {
            0.10 + 0.035 * (finger * posture) as f32
        };
        let mut pos = wrist + rotation * Vec3::new((2. - finger as f32) * 0.018 * sign, 0., -0.01);
        let mut rot =
            rotation * Quat::from_rotation_y(sign * [-0.8, -0.13, 0., 0.07, 0.12][finger]);
        for step in 0..(if finger == 0 { 4 } else { 5 }) {
            if step > 0 && step != (if finger == 0 { 3 } else { 4 }) {
                rot *= Quat::from_rotation_x(-curl);
            }
            joints[start + step] = Joint {
                position: pos,
                orientation: rot,
            };
            let length = if finger == 0 {
                [0.032, 0.030, 0.024, 0., 0.]
            } else {
                [0.063, 0.041, 0.025, 0.019, 0.]
            };
            pos += rot * Vec3::NEG_Z * length[step];
        }
    }
    joints[0] = Joint {
        position: joints[11].position.lerp(joints[12].position, 0.5),
        orientation: rotation,
    };
    joints
}

pub fn virtual_hands(time: f32, seq: u32, posture: usize) -> Tracking {
    let mut t = Tracking {
        seq,
        ipd: 0.06773,
        ..Default::default()
    };
    t.head.position = [0., 1.62, 0.];
    for side in 0..2 {
        let joints = specimen(side, posture, time);
        let aim = Quat::from_euler(glam::EulerRot::YXZ, (side as f32 - 0.5) * 0.45, 0.21, -0.16);
        let raw = raw_from_aim(side, joints[0].position, aim);
        let c = &mut t.hands[side];
        c.buttons = buttons::TRACKED | buttons::OPTICAL;
        c.pose.position = raw.position.to_array();
        c.pose.rotation = raw.orientation.to_array();
        let relative = std::array::from_fn(|i| outer(&joints, i + 1).relative_to(raw));
        t.fingers[side] = PackedHand::pack_at(&relative, joints[0].relative_to(raw)).unwrap();
    }
    t
}

/// Distinct from the XR centre. Same rounded fingertip radii as the test
/// runtime. A headset supplies its measurements and never uses this table.
pub fn outer(joints: &[Joint; 26], i: usize) -> Joint {
    let r = match i {
        5 => 0.0096,
        10 => 0.0077,
        15 => 0.0069,
        20 | 25 => 0.0065,
        _ => 0.,
    };
    let mut j = joints[i];
    j.position += j.orientation * Vec3::NEG_Z * r;
    j
}
