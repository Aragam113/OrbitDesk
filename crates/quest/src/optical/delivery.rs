//! Last step before the PCVR packet, after calibration and real gestures.
//! Keep any temporary display pose out of input recognition and recentering.
use super::{Controller, Input, Joint, OPTICAL, PALM_AXES, TRACKED};
use glam::{Quat, Vec3};

// Five consecutive misses at 72 Hz. Never renew from a held frame.
const GRACE_S: f32 = 0.080;
// Body-based palm estimates may cover a short wide stroke. This is not a
// license to display a tracked hand indefinitely after it leaves the room.
const WIDE_S: f32 = 0.350;
// Permit two skipped updates at 72 Hz. Never renew the optical deadline.
const WIDE_MISS_S: f32 = 0.042;

// Keep one 72 Hz sample at real speed, brake to zero in the next 22 ms.
// Integrate from the last real measurement, never from a previous estimate.
fn coast(v: Vec3, age: f32, cap: f32) -> (Vec3, Vec3) {
    let first = 1. / 72.;
    let brake = 0.022;
    let t = (age - first).clamp(0., brake);
    let step = v * (age.min(first) + t * (1. - 0.5 * t / brake));
    if step.length_squared() >= cap * cap {
        (step.clamp_length_max(cap), Vec3::ZERO)
    } else {
        (step, v * (1. - t / brake))
    }
}
#[derive(Default)]
pub struct Delivery {
    measured: Option<(Input, Joint)>,
    age: f32,
    wide: Option<Joint>,
    since_wide: f32,
}
impl Delivery {
    pub fn can_bridge(&self) -> bool {
        self.measured.is_some()
    }
    pub fn using_wide(&self) -> bool {
        self.wide.is_some()
    }
    pub fn accepts(&self, p: Joint, dt: f32) -> bool {
        let Some((_, original)) = self.measured else {
            return false;
        };
        let from = self.wide.unwrap_or(original);
        let interval = (self.since_wide + dt).min(GRACE_S);
        p.position.is_finite()
            && p.orientation.is_normalized()
            && p.position.distance(original.position) < 1.3
            && p.position.distance(from.position) <= 0.055 + 10. * interval
            && p.orientation.angle_between(from.orientation) <= 0.42 + 32. * interval
    }
    pub fn finish(
        &mut self,
        input: Input,
        camera: Result<Joint, &'static str>,
        wide: Option<Joint>,
        dt: f32,
    ) -> Input {
        let c = input.controller;
        if camera.is_ok() || c.buttons & TRACKED != 0 {
            self.age = 0.;
            self.wide = None;
            self.since_wide = 0.;
            self.measured = camera
                .ok()
                .filter(|_| c.buttons & (TRACKED | OPTICAL) == TRACKED | OPTICAL)
                .map(|palm| (input, palm));
            return input;
        }
        self.age += dt;
        if !(dt > 0. && dt < 0.095 && self.age <= WIDE_S)
            || !matches!(
                camera,
                Err("inactive" | "locate" | "untracked" | "joint" | "basis" | "palm" | "wrist")
            )
        {
            *self = Self::default();
        }
        let Some((last, original)) = self.measured else {
            return input;
        };
        let mut output = Input {
            controller: Controller {
                pose: last.controller.pose,
                buttons: last.controller.buttons & (TRACKED | OPTICAL | PALM_AXES),
                ..Default::default()
            },
            fingers: last.fingers,
            menu: false,
        };
        // A wide estimate contributes only a rigid displacement. It cannot
        // modify the shape, attributes or buttons of the measured hand.
        if let Some(p) = wide.filter(|&p| self.accepts(p, dt)) {
            self.wide = Some(p);
            self.since_wide = 0.;
        } else {
            self.since_wide += dt;
            if self.wide.is_some() && (wide.is_some() || self.since_wide > WIDE_MISS_S) {
                // A discontinuity must not send the hand back to an old pose.
                *self = Self::default();
                return input;
            }
        }
        if let Some(p) = self.wide {
            let pose = &mut output.controller.pose;
            let delta = (p.orientation * original.orientation.conjugate()).normalize();
            pose.position =
                (p.position + delta * (Vec3::from_array(pose.position) - original.position)).into();
            pose.rotation = (delta * Quat::from_array(pose.rotation)).normalize().into();
            pose.velocity = [0.; 3];
            pose.angular = [0.; 3];
            return output;
        }
        if self.age > GRACE_S {
            *self = Self::default();
            return input;
        }
        let mut pose = last.controller.pose;
        let basis = Quat::from_array(pose.rotation);
        let arm = basis * last.fingers.anchor_position();
        let omega = Vec3::from_array(pose.angular);
        let velocity = Vec3::from_array(pose.velocity) + omega.cross(arm);
        let (shift, speed) = coast(velocity, self.age, 0.080);
        let (angle, spin) = coast(omega, self.age, 0.32);
        let turn = Quat::from_scaled_axis(angle);
        let new_arm = turn * arm;
        pose.position = (Vec3::from_array(pose.position) + shift + (arm - new_arm)).into();
        pose.rotation = (turn * basis).normalize().into();
        pose.velocity = (speed - spin.cross(new_arm)).clamp_length_max(30.).into();
        pose.angular = spin.into();
        output.controller.pose = pose;
        output
    }
}
