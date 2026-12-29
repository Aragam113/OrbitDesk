use super::theme::{BG, CORAL as SALMON, EDGE, GREEN, INK, PANEL as SURFACE, SUB};
use super::{Arc, Candidate, Duration, Instant, Phase, Stats, Stream};
use egui::{self, Align, Color32 as Color, Frame, Layout, RichText, Stroke, Ui, vec2};
use orbit_wire::language::tr;
use orbit_wire::trf;
use std::{net::Ipv4Addr, sync::atomic::Ordering};
use tokio::{runtime::Handle, task::JoinHandle};

/// Session state for the launcher. Pairing details stay in the receiver tab.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Activity {
    #[default]
    Idle,
    Connecting,
    Confirm,
    Audio,
    Game,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub activity: Activity,
    pub ip: Option<Ipv4Addr>,
    pub pc_audio: bool,
    /// None means that the headset did not grant a microphone route.
    pub microphone: Option<Voice>,
}
impl Status {
    pub fn active(self) -> bool {
        self.activity != Activity::Idle
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Voice {
    Waiting,
    Active,
    MutedHere,
    MutedOnQuest,
    Busy,
    Permission,
    Cable,
}
impl Voice {
    fn read(mic: &super::mic::Mic) -> Self {
        use orbit_wire::voice::State;
        if mic.muted.load(Ordering::Acquire) {
            Self::MutedHere
        } else if mic.missing.load(Ordering::Acquire) {
            Self::Cable
        } else if !mic.ready.load(Ordering::Acquire) {
            Self::Waiting
        } else {
            match mic.status() {
                Some(State::Speech) => Self::Active,
                Some(State::Muted) => Self::MutedOnQuest,
                Some(State::Busy) => Self::Busy,
                Some(State::Failed) => Self::Permission,
                None => Self::Waiting,
            }
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Self::Active => tr("Quest microphone", "Микрофон Quest"),
            Self::Waiting => tr("Waiting for voice", "Ожидаем голос"),
            Self::MutedHere => tr("Muted on PC", "Заглушён на ПК"),
            Self::MutedOnQuest => tr("Off on Quest", "Выключен в Quest"),
            Self::Busy => tr("Mic in use", "Микрофон занят"),
            Self::Permission => tr("Quest access denied", "Нет доступа в Quest"),
            Self::Cable => tr("VB-CABLE missing", "Нет VB-CABLE"),
        }
    }
    pub fn description(self) -> (&'static str, Color) {
        match self {
            Self::Active => (
                tr(
                    "Discord input · CABLE Output",
                    "Вход в Discord · CABLE Output",
                ),
                GREEN,
            ),
            Self::Waiting => (tr("Waiting for voice channel", "Ждём голосовой канал"), SUB),
            Self::Busy => (tr("Game is using the mic", "Микрофон занят игрой"), SALMON),
            Self::Permission => (
                tr("Check Quest permissions", "Проверьте доступ в Quest"),
                SALMON,
            ),
            Self::Cable => (self.short(), SALMON),
            _ => (self.short(), SUB),
        }
    }
}

async fn wait_for_stop(stop_key: fn() -> bool) {
    let mut timer = tokio::time::interval(Duration::from_millis(40));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        timer.tick().await;
        if stop_key() {
            return;
        }
    }
}

struct Link {
    stream: Arc<Stream>,
    job: JoinHandle<()>,
    ip: Ipv4Addr,
    texture: Option<egui::TextureHandle>,
}
impl Drop for Link {
    fn drop(&mut self) {
        self.stream.silence();
        self.job.abort();
    }
}
struct Search {
    manual: bool,
    job: JoinHandle<()>,
    found: tokio::sync::oneshot::Receiver<anyhow::Result<Vec<Candidate>>>,
}
impl Drop for Search {
    fn drop(&mut self) {
        self.job.abort();
    }
}
/// One attempt per explicit navigation. A shortcut from VR can only address
/// its own desktop peer. Nothing here authorizes audio, video or microphone.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Auto {
    Off,
    Search,
    Desktop(Ipv4Addr, Instant),
}
/// Persistent receiver owned by the launcher, including while its tab is hidden.
pub struct Viewer {
    handle: Handle,
    stop_key: fn() -> bool,
    search: Option<Search>,
    auto: Auto,
    visible: bool,
    unique: Option<(Ipv4Addr, Instant)>,
    next: Instant,
    devices: Vec<(Candidate, Instant)>,
    address: String,
    message: String,
    link: Option<Link>,
    fullscreen: bool,
    volume: u32,
    muted: bool,
}
fn button(ui: &mut Ui, text: &str, primary: bool) -> bool {
    let (fg, bg) = if primary { (BG, GREEN) } else { (INK, EDGE) };
    ui.add(
        egui::Button::new(RichText::new(text).color(fg).strong())
            .fill(bg)
            .stroke(Stroke::NONE)
            .corner_radius(10.),
    )
    .clicked()
}
fn badge(ui: &mut Ui, text: &str) {
    Frame::new()
        .fill(Color::from_rgb(24, 60, 58))
        .corner_radius(16.)
        .inner_margin(egui::Margin::symmetric(13, 6))
        .show(ui, |ui| {
            ui.label(RichText::new(text).color(GREEN).size(13.).strong());
        });
}
fn card() -> Frame {
    Frame::new()
        .fill(SURFACE)
        .corner_radius(14.)
        .stroke(Stroke::new(1.0_f32, EDGE))
        .inner_margin(18)
}
fn pc_switch(ui: &mut Ui, pc: &super::pc_audio::PcAudio) {
    let mut enabled = pc.enabled();
    ui.scope(|ui| {
        ui.spacing_mut().icon_width = 21.;
        ui.spacing_mut().icon_spacing = 9.;
        let tint = if enabled { GREEN } else { INK };
        let label = RichText::new(tr("PC audio to Quest", "Звук ПК в Quest"))
            .size(17.)
            .strong()
            .color(tint);
        let hint = tr(
            "Sends Discord and other apps to your headset. Enable the microphone separately.",
            "Передаёт звук Discord и других приложений в шлем. Микрофон включается отдельно.",
        );
        if ui
            .checkbox(&mut enabled, label)
            .on_hover_text(hint)
            .changed()
        {
            pc.set(enabled);
        }
    });
}
fn mic_controls(ui: &mut Ui, mic: &super::mic::Mic) {
    let voice = Voice::read(mic);
    let muted = voice == Voice::MutedHere;
    ui.horizontal(|ui| {
        let level = if voice == Voice::Active {
            mic.level.load(Ordering::Relaxed)
        } else {
            0
        };
        ui.label(
            RichText::new(tr("Quest microphone", "Микрофон Quest"))
                .strong()
                .size(16.),
        );
        let (r, _) = ui.allocate_exact_size(vec2(66., 15.), egui::Sense::hover());
        let peak = (f32::from(level) / 100.).sqrt();
        for n in 0..12 {
            let p = r.left_top() + vec2(5.5 * n as f32, 0.);
            ui.painter().rect_filled(
                egui::Rect::from_min_size(p, vec2(3.5, 15.)),
                1.5,
                if (n as f32) < peak * 12. && !muted {
                    GREEN
                } else {
                    EDGE
                },
            );
        }
        let (text, tint) = voice.description();
        ui.label(RichText::new(text).size(15.).color(tint));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if button(
                ui,
                if muted {
                    tr("Unmute", "Вернуть голос")
                } else {
                    tr("Mute", "Заглушить")
                },
                false,
            ) {
                mic.mute(!muted);
            }
        });
    });
    if mic.missing.load(Ordering::Acquire) {
        ui.label(
            RichText::new(tr(
                "Enable CABLE Input and CABLE Output in Windows. Voice is kept off the speakers.",
                "Включите CABLE Input и CABLE Output в Windows. Голос на динамики не выводится.",
            ))
            .size(14.)
            .color(SALMON),
        );
    }
}
fn pc_controls(ui: &mut Ui, pc: &super::pc_audio::PcAudio) {
    ui.horizontal(|ui| {
        if ui.available_width() < 660. {
            ui.spacing_mut().slider_width = 112.;
        }
        pc_switch(ui, pc);
        let mut gain = pc.gain();
        if ui
            .add_enabled(
                pc.enabled(),
                egui::Slider::new(&mut gain, 0..=100).suffix(" %"),
            )
            .changed()
        {
            pc.volume(gain);
        }
        let hr = pc.error.load(Ordering::Acquire);
        use orbit_wire::monitor::Playout;
        let output = pc.playout();
        let (status, tint) = if !pc.enabled() {
            (tr("Off", "Выключен"), SUB)
        } else if hr != 0 {
            (tr("Audio error", "Ошибка звука"), SALMON)
        } else if !pc.ready.load(Ordering::Acquire) {
            (tr("Connecting…", "Подключаем…"), SUB)
        } else if output == Some(Playout::Failed) {
            (tr("Quest error", "Ошибка Quest"), SALMON)
        } else if output == Some(Playout::Muted) {
            (tr("Headset at 0%", "В шлеме 0 %"), SUB)
        } else if gain == 0 {
            (tr("Muted", "Без звука"), SUB)
        } else if pc.level.load(Ordering::Relaxed) == 0 {
            (tr("PC is silent", "Тишина на ПК"), SUB)
        } else if output == Some(Playout::Playing) {
            (tr("Playing on Quest", "Играет в Quest"), GREEN)
        } else {
            (tr("Sending…", "Отправляем…"), SUB)
        };
        if pc.enabled() && hr == 0 {
            let peak = (f32::from(pc.level.load(Ordering::Relaxed)) / 100.).sqrt();
            let (r, _) = ui.allocate_exact_size(vec2(67., 16.), egui::Sense::hover());
            for i in 0..12 {
                let p = r.left_top() + vec2(5.5 * i as f32, 0.);
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(p, vec2(3.5, 16.)),
                    1.5,
                    if (i as f32) < peak * 12. { GREEN } else { EDGE },
                );
            }
        }
        ui.label(RichText::new(status).size(15.).color(tint));
    });
    let hr = pc.error.load(Ordering::Acquire);
    if pc.enabled() && hr != 0 {
        let text = if hr == -1 {
            tr(
                "Audio unavailable. Reconnect Quest.",
                "Звуковой канал недоступен. Переподключите Quest.",
            )
            .to_owned()
        } else {
            trf!(
                "App audio unavailable (0x{:08X}). Requires Windows 11 or build 20348+. Turn PC audio off and back on.",
                "Звук приложений недоступен (0x{:08X}). Нужна Windows 11 или сборка 20348+. Выключите и снова включите звук ПК.",
                hr as u32
            )
        };
        ui.label(RichText::new(text).size(14.).color(SALMON));
    }
}
impl Viewer {
    pub fn new(handle: Handle, stop_key: fn() -> bool) -> Self {
        Self {
            handle,
            stop_key,
            search: None,
            auto: Auto::Off,
            visible: false,
            unique: None,
            next: Instant::now(),
            devices: vec![],
            address: String::new(),
            message: String::new(),
            link: None,
            fullscreen: false,
            volume: 90,
            muted: false,
        }
    }
    pub fn request_from_desktop(&mut self, ip: Ipv4Addr) {
        if self.link.is_some() || !(ip.is_private() || ip.is_link_local()) {
            return;
        }
        self.auto = Auto::Desktop(ip, Instant::now());
        self.search = None;
        self.unique = None;
        self.message.clear();
        self.next = Instant::now();
    }
    fn observe(&mut self, found: Vec<Candidate>, now: Instant) -> Option<Candidate> {
        self.unique = None;
        self.devices
            .retain(|(_, t)| now.saturating_duration_since(*t) < Duration::from_secs(7));
        let count = found.len();
        for d in found {
            self.devices.retain(|(old, _)| old.ip != d.ip);
            self.devices.push((d, now));
        }
        self.devices.sort_by_key(|(d, _)| d.ip);
        if count == 0 {
            return None;
        }
        if count != 1 || self.devices.len() != 1 {
            self.auto = Auto::Off;
            return None;
        }
        let d = &self.devices[0].0;
        if d.name != orbit_wire::cast::DEVICE {
            self.auto = Auto::Off;
            return None;
        }
        self.unique = Some((d.ip, now));
        match self.auto {
            Auto::Off => return None,
            Auto::Search => (),
            Auto::Desktop(_, t) if now.saturating_duration_since(t) >= Duration::from_secs(8) => {
                self.auto = Auto::Off;
                return None;
            }
            Auto::Desktop(ip, _) if ip != d.ip => return None,
            Auto::Desktop(..) => (),
        }
        self.auto = Auto::Off;
        Some(d.clone())
    }
    fn scan(&mut self, target: Option<Ipv4Addr>) {
        if target.is_some() {
            self.auto = Auto::Off;
            self.unique = None;
            self.message.clear();
        }
        let (tx, found) = tokio::sync::oneshot::channel();
        self.search = Some(Search {
            manual: target.is_some(),
            job: self.handle.spawn(async move {
                let _ = tx.send(orbit_wire::cast::scan(target).await);
            }),
            found,
        });
    }
    fn poll(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if let Some(mut work) = self.search.take() {
            if work.job.is_finished() {
                self.next = now
                    + if matches!(self.auto, Auto::Desktop(..)) {
                        Duration::from_millis(350)
                    } else {
                        Duration::from_secs(2)
                    };
                match work.found.try_recv() {
                    Ok(Ok(found)) => {
                        if work.manual {
                            if let Some(d) = found.into_iter().next() {
                                self.connect(ctx, d, false);
                                return;
                            }
                            self.message=tr("No headset response. Check the address and open the Cast panel.", "Шлем не ответил. Сверьте адрес и проверьте, что панель Cast открыта.").into();
                        } else if let Some(d) = self.observe(found, now) {
                            self.connect(ctx, d, true);
                            return;
                        }
                    }
                    _ => {
                        self.unique = None;
                        self.message = tr(
                            "Discovery failed. Check your network.",
                            "Не удалось выполнить поиск. Проверьте сеть.",
                        )
                        .into();
                    }
                }
            } else {
                self.search = Some(work);
            }
        }
        self.devices
            .retain(|(_, t)| t.elapsed() < Duration::from_secs(7));
        if self.search.is_none() && now >= self.next {
            self.scan(None)
        }
        ctx.request_repaint_after(Duration::from_millis(180));
    }
    fn manual(&mut self) {
        self.auto = Auto::Off;
        self.unique = None;
        if let Ok(ip) = self.address.trim().parse::<Ipv4Addr>()
            && (ip.is_private() || ip.is_link_local())
        {
            self.scan(Some(ip))
        } else {
            self.message = tr(
                "Enter the local IPv4 shown on Quest, for example 192.168.1.25.",
                "Введите локальный IPv4 с панели Quest, например 192.168.1.25.",
            )
            .to_string();
        }
    }
    fn connect(&mut self, ctx: &egui::Context, device: Candidate, unique: bool) {
        self.auto = Auto::Off;
        self.unique = None;
        self.search = None;
        self.devices.clear();
        self.message.clear();
        let ip = device.ip;
        let stream = Arc::new(Stream {
            ui: Some(ctx.clone()),
            ..Stream::default()
        });
        stream
            .sound
            .volume(if self.muted { 0 } else { self.volume });
        let task = stream.clone();
        let stop_key = self.stop_key;
        let job = self.handle.spawn(async move {
            // Even Windows may stop painting a minimized window. Do not rely on
            // another frame to tear down a microphone or loopback connection.
            let result = tokio::select! {
                biased;
                _ = wait_for_stop(stop_key) => {
                    task.silence();
                    task.phase(Phase::Ended(tr("Sharing stopped", "Трансляция остановлена").into()));
                    return;
                }
                r = task.connect(device, unique) => r,
            };
            let info = match result {
                Ok(()) => tr("Session ended on Quest.", "Сеанс завершён на шлеме.").to_owned(),
                Err(e) => {
                    if matches!(task.stats.lock().phase, Phase::Watching(_))
                        && e.chain().count() == 1
                    {
                        tr("Headset connection lost. Open the Cast panel to reconnect.", "Связь со шлемом прервана. Откройте панель Cast для повторного подключения.")
                            .to_owned()
                    } else {
                        e.to_string()
                    }
                }
            };
            task.silence();
            task.phase(Phase::Ended(info));
        });
        self.link = Some(Link {
            stream,
            job,
            ip,
            texture: None,
        });
    }
    fn full(&mut self, ctx: &egui::Context, on: bool) {
        self.fullscreen = on;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
    }
    fn end(&mut self, ctx: &egui::Context, info: String) {
        self.link = None;
        if self.fullscreen {
            self.full(ctx, false);
        }
        self.message = info;
        self.next = Instant::now();
        ctx.request_repaint();
    }
    fn home(&mut self, ctx: &egui::Context, code: Option<&str>, quick: bool) {
        egui::CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(26)).show(ctx,|ui|{
            let margin=((ui.available_width()-720.)/2.).max(0.);
            let mut selected=None;
            egui::ScrollArea::vertical().auto_shrink([false,false]).show(ui,|ui|{
                ui.add_space(((ui.available_height()-486.)*0.4).clamp(0.,120.));
                ui.horizontal_top(|ui|{
                    ui.spacing_mut().item_spacing.x=0.;
                    ui.add_space(margin);
                    ui.vertical(|ui|{
                        ui.spacing_mut().item_spacing.x=12.;
                        ui.set_width(ui.available_width().min(720.));
                        ui.horizontal(|ui|{
                            let (r,_)=ui.allocate_exact_size(vec2(32.,34.),egui::Sense::hover());
                            let p=ui.painter();
                            let c=r.left_bottom()+vec2(4.,-5.);
                            p.circle_filled(c,2.1,GREEN);
                            for radius in [8.,14.]{
                                let points=(0..=16).map(|i|c+egui::Vec2::angled(-(i as f32)*std::f32::consts::FRAC_PI_2/16.)*radius).collect();
                                p.add(egui::Shape::line(points,Stroke::new(2.4_f32,GREEN)));
                            }
                            p.add(egui::Shape::line(vec![c+vec2(0.,-19.),c+vec2(0.,-23.),c+vec2(26.,-23.),c+vec2(26.,0.),c+vec2(19.,0.)],Stroke::new(2.4_f32,INK)));
                            ui.label(RichText::new("Quest Cast").size(23.).strong());
                            ui.with_layout(Layout::right_to_left(Align::Center),|ui|{
                                badge(ui,if code.is_some(){tr("CONNECTING", "ПОДКЛЮЧЕНИЕ")}else{tr("WI-FI", "ПО WI-FI")});
                            });
                        });
                        ui.add_space(6.);
                        if let Some(code)=code{
                            let ip=self.link.as_ref().map(|l|l.ip.to_string()).unwrap_or_default();
                            card().show(ui,|ui|{
                                ui.set_min_width(ui.available_width());
                                let title=if code.is_empty(){tr("Connecting to Quest", "Устанавливаем соединение")}else if quick{tr("Confirm on Quest", "Подтвердите в Quest")}else{tr("Check the code in your headset", "Сверьте код в шлеме")};
                                ui.label(RichText::new(title).size(27.).strong());
                                if !code.is_empty(){
                                    if quick{
                                        ui.label(RichText::new(tr("Choose a mode on Quest and select “Start in background”. The microphone is optional.", "В шлеме выберите режим и нажмите «Запустить фон». Микрофон можно включить отдельно.")).color(SUB).size(17.));
                                    }else{
                                    ui.label(RichText::new(code).monospace().size(51.).color(GREEN).strong());
                                    ui.label(RichText::new(tr("Choose a mode in your headset and confirm the numbers match.", "Выберите режим в шлеме и подтвердите совпадение цифр.")).color(SUB).size(17.));
                                    }
                                    if let Some(link)=&self.link{
                                        ui.add_space(2.);
                                        pc_switch(ui,&link.stream.pc);
                                        ui.label(RichText::new(tr("Send Discord and other Windows audio to your headset.", "Передавать в шлем звук Discord и других приложений Windows.")).size(15.).color(SUB));
                                    }
                                }else{ui.spinner();}
                                ui.add_space(6.);
                                ui.horizontal(|ui|{
                                    if button(ui,tr("Cancel", "Отменить"),false){self.end(ctx,String::new());}
                                    ui.label(RichText::new(format!("Quest   ·   {ip}")).color(SUB));
                                });
                            });
                        }else{
                            card().show(ui,|ui|{
                                ui.set_min_width(ui.available_width());
                                ui.label(RichText::new(tr("PC audio and Quest casting", "Звук ПК и показ игр Quest")).size(29.).strong());
                                ui.label(RichText::new(tr("Open “Background mode” on Quest or select “Cast” below a monitor. A single headset connects automatically.", "Откройте «Фоновый режим» в OrbitDesk на Quest или нажмите «Фон» под монитором. Единственный шлем подключится автоматически.")).size(17.).color(SUB));
                                ui.add_space(5.);
                                ui.separator();
                                if self.devices.is_empty(){
                                    ui.horizontal(|ui|{
                                        ui.add(egui::Spinner::new().size(19.).color(GREEN));
                                        ui.label(RichText::new(tr("Looking for a headset on your network", "Ищем шлем в локальной сети")).size(17.).strong());
                                        ui.with_layout(Layout::right_to_left(Align::Center),|ui|{
                                            if button(ui,tr("Refresh", "Обновить"),false){self.message.clear();self.scan(None);}
                                        });
                                    });
                                }else{
                                    for (device,_) in &self.devices {
                                        ui.horizontal(|ui|{
                                            ui.label(RichText::new("Quest").strong().size(19.).color(GREEN));
                                            ui.label(RichText::new(device.ip.to_string()).monospace().size(16.));
                                            ui.with_layout(Layout::right_to_left(Align::Center),|ui|{
                                                if button(ui,tr("Connect", "Подключиться"),true){selected=Some(device.clone());}
                                            });
                                        });
                                    }
                                }
                            });
                            ui.add_space(3.);
                            card().show(ui,|ui|{
                                ui.set_min_width(ui.available_width());
                                ui.label(RichText::new(tr("Connect by headset address", "Подключиться по адресу шлема")).size(18.).strong());
                                ui.horizontal(|ui|{
                                    let w=(ui.available_width()-189.).max(170.);
                                    let r=ui.add(egui::TextEdit::singleline(&mut self.address)
                                        .char_limit(15).desired_width(w).margin(egui::Margin::symmetric(11,10))
                                        .font(egui::FontId::monospace(17.)).hint_text(RichText::new(tr("IPv4 from Quest", "IPv4 с панели Quest")).color(SUB).size(16.)));
                                    let waiting=self.search.as_ref().is_some_and(|s|s.manual);
                                    if button(ui,if waiting{tr("Searching…", "Поиск…")}else{tr("Connect", "Подключиться")},!waiting && !self.address.is_empty())
                                        || r.lost_focus()&&ui.input(|i|i.key_pressed(egui::Key::Enter)){
                                        self.manual();
                                    }
                                });
                                if !self.message.is_empty(){
                                    ui.label(RichText::new(&self.message).color(SALMON));
                                }
                            });
                        }
                        ui.add_space(5.);
                        ui.label(RichText::new(tr("Local connection. Enable the microphone on the headset only.", "Соединение по локальной сети. Микрофон включается только в шлеме.")).size(15.).color(SUB));
                    });
                });
            });
            if let Some(d)=selected {
                let single=self.devices.len()==1 && self.unique.is_some_and(|(ip,t)|ip==d.ip && t.elapsed()<Duration::from_secs(4));
                self.connect(ctx,d,single);
            }
        });
    }
    fn listening(&mut self, ctx: &egui::Context, mic: bool) {
        let Some(link) = &self.link else { return };
        let pc = &link.stream.pc;
        let mut stop = false;
        ctx.request_repaint_after(Duration::from_millis(if pc.enabled() { 90 } else { 400 }));
        egui::CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(26)).show(ctx,|ui|{
            let margin=((ui.available_width()-680.)*0.5).max(0.);
            egui::ScrollArea::vertical().auto_shrink([false,false]).show(ui,|ui|{
                ui.add_space(((ui.available_height()-350.)*0.4).max(0.));
                ui.horizontal_top(|ui|{
                    ui.spacing_mut().item_spacing.x=0.;
                    ui.add_space(margin);
                    ui.vertical(|ui|{
                        ui.spacing_mut().item_spacing.x=12.;
                        ui.set_width(ui.available_width().min(680.));
                        ui.horizontal(|ui|{
                            ui.label(RichText::new("Quest Cast").size(23.).strong());
                            ui.with_layout(Layout::right_to_left(Align::Center),|ui|badge(ui,tr("QUEST CONNECTED", "QUEST ПОДКЛЮЧЁН")));
                        });
                        ui.add_space(4.);
                        card().show(ui,|ui|{
                            ui.set_min_width(ui.available_width());
                            ui.label(RichText::new(if mic{tr("PC audio and mic", "Звук ПК и микрофон")}else{tr("PC audio only", "Только звук ПК")}).size(29.).strong());
                            ui.label(RichText::new(tr("Hear Discord and other Windows apps in your headset. Game video and sound stay on Quest.", "В шлеме будет слышно Discord и другие приложения Windows. Экран и звук игры остаются на Quest.")).size(17.).color(SUB));
                            ui.add_space(6.);
                            pc_controls(ui,pc);
                            if mic{mic_controls(ui,&link.stream.mic);}
                            ui.add_space(6.);
                            ui.separator();
                            ui.horizontal(|ui|{
                                ui.label(RichText::new(format!("Quest   ·   {}",link.ip)).color(SUB));
                                ui.with_layout(Layout::right_to_left(Align::Center),|ui|{
                                    if button(ui,tr("Stop", "Остановить"),false){stop=true;}
                                });
                            });
                        });
                        ui.label(RichText::new(if mic{tr("In Discord, select CABLE Output as input. Keep your usual output. You can minimize this window.", "В Discord выберите вход CABLE Output. Выход оставьте как обычно. Окно можно свернуть.")}else{tr("Quest mic is off. To talk, enable it in the headset when connecting.", "Микрофон Quest выключен. Для разговора включите его в шлеме при подключении.")}).size(15.).color(SUB));
                    });
                });
            });
        });
        if stop {
            self.end(ctx, String::new());
        }
    }
    fn player(&mut self, ctx: &egui::Context, s: &Stats, format: orbit_wire::cast::Format) {
        let Some(link) = &mut self.link else { return };
        let sound = &link.stream.sound;
        let audio = if !format.audio {
            tr("Muted", "Без звука")
        } else if sound.failed.load(Ordering::Acquire) {
            tr("No audio output", "Нет аудиовыхода")
        } else if !sound.ready.load(Ordering::Acquire) {
            tr("Connecting…", "Подключаем…")
        } else if self.muted || self.volume == 0 {
            tr("Muted", "Без звука")
        } else if s
            .last_sound
            .is_none_or(|t| t.elapsed() > Duration::from_secs(3))
        {
            tr("Silent", "Тишина")
        } else {
            tr("Stereo", "Стерео")
        };
        let (img, wait) = link.stream.frames.lock().present(Instant::now());
        if let Some(img) = img {
            if let Some(tex) = &mut link.texture {
                tex.set(img, egui::TextureOptions::LINEAR);
            } else {
                link.texture =
                    Some(ctx.load_texture("quest-cast", img, egui::TextureOptions::LINEAR));
            }
        }
        ctx.request_repaint_after(wait.unwrap_or(Duration::from_millis(250)));
        let mut stop = false;
        let mut toggle = false;
        if !self.fullscreen {
            egui::TopBottomPanel::top("status")
                .frame(
                    Frame::new()
                        .fill(BG)
                        .inner_margin(egui::Margin::symmetric(18, 9)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        badge(ui, tr("LIVE", "В ЭФИРЕ"));
                        ui.label(
                            RichText::new(trf!(
                                "{}p  ·  {:.0} fps  ·  {:.1} Mbps",
                                "{}p  ·  {:.0} кадр/с  ·  {:.1} Мбит/с",
                                format.height,
                                s.rate,
                                s.mbps
                            ))
                            .color(INK)
                            .size(15.),
                        );
                        if ui.available_width() > 390. {
                            ui.label(
                                RichText::new(trf!("{} ms RTT", "{} мс RTT", s.rtt))
                                    .color(SUB)
                                    .size(14.),
                            );
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(tr("Stop", "Остановить"))
                                            .color(SALMON)
                                            .strong(),
                                    )
                                    .fill(Color::from_rgb(63, 40, 44))
                                    .corner_radius(10.),
                                )
                                .clicked()
                            {
                                stop = true;
                            }
                        });
                    });
                });
            egui::TopBottomPanel::bottom("tools")
                .frame(
                    Frame::new()
                        .fill(BG)
                        .inner_margin(egui::Margin::symmetric(18, 10)),
                )
                .show(ctx, |ui| {
                    if format.pc_sound {
                        pc_controls(ui, &link.stream.pc);
                        if format.mic {
                            mic_controls(ui, &link.stream.mic);
                        }
                    } else {
                        ui.label(
                            RichText::new(tr(
                                "Update OrbitDesk on Quest to hear PC audio.",
                                "Для звука ПК в шлеме обновите OrbitDesk на Quest.",
                            ))
                            .color(SUB)
                            .size(14.),
                        );
                    }
                    ui.horizontal(|ui| {
                        if ui.available_width() < 725. {
                            ui.spacing_mut().slider_width = 112.;
                        }
                        if format.audio {
                            if button(
                                ui,
                                if self.muted {
                                    tr("Unmute game", "Вернуть звук игры")
                                } else {
                                    tr("Mute game", "Заглушить игру")
                                },
                                false,
                            ) {
                                self.muted = !self.muted;
                            }
                            if ui
                                .add(egui::Slider::new(&mut self.volume, 0..=100).suffix(" %"))
                                .changed()
                            {
                                self.muted = false;
                            }
                        }
                        ui.label(
                            RichText::new(if format.audio {
                                audio
                            } else {
                                tr("Game audio is off on Quest", "Звук игры отключён на Quest")
                            })
                            .color(SUB)
                            .size(14.),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if button(ui, tr("Full screen   F11", "На весь экран   F11"), false)
                            {
                                toggle = true;
                            }
                        });
                    });
                });
        }
        egui::CentralPanel::default()
            .frame(Frame::new().fill(Color::BLACK))
            .show(ctx, |ui| {
                let room = ui.max_rect();
                let response = ui.allocate_rect(room, egui::Sense::click());
                if let Some(t) = &link.texture {
                    let ratio =
                        (room.width() / t.size_vec2().x).min(room.height() / t.size_vec2().y);
                    let r = egui::Rect::from_center_size(room.center(), t.size_vec2() * ratio);
                    ui.painter().image(
                        t.id(),
                        r,
                        egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1., 1.)),
                        Color::WHITE,
                    );
                } else {
                    ui.painter().text(
                        room.center(),
                        egui::Align2::CENTER_CENTER,
                        tr(
                            "Waiting for headset video…",
                            "Ожидание изображения со шлема…",
                        ),
                        egui::FontId::proportional(20.),
                        SUB,
                    );
                }
                if response.double_clicked() {
                    toggle = true
                }
                if self.fullscreen && ui.input(|i| i.pointer.hover_pos().is_some_and(|p| p.y < 65.))
                {
                    egui::Area::new("full_exit".into())
                        .anchor(egui::Align2::CENTER_TOP, [0., 8.])
                        .show(ctx, |ui| {
                            Frame::new()
                                .fill(BG)
                                .corner_radius(10.)
                                .inner_margin(6)
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        if button(ui, tr("Windowed   Esc", "В окно   Esc"), false)
                                        {
                                            toggle = true;
                                        }
                                        if button(ui, tr("Stop", "Остановить"), false) {
                                            stop = true;
                                        }
                                    });
                                });
                        });
                }
            });
        if stop {
            self.end(ctx, String::new())
        } else if toggle {
            self.full(ctx, !self.fullscreen)
        }
    }
    pub fn status(&self) -> Status {
        let Some(link) = &self.link else {
            return Status::default();
        };
        let s = link.stream.stats.lock();
        let activity = match &s.phase {
            Phase::Connecting => Activity::Connecting,
            Phase::Pair(..) => Activity::Confirm,
            Phase::Watching(f) if f.listen_only() => Activity::Audio,
            Phase::Watching(_) => Activity::Game,
            Phase::Ended(_) => return Status::default(),
        };
        let microphone =
            matches!(s.phase, Phase::Watching(f) if f.mic).then(|| Voice::read(&link.stream.mic));
        Status {
            activity,
            ip: Some(link.ip),
            pc_audio: matches!(s.phase, Phase::Watching(f) if f.pc_sound)
                && link.stream.pc.enabled(),
            microphone,
        }
    }
    /// Shared controls for the home page and the Cast player. A new connection
    /// starts with PC sound off. No control can grant a microphone route.
    pub fn audio_panel(&self, ui: &mut Ui) {
        let Some(link) = &self.link else {
            return;
        };
        let phase = link.stream.stats.lock().phase.clone();
        if let Phase::Watching(f) = phase
            && f.pc_sound
        {
            card().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                pc_controls(ui, &link.stream.pc);
                if f.mic {
                    mic_controls(ui, &link.stream.mic);
                }
            });
        }
    }

    pub fn fullscreen(&self) -> bool {
        self.fullscreen
    }

    pub fn stop(&mut self, ctx: &egui::Context) {
        self.search = None;
        self.auto = Auto::Off;
        self.unique = None;
        self.devices.clear();
        self.end(ctx, String::new());
    }

    /// Run once per launcher frame, before choosing whether to draw the sidebar.
    /// No background discovery or new pairing requests from hidden pages.
    pub fn update(&mut self, ctx: &egui::Context, visible: bool, desktop: Option<Ipv4Addr>) {
        if visible && !self.visible && self.link.is_none() && self.auto == Auto::Off {
            self.auto = match desktop {
                Some(ip) => Auto::Desktop(ip, Instant::now()),
                None => Auto::Search,
            };
        }
        self.visible = visible;
        if let Auto::Desktop(ip, t) = self.auto
            && (desktop != Some(ip) || t.elapsed() >= Duration::from_secs(8))
        {
            self.auto = Auto::Off;
        }
        if !visible {
            self.auto = Auto::Off;
            self.unique = None;
            if self.fullscreen {
                self.full(ctx, false);
            }
            self.search = None;
            self.next = Instant::now();
            self.devices.clear();
        }
        let Some(link) = &mut self.link else { return };
        let was_hidden = link.stream.hidden.swap(!visible, Ordering::Relaxed);
        if !visible && !was_hidden {
            link.texture = None;
            *link.stream.frames.lock() = Default::default();
        }
        let phase = link.stream.stats.lock().phase.clone();
        match phase {
            Phase::Ended(info) => self.end(ctx, info),
            Phase::Watching(f) if f.audio => {
                let sound = &link.stream.sound;
                sound.volume(if self.muted { 0 } else { self.volume });
            }
            _ => {}
        }
    }

    /// Draw in the space left by the launcher rail. Consumes the central panel.
    pub fn show(&mut self, ctx: &egui::Context) {
        if self.link.is_none() {
            self.poll(ctx);
        }
        let s = self.link.as_ref().map(|l| l.stream.stats.lock().clone());
        if s.as_ref()
            .is_some_and(|s| matches!(s.phase, Phase::Watching(f) if !f.listen_only()))
        {
            if ctx.input(|i| i.key_pressed(egui::Key::F11)) {
                self.full(ctx, !self.fullscreen);
            }
            if self.fullscreen && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.full(ctx, false);
            }
            if ctx.input(|i| i.key_pressed(egui::Key::M)) {
                self.muted = !self.muted;
            }
        }
        match s.as_ref().map(|s| &s.phase) {
            None => self.home(ctx, None, false),
            Some(Phase::Connecting) => self.home(ctx, Some(""), false),
            Some(Phase::Pair(code, quick)) => self.home(ctx, Some(code), *quick),
            Some(Phase::Watching(f)) if f.listen_only() => self.listening(ctx, f.mic),
            Some(Phase::Watching(f)) => self.player(ctx, s.as_ref().unwrap(), *f),
            Some(Phase::Ended(text)) => {
                self.end(ctx, text.clone());
                self.home(ctx, None, false);
            }
        }
    }
}
#[cfg(test)]
#[path = "../../../../tools/headless.rs"]
mod headless;
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(flavor = "multi_thread", worker_threads = 3)]
    async fn hidden_tab_accepts_headset_choice_and_keeps_quic_audio_until_stop()
    -> anyhow::Result<()> {
        use anyhow::Context;
        use orbit_wire::{
            cast::{Format, Request, View},
            link,
            monitor::{Buffer, PCM},
        };
        use tokio::time::timeout;
        let ctx = egui::Context::default();
        let mut panel = Viewer::new(Handle::current(), || false);
        let ip = Ipv4Addr::LOCALHOST;
        let (server, cert) = link::listen((ip, 0).into())?;
        let (client, sender) = tokio::join!(View::connect_at(server.local_addr()?, &cert), async {
            let conn = server.accept().await.context("listener")?.await?;
            let request = Request::read(&conn).await?;
            Ok::<_, anyhow::Error>((conn, request))
        });
        let (conn, request) = sender?;
        let client = client?;
        let stream = Arc::new(Stream::default());
        stream.pc.fake.store(true, Ordering::Relaxed);
        let receiver = stream.clone();
        let job = tokio::spawn(async move {
            let _ = receiver.watch(client).await;
        });
        panel.link = Some(Link {
            stream: stream.clone(),
            job,
            ip,
            texture: None,
        });
        timeout(Duration::from_secs(2), async {
            while panel.status().activity != Activity::Confirm {
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert!(!panel.status().pc_audio);
        assert!(panel.status().microphone.is_none());
        stream.pc.set(true);
        panel.update(&ctx, false, None);
        assert!(stream.hidden.load(Ordering::Relaxed));
        request
            .start(Format {
                width: 0,
                height: 0,
                fps: 0,
                audio: false,
                pc_sound: true,
                mic: false,
            })
            .await?;
        let mut buf = Buffer::default();
        for visible in [false, true, false, true, false] {
            panel.update(&ctx, visible, None);
            timeout(Duration::from_secs(2), async {
                let mut pcm = [0; PCM];
                loop {
                    buf.insert(conn.read_datagram().await?, Instant::now());
                    if buf.pull(Instant::now(), &mut pcm) {
                        // 5 ms buffers alternate the first half-cycle of this square wave.
                        let first = i16::from_le_bytes([pcm[0], pcm[1]]);
                        assert_eq!(first.unsigned_abs(), 2250);
                        assert_eq!(i16::from_le_bytes([pcm[2], pcm[3]]), first);
                        let offset = 48 * 4;
                        assert_eq!(i16::from_le_bytes([pcm[offset], pcm[offset + 1]]), -first);
                        break;
                    }
                }
                Ok::<_, anyhow::Error>(())
            })
            .await??;
            assert_eq!(panel.status().activity, Activity::Audio);
            assert!(panel.status().pc_audio);
            assert_eq!(stream.hidden.load(Ordering::Relaxed), !visible);
            assert!(panel.status().microphone.is_none());
        }
        panel.stop(&ctx);
        assert_eq!(panel.status(), Status::default());
        assert!(!stream.pc.enabled());
        timeout(Duration::from_secs(3), conn.closed()).await?;
        Ok(())
    }

    #[tokio::test]
    async fn hiding_video_keeps_voice_and_discards_stale_picture_and_hotkeys() {
        use orbit_wire::voice::{PCM, State};
        let ctx = egui::Context::default();
        let mut panel = Viewer::new(Handle::current(), || false);
        let stream = Arc::new(Stream::default());
        let img = egui::ColorImage::filled([3, 3], INK);
        stream.frames.lock().insert(Instant::now(), img.clone());
        stream.phase(Phase::Watching(orbit_wire::cast::Format {
            width: 1920,
            height: 1080,
            fps: 30,
            audio: true,
            pc_sound: true,
            mic: true,
        }));
        panel.link = Some(Link {
            stream: stream.clone(),
            job: tokio::spawn(std::future::pending()),
            ip: Ipv4Addr::LOCALHOST,
            texture: Some(ctx.load_texture("fixture", img, egui::TextureOptions::LINEAR)),
        });
        assert_eq!(panel.status().microphone, Some(Voice::Waiting));
        stream.mic.ready.store(true, Ordering::Relaxed);
        stream
            .mic
            .accept(&State::Speech.encode(1, &[42; PCM]).unwrap());
        assert_eq!(panel.status().microphone, Some(Voice::Active));
        let press = |key| egui::RawInput {
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        let _ = ctx.run(press(egui::Key::F11), |ctx| {
            panel.update(ctx, true, None);
            panel.show(ctx)
        });
        assert!(panel.fullscreen());
        let _ = ctx.run(press(egui::Key::M), |ctx| panel.update(ctx, false, None));
        assert!(!panel.fullscreen());
        assert!(!panel.muted);
        assert!(panel.link.as_ref().unwrap().texture.is_none());
        assert!(stream.frames.lock().present(Instant::now()).0.is_none());
        assert_eq!(panel.status().activity, Activity::Game);
        assert_eq!(panel.status().microphone, Some(Voice::Active));
        assert!(!panel.status().pc_audio);
        stream.mic.mute(true);
        panel.update(&ctx, true, None);
        assert_eq!(panel.status().microphone, Some(Voice::MutedHere));
        stream.mic.mute(false);
        stream.mic.accept(&State::Muted.encode(2, &[]).unwrap());
        assert_eq!(panel.status().microphone, Some(Voice::MutedOnQuest));
        stream.mic.missing.store(true, Ordering::Release);
        assert_eq!(panel.status().microphone, Some(Voice::Cable));
        stream.pc.set(true);
        stream.phase(Phase::Ended("Sharing ended".into()));
        panel.update(&ctx, false, None);
        assert!(!panel.status().active());
        assert_eq!(panel.message, "Sharing ended");
        assert!(!stream.pc.enabled());
        assert!(stream.mic.muted.load(Ordering::Acquire));
    }

    #[tokio::test]
    async fn automatic_cast_is_single_use_and_respects_the_desktop_peer() {
        let ctx = egui::Context::default();
        let mut v = Viewer::new(Handle::current(), || false);
        let one = Candidate {
            ip: [192, 168, 0, 9].into(),
            name: orbit_wire::cast::DEVICE.into(),
            cert: vec![0; 128],
        };
        let two = Candidate {
            ip: [192, 168, 0, 42].into(),
            ..one.clone()
        };
        let now = Instant::now();
        v.update(&ctx, true, None);
        assert!(v.observe(vec![], now).is_none());
        assert_eq!(v.observe(vec![one.clone()], now).unwrap().ip, one.ip);
        v.update(&ctx, true, None);
        assert!(v.observe(vec![one.clone()], now).is_none());
        v.update(&ctx, false, None);
        v.request_from_desktop(one.ip);
        v.update(&ctx, true, Some(one.ip));
        assert!(v.observe(vec![two.clone()], now).is_none());
        assert!(v.observe(vec![one.clone(), two], now).is_none());
        assert!(v.unique.is_none());
        v.update(&ctx, false, None);
        v.request_from_desktop(one.ip);
        v.update(&ctx, true, Some(one.ip));
        assert_eq!(v.observe(vec![one.clone()], now).unwrap().ip, one.ip);
        v.request_from_desktop(one.ip);
        v.update(&ctx, true, None);
        assert!(v.observe(vec![one.clone()], now).is_none());
        v.request_from_desktop(one.ip);
        assert!(
            v.observe(vec![one.clone()], Instant::now() + Duration::from_secs(9))
                .is_none()
        );
        v.update(&ctx, false, None);
        v.update(&ctx, true, None);
        let old = Candidate {
            name: "Quest Cast 2".into(),
            ..one
        };
        assert!(v.observe(vec![old], now).is_none());
        assert!(v.unique.is_none() && v.link.is_none());
    }
    #[tokio::test]
    async fn hidden_search_is_cancelled_and_never_uses_an_old_unique_candidate() {
        let ctx = egui::Context::default();
        let mut panel = Viewer::new(Handle::current(), || false);
        panel.address = "192.168.0.17".to_owned();
        panel.devices.push((
            Candidate {
                ip: panel.address.parse().unwrap(),
                name: "Quest".into(),
                cert: vec![],
            },
            Instant::now(),
        ));
        let (_tx, found) = tokio::sync::oneshot::channel();
        panel.search = Some(Search {
            job: tokio::spawn(std::future::pending()),
            manual: true,
            found,
        });
        panel.update(&ctx, false, None);
        assert!(panel.devices.is_empty() && panel.search.is_none() && panel.link.is_none());
        assert_eq!(panel.address, "192.168.0.17");
        assert!(!panel.status().active());
        tokio::time::timeout(Duration::from_millis(300), wait_for_stop(|| true))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn preview_cast_states() {
        for (w, h) in [(693, 620), (991, 790)] {
            let ctx = egui::Context::default();
            super::super::theme::style(&ctx);
            let mut view = Viewer::new(Handle::current(), || false);
            view.next = Instant::now() + Duration::from_secs(30);
            let mut preview = headless::Preview::default();
            let ip = "192.168.1.25".parse().unwrap();
            let device = Candidate {
                ip,
                name: "Quest".into(),
                cert: vec![],
            };
            for page in [
                "search",
                "found",
                "code",
                "quick",
                "voice-idle",
                "voice",
                "live",
            ] {
                match page {
                    "found" => view.devices.push((device.clone(), Instant::now())),
                    "code" | "quick" => {
                        let stream = Arc::new(Stream::default());
                        stream.phase(Phase::Pair("0753 2468".into(), page == "quick"));
                        view.link = Some(Link {
                            stream,
                            job: view.handle.spawn(async {}),
                            ip,
                            texture: None,
                        });
                    }
                    "voice-idle" | "voice" => {
                        let stream = &view.link.as_ref().unwrap().stream;
                        stream.phase(Phase::Watching(orbit_wire::cast::Format {
                            width: 0,
                            height: 0,
                            fps: 0,
                            audio: false,
                            pc_sound: true,
                            mic: page != "voice-idle",
                        }));
                        if page == "voice" {
                            use orbit_wire::voice::{PCM, State};
                            stream.mic.ready.store(true, Ordering::Relaxed);
                            stream
                                .mic
                                .accept(&State::Speech.encode(1, &[44; PCM]).unwrap());
                            stream.pc.set(true);
                            stream.pc.ready.store(true, Ordering::Relaxed);
                            stream.pc.level.store(42, Ordering::Relaxed);
                        }
                    }
                    "live" => {
                        let link = view.link.as_ref().unwrap();
                        let mut s = link.stream.stats.lock();
                        s.phase = Phase::Watching(orbit_wire::cast::Format {
                            width: 1920,
                            height: 1080,
                            fps: 30,
                            audio: true,
                            pc_sound: true,
                            mic: page != "voice-idle",
                        });
                        link.stream.sound.ready.store(true, Ordering::Relaxed);
                        s.last_sound = Some(Instant::now());
                        s.rate = 30.;
                        s.mbps = 14.;
                        s.rtt = 5;
                    }
                    _ => (),
                }
                let name = format!("cast-{page}-{w}");
                for pass in 0..3 {
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(w as f32, h as f32),
                        )),
                        ..Default::default()
                    };
                    let output = ctx.run(input, |ctx| {
                        view.update(ctx, true, None);
                        view.show(ctx)
                    });
                    if pass == 2 {
                        for shape in &output.shapes {
                            if let egui::epaint::Shape::Text(t) = &shape.shape
                                && !t.galley.text().is_empty()
                            {
                                if page == "quick" {
                                    assert!(!t.galley.text().contains("0753"));
                                    assert!(!t.galley.text().contains("Check the code"));
                                }
                                let r = t.visual_bounding_rect();
                                assert!(
                                    r.right() <= w as f32 + 2. && r.left() >= -2.,
                                    "{page}: {} at {r:?}",
                                    t.galley.text()
                                );
                            }
                        }
                    }
                    preview.draw(&ctx, output, [w, h], (pass == 2).then_some(&name));
                }
            }
        }
    }
}
