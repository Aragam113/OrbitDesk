//! The normal path never needs the driver, capture or networking preferences.
use super::*;
use orbit_wire::language::tr;
use orbit_wire::trf;

struct Overview {
    phase: Phase,
    gaming: bool,
    can_switch: bool,
    paused: bool,
    note: String,
    fps: u16,
    video: String,
    optical: u8,
    rtt: f32,
}
impl Desk {
    fn overview(&self) -> Overview {
        let mut v = Overview {
            phase: Phase::Stopped,
            gaming: false,
            can_switch: self.vr_runtime.as_ref().is_ok_and(|r| r.ready().is_ok()),
            paused: false,
            note: String::new(),
            fps: 0,
            video: String::new(),
            optical: 0,
            rtt: 0.,
        };
        if let Some(h) = &self.host {
            let s = h.live.lock();
            v.phase = s.phase.clone();
            v.gaming = s.pcvr && s.phase != Phase::Stopped;
            if matches!(
                s.phase,
                Phase::Connected(_) | Phase::Verify(..) | Phase::Waiting(_)
            ) {
                v.can_switch = s.allow_game && s.game_available;
            }
            v.paused = s.paused;
            v.note = s.note.clone();
            v.rtt = s.rtt_ms;
            if let Some(m) = s.meters.first() {
                let m = m.lock();
                v.optical = m.optical;
                if v.gaming && !v.paused && m.received_kbps > 0 {
                    v.video = trf!(
                        "{}   •   received {:.1} Mbps   •   target {} Mbps   •   hands tracked {}",
                        "{}   •   приём {:.1} Мбит/с   •   цель {} Мбит/с   •   рук в кадре {}",
                        m.encoder,
                        m.received_kbps as f32 / 1000.,
                        m.kbps / 1000,
                        m.optical
                    );
                }
                v.fps = if m.decoder_fps > 0 {
                    m.decoder_fps
                } else {
                    m.sent_fps
                };
            }
        }
        v
    }

    fn choose_mode(&mut self, game: bool) {
        if let Some(host) = self.host.as_ref() {
            let mut s = host.live.lock();
            if matches!(s.phase, Phase::Connected(_))
                && s.game_available
                && s.allow_game
                && s.pcvr != game
            {
                s.requested_mode = Some(game);
                self.notice = if game {
                    tr(
                        "Confirm the switch to SteamVR in your headset",
                        "Подтвердите переход в SteamVR в шлеме",
                    )
                    .into()
                } else {
                    tr("Restoring monitors…", "Возвращаю мониторы…").into()
                };
            }
        }
    }

