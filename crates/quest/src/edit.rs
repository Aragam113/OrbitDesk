//! One captured interaction at a time. Handles, the picture and the dock
//! cannot receive the same trigger edge. No PC input permission is needed.
use super::*;
use orbit_space::{Grab, Handle, Resize, Stretch, Target};

pub(super) struct Edit {
    pub id: usize,
    pub handle: Handle,
    by_trigger: bool,
    drag: Grab,
    resize: Option<Resize>,
    stretch: Option<Stretch>,
    depth: f32,
}
impl Room {
    pub(super) fn pick(&self, ray: Pose) -> Option<Target> {
        orbit_space::pick(&self.screens, ray, self.desks.locks())
    }
    pub fn handles(&self, panel: usize) -> bool {
        self.menu.is_none() && !self.desks.locked(panel)
    }
    pub fn over_handle(&self) -> bool {
        self.hovered.is_some()
    }
    pub fn highlighted(&self, id: usize, h: Handle) -> bool {
        self.hovered == Some((id, h))
    }
    pub(super) fn checkpoint(&mut self) {
        self.desks.checkpoint(&self.settings, self.focus);
    }
    pub(super) fn history_step(&mut self, redo: bool) {
        self.desks.save_view(&self.settings, self.focus);
        if let Some(focus) = self
            .desks
            .step(redo, &mut self.settings, self.screens.len())
        {
            self.focus = focus;
            self.tools.move_mode = false;
            self.tools.stick_panel = focus;
            self.rearrange();
            self.release();
            self.save();
        }
    }
    pub(super) fn toggle_lock(&mut self) {
        if let Some(p) = self.screens.get(self.focus).copied().flatten() {
            self.checkpoint();
            self.desks
                .toggle_lock(self.focus, self.anchor.unwrap_or_default(), p);
            self.tools.move_mode = false;
            self.release();
            self.save();
        }
    }
    pub(super) fn reset_positions(&mut self, head: Pose) {
        self.checkpoint();
        self.desks.reset_positions();
        self.recenter(head);
        self.save();
    }
    fn begin_edit(&mut self, hit: Target, ray: Pose, by_trigger: bool) {
        let id = hit.panel;
        if self.desks.locked(id) {
            return;
        }
        let Some(p) = self.screens[id] else { return };
        let h = hit.handle.unwrap_or(Handle::Move);
        self.release();
        self.checkpoint();
        if self.focus != id {
            self.pin_layout();
        }
        self.focus = id;
        self.tools.stick_panel = id;
        self.grabbing = Some(Edit {
            id,
            handle: h,
            by_trigger,
            drag: Grab::at(
                p,
                ray,
                self.anchor.unwrap_or_default(),
                hit.contact.distance,
            ),
            resize: (h != Handle::Move).then(|| Resize::begin(p, h, ray, hit.contact.distance)),
            stretch: None,
            depth: hit.contact.distance,
        });
        self.ray = Some(ray);
        self.buzz = true;
    }
    /// true consumes this frame, including the release frame. The hand
    /// must return to neutral before another click or grip can start.
    pub(super) fn manipulate(
        &mut self,
        ray: Pose,
        hand: Hand,
        dt: f32,
        hit: Option<Target>,
        armed: bool,
    ) -> bool {
        if self.grabbing.is_none()
            && !self.pointer.held()
            && let Some(t) = hit
        {
            let press = hand.trigger > 0.68 && (self.tools.move_mode || t.handle.is_some());
            if armed && !self.guard && (hand.grip > 0.72 || press) {
                if self.desks.locked(t.panel) {
                    self.guard = true;
                    self.lock_hint = Some(t.panel);
                    self.buzz = true;
                    return true;
                }
                self.begin_edit(t, ray, press);
            }
            if self.grabbing.is_none()
                && let Some(h) = t.handle
            {
                self.hovered = Some((t.panel, h));
                self.laser = Some(Laser {
                    from: ray.position,
                    to: ray.position + ray.forward() * t.contact.distance,
                    uv: t.contact.uv,
                    target: None,
                });
                if hand.trigger > 0.68 || hand.secondary {
                    self.guard = true;
                }
                return true;
            }
        }
        let Some(edit) = self.grabbing.as_mut() else {
            return false;
        };
        let held = if edit.by_trigger {
            hand.trigger > 0.32
        } else {
            hand.grip > 0.33
        };
        if !held {
            self.grabbing = None;
            self.guard = true;
            self.save();
            return true;
        }
        let id = edit.id;
        self.hovered = Some((id, edit.handle));
        let p = self.screens[id].unwrap();
        let anchor = self.anchor.unwrap_or_default();
        let next = if let Some(resize) = edit.resize {
            resize.update(ray).unwrap_or(p)
        } else if let Some(other) = self.tools.other_grip {
            if edit.stretch.is_none() {
                edit.stretch = Stretch::begin(p, ray.position, other);
            }
            edit.stretch.map_or(p, |s| s.update(ray.position, other))
        } else if edit.stretch.take().is_some() {
            // Rebase at the current depth, including when a hand points
            // outside the panel on the frame the second pinch ends.
            edit.depth = (p.pose.position - ray.position)
                .dot(ray.forward())
                .clamp(0.35, 7.);
            edit.drag = Grab::at(p, ray, anchor, edit.depth);
            p
        } else {
            edit.drag.update(ray, anchor, hand.stick, dt)
        };
        let d = next.pose.position.distance(anchor.position);
        if (0.36..=7.8).contains(&d) && next.pose.rotation.is_finite() {
            self.screens[id] = Some(next);
            self.desks.move_panel(id, anchor, next);
            self.volume_dirty = true;
        }
        let surface = self.screens[id].unwrap();
        let contact = surface
            .handle(edit.handle)
            .hit(ray)
            .or_else(|| surface.hit(ray));
        if let Some(h) = contact {
            edit.depth = h.distance;
        }
        self.laser = Some(Laser {
            from: ray.position,
            to: ray.position + ray.forward() * edit.depth,
            uv: Vec2::ZERO,
            target: None,
        });
        true
    }
}
