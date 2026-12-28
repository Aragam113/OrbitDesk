use super::*;
use orbit_space::Curve;
pub const DOCK_HEIGHT: f32 = 116.;

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum CursorMode {
    #[default]
    Ray,
    Stick,
    Paused,
}
pub(super) struct InputTools {
    pub mode: CursorMode,
    pub move_mode: bool,
    pub stick_panel: usize,
    pub position: Vec2,
    pub scroll: f32,
    pub other_grip: Option<Vec3>,
    pub armed: [bool; 2],
    pub requested_at: Option<std::time::Instant>,
    pub allow_last: bool,
    pub switch_held: bool,
    pub adjusting: bool,
    pub spare_scroll: Option<usize>,
}
impl Default for InputTools {
    fn default() -> Self {
        Self {
            mode: CursorMode::Ray,
            move_mode: false,
            stick_panel: 0,
            position: Vec2::splat(0.5),
            scroll: 0.,
            other_grip: None,
            armed: [false; 2],
            requested_at: None,
            allow_last: false,
            switch_held: false,
            adjusting: false,
            spare_scroll: None,
        }
    }
}
impl InputTools {
    pub fn advance(&mut self, axis: Vec2, aspect: f32, dt: f32) -> Vec2 {
        let r = axis.length().min(1.);
        if r > 0.17 {
            let velocity = axis.normalize() * ((r - 0.17) / 0.83).powi(2) * 0.82;
            self.position = (self.position
                + velocity * Vec2::new(1., -aspect) * dt.clamp(0., 0.05))
            .clamp(Vec2::ZERO, Vec2::ONE);
        }
        self.position
    }
}
impl Room {
    fn aim_score(&self, hand: Hand) -> u8 {
        let Some(ray) = hand.ray else { return 0 };
        if self
            .menu
            .or_else(|| self.dock_plane())
            .is_some_and(|p| p.hit(ray).is_some())
        {
            return 3;
        }
        if self.menu.is_none() && self.pick(ray).is_some() {
            2
        } else {
            1
        }
    }
    pub(super) fn pick_hand(&mut self, hands: [Hand; 2]) -> Hand {
        let old = self.hand;
        let other = 1 - old;
        let rising = |i: usize| {
            self.tools.armed[i]
                && hands[i].ray.is_some()
                && (hands[i].trigger > 0.68 || hands[i].secondary || hands[i].grip > 0.72)
        };
        let held = self.grabbing.is_some() || self.pointer.held() || self.ui_down;
        // An off-screen pinch with the spare hand scrolls the page under
        // the pointing hand. Keep that role until release even if it later
        // crosses a screen, so a scroll cannot turn into a left click.
        if self.tools.spare_scroll.is_some_and(|id| {
            id != other
                || !hands[id].natural
                || hands[id].ray.is_none()
                || hands[id].trigger < 0.32
                || hands[old].ray.is_none()
                || self.menu.is_some()
                || self.paused
        }) {
            self.tools.spare_scroll = None;
        }
        if !held
            && !self.paused
            && self.menu.is_none()
            && !self.tools.move_mode
            && !self.guard
            && hands[old].natural
            && hands[other].natural
            && self.aim_score(hands[old]) == 2
            && self.aim_score(hands[other]) <= 1
            && rising(other)
            && hands[other].trigger > 0.68
        {
            self.tools.spare_scroll = Some(other);
        }
        let switch = !held
            && self.tools.spare_scroll.is_none()
            && !self.paused
            && (rising(other) && !rising(old)
                || self.aim_score(hands[other]) > self.aim_score(hands[old])
                    && !rising(old)
                    && (self.aim_score(hands[old]) <= 1 || hands[old].ray.is_none()));
        let active = if switch { other } else { old };
        let intentional = switch && rising(other) && !self.guard;
        let mut hand = hands[active];
        let spare = hands[1 - active];
        if active != old || self.natural != hand.natural {
            self.release();
            if intentional {
                self.guard = false;
            }
            self.hand = active;
            self.natural = hand.natural;
        }
        for (i, h) in hands.iter().enumerate() {
            if h.ray.is_none() || self.paused || h.trigger > 0.68 || h.secondary || h.grip > 0.72 {
                self.tools.armed[i] = false
            } else if h.trigger < 0.28 && h.grip < 0.33 {
                self.tools.armed[i] = true
            }
        }
        if hand.natural
            && spare.natural
            && (self.tools.spare_scroll.is_some() || self.grabbing.is_some())
        {
            hand.stick = spare.auxiliary;
        }
        self.tools.scroll = spare.stick.y;
        self.tools.other_grip = spare
            .ray
            .filter(|_| {
                spare.grip > 0.72
                    || (self.tools.move_mode || hand.natural || self.grabbing.is_some())
                        && spare.trigger > 0.68
            })
            .map(|p| p.position);
        hand
    }
    pub(super) fn draw_other_ray(&mut self, hand: Hand, ui: Plane, dock: bool) {
        if self.paused || self.grabbing.is_some() {
            return;
        }
        let Some(ray) = hand.ray else { return };
        let hit = ui.hit(ray).map(|h| (None, h)).or_else(|| {
            if dock {
                self.pick(ray).map(|t| {
                    let mut h = t.contact;
                    if t.handle.is_some() {
                        h.uv = Vec2::splat(-1.);
                    }
                    (Some(t.panel), h)
                })
            } else {
                None
            }
        });
        self.other_laser = hit.map(|(target, h)| Laser {
            from: ray.position,
            to: ray.position + ray.forward() * h.distance,
            uv: h.uv,
            target,
        });
    }
    pub fn disable_xr(&mut self, message: String) {
        self.xr_enabled = false;
        self.err = message;
        if let Some(head) = self.anchor {
            self.menu = Some(Plane::menu(head, self.manifest.is_some()));
        }
        self.release();
    }
    pub(super) fn xr_button(&mut self, ui: &mut Ui, width: f32) {
        if !self.xr_available {
            return;
        }
        if button(
            ui,
            if self.xr_enabled { "Из XR" } else { "В XR" },
            self.xr_enabled,
            width,
        ) {
            self.xr_enabled = !self.xr_enabled;
            self.err.clear();
        }
    }
    pub(super) fn open_tab(&mut self, head: Pose, tab: Page) {
        self.release();
        self.tab = tab;
        self.menu = Some(Plane::menu(head, true));
    }
    pub(super) fn dock_plane(&self) -> Option<Plane> {
        let screen = self.screens.get(self.focus).copied().flatten()?;
        let width = (screen.size.x * 0.94).clamp(1.25, 2.1);
        let size = Vec2::new(width, width * DOCK_HEIGHT / UI_WIDTH);
        let mut pose = screen.pose;
        pose.position +=
            pose.rotation * Vec3::new(0., -(screen.size.y + size.y) * 0.5 - 0.134, 0.025);
        Some(Plane {
            pose,
            size,
            curve: orbit_space::Curve::Flat,
        })
    }
    pub(super) fn panel_focus(&mut self, index: usize) {
        if index >= self.screens.len() || index == self.focus {
            return;
        }
        let reveal = self.desks.hidden(index);
        if reveal {
            self.checkpoint();
        }
        if self.settings.layout != Layout::Focus {
            self.pin_layout();
        }
        self.desks.hide(index, false);
        self.focus = index;
        self.tools.stick_panel = index;
        self.tools.position = Vec2::splat(0.5);
        if self.settings.layout == Layout::Focus || reveal {
            self.rearrange();
        }
        self.release();
        self.save();
    }
    pub(super) fn hide_selected(&mut self) {
        if self.settings.layout == Layout::Focus {
            return;
        }
        let Some(next) = self
            .screens
            .iter()
            .enumerate()
            .find_map(|(i, p)| (i != self.focus && p.is_some()).then_some(i))
        else {
            return;
        };
        self.checkpoint();
        self.pin_layout();
        self.desks.hide(self.focus, true);
        self.focus = next;
        self.tools.stick_panel = next;
        self.tools.position = Vec2::splat(0.5);
        self.rearrange();
        self.release();
        self.save();
    }
    pub(super) fn cycle_panel(&mut self, h: Hand) {
        if h.stick.x.abs() < 0.25 {
            self.tools.switch_held = false;
            return;
        }
        if h.stick.x.abs() < 0.77 || self.tools.switch_held {
            return;
        }
        self.tools.switch_held = true;
        if h.natural
            || h.stick.y.abs() > 0.38
            || self.paused
            || self.menu.is_some()
            || self.tools.move_mode
            || self.tools.mode == CursorMode::Stick
            || self.grabbing.is_some()
            || self.pointer.held()
            || self.ui_down
            || h.grip > 0.28
            || h.trigger > 0.28
            || h.secondary
            || self.guard
        {
            return;
        }
        let count = self.screens.len();
        if count <= 1 {
            return;
        }
        let direction = if h.stick.x > 0. { 1 } else { count - 1 };
        if let Some(next) = (1..count)
            .map(|step| (self.focus + step * direction) % count)
            .find(|i| !self.desks.hidden(*i))
        {
            self.panel_focus(next);
            self.buzz = true;
        }
    }
    pub(super) fn pin_layout(&mut self) {
        let Some(anchor) = self.anchor else { return };
        for (i, p) in self.screens.iter().enumerate() {
            if let Some(p) = p {
                self.desks.move_panel(i, anchor, *p);
            }
        }
    }
    fn adjust(&mut self, delta: Vec3, factor: f32) {
        let Some(mut plane) = self.screens.get(self.focus).copied().flatten() else {
            return;
        };
        if self.desks.locked(self.focus) {
            return;
        }
        self.checkpoint();
        let anchor = self.anchor.unwrap_or_default();
        let p = plane.pose.position + plane.pose.rotation * delta;
        if (0.48..=6.).contains(&p.distance(anchor.position)) {
            plane.pose.position = p;
        }
        plane = plane.scaled(factor);
        self.screens[self.focus] = Some(plane);
        self.desks.move_panel(self.focus, anchor, plane);
        self.save();
    }
    fn input_mode(&mut self, ui: &mut Ui, w: f32) {
        let granted = self.net.shared.input.load(Ordering::Relaxed);
        let waiting = self
            .tools
            .requested_at
            .is_some_and(|t| t.elapsed().as_secs() < 8);
        let title = if !granted {
            if waiting {
                "Жду ПК"
            } else {
                "Запрос ввода"
            }
        } else {
            match self.tools.mode {
                CursorMode::Ray => "Мышь • луч",
                CursorMode::Stick => "Мышь • стик",
                CursorMode::Paused => "Без мыши",
            }
        };
        if button(
            ui,
            title,
            granted && self.tools.mode != CursorMode::Paused,
            w,
        ) {
            if granted {
                self.tools.mode = match self.tools.mode {
                    CursorMode::Ray if !self.natural => CursorMode::Stick,
                    CursorMode::Ray | CursorMode::Stick => CursorMode::Paused,
                    CursorMode::Paused => CursorMode::Ray,
                };
                self.tools.move_mode = false;
                self.release();
            } else if self.manifest.as_ref().is_some_and(|s| s.input_prompt) && !waiting {
                self.stream.denied = false;
                self.net.send(Client::RequestInput);
                self.tools.requested_at = Some(std::time::Instant::now());
            }
        }
    }
    pub(super) fn dock(&mut self, ui: &mut Ui, head: Pose) {
        ui.spacing_mut().item_spacing = vec2(9., 10.);
        ui.horizontal(|ui| {
            if button(ui, "Меню", false, 109.) {
                self.open_tab(head, Page::Screens);
            }
            let locked = self.desks.locked(self.focus);
            if self.tools.move_mode {
                if button(ui, "Готово", true, 134.) {
                    self.tools.move_mode = false;
                    self.release();
                }
            } else if button(ui, &format!("Экран {}", self.focus + 1), false, 134.) {
                self.open_tab(head, Page::Move);
            }
            if self.can_play() {
                self.steam_button(ui, 129.);
            } else {
                ui.add_enabled_ui(!locked, |ui| {
                    ui.horizontal(|ui| {
                        if button(ui, "−", false, 60.) {
                            self.adjust(Vec3::ZERO, 1. / 1.1);
                        }
                        if button(ui, "+", false, 60.) {
                            self.adjust(Vec3::ZERO, 1.1);
                        }
                    });
                });
            }
            self.cast_button(ui);
            self.input_mode(ui, 159.);
            if button(ui, "Текст", false, 98.) {
                self.open_tab(head, Page::Keyboard);
            }
            self.xr_button(ui, 83.);
        });
        if let Some((id, h)) = self.hovered
            && let Some(p) = self.screens[id]
        {
            let action = match h {
                Handle::Move if self.grabbing.is_some() => "Перемещение",
                Handle::Move => "Потяните за полоску",
                _ if self.grabbing.is_some() => "Изменение размера",
                _ => "Потяните за угол",
            };
            let how = if self.natural {
                "щипком"
            } else {
                "курком"
            };
            let action = if self.grabbing.is_some() {
                action.to_string()
            } else {
                format!("{action} {how}")
            };
            ui.label(
                RichText::new(format!(
                    "{action}    •    Экран {}    •    {:.2} × {:.2} м    •    до экрана {:.2} м",
                    id + 1,
                    p.size.x,
                    p.size.y,
                    p.pose.position.distance(head.position)
                ))
                .color(TEAL)
                .size(18.),
            );
            return;
        }
        if let Some(id) = self.lock_hint {
            ui.label(
                RichText::new(format!(
                    "Экран {} закреплён. Откройте «Положение» и выберите «Открепить».",
                    id + 1
                ))
                .color(ORANGE)
                .size(18.),
            );
            return;
        }
        if self.stream.denied {
            ui.label(
                RichText::new(
                    "Запрос ввода отклонён на ПК. Просмотр и перемещение экранов доступны.",
                )
                .color(ORANGE)
                .size(18.),
            );
            return;
        }
        if self.stream.hud && !self.tools.move_mode {
            let i = self.focus;
            ui.label(RichText::new(format!("Экран {}     •     {} к/с     •     {:.1} Мбит/с     •     RTT {} мс     •     очередь {} мс     •     пропуски {}",i+1,self.fps[i],self.net.bitrate(i),self.net.shared.rtt.load(Ordering::Relaxed),self.stream.backlog[i],self.stream.drops[i])).color(SUB).size(18.));
            return;
        }
        let help = if self.practicing() && !self.tools.move_mode {
            "Тренировка без ПК    •    Для выхода откройте меню и нажмите «К поиску»."
        } else if self.tools.move_mode {
            if self.natural {
                "Зажмите экран щипком. Разведите руки с двумя щипками, чтобы увеличить его."
            } else {
                "Тяните экран курком. Стик меняет ширину и расстояние. Для выхода нажмите «Готово»."
            }
        } else if self.cast_running {
            "Фоновый режим включён. Нажмите «Фон», чтобы изменить звук или остановить показ."
        } else if !self.net.shared.input.load(Ordering::Relaxed) {
            "«Фон» открывает Quest Cast. Чтобы управлять ПК, запросите ввод."
        } else if self.natural {
            "Щипок — щелчок. Безымянный — перемещение. Большой + мизинец — меню."
        } else if self.tools.mode == CursorMode::Stick {
            "Стик двигает мышь, второй прокручивает. Курок — щелчок. B / Y — меню."
        } else if self.tools.mode == CursorMode::Paused {
            "Мышь приостановлена. Нажмите «Без мыши», чтобы вернуть управление."
        } else {
            "«Фон» открывает Quest Cast. Курок — щелчок. B / Y — меню."
        };
        ui.add(
            egui::Label::new(
                RichText::new(help)
                    .color(if self.net.shared.input.load(Ordering::Relaxed) {
                        SUB
                    } else {
                        ORANGE
                    })
                    .size(18.),
            )
            .truncate(),
        );
    }
    pub(super) fn move_page(&mut self, ui: &mut Ui, s: &Session, head: Pose) {
        self.choose_panel(ui, s);
        if let Some(p) = self.screens.get(self.focus).copied().flatten() {
            caption(
                ui,
                format!(
                    "Экран {}   •   ширина {:.2} м   •   высота {:.2} м   •   расстояние {:.2} м",
                    self.focus + 1,
                    p.size.x,
                    p.size.y,
                    p.pose.position.distance(head.position)
                ),
            );
        }
        let locked = self.desks.locked(self.focus);
        ui.horizontal(|ui| {
            if button(
                ui,
                if locked {
                    "Открепить"
                } else {
                    "Закрепить"
                },
                locked,
                168.,
            ) {
                self.toggle_lock();
            }
            for (redo, name) in [(false, "Отменить"), (true, "Повторить")] {
                ui.add_enabled_ui(self.desks.can_step(redo), |ui| {
                    if button(ui, name, false, 153.) {
                        self.history_step(redo);
                    }
                });
            }
            if button(ui, "Сбросить позиции", false, 235.) {
                self.reset_positions(head);
            }
            self.input_mode(ui, 159.);
        });
        ui.add_enabled_ui(!locked, |ui| {
            ui.horizontal(|ui| {
                for (curve, label) in [
                    (Curve::Flat, "Плоский"),
                    (Curve::Gentle, "Изгиб 36°"),
                    (Curve::Cinema, "Изгиб 66°"),
                ] {
                    let current = self.desks.curve(self.focus) == curve;
                    if button(ui, label, current, 168.) && !current {
                        self.checkpoint();
                        self.desks.set_curve(self.focus, curve);
                        self.rearrange();
                        self.save();
                    }
                }
                if button(ui, "В центр", false, 140.)
                    && let Some(mut p) = self.screens[self.focus]
                {
                    self.checkpoint();
                    let yaw = head.yaw();
                    p.pose = Pose {
                        position: head.position + yaw * Vec3::NEG_Z * self.settings.distance,
                        rotation: yaw,
                    };
                    self.screens[self.focus] = Some(p);
                    self.pin_layout();
                    self.save();
                }
                if button(ui, "Двигать", self.tools.move_mode, 170.) {
                    self.tools.move_mode = true;
                    self.close_menu();
                }
            });
            ui.horizontal(|ui| {
                for (name, delta, factor) in [
                    ("Уменьшить −", Vec3::ZERO, 1. / 1.1),
                    ("Увеличить +", Vec3::ZERO, 1.1),
                    ("Ближе", Vec3::Z * 0.15, 1.),
                    ("Дальше", -Vec3::Z * 0.15, 1.),
                ] {
                    if button(ui, name, false, 215.) {
                        self.adjust(delta, factor);
                    }
                }
            });
            ui.horizontal(|ui| {
                for (key, v) in [
                    ("Влево", -Vec3::X),
                    ("Вправо", Vec3::X),
                    ("Выше", Vec3::Y),
                    ("Ниже", -Vec3::Y),
                ] {
                    if button(ui, key, false, 215.) {
                        self.adjust(v * 0.1, 1.);
                    }
                }
            });
        });
        caption(
            ui,
            if locked {
                "Положение, размер и изгиб закреплены на этом столе. Мышь работает как обычно."
            } else if self.natural {
                "Зажмите полоску щипком и потяните. Тяните за угол или разведите руки для масштаба."
            } else {
                "Тяните курком за полоску или за угол. Захват и стик меняют размер и расстояние."
            },
        );
    }
}
