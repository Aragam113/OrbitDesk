use crate::room::Hand;
use anyhow::Result;
use glam::{Quat, Vec2, Vec3};
use openxr as xr;
use orbit_space::Pose;

type Session = xr::Session<xr::OpenGlEs>;
pub fn pose(p: xr::Posef) -> Pose {
    let q = p.orientation;
    Pose {
        position: Vec3::new(p.position.x, p.position.y, p.position.z),
        rotation: Quat::from_xyzw(q.x, q.y, q.z, q.w).normalize(),
    }
}
pub struct Hands {
    paths: [xr::Path; 2],
    spaces: [xr::Space; 2],
    aim: xr::Action<xr::Posef>,
    hold: xr::Action<xr::Posef>,
    grips: [xr::Space; 2],
    click: xr::Action<bool>,
    menu: xr::Action<bool>,
    trigger_touch: xr::Action<bool>,
    first_touch: xr::Action<bool>,
    second_touch: xr::Action<bool>,
    stick_touch: xr::Action<bool>,
    rest_touch: xr::Action<bool>,
    trigger: xr::Action<f32>,
    grip: xr::Action<f32>,
    stick: xr::Action<xr::Vector2f>,
    secondary: xr::Action<bool>,
    toggle: xr::Action<bool>,
    select: xr::Action<bool>,
    buzz: xr::Action<xr::Haptic>,
    set: xr::ActionSet,
}
impl Hands {
    pub fn new(inst: &xr::Instance, session: &Session) -> Result<Self> {
        let set = inst.create_action_set("workspace", "OrbitDesk", 0)?;
        let paths = [
            inst.string_to_path("/user/hand/left")?,
            inst.string_to_path("/user/hand/right")?,
        ];
        let aim = set.create_action("aim", "Point", &paths)?;
        let hold = set.create_action("hand_pose", "Grip pose", &paths)?;
        let click = set.create_action("stick_click", "Stick press", &paths)?;
        let menu = set.create_action("steam_menu", "SteamVR menu", &paths[..1])?;
        let trigger_touch = set.create_action("trigger_touch", "Trigger touch", &paths)?;
        let first_touch = set.create_action("first_touch", "A X touch", &paths)?;
        let second_touch = set.create_action("second_touch", "B Y touch", &paths)?;
        let stick_touch = set.create_action("stick_touch", "Thumbstick touch", &paths)?;
        let rest_touch = set.create_action("rest_touch", "Thumb rest", &paths)?;
        let trigger = set.create_action("left_click", "Click", &paths)?;
        let grip = set.create_action("grab", "Move screen", &paths)?;
        let stick = set.create_action("scroll", "Scroll and resize", &paths)?;
        let secondary = set.create_action("right_click", "Second button", &paths)?;
        let toggle = set.create_action("toggle", "Workspace menu", &paths)?;
        let select = set.create_action("select", "Simple controller select", &paths)?;
        let buzz = set.create_action("buzz", "Click feedback", &paths)?;
        let mut touch = Vec::new();
        let mut simple = Vec::new();
        for (hand, first, second) in [("left", "x", "y"), ("right", "a", "b")] {
            let path = |suffix: &str| inst.string_to_path(&format!("/user/hand/{hand}/{suffix}"));
            touch.extend([
                xr::Binding::new(&aim, path("input/aim/pose")?),
                xr::Binding::new(&trigger, path("input/trigger/value")?),
                xr::Binding::new(&grip, path("input/squeeze/value")?),
                xr::Binding::new(&stick, path("input/thumbstick")?),
                xr::Binding::new(&secondary, path(&format!("input/{first}/click"))?),
                xr::Binding::new(&toggle, path(&format!("input/{second}/click"))?),
                xr::Binding::new(&click, path("input/thumbstick/click")?),
                xr::Binding::new(&hold, path("input/grip/pose")?),
                xr::Binding::new(&trigger_touch, path("input/trigger/touch")?),
                xr::Binding::new(&first_touch, path(&format!("input/{first}/touch"))?),
                xr::Binding::new(&second_touch, path(&format!("input/{second}/touch"))?),
                xr::Binding::new(&stick_touch, path("input/thumbstick/touch")?),
                xr::Binding::new(&rest_touch, path("input/thumbrest/touch")?),
                xr::Binding::new(&buzz, path("output/haptic")?),
            ]);
            if hand == "left" {
                touch.push(xr::Binding::new(&menu, path("input/menu/click")?));
            }
            simple.extend([
                xr::Binding::new(&hold, path("input/grip/pose")?),
                xr::Binding::new(&aim, path("input/aim/pose")?),
                xr::Binding::new(&select, path("input/select/click")?),
                xr::Binding::new(&toggle, path("input/menu/click")?),
                xr::Binding::new(&buzz, path("output/haptic")?),
            ]);
        }
        inst.suggest_interaction_profile_bindings(
            inst.string_to_path("/interaction_profiles/oculus/touch_controller")?,
            &touch,
        )?;
        if let Err(e) = inst.suggest_interaction_profile_bindings(
            inst.string_to_path("/interaction_profiles/khr/simple_controller")?,
            &simple,
        ) {
            log::warn!("Simple controller: {e}");
        }
        session.attach_action_sets(&[&set])?;
        let spaces = [
            aim.create_space(session, paths[0], xr::Posef::IDENTITY)?,
            aim.create_space(session, paths[1], xr::Posef::IDENTITY)?,
        ];
        let grips = [
            hold.create_space(session, paths[0], xr::Posef::IDENTITY)?,
            hold.create_space(session, paths[1], xr::Posef::IDENTITY)?,
        ];
        Ok(Self {
            hold,
            grips,
            click,
            menu,
            trigger_touch,
            first_touch,
            second_touch,
            stick_touch,
            rest_touch,
            paths,
            spaces,
            aim,
            trigger,
            grip,
            stick,
            secondary,
            toggle,
            select,
            buzz,
            set,
        })
    }
    pub fn read(&self, s: &Session, local: &xr::Space, time: xr::Time) -> Result<[Hand; 2]> {
        let mut hands = [Hand::default(); 2];
        s.sync_actions(&[(&self.set).into()])?;
        for (i, h) in hands.iter_mut().enumerate() {
            let p = self.paths[i];
            if !self.aim.is_active(s, p)? {
                continue;
            }
            let location = self.spaces[i].locate(local, time)?;
            if !location.location_flags.contains(
                xr::SpaceLocationFlags::POSITION_VALID
                    | xr::SpaceLocationFlags::ORIENTATION_VALID
                    | xr::SpaceLocationFlags::POSITION_TRACKED
                    | xr::SpaceLocationFlags::ORIENTATION_TRACKED,
            ) {
                continue;
            }
            let ray = pose(location.pose);
            if !ray.position.is_finite() || !ray.rotation.is_finite() {
                continue;
            }
            h.ray = Some(ray);
            let axis = self.stick.state(s, p)?.current_state;
            h.stick = Vec2::new(axis.x, axis.y);
            h.trigger = if self.select.state(s, p)?.current_state {
                1.
            } else {
                self.trigger.state(s, p)?.current_state
            };
            h.grip = self.grip.state(s, p)?.current_state;
            h.secondary = self.secondary.state(s, p)?.current_state;
            h.toggle =
                self.toggle.state(s, p)?.current_state || self.click.state(s, p)?.current_state;
        }
        Ok(hands)
    }
    /// Called after sync_actions in read(). Never derive a VR grip pose
    /// from a desktop pointing laser or a hand-tracking fallback.
    // A menu hold must also work if the left hand is outside the cameras.
    pub fn menu_down(&self, s: &Session) -> bool {
        self.menu
            .state(s, self.paths[0])
            .is_ok_and(|state| state.is_active && state.current_state)
    }
    pub fn controller(
        &self,
        s: &Session,
        space: &xr::Space,
        time: xr::Time,
        i: usize,
        lift: f32,
    ) -> Result<orbit_pcvr::Controller> {
        use orbit_pcvr::buttons::*;
        let path = self.paths[i];
        if !self.hold.is_active(s, path)? {
            return Ok(Default::default());
        }
        let Some(pose) = tracked(&self.grips[i], space, time, lift) else {
            return Ok(Default::default());
        };
        let mut buttons = TRACKED;
        for (action, flag) in [
            (&self.secondary, PRIMARY),
            (&self.toggle, SECONDARY),
            (&self.click, STICK),
            (&self.trigger_touch, TRIGGER_TOUCH),
            (&self.first_touch, PRIMARY_TOUCH),
            (&self.second_touch, SECONDARY_TOUCH),
            (&self.stick_touch, STICK_TOUCH),
            (&self.rest_touch, REST_TOUCH),
        ] {
            if action.state(s, path)?.current_state {
                buttons |= flag;
            }
        }
        let stick = self.stick.state(s, path)?.current_state;
        Ok(orbit_pcvr::Controller {
            pose,
            buttons,
            stick: [stick.x.clamp(-1., 1.), stick.y.clamp(-1., 1.)],
            trigger: self.trigger.state(s, path)?.current_state.clamp(0., 1.),
            squeeze: self.grip.state(s, path)?.current_state.clamp(0., 1.),
        })
    }
    pub fn vibrate(&self, s: &Session, h: orbit_pcvr::Haptic) {
        if !h.valid() {
            return;
        }
        let path = self.paths[h.hand as usize];
        if h.amplitude == 0. || h.duration == 0. {
            let _ = self.buzz.stop_feedback(s, path);
        } else {
            let effect = xr::HapticVibration::new()
                .duration(xr::Duration::from_nanos(
                    (h.duration.max(0.004) * 1e9) as i64,
                ))
                .frequency(h.frequency)
                .amplitude(h.amplitude);
            let _ = self.buzz.apply_feedback(s, path, &effect);
        }
    }
    pub fn tick(&self, s: &Session, i: usize) {
        let effect = xr::HapticVibration::new()
            .duration(xr::Duration::from_nanos(14_000_000))
            .frequency(0.)
            .amplitude(0.26);
        let _ = self.buzz.apply_feedback(s, self.paths[i], &effect);
    }
}

pub fn tracked(
    space: &xr::Space,
    base: &xr::Space,
    time: xr::Time,
    lift: f32,
) -> Option<orbit_pcvr::Pose> {
    let (p, v) = space.relate(base, time).ok()?;
    use xr::SpaceLocationFlags as F;
    if !p.location_flags.contains(
        F::POSITION_VALID | F::ORIENTATION_VALID | F::POSITION_TRACKED | F::ORIENTATION_TRACKED,
    ) {
        return None;
    }
    let transform = pose(p.pose);
    let vec = |v: xr::Vector3f, lim: f32| Vec3::new(v.x, v.y, v.z).clamp_length_max(lim).to_array();
    let result = orbit_pcvr::Pose {
        position: (transform.position + Vec3::Y * lift).to_array(),
        rotation: transform.rotation.to_array(),
        velocity: vec(v.linear_velocity, 30.),
        angular: vec(v.angular_velocity, 80.),
    };
    result.valid().then_some(result)
}
