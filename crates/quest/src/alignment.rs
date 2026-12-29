//! Local, per-hand rigid corrections. The input path keeps the measured hand
//! for the guide. Only the frame sent to the game is transformed. No poses
//! or room coordinates go into the saved settings.
use crate::optical::{Input, Optical};
use crate::turn::{GAINS, Turn};
use glam::{EulerRot, Quat, Vec3};
use orbit_pcvr::{buttons::*, skeleton::Joint};
use orbit_wire::language::tr;
use serde::{Deserialize, Serialize};

#[derive(Default, Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Fit {
    // Translation in millimetres and intrinsic yaw/pitch/roll in degrees.
    pub mm: [f32; 3],
    pub deg: [f32; 3],
}
impl Fit {
    fn valid(self) -> bool {
        self.mm.iter().all(|n| n.is_finite() && n.abs() <= 140.)
            && self.deg.iter().all(|n| n.is_finite() && n.abs() <= 180.)
            && Vec3::from_array(self.mm).length() <= 165.
    }
    fn rotation(self) -> Quat {
        let [pitch, yaw, roll] = self.deg.map(f32::to_radians);
        Quat::from_euler(EulerRot::YXZ, yaw, pitch, roll)
    }
    fn target(self, palm: Joint) -> Joint {
        Joint {
            position: palm.position + palm.orientation * (Vec3::from_array(self.mm) * 0.001),
            orientation: (palm.orientation * self.rotation()).normalize(),
        }
    }
    /// At freeze, the game sees F. If it renders F * B and the player
    /// matches the real palm M to that image, M^-1 * F cancels B.
    /// F already includes any previous adjustment, so a second pass
    /// refines the result without doubling it.
    fn aligned(frozen: Joint, matched: Joint, keep_position: Option<[f32; 3]>) -> Option<Self> {
        let local = frozen.relative_to(matched);
        let (y, x, z) = local.orientation.to_euler(EulerRot::YXZ);
        let fit = Self {
            mm: keep_position.unwrap_or_else(|| (local.position * 1000.).to_array()),
            deg: [x, y, z].map(f32::to_degrees),
        };
        fit.valid().then_some(fit)
    }
    fn apply(self, input: &mut Input, palm: Joint, turn: Turn, heading: Quat) {
        if self == Self::default() && turn.level == 0 {
            return;
        }
        let mut adjusted = self.target(palm);
        let p = &mut input.controller.pose;
        let omega = Vec3::from_array(p.angular);
        let (orientation, angular) = turn.response(heading, palm.orientation, omega);
        adjusted.orientation = (orientation * self.rotation()).normalize();
        let delta = (adjusted.orientation * palm.orientation.conjugate()).normalize();
        let old = Vec3::from_array(p.position);
        let arm = delta * (old - palm.position);
        // Keep the pivot and any saved millimetre offset independent of
        // response gain. Angular velocity acts on the virtual grip only.
        let pivot_velocity = Vec3::from_array(p.velocity) + omega.cross(adjusted.position - old);
        p.position = (adjusted.position + arm).into();
        p.rotation = (delta * Quat::from_array(p.rotation))
            .normalize()
            .to_array();
        p.velocity = (pivot_velocity + angular.cross(arm))
            .clamp_length_max(30.)
            .into();
        p.angular = angular.into();
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub hands: [Fit; 2],
    pub turns: [Turn; 2],
    pub wrist: bool,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Bank {
    pub slot: usize,
    profiles: [Profile; 3],
}
impl Bank {
    fn sanitize(&mut self) {
        if self.slot >= self.profiles.len() {
            self.slot = 0;
        }
        for p in &mut self.profiles {
            for turn in &mut p.turns {
                turn.sanitize();
            }
            for h in &mut p.hands {
                if !h.valid() {
                    *h = Fit::default();
                }
            }
        }
    }
    pub fn profile(&self) -> Profile {
        self.profiles[self.slot]
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Mode {
    #[default]
    Edit,
    Centre,
    Settle,
    Match,
}
#[derive(Clone, Copy, Default)]
pub struct Target {
    pub scope: usize,
}
impl Target {
    pub fn includes(self, i: usize) -> bool {
        self.scope == 0 || self.scope == 1 + i
    }
}

#[derive(Clone, Copy, Default)]
struct Still {
    reference: Joint,
    centre: Joint,
    elapsed: f32,
    ready: Option<(Joint, f32)>,
}
impl Still {
    fn update(&mut self, palm: Joint, open: bool, dt: f32) {
        if let Some((_, age)) = &mut self.ready {
            *age += dt;
            if *age > 0.34 {
                self.ready = None;
            }
        }
        let stable = self.elapsed > 0.
            && self.reference.position.distance(palm.position) < 0.009
            && self.reference.orientation.dot(palm.orientation).abs() > 0.99905;
        if !open {
            self.elapsed = 0.;
            return;
        }
        if !stable {
            self.reference = palm;
            self.centre = palm;
            self.elapsed = dt;
            if self.ready.is_some_and(|(p, _)| {
                p.position.distance(palm.position) > 0.012
                    || p.orientation.dot(palm.orientation).abs() < 0.998
            }) {
                self.ready = None;
            }
            return;
        }
        self.elapsed += dt;
        let k = dt / self.elapsed.min(0.13);
        self.centre.position = self.centre.position.lerp(palm.position, k);
        self.centre.orientation = self
            .centre
            .orientation
            .slerp(palm.orientation, k)
            .normalize();
        if self.elapsed >= 0.24 {
            self.ready = Some((self.centre, 0.));
        }
    }
}
#[derive(Clone, Copy)]
struct Held {
    input: Input,
    sent: Joint,
}

#[derive(Default)]
pub struct Alignment {
    // Saved entries are updated only by the explicit save command.
    pub saved: Bank,
    pub draft: Bank,
    pub mode: Mode,
    pub target: Target,
    pub fine: bool,
    pub turn_page: bool,
    pub angles: [Option<[f32; 2]>; 2],
    pending_gain: Option<u8>,
    heading: Option<Quat>,
    pub message: &'static str,
    pub active: bool,
    pub down: bool,
    pub progress: f32,
    pub ready: bool,
    available: [bool; 2],
    hold: f32,
    consumed: bool,
    pulse: f32,
    guard: bool,
    armed: bool,
    elapsed: f32,
    absent: f32,
    still: [Still; 2],
    held: [Option<Held>; 2],
}
impl Alignment {
    pub fn load(mut saved: Bank) -> Self {
        saved.sanitize();
        Self {
            saved,
            ..Default::default()
        }
    }
    pub fn bind_heading(&mut self, yaw: Quat) {
        if yaw.is_normalized() {
            self.heading.get_or_insert(yaw);
        }
    }
    pub fn reset_heading(&mut self) {
        self.heading = None;
    }
    pub fn edit(&mut self) {
        self.active = true;
        self.draft = self.saved;
        self.turn_page = false;
        self.target = Target::default();
        self.armed = false;
        self.down = false;
        self.absent = 0.;
        self.pulse = 0.;
        self.finish_step("");
    }
    pub fn close(&mut self, save: bool) {
        if save && self.active {
            self.saved = self.draft;
        }
        self.active = false;
        self.guard = true;
        self.down = false;
        self.pulse = 0.;
        self.hold = 0.;
        self.consumed = true;
        self.finish_step("");
    }
    pub fn cancel(&mut self) {
        if self.active || self.hold > 0. || self.pulse > 0. {
            self.close(false)
        }
    }
    pub fn begin(&mut self) {
        self.finish_step("");
        self.mode = Mode::Settle;
    }
    pub fn finish_step(&mut self, message: &'static str) {
        self.held = [None; 2];
        self.pending_gain = None;
        self.still = [Still::default(); 2];
        self.elapsed = 0.;
        self.progress = 0.;
        self.ready = false;
        self.mode = Mode::Edit;
        self.message = message;
    }
    pub fn choose(&mut self, slot: usize) {
        if slot < 3 {
            self.draft.slot = slot;
            self.message = "";
        }
    }
    fn profile_mut(&mut self) -> &mut Profile {
        &mut self.draft.profiles[self.draft.slot]
    }
    pub fn pivot(&mut self, wrist: bool) {
        self.profile_mut().wrist = wrist;
        self.message = "";
    }
    pub fn select_axes(&mut self, palm: bool) {
        let target = self.target;
        let p = self.profile_mut();
        for (i, t) in p.turns.iter_mut().enumerate() {
            if target.includes(i) {
                t.palm_axes = palm;
            }
        }
        self.message = "";
    }
    pub fn tune(&mut self, level: Option<u8>) {
        if level.is_some_and(|n| n as usize >= GAINS.len()) {
            return;
        }
        let target = self.target;
        let need_capture = level.is_none()
            || (level != Some(0)
                && self
                    .draft
                    .profile()
                    .turns
                    .iter()
                    .enumerate()
                    .any(|(i, t)| target.includes(i) && !t.centred()));
        if need_capture {
            self.finish_step("");
            self.pending_gain = level;
            self.mode = Mode::Centre;
        } else if let Some(level) = level {
            let p = self.profile_mut();
            for (i, t) in p.turns.iter_mut().enumerate() {
                if target.includes(i) {
                    t.level = level;
                }
            }
            self.message = tr(
                "Check wrist rotation in the game and save.",
                "Проверьте поворот в игре и сохраните.",
            );
        }
    }
    pub fn reset_angles(&mut self) {
        let target = self.target;
        let p = self.profile_mut();
        for i in 0..2 {
            if target.includes(i) {
                p.hands[i].deg = [0.; 3];
                p.turns[i] = Turn::default();
            }
        }
        self.message = tr(
            "Rotation reset. Position kept.",
            "Поворот сброшен. Положение сохранено.",
        );
    }
    pub fn reset(&mut self) {
        let t = self.target;
        let profile = self.profile_mut();
        for (i, h) in profile.hands.iter_mut().enumerate() {
            if t.includes(i) {
                *h = Fit::default();
                profile.turns[i] = Turn::default();
            }
        }
        self.message = tr("Adjustments reset", "Поправки сброшены");
    }
    pub fn nudge(&mut self, axis: usize, sign: f32) {
        let step = if axis < 3 {
            if self.fine { 1. } else { 5. }
        } else if self.fine {
            0.5
        } else {
            2.
        };
        let mut p = self.draft.profile();
        for (i, h) in p.hands.iter_mut().enumerate() {
            if !self.target.includes(i) {
                continue;
            }
            if axis < 3 {
                h.mm[axis] += step * sign
            } else {
                h.deg[axis - 3] += step * sign
            }
            if !h.valid() {
                self.message = tr("Adjustment limit reached", "Достигнут предел поправки");
                return;
            }
        }
        *self.profile_mut() = p;
        self.message = "";
    }
    pub fn accept(&mut self) {
        if self.mode != Mode::Match || !self.ready {
            return;
        }
        let mut p = self.draft.profile();
        for (i, h) in p.hands.iter_mut().enumerate() {
            if !self.target.includes(i) {
                continue;
            }
            let Some((matched, _)) = self.still[i].ready else {
                return;
            };
            let Some(held) = self.held[i] else { return };
            let Some(fit) = Fit::aligned(held.sent, matched, self.turn_page.then_some(h.mm)) else {
                self.finish_step(tr(
                    "Offset too large. Try again with open palms.",
                    "Слишком большой сдвиг. Повторите с открытыми ладонями.",
                ));
                return;
            };
            *h = fit;
        }
        *self.profile_mut() = p;
        self.finish_step(tr(
            "Check alignment in the game and save.",
            "Проверьте совпадение в игре и сохраните.",
        ));
    }
    fn advance(&mut self, inputs: &[Input; 2], opt: [Option<Optical>; 2], dt: f32) {
        self.elapsed += dt;
        if self.elapsed > 25. {
            self.finish_step(tr(
                "Timed out. Your hands can move again.",
                "Время вышло. Кисти снова двигаются.",
            ));
            return;
        }
        let profile = self.draft.profile();
        let pivot = usize::from(profile.wrist);
        let mut stable = 1f32;
        let mut ready = true;
        for (i, sample) in opt.iter().enumerate() {
            if !self.target.includes(i) {
                continue;
            }
            let Some(hand) = sample.filter(|h| !h.reserved) else {
                if self.mode == Mode::Match {
                    self.finish_step(tr(
                        "Hand out of view. Repeat alignment.",
                        "Рука вышла из поля зрения. Повторите совмещение.",
                    ));
                } else {
                    self.progress = 0.;
                    self.still = [Still::default(); 2];
                    self.message = tr("Show the selected hands", "Покажите выбранные руки");
                }
                return;
            };
            let open = hand.strengths.iter().all(|v| *v < 0.44)
                && inputs[i]
                    .fingers
                    .bend()
                    .is_some_and(|bend| bend[1..].iter().all(|v| *v < 36));
            self.still[i].update(hand.joints[pivot], open, dt);
            ready &= self.still[i].ready.is_some();
            stable = stable.min(self.still[i].elapsed / 0.75);
        }
        self.message = "";
        self.progress = stable;
        if self.mode == Mode::Centre && stable >= 1. {
            // Commit the pair together, only after both selected wrists
            // have stayed open and steady without a pinch.
            let mut updated = profile;
            for (i, t) in updated.turns.iter_mut().enumerate() {
                if !self.target.includes(i) {
                    continue;
                }
                let Some((pose, _)) = self.still[i].ready else {
                    return;
                };
                t.capture(
                    self.heading.unwrap_or(Quat::IDENTITY),
                    pose.orientation,
                    self.pending_gain.unwrap_or(t.level),
                );
            }
            *self.profile_mut() = updated;
            self.finish_step(tr(
                "Neutral pose set. Check the rotation.",
                "Исходное положение задано. Проверьте поворот.",
            ));
        } else if self.mode == Mode::Settle && stable >= 1. {
            for i in 0..2 {
                if !self.target.includes(i) {
                    continue;
                }
                let Some(hand) = opt[i] else { return };
                let mut input = inputs[i];
                input.controller.pose.velocity = [0.; 3];
                input.controller.pose.angular = [0.; 3];
                self.held[i] = Some(Held {
                    input,
                    sent: profile.hands[i].target(hand.joints[pivot]),
                });
            }
            self.mode = Mode::Match;
            self.elapsed = 0.;
            self.still = [Still::default(); 2];
            self.ready = false;
        } else {
            self.ready = ready && self.elapsed > 0.85;
        }
    }

    /// The right little-finger pinch opens a local panel after a deliberate
    /// hold. A tap still sends B. Suppress every action while editing and
    /// until all fingers have been released, including the menu on the left.
    pub fn process(
        &mut self,
        inputs: &mut [Input; 2],
        observations: [Option<Optical>; 2],
        dt: f32,
        live: bool,
    ) {
        let gap = !(0.0..0.095).contains(&dt);
        let dt = if gap { 0. } else { dt.min(0.05) };
        let opt: [Option<Optical>; 2] = std::array::from_fn(|i| {
            observations[i].filter(|_| inputs[i].controller.buttons & OPTICAL != 0)
        });
        self.available = opt.map(|h| h.is_some_and(|h| !h.reserved));
        if !live || gap {
            self.hold = 0.;
            self.pulse = 0.;
            self.consumed = true;
            if self.mode != Mode::Edit {
                self.finish_step(tr("Measurement stopped", "Измерение остановлено"));
            }
        }
        let right = &mut inputs[1].controller;
        let pinky = self.available[1] && right.buttons & SECONDARY != 0;
        if right.buttons & OPTICAL != 0 {
            right.buttons &= !(SECONDARY | SECONDARY_TOUCH);
        }
        if !self.available[1] {
            self.hold = 0.;
            self.pulse = 0.;
            self.consumed = true;
        } else if pinky {
            if live && !self.consumed {
                self.hold += dt;
                if self.hold >= 0.80 {
                    self.consumed = true;
                    if self.active {
                        self.close(false)
                    } else {
                        self.edit()
                    }
                }
            }
        } else {
            if self.hold > 0. && !self.consumed && !self.active && !self.guard {
                self.pulse = 0.085;
            }
            self.hold = 0.;
            self.consumed = false;
        }
        if self.pulse > 0. && self.available[1] {
            self.pulse -= dt;
            right.buttons |= SECONDARY | SECONDARY_TOUCH;
        }
        let released = opt
            .iter()
            .flatten()
            .all(|h| !h.reserved && h.strengths.iter().all(|s| *s < 0.46))
            && inputs.iter().all(|s| {
                s.controller.trigger < 0.2
                    && s.controller.squeeze < 0.2
                    && s.controller.buttons & (PRIMARY | SECONDARY | MENU | STICK) == 0
                    && !s.menu
            });
        let profile = if self.active {
            self.draft.profile()
        } else {
            self.saved.profile()
        };
        self.angles = [None; 2];
        for (i, item) in inputs.iter_mut().enumerate() {
            if let Some(h) = opt[i] {
                let mut turn = profile.turns[i];
                if matches!(self.mode, Mode::Settle | Mode::Match | Mode::Centre) {
                    turn.level = 0;
                }
                if turn.palm_axes {
                    item.controller.buttons |= PALM_AXES;
                }
                let pivot = h.joints[usize::from(profile.wrist)];
                let heading = self.heading.unwrap_or(Quat::IDENTITY);
                if self.active && self.turn_page && self.mode == Mode::Edit {
                    self.angles[i] = turn.angles(heading, pivot.orientation);
                }
                profile.hands[i].apply(item, pivot, turn, heading);
                if profile.wrist {
                    item.fingers.use_wrist();
                }
            }
        }
        if self.active {
            self.absent = if self.available.contains(&true) {
                0.
            } else {
                self.absent + dt
            };
            if self.absent >= 4. {
                self.close(false);
            } else {
                if released {
                    self.armed = true
                }
                self.down = self.armed && inputs.iter().any(|e| e.controller.trigger > 0.65);
                if self.mode != Mode::Edit {
                    self.advance(inputs, opt, dt);
                }
                for (i, item) in inputs.iter_mut().enumerate() {
                    if let Some(held) = self.held[i] {
                        *item = held.input;
                    }
                }
            }
        }
        if self.active || self.guard {
            for item in inputs.iter_mut() {
                let c = &mut item.controller;
                c.buttons &= TRACKED | OPTICAL | PALM_AXES;
                c.trigger = 0.;
                c.squeeze = 0.;
                c.stick = [0.; 2];
                item.menu = false;
            }
            if released {
                self.guard = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::optical::Selector;
    use orbit_pcvr::{Controller, Tracking, skeleton::hand_frame};

    fn pose(side: usize, n: f32) -> Joint {
        let s = if side == 0 { -1. } else { 1. };
        Joint {
            position: Vec3::new(
                s * (0.2 + 0.19 * n.sin()),
                1.31 + 0.29 * n.cos(),
                -0.58 + 0.12 * n.sin(),
            ),
            orientation: Quat::from_euler(
                EulerRot::YXZ,
                0.6 * n.sin(),
                -0.39 * n.cos(),
                s * (1.12 + n.sin()),
            ),
        }
    }
    fn observe(p: Joint, gesture: Option<usize>) -> Optical {
        let mut h = Optical {
            joints: [p; 26],
            motion: Default::default(),
            aim: Some(p.orientation * Quat::from_rotation_x(-0.15)),
            strengths: [0.; 4],
            reserved: false,
            tip_radii: [0.008; 5],
        };
        if let Some(i) = gesture {
            h.strengths[i] = 1.;
        }
        h.joints[1].position += p.orientation * Vec3::Z * 0.047;
        for (finger, start) in [2, 6, 11, 16, 21].into_iter().enumerate() {
            let x = (2. - finger as f32) * 0.018;
            for k in 0..if finger == 0 { 4 } else { 5 } {
                h.joints[start + k].position +=
                    p.orientation * Vec3::new(x, 0., 0.035 - 0.032 * k as f32);
            }
        }
        h
    }
    fn frame(
        a: &mut Alignment,
        selectors: &mut [Selector; 2],
        observations: [Option<Optical>; 2],
    ) -> [Input; 2] {
        let mut input = std::array::from_fn(|i| {
            selectors[i].sample(
                i,
                Controller::default(),
                observations[i],
                Quat::IDENTITY,
                1. / 72.,
            )
        });
        a.process(&mut input, observations, 1. / 72., true);
        input
    }
    fn anchor(input: [Input; 2], side: usize) -> Joint {
        let t = Tracking {
            hands: input.map(|i| i.controller),
            fingers: input.map(|i| i.fingers),
            ..Default::default()
        };
        let packet = Tracking::decode(&t.encode()).unwrap();
        let base = hand_frame(&packet, side).unwrap().anchor;
        let axes = if packet.hands[side].buttons & PALM_AXES != 0 {
            Quat::IDENTITY
        } else {
            orbit_pcvr::skeleton::touch_palm_axes(side)
        };
        Joint {
            position: base.position.into(),
            orientation: Quat::from_array(base.rotation) * axes,
        }
    }
    fn close(actual: Joint, goal: Joint) {
        assert!(
            actual.position.distance(goal.position) < 0.00006,
            "{actual:?} {goal:?}"
        );
        assert!(actual.orientation.dot(goal.orientation).abs() > 0.999999);
    }
    fn pair() -> [Option<Optical>; 2] {
        [0, 1].map(|i| Some(observe(pose(i, 0.), None)))
    }
    #[test]
    fn register_two_independent_offsets_then_move_and_roll_both_hands() {
        let mut a = Alignment::default();
        let mut s = Default::default();
        a.edit();
        a.choose(1);
        a.nudge(2, -1.);
        a.nudge(3, 1.);
        a.begin();
        let biases = [
            Fit {
                mm: [9., -8., 47.],
                deg: [-14., 9., 3.],
            },
            Fit {
                mm: [-6., 15., 32.],
                deg: [11., -12., -7.],
            },
        ];
        let mut held = [Input::default(); 2];
        for _ in 0..66 {
            held = frame(&mut a, &mut s, pair());
        }
        assert_eq!(a.mode, Mode::Match);
        let matched = [0, 1].map(|i| biases[i].target(anchor(held, i)));
        for _ in 0..76 {
            let frozen = frame(&mut a, &mut s, matched.map(|m| Some(observe(m, None))));
            for i in 0..2 {
                assert_eq!(frozen[i].controller, held[i].controller);
                assert_eq!(frozen[i].fingers, held[i].fingers);
                assert_eq!(frozen[i].controller.pose.velocity, [0.; 3]);
                assert_eq!(frozen[i].controller.pose.angular, [0.; 3]);
            }
        }
        assert!(a.ready);
        let mut pressed = matched.map(|m| Some(observe(m, None)));
        pressed[1] = Some(observe(matched[1], Some(0)));
        for _ in 0..3 {
            let input = frame(&mut a, &mut s, pressed);
            assert_eq!(input[1].controller.trigger, 0.);
        }
        assert!(a.down && a.ready);
        a.accept();
        assert_eq!(a.mode, Mode::Edit);
        a.close(true);
        assert!(
            a.saved.profiles[0] == Profile::default() && a.saved.profiles[1] != Profile::default()
        );
        let json = serde_json::to_string(&a.saved).unwrap();
        assert!(!json.contains("joints") && !json.contains("pose"));
        let mut a = Alignment::load(serde_json::from_str(&json).unwrap());
        for n in 0..128 {
            let actual = [0, 1].map(|i| pose(i, n as f32 * 0.071));
            let out = frame(&mut a, &mut s, actual.map(|m| Some(observe(m, None))));
            for i in 0..2 {
                close(biases[i].target(anchor(out, i)), actual[i]);
            }
        }
    }

    #[test]
    fn response_boost_keeps_the_pivot_bend_and_the_other_hand_unchanged() {
        let mut a = Alignment::default();
        let mut s = Default::default();
        let h = Quat::from_rotation_y(0.7);
        a.bind_heading(h);
        a.edit();
        a.turn_page = true;
        a.target.scope = 1;
        a.nudge(2, -1.);
        a.tune(Some(3));
        assert_eq!(a.mode, Mode::Centre);
        let sample = pair();
        for _ in 0..80 {
            frame(&mut a, &mut s, sample);
        }
        assert_eq!(a.mode, Mode::Edit);
        assert!(a.draft.profile().turns[0].centred());
        assert_eq!(a.draft.profile().turns[1], Turn::default());
        let mut moved = sample;
        let mut goal = pose(0, 0.);
        goal.orientation *= Quat::from_rotation_z(30f32.to_radians());
        moved[0] = Some(observe(goal, None));
        let input = frame(&mut a, &mut s, moved);
        let left = anchor(input, 0);
        let right = anchor(input, 1);
        let amp = 2. * (2. * 15f32.to_radians().tan()).atan();
        let predicted = Joint {
            position: goal.position + goal.orientation * Vec3::new(0., 0., -0.005),
            orientation: pose(0, 0.).orientation * Quat::from_rotation_z(amp),
        };
        close(left, predicted);
        close(right, pose(1, 0.));
        let [before, after] = a.angles[0].unwrap();
        assert!((before - 30.).abs() < 0.01 && (after - amp.to_degrees()).abs() < 0.01);
        // Neither the target nor its angular speed may change as the viewer turns.
        a.bind_heading(Quat::from_rotation_y(-0.9));
        let input2 = frame(&mut a, &mut s, moved);
        close(anchor(input2, 0), left);
        assert!(Vec3::from_array(input2[0].controller.pose.angular).length() < 0.0001);
        a.close(true);
        let save = serde_json::to_string(&a.saved).unwrap();
        let mut a = Alignment::load(serde_json::from_str(&save).unwrap());
        a.bind_heading(h);
        close(anchor(frame(&mut a, &mut s, moved), 0), left);
        a.edit();
        a.target.scope = 1;
        a.tune(Some(0));
        let natural = frame(&mut a, &mut s, moved);
        assert_eq!(natural[0].fingers.bend(), input2[0].fingers.bend());
        assert!(left.position.distance(anchor(natural, 0).position) < 0.00004);
        a.reset_angles();
        assert_eq!(a.draft.profile().hands[0].mm[2], -5.);
        assert_eq!(a.draft.profile().turns[0], Turn::default());
        a.close(false);
        close(anchor(frame(&mut a, &mut s, moved), 0), left);
    }

    #[test]
    fn angle_only_accepts_large_roll_without_using_translation() {
        let mut a = Alignment::default();
        let mut s = Default::default();
        a.edit();
        a.nudge(1, 1.);
        a.turn_page = true;
        a.begin();
        for _ in 0..72 {
            frame(&mut a, &mut s, pair());
        }
        assert_eq!(a.mode, Mode::Match);
        let b = [Quat::from_rotation_z(1.71), Quat::from_rotation_z(-1.6)];
        let matched = [0, 1].map(|i| {
            let mut j = pose(i, 0.);
            j.position.y += 0.19;
            j.orientation *= b[i];
            Some(observe(j, None))
        });
        for _ in 0..78 {
            frame(&mut a, &mut s, matched);
        }
        assert!(a.ready);
        a.accept();
        assert_eq!(a.mode, Mode::Edit);
        for (i, h) in a.draft.profile().hands.iter().enumerate() {
            assert_eq!(h.mm, [0., 5., 0.]);
            assert!(h.rotation().dot(b[i].conjugate()).abs() > 0.99999);
        }
    }

    #[test]
    fn centring_is_atomic_and_older_settings_keep_their_saved_distances() {
        let old = r#"{"slot":1,"profiles":[{},{"hands":[{"mm":[3.0,2.0,-11.0]},{}]},{}]}"#;
        let mut a = Alignment::load(serde_json::from_str(old).unwrap());
        let mut s = Default::default();
        assert_eq!(a.saved.profile().hands[0].mm, [3., 2., -11.]);
        assert_eq!(a.saved.profile().turns, [Turn::default(); 2]);
        a.edit();
        a.tune(Some(4));
        for _ in 0..70 {
            frame(&mut a, &mut s, [pair()[0], None]);
        }
        assert_eq!(a.mode, Mode::Centre);
        assert_eq!(a.draft, a.saved);
        a.cancel();
        assert_eq!(a.saved.profile().turns, [Turn::default(); 2]);
    }

    #[test]
    fn gesture_taps_preserved_long_hold_is_local_and_no_event_leaks() {
        let mut a = Alignment::default();
        let mut s = Default::default();
        let mut right = pair();
        right[1].as_mut().unwrap().strengths[3] = 1.;
        for _ in 0..8 {
            frame(&mut a, &mut s, pair());
        }
        for _ in 0..9 {
            assert_eq!(
                frame(&mut a, &mut s, right)[1].controller.buttons & SECONDARY,
                0
            );
        }
        assert_ne!(
            frame(&mut a, &mut s, pair())[1].controller.buttons & SECONDARY,
            0
        );
        for _ in 0..12 {
            frame(&mut a, &mut s, pair());
        }
        assert!(!a.active);
        for _ in 0..90 {
            assert_eq!(
                frame(&mut a, &mut s, right)[1].controller.buttons & SECONDARY,
                0
            );
        }
        assert!(a.active && !a.down);
        for _ in 0..12 {
            frame(&mut a, &mut s, pair());
        }
        let mut click = pair();
        click[1].as_mut().unwrap().strengths[0] = 1.;
        for _ in 0..6 {
            assert_eq!(frame(&mut a, &mut s, click)[1].controller.trigger, 0.);
        }
        assert!(a.down);
        a.close(true);
        for _ in 0..25 {
            assert_eq!(frame(&mut a, &mut s, click)[1].controller.trigger, 0.);
        }
        for _ in 0..6 {
            frame(&mut a, &mut s, pair());
        }
        for _ in 0..4 {
            frame(&mut a, &mut s, click);
        }
        assert!(frame(&mut a, &mut s, click)[1].controller.trigger > 0.95);
    }
    #[test]
    fn lost_or_moving_hand_does_not_store_bad_calibration() {
        let mut a = Alignment::default();
        let mut s = Default::default();
        a.edit();
        a.begin();
        for n in 0..120 {
            let mut observed = pair();
            observed[0] = Some(observe(pose(0, n as f32 * 0.014), None));
            frame(&mut a, &mut s, observed);
        }
        assert_eq!(a.mode, Mode::Settle);
        for _ in 0..85 {
            frame(&mut a, &mut s, pair());
        }
        assert_eq!(a.mode, Mode::Match);
        let out = frame(&mut a, &mut s, [None, pair()[1]]);
        assert_eq!(a.mode, Mode::Edit);
        assert_eq!(out[0].controller.buttons, 0);
        a.target.scope = 2;
        a.begin();
        for _ in 0..70 {
            frame(&mut a, &mut s, [None, pair()[1]]);
        }
        assert_eq!(a.mode, Mode::Match);
        let mut far = pose(1, 0.);
        far.position.z += 0.36;
        for _ in 0..80 {
            frame(&mut a, &mut s, [None, Some(observe(far, None))]);
        }
        a.accept();
        assert_eq!(a.mode, Mode::Edit);
        assert_eq!(a.draft, Bank::default());
        a.nudge(2, -1.);
        assert_ne!(a.draft, Bank::default());
        a.cancel();
        assert_eq!(a.saved, Bank::default());
        assert!(!a.active);
    }
    #[test]
    fn separate_wrist_option_and_profile_limits() {
        let mut bank = Bank {
            slot: 17,
            ..Default::default()
        };
        bank.profiles[0].hands[1].deg[2] = f32::NAN;
        let mut a = Alignment::load(bank);
        assert_eq!(a.saved, Bank::default());
        a.edit();
        a.pivot(true);
        let mut s = Default::default();
        let sample = frame(&mut a, &mut s, pair());
        for i in 0..2 {
            close(anchor(sample, i), pair()[i].unwrap().joints[1]);
        }
        a.target.scope = 1;
        a.nudge(2, -1.);
        assert_eq!(a.draft.profile().hands[1], Fit::default());
        a.choose(2);
        for _ in 0..95 {
            a.nudge(3, 1.)
        }
        assert!(a.draft.profile().hands[0].valid() && a.draft.profile().hands[0].deg[0] == 180.);
        a.reset();
        assert_eq!(a.draft.profile(), Profile::default());
    }
}
