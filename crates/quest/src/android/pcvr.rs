//! Capture and render poses are distinct. Reproject remote frames on
//! the headset and submit current poses for the runtime's final timewarp.
use super::{
    Session,
    actions::{self, Hands, pose},
};
use crate::reprojection::{Arrival, Lens};
use crate::{
    room::Room,
    stereo::{ExitChord, History},
};
use openxr as xr;
use orbit_pcvr::{Tracking, View};
use std::time::Duration;

#[derive(Default)]
pub struct Stream {
    seq: u32,
    use_floor: Option<bool>,
    history: History<([xr::View; 2], [f32; 4], Duration)>,
    arrival: Arrival,
    age_ms: u32,
    forecast_ms: u32,
    exit: ExitChord,
    selectors: [crate::optical::Selector; 2],
    delivery: [crate::optical::Delivery; 2],
    wide_fit: [crate::optical::wide::Sources; 2],
    joints: [crate::optical::JointHistory; 2],
    hand_time: Option<xr::Time>,
    windows: [crate::optical::Window; 2],
    optical_menu: bool,
    first: bool,
    last_log: Duration,
}
pub struct Sample<'a> {
    pub natural: &'a super::natural::Natural,
    pub local: &'a xr::Space,
    pub floor: Option<&'a xr::Space>,
    pub viewer: &'a xr::Space,
    pub views: [xr::View; 2],
    pub time: xr::Time,
    pub elapsed: Duration,
    pub dt: f32,
}
fn lens(eye: xr::View) -> Lens {
    let f = eye.fov;
    Lens {
        rotation: pose(eye.pose).rotation,
        tangents: [
            f.angle_left.tan(),
            f.angle_right.tan(),
            f.angle_down.tan(),
            f.angle_up.tan(),
        ],
    }
}

struct Predicted {
    head: orbit_pcvr::Pose,
    views: [xr::View; 2],
}

impl Sample<'_> {
    /// Ask the headset's own predictor for a matching pair of eyes and
    /// stage-space head at the same instant. Never predict the headset
    /// a second time on the driver or advance controller button state.
    fn forecast(
        &self,
        s: &Session,
        base: &xr::Space,
        lift: f32,
        ahead: Duration,
        head: orbit_pcvr::Pose,
    ) -> Option<Predicted> {
        if ahead < Duration::from_millis(1) {
            return None;
        }
        let when = xr::Time::from_nanos(self.time.as_nanos().checked_add(ahead.as_nanos() as i64)?);
        let predicted = actions::tracked(self.viewer, base, when, lift)?;
        // Reject discontinuities near recenter or relocalisation.
        let delta =
            glam::Vec3::from_array(predicted.position) - glam::Vec3::from_array(head.position);
        let turn = glam::Quat::from_array(predicted.rotation)
            .angle_between(glam::Quat::from_array(head.rotation));
        if delta.length_squared() > 0.070 * 0.070 || turn > 0.24 {
            return None;
        }
        let (flags, eyes) = s.locate_views(super::STEREO, when, self.local).ok()?;
        let needed = xr::ViewStateFlags::ORIENTATION_VALID | xr::ViewStateFlags::POSITION_VALID;
        if !flags.contains(needed) || eyes.len() != 2 {
            return None;
        }
        let views = [eyes[0], eyes[1]];
        // Both views must have advanced by the same angle as the head.
        // On devices that clamp future xrLocateViews, fall back atomically.
        let relative = glam::Quat::from_array(head.rotation).conjugate()
            * glam::Quat::from_array(predicted.rotation);
        for (now, then) in self.views.iter().zip(views) {
            let actual = pose(now.pose).rotation.conjugate() * pose(then.pose).rotation;
            if !actual.is_finite() || actual.angle_between(relative) > 0.012 {
                return None;
            }
        }
        Some(Predicted {
            head: predicted,
            views,
        })
    }
}

