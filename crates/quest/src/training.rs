use super::*;
use crate::board::{Card, Practice};
use orbit_space::Curve;

pub(super) struct Training {
    previous: Saved,
    previous_xr: bool,
    state: Practice,
    initial: Vec<Option<Plane>>,
    moved: bool,
    scaled: bool,
    bent: bool,
    locked: bool,
}

impl Room {
    pub fn practicing(&self) -> bool {
        self.training.is_some()
    }
    pub(super) fn train(&mut self) {
        if self.manifest.is_some() || self.practicing() {
            return;
        }
        self.release();
        let previous = Saved {
            alignment: self.alignment.saved,
            settings: self.settings.clone(),
            desks: std::mem::take(&mut self.desks),
        };
        self.settings = Settings {
            left_handed: previous.settings.left_handed,
            ..Settings::default()
        };
        self.training = Some(Training {
            previous,
            previous_xr: self.xr_enabled,
            state: Practice::default(),
            initial: Vec::new(),
            moved: false,
            scaled: false,
            bent: false,
            locked: false,
        });
        self.err.clear();
        self.net.practice(Practice::session());
    }
    pub(super) fn restore_after_training(&mut self) {
        if let Some(exercise) = self.training.take() {
            self.settings = exercise.previous.settings;
            self.alignment = crate::alignment::Alignment::load(exercise.previous.alignment);
            self.desks = exercise.previous.desks;
            self.xr_enabled = exercise.previous_xr && self.xr_available;
            self.hand = usize::from(!self.settings.left_handed);
            self.volume_dirty = false;
            self.shift = false;
        }
    }
    pub(super) fn observe_training(&mut self) {
        if let Some(t) = &mut self.training
            && self.manifest.is_some()
        {
            if t.initial.is_empty() {
                t.initial.clone_from(&self.screens);
            }
            for (id, (original, current)) in t.initial.iter().zip(&self.screens).enumerate() {
                if let (Some(a), Some(b)) = (original, current) {
                    t.moved |= a.pose.position.distance(b.pose.position) > 0.09
                        && (a.size.x - b.size.x).abs() < 0.04;
                    t.scaled |= (a.size.x - b.size.x).abs() > 0.09;
                    t.bent |= b.curve != Curve::Flat;
                    t.locked |= self.desks.locked(id);
                }
            }
        }
    }
    pub fn card(&self, id: usize) -> Option<Card> {
        if self.screens.get(id).is_none_or(Option::is_none) {
            return None;
        }
        if let Some(issue) = self.stream.issues[id] {
            return Some(Card::Interrupted { panel: id, issue });
        }
        self.training
            .as_ref()
            .map(|t| t.state.card(id, t.moved, t.scaled, t.bent, t.locked))
    }
    pub(super) fn dispatch(&mut self, cmd: Input) {
        if let Some(t) = self.training.as_mut() {
            if t.state.input(cmd) {
                self.buzz = true;
            }
        } else {
            self.net.input(cmd);
        }
    }
}
