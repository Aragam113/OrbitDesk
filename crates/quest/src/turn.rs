//! Optional wrist response, centred in a comfortable pose. The neutral
//! orientation is local to the session heading. Looking around never moves it.
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};

pub const GAINS: [f32; 6] = [1., 1.25, 1.5, 2., 3., 4.];

#[derive(Default, Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Turn {
    pub palm_axes: bool,
    pub level: u8,
    centre: Option<[f32; 4]>,
}

impl Turn {
    pub fn sanitize(&mut self) {
        if self.level as usize >= GAINS.len() {
            self.level = 0;
        }
        if !self
            .centre
            .is_some_and(|q| Quat::from_array(q).is_normalized())
        {
            self.centre = None;
            self.level = 0;
        }
    }
    pub fn centred(self) -> bool {
        self.centre.is_some()
    }
    pub fn capture(&mut self, heading: Quat, palm: Quat, level: u8) {
        self.centre = Some((heading.conjugate() * palm).normalize().to_array());
        self.level = level;
        self.sanitize();
    }

    pub fn angles(self, heading: Quat, palm: Quat) -> Option<[f32; 2]> {
        let rest = (heading * Quat::from_array(self.centre?)).normalize();
        let sent = self.response(heading, palm, Vec3::ZERO).0;
        Some([palm, sent].map(|q| {
            let d = rest.conjugate() * q;
            (2. * d.xyz().length().atan2(d.w.abs())).to_degrees()
        }))
    }

    /// Scale tan(angle/2), not Euler angles. The map is monotone, respects
    /// q and -q, and converges to the same half-turn at either end. Its
    /// derivative at rest is the selected gain. Transform angular velocity
    /// as well so SteamVR's extrapolation follows the same pose curve.
    pub fn response(self, heading: Quat, palm: Quat, omega: Vec3) -> (Quat, Vec3) {
        let Some(centre) = self.centre else {
            return (palm, omega);
        };
        let Some(&gain) = GAINS.get(self.level as usize) else {
            return (palm, omega);
        };
        if gain == 1. {
            return (palm, omega);
        }
        let rest = (heading * Quat::from_array(centre)).normalize();
        let delta = rest.conjugate() * palm;
        let w = rest.conjugate() * omega;
        let twice_derivative = Quat::from_xyzw(w.x, w.y, w.z, 0.) * delta;
        let scale = |q: Quat| Quat::from_xyzw(gain * q.x, gain * q.y, gain * q.z, q.w);
        let y = scale(delta);
        let dy = scale(twice_derivative);
        let angular = rest * ((dy * y.conjugate()).xyz() / y.length_squared());
        ((rest * y).normalize(), angular.clamp_length_max(35.))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn error(a: Quat, b: Quat) -> f32 {
        let q = a.conjugate() * b;
        2. * q.xyz().length().atan2(q.w.abs())
    }

    #[test]
    fn response_is_monotone_in_both_directions_and_never_wraps() {
        let heading = Quat::from_rotation_y(0.55);
        let zero = Quat::from_euler(glam::EulerRot::YXZ, 0.4, -0.5, -1.);
        for axis in [
            Vec3::X,
            Vec3::NEG_Y,
            Vec3::Z,
            Vec3::new(1.2, -1., 0.4).normalize(),
        ] {
            for (index, gain) in GAINS.iter().enumerate() {
                let mut turn = Turn::default();
                turn.capture(heading, zero, index as u8);
                let mut prev = -1.;
                for step in 0..=180 {
                    let rel = Quat::from_axis_angle(axis, (step as f32).to_radians());
                    let q = zero * rel;
                    let mapped = turn.response(heading, q, Vec3::ZERO).0;
                    let other = turn.response(heading, -q, Vec3::ZERO).0;
                    assert!(error(mapped, other) < 0.000002);
                    let amount = error(zero, mapped).to_degrees();
                    assert!(amount > prev, "{gain} {step}: {amount} <= {prev}");
                    assert!(amount + 0.001 >= step as f32);
                    if step == 1 {
                        assert!((amount - gain).abs() < 0.005);
                    }
                    if step == 180 || index == 0 {
                        assert!(error(mapped, q) < 0.000002);
                    }
                    if step > 0 && step < 178 {
                        assert!((zero.conjugate() * mapped).xyz().normalize().dot(axis) > 0.99999);
                    }
                    prev = amount;
                }
            }
        }
    }

    #[test]
    fn derivative_matches_a_moving_hand_and_preserves_a_stationary_one() {
        let heading = Quat::from_rotation_y(-0.2);
        let rest = Quat::from_rotation_z(-0.6);
        for i in [0, 2, 3, 5] {
            let mut turn = Turn::default();
            turn.capture(heading, rest, i);
            for k in 0..37 {
                let q = Quat::from_rotation_y(k as f32 * 0.1) * rest;
                let spin = Vec3::new(0.92, -1.34, 1.08);
                let (_, omega) = turn.response(heading, q, spin);
                let dt = 0.0005;
                let advance = |t: f32| {
                    turn.response(heading, Quat::from_scaled_axis(spin * t) * q, spin)
                        .0
                };
                let actual = (advance(dt) * advance(-dt).conjugate()).to_scaled_axis() / (2. * dt);
                assert!(omega.distance(actual) < 0.003, "{omega:?} vs {actual:?}");
                assert!(turn.response(heading, q, Vec3::ZERO).1.length() < 0.00001);
            }
        }
    }
}
