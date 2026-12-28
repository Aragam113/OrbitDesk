//! Optical hands fill untracked sides. Tracked Touch rays win on their own side.
//! Prefer the runtime aim pose. On runtimes exposing only EXT hand tracking,
//! derive an approximate pointing ray and pinch distances from tracked joints.
use super::actions::pose;
use crate::{
    gesture::{Aim, Gesture},
    room::Hand,
};
use glam::{Quat, Vec3};
use openxr::{self as xr, sys};
use orbit_space::Pose;
use std::ptr;

pub struct Natural {
    pub modes: super::hand_modes::HandModes,
    trackers: [Option<xr::HandTracker>; 2],
    supported: bool,
    running: bool,
    filters: [Gesture; 2],
    previous: Option<xr::Time>,
}
impl Natural {
    fn supports_mixed(session: &xr::Session<xr::OpenGlEs>, system: xr::SystemId) -> bool {
        let inst = session.instance();
        if inst
            .exts()
            .meta_simultaneous_hands_and_controllers
            .is_none()
        {
            return false;
        }
        let mut support = sys::SystemSimultaneousHandsAndControllersPropertiesMETA {
            ty: sys::SystemSimultaneousHandsAndControllersPropertiesMETA::TYPE,
            next: ptr::null_mut(),
            supports_simultaneous_hands_and_controllers: false.into(),
        };
        let mut info = sys::SystemProperties::out(ptr::from_mut(&mut support).cast());
        // Both typed output nodes live through this synchronous property query.
        let result =
            unsafe { (inst.fp().get_system_properties)(inst.as_raw(), system, info.as_mut_ptr()) };
        result == sys::Result::SUCCESS
            && bool::from(support.supports_simultaneous_hands_and_controllers)
    }
    pub fn mixed(&mut self, session: &xr::Session<xr::OpenGlEs>, enable: bool) {
        if !self.supported || self.running == enable || self.trackers.iter().all(Option::is_none) {
            return;
        }
        let Some(api) = session
            .instance()
            .exts()
            .meta_simultaneous_hands_and_controllers
            .as_ref()
        else {
            return;
        };
        let result = if enable {
            let info = sys::SimultaneousHandsAndControllersTrackingResumeInfoMETA {
                ty: sys::SimultaneousHandsAndControllersTrackingResumeInfoMETA::TYPE,
                next: ptr::null(),
            };
            // Only request this mode for the app's active OpenXR session.
            unsafe {
                (api.resume_simultaneous_hands_and_controllers_tracking)(session.as_raw(), &info)
            }
        } else {
            let info = sys::SimultaneousHandsAndControllersTrackingPauseInfoMETA {
                ty: sys::SimultaneousHandsAndControllersTrackingPauseInfoMETA::TYPE,
                next: ptr::null(),
            };
            unsafe {
                (api.pause_simultaneous_hands_and_controllers_tracking)(session.as_raw(), &info)
            }
        };
        self.running = enable && result == sys::Result::SUCCESS;
        log::info!("Hands+Touch requested={enable}, result={result:?}");
    }
    pub fn new(
        session: &xr::Session<xr::OpenGlEs>,
        system: xr::SystemId,
        ext: &xr::ExtensionSet,
    ) -> Self {
        let exts = session.instance().exts();
        let supported = Self::supports_mixed(session, system);
        let trackers = [xr::Hand::LEFT, xr::Hand::RIGHT].map(|which| {
            exts.ext_hand_tracking.as_ref()?;
            let result = if exts.ext_hand_tracking_data_source.is_some() {
                session
                    .create_hand_tracker_with_data_sources(
                        which,
                        &[xr::HandTrackingDataSourceEXT::UNOBSTRUCTED],
                    )
                    .or_else(|_| session.create_hand_tracker(which))
            } else {
                session.create_hand_tracker(which)
            };
            match result {
                Ok(t) => Some(t),
                Err(e) => {
                    log::warn!("Tracking {which:?}: {e}");
                    None
                }
            }
        });
        log::info!(
            "Hands available: {}, aim extension: {}, mixed supported={supported}, detached={}, source={}",
            trackers.iter().any(Option::is_some),
            exts.fb_hand_tracking_aim.is_some(),
            exts.meta_detached_controllers.is_some(),
            exts.ext_hand_tracking_data_source.is_some()
        );
        Self {
            modes: super::hand_modes::HandModes::new(session, ext),
            trackers,
            supported,
            running: false,
            filters: Default::default(),
            previous: None,
        }
    }
    pub fn reset(&mut self) {
        self.filters = Default::default();
        self.previous = None;
    }
    pub fn sample(
        &mut self,
        local: &xr::Space,
        time: xr::Time,
        head: Pose,
        enabled: [bool; 2],
    ) -> [Hand; 2] {
        let elapsed = self
            .previous
            .map_or(0., |last| (time - last).as_nanos() as f32 * 1e-9);
        if elapsed > 0.15 {
            self.reset()
        }
        self.previous = Some(time);
        std::array::from_fn(|i| {
            if !enabled[i] {
                self.filters[i] = Gesture::default();
                return Hand::default();
            }
            let aim = self.trackers[i]
                .as_ref()
                .and_then(|tracker| locate(local, tracker, time, head, i));
            self.filters[i].update(aim, elapsed)
        })
    }
    pub fn gaming(
        &self,
        space: &xr::Space,
        time: xr::Time,
        side: usize,
        lift: f32,
        history: &mut crate::optical::JointHistory,
        elapsed: std::time::Duration,
    ) -> Result<crate::optical::Optical, &'static str> {
        use crate::optical::{Measurement, Optical};
        use xr::SpaceLocationFlags as F;
        let tracker = self.trackers[side].as_ref().ok_or("no-tracker")?;
        let sample = match read(space, tracker, time, true) {
            Err("locate") => read(space, tracker, time, false)?,
            result => result?,
        };
        let data = Measurement {
            positions: sample.joints.map(|j| {
                j.location_flags.contains(F::POSITION_VALID).then(|| {
                    let p = j.pose.position;
                    Vec3::new(p.x, p.y + lift, p.z)
                })
            }),
            rotations: sample.joints.map(|j| {
                j.location_flags
                    .contains(F::ORIENTATION_VALID)
                    .then(|| pose(j.pose).rotation)
            }),
            tracked: sample
                .joints
                .map(|j| j.location_flags.contains(F::POSITION_TRACKED)),
        };
        let joints = history.resolve(data, side, elapsed)?;
        let aim = sample.pointer();
        let strengths = if let Some((_, bits)) = aim {
            let a = sample.aim;
            let scores = [
                a.pinch_strength_index,
                a.pinch_strength_middle,
                a.pinch_strength_ring,
                a.pinch_strength_little,
            ];
            std::array::from_fn(|i| {
                if bits[i] {
                    1.
                } else if bits.iter().any(|b| *b) {
                    0.
                } else {
                    scores[i].clamp(0., 1.)
                }
            })
        } else if data.all_tips() && !history.repaired() {
            Optical::from_distances(&joints)
        } else {
            [0.; 4]
        };
        Ok(Optical {
            joints,
            motion: if data.tracked[0] && data.positions[0].is_some() {
                sample.motion
            } else {
                Default::default()
            },
            aim: aim.map(|(p, _)| p.rotation),
            strengths,
            reserved: sample.reserved()
                || (aim.is_none() && (!data.all_tips() || history.repaired())),
            tip_radii: [5, 10, 15, 20, 25].map(|i| {
                if data.positions[i].is_some() {
                    sample.joints[i].radius
                } else {
                    0.
                }
            }),
        })
    }
}
struct Sample {
    joints: [xr::HandJointLocation; xr::HAND_JOINT_COUNT],
    aim: sys::HandTrackingAimStateFB,
    motion: crate::optical::PalmMotion,
}
impl Sample {
    fn reserved(&self) -> bool {
        use xr::HandTrackingAimFlagsFB as Flag;
        self.aim
            .status
            .intersects(Flag::SYSTEM_GESTURE | Flag::MENU_PRESSED)
    }
    fn pointer(&self) -> Option<(Pose, [bool; 4])> {
        use xr::HandTrackingAimFlagsFB as Flag;
        if !self.aim.status.contains(Flag::VALID) {
            return None;
        }
        let p = pose(self.aim.aim_pose);
        if !p.position.is_finite() || !p.rotation.is_normalized() {
            return None;
        }
        let pinch = [
            Flag::INDEX_PINCHING,
            Flag::MIDDLE_PINCHING,
            Flag::RING_PINCHING,
            Flag::LITTLE_PINCHING,
        ]
        .map(|flag| self.aim.status.contains(flag));
        Some((p, pinch))
    }
}
fn read(
    space: &xr::Space,
    tracker: &xr::HandTracker,
    time: xr::Time,
    motion: bool,
) -> Result<Sample, &'static str> {
    let extensions = space.instance().exts();
    let flags = extensions.ext_hand_tracking.as_ref().ok_or("extension")?;
    let info = sys::HandJointsLocateInfoEXT {
        ty: sys::HandJointsLocateInfoEXT::TYPE,
        next: ptr::null(),
        base_space: space.as_raw(),
        time,
    };
    let mut aim = sys::HandTrackingAimStateFB {
        ty: sys::HandTrackingAimStateFB::TYPE,
        next: ptr::null_mut(),
        status: xr::HandTrackingAimFlagsFB::EMPTY,
        aim_pose: xr::Posef::IDENTITY,
        pinch_strength_index: 0.,
        pinch_strength_middle: 0.,
        pinch_strength_ring: 0.,
        pinch_strength_little: 0.,
    };
    let mut source = sys::HandTrackingDataSourceStateEXT {
        ty: sys::HandTrackingDataSourceStateEXT::TYPE,
        next: ptr::null_mut(),
        is_active: false.into(),
        data_source: xr::HandTrackingDataSourceEXT::UNOBSTRUCTED,
    };
    let mut next = ptr::null_mut();
    let check_source = extensions.ext_hand_tracking_data_source.is_some();
    if check_source {
        next = ptr::from_mut(&mut source).cast();
    }
    if extensions.fb_hand_tracking_aim.is_some() {
        aim.next = next;
        next = ptr::from_mut(&mut aim).cast();
    }
    let mut speeds = [sys::HandJointVelocityEXT::default(); xr::HAND_JOINT_COUNT];
    let mut velocities = sys::HandJointVelocitiesEXT {
        ty: sys::HandJointVelocitiesEXT::TYPE,
        next,
        joint_count: speeds.len() as u32,
        joint_velocities: speeds.as_mut_ptr(),
    };
    if motion {
        next = ptr::from_mut(&mut velocities).cast();
    }
    let mut joints = [xr::HandJointLocation::default(); xr::HAND_JOINT_COUNT];
    let mut output = sys::HandJointLocationsEXT {
        ty: sys::HandJointLocationsEXT::TYPE,
        next,
        is_active: false.into(),
        joint_count: joints.len() as u32,
        joint_locations: joints.as_mut_ptr(),
    };
    // These output structs and all optional extension nodes stay alive
    // and aligned until the synchronous OpenXR call returns.
    let result = unsafe { (flags.locate_hand_joints)(tracker.as_raw(), &info, &mut output) };
    if result != sys::Result::SUCCESS {
        return Err("locate");
    }
    if !bool::from(output.is_active) {
        return Err("inactive");
    }
    if check_source
        && bool::from(source.is_active)
        && source.data_source != xr::HandTrackingDataSourceEXT::UNOBSTRUCTED
    {
        return Err("controller-source");
    }
    aim.next = ptr::null_mut();
    use sys::SpaceVelocityFlags as V;
    let v = &speeds[0];
    let xyz = |v: xr::Vector3f| Vec3::new(v.x, v.y, v.z);
    // Each component of the optional velocity has its own validity flag.
    let motion = crate::optical::PalmMotion {
        linear: v
            .velocity_flags
            .contains(V::LINEAR_VALID)
            .then(|| xyz(v.linear_velocity)),
        angular: v
            .velocity_flags
            .contains(V::ANGULAR_VALID)
            .then(|| xyz(v.angular_velocity)),
    };
    Ok(Sample {
        joints,
        aim,
        motion,
    })
}
fn locate(
    local: &xr::Space,
    tracker: &xr::HandTracker,
    time: xr::Time,
    head: Pose,
    side: usize,
) -> Option<Aim> {
    let sample = read(local, tracker, time, false).ok()?;
    if sample.reserved() {
        return None;
    }
    if let Some((ray, pinch)) = sample.pointer() {
        return Some(Aim { ray, pinch });
    }
    if local.instance().exts().fb_hand_tracking_aim.is_some() {
        return None;
    }
    let joints = sample.joints;
    use xr::HandJoint as Joint;
    let position = |key: Joint| {
        let joint = joints[key.into_raw() as usize];
        let p = joint.pose.position;
        let v = Vec3::new(p.x, p.y, p.z);
        (joint.location_flags.contains(
            xr::SpaceLocationFlags::POSITION_VALID | xr::SpaceLocationFlags::POSITION_TRACKED,
        ) && v.is_finite())
        .then_some(v)
    };
    let origin = position(Joint::INDEX_PROXIMAL)?;
    let shoulder =
        head.position + head.yaw() * Vec3::new(if side == 0 { -0.16 } else { 0.16 }, -0.18, 0.);
    let dir = (origin - shoulder).try_normalize()?;
    if dir.dot(head.forward()) < 0.10 {
        return None;
    }
    let ray = Pose {
        position: origin,
        rotation: Quat::from_rotation_arc(Vec3::NEG_Z, dir),
    };
    let thumb = position(Joint::THUMB_TIP)?;
    let pinch = [
        Joint::INDEX_TIP,
        Joint::MIDDLE_TIP,
        Joint::RING_TIP,
        Joint::LITTLE_TIP,
    ]
    .map(|k| position(k).is_some_and(|p| p.distance(thumb) < 0.021));
    Some(Aim { ray, pinch })
}