    fn approve_connection(&mut self, ui: &mut Ui, ip: std::net::Ipv4Addr, code: &str) {
        let Some(h) = &self.host else {
            return;
        };
        let mut s = h.live.lock();
        if s.phase != Phase::Verify(ip, code.to_owned()) {
            return;
        }
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(if s.quick {
                    tr("Connect Quest?", "Подключить Quest?")
                } else {
                    tr("Check the code on Quest", "Сверьте код в Quest")
                })
                .size(30.)
                .strong(),
            );
            label(
                ui,
                trf!("Connection request from {ip}", "Запрос подключения от {ip}"),
            );
            if s.quick {
                label(
                    ui,
                    tr(
                        "Only allow sharing if you started this connection on your headset.",
                        "Разрешайте показ только по своему запросу из шлема.",
                    ),
                );
            } else {
                ui.label(RichText::new(code).monospace().size(57.).color(GREEN));
            }
        });
        ui.add_space(12.);
        card(ui, |ui| {
            if !s.pcvr {
                source_summary(ui, &self.selected);
                if ui
                    .checkbox(
                        &mut self.input,
                        tr("Allow mouse and keyboard", "Разрешить мышь и клавиатуру"),
                    )
                    .changed()
                {
                    h.input.send_replace(self.input);
                }
            }
            if s.game_available {
                ui.checkbox(
                    &mut s.allow_game,
                    tr(
                        "Allow switching to SteamVR",
                        "Разрешить переключение в SteamVR",
                    ),
                );
            }
            if s.pcvr || s.allow_game {
                label(
                    ui,
                    tr(
                        "In SteamVR the PC receives headset, controller and hand joint movements.",
                        "В SteamVR ПК получит движения шлема, контроллеров и суставов рук.",
                    ),
                );
            }
        });
        ui.add_space(12.);
        ui.horizontal(|ui| {
            ui.add_space((ui.available_width() * 0.5 - 190.).max(0.));
            if s.approval.is_none() {
                ui.spinner();
                return;
            }
            let approve = ui
                .add_sized(
                    [220., 46.],
                    egui::Button::new(
                        RichText::new(if s.quick {
                            tr("Allow sharing", "Разрешить показ")
                        } else {
                            tr("Codes match", "Код совпадает")
                        })
                        .strong()
                        .color(BG)
                        .size(17.),
                    )
                    .fill(GREEN)
                    .corner_radius(10),
                )
                .clicked();
            let reject = ui
                .add_sized(
                    [144., 46.],
                    egui::Button::new(tr("Decline", "Отклонить")).corner_radius(10),
                )
                .clicked();
            if (approve || reject)
                && let Some(tx) = s.approval.take()
            {
                if reject {
                    self.input = false;
                    h.input.send_replace(false);
                }
                let _ = tx.send(approve);
            }
        });
    }

    pub(super) fn home(&mut self, ctx: &egui::Context, overlay: bool) {
        let v = self.overview();
        let connected = matches!(v.phase, Phase::Connected(_));
        let pairing = matches!(v.phase, Phase::Verify(..) | Phase::Waiting(_));
        let compact = ctx.content_rect().height() < 710. || ctx.content_rect().width() < 990.;
        let cast = self.receiver.status();
        let cast_first = cast.active() && !connected && !matches!(v.phase, Phase::Reconnecting(..));
        let spacing = if compact { 18 } else { 28 };
        egui::CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(spacing)).show(ctx,|ui|{
            ui.horizontal(|ui|{
                ui.heading(if pairing {tr("Quest connection", "Подключение Quest")} else {tr("Home", "Главная")});
                ui.with_layout(Layout::right_to_left(Align::Center),|ui|{
                    if !matches!(v.phase, Phase::Stopped | Phase::Verify(..)) {
                        let text = if connected || pairing {tr("Disconnect Quest", "Отключить Quest")} else {tr("Stop listening", "Остановить ожидание")};
                        if ui.add(egui::Button::new(RichText::new(text).color(if connected {CORAL} else {SUB})).fill(PANEL).corner_radius(9)).clicked() {self.stop();}
                    } else if !pairing && !overlay && cast_first && ui.button(tr("Connect Quest", "Подключить Quest")).clicked() {
                        self.check_vr();
                        self.begin();
                    }
                });
            });
            ui.add_space(if compact {1.} else {6.});
            egui::ScrollArea::vertical().id_salt(("home",connected,pairing)).auto_shrink([false,false]).show(ui,|ui|{
                match &v.phase {
                    Phase::Verify(ip,code)=>{self.approve_connection(ui,*ip,code);return;},
                    Phase::Waiting(ip)=>{
                        ui.vertical_centered(|ui|{ui.add_space(60.); ui.spinner(); title(ui,tr("Confirm on Quest", "Подтвердите подключение в Quest"));label(ui,ip.to_string());});
                        return;
                    }
                    _=>()
                }
                let (r,_) = ui.allocate_exact_size(vec2(ui.available_width(),if compact {188.} else {232.}),egui::Sense::hover());
                let (tint, status, head, detail) = match &v.phase {
                    _ if cast_first => (
                        PEACH,
                        if matches!(cast.activity,Activity::Connecting|Activity::Confirm) {tr("CONNECTING CAST", "ПОДКЛЮЧЕНИЕ CAST")} else {"QUEST CAST"},
                        match cast.activity {
                            Activity::Game=>tr("Cast game", "Показ игры"),
                            Activity::Audio if cast.microphone.is_some() => tr("Audio and mic", "Звук и микрофон"),
                            Activity::Audio => tr("PC audio", "Звук компьютера"),
                            Activity::Confirm => tr("Confirm on Quest", "Подтвердите в Quest"),
                            _ => tr("Connecting Quest", "Подключаем Quest"),
                        },
                        match cast.microphone {
                            Some(voice) => voice.description().0.to_owned(),
                            None if cast.activity==Activity::Confirm => tr("Select “Start in background” on Quest.", "Нажмите «Запустить фон» в шлеме.").to_owned(),
                            None => format!("Quest   •   {}",cast.ip.map(|ip|ip.to_string()).unwrap_or_default()),
                        }),
                    Phase::Starting=>(GREEN,tr("LOCAL NETWORK", "ЛОКАЛЬНАЯ СЕТЬ"),tr("Getting ready", "Подготовка связи"),tr("Checking the PC connection…", "Проверяем подключение ПК…").to_owned()),
                    Phase::Listening=>(GREEN,tr("PC READY", "ПК ГОТОВ"),tr("Open OrbitDesk", "Откройте OrbitDesk"),tr("Select “PC in headset” on Quest. Approve sharing here.", "Откройте «ПК в шлеме» на Quest. Подтвердите показ здесь.").into()),
                    Phase::Reconnecting(_,until)=>(PEACH,tr("CONNECTION LOST", "СВЯЗЬ ПРЕРВАНА"),tr("Return to Quest", "Вернитесь в Quest"),trf!("Reconnect in the headset. {} s left.", "Повторите подключение в шлеме. Осталось {} с.",until.saturating_duration_since(Instant::now()).as_secs()+1)),
                    Phase::Connected(_) if v.paused=>(PEACH,tr("PAUSED", "ПАУЗА"),tr("Put on your headset", "Наденьте шлем"),tr("Sharing will resume when you return to OrbitDesk.", "Показ возобновится при возврате в OrbitDesk.").into()),
                    Phase::Connected(ip)=>(if v.gaming{LILAC}else{GREEN},tr("QUEST CONNECTED", "QUEST ПОДКЛЮЧЁН"),if v.gaming{"SteamVR"}else{tr("Desktop", "Рабочий стол")},trf!("{}   •   {} fps   •   {:.0} ms", "{}   •   {} кадр/с   •   {:.0} мс",ip,v.fps,v.rtt)),
                    _ if overlay=>(LILAC,"OPENVR",tr("SteamVR dashboard", "Вкладка SteamVR"),tr("The OrbitDesk panel is available inside SteamVR.", "Панель OrbitDesk доступна внутри SteamVR.").into()),
                    _=>(GREEN,tr("NO SESSION", "НЕТ СЕАНСА"),tr("Connect Quest", "Подключить Quest"),tr("Connect your PC and headset to the same network.", "Подключите ПК и шлем к одной локальной сети.").into())
                };
                art::hero(ui.painter(),r,tint);
                let mut left = r.shrink(if compact {18.}else{27.});
                left.max.x = r.right() - (r.width()*0.36).min(r.height()*1.7);
                let ui_hero = &mut ui.new_child(egui::UiBuilder::new().id_salt("intro").max_rect(left).layout(Layout::top_down(Align::LEFT)));
                ui_hero.spacing_mut().item_spacing.y=if compact {5.}else{8.};
                ui_hero.horizontal(|ui|{
                    let (dot,_) = ui.allocate_exact_size(vec2(12.,16.),egui::Sense::hover());
                    ui.painter().circle_filled(dot.center(),6.,tint.gamma_multiply(0.18));
                    ui.painter().circle_filled(dot.center(),3.,tint);
                    ui.label(RichText::new(status).size(12.).strong().color(tint).extra_letter_spacing(1.));
                });
                ui_hero.label(RichText::new(head).strong().size(if compact{27.}else{34.}));
                ui_hero.label(RichText::new(detail).color(SUB).size(if compact {15.}else{16.}));
                ui_hero.add_space(if compact {4.}else{12.});
                if cast_first {
                    if action(ui_hero,tr("Open Cast", "Открыть Cast"),PEACH){self.navigate(Page::Cast);}
                } else if connected && v.can_switch {
                    if action(ui_hero,if v.gaming {tr("Back to screens", "Вернуться к экранам")} else {tr("Switch to SteamVR", "Перейти в SteamVR")},if v.gaming {GREEN} else {LILAC}) {
                        self.choose_mode(!v.gaming);
                    }
                } else if connected || overlay {
                    if action(ui_hero,tr("Settings", "Настройки"),tint) {self.navigate(if v.gaming || overlay {Page::Vr} else {Page::Desk});}
                } else if matches!(v.phase,Phase::Stopped) {
                    if action(ui_hero,tr("Start connection", "Начать подключение"),GREEN) {self.check_vr();self.begin();}
                } else if let Some(lan) = self.interfaces.get(self.nic) {
                    let ip=lan.ip.to_string();
                    ui_hero.horizontal(|ui|{
                        ui.label(RichText::new(&ip).size(18.).color(tint).monospace());
                        if ui.button(tr("Copy", "Скопировать")).clicked(){ui.ctx().copy_text(ip.clone());}
                    });
                }
                ui.add_space(if compact {0.}else{6.});
                let resolution=self.selected.first().map(|src|{
                    let p=self.prefs.panel(src,0);
                    trf!("{} × {}  •  {} fps", "{} × {}  •  {} к/с",p.width,p.height,p.fps)
                }).unwrap_or_else(||tr("Select screen", "Выбрать экран").into());
                let desk_detail = if v.gaming && connected && v.can_switch {tr("View screens", "К мониторам")}else{&resolution};
                let vr_detail = if connected && !v.gaming && v.can_switch {tr("Enter VR", "Перейти в VR")}else if v.gaming && connected {tr("Video and gestures", "Видео и жесты")}else if v.can_switch {tr("Driver ready", "Драйвер готов")}else{tr("Check driver", "Проверить драйвер")};
                let cast_detail = match cast.activity {
                    Activity::Idle => tr("Quest games and audio", "Игры Quest и звук"),
                    Activity::Audio => tr("Background audio", "Звук в фоне"),
                    Activity::Game => tr("Casting game", "Игра в эфире"),
                    Activity::Connecting => tr("Connecting…", "Подключение…"),
                    Activity::Confirm => tr("Awaiting reply", "Ожидает ответа"),
                };
                ui.columns(3,|cols|{
                    if tile(&mut cols[0],Page::Desk,desk_detail,connected&&!v.gaming,compact) {
                        if connected && v.gaming && v.can_switch {self.choose_mode(false);} else {self.navigate(Page::Desk);}
                    }
                    if tile(&mut cols[1],Page::Vr,vr_detail,connected&&v.gaming,compact) {
                        if connected && !v.gaming && v.can_switch {self.choose_mode(true);}else{self.navigate(Page::Vr);}
                    }
                    if tile(&mut cols[2],Page::Cast,cast_detail,cast.active(),compact){self.navigate(Page::Cast);}
                });
                if !self.notice.is_empty() || !v.note.is_empty() {
                    if !self.notice.is_empty() {ui.colored_label(PEACH,&self.notice);}
                    if !v.note.is_empty() && self.notice!=v.note {ui.colored_label(PEACH,&v.note);}
                }
                if !v.video.is_empty(){ui.label(RichText::new(&v.video).color(GREEN).size(14.));}
                if cast.active() {self.receiver.audio_panel(ui);}
                if !v.gaming && !overlay && !cast_first {
                    card(ui,|ui|{
                        ui.horizontal(|ui|{
                            title(ui,tr("Screens in headset", "Экраны в шлеме"));
                            ui.with_layout(Layout::right_to_left(Align::Center),|ui|{
                                if ui.link(if connected {tr("Statistics", "Статистика")} else {tr("Edit", "Изменить")}).clicked(){self.navigate(Page::Desk);}
                            });
                        });
                        source_summary(ui,&self.selected);
                        if connected {
                            self.control_grant(ui);
                        }else{
                            label(ui,tr("Screen and audio sharing start after approval in the headset and on the PC.", "Экран и звук передаются после подтверждения в шлеме и на ПК."));
                        }
                    });
                }
                if v.gaming && connected && !v.paused {
                    self.finger_status(ui,true);
                } else if v.phase==Phase::Stopped && !overlay && !cast_first {
                    self.finger_status(ui,false);
                }
                if v.gaming && connected {
                    let hint=if v.optical>0{tr("Pinch thumb and pinky on the left for the menu, or hold on the right for 1 s to adjust hands.", "Щипок большим пальцем и мизинцем слева открывает меню, справа на 1 с — подстройку рук.")}
                        else if v.can_switch {tr("Press the left Menu button for SteamVR. Hold it for 1 s to return to your monitors.", "Нажмите меню слева для панели SteamVR. Удерживайте 1 с для возврата к мониторам.")}
                        else {tr("Hold the left Menu button for 1 s to exit.", "Удерживайте кнопку меню слева 1 с для выхода.")};
                    label(ui,hint);
                } else if !cast_first && connected && v.can_switch {
                    label(ui,tr("Select SteamVR below a monitor. Hold the left Menu button for 1 s to return.", "В шлеме нажмите SteamVR под монитором. Для возврата удерживайте меню слева 1 с."));
                } else if cast_first {
                    label(ui,tr("Cast stays active when you switch tabs or minimize the window.", "Cast продолжает работать при смене вкладки и сворачивании окна."));
                }
                ui.add_space(8.);
            });
        });
    }
}

