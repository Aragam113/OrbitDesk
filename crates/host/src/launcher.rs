//! Navigation owns no streams. Opening Cast, the mirror or USB tools never
//! changes the host listener or swaps an active desktop for a new server.
use super::*;

impl Page {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Home => "Главная",
            Self::Desk => "Рабочий стол",
            Self::Vr => "SteamVR",
            Self::Cast => "Quest Cast",
            Self::Mirror => "Вид из шлема",
            Self::Quality => "Качество",
            Self::Install => "Установка",
        }
    }

    pub(super) fn tint(self) -> Color {
        match self {
            Self::Vr => LILAC,
            Self::Cast => PEACH,
            _ => GREEN,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Pending {
    #[default]
    None,
    Apply,
    SteamOnly,
}

#[derive(PartialEq)]
struct Selection {
    sources: Vec<Source>,
    lan: Option<(std::net::Ipv4Addr, std::net::Ipv4Addr)>,
    prefs: Prefs,
    input: bool,
    vr_ready: bool,
}

impl Desk {
    pub(super) fn idle_listener(&self) -> bool {
        self.host.as_ref().is_some_and(|host| {
            let state = host.live.lock();
            !state.pcvr && matches!(state.phase, Phase::Starting | Phase::Listening)
        })
    }

    fn selection(&self) -> Selection {
        Selection {
            sources: self.selected.clone(),
            lan: self.interfaces.get(self.nic).map(|lan| (lan.ip, lan.mask)),
            prefs: self.prefs.clone(),
            input: self.input,
            vr_ready: self.vr_runtime.as_ref().is_ok_and(|r| r.ready().is_ok()),
        }
    }

    // Only invalidate the idle listener if the user actually edited its
    // snapshot. An incoming request in the same frame must never authorize
    // stale sources. The client must reconnect and confirm the new selection.
    fn apply_changes(&mut self, before: Selection) {
        if self.pending != Pending::None || self.overlay.as_ref().is_some_and(Overlay::running) {
            return;
        }
        let after = self.selection();
        if before == after {
            return;
        }
        let input = self.input;
        self.stop();
        self.input = input;
        self.pending = Pending::Apply;
    }

    pub(super) fn request_steam(&mut self) {
        if self.idle_listener() {
            self.stop();
            self.pending = Pending::SteamOnly;
        } else if let Err(e) = self.start_vr() {
            self.notice = format!("{e:#}");
        }
    }

    pub(super) fn apply_pending(&mut self, overlay: bool) {
        if self.pending == Pending::None || overlay || self.active() {
            return;
        }
        match self.pending {
            Pending::SteamOnly => self.request_steam(),
            Pending::Apply if !matches!(self.page, Page::Desk | Page::Quality | Page::Vr) => {
                let page = self.page;
                self.check_vr();
                self.begin();
                self.page = page;
            }
            _ => (),
        }
    }

    pub(super) fn stop_all(&mut self, ctx: &egui::Context) {
        self.receiver.stop(ctx);
        self.stop();
        self.stop_scrcpy();
        if let Some(o) = &self.overlay {
            o.shutdown();
        }
    }

    pub(super) fn route(&mut self, ctx: &egui::Context, route: Route) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        match route {
            Route::Focus => (),
            Route::Home => self.navigate(Page::Home),
            Route::Cast => self.navigate(Page::Cast),
            Route::Install => self.navigate(Page::Install),
            Route::Settings => self.navigate(Page::Desk),
            Route::Steam => self.navigate(Page::Vr),
        }
    }

    pub(super) fn phase(&self) -> Phase {
        self.host
            .as_ref()
            .map(|h| h.live.lock().phase.clone())
            .unwrap_or(Phase::Stopped)
    }

    pub(super) fn navigate(&mut self, page: Page) {
        let phase = self.phase();
        if matches!(phase, Phase::Verify(..) | Phase::Waiting(_))
            && !matches!(page, Page::Home | Page::Cast)
        {
            self.page = Page::Home;
            return;
        }
        self.page = page;
        if page == Page::Vr {
            self.check_vr();
        }
    }

    pub(super) fn nav(&mut self, ctx: &egui::Context, pairing: bool) {
        let compact = ctx.content_rect().height() < 710.;
        let small = ctx.content_rect().width() < 990.;
        let cast = self.receiver.status();
        let phase = self.phase();
        let gaming = self.in_pcvr();
        let connected = matches!(phase, Phase::Connected(_) | Phase::Reconnecting(..));
        let active = self.active()
            || self.pending != Pending::None
            || cast.active()
            || self.scrcpy.is_some()
            || self.overlay.as_ref().is_some_and(Overlay::running);
        egui::SidePanel::left("launcher")
            .exact_width(if small { 182. } else { 209. })
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(RAIL)
                    .inner_margin(egui::Margin::symmetric(if small { 12 } else { 15 }, 16)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = if compact { 4. } else { 7. };
                ui.add_space(if compact { 1. } else { 8. });
                ui.horizontal(|ui| {
                    ui.add_space(4.);
                    let (r, _) = ui.allocate_exact_size(vec2(33., 36.), egui::Sense::hover());
                    art::logo(ui.painter(), r.center(), 34.);
                    ui.label(RichText::new("OrbitDesk").strong().size(if small {
                        21.
                    } else {
                        23.
                    }));
                });
                ui.add_space(if compact { 8. } else { 19. });
                for page in [
                    Page::Home,
                    Page::Desk,
                    Page::Vr,
                    Page::Cast,
                    Page::Quality,
                    Page::Mirror,
                    Page::Install,
                ] {
                    if page == Page::Quality {
                        ui.add_space(if compact { 3. } else { 7. });
                        ui.separator();
                        ui.add_space(if compact { 3. } else { 7. });
                    }
                    let dot = match page {
                        Page::Home if pairing || matches!(phase, Phase::Reconnecting(..)) => {
                            Some(PEACH)
                        }
                        Page::Desk if connected && !gaming => Some(GREEN),
                        Page::Vr if connected && gaming => Some(LILAC),
                        Page::Cast if cast.active() => Some(PEACH),
                        Page::Mirror if self.image.is_some() || self.scrcpy.is_some() => {
                            Some(GREEN)
                        }
                        _ => None,
                    };
                    let selected = page == self.page;
                    let name = if page == Page::Home && pairing {
                        "Запрос Quest"
                    } else {
                        page.label()
                    };
                    let (r, button) = ui.allocate_exact_size(
                        vec2(ui.available_width(), if compact { 38. } else { 44. }),
                        egui::Sense::click(),
                    );
                    button.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            true,
                            selected,
                            name,
                        )
                    });
                    let button = button.on_hover_cursor(egui::CursorIcon::PointingHand);
                    let tint = page.tint();
                    let fg = if selected {
                        tint
                    } else if button.hovered() || button.has_focus() {
                        INK
                    } else {
                        SUB
                    };
                    let p = ui.painter();
                    if selected || button.hovered() || button.has_focus() {
                        p.rect_filled(
                            r,
                            10.,
                            if selected {
                                tint.gamma_multiply(0.125)
                            } else {
                                PANEL
                            },
                        );
                    }
                    if button.has_focus() {
                        p.rect_stroke(r, 10., Stroke::new(1_f32, tint), egui::StrokeKind::Inside);
                    }
                    art::icon(p, r.left_center() + vec2(23., 0.), page, fg, 21.);
                    p.text(
                        r.left_center() + vec2(44., 0.),
                        egui::Align2::LEFT_CENTER,
                        name,
                        egui::FontId::proportional(if small { 14.5 } else { 15.5 }),
                        fg,
                    );
                    if let Some(color) = dot {
                        p.circle_filled(r.right_center() - vec2(10., 0.), 3., color);
                    }
                    if button.clicked() {
                        self.navigate(page);
                    }
                }
                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space(4.);
                        label(ui, concat!("OrbitDesk  •  v", env!("CARGO_PKG_VERSION")));
                    });
                    ui.separator();
                    if ui
                        .add_enabled(
                            active,
                            egui::Button::new(RichText::new("Остановить всё").color(if active {
                                CORAL
                            } else {
                                SUB
                            }))
                            .fill(PANEL)
                            .corner_radius(8.)
                            .min_size(vec2(ui.available_width(), 33.)),
                        )
                        .on_hover_text("Отключить Quest, Cast, микрофон и локальные показы")
                        .clicked()
                    {
                        self.stop_all(ctx);
                    }
                    ui.horizontal(|ui| {
                        ui.add_space(4.);
                        ui.label(
                            RichText::new("Ctrl + Alt + End")
                                .monospace()
                                .size(13.)
                                .color(SUB),
                        );
                    });
                    if cast.active() {
                        ui.add_space(3.);
                        let caption = match cast.microphone {
                            Some(voice) => voice.short(),
                            None if cast.pc_audio => "Звук ПК в Quest",
                            None if cast.activity == Activity::Confirm => "Подтвердите в Quest",
                            None if cast.activity == Activity::Connecting => "Подключаем Cast…",
                            _ => "Сеанс Quest Cast",
                        };
                        if ui
                            .link(RichText::new(caption).size(13.).color(PEACH))
                            .clicked()
                        {
                            self.navigate(Page::Cast);
                        }
                    }
                    if (!compact || !cast.active())
                        && let Some(lan) = self.interfaces.get(self.nic)
                    {
                        ui.add_space(5.);
                        let ip = lan.ip.to_string();
                        if ui
                            .add(
                                egui::Button::new(RichText::new(&ip).size(15.).monospace())
                                    .frame(false),
                            )
                            .on_hover_text("Скопировать адрес ПК")
                            .clicked()
                        {
                            ctx.copy_text(ip);
                        }
                        ui.horizontal(|ui| {
                            ui.add_space(4.);
                            label(ui, "Адрес ПК");
                        });
                    }
                });
            });
    }

    pub(super) fn preferences(&mut self, ctx: &egui::Context, active: bool, overlay: bool) {
        let compact = ctx.content_rect().width() < 990.;
        let idle = active && self.idle_listener();
        let before = (idle && matches!(self.page, Page::Desk | Page::Quality | Page::Vr))
            .then(|| self.selection());
        let streaming = active && !idle;
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(BG)
                    .inner_margin(if compact { 18 } else { 26 }),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.heading(self.page.label());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if self.page == Page::Install {
                            label(ui, "Quest  •  USB");
                        } else if idle {
                            if ui.button("Остановить ожидание").clicked() {
                                self.stop();
                            }
                            ui.colored_label(GREEN, "ПК доступен");
                        } else if self.pending == Pending::Apply && !active {
                            if action(ui, "Применить", GREEN) {
                                self.check_vr();
                                self.begin();
                            }
                            label(ui, "Ожидание на паузе");
                        } else if active {
                            let text = if self.in_pcvr() {
                                "Завершить PCVR"
                            } else {
                                "Отключить Quest"
                            };
                            if action(ui, text, CORAL) {
                                self.stop();
                            }
                        } else if overlay {
                            ui.colored_label(GREEN, "OpenVR активен");
                        } else if self.page == Page::Vr {
                            ui.colored_label(LILAC, "OpenVR   /   PCVR");
                        } else if action(ui, "Подключить Quest", GREEN) {
                            self.check_vr();
                            self.begin();
                        }
                    });
                });
                ui.separator();
                if !self.notice.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        if ui.small_button("×").clicked() {
                            self.notice.clear();
                        }
                        ui.colored_label(PEACH, &self.notice);
                    });
                }
                egui::ScrollArea::vertical()
                    .id_salt(("preferences", self.page as u8))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if active
                            && matches!(self.page, Page::Desk | Page::Quality | Page::Mirror)
                            && matches!(self.phase(), Phase::Connected(_))
                            && !self.in_pcvr()
                        {
                            self.control_grant(ui);
                        }
                        match self.page {
                            Page::Desk => self.desk(ui, streaming),
                            Page::Quality => self.quality(ui, streaming),
                            Page::Mirror => self.mirror(ui),
                            Page::Vr => self.vr(ui, streaming),
                            Page::Install => self.install(ui),
                            Page::Home | Page::Cast => (),
                        }
                        ui.add_space(16.);
                    });
            });
        if let Some(before) = before {
            self.apply_changes(before);
        }
    }

    pub(super) fn control_grant(&mut self, ui: &mut Ui) {
        let Some(h) = &self.host else {
            return;
        };
        let requested = h.live.lock().input_requested;
        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(&mut self.input, "Мышь и клавиатура")
                .on_hover_text("Разрешить указателю Quest управлять Windows")
                .changed()
            {
                h.live.lock().input_requested = false;
                h.input.send_replace(self.input);
            }
            if requested && !self.input {
                ui.colored_label(PEACH, "Запрос из шлема");
                if ui.button("Отклонить").clicked() {
                    let mut live = h.live.lock();
                    live.input_requested = false;
                    live.declined = true;
                }
            } else if self.input {
                ui.colored_label(GREEN, "Управление с Quest включено");
            } else {
                label(ui, "Только просмотр");
            }
        });
    }

    fn install(&mut self, ui: &mut Ui) {
        let sharing = self.receiver.status().active()
            || matches!(
                self.phase(),
                Phase::Connected(..)
                    | Phase::Waiting(..)
                    | Phase::Verify(..)
                    | Phase::Reconnecting(..)
            );
        if sharing {
            ui.colored_label(
                PEACH,
                "Завершите активный сеанс перед обновлением OrbitDesk на шлеме.",
            );
        }
        let busy = self.usb.busy();
        label(
            ui,
            "Подключите один Quest кабелем и разрешите USB-отладку в шлеме.",
        );
        card(ui, |ui| {
            ui.horizontal(|ui| {
                title(ui, "OrbitDesk для Quest");
                label(ui, format!("v{}", crate::usb::VERSION));
                ui.colored_label(GREEN, "Один APK");
            });
            for (page, name, description) in [
                (
                    Page::Desk,
                    "ПК в шлеме",
                    "Рабочий стол Windows, XR и игры SteamVR.",
                ),
                (
                    Page::Cast,
                    "Quest Cast",
                    "В шлеме выберите «Фоновый режим» для игр Quest и Discord.",
                ),
            ] {
                ui.horizontal_wrapped(|ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(32., 34.), egui::Sense::hover());
                    art::icon(ui.painter(), r.center(), page, page.tint(), 25.);
                    ui.strong(name);
                    label(ui, description);
                });
            }
            ui.add_space(8.);
            if crate::usb::available() {
                ui.add_enabled_ui(!sharing && !busy, |ui| {
                    self.usb.button(ui, &self.runtime);
                });
                self.usb.status(ui);
            } else {
                label(
                    ui,
                    "Эта сборка для ПК не содержит проверенного пакета Quest.",
                );
            }
        });
        label(
            ui,
            "Откройте OrbitDesk в библиотеке Quest и выберите режим. Для работы по Wi-Fi кабель можно отключить.",
        );
    }
}
