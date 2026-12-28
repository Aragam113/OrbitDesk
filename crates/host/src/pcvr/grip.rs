//! OpenXR reports a grip pose. OpenVR apps use the raw device transform plus
//! offsets supplied by the active render model. Invert that offset once here.
//! Read only the two installed Quest Touch model definitions, never mesh data.
use glam::{Quat, Vec3};
use orbit_pcvr::{Controller, buttons};
use serde::Deserialize;
use std::path::Path;

#[derive(Deserialize)]
struct Model {
    components: Components,
}
#[derive(Deserialize)]
struct Components {
    openxr_grip: Grip,
}
#[derive(Deserialize)]
struct Grip {
    component_local: Transform,
}
#[derive(Deserialize)]
struct Transform {
    origin: [f32; 3],
    rotate_xyz: [f32; 3],
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Calibration {
    origin: Vec3,
    inverse: Quat,
}
impl Calibration {
    fn parse(data: &[u8]) -> Option<Self> {
        let t = serde_json::from_slice::<Model>(data)
            .ok()?
            .components
            .openxr_grip
            .component_local;
        let origin = Vec3::from_array(t.origin);
        let [pitch, yaw, roll] = t.rotate_xyz;
        // The supported Touch Plus definition is a rotation about X only.
        if origin.length() > 0.25 || pitch.abs() > 90. || yaw != 0. || roll != 0. {
            return None;
        }
        Some(Self {
            origin,
            inverse: Quat::from_rotation_x(-pitch.to_radians()),
        })
    }
    fn read(path: &Path, side: &str) -> Option<Self> {
        let stem = format!("oculus_quest_plus_controller_{side}");
        let file = path
            .join("resources")
            .join("rendermodels")
            .join(&stem)
            .join(format!("{stem}.json"));
        if std::fs::metadata(&file).ok()?.len() > 1024 * 1024 {
            return None;
        }
        Self::parse(&std::fs::read(file).ok()?)
    }
    pub fn load() -> [Self; 2] {
        let Ok(runtime) = super::runtime::detect() else {
            return Default::default();
        };
        ["left", "right"].map(|side| Self::read(&runtime.root, side).unwrap_or_default())
    }
    fn apply(self, controller: &mut Controller) {
        // Optical poses already refer to the raw virtual device, with its
        // skeleton expressed in this exact local frame.
        if controller.buttons & (buttons::TRACKED | buttons::OPTICAL) != buttons::TRACKED {
            return;
        }
        let p = &mut controller.pose;
        let raw = (Quat::from_array(p.rotation) * self.inverse).normalize();
        let delta = -(raw * self.origin);
        p.position = (Vec3::from_array(p.position) + delta).to_array();
        p.rotation = raw.to_array();
        p.velocity = (Vec3::from_array(p.velocity) + Vec3::from_array(p.angular).cross(delta))
            .clamp_length_max(39.)
            .to_array();
    }
}

pub(crate) fn for_driver(
    mut t: orbit_pcvr::Tracking,
    calibration: [Calibration; 2],
) -> orbit_pcvr::Tracking {
    for (controller, grip) in t.hands.iter_mut().zip(calibration) {
        grip.apply(controller);
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn touch_plus_grip_and_velocity_recover_the_openxr_sample() {
        use orbit_pcvr::{Tracking, skeleton::grip_origin};
        let mut t = Tracking::default();
        t.hands[1].buttons = buttons::TRACKED | buttons::OPTICAL;
        let calibration = [0, 1].map(|i| Calibration {
            origin: grip_origin(i),
            inverse: Quat::from_rotation_x(-20.6f32.to_radians()),
        });
        let optical = t.hands[1];
        for side in 0..2 {
            let omega = Vec3::new(1.0, 0.9, -1.7);
            let xyzw = Quat::from_euler(glam::EulerRot::ZXY, 1.52, -0.25, 0.85);
            let grip = Vec3::new(0.024, 1.31, -0.58);
            let velocity = Vec3::new(0.18, -0.1, 0.04);
            t.hands[side] = Controller {
                buttons: buttons::TRACKED,
                pose: orbit_pcvr::Pose {
                    position: grip.into(),
                    rotation: xyzw.to_array(),
                    velocity: velocity.into(),
                    angular: omega.into(),
                },
                ..Default::default()
            };
            let raw = for_driver(t, calibration).hands[side].pose;
            let q = Quat::from_array(raw.rotation);
            let back = q * grip_origin(side);
            assert!(Vec3::from_array(raw.position).distance(grip) > 0.1);
            assert!((Vec3::from_array(raw.position) + back).distance(grip) < 1e-6);
            assert!((Vec3::from_array(raw.velocity) + omega.cross(back)).distance(velocity) < 1e-6);
            assert!(
                (q * Quat::from_rotation_x(20.6f32.to_radians()))
                    .dot(xyzw)
                    .abs()
                    > 0.999999
            );
            if side == 0 {
                assert_eq!(for_driver(t, calibration).hands[1], optical);
            }
        }
    }

    #[test]
    fn component_offset_is_applied_once() {
        let model=br#"{"components":{"openxr_grip":{"component_local":{"origin":[0.01,0.0,0.10],"rotate_xyz":[25,0,0]}}}}"#;
        let offset = Calibration::parse(model).unwrap();
        let rotation = Quat::from_rotation_y(0.65) * Quat::from_rotation_x(0.25);
        let mut c = Controller {
            buttons: buttons::TRACKED,
            ..Default::default()
        };
        c.pose.position = [0.35, 1.24, -0.6];
        c.pose.rotation = rotation.to_array();
        c.pose.angular = [1., 2., -1.];
        let grip = c.pose;
        offset.apply(&mut c);
        let raw = Quat::from_array(c.pose.rotation);
        let arm = raw * offset.origin;
        assert!((raw * offset.inverse.inverse()).abs_diff_eq(rotation, 0.00001));
        assert!(
            (Vec3::from_array(c.pose.position) + arm)
                .abs_diff_eq(Vec3::from_array(grip.position), 0.00001)
        );
        assert!(
            (Vec3::from_array(c.pose.velocity) + Vec3::from_array(grip.angular).cross(arm))
                .length()
                < 0.00001
        );
        assert!(Calibration::parse(b"{}").is_none());
    }
}
