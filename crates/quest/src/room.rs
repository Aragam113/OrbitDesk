use crate::net::{Network, Stage};
use orbit_wire::language::{Language, tr};
use orbit_wire::trf;
#[path = "align_panel.rs"]
mod align_panel;
#[path = "connection.rs"]
mod connection;
#[path = "edit.rs"]
mod edit;
#[path = "toolbar.rs"]
mod toolbar;
#[path = "training.rs"]
mod training;
pub use toolbar::DOCK_HEIGHT;
use toolbar::{CursorMode, InputTools};
#[cfg(all(test, windows))]
#[path = "gpu_tests.rs"]
mod gpu_tests;
#[cfg(test)]
#[path = "room_tests.rs"]
mod tests;
use egui::{Color32 as Color, RichText, Ui, pos2, vec2};
use glam::{Vec2, Vec3};
use orbit_space::{Handle, Layout, Plane, Pointer, Pose, Settings, desks::Desks};
use orbit_wire::{Client, Desktop, Input, Key, Point, Session};
use std::{path::PathBuf, sync::atomic::Ordering};

pub const UI_WIDTH: f32 = 960.;
pub const UI_HEIGHT: f32 = 620.;
const TEAL: Color = Color::from_rgb(112, 234, 203);
const ORANGE: Color = Color::from_rgb(255, 182, 117);
const SUB: Color = Color::from_rgb(169, 188, 213);
const PANEL: Color = Color::from_rgb(18, 27, 42);
const BUTTON: Color = Color::from_rgb(42, 59, 80);
const INK: Color = Color::from_rgb(245, 248, 255);

