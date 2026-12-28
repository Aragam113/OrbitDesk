//! Three independent workspaces in local, head-relative coordinates. No
//! host addresses, window titles, keystrokes or screenshots enter the file.
use super::{Curve, Layout, Plane, Pose, Settings, arrange_curved};
use glam::{Quat, Vec2, Vec3};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Pin {
    offset: [f32; 3],
    rotation: [f32; 4],
    width: f32,
}
impl Pin {
    fn capture(anchor: Pose, p: Plane) -> Self {
        let inv = anchor.yaw().conjugate();
        Self {
            offset: (inv * (p.pose.position - anchor.position)).to_array(),
            rotation: (inv * p.pose.rotation).normalize().to_array(),
            width: p.size.x,
        }
    }
    fn restore(&self, anchor: Pose, aspect: f32) -> Option<Plane> {
        let offset = Vec3::from_array(self.offset);
        let q = Quat::from_array(self.rotation);
        if !(0.3..=8.).contains(&offset.length())
            || !(0.95..=1.05).contains(&q.length())
            || !(0.15..=4.5).contains(&self.width)
            || !(0.15..=6.).contains(&aspect)
        {
            return None;
        }
        let width = self.width.min(3.2 * aspect);
        let yaw = anchor.yaw();
        Some(Plane {
            curve: Curve::Flat,
            pose: Pose {
                position: anchor.position + yaw * offset,
                rotation: (yaw * q).normalize(),
            },
            size: Vec2::new(width, width / aspect),
        })
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Slot {
    layout: Layout,
    focus: usize,
    scale: f32,
    height: f32,
    distance: f32,
    pins: [Option<Pin>; 3],
    #[serde(default)]
    locks: [bool; 3],
    #[serde(default)]
    curves: [Curve; 3],
    #[serde(default)]
    hidden: [bool; 3],
}
impl Slot {
    fn new(layout: Layout) -> Self {
        Self {
            layout,
            focus: 0,
            scale: 1.,
            height: 0.,
            distance: 2.1,
            pins: Default::default(),
            locks: Default::default(),
            curves: Default::default(),
            hidden: Default::default(),
        }
    }
}
#[derive(Clone, Debug, Default)]
struct History {
    back: std::collections::VecDeque<Slot>,
    forward: Vec<Slot>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Desks {
    index: usize,
    slots: [Slot; 3],
    #[serde(skip)]
    history: [History; 3],
}
impl Default for Desks {
    fn default() -> Self {
        Self {
            index: 0,
            history: Default::default(),
            slots: [
                Slot::new(Layout::Arc),
                Slot::new(Layout::Studio),
                Slot::new(Layout::Focus),
            ],
        }
    }
}
impl Desks {
    pub fn index(&self) -> usize {
        self.index.min(2)
    }
    pub fn save_view(&mut self, settings: &Settings, primary: usize) {
        let s = &mut self.slots[self.index.min(2)];
        s.layout = settings.layout;
        s.scale = settings.scale;
        s.height = settings.height;
        s.distance = settings.distance;
        s.focus = primary.min(2);
    }
    pub fn activate(&mut self, index: usize, settings: &mut Settings, count: usize) -> usize {
        self.index = index.min(2);
        let s = &self.slots[self.index];
        settings.layout = s.layout;
        settings.scale = s.scale;
        settings.height = s.height;
        settings.distance = s.distance;
        settings.sanitize();
        let preferred = s.focus.min(count.saturating_sub(1));
        let focus = if !self.hidden(preferred) {
            preferred
        } else {
            (0..count).find(|i| !self.hidden(*i)).unwrap_or(0)
        };
        self.hide(focus, false);
        focus
    }
    pub fn hidden(&self, i: usize) -> bool {
        self.slots[self.index()]
            .hidden
            .get(i)
            .copied()
            .unwrap_or(true)
    }
    pub fn hide(&mut self, i: usize, hidden: bool) {
        let index = self.index();
        if let Some(slot) = self.slots[index].hidden.get_mut(i) {
            *slot = hidden;
        }
    }
    pub fn locks(&self) -> [bool; 3] {
        self.slots[self.index()].locks
    }
    pub fn locked(&self, i: usize) -> bool {
        self.locks().get(i).copied().unwrap_or(true)
    }
    pub fn toggle_lock(&mut self, i: usize, anchor: Pose, p: Plane) {
        let id = self.index();
        if let Some(locked) = self.slots[id].locks.get_mut(i) {
            *locked = !*locked;
            self.slots[id].pins[i] = Some(Pin::capture(anchor, p));
        }
    }
    pub fn curve(&self, i: usize) -> Curve {
        self.slots[self.index()]
            .curves
            .get(i)
            .copied()
            .unwrap_or_default()
    }
    pub fn set_curve(&mut self, i: usize, curve: Curve) {
        let id = self.index();
        if !self.locked(i) {
            self.slots[id].curves[i] = curve;
        }
    }
    /// One checkpoint per completed edit, never per tracked frame. History
    /// stays local to the current desk and is never written to flash.
    pub fn checkpoint(&mut self, settings: &Settings, focus: usize) {
        self.save_view(settings, focus);
        let id = self.index();
        let current = &self.slots[id];
        let h = &mut self.history[id];
        if h.back.back() != Some(current) {
            if h.back.len() >= 24 {
                h.back.pop_front();
            }
            h.back.push_back(current.clone());
        }
        h.forward.clear();
    }
    pub fn can_step(&self, redo: bool) -> bool {
        let id = self.index();
        let h = &self.history[id];
        if redo {
            !h.forward.is_empty()
        } else {
            h.back.iter().rev().any(|s| s != &self.slots[id])
        }
    }
    pub fn step(&mut self, redo: bool, settings: &mut Settings, count: usize) -> Option<usize> {
        let id = self.index();
        let h = &mut self.history[id];
        let next = if redo {
            let next = h.forward.pop()?;
            h.back.push_back(self.slots[id].clone());
            next
        } else {
            while h.back.back() == Some(&self.slots[id]) {
                h.back.pop_back();
            }
            let prev = h.back.pop_back()?;
            h.forward.push(self.slots[id].clone());
            prev
        };
        self.slots[id] = next;
        Some(self.activate(id, settings, count))
    }
    pub fn move_panel(&mut self, i: usize, anchor: Pose, p: Plane) {
        if self.locked(i) {
            return;
        }
        if let Some(slot) = self.slots[self.index.min(2)].pins.get_mut(i) {
            *slot = Some(Pin::capture(anchor, p));
        }
    }
    pub fn reset_positions(&mut self) {
        let s = &mut self.slots[self.index.min(2)];
        for (i, pin) in s.pins.iter_mut().enumerate() {
            if !s.locks[i] {
                *pin = None;
            }
        }
    }
    pub fn arrange(
        &self,
        head: Pose,
        aspects: &[f32],
        s: &Settings,
        primary: usize,
    ) -> Vec<Option<Plane>> {
        let curves = &self.slots[self.index()].curves;
        let mut planes = arrange_curved(head, aspects, s, primary, curves);
        for (i, pin) in self.slots[self.index()].pins.iter().enumerate() {
            if self.hidden(i)
                && i != primary
                && let Some(slot) = planes.get_mut(i)
            {
                *slot = None;
                continue;
            }
            if let Some(slot @ Some(_)) = planes.get_mut(i)
                && let Some(pin) = pin
                && let Some(saved) = pin.restore(head, aspects[i])
            {
                *slot = Some(Plane {
                    curve: curves[i],
                    ..saved
                });
            }
        }
        planes
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn moving_one_room_does_not_change_another() {
        let mut d = Desks::default();
        let mut s = Settings::default();
        let head = Pose::default();
        let screen = Plane {
            curve: Curve::Flat,
            pose: Pose {
                position: Vec3::new(0.1, 0., -1.),
                rotation: Quat::IDENTITY,
            },
            size: Vec2::new(1.6, 0.9),
        };
        d.move_panel(0, head, screen);
        d.activate(1, &mut s, 2);
        assert!(
            d.arrange(head, &[1.6, 1.], &s, 0)[0]
                .unwrap()
                .pose
                .position
                .z
                < -2.
        );
        d.activate(0, &mut s, 1);
        let rotated = Pose {
            position: Vec3::Y,
            rotation: Quat::from_rotation_y(1.),
        };
        let p = d.arrange(rotated, &[1.6], &s, 0)[0].unwrap();
        assert!(
            p.pose
                .position
                .distance(rotated.position + rotated.rotation * screen.pose.position)
                < 0.0001
        );
        assert!((p.size.y - 1.).abs() < 0.0001)
    }
    #[test]
    fn locks_and_curves_undo_independently_on_each_desk() {
        let mut d = Desks::default();
        let mut s = Settings::default();
        let head = Pose::default();
        let p = d.arrange(head, &[1.6], &s, 0)[0].unwrap().scaled(1.25);
        d.checkpoint(&s, 0);
        d.set_curve(0, Curve::Gentle);
        d.move_panel(0, head, p);
        d.checkpoint(&s, 0);
        d.toggle_lock(0, head, p);
        d.reset_positions();
        d.move_panel(0, head, p.scaled(0.5));
        d.set_curve(0, Curve::Cinema);
        assert!(d.locked(0));
        assert_eq!(d.curve(0), Curve::Gentle);
        assert_eq!(d.arrange(head, &[1.6], &s, 0)[0].unwrap().size.x, p.size.x);
        d.activate(1, &mut s, 1);
        assert!(!d.can_step(false) && !d.locked(0));
        d.activate(0, &mut s, 1);
        assert_eq!(d.step(false, &mut s, 1), Some(0));
        assert!(!d.locked(0));
        d.step(false, &mut s, 1);
        assert_eq!(d.curve(0), Curve::Flat);
        assert!(!d.can_step(false));
        d.step(true, &mut s, 1);
        assert_eq!(d.curve(0), Curve::Gentle);
        d.checkpoint(&s, 0);
        d.set_curve(0, Curve::Cinema);
        assert!(!d.can_step(true));
        for n in 0..80 {
            d.checkpoint(&s, 0);
            d.move_panel(0, head, p.scaled(0.75 + n as f32 / 200.));
        }
        assert_eq!(d.history[0].back.len(), 24);
    }
    #[test]
    fn corrupt_placement_falls_back_to_layout() {
        let mut d = Desks::default();
        let s = Settings::default();
        let head = Pose::default();
        d.index = usize::MAX;
        d.slots[2].pins[0] = Some(Pin {
            offset: [0.; 3],
            rotation: [0.; 4],
            width: f32::NAN,
        });
        assert_eq!(
            d.arrange(head, &[1.], &s, 0)[0].unwrap().pose.position.z,
            -s.distance
        );
    }
}
