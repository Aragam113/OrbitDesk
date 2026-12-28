//! Optional Meta OpenXR extensions missing from openxr-sys 0.15. Keep the
//! standard optical tracker independent: an estimate cannot arm an action.
use super::Session;
use crate::optical::wide::{Marker, Points};
use glam::{Quat, Vec3};
use openxr::{self as xr, sys, sys::Handle as _};
use std::{ffi::c_void, ptr};
mod wrists;

const FAST: &[u8] = c"XR_META_hand_tracking_frequency_hint".to_bytes_with_nul();
const WIDE: &[u8] = c"XR_META_hand_tracking_wide_motion_mode".to_bytes_with_nul();
const WIDE2: &[u8] = c"XR_META_hand_tracking_wide_motion_mode2".to_bytes_with_nul();
// XR_HAND_TRACKING_DATA_SOURCE_UNOBSTRUCTED_WIDE_MOTION_META (Khronos openxr.h)
const ESTIMATED: xr::HandTrackingDataSourceEXT =
    xr::HandTrackingDataSourceEXT::from_raw(1_000_695_000);
type FrequencyHint = unsafe extern "system" fn(sys::Session, i32) -> sys::Result;

pub fn enable(ext: &mut xr::ExtensionSet, available: &xr::ExtensionSet) {
    if !ext.ext_hand_tracking {
        return;
    }
    for name in [FAST, WIDE2, WIDE] {
        if (name != WIDE2 || ext.ext_hand_tracking_data_source)
            && available.other.iter().any(|s| s == name)
        {
            ext.other.push(name.to_vec());
        }
    }
    // Only the Quest class advertising Wide Motion may request a local
    // wrist fallback. Never enable the full-body joint set.
    ext.fb_body_tracking =
        available.fb_body_tracking && ext.other.iter().any(|name| name == WIDE || name == WIDE2);
}

#[derive(Default)]
pub struct HandModes {
    frequency: Option<FrequencyHint>,
    wide2: bool,
    wide1: bool,
    current: Option<(bool, bool)>,
    // WMM1 has no source flag. Isolating it on a second tracker ensures
    // that only the optical tracker can produce gestures or calibration.
    secondary: [Option<xr::HandTracker>; 2],
    uses_wmm2: [bool; 2],
    backup: Option<wrists::Tracker>,
}
impl HandModes {
    pub fn new(session: &Session, ext: &xr::ExtensionSet) -> Self {
        let enabled = |name: &[u8]| ext.other.iter().any(|s| s == name);
        let frequency = if enabled(FAST) {
            let instance = session.instance();
            let mut fp = None;
            // SAFETY: null-terminated name and handle are for this enabled
            // instance. The two ABI arguments are XrSession and a 32-bit enum.
            let result = unsafe {
                (instance.entry().fp().get_instance_proc_addr)(
                    instance.as_raw(),
                    c"xrSetHandTrackingFrequencyHintMETA".as_ptr(),
                    &mut fp,
                )
            };
            if result == sys::Result::SUCCESS {
                fp.map(|f| unsafe {
                    std::mem::transmute::<sys::pfn::VoidFunction, FrequencyHint>(f)
                })
            } else {
                None
            }
        } else {
            None
        };
        let wide1 = enabled(WIDE);
        let wide2 = enabled(WIDE2);
        log::info!(
            "Hand modes: manifest HIGH, frequency API={}, WMM2={wide2}, WMM1={wide1}",
            frequency.is_some()
        );
        Self {
            frequency,
            wide1,
            wide2,
            ..Default::default()
        }
    }
    pub fn wide_supported(&self) -> bool {
        self.wide1 || self.wide2
    }
    pub fn configure(&mut self, session: &Session, immersive: bool, wide: bool) {
        let target = (immersive, immersive && wide && self.wide_supported());
        if self.current == Some(target) {
            return;
        }
        if self.current.map(|v| v.0) != Some(immersive)
            && let Some(hint) = self.frequency
        {
            // XR_HAND_TRACKING_FREQUENCY_HINT_HIGH_META / DEFAULT_META.
            let result = unsafe { hint(session.as_raw(), if immersive { 2 } else { 1 }) };
            log::info!("Fast Motion: pcvr={immersive} result={result:?}");
        }
        self.current = Some(target);
        self.backup = None;
        self.secondary = Default::default();
        self.uses_wmm2 = [false; 2];
        if !target.1 {
            return;
        }
        for (i, hand) in [xr::Hand::LEFT, xr::Hand::RIGHT].into_iter().enumerate() {
            if self.wide2 {
                match session.create_hand_tracker_with_data_sources(
                    hand,
                    &[xr::HandTrackingDataSourceEXT::UNOBSTRUCTED, ESTIMATED],
                ) {
                    Ok(t) => {
                        self.secondary[i] = Some(t);
                        self.uses_wmm2[i] = true;
                        log::info!("Wide Motion {hand:?}: WMM2");
                        continue;
                    }
                    Err(e) => log::warn!("Wide Motion {hand:?}: WMM2 {e:?}"),
                }
            }
            if self.wide1 {
                match legacy(session, hand) {
                    Ok(t) => {
                        self.secondary[i] = Some(t);
                        log::info!("Wide Motion {hand:?}: WMM1");
                    }
                    Err(e) => log::warn!("Wide Motion {hand:?}: WMM1 {e:?}"),
                }
            }
        }
        if self.uses_wmm2 != [true, true] && session.instance().exts().fb_body_tracking.is_some() {
            match wrists::Tracker::open(session) {
                Ok(t) => {
                    self.backup = Some(t);
                    log::info!("Wide Motion wrist fallback ready");
                }
                Err(e) => log::warn!("Wide Motion wrist fallback unavailable: {e:?}"),
            }
        }
    }
    pub fn wrists(
        &self,
        space: &xr::Space,
        time: xr::Time,
        lift: f32,
    ) -> Result<[Option<Points>; 2], &'static str> {
        self.backup.as_ref().ok_or("off")?.read(space, time, lift)
    }
    pub fn points(
        &self,
        space: &xr::Space,
        time: xr::Time,
        side: usize,
        lift: f32,
    ) -> Result<Points, &'static str> {
        let tracker = self.secondary[side].as_ref().ok_or("off")?;
        let api = space
            .instance()
            .exts()
            .ext_hand_tracking
            .as_ref()
            .ok_or("api")?;
        let info = sys::HandJointsLocateInfoEXT {
            ty: sys::HandJointsLocateInfoEXT::TYPE,
            next: ptr::null(),
            base_space: space.as_raw(),
            time,
        };
        let mut source = sys::HandTrackingDataSourceStateEXT {
            ty: sys::HandTrackingDataSourceStateEXT::TYPE,
            next: ptr::null_mut(),
            is_active: false.into(),
            data_source: xr::HandTrackingDataSourceEXT::UNOBSTRUCTED,
        };
        let mut joints = [xr::HandJointLocation::default(); xr::HAND_JOINT_COUNT];
        let mut out = sys::HandJointLocationsEXT {
            ty: sys::HandJointLocationsEXT::TYPE,
            next: if space
                .instance()
                .exts()
                .ext_hand_tracking_data_source
                .is_some()
            {
                ptr::from_mut(&mut source).cast()
            } else {
                ptr::null_mut()
            },
            is_active: false.into(),
            joint_count: joints.len() as u32,
            joint_locations: joints.as_mut_ptr(),
        };
        // SAFETY: only hand joints, all output buffers live until return.
        let mut result = unsafe { (api.locate_hand_joints)(tracker.as_raw(), &info, &mut out) };
        if result != sys::Result::SUCCESS && !self.uses_wmm2[side] && !out.next.is_null() {
            // WMM1 predates the data-source output. A legacy runtime can
            // reject the extra node. Keep the primary optical path intact.
            out.next = ptr::null_mut();
            out.is_active = false.into();
            source.is_active = false.into();
            result = unsafe { (api.locate_hand_joints)(tracker.as_raw(), &info, &mut out) };
        }
        if result != sys::Result::SUCCESS {
            return Err("locate");
        }
        if !bool::from(out.is_active) {
            return Err("inactive");
        }
        if bool::from(source.is_active)
            && source.data_source != ESTIMATED
            && source.data_source != xr::HandTrackingDataSourceEXT::UNOBSTRUCTED
        {
            return Err("other-source");
        }
        let get = |j: &xr::HandJointLocation| marker(j.location_flags, j.pose, lift);
        let points = Points {
            palm: get(&joints[0]),
            wrist: get(&joints[1]),
        };
        if points.palm.is_none() && points.wrist.is_none() {
            return Err("no-position");
        }
        Ok(points)
    }
}

