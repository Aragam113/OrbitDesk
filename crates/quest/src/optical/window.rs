//! Short aggregate health reports only. Never log joints, coordinates or gestures.
use super::{Controller, OPTICAL, Optical, TRACKED};

#[derive(Default)]
pub struct Window {
    count: u32,
    measured: u32,
    repaired: u32,
    speed: u32,
    fast: u32,
    coast: u32,
    wide: u32,
    wide_valid: u32,
    wide_gaps: u32,
    wide_ready: u32,
    wide_reason: Option<&'static str>,
    backup_valid: u32,
    backup_used: u32,
    backup_error: Option<&'static str>,
    touch: u32,
    missing: u32,
    losses: u32,
    occluded: u32,
    longest: u32,
    previous_optical: bool,
    last_error: Option<&'static str>,
}
impl Window {
    pub fn backup_sample(&mut self, valid: bool, used: bool, error: Option<&'static str>) {
        self.backup_valid += u32::from(valid);
        self.backup_used += u32::from(used);
        if !valid && error != Some("idle") {
            self.backup_error = error.or(Some("no-position"));
        }
    }
    pub fn wide_sample(&mut self, error: Option<&'static str>, gap: bool, ready: bool) {
        self.wide_valid += u32::from(error.is_none());
        self.wide_gaps += u32::from(gap);
        self.wide_ready += u32::from(ready);
        if gap {
            self.wide_reason = error
                .or((!ready).then_some("unpaired"))
                .or(self.wide_reason);
        }
    }
    pub fn record(
        &mut self,
        camera: Result<Optical, &'static str>,
        c: Controller,
        repaired: bool,
        wide: bool,
    ) {
        self.count += 1;
        if let Err(e) = camera {
            self.last_error = Some(e);
        }
        let visible = c.buttons & OPTICAL != 0;
        if visible {
            if let Ok(h) = camera {
                self.measured += 1;
                self.repaired += u32::from(repaired);
                self.speed += u32::from(h.motion.linear.is_some() || h.motion.angular.is_some());
                self.fast += u32::from(
                    glam::Vec3::from_array(c.pose.velocity).length_squared() > 1.5 * 1.5
                        || glam::Vec3::from_array(c.pose.angular).length_squared() > 6. * 6.,
                );
            } else if wide {
                self.wide += 1;
            } else {
                self.coast += 1;
            }
        } else if c.buttons & TRACKED != 0 {
            self.touch += 1;
        } else {
            self.missing += 1;
            self.losses += u32::from(self.previous_optical);
        }
        self.previous_optical = visible;
        self.occluded = if camera.is_err() && (visible || c.buttons & TRACKED == 0) {
            self.occluded.saturating_add(1)
        } else {
            0
        };
        self.longest = self.longest.max(self.occluded);
    }
    pub fn report(&mut self, side: usize) {
        if self.count == 0 {
            return;
        }
        log::info!(
            "HandWindow side={} total={} measured={} repaired={} speed={} fast={} coast={} wide={} touch={} out={} losses={} longest={} reason={} wmmValid={} wmmGaps={} wmmReady={} wmmReason={} wristValid={} wristUsed={} wristReason={}",
            if side == 0 { "L" } else { "R" },
            self.count,
            self.measured,
            self.repaired,
            self.speed,
            self.fast,
            self.coast,
            self.wide,
            self.touch,
            self.missing,
            self.losses,
            self.longest,
            self.last_error.unwrap_or("none"),
            self.wide_valid,
            self.wide_gaps,
            self.wide_ready,
            self.wide_reason.unwrap_or("none"),
            self.backup_valid,
            self.backup_used,
            self.backup_error.unwrap_or("none")
        );
        *self = Self {
            previous_optical: self.previous_optical,
            occluded: self.occluded,
            ..Default::default()
        };
    }
}