#[derive(Clone, Copy, Debug, Default)]
pub struct Hand {
    pub ray: Option<Pose>,
    pub trigger: f32,
    pub grip: f32,
    pub secondary: bool,
    pub toggle: bool,
    pub stick: Vec2,
    pub natural: bool,
    pub auxiliary: Vec2,
}
#[derive(Clone, Copy, Debug)]
pub struct Laser {
    pub from: Vec3,
    pub to: Vec3,
    pub uv: Vec2,
    pub target: Option<usize>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Offer,
    Screens,
    Move,
    Spaces,
    Keyboard,
    Preferences,
    Network,
}
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Saved {
    #[serde(default)]
    alignment: crate::alignment::Bank,
    settings: Settings,
    desks: Desks,
}
#[derive(Clone, Copy)]
pub struct FingerGuide {
    pub joints: [Vec3; 26],
    pub pinch: [f32; 4],
}
pub struct Room {
    pub net: Network,
    pub settings: Settings,
    pub alignment: crate::alignment::Alignment,
    align_plane: Option<Plane>,
    align_down: bool,
    desks: Desks,
    path: Option<PathBuf>,
    pub manifest: Option<Session>,
    pub screens: Vec<Option<Plane>>,
    pub menu: Option<Plane>,
    pub laser: Option<Laser>,
    pub casting: bool,
    pub hand: usize,
    pub buzz: bool,
    pub natural: bool,
    pub xr_enabled: bool,
    pub pcvr_live: bool,
    pub fingers: [Option<FingerGuide>; 2],
    restore_xr: bool,
    pub xr_available: bool,
    pub wide_supported: bool,
    pub ui_plane: Option<(Plane, bool)>,
    pub other_laser: Option<Laser>,
    pub(crate) stream: connection::StreamInfo,
    training: Option<training::Training>,
    tools: InputTools,
    pub egui: egui::Context,
    pub quit: bool,
    pub show_cast: bool,
    pub cast_running: bool,
    auto_select: bool,
    pub fps: [u16; 3],
    anchor: Option<Pose>,
    pub(crate) focus: usize,
    grabbing: Option<edit::Edit>,
    hovered: Option<(usize, Handle)>,
    lock_hint: Option<usize>,
    pointer: Pointer,
    ray: Option<Pose>,
    toggle: bool,
    ui_down: bool,
    cancel_ui: bool,
    guard: bool,
    paused: bool,
    tab: Page,
    shift: bool,
    ru: bool,
    ip: String,
    manual_address: bool,
    err: String,
    volume_dirty: bool,
}
fn button(ui: &mut Ui, text: &str, active: bool, width: f32) -> bool {
    // A VR trigger moves the ray as it is squeezed. The desktop click gesture
    // is cancelled after 6 points or 0.8 s, even within a large key. Commit
    // a discrete command exactly once on the rising edge at the press origin.
    // Sliders retain egui's normal drag semantics.
    let response = ui.add_sized(
        [width, 50.],
        egui::Button::new(RichText::new(text).size(21.).strong().color(if active {
            PANEL
        } else {
            INK
        }))
        .truncate()
        .corner_radius(10)
        .fill(if active { TEAL } else { BUTTON }),
    );
    let area = response.rect.intersect(ui.clip_rect());
    let pressed = ui.is_enabled()
        && ui.ctx().current_pass_index() == 0
        && ui.input(|input| {
            input.pointer.primary_pressed()
                && input
                    .pointer
                    .press_origin()
                    .is_some_and(|p| area.contains(p))
        });
    if pressed || response.is_pointer_button_down_on() {
        ui.painter().rect_stroke(
            response.rect,
            10.,
            egui::Stroke::new(3.0_f32, ORANGE),
            egui::StrokeKind::Inside,
        );
    } else if response.hovered() {
        ui.painter().rect_stroke(
            response.rect,
            10.,
            egui::Stroke::new(2.0_f32, TEAL),
            egui::StrokeKind::Inside,
        );
    }
    pressed
}
fn caption(ui: &mut Ui, text: impl Into<String>) {
    ui.label(RichText::new(text).size(19.).color(SUB));
}
fn title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(30.).strong());
}
fn shifted(k: char) -> char {
    "1234567890-=[];'\\,./@"
        .chars()
        .zip("!@#$%^&*()_+{}:\"|<>?~".chars())
        .find_map(|(plain, upper)| (plain == k).then_some(upper))
        .unwrap_or_else(|| k.to_uppercase().next().unwrap_or(k))
}
impl Room {
    pub fn new(rt: tokio::runtime::Handle, path: Option<PathBuf>) -> Self {
        if let Some(dir) = path.as_deref().and_then(std::path::Path::parent) {
            Language::load(dir).activate();
        }
        let Saved {
            mut settings,
            alignment,
            desks,
        } = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default();
        settings.sanitize();
        let preferred = usize::from(!settings.left_handed);
        let egui = egui::Context::default();
        egui.style_mut(|s| {
            s.spacing.item_spacing = vec2(12., 12.);
            s.spacing.interact_size.y = 42.;
            s.spacing.slider_width = 375.;
            s.visuals = egui::Visuals::dark();
            s.visuals.panel_fill = PANEL;
            s.visuals.override_text_color = Some(INK);
            s.visuals.selection.bg_fill = TEAL;
            s.visuals.selection.stroke = egui::Stroke::new(2.0_f32, TEAL);
            s.visuals.widgets.active.bg_fill = TEAL;
            s.visuals.widgets.inactive.bg_fill = BUTTON;
            s.visuals.widgets.hovered.bg_fill = Color::from_rgb(78, 116, 124);
            for (k, size) in [
                (egui::TextStyle::Button, 21.),
                (egui::TextStyle::Body, 21.),
                (egui::TextStyle::Small, 17.),
            ] {
                s.text_styles.insert(k, egui::FontId::proportional(size));
            }
        });
        Self {
            net: Network::new(rt),
            settings,
            alignment: crate::alignment::Alignment::load(alignment),
            align_plane: None,
            align_down: false,
            desks,
            path,
            manifest: None,
            screens: Vec::new(),
            menu: None,
            laser: None,
            casting: false,
            hand: preferred,
            buzz: false,
            natural: false,
            egui,
            quit: false,
            show_cast: false,
            cast_running: false,
            auto_select: true,
            fps: [0; 3],
            xr_enabled: false,
            pcvr_live: false,
            fingers: [None; 2],
            restore_xr: false,
            xr_available: false,
            wide_supported: false,
            ui_plane: None,
            other_laser: None,
            stream: Default::default(),
            training: None,
            tools: Default::default(),
            anchor: None,
            focus: 0,
            grabbing: None,
            pointer: Pointer::default(),
            ray: None,
            toggle: false,
            hovered: None,
            lock_hint: None,
            ui_down: false,
            cancel_ui: false,
            guard: true,
            paused: false,
            tab: Page::Screens,
            shift: false,
            ru: false,
            ip: String::new(),
            manual_address: false,
            err: String::new(),
            volume_dirty: false,
        }
    }
    fn save(&mut self) {
        self.desks.save_view(&self.settings, self.focus);
        if self.training.is_none()
            && let Some(path) = &self.path
            && let Ok(data) = serde_json::to_vec(&Saved {
                settings: self.settings.clone(),
                alignment: self.alignment.saved,
                desks: self.desks.clone(),
            })
        {
            if let Some(d) = path.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            // Write-once sibling and atomic replacement on the app's
            // private volume. A failed write keeps the last working view.
            let temp = path.with_extension("json.tmp");
            if std::fs::write(&temp, data)
                .and_then(|_| std::fs::rename(&temp, path))
                .is_err()
            {
                self.err = tr("Could not save settings", "Не удалось сохранить параметры").into()
            }
        }
        self.volume_dirty = false;
    }
    fn release(&mut self) {
        self.cancel_ui |= self.ui_down;
        self.tools.spare_scroll = None;
        self.tools.adjusting = false;
        self.hovered = None;
        if let Some(cmd) = self.pointer.release() {
            self.dispatch(cmd);
        }
        if self.grabbing.take().is_some() && self.volume_dirty {
            self.save();
        }
        self.laser = None;
        self.ray = None;
        self.guard = true;
    }
    pub fn paused(&mut self, paused: bool) {
        if self.paused != paused {
            self.paused = paused;
            if paused {
                self.cancel_alignment();
            }
            self.release();
            self.tools.armed = [false; 2];
            if paused && self.volume_dirty {
                self.save();
            }
            if self.manifest.is_some() {
                self.net.pause(paused);
            } else {
                self.net.shared.muted.store(paused, Ordering::Relaxed);
            }
        }
    }
    fn rearrange(&mut self) {
        if let (Some(head), Some(session)) = (self.anchor, &self.manifest)
            && !session.pcvr
        {
            let ratios = session
                .panels
                .iter()
                .map(|p| p.aspect())
                .collect::<Vec<_>>();
            self.screens = self
                .desks
                .arrange(head, &ratios, &self.settings, self.focus);
        }
    }
    pub fn recenter(&mut self, head: Pose) {
        self.cancel_alignment();
        self.alignment.reset_heading();
        self.anchor = Some(head);
        self.rearrange();
        self.release();
        if self.menu.is_some() {
            self.menu = Some(Plane::menu(head, self.manifest.is_some()));
        }
    }
    /// Returns true precisely when the set of decoders must change.
    pub fn sync(&mut self, head: Pose) -> bool {
        if self.anchor.is_none() {
            self.recenter(head);
            self.menu = Some(Plane::menu(head, false));
        }
        let live = {
            let phase = self.net.shared.phase.lock();
            match &*phase {
                Stage::Live(s) if self.manifest.as_ref() == Some(s) => return false,
                Stage::Live(s) => Some(s.clone()),
                _ if self.manifest.is_none() => return false,
                _ => None,
            }
        };
        if self.manifest.is_some() {
            self.save();
        }
        self.release();
        if live.is_none() {
            self.restore_after_training();
        }
        let preserve_anchor = self.manifest.is_some() && live.is_some();
        let was_game = self.manifest.as_ref().is_some_and(|s| s.pcvr);
        if live.as_ref().is_some_and(|s| s.pcvr) {
            self.restore_xr = self.xr_enabled;
        } else if was_game {
            self.xr_enabled = self.xr_available && self.restore_xr;
            self.restore_xr = false;
        }
        self.cancel_alignment();
        self.manifest = live;
        self.pcvr_live = false;
        self.alignment.reset_heading();
        self.ui_plane = None;
        self.screens.clear();
        self.casting = false;
        if let Some(session) = &self.manifest
            && !session.pcvr
        {
            self.focus =
                self.desks
                    .activate(self.desks.index(), &mut self.settings, session.panels.len());
        }
        self.fps = [0; 3];
        self.tab = Page::Screens;
        self.err.clear();
        // Keep the original local-space anchor when returning from a game.
        // Recentring in OpenXR updates it explicitly via recenter().
        if !preserve_anchor {
            self.anchor = Some(head);
        }
        self.toggle = was_game;
        self.rearrange();
        self.observe_training();
        self.menu = self.manifest.is_none().then(|| Plane::menu(head, false));
        self.tools = InputTools::default();
        self.stream = Default::default();
        if self.paused && self.manifest.is_some() {
            self.net.pause(true);
        }
        true
    }
    fn can_play(&self) -> bool {
        self.manifest
            .as_ref()
            .is_some_and(|s| !s.pcvr && s.mode_epoch.is_some())
    }
    fn steam_button(&mut self, ui: &mut Ui, width: f32) {
        if self.can_play() {
            let waiting = self.net.shared.switching.lock().is_some();
            if button(
                ui,
                if waiting {
                    tr("Starting…", "Запуск…")
                } else {
                    "SteamVR"
                },
                !waiting,
                width,
            ) && !waiting
            {
                self.release();
                self.net.switch(true);
            }
        }
    }
    fn close_menu(&mut self) {
        if self.tab == Page::Offer {
            self.tab = Page::Screens;
        }
        self.menu = None;
        self.release();
        // Keep a pending egui release if B/Y hid the menu mid-press. The guard
        // prevents this trigger press from clicking a desktop on the next frame.
        if self.volume_dirty {
            self.save();
        }
    }
    fn desktop_pointer(&mut self, ray: Pose, hand: Hand, dt: f32, armed: bool) {
        let target = self.pick(ray);
        if self.manipulate(ray, hand, dt, target, armed) {
            return;
        }
        let hit = target
            .filter(|t| t.handle.is_none())
            .map(|t| (t.panel, t.contact));
        let mut point = hit.map(|(i, h)| {
            self.laser = Some(Laser {
                from: ray.position,
                to: ray.position + ray.forward() * h.distance,
                uv: h.uv,
                target: Some(i),
            });
            Point::new(i as u8, h.uv.x, h.uv.y)
        });
        if self.grabbing.is_some()
            || self.tools.move_mode
            || self.tools.mode == CursorMode::Paused
            || self.guard
            || !self.net.shared.input.load(Ordering::Relaxed)
        {
            if let Some(cmd) = self.pointer.release() {
                self.dispatch(cmd);
            }
            return;
        }
        let mut scroll = hand.stick.y;
        if self.tools.mode == CursorMode::Stick && !hand.natural {
            let id = if self.pointer.held() {
                self.tools.stick_panel
            } else {
                hit.map_or(self.tools.stick_panel, |(i, _)| i)
            };
            let id = if self.screens.get(id).is_some_and(Option::is_some) {
                id
            } else {
                self.focus
            };
            self.tools.stick_panel = id;
            if let Some(plane) = self.screens[id] {
                let uv = self
                    .tools
                    .advance(hand.stick, plane.size.x / plane.size.y, dt);
                point = Some(Point::new(id as u8, uv.x, uv.y));
                self.laser = Some(Laser {
                    from: ray.position,
                    to: plane.point(uv),
                    uv,
                    target: Some(id),
                });
            }
            scroll = self.tools.scroll;
        } else if let Some((id, _)) = hit
            && let Some(raw) = point
            && let Some(spec) = self.manifest.as_ref().and_then(|s| s.panels.get(id))
        {
            let at = self.pointer.stabilize(
                raw,
                [spec.width, spec.height],
                hand.trigger > 0.68 || hand.secondary,
                hand.natural,
            );
            let uv = Vec2::new(at.x as f32, at.y as f32) / 65535.;
            if let Some(laser) = self.laser.as_mut() {
                laser.uv = uv;
                laser.to = self.screens[id].unwrap().point(uv);
            }
            point = Some(at);
            self.tools.position = uv;
            self.tools.stick_panel = id;
        }
        if point.is_some_and(|p| self.stream.issues[p.panel as usize].is_some()) {
            if let Some(cmd) = self.pointer.release() {
                self.dispatch(cmd);
            }
            if hand.trigger > 0.68 || hand.secondary {
                self.guard = true;
            }
            return;
        }
        if point.is_none() && !self.pointer.held() && (hand.trigger > 0.68 || hand.secondary) {
            self.guard = true;
            return;
        }
        let events = self
            .pointer
            .update(point, hand.trigger, hand.secondary, scroll, dt);
        if let Some((seq, p)) = events.motion {
            self.net.motion(seq, p)
        }
        for e in events.reliable {
            if matches!(e, Input::Button { down: true, .. }) {
                self.buzz = true;
            }
            self.dispatch(e);
        }
    }
    pub fn pcvr_step(&mut self, head: Pose, live: bool, seconds: f64) -> Option<egui::FullOutput> {
        self.pcvr_live = live;
        if !live {
            self.fingers = [None; 2];
        }
        self.buzz = false;
        self.laser = None;
        self.other_laser = None;
        self.xr_enabled = false;
        self.net
            .shared
            .volume
            .store((self.settings.volume * 100.) as u32, Ordering::Relaxed);
        if live {
            self.menu = None;
            self.ui_plane = None;
            if self.alignment.active && !self.paused {
                return Some(self.align_panel(head, seconds));
            }
            if self.align_plane.is_some() {
                self.cancel_alignment();
            }
            return None;
        }
        self.cancel_alignment();
        let plane = *self.menu.get_or_insert_with(|| Plane::menu(head, false));
        self.ui_plane = Some((plane, false));
        let mut raw = egui::RawInput {
            time: Some(seconds),
            focused: !self.paused,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(UI_WIDTH, UI_HEIGHT),
            )),
            ..Default::default()
        };
        raw.viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(1.5);
        let message = self.net.shared.notice.lock().clone();
        Some(self.egui.run(raw, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(PANEL).inner_margin(32))
                .show(ctx, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(62.);
                        ui.label(
                            RichText::new("OrbitDesk   /   SteamVR")
                                .size(31.)
                                .color(TEAL)
                                .strong(),
                        );
                        ui.add_space(24.);
                        ui.spinner();
                        ui.add_space(16.);
                        title(
                            ui,
                            if message.is_empty() {
                                tr("Waiting for a stereo frame", "Ожидание стереокадра")
                            } else {
                                message.as_str()
                            },
                        );
                        ui.add_space(26.);
                        caption(
                            ui,
                            tr(
                                "Put down Touch and open your palms.",
                                "Отложите Touch и раскройте ладони.",
                            ),
                        );
                        caption(
                            ui,
                            tr(
                                "Pinch index for trigger, middle for grip, ring for A/X or stick.",
                                "Указательный — курок, средний — хват, безымянный — A/X или стик.",
                            ),
                        );
                        caption(
                            ui,
                            tr(
                                "Pinch your left thumb and pinky for the SteamVR menu.",
                                "Левый мизинец с большим пальцем — меню SteamVR.",
                            ),
                        );
                        caption(
                            ui,
                            tr(
                                "Hold a right thumb and pinky pinch for 1 s to adjust hands.",
                                "Правый мизинец с большим пальцем на 1 с — подстройка рук.",
                            ),
                        );
                        if self
                            .manifest
                            .as_ref()
                            .is_some_and(|s| s.mode_epoch.is_some())
                        {
                            caption(
                                ui,
                                tr(
                                    "Hold the left Menu button for 1 s to return to your monitors.",
                                    "Удерживайте меню слева 1 с, чтобы вернуться к мониторам.",
                                ),
                            );
                        } else {
                            caption(
                                ui,
                                tr(
                                    "Hold the left Menu button for 1 s to exit.",
                                    "Для выхода удерживайте меню слева 1 с.",
                                ),
                            );
                        }
                    });
                });
        }))
    }
    pub fn step(
        &mut self,
        head: Pose,
        hands: [Hand; 2],
        dt: f32,
        seconds: f64,
    ) -> Option<egui::FullOutput> {
        self.observe_training();
        self.poll_connection();
        if self.can_play() && !self.paused && self.net.shared.offer.swap(false, Ordering::AcqRel) {
            self.release();
            self.menu = Some(Plane::menu(head, true));
            self.tab = Page::Offer;
        }
        self.buzz = false;
        self.laser = None;
        self.other_laser = None;
        self.net
            .shared
            .volume
            .store((self.settings.volume * 100.) as u32, Ordering::Relaxed);
        let allowed = self.net.shared.input.load(Ordering::Relaxed);
        if allowed != self.tools.allow_last {
            self.tools.allow_last = allowed;
            self.stream.denied = false;
            self.tools.requested_at = None;
            self.release();
        }
        self.hovered = None;
        let armed = self.tools.armed;
        let hand = self.pick_hand(hands);
        let menu_button = hands.iter().any(|h| h.toggle);
        if menu_button && !self.toggle && !self.paused {
            self.buzz = true;
            if self.menu.is_some() && self.manifest.is_some() {
                self.close_menu()
            } else {
                self.release();
                self.menu = Some(Plane::menu(head, self.manifest.is_some()));
            }
        }
        self.toggle = menu_button;
        self.cycle_panel(hand);
        if hand.trigger < 0.28 && hand.grip < 0.33 && !hand.secondary && !self.paused {
            self.lock_hint = None;
            self.guard = false;
        }
        self.ray = if self.paused {
            None
        } else {
            hand.ray
                .map(|r| self.ray.map_or(r, |prev| prev.damp(r, dt)))
        };
        if self.ray.is_none() {
            self.release();
        }
        let dock = self.menu.is_none();
        self.ui_plane = self.menu.or_else(|| self.dock_plane()).map(|p| (p, dock));
        if let Some((plane, _)) = self.ui_plane {
            let target = self
                .ray
                .and_then(|r| plane.hit(r).map(|h| (r, h)))
                .filter(|_| self.grabbing.is_none() && !self.pointer.held());
            self.draw_other_ray(hands[1 - self.hand], plane, dock);
            let cursor = target.map(|(r, h)| {
                self.laser = Some(Laser {
                    from: r.position,
                    to: plane.point(h.uv),
                    uv: h.uv,
                    target: None,
                });
                pos2(
                    h.uv.x * UI_WIDTH,
                    h.uv.y * if dock { DOCK_HEIGHT } else { UI_HEIGHT },
                )
            });
            let down = (!hand.natural && hand.secondary)
                || hand.trigger > if self.ui_down { 0.32 } else { 0.68 };
            if cursor.is_none() && down && (!dock || self.ui_down) {
                self.guard = true;
            }
            if dock && cursor.is_none() && !self.ui_down {
                if let Some(ray) = self.ray {
                    self.desktop_pointer(ray, hand, dt, armed[self.hand])
                }
            } else if cursor.is_some()
                && self.grabbing.is_none()
                && let Some(cmd) = self.pointer.release()
            {
                self.dispatch(cmd);
            }
            if self.laser.is_none()
                && let Some(ray) = self.ray
            {
                self.laser = Some(Laser {
                    from: ray.position,
                    to: ray.position + ray.forward() * 0.84,
                    uv: Vec2::splat(-1.),
                    target: None,
                });
            }
            let pressed = cursor.is_some() && !self.guard && !self.cancel_ui && down;
            let mut raw = egui::RawInput {
                time: Some(seconds),
                predicted_dt: dt.max(0.001),
                focused: !self.paused,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(UI_WIDTH, UI_HEIGHT),
                )),
                ..Default::default()
            };
            let root = raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
            root.native_pixels_per_point = Some(1.5);
            root.focused = Some(!self.paused);
            if let Some(p) = cursor {
                raw.events.push(egui::Event::PointerMoved(p));
            }
            let canceled =
                self.ui_down && (self.guard || self.paused || self.ray.is_none() || self.cancel_ui);
            self.cancel_ui = false;
            if canceled {
                raw.events
                    .push(egui::Event::PointerMoved(pos2(-100., -100.)));
            }
            if pressed != self.ui_down {
                raw.events.push(egui::Event::PointerButton {
                    pos: cursor.filter(|_| !canceled).unwrap_or(pos2(-100., -100.)),
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                });
                if pressed {
                    self.buzz = true
                }
                self.ui_down = pressed;
            }
            if cursor.is_none() {
                raw.events.push(egui::Event::PointerGone);
            }
            let ctx = self.egui.clone();
            Some(ctx.run(raw, |ctx| {
                egui::CentralPanel::default()
                    .frame(
                        egui::Frame::new()
                            .fill(PANEL)
                            .inner_margin(if dock { 13 } else { 28 }),
                    )
                    .show(ctx, |ui| {
                        if dock {
                            self.dock(ui, head)
                        } else {
                            self.interface(ui, head);
                        }
                    });
            }))
        } else {
            if let Some(ray) = self.ray {
                self.desktop_pointer(ray, hand, dt, armed[self.hand])
            }
            None
        }
    }
    pub fn refresh_language(&self) {
        if let Some(dir) = self.path.as_deref().and_then(std::path::Path::parent) {
            Language::load(dir).activate();
        }
    }

    fn language_choices(&mut self, ui: &mut Ui) {
        for (locale, label) in [(Language::English, "EN"), (Language::Russian, "RU")] {
            let selected = Language::current() == locale;
            if button(ui, label, selected, 70.) && !selected {
                if let Some(dir) = self.path.as_deref().and_then(std::path::Path::parent)
                    && locale.save(dir).is_err()
                {
                    self.err = tr("Could not save language", "Не удалось сохранить язык").into();
                    return;
                }
                locale.activate();
            }
        }
    }

    fn cast_button(&mut self, ui: &mut Ui) {
        if button(
            ui,
            if self.cast_running {
                tr("Cast • on", "Фон • вкл")
            } else {
                tr("Cast", "Фон")
            },
            self.cast_running,
            123.,
        ) {
            self.release();
            if self.manifest.as_ref().is_some_and(|s| !s.pcvr)
                && !self.practicing()
                && self.net.shared.cast_link.load(Ordering::Acquire)
            {
                self.net.send(Client::OpenCast);
            }
            self.show_cast = true;
        }
    }
    fn interface(&mut self, ui: &mut Ui, head: Pose) {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(38., 38.), egui::Sense::hover());
            ui.painter()
                .circle_stroke(r.center(), 14., egui::Stroke::new(4.0_f32, TEAL));
            ui.painter()
                .circle_filled(r.center() + vec2(10., -10.), 6., ORANGE);
            title(ui, "OrbitDesk");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.xr_button(ui, 96.);
                if self.manifest.is_some() {
                    if button(ui, tr("Screens", "К экранам"), true, 165.) {
                        self.close_menu();
                    }
                    if self.practicing() {
                        if button(ui, tr("Find PC", "К поиску"), false, 145.) {
                            self.net.discover(None);
                        }
                        ui.colored_label(ORANGE, tr("Offline", "Без ПК"));
                        return;
                    }
                    if self.tab != Page::Offer {
                        self.steam_button(ui, 132.);
                    }
                    let rtt = self.net.shared.rtt.load(Ordering::Relaxed);
                    let fps = self.fps[self.focus.min(2)];
                    caption(
                        ui,
                        if fps > 0 {
                            trf!(
                                "Network {rtt} ms  •  {fps} fps",
                                "Сеть {rtt} мс  •  {fps} к/с"
                            )
                        } else {
                            tr("Waiting for a frame", "Ожидание кадра").into()
                        },
                    );
                    if self.casting {
                        ui.colored_label(ORANGE, tr("Live", "В эфире"));
                    }
                } else {
                    if button(ui, tr("Exit", "Выйти"), false, 125.) {
                        self.quit = true;
                    }
                    self.cast_button(ui);
                    self.language_choices(ui);
                }
            });
        });
        ui.separator();
        let phase = self.net.shared.phase.lock().clone();
        match phase {
            Stage::Scanning => {
                title(ui, tr("Looking for PCs", "Поиск компьютеров"));
                caption(
                    ui,
                    tr(
                        "Finding OrbitDesk on your local network…",
                        "Ищу OrbitDesk в локальной сети…",
                    ),
                );
                if button(ui, tr("Practice offline", "Тренировка без ПК"), true, 310.)
                {
                    self.train();
                }
            }
            Stage::Dialing(ip) => {
                title(ui, tr("Connecting", "Подключение"));
                caption(
                    ui,
                    trf!(
                        "Checking the secure connection to {ip}",
                        "Проверяю защищённый канал с {ip}"
                    ),
                );
                self.cancel(ui);
            }
            Stage::Choose(peers) if !peers.is_empty() && !self.manual_address => {
                if self.auto_select && self.paused {
                    return;
                }
                if self.auto_select
                    && let [peer] = peers.as_slice()
                    && self.net.sole_candidate(peer)
                {
                    self.auto_select = false;
                    self.net.connect(peer.clone());
                    return;
                }
                self.auto_select = false;
                ui.vertical_centered(|ui| {
                    ui.add_space(if peers.len() == 1 { 58. } else { 6. });
                    title(
                        ui,
                        if peers.len() == 1 {
                            tr("PC found", "Компьютер найден")
                        } else {
                            tr("Choose a PC", "Выберите компьютер")
                        },
                    );
                    caption(
                        ui,
                        tr(
                            "Connect your PC and Quest to the same network. Select your PC.",
                            "ПК и Quest в одной сети. Нажмите на имя компьютера.",
                        ),
                    );
                    ui.add_space(12.);
                    for peer in peers.iter().take(4) {
                        if button(
                            ui,
                            &format!("{}   •   {}", peer.name, peer.ip),
                            peers.len() == 1,
                            570.,
                        ) {
                            self.err.clear();
                            self.net.connect(peer.clone());
                        }
                    }
                    ui.add_space(10.);
                    if button(ui, tr("Enter PC address", "Адрес ПК вручную"), false, 310.)
                    {
                        self.manual_address = true;
                    }
                    if button(ui, tr("Practice offline", "Тренировка без ПК"), false, 310.)
                    {
                        self.train();
                    }
                });
            }
            Stage::Choose(peers) => {
                ui.columns(2,|cols|{
                    let a=&mut cols[0];
                    title(a,tr("On your network", "В вашей сети"));
                    if peers.is_empty(){
                        let notice=self.net.shared.notice.lock().clone();
                        if notice.is_empty(){caption(a,tr("Open OrbitDesk on your computer. This list updates automatically. To connect manually, enter the PC address on the right.", "Откройте OrbitDesk на компьютере. Список обновится автоматически. Для ручного подключения введите адрес ПК справа."));}
                        else{a.colored_label(ORANGE,notice);}
                    }
                    let mut pick=None;
                    for p in peers.iter().take(4){
                        if button(a,&format!("{}   •   {}",p.name,p.ip),false,420.){pick=Some(p.clone())}
                    }
                    a.horizontal(|ui|{
                        if button(ui,tr("Refresh", "Обновить"),false,160.){self.auto_select=true;self.manual_address=false;self.err.clear();self.net.discover(None);}
                        if button(ui,tr("Practice offline", "Тренировка без ПК"),false,251.){self.train();}
                    });
                    if let Some(p)=pick{self.manual_address=false;self.net.connect(p);}
                    caption(a,if self.natural{tr("Pinch your thumb and index finger to press a button.", "Соедините большой и указательный пальцы, чтобы нажать кнопку.")}
                        else{tr("Press the trigger or A / X to select. Each press enters one character.", "Выбор в меню — курок или A / X. Одно нажатие вводит один символ.")});
                    let b=&mut cols[1];title(b,tr("PC address", "Адрес ПК"));
                    b.label(RichText::new(if self.ip.is_empty(){tr("Enter IP", "Введите IP")}else{&self.ip}).monospace().size(27.).color(TEAL));
                    for row in [["1","2","3"],["4","5","6"],["7","8","9"],[".","0",tr("Delete", "Стереть")]]{
                        b.horizontal(|ui|for k in row{
                            if button(ui,k,false,117.){
                                self.manual_address=true;self.err.clear();
                                if k==tr("Delete", "Стереть"){self.ip.pop();}else if self.ip.len()<15{self.ip.push_str(k)}
                            }
                        });
                    }
                    b.horizontal(|ui|{
                        if button(ui,"192.168.",false,180.){self.manual_address=true;self.ip="192.168.".into();self.err.clear();}
                        if button(ui,tr("Clear", "Очистить"),false,183.){self.ip.clear();self.err.clear();}
                    });
                    if button(b,tr("Find by address", "Найти по адресу"),true,375.){
                        if let Ok(ip)=self.ip.parse::<std::net::Ipv4Addr>() && (ip.is_private()||ip.is_link_local()){self.manual_address=false;self.net.discover(Some(ip));self.err.clear();}
                        else{self.err=tr("Check all four parts of the IP address", "Проверьте четыре числа в IP-адресе").into();}
                    }
                });
            }
            Stage::Confirm(code) => {
                let quick = self.net.shared.quick.load(Ordering::Acquire);
                ui.vertical_centered(|ui| {
                    ui.add_space(if quick { 65. } else { 28. });
                    if quick {
                        title(ui, tr("PC found", "ПК найден"));
                        if let Some(ip) = self.net.last_peer {
                            caption(ui, format!("OrbitDesk   •   {ip}"));
                        }
                        ui.add_space(14.);
                    } else {
                        title(
                            ui,
                            tr(
                                "Check the code in OrbitDesk on PC",
                                "Сверьте код с OrbitDesk на ПК",
                            ),
                        );
                        ui.label(RichText::new(code).monospace().size(76.).color(TEAL));
                    }
                    if self.net.shared.handoff.load(Ordering::Acquire) {
                        caption(
                            ui,
                            if quick {
                                tr(
                                    "Choose a mode. Approve sharing in OrbitDesk on your PC.",
                                    "Выберите режим. Подтвердите показ в окне OrbitDesk на ПК.",
                                )
                            } else {
                                tr(
                                    "If the codes match, choose a mode.",
                                    "Если код совпал, выберите режим.",
                                )
                            },
                        );
                        ui.add_space(12.);
                        ui.horizontal(|ui| {
                            ui.add_space(146.);
                            if button(ui, tr("Desktop", "Рабочий стол"), true, 302.) {
                                self.net.send(Client::Confirm);
                            }
                            if button(ui, "SteamVR", false, 302.) {
                                self.net.send(Client::ConfirmSteam);
                            }
                        });
                        ui.add_space(10.);
                        caption(
                            ui,
                            tr(
                                "Your PC will receive headset, controller and finger movements.",
                                "ПК получит движения шлема, контроллеров и пальцев.",
                            ),
                        );
                        caption(
                            ui,
                            tr(
                                "Go back by holding left Menu or a left pinky pinch for 1 s.",
                                "Назад — меню или большой палец с мизинцем слева, 1 с.",
                            ),
                        );
                    } else {
                        if self.net.shared.pcvr.load(Ordering::Acquire) {
                            caption(
                                ui,
                                tr(
                                    "SteamVR  •  Your PC receives headset, Touch and hand poses.",
                                    "SteamVR  •  ПК получит позы шлема, Touch и рук.",
                                ),
                            );
                        } else {
                            caption(
                                ui,
                                if quick {
                                    tr(
                                        "Allow sharing on your computer.",
                                        "Разрешите показ на компьютере.",
                                    )
                                } else {
                                    tr(
                                        "The numbers must match on both devices.",
                                        "Цифры должны совпадать на обоих устройствах.",
                                    )
                                },
                            );
                        }
                        if button(
                            ui,
                            if quick {
                                tr("Connect", "Подключиться")
                            } else {
                                tr("Codes match", "Цифры совпадают")
                            },
                            true,
                            310.,
                        ) {
                            self.net.send(Client::Confirm);
                        }
                    }
                    self.cancel(ui);
                });
            }
            Stage::Waiting => {
                title(
                    ui,
                    tr("Waiting for PC approval", "Ожидание подтверждения на ПК"),
                );
                caption(
                    ui,
                    tr(
                        "Allow sharing in the OrbitDesk window.",
                        "Разрешите показ в окне OrbitDesk.",
                    ),
                );
                self.cancel(ui);
            }
            Stage::Error(error) => {
                title(ui, tr("Session ended", "Сеанс завершён"));
                ui.add(egui::Label::new(RichText::new(error).color(ORANGE)).truncate());
                caption(
                    ui,
                    tr(
                        "If the PC is waiting, select “Reconnect”. Compare the codes if shown.",
                        "Если ПК ждёт шлем, нажмите «Повторить подключение». Если появится код, сверьте его.",
                    ),
                );
                if let Some(ip) = self.net.last_peer {
                    if button(ui, tr("Reconnect", "Повторить подключение"), true, 342.)
                    {
                        self.net.retry();
                    }
                    caption(
                        ui,
                        trf!(
                            "Last address this session    •    {ip}",
                            "Последний адрес в этом запуске    •    {ip}"
                        ),
                    );
                }
                ui.horizontal(|ui| {
                    if button(
                        ui,
                        tr("Back to discovery", "Вернуться к поиску"),
                        false,
                        260.,
                    ) {
                        self.net.discover(None);
                    }
                    if button(ui, tr("Practice offline", "Тренировка без ПК"), false, 260.)
                    {
                        self.train();
                    }
                });
            }
            Stage::Live(session) => {
                ui.horizontal(|ui| {
                    for (page, name, w) in [
                        (Page::Screens, tr("Screens", "Экраны"), 128.),
                        (Page::Move, tr("Position", "Положение"), 165.),
                        (Page::Spaces, tr("Spaces", "Столы"), 102.),
                        (Page::Keyboard, tr("Keyboard", "Клавиатура"), 168.),
                        (Page::Network, tr("Network", "Связь"), 112.),
                        (Page::Preferences, tr("Settings", "Параметры"), 158.),
                    ] {
                        if button(ui, name, self.tab == page, w) {
                            self.tab = page;
                        }
                    }
                });
                match self.tab {
                    Page::Offer => {
                        ui.vertical_centered(|ui| {
                            ui.add_space(36.);
                            title(ui, tr("Open SteamVR?", "Открыть SteamVR?"));
                            caption(
                                ui,
                                tr("Your PC requested a switch. Desktop streaming will pause.", "ПК запросил переход. Показ мониторов в шлеме будет приостановлен."),
                            );
                            caption(ui, tr("Your PC will receive headset, controller and finger movements.", "ПК получит движения шлема, контроллеров и пальцев."));
                            ui.add_space(14.);
                            self.steam_button(ui, 360.);
                            if button(ui, tr("Stay on desktop", "Остаться на рабочем столе"), false, 360.)
                            {
                                self.close_menu();
                            }
                            ui.add_space(8.);
                            caption(ui, tr("Go back by holding left Menu or a left pinky pinch for 1 s.", "Назад — меню или большой палец с мизинцем слева, 1 с."));
                        });
                    }
                    Page::Screens => self.layout(ui, &session, head),
                    Page::Move => self.move_page(ui, &session, head),
                    Page::Spaces => self.desktops(ui, &session, head),
                    Page::Keyboard => self.keys(ui),
                    Page::Preferences => self.preferences(ui, &session, head),
                    Page::Network => self.network_page(ui, &session),
                }
                let notice = self.net.shared.notice.lock().clone();
                if !notice.is_empty() {
                    ui.add(
                        egui::Label::new(RichText::new(notice).color(ORANGE).size(16.)).truncate(),
                    );
                }
            }
        }
        if !self.err.is_empty() {
            ui.colored_label(ORANGE, &self.err);
        }
    }
    fn cancel(&mut self, ui: &mut Ui) {
        if button(ui, tr("Cancel", "Отменить"), false, 185.) {
            self.auto_select = false;
            self.net.discover(None);
        }
    }
    fn choose_panel(&mut self, ui: &mut Ui, session: &Session) {
        ui.horizontal(|ui| {
            for (i, p) in session.panels.iter().enumerate() {
                let caption = if self.practicing() {
                    crate::board::Practice::names()[i].into()
                } else {
                    p.display_label()
                };
                let name = if self.desks.hidden(i) {
                    trf!(
                        "Restore • {}",
                        "Вернуть • {}",
                        caption.chars().take(10).collect::<String>()
                    )
                } else {
                    caption.chars().take(16).collect::<String>()
                };
                if button(ui, &format!("{}   {name}", i + 1), self.focus == i, 292.) {
                    self.panel_focus(i);
                }
            }
        });
    }
    fn layout(&mut self, ui: &mut Ui, session: &Session, head: Pose) {
        self.choose_panel(ui, session);
        ui.horizontal(|ui| {
            for (l, name) in [
                (Layout::Arc, tr("Arc", "Дуга")),
                (Layout::Studio, tr("Studio", "Студия")),
                (Layout::Focus, tr("Single screen", "Один экран")),
            ] {
                if button(ui, name, self.settings.layout == l, 143.) && self.settings.layout != l {
                    self.checkpoint();
                    self.settings.layout = l;
                    self.desks.save_view(&self.settings, self.focus);
                    self.desks.reset_positions();
                    self.rearrange();
                    self.volume_dirty = true;
                }
            }
            ui.add_enabled_ui(self.screens.iter().flatten().count() > 1, |ui| {
                if button(ui, tr("Hide", "Скрыть"), false, 134.) {
                    self.hide_selected();
                }
            });
            if button(ui, tr("Bring to front", "Вернуть перед собой"), false, 272.)
            {
                self.recenter(head);
            }
        });
        ui.add_space(6.);
        let shortcuts = if self.natural {
            [
                (
                    tr("Index", "Указательный"),
                    tr("Click and drag", "Щелчок и перетаскивание"),
                ),
                (
                    tr("Middle", "Средний"),
                    tr("Right mouse button", "Правая кнопка мыши"),
                ),
                (
                    tr("Other hand pinch", "Щипок второй рукой"),
                    tr("Move up or down to scroll", "Вверх и вниз для прокрутки"),
                ),
                (
                    tr("Ring finger", "Безымянный"),
                    tr("Move a screen", "Перемещение экрана"),
                ),
                (
                    tr("Grip + other hand", "Захват + вторая рука"),
                    tr("Width and distance", "Ширина и расстояние"),
                ),
                (
                    tr("Hold pinky pinch", "Зажмите мизинец"),
                    tr("Show or hide the menu", "Показать или скрыть меню"),
                ),
            ]
        } else {
            [
                (
                    tr("Trigger", "Курок"),
                    tr("Click and drag", "Щелчок и перетаскивание"),
                ),
                ("A  /  X", tr("Right mouse button", "Правая кнопка мыши")),
                (
                    tr("Stick", "Стик"),
                    tr("Move up or down to scroll", "Вверх и вниз для прокрутки"),
                ),
                (
                    tr("Stick sideways", "Стик в стороны"),
                    tr("Switch screens", "Переключение экранов"),
                ),
                (
                    tr("Grip + stick", "Захват + стик"),
                    tr("Width and distance", "Ширина и расстояние"),
                ),
                (
                    "B  /  Y",
                    tr("Show or hide the menu", "Показать или скрыть меню"),
                ),
            ]
        };
        for row in shortcuts.chunks(3) {
            ui.columns(3, |cells| {
                for (cell, &(key, action)) in cells.iter_mut().zip(row) {
                    egui::Frame::new()
                        .fill(Color::from_rgb(27, 41, 60))
                        .corner_radius(10.)
                        .inner_margin(13)
                        .show(cell, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 4.;
                            ui.label(RichText::new(key).size(20.).color(TEAL).strong());
                            caption(ui, action);
                        });
                }
            });
        }
        if self.practicing() {
            caption(
                ui,
                tr(
                    "Offline practice. Drag the handle below a screen or pull any corner.",
                    "Тренировка без ПК. Тяните за полоску под экраном или за любой из четырёх углов.",
                ),
            );
            return;
        }
        let p = &session.panels[self.focus];
        caption(
            ui,
            trf!(
                "Space {}   •   {} × {}   •   up to {} fps   •   H.264",
                "Стол {}   •   {} × {}   •   до {} к/с   •   H.264",
                self.desks.index() + 1,
                p.width,
                p.height,
                p.fps
            ),
        );
        if !self.net.shared.input.load(Ordering::Relaxed) {
            ui.colored_label(
                ORANGE,
                tr(
                    "View only. Allow input on your PC.",
                    "Просмотр без ввода. Разрешение выдаётся на компьютере.",
                ),
            );
        }
    }
    fn desktops(&mut self, ui: &mut Ui, session: &Session, head: Pose) {
        caption(
            ui,
            tr(
                "OrbitDesk spaces   •   independent positions, sizes and main screen",
                "Столы OrbitDesk   •   отдельные положения, размер и выбор главного экрана",
            ),
        );
        ui.horizontal(|ui| {
            for (i, name) in [
                tr("Space 1", "Стол 1"),
                tr("Space 2", "Стол 2"),
                tr("Space 3", "Стол 3"),
            ]
            .into_iter()
            .enumerate()
            {
                if button(ui, name, self.desks.index() == i, 170.) && self.desks.index() != i {
                    self.save();
                    self.focus = self
                        .desks
                        .activate(i, &mut self.settings, session.panels.len());
                    self.recenter(head);
                    self.save();
                }
            }
            if button(ui, tr("Reset positions", "Сбросить позиции"), false, 255.) {
                self.reset_positions(head);
            }
        });
        caption(
            ui,
            tr(
                "Layouts are saved on Quest. Change window order on your PC.",
                "Изменения запоминаются в шлеме. Порядок окон задаётся на ПК.",
            ),
        );
        if self.practicing() {
            caption(
                ui,
                tr(
                    "Your layout returns when you leave practice.",
                    "Рабочая раскладка вернётся после выхода из тренировки.",
                ),
            );
        } else if !session.desktops {
            caption(
                ui,
                tr(
                    "Add a monitor on your PC to use Windows desktops.",
                    "Для управления столами Windows добавьте монитор на ПК.",
                ),
            );
        } else if self.net.shared.input.load(Ordering::Relaxed) {
            caption(ui, tr("Windows virtual desktops", "Рабочие столы Windows"));

            ui.horizontal(|ui| {
                for (cmd, name) in [
                    (Desktop::Previous, tr("Left", "Влево")),
                    (Desktop::Next, tr("Right", "Вправо")),
                    (Desktop::Create, tr("New", "Создать")),
                    (Desktop::Overview, tr("Task view", "Обзор")),
                ] {
                    if button(ui, name, false, 176.) {
                        self.dispatch(Input::Desktop(cmd));
                    }
                }
            });
        } else {
            caption(
                ui,
                tr(
                    "Allow input to control Windows virtual desktops.",
                    "Управление рабочими столами Windows требует разрешения на ввод.",
                ),
            );
        }
    }
    fn keys(&mut self, ui: &mut Ui) {
        if !self.net.shared.input.load(Ordering::Relaxed) {
            caption(
                ui,
                tr(
                    "Allow remote control in OrbitDesk on your PC.",
                    "Разрешите управление в окне OrbitDesk на компьютере.",
                ),
            );
            return;
        }
        ui.spacing_mut().item_spacing.y = 9.;
        let alphabet = if self.ru {
            [
                "1234567890-=",
                "йцукенгшщзхъ",
                "фывапролджэё",
                "ячсмитьбю.,/",
            ]
        } else {
            [
                "1234567890-=",
                "qwertyuiop[]",
                "asdfghjkl;'\\",
                "zxcvbnm,./@",
            ]
        };
        for row in alphabet {
            ui.horizontal(|ui| {
                for k in row.chars() {
                    let t = if self.shift {
                        shifted(k).to_string()
                    } else {
                        k.to_string()
                    };
                    if button(ui, &t, false, 61.) {
                        self.dispatch(Input::Text(t));
                        self.shift = false;
                    }
                }
            });
        }
        ui.horizontal(|ui| {
            if button(
                ui,
                if self.ru { tr("RUS", "РУС") } else { "ENG" },
                false,
                80.,
            ) {
                self.ru = !self.ru;
            }
            if button(ui, "Shift", self.shift, 86.) {
                self.shift = !self.shift;
            }
            for (k, name, w) in [
                (Key::Escape, "Esc", 74.),
                (Key::Tab, "Tab", 74.),
                (Key::Space, tr("Space", "Пробел"), 190.),
                (Key::Backspace, tr("Delete", "Стереть"), 123.),
                (Key::Enter, tr("Enter", "Ввод"), 105.),
            ] {
                if button(ui, name, false, w) {
                    self.dispatch(Input::Key(k))
                }
            }
        });
        ui.horizontal(|ui| {
            for (key, name) in [
                (Key::Left, tr("Left", "Влево")),
                (Key::Up, tr("Up", "Вверх")),
                (Key::Down, tr("Down", "Вниз")),
                (Key::Right, tr("Right", "Вправо")),
                (Key::Delete, "Del"),
            ] {
                if button(ui, name, false, 124.) {
                    self.dispatch(Input::Key(key))
                }
            }
            caption(ui, tr("Shift once", "Shift один раз"));
        });
        if self.net.shared.panels_v2.load(Ordering::Relaxed) && !self.practicing() {
            use orbit_wire::EditKey::*;
            ui.horizontal(|ui| {
                caption(ui, tr("To PC", "На ПК"));
                for (key, name) in [
                    (SelectAll, "Ctrl+A"),
                    (Copy, "Ctrl+C"),
                    (Paste, "Ctrl+V"),
                    (Undo, "Ctrl+Z"),
                    (Redo, "Ctrl+Y"),
                    (Find, "Ctrl+F"),
                ] {
                    if button(ui, name, false, 124.) {
                        self.dispatch(Input::Edit(key));
                    }
                }
            });
        }
        if let Some(crate::board::Card::Typing { text, done }) = self.card(2) {
            let label = if done {
                tr("Input received", "Ввод принят")
            } else {
                tr("Practice", "Тренировка")
            };
            ui.add(
                egui::Label::new(RichText::new(format!("{label}    •    {text}")).color(TEAL))
                    .truncate(),
            );
        }
    }
    fn preferences(&mut self, ui: &mut Ui, s: &Session, head: Pose) {
        let before = self.settings.clone();
        let mut relayout = false;
        ui.horizontal(|ui| {
            relayout |= ui
                .add(
                    egui::Slider::new(&mut self.settings.distance, 1.15..=4.5)
                        .text(tr("Distance, m", "Расстояние, м")),
                )
                .changed();
            self.language_choices(ui);
        });
        relayout |= ui
            .add(
                egui::Slider::new(&mut self.settings.scale, 0.45..=1.8)
                    .text(tr("Scale", "Масштаб")),
            )
            .changed();
        relayout |= ui
            .add(
                egui::Slider::new(&mut self.settings.height, -0.75..=0.75)
                    .text(tr("Height, m", "Высота, м")),
            )
            .changed();
        if !self.ui_down {
            self.tools.adjusting = false;
        }
        if relayout {
            if !self.tools.adjusting {
                self.desks.checkpoint(&before, self.focus);
                self.tools.adjusting = true;
            }
            self.desks.save_view(&self.settings, self.focus);
            self.desks.reset_positions();
            self.rearrange();
            self.volume_dirty = true
        }
        self.volume_dirty |= ui
            .add(
                egui::Slider::new(&mut self.settings.volume, 0.0..=1.)
                    .text(tr("Volume", "Громкость")),
            )
            .changed();
        self.volume_dirty |= ui
            .add(
                egui::Slider::new(&mut self.settings.dim, 0.0..=1.)
                    .text(tr("Room dimming", "Затемнение комнаты")),
            )
            .changed();
        ui.horizontal(|ui| {
            if button(
                ui,
                tr("Finger outlines", "Контуры пальцев"),
                self.settings.vr_fingers,
                257.,
            ) {
                self.settings.vr_fingers = !self.settings.vr_fingers;
                self.volume_dirty = true;
            }
            if self.wide_supported {
                if button(ui, "Wide Motion", self.settings.vr_wide, 222.) {
                    self.settings.vr_wide = !self.settings.vr_wide;
                    self.volume_dirty = true;
                }
            } else {
                caption(
                    ui,
                    if self.settings.vr_fingers {
                        tr(
                            "Outlines only show on Quest",
                            "Контуры видны только в шлеме",
                        )
                    } else {
                        tr(
                            "SteamVR receives joint data",
                            "Суставы передаются в SteamVR",
                        )
                    },
                );
            }
            if button(
                ui,
                tr("Hands only", "Только руки"),
                self.settings.vr_hands_only,
                217.,
            ) {
                self.settings.vr_hands_only = !self.settings.vr_hands_only;
                self.volume_dirty = true;
            }
            self.cast_button(ui);
        });
        ui.horizontal(|ui| {
            if button(
                ui,
                if self.settings.left_handed {
                    tr("Left hand", "Левая рука")
                } else {
                    tr("Right hand", "Правая рука")
                },
                false,
                180.,
            ) {
                self.settings.left_handed = !self.settings.left_handed;
                self.hand = usize::from(!self.settings.left_handed);
                self.release();
                self.volume_dirty = true;
            }
            if s.mirror
                && button(
                    ui,
                    if self.casting {
                        tr("Stop mirroring", "Остановить трансляцию")
                    } else {
                        tr("Show on PC", "Показать на ПК")
                    },
                    self.casting,
                    280.,
                )
            {
                self.casting = !self.casting;
                self.net.send(Client::Mirror(self.casting));
            }
            if button(ui, tr("Recenter", "Сброс вида"), false, 175.) {
                self.checkpoint();
                self.settings = Settings::default();
                self.desks.save_view(&self.settings, self.focus);
                self.desks.reset_positions();
                self.recenter(head);
                self.volume_dirty = true;
            }
            if button(
                ui,
                if self.practicing() {
                    tr("Find PC", "К поиску")
                } else {
                    tr("Disconnect", "Отключить")
                },
                false,
                175.,
            ) {
                self.save();
                self.net.discover(None);
            }
        });
    }
}