fn marker(flags: xr::SpaceLocationFlags, pose: xr::Posef, lift: f32) -> Option<Marker> {
    use xr::SpaceLocationFlags as F;
    if !flags.contains(F::POSITION_VALID) {
        return None;
    }
    let v = pose.position;
    let position = Vec3::new(v.x, v.y + lift, v.z);
    let orientation = flags
        .contains(F::ORIENTATION_VALID)
        .then(|| {
            let q = pose.orientation;
            Quat::from_xyzw(q.x, q.y, q.z, q.w)
        })
        .filter(|q| q.is_normalized());
    position.is_finite().then_some(Marker {
        position,
        orientation,
    })
}

fn legacy(session: &Session, hand: xr::Hand) -> xr::Result<xr::HandTracker> {
    // Meta OpenXR SDK, meta_hand_tracking_wide_motion_mode.h (v1).
    #[repr(C)]
    struct WideInfo {
        ty: sys::StructureType,
        next: *const c_void,
        mode: i32,
    }
    let wide = WideInfo {
        ty: sys::StructureType::from_raw(1_000_539_000),
        next: ptr::null(),
        mode: 1, // HIGH_FIDELITY_BODY_TRACKING
    };
    let info = sys::HandTrackerCreateInfoEXT {
        ty: sys::HandTrackerCreateInfoEXT::TYPE,
        next: ptr::from_ref(&wide).cast(),
        hand,
        hand_joint_set: sys::HandJointSetEXT::DEFAULT,
    };
    let fp = session
        .instance()
        .exts()
        .ext_hand_tracking
        .as_ref()
        .ok_or(sys::Result::ERROR_EXTENSION_NOT_PRESENT)?;
    let mut handle = sys::HandTrackerEXT::NULL;
    // SAFETY: WMM1 was enabled; the chain lives for the entire call. Transfer
    // the successful handle to OpenXR's RAII type for the matching session.
    let result = unsafe { (fp.create_hand_tracker)(session.as_raw(), &info, &mut handle) };
    if result.into_raw() < 0 {
        return Err(result);
    }
    if handle == sys::HandTrackerEXT::NULL {
        return Err(sys::Result::ERROR_RUNTIME_FAILURE);
    }
    Ok(unsafe { xr::HandTracker::from_raw(session, handle) })
}