fn source_summary(ui: &mut Ui, sources: &[Source]) {
    let list = sources
        .iter()
        .map(|s| s.label.as_str())
        .collect::<Vec<_>>()
        .join("   •   ");
    if list.is_empty() {
        ui.colored_label(
            PEACH,
            tr(
                "Choose a monitor or window in settings.",
                "Выберите монитор или окно в настройках.",
            ),
        );
    } else {
        ui.add(egui::Label::new(RichText::new(&list).size(16.).strong()).truncate())
            .on_hover_text(list);
    }
}

fn tile(ui: &mut Ui, page: Page, detail: &str, selected: bool, compact: bool) -> bool {
    let (r, button) = ui.allocate_exact_size(
        vec2(ui.available_width(), if compact { 110. } else { 138. }),
        egui::Sense::click(),
    );
    button.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, page.label()));
    let accent = page.tint();
    let hot = button.hovered() || button.has_focus();
    let p = ui.painter();
    p.rect_filled(r, 14., PANEL);
    if selected || hot {
        p.rect_filled(
            r,
            14.,
            accent.gamma_multiply(if hot { 0.09 } else { 0.055 }),
        );
    }
    p.rect_stroke(
        r,
        14.,
        Stroke::new(1_f32, if selected || hot { accent } else { EDGE }),
        egui::StrokeKind::Inside,
    );
    let at = r.left_top()
        + vec2(
            if compact { 14. } else { 19. },
            if compact { 13. } else { 17. },
        );
    let size = if compact { 32. } else { 38. };
    let icon = Rect::from_min_size(at, vec2(size, size));
    p.rect_filled(icon, 10., accent.gamma_multiply(0.115));
    art::icon(
        p,
        icon.center(),
        page,
        accent,
        if compact { 21. } else { 25. },
    );
    let corner = pos2(r.right() - if compact { 19. } else { 24. }, icon.center().y);
    if selected {
        p.circle_filled(corner, 7., accent.gamma_multiply(0.17));
        p.circle_filled(corner, 3.8, accent);
    } else {
        let stroke = Stroke::new(1.7_f32, if hot { accent } else { SUB });
        p.add(egui::Shape::line(
            vec![
                corner + vec2(-7., -5.),
                corner + vec2(4., -5.),
                corner + vec2(4., 6.),
            ],
            stroke,
        ));
        p.line_segment([corner + vec2(-6., 5.), corner + vec2(4., -5.)], stroke);
    }
    let base = r.bottom() - if compact { 13. } else { 17. };
    p.text(
        pos2(at.x, base - if compact { 20. } else { 24. }),
        egui::Align2::LEFT_BOTTOM,
        page.label(),
        egui::FontId::proportional(if compact { 18. } else { 20. }),
        INK,
    );
    p.text(
        pos2(at.x, base),
        egui::Align2::LEFT_BOTTOM,
        detail,
        egui::FontId::proportional(if compact { 13. } else { 14. }),
        if selected || hot { accent } else { SUB },
    );
    button
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}