impl Stream {
    pub fn invalidate(&mut self) {
        for (i, w) in self.windows.iter_mut().enumerate() {
            w.report(i);
        }
        self.windows = Default::default();
        self.history.clear();
        self.arrival = Default::default();
        self.first = false;
        self.age_ms = 0;
        self.forecast_ms = 0;
        self.use_floor = None;
        self.exit = ExitChord::default();
        for selector in &mut self.selectors {
            selector.suspend();
        }
        self.delivery = Default::default();
        self.wide_fit = Default::default();
        self.joints = Default::default();
        self.hand_time = None;
        self.optical_menu = false;
    }
    pub fn update(
        &mut self,
        room: &mut Room,
        s: &Session,
        hands: &Hands,
        frame: Sample<'_>,
    ) -> bool {
        let Sample {
            natural,
            local,
            floor,
            viewer,
            views,
            time,
            elapsed,
            dt,
        } = frame;
        if self.use_floor.is_none() {
            let floor_valid =
                floor.is_some_and(|space| actions::tracked(viewer, space, time, 0.).is_some());
            self.use_floor = Some(floor_valid);
            log::info!(
                "PCVR tracking origin: {}",
                if floor_valid {
                    "STAGE"
                } else {
                    "LOCAL + 1.65m"
                }
            );
        }
        let (space, lift) = if self.use_floor == Some(true)
            && let Some(base) = floor
        {
            (base, 0.)
        } else {
            (local, 1.65)
        };
        let Some(head) = actions::tracked(viewer, space, time, lift) else {
            self.invalidate();
            return false;
        };
        let yaw = orbit_space::Pose {
            position: head.position.into(),
            rotation: glam::Quat::from_array(head.rotation),
        }
        .yaw();
        // Joint positions correspond to OpenXR's display times. The wall
        // clock includes GPU stalls and can exaggerate finite differences.
        let hand_dt = self
            .hand_time
            .replace(time)
            .map(|last| (time - last).as_nanos() as f32 * 1e-9)
            .filter(|s| *s > 0. && dt < 0.095)
            .unwrap_or(dt);
        let observations =
            [0, 1].map(|i| natural.gaming(space, time, i, lift, &mut self.joints[i], elapsed));
        let mut inputs: [crate::optical::Input; 2] = std::array::from_fn(|i| {
            // This switch only filters game input. The local menu button
            // below remains available for leaving PCVR with either mode.
            let touch = if room.settings.vr_hands_only {
                Default::default()
            } else {
                hands
                    .controller(s, space, time, i, lift)
                    .unwrap_or_default()
            };
            let raw = self.selectors[i].sample(i, touch, observations[i].ok(), yaw, hand_dt);
            use orbit_pcvr::buttons::{OPTICAL, TRACKED};
            if raw.controller.buttons & (TRACKED | OPTICAL) == TRACKED
                || matches!(observations[i], Err("controller-source" | "outlier"))
            {
                self.joints[i] = Default::default();
            }
            raw
        });
        // Bind once. A head turn during gameplay must never turn a wrist.
        room.alignment.bind_heading(yaw);
        room.alignment.process(
            &mut inputs,
            observations.map(Result::ok),
            dt,
            room.pcvr_live,
        );
        let mut controllers = inputs.map(|input| input.controller);
        // Draw the live joints in local space, before any PC prediction.
        // Derive local-from-stage from the same head sample, including
        // the synthetic floor offset when STAGE is unavailable.
        let [l, r] = views.map(|v| pose(v.pose));
        let center = (l.position + r.position) * 0.5;
        let rotation =
            l.rotation.slerp(r.rotation, 0.5) * glam::Quat::from_array(head.rotation).conjugate();
        room.fingers = std::array::from_fn(|i| {
            if !(room.settings.vr_fingers || room.alignment.active)
                || controllers[i].buttons & orbit_pcvr::buttons::OPTICAL == 0
            {
                return None;
            }
            let hand = observations[i].ok()?;
            Some(crate::room::FingerGuide {
                joints: hand.surface().map(|j| {
                    center + rotation * (j.position - glam::Vec3::from_array(head.position))
                }),
                pinch: if hand.reserved {
                    [0.; 4]
                } else {
                    hand.strengths
                        .map(|v| if v.is_finite() { v.clamp(0., 1.) } else { 0. })
                },
            })
        });
        if room.alignment.active
            || (self.optical_menu && controllers[0].buttons & orbit_pcvr::buttons::OPTICAL == 0)
        {
            // Tracking loss during a menu hold is not a tap.
            self.exit = ExitChord::default();
        }
        self.optical_menu = inputs[0].menu;
        if self.exit.update(
            &mut controllers,
            (!room.alignment.active && hands.menu_down(s)) || self.optical_menu,
            dt,
        ) {
            self.invalidate();
            if room
                .manifest
                .as_ref()
                .is_some_and(|s| s.mode_epoch.is_some())
            {
                room.net.switch(false);
            } else {
                room.net.discover(None);
            }
            return false;
        }
        // Local UI, the menu chord and gesture arming only see real samples.
        // Bridge the calibrated pose, including any wrist/axis adjustments.
        let backups = if !room.alignment.active
            && (controllers
                .iter()
                .any(|c| c.buttons & orbit_pcvr::buttons::OPTICAL != 0)
                || self.delivery.iter().any(|d| d.can_bridge()))
        {
            natural.modes.wrists(space, time, lift)
        } else {
            Err("idle")
        };
        for i in 0..2 {
            inputs[i].controller = controllers[i];
            if room.alignment.active {
                self.delivery[i] = Default::default();
                self.wide_fit[i] = Default::default();
            } else {
                // Feed the second tracker on measured frames too. This gives
                // WMM1 a real pre-occlusion pose and pairs coordinate frames
                // using exactly the same base space and predicted display time.
                use orbit_pcvr::buttons::{OPTICAL, TRACKED};
                let points = natural.modes.points(space, time, i, lift);
                let backup = backups.ok().and_then(|both| both[i]);
                let optical = controllers[i].buttons & OPTICAL != 0;
                let gap = observations[i].is_err()
                    && controllers[i].buttons & TRACKED == 0
                    && self.delivery[i].can_bridge();
                let estimate = if let Ok(hand) = observations[i]
                    && optical
                {
                    self.wide_fit[i].bind(hand.joints[0], points.unwrap_or_default(), backup);
                    None
                } else if gap {
                    self.wide_fit[i].choose(points.unwrap_or_default(), backup, |p| {
                        self.delivery[i].accepts(p, hand_dt)
                    })
                } else {
                    self.wide_fit[i] = Default::default();
                    None
                };
                let accepted = estimate.is_some_and(|p| self.delivery[i].accepts(p, hand_dt));
                self.windows[i].wide_sample(points.err(), gap, accepted && !self.wide_fit[i].local);
                inputs[i] = self.delivery[i].finish(
                    inputs[i],
                    observations[i].map(|v| v.joints[0]),
                    estimate,
                    hand_dt,
                );
                self.windows[i].backup_sample(
                    backup.is_some(),
                    self.wide_fit[i].local && self.delivery[i].using_wide(),
                    backups.err(),
                );
            }
        }
        let controllers = inputs.map(|input| input.controller);
        let fingers = inputs.map(|input| input.fingers);
        let ahead = self.arrival.ahead();
        let forecast = frame.forecast(s, space, lift, ahead, head);
        self.forecast_ms = if forecast.is_some() {
            ahead.as_millis() as u32
        } else {
            0
        };
        let Predicted { head, views } = forecast.unwrap_or(Predicted { head, views });
        let ipd = pose(views[0].pose)
            .position
            .distance(pose(views[1].pose).position);
        let fov = views.map(|v| {
            let f = v.fov;
            [
                f.angle_left.tan(),
                f.angle_right.tan(),
                f.angle_down.tan(),
                f.angle_up.tan(),
            ]
        });
        self.seq = self.seq.wrapping_add(1);
        let t = Tracking {
            seq: self.seq,
            ipd,
            fov,
            head,
            hands: controllers,
            fingers,
        };
        if !t.valid() {
            return false;
        }
        self.history
            .push(t.seq, elapsed, (views, t.head.rotation, elapsed));
        room.net.tracking(&t);
        if !room.alignment.active {
            for i in 0..2 {
                self.windows[i].record(
                    observations[i],
                    controllers[i],
                    self.joints[i].repaired(),
                    self.delivery[i].using_wide(),
                );
            }
        }
        for pending in &room.net.shared.haptic {
            if let Some(haptic) = pending.lock().take()
                && haptic.valid()
                && controllers[haptic.hand as usize].buttons & orbit_pcvr::buttons::OPTICAL == 0
            {
                hands.vibrate(s, haptic);
            }
        }
        if elapsed.saturating_sub(self.last_log) > Duration::from_secs(5) {
            self.last_log = elapsed;
            for (i, w) in self.windows.iter_mut().enumerate() {
                w.report(i);
            }
            let count = t
                .hands
                .iter()
                .filter(|h| h.buttons & orbit_pcvr::buttons::TRACKED != 0)
                .count();
            let optical = t
                .hands
                .iter()
                .filter(|h| h.buttons & orbit_pcvr::buttons::OPTICAL != 0)
                .count();
            let touch = count - optical;
            let states = observations.map(|x| x.err().unwrap_or("tracked"));
            log::info!(
                "PCVR: {touch} Touch, {optical} optical, {:.1} Mbps, {} decoded fps, {} ms queue, source {} ms, extra prediction {} ms, hand states {states:?}",
                room.net.bitrate(0),
                room.fps[0],
                room.stream.backlog[0],
                self.age_ms,
                self.forecast_ms
            );
        }
        true
    }
    pub fn projection(
        &mut self,
        v: View,
        elapsed: Duration,
        current: [xr::View; 2],
    ) -> Option<[glam::Mat3; 2]> {
        let (pair, expected, captured) = self.history.find(v.seq, elapsed)?;
        // A stage-space quaternion checks identity. Only local-space
        // quaternions participate in reprojection.
        if expected != v.rotation {
            return None;
        }
        let age = elapsed.checked_sub(captured)?;
        self.arrival.observe(v.seq, age);
        self.age_ms = age.as_millis() as u32;
        if !self.first {
            log::info!("PCVR: latched first matched stereo frame");
            self.first = true;
        }
        Some(std::array::from_fn(|i| {
            lens(pair[i]).warp_for(lens(current[i]))
        }))
    }
}
