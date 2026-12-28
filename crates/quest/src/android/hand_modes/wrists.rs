//! Local hand fallback on WMM1 runtimes. Only two palms and two wrists
//! ever leave read(). No storage of other joints, skeleton query or logging.
use super::{Points, Session, marker, sys, xr};
use std::ptr;
use sys::Handle as _;

pub(super) struct Tracker {
    handle: sys::BodyTrackerFB,
    session: Session,
}
impl Tracker {
    pub(super) fn open(session: &Session) -> xr::Result<Self> {
        let api = session
            .instance()
            .exts()
            .fb_body_tracking
            .as_ref()
            .ok_or(sys::Result::ERROR_EXTENSION_NOT_PRESENT)?;
        let info = sys::BodyTrackerCreateInfoFB {
            ty: sys::BodyTrackerCreateInfoFB::TYPE,
            next: ptr::null(),
            body_joint_set: sys::BodyJointSetFB::DEFAULT,
        };
        let mut handle = sys::BodyTrackerFB::NULL;
        // SAFETY: this session enabled XR_FB_body_tracking. The handle is
        // owned by Tracker and dropped before its retained session.
        let result = unsafe { (api.create_body_tracker)(session.as_raw(), &info, &mut handle) };
        if result.into_raw() < 0 {
            return Err(result);
        }
        if handle == sys::BodyTrackerFB::NULL {
            return Err(sys::Result::ERROR_RUNTIME_FAILURE);
        }
        Ok(Self {
            handle,
            session: session.clone(),
        })
    }

    pub(super) fn read(
        &self,
        space: &xr::Space,
        time: xr::Time,
        lift: f32,
    ) -> Result<[Option<Points>; 2], &'static str> {
        use xr::BodyJointFB as B;
        let api = self
            .session
            .instance()
            .exts()
            .fb_body_tracking
            .as_ref()
            .ok_or("api")?;
        let info = sys::BodyJointsLocateInfoFB {
            ty: sys::BodyJointsLocateInfoFB::TYPE,
            next: ptr::null(),
            base_space: space.as_raw(),
            time,
        };
        // OpenXR requires exactly COUNT elements for DEFAULT. The buffer
        // stays on this stack, used exclusively for the four indices below.
        let mut buf = [sys::BodyJointLocationFB::default(); B::COUNT.into_raw() as usize];
        let mut out = sys::BodyJointLocationsFB {
            ty: sys::BodyJointLocationsFB::TYPE,
            next: ptr::null_mut(),
            is_active: false.into(),
            confidence: 0.,
            joint_count: buf.len() as u32,
            joint_locations: buf.as_mut_ptr(),
            skeleton_changed_count: 0,
            time,
        };
        // SAFETY: handles share the session, and all buffers outlive this call.
        let result = unsafe { (api.locate_body_joints)(self.handle, &info, &mut out) };
        if result != sys::Result::SUCCESS {
            return Err("locate");
        }
        if !bool::from(out.is_active) {
            return Err("inactive");
        }
        if !(0.20..=1.).contains(&out.confidence) {
            return Err("confidence");
        }
        if out.joint_count as usize != buf.len()
            || time.as_nanos().abs_diff(out.time.as_nanos()) > 100_000_000
        {
            return Err("stale");
        }
        let get = |idx: B| {
            let j = buf[idx.into_raw() as usize];
            marker(j.location_flags, j.pose, lift)
        };
        Ok([
            (B::LEFT_HAND_PALM, B::LEFT_HAND_WRIST),
            (B::RIGHT_HAND_PALM, B::RIGHT_HAND_WRIST),
        ]
        .map(|(p, w)| {
            let pair = Points {
                palm: get(p),
                wrist: get(w),
            };
            (pair.palm.is_some() || pair.wrist.is_some()).then_some(pair)
        }))
    }
}
impl Drop for Tracker {
    fn drop(&mut self) {
        if let Some(api) = self.session.instance().exts().fb_body_tracking.as_ref() {
            // SAFETY: unique owned handle, session still alive.
            unsafe {
                (api.destroy_body_tracker)(self.handle);
            }
        }
    }
}
