use crate::instance::{Instance, Route};
use crate::{
    server::{Host, Phase, Share},
    steam::Overlay,
    tools::{self, Tools},
    video::{Backend, Plan},
    windows::{self, Source},
};
use egui::{self, Align, Color32 as Color, Frame, Layout, Rect, RichText, Stroke, Ui, pos2, vec2};
use orbit_cast::viewer::{Activity, Viewer};
use orbit_wire::discovery::{Lan, networks};
use orbit_wire::language::{Language, tr};
use orbit_wire::trf;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    path::PathBuf,
    process::Child,
    time::{Duration, Instant},
};

#[cfg(test)]
#[path = "ui_tests.rs"]
mod tests;

use launcher::Pending;
use orbit_cast::viewer::theme::*;

pub fn icon() -> egui::IconData {
    egui::IconData {
        rgba: crate::brand::rgba(96),
        width: 96,
        height: 96,
    }
}
fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    Frame::new()
        .fill(PANEL)
        .inner_margin(18)
        .corner_radius(14)
        .stroke(Stroke::new(1.0_f32, EDGE))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add(ui);
        });
}
fn label(ui: &mut Ui, s: impl Into<String>) {
    ui.label(RichText::new(s).size(13.).color(SUB));
}
fn title(ui: &mut Ui, s: impl Into<String>) {
    ui.label(RichText::new(s).size(18.).strong());
}
fn action(ui: &mut Ui, name: &str, color: Color) -> bool {
    ui.add(
        egui::Button::new(RichText::new(name).color(BG).strong())
            .fill(color)
            .corner_radius(9)
            .min_size(vec2(132., 38.)),
    )
    .clicked()
}
fn diagram(ui: &mut Ui, selected: &[Source]) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 132.), egui::Sense::hover());
    let p = ui.painter_at(r);
    p.rect_filled(r, 12., RAIL);
    let center = r.center();
    for x in 0..(r.width() / 20.) as i32 {
        for y in 0..7 {
            p.circle_filled(
                r.min + vec2(x as f32 * 20. + 10., y as f32 * 20. + 6.),
                1.,
                EDGE,
            );
        }
    }
    let count = selected.len();
    if count == 0 {
        p.text(
            center,
            egui::Align2::CENTER_CENTER,
            tr("Select a source below", "Выберите источник ниже"),
            egui::FontId::proportional(16.),
            SUB,
        );
        return;
    }
    let pitch = (r.width() * 0.32).min(168.);
    for (i, s) in selected.iter().enumerate() {
        let color = [GREEN, LILAC, PEACH][i];
        let offset = if i == 0 {
            0.
        } else if i == 1 {
            1.
        } else {
            -1.
        };
        let m = center + vec2(pitch * offset, if i == 0 { -4. } else { 6. });
        let aspect = s.area.width as f32 / s.area.height as f32;
        let h = (pitch * 0.90 / aspect).min(84.) * if i == 0 { 1. } else { 0.82 };
        let size = vec2(h * aspect, h);
        let plane = Rect::from_center_size(m, size);
        p.rect_filled(plane, 7., color.gamma_multiply(0.17));
        p.rect_stroke(
            plane,
            7.,
            Stroke::new(1.4_f32, color),
            egui::StrokeKind::Inside,
        );
        p.text(
            m,
            egui::Align2::CENTER_CENTER,
            format!("{:02}", i + 1),
            egui::FontId::monospace(22.),
            color,
        );
        p.line_segment(
            [
                pos2(m.x - 16., plane.max.y + 6.),
                pos2(m.x + 16., plane.max.y + 6.),
            ],
            Stroke::new(2.0_f32, color),
        );
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Desk,
    Quality,
    Mirror,
    Vr,
    Cast,
    Install,
}
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Prefs {
    backend: Backend,
    adaptive: bool,
    dxgi: bool,
    graphics_capture: bool,
    res: u16,
    fps: u8,
    rate: u32,
    pcvr_rate: u32,
    pcvr_hevc: bool,
    pcvr_auto: bool,
    emulate_touch: bool,
    auto_wait: bool,
    tools: Tools,
    audio: bool,
    mirror: bool,
    reconnect: bool,
}
impl Default for Prefs {
    fn default() -> Self {
        Self {
            backend: Backend::Cpu,
            adaptive: true,
            dxgi: false,
            graphics_capture: true,
            res: 1600,
            fps: 30,
            rate: 12,
            pcvr_rate: orbit_pcvr::DEFAULT_MBPS,
            pcvr_hevc: true,
            pcvr_auto: true,
            emulate_touch: false,
            auto_wait: true,
            tools: Tools::default(),
            audio: true,
            mirror: true,
            reconnect: false,
        }
    }
}
impl Prefs {
    fn path() -> Option<PathBuf> {
        Some(
            PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
                .join("OrbitDesk")
                .join("settings.json"),
        )
    }
    fn load() -> Self {
        let mut p: Self = Self::path()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        p.res = p.res.clamp(960, 3840);
        p.fps = p.fps.clamp(15, 90);
        p.rate = p.rate.clamp(3, 80);
        p.pcvr_rate = p
            .pcvr_rate
            .clamp(orbit_pcvr::MIN_MBPS, orbit_pcvr::rate_limit(p.pcvr_hevc));
        p
    }
    fn game_video(&self) -> crate::pcvr::VideoSettings {
        crate::pcvr::VideoSettings {
            hevc: self.pcvr_hevc,
            adaptive: self.pcvr_auto,
            legacy_decoder: false,
        }
    }
    fn panel(&self, source: &Source, id: usize) -> orbit_wire::Panel {
        if id == 0 || self.backend == Backend::Cpu {
            return Plan::panel(source, id, self.res, self.fps, self.rate * 1000);
        }
        // Secondary windows also carry small text. Keep a reasonable pixel
        // density while leaving the majority of bandwidth to the main display.
        let mut p = Plan::panel(
            source,
            0,
            self.res.min(1920),
            self.fps.min(36),
            (self.rate * 1000 / 4).clamp(800, 16000),
        );
        p.id = id as u8;
        p
    }
    fn save(&self) -> anyhow::Result<()> {
        let path = Self::path().ok_or_else(|| {
            anyhow::anyhow!(tr("LocalAppData is unavailable", "Нет LocalAppData"))
        })?;
        std::fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }
}
#[path = "art.rs"]
mod art;
#[path = "finger_status.rs"]
mod finger_status;
#[path = "home.rs"]
mod home;
#[path = "launcher.rs"]
mod launcher;
pub struct Desk {
    language_dir: Option<PathBuf>,
    runtime: tokio::runtime::Handle,
    host: Option<Host>,
    sources: Vec<Source>,
    selected: Vec<Source>,
    interfaces: Vec<Lan>,
    nic: usize,
    page: Page,
    prefs: Prefs,
    input: bool,
    notice: String,
    usb: crate::usb::Update,
    filter: String,
    overlay: Option<Overlay>,
    vr_monitor: usize,
    vr_input: bool,
    vr_runtime: Result<crate::pcvr::runtime::Runtime, String>,
    wireless: String,
    scrcpy: Option<Child>,
    receiver: Viewer,
    instance: Option<Instance>,
    pending: Pending,
    image: Option<egui::TextureHandle>,
    image_at: Option<Instant>,
    popped: bool,
    history: VecDeque<f32>,
    sample: Instant,
    bytes: u64,
}
impl Desk {
    pub fn new(
        ctx: &egui::Context,
        runtime: tokio::runtime::Handle,
        instance: Instance,
        route: Route,
    ) -> Self {
        style(ctx);
        let language_dir = Prefs::path().and_then(|path| path.parent().map(PathBuf::from));
        language_dir
            .as_deref()
            .map(Language::load)
            .unwrap_or_default()
            .activate();
        let mut desk = Self::with_sources(runtime, windows::sources(), networks(), Prefs::load());
        desk.language_dir = language_dir;
        desk.instance = Some(instance);
        desk.check_vr();
        if route == Route::Cast {
            desk.page = Page::Cast;
        } else if route == Route::Install {
            desk.page = Page::Install;
        } else if route == Route::Settings {
            desk.page = Page::Desk;
        } else if std::env::args_os().any(|a| a == "--vr-only") {
            if let Err(e) = desk.start_vr() {
                desk.notice = format!("{e:#}");
                desk.page = Page::Vr;
            }
        } else if desk.prefs.auto_wait
            || std::env::args_os().any(|a| a == "--steamvr" || a == "--connect")
        {
            desk.begin();
        }
        desk
    }
    fn with_sources(
        runtime: tokio::runtime::Handle,
        sources: Vec<Source>,
        interfaces: Vec<Lan>,
        prefs: Prefs,
    ) -> Self {
        let selected = sources
            .iter()
            .filter(|s| s.is_monitor())
            .take(1)
            .cloned()
            .collect();
        Self {
            language_dir: None,
            receiver: Viewer::new(runtime.clone(), windows::panic_key),
            instance: None,
            pending: Pending::None,
            runtime,
            host: None,
            sources,
            selected,
            interfaces,
            nic: 0,
            page: Page::Home,
            prefs,
            input: false,
            notice: String::new(),
            usb: Default::default(),
            filter: String::new(),
            overlay: None,
            vr_monitor: 0,
            vr_input: false,
            vr_runtime: Err(tr("Refresh driver status", "Обновите статус драйвера").into()),
            wireless: String::new(),
            scrcpy: None,
            image: None,
            image_at: None,
            popped: false,
            history: VecDeque::new(),
            sample: Instant::now(),
            bytes: 0,
        }
    }
    fn active(&self) -> bool {
        self.host
            .as_ref()
            .is_some_and(|h| h.live.lock().phase != Phase::Stopped)
    }
    fn refresh(&mut self) {
        self.sources = windows::sources();
        self.selected.retain(|x| {
            self.sources
                .iter()
                .any(|s| s.kind == x.kind && s.area == x.area)
        });
        self.interfaces = networks();
        self.nic = 0;
        self.vr_monitor = 0;
    }
    fn begin(&mut self) {
        self.pending = Pending::None;
        if self.active() || self.overlay.as_ref().is_some_and(Overlay::running) {
            return;
        }
        let Some(lan) = self.interfaces.get(self.nic).cloned() else {
            self.notice = tr(
                "Select a local network adapter",
                "Выберите адаптер локальной сети",
            )
            .into();
            return;
        };
        if self.selected.is_empty() || self.selected.iter().any(|p| p.current().is_none()) {
            self.notice = tr(
                "Refresh and choose a monitor or an open window",
                "Обновите список и выберите открытый монитор или окно",
            )
            .into();
            return;
        }
        let p = &self.prefs;
        if p.backend != Backend::Cpu && !tools::local_executable(&p.tools.ffmpeg, &["ffmpeg.exe"]) {
            self.notice = tr(
                "Under Quality, choose ffmpeg.exe or the built-in OpenH264 encoder",
                "В «Качество» выберите ffmpeg.exe или встроенный OpenH264",
            )
            .into();
            return;
        }
        let single_display = self.sources.iter().filter(|s| s.is_monitor()).count() == 1;
        let plans = self
            .selected
            .iter()
            .enumerate()
            .map(|(i, source)| Plan {
                mode_epoch: None,
                panel: p.panel(source, i),
                source: source.clone(),
                backend: p.backend,
                adaptive: p.adaptive,
                desktop_duplication: p.dxgi && single_display && !p.graphics_capture,
                graphics_capture: p.graphics_capture,
                ffmpeg: Some(p.tools.ffmpeg.clone()),
            })
            .collect();
        let share = Share {
            pcvr: None,
            game_video: self.prefs.game_video(),
            game_rate: self
                .vr_runtime
                .as_ref()
                .is_ok_and(|v| v.ready().is_ok())
                .then_some(self.prefs.pcvr_rate),
            lan,
            name: "OrbitDesk".into(),
            plans,
            audio: p.audio,
            mirror: p.mirror,
            reconnect: p.reconnect,
            input: self.input,
        };
        self.notice.clear();
        self.history.clear();
        self.bytes = 0;
        self.sample = Instant::now();
        self.image = None;
        let host = Host::start(&self.runtime, share);
        host.live.lock().emulate_touch = self.prefs.emulate_touch;
        self.host = Some(host);
        self.page = Page::Home;
    }
    fn stop(&mut self) {
        self.pending = Pending::None;
        if let Some(h) = &mut self.host {
            h.shutdown();
            if h.live.lock().pcvr
                && let Some(o) = &self.overlay
            {
                o.shutdown();
            }
        }
        self.input = false;
        self.image = None;
        self.popped = false;
    }
    fn desk(&mut self, ui: &mut Ui, active: bool) {
        if self.in_pcvr() {
            self.stats(ui);
            label(
                ui,
                tr(
                    "Hold the left Menu button for one second to return to your monitors.",
                    "Для возврата к мониторам удерживайте кнопку меню слева одну секунду.",
                ),
            );
            return;
        }
        card(ui, |ui| {
            ui.horizontal(|ui| {
                title(ui, tr("Screens in headset", "Экраны в шлеме"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !active && ui.button(tr("Refresh", "Обновить")).clicked() {
                        self.refresh()
                    }
                    label(ui, format!("{} / 3", self.selected.len()));
                });
            });
            diagram(ui, &self.selected);
            if !active && let Some(src) = self.selected.first() {
                let p = self.prefs.panel(src, 0);
                let gpu = self.prefs.backend == Backend::Nvidia && self.prefs.graphics_capture;
                let backend = if gpu {
                    "NVENC • D3D11"
                } else {
                    self.prefs.backend.name()
                };
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(
                        GREEN,
                        trf!(
                            "{backend}   •   {} × {}   •   up to {} fps   •   {} Mbps",
                            "{backend}   •   {} × {}   •   до {} к/с   •   {} Мбит/с",
                            p.width,
                            p.height,
                            p.fps,
                            p.bitrate_kbps / 1000
                        ),
                    );
                    if ui.small_button(tr("Quality", "Качество")).clicked() {
                        self.page = Page::Quality;
                    }
                });
                if self.prefs.backend == Backend::Cpu
                    && u64::from(p.width) * u64::from(p.height) * u64::from(p.fps)
                        > 1920 * 1080 * 45
                {
                    ui.colored_label(
                        PEACH,
                        tr(
                            "Hardware encoding is recommended for this size and frame rate.",
                            "Для такой частоты и размера лучше включить аппаратный кодировщик.",
                        ),
                    );
                }
            }
            let mut remove = None;
            let mut primary = None;
            for (i, s) in self.selected.iter().enumerate() {
                ui.horizontal(|ui| {
                    let col = [GREEN, LILAC, PEACH][i];
                    let (mark, _) = ui.allocate_exact_size(vec2(34., 28.), egui::Sense::hover());
                    ui.painter().rect_filled(mark, 6., col.gamma_multiply(0.13));
                    ui.painter().text(
                        mark.center(),
                        egui::Align2::CENTER_CENTER,
                        format!("{:02}", i + 1),
                        egui::FontId::monospace(15.),
                        col,
                    );
                    let width = (ui.available_width() - if active { 110. } else { 278. }).max(105.);
                    ui.allocate_ui_with_layout(
                        vec2(width, 30.),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.set_width(width);
                            ui.add(egui::Label::new(&s.label).truncate().halign(Align::LEFT))
                                .on_hover_text(&s.label);
                        },
                    );
                    label(ui, format!("{} × {}", s.area.width, s.area.height));
                    if !active {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.small_button(tr("Remove", "Убрать")).clicked() {
                                remove = Some(i)
                            }
                            if i != 0 && ui.small_button(tr("Center", "В центр")).clicked() {
                                primary = Some(i)
                            }
                        });
                    }
                });
            }
            if let Some(i) = remove {
                self.selected.remove(i);
            }
            if let Some(i) = primary {
                self.selected.swap(0, i);
            }
            if !active && self.selected.len() < 3 {
                egui::ComboBox::from_id_salt("src")
                    .width(ui.available_width() - 14.)
                    .selected_text(tr(
                        "+   Add monitor or window",
                        "+   Добавить монитор или окно",
                    ))
                    .show_ui(ui, |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.filter)
                                .hint_text(tr("Find window", "Найти окно")),
                        );
                        let filter = self.filter.to_lowercase();
                        for s in &self.sources {
                            if self.selected.iter().any(|v| s.kind == v.kind)
                                || !s.label.to_lowercase().contains(&filter)
                            {
                                continue;
                            }
                            let txt = format!(
                                "{}    {} × {}    {}",
                                if s.is_monitor() {
                                    tr("Monitor", "Монитор")
                                } else {
                                    tr("Window", "Окно")
                                },
                                s.area.width,
                                s.area.height,
                                s.label
                            );
                            if ui.selectable_label(false, txt).clicked() {
                                self.selected.push(s.clone());
                                self.filter.clear();
                                ui.close();
                            }
                        }
                    });
            }
            if !active {
                label(
                    ui,
                    tr(
                        "Screen 01 is in the center. Minimized windows pause and resume when restored.",
                        "Экран 01 находится в центре. Свёрнутые окна встают на паузу и возвращаются после разворачивания.",
                    ),
                );
            }
        });
        if active {
            self.stats(ui);
            return;
        }
        card(ui, |ui| {
            title(ui, tr("Wi-Fi access", "Доступ по Wi-Fi"));
            egui::ComboBox::from_id_salt("lan")
                .width(ui.available_width() - 10.)
                .selected_text(
                    self.interfaces
                        .get(self.nic)
                        .map(|i| format!("{}   •   {}", i.ip, i.name))
                        .unwrap_or(tr("No local IPv4 address", "Нет локального IPv4").into()),
                )
                .show_ui(ui, |ui| {
                    for (i, net) in self.interfaces.iter().enumerate() {
                        ui.selectable_value(
                            &mut self.nic,
                            i,
                            format!("{}   •   {}", net.ip, net.name),
                        );
                    }
                });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(
                    &mut self.input,
                    tr("Mouse and keyboard", "Мышь и клавиатура"),
                );
                ui.checkbox(&mut self.prefs.audio, tr("PC audio", "Звук ПК"));
                ui.checkbox(&mut self.prefs.mirror, tr("Headset view", "Вид из шлема"));
            });
            ui.checkbox(
                &mut self.prefs.reconnect,
                tr(
                    "Wait 45 seconds for the headset to reconnect",
                    "Ждать шлем 45 секунд при обрыве связи",
                ),
            )
            .on_hover_text(tr(
                "Same IP only. Approval is required again. Remote control will be off.",
                "Только с прежнего IP. Потребуется подтверждение. Управление будет выключено.",
            ));
            label(
                ui,
                tr(
                    "Choose the PC adapter on the Quest subnet. Open “PC in headset”. If a code appears, check it on both devices.",
                    "Выберите сетевую карту ПК в подсети Quest. Откройте «ПК в шлеме». Если появится код, сверьте его на обоих устройствах.",
                ),
            );
        });
    }
    fn stats(&mut self, ui: &mut Ui) {
        let Some(host) = self.host.as_ref() else {
            return;
        };
        let mut s = host.live.lock();
        card(ui, |ui| {
            match &s.phase.clone() {
                Phase::Starting => title(ui, tr("Starting server…", "Запускаю сервер…")),
                Phase::Listening => {
                    title(
                        ui,
                        tr(
                            "Open OrbitDesk in the headset",
                            "Откройте OrbitDesk в шлеме",
                        ),
                    );
                    label(
                        ui,
                        tr(
                            "If the PC does not appear, enter the address on the left in your headset.",
                            "Если ПК не появился автоматически, введите в шлеме адрес слева.",
                        ),
                    );
                }
                Phase::Reconnecting(ip, until) => {
                    let seconds = until.saturating_duration_since(Instant::now()).as_secs() + 1;
                    title(
                        ui,
                        trf!(
                            "Lost connection to {ip}    •    {seconds} s left",
                            "Связь с {ip} прервалась    •    осталось {seconds} с"
                        ),
                    );
                    label(
                        ui,
                        tr(
                            "Select “Reconnect” in your headset. Sharing and control have stopped.",
                            "Нажмите «Повторить подключение» в шлеме. Показ и управление остановлены.",
                        ),
                    );
                }
                Phase::Verify(ip, code) => {
                    title(ui, trf!("Access request • {ip}", "Запрос доступа • {ip}"));
                    if s.game_available {
                        ui.checkbox(
                            &mut s.allow_game,
                            tr(
                                "Allow launching SteamVR from Quest",
                                "Разрешить запуск SteamVR из меню шлема",
                            ),
                        );
                        label(
                            ui,
                            tr(
                                "Hold the left Menu button for one second to return to your monitors.",
                                "Для возврата к мониторам удерживайте кнопку меню слева одну секунду.",
                            ),
                        );
                    }
                    if s.pcvr {
                        label(
                            ui,
                            tr(
                                "PC VR • The PC will receive headset and controller input and launch SteamVR.",
                                "PCVR • ПК получит позу шлема, действия контроллеров и запустит SteamVR.",
                            ),
                        );
                    }
                    if !s.quick {
                        ui.label(RichText::new(code).monospace().size(36.).color(GREEN));
                    }
                    label(
                        ui,
                        if s.quick {
                            tr(
                                "Only approve requests you started from Quest.",
                                "Подтверждайте только свои запросы из Quest.",
                            )
                        } else {
                            tr(
                                "Compare the code on both devices.",
                                "Сверьте код на обоих устройствах.",
                            )
                        },
                    );
                    ui.horizontal(|ui| {
                        let decision = if action(
                            ui,
                            if s.quick {
                                tr("Allow sharing", "Разрешить показ")
                            } else {
                                tr("Codes match", "Код совпадает")
                            },
                            GREEN,
                        ) {
                            Some(true)
                        } else if ui.button(tr("Decline", "Отклонить")).clicked() {
                            Some(false)
                        } else {
                            None
                        };
                        if let Some(v) = decision
                            && let Some(tx) = s.approval.take()
                        {
                            let _ = tx.send(v);
                        }
                    });
                }
                Phase::Waiting(_) => title(
                    ui,
                    tr("Confirm in your headset", "Подтвердите подключение в шлеме"),
                ),
                Phase::Stopped => (),
                Phase::Connected(ip) => {
                    title(
                        ui,
                        format!(
                            "{}   •   {ip}",
                            if s.paused {
                                tr("Paused", "На паузе")
                            } else {
                                tr("Headset connected", "Шлем подключён")
                            }
                        ),
                    );
                    let metrics: Vec<_> = s.meters.iter().map(|m| m.lock().clone()).collect();
                    let bytes = metrics.iter().map(|m| m.bytes).sum::<u64>();
                    if self.sample.elapsed().as_millis() > 600 {
                        let rate = bytes.saturating_sub(self.bytes) as f32 * 8.
                            / self.sample.elapsed().as_secs_f32()
                            / 1e6;
                        self.bytes = bytes;
                        self.sample = Instant::now();
                        self.history.push_back(rate);
                        if self.history.len() > 60 {
                            self.history.pop_front();
                        }
                    }
                    ui.horizontal_wrapped(|ui| {
                        let rate = self.history.back().copied().unwrap_or_default();
                        ui.colored_label(GREEN, trf!("{rate:.1} Mbps", "{rate:.1} Мбит/с"));
                        ui.label(trf!("RTT  {:.1} ms", "RTT  {:.1} мс", s.rtt_ms));
                        ui.label(trf!("Loss  {:.1} %", "Потери  {:.1} %", s.loss.min(100.)));
                        if s.audio {
                            label(ui, tr("Audio 48 kHz", "Аудио 48 кГц"))
                        }
                        if s.casting {
                            ui.colored_label(PEACH, tr("Streaming", "Трансляция"));
                        }
                    });
                    let (r, _) = ui
                        .allocate_exact_size(vec2(ui.available_width(), 48.), egui::Sense::hover());
                    ui.painter().rect_filled(r, 6., RAIL);
                    let high = self.history.iter().copied().fold(2.0_f32, f32::max);
                    let mut prev = None;
                    for (i, &sample) in self.history.iter().rev().enumerate() {
                        let p = pos2(
                            r.right() - 6. - (r.width() - 12.) * i as f32 / 59.,
                            r.bottom() - 5. - sample / high * 38.,
                        );
                        if let Some(q) = prev {
                            ui.painter()
                                .line_segment([p, q], Stroke::new(1.75_f32, GREEN));
                        }
                        prev = Some(p)
                    }
                    for (i, m) in metrics.iter().enumerate() {
                        if let Some(issue) = m.issue {
                            ui.colored_label(
                                PEACH,
                                trf!(
                                    "Screen {}   •   {}",
                                    "Экран {}   •   {}",
                                    i + 1,
                                    issue.title()
                                ),
                            );
                            if !m.warning.is_empty() && issue.terminal() {
                                label(ui, &m.warning);
                            }
                            continue;
                        }
                        label(
                            ui,
                            trf!(
                                "{}  •  {}  •  target {:.1} Mbps  •  received {:.1} Mbps  •  PC {} / Quest {} of {} fps  •  queue {} ms  •  dropped {}",
                                "{}  •  {}  •  цель {:.1} Мбит/с  •  приём {:.1} Мбит/с  •  ПК {} / Quest {} из {} к/с  •  очередь {} мс  •  пропуски {}",
                                if s.pcvr {
                                    trf!(
                                        "Stereo  •  hands tracked {}",
                                        "Стерео  •  рук в кадре {}",
                                        m.optical
                                    )
                                } else {
                                    trf!("Screen {}", "Экран {}", i + 1)
                                },
                                m.encoder,
                                m.kbps as f32 / 1000.,
                                m.received_kbps as f32 / 1000.,
                                m.sent_fps,
                                m.decoder_fps,
                                m.target_fps,
                                m.backlog_ms,
                                m.drops
                            ),
                        );
                        if s.pcvr && m.delivery_ms != 0 {
                            label(
                                ui,
                                trf!(
                                    "Frame delivery with ACK p95 ≈ {} ms  •  dropped on PC per second {}  •  stream resets {}",
                                    "Доставка кадра с подтверждением p95 ≈ {} мс  •  пропущено на ПК за секунду {}  •  сбросов потока {}",
                                    m.delivery_ms,
                                    m.skipped,
                                    m.resets
                                ),
                            );
                        }
                        if !m.warning.is_empty() {
                            ui.colored_label(PEACH, &m.warning);
                        }
                    }
                }
            }
            if !s.note.is_empty() {
                ui.colored_label(PEACH, s.note.clone());
            }
        });
    }
    fn quality(&mut self, ui: &mut Ui, active: bool) {
        if active {
            ui.colored_label(
                PEACH,
                tr(
                    "Stop sharing to change the encoder.",
                    "Чтобы изменить кодирование, остановите показ.",
                ),
            );
        }
        ui.add_enabled_ui(!active,|ui|{
            card(ui,|ui|{
                title(ui,tr("H.264 encoding", "Кодирование H.264"));
                ui.horizontal_wrapped(|ui|{
                    for b in [Backend::Cpu,Backend::Nvidia,Backend::Amd,Backend::Intel]{
                        ui.selectable_value(&mut self.prefs.backend,b,b.name());
                    }
                });
                let p=&mut self.prefs;
                if p.backend==Backend::Cpu{label(ui,tr("Built-in CPU encoding. Start with 1600 pixels and 30 fps.", "Встроенное кодирование на процессоре. Начните с 1600 пикселей и 30 кадров/с."));}
                else{
                    file_row(ui,&mut p.tools.ffmpeg,"FFmpeg","ffmpeg.exe");
                    label(ui,tr("Use FFmpeg with the selected hardware encoder. OrbitDesk falls back to OpenH264 on error.", "Нужна сборка FFmpeg с выбранным аппаратным кодировщиком. При ошибке включится OpenH264."));
                }
                if p.backend==Backend::Nvidia{
                    ui.checkbox(&mut p.graphics_capture,tr("GPU capture on Windows • D3D11", "Захват Windows на видеокарте • D3D11"));
                    if !p.graphics_capture{ui.checkbox(&mut p.dxgi,tr("Desktop Duplication for a single unscaled monitor", "Desktop Duplication при одном мониторе без масштабирования"));}
                    ui.horizontal_wrapped(|ui| {
                        for (title,res,fps,bitrate) in [("Wi-Fi  •  60",2560,60,32),(tr("Crisp text  •  72", "Чёткий текст  •  72"),3440,72,56),(tr("Motion  •  90", "Движение  •  90"),2560,90,54)] {
                            if ui.selectable_label(p.res==res && p.fps==fps && p.rate==bitrate && p.graphics_capture,title).clicked(){
                                (p.res,p.fps,p.rate,p.graphics_capture,p.adaptive)=(res,fps,bitrate,true,true);
                            }
                        }
                    });
                }
                ui.separator();
                ui.horizontal_wrapped(|ui|{ui.label(tr("Long edge", "Длинная сторона"));for n in [1280,1600,1920,2560,3440,3840]{ui.selectable_value(&mut p.res,n,n.to_string());}});
                ui.horizontal_wrapped(|ui|{ui.label(tr("Frames per second", "Кадров в секунду"));for n in [24,30,45,60,72,90]{ui.selectable_value(&mut p.fps,n,n.to_string());}});
                ui.add(egui::Slider::new(&mut p.rate,3..=80).suffix(tr(" Mbps", " Мбит/с")).text(tr("Main screen", "Основной экран")));
                ui.checkbox(&mut p.adaptive,tr("Reduce bitrate during network congestion", "Снижать битрейт при перегрузке сети"));
                label(ui, if p.backend==Backend::Cpu{tr("Side screens up to 1280 pixels and 30 fps.", "Боковые экраны до 1280 пикселей и 30 к/с.")}else{tr("Side screens up to 1920 pixels, 36 fps and 16 Mbps. Static desktops may use fewer frames.", "Боковые экраны до 1920 пикселей, 36 к/с и 16 Мбит/с. На неподвижном рабочем столе частота захвата может снижаться.")});
            });
        });
        card(ui, |ui| {
            title(ui, tr("Local settings", "Локальные настройки"));
            ui.checkbox(
                &mut self.prefs.auto_wait,
                tr(
                    "Listen for Quest connections on startup",
                    "Ждать подключения Quest при запуске OrbitDesk",
                ),
            );
            label(
                ui,
                tr(
                    "Saves quality, audio and tool paths. Input permissions, pairing codes and window selections are temporary.",
                    "Сохраняются качество, звук и пути к инструментам. Разрешение на ввод, код сопряжения и выбор окон не сохраняются.",
                ),
            );
            if action(ui, tr("Save", "Сохранить"), GREEN) {
                self.notice = self
                    .prefs
                    .save()
                    .map(|_| tr("Settings saved", "Настройки сохранены").into())
                    .unwrap_or_else(|e| e.to_string());
            }
        });
    }
    fn mirror(&mut self, ui: &mut Ui) {
        card(ui, |ui| {
            ui.horizontal(|ui| {
                title(ui, tr("Left eye • OrbitDesk", "Левый глаз • OrbitDesk"));
                if self.image.is_some() && ui.button(tr("Pop out", "В отдельное окно")).clicked()
                {
                    self.popped = true;
                }
            });
            if let Some(t) = &self.image {
                let b = vec2(ui.available_width(), 315.);
                ui.allocate_ui_with_layout(
                    b,
                    Layout::centered_and_justified(egui::Direction::TopDown),
                    |ui| {
                        ui.add(egui::Image::new(t).fit_to_exact_size(fit(t.size_vec2(), b)));
                    },
                );
            } else {
                label(
                    ui,
                    tr(
                        "Allow “Headset view” before sharing, then enable mirroring in the Quest menu. Only the OrbitDesk scene is shown. Quest system windows stay private.",
                        "Разрешите «Вид из шлема» до начала показа. В шлеме откройте меню и включите трансляцию. Передаётся только сцена OrbitDesk, без системных окон Quest.",
                    ),
                );
            }
        });
        card(ui, |ui| {
            title(
                ui,
                tr(
                    "Other Quest apps • scrcpy",
                    "Другие приложения Quest • scrcpy",
                ),
            );
            label(
                ui,
                tr(
                    "Use only your own device already connected via wireless ADB. Enter the address and port from adb devices. Remote control is disabled.",
                    "Только для своего устройства, уже подключённого по беспроводному ADB. Введите адрес с портом из adb devices. Управление устройством отключено.",
                ),
            );
            file_row(ui, &mut self.prefs.tools.scrcpy, "scrcpy", "scrcpy.exe");
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.wireless)
                        .hint_text(tr("IP:port or serial number", "IP:порт или серийный номер"))
                        .desired_width(240.),
                );
                if self.scrcpy.is_none() {
                    if action(ui, tr("Open", "Открыть"), GREEN) {
                        match tools::cast(&self.prefs.tools.scrcpy, &self.wireless) {
                            Ok(c) => {
                                self.scrcpy = Some(c);
                                self.notice.clear();
                            }
                            Err(e) => self.notice = e.to_string(),
                        }
                    }
                } else if action(ui, tr("Stop", "Остановить"), CORAL) {
                    self.stop_scrcpy()
                }
            });
        });
    }
    fn stop_scrcpy(&mut self) {
        if let Some(mut c) = self.scrcpy.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
    fn in_pcvr(&self) -> bool {
        self.active() && self.host.as_ref().is_some_and(|h| h.live.lock().pcvr)
    }
    fn check_vr(&mut self) {
        self.vr_runtime = crate::pcvr::runtime::detect().map_err(|e| format!("{e:#}"));
        if let Ok(vr) = &self.vr_runtime
            && !self.prefs.tools.openvr.is_file()
            && vr.api().is_file()
        {
            self.prefs.tools.openvr = vr.api();
        }
    }
    fn start_vr(&mut self) -> anyhow::Result<()> {
        self.pending = Pending::None;
        anyhow::ensure!(
            !self.active() && !self.overlay.as_ref().is_some_and(Overlay::running),
            tr(
                "Stop sharing or close the OpenVR tab first",
                "Сначала остановите показ или вкладку OpenVR"
            )
        );
        let vr = crate::pcvr::runtime::detect()?;
        vr.ready()?;
        let lan = self.interfaces.get(self.nic).cloned().ok_or_else(|| {
            anyhow::anyhow!(tr(
                "Select a local network adapter",
                "Выберите адаптер локальной сети"
            ))
        })?;
        self.input = false;
        self.notice.clear();
        self.history.clear();
        self.bytes = 0;
        self.sample = Instant::now();
        self.image = None;
        let host = Host::start(
            &self.runtime,
            Share {
                pcvr: Some(self.prefs.pcvr_rate),
                game_rate: None,
                game_video: self.prefs.game_video(),
                plans: vec![],
                lan,
                name: "OrbitDesk · SteamVR".into(),
                reconnect: self.prefs.reconnect,
                audio: self.prefs.audio,
                mirror: false,
                input: false,
            },
        );
        host.live.lock().emulate_touch = self.prefs.emulate_touch;
        self.host = Some(host);
        self.page = Page::Home;
        Ok(())
    }
    fn vr_video(&mut self, ui: &mut Ui, active: bool) {
        let before = (self.prefs.pcvr_rate, self.prefs.pcvr_auto);
        let p = &mut self.prefs;
        ui.horizontal_wrapped(|ui| {
            title(ui, tr("SteamVR video", "Видео SteamVR"));
            label(
                ui,
                trf!(
                    "{} × {} per eye   •   {} Hz",
                    "{} × {} на глаз   •   {} Гц",
                    orbit_pcvr::WIDTH / 2,
                    orbit_pcvr::HEIGHT,
                    orbit_pcvr::HZ
                ),
            );
        });
        ui.add_space(5.);
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(!active, |ui| {
                ui.selectable_value(&mut p.pcvr_hevc, true, "H.265  •  HEVC");
                ui.selectable_value(&mut p.pcvr_hevc, false, "H.264");
            });
            if active {
                label(
                    ui,
                    tr(
                        "Select a codec before connecting.",
                        "Кодек можно сменить до подключения.",
                    ),
                );
            }
        });
        let max = orbit_pcvr::rate_limit(p.pcvr_hevc);
        p.pcvr_rate = p.pcvr_rate.clamp(orbit_pcvr::MIN_MBPS, max);
        ui.horizontal_wrapped(|ui| {
            ui.label(tr("Limit", "Лимит"));
            ui.add(
                egui::Slider::new(&mut p.pcvr_rate, orbit_pcvr::MIN_MBPS..=max)
                    .suffix(tr(" Mbps", " Мбит/с")),
            );
            ui.checkbox(
                &mut p.pcvr_auto,
                tr("Adapt to Wi-Fi", "Адаптировать к Wi-Fi"),
            );
        });
        ui.horizontal_wrapped(|ui| {
            for (name, target) in [
                (tr("Saver", "Экономный"), 70),
                (tr("Clear", "Чёткий"), orbit_pcvr::BALANCED_MBPS),
                (tr("Max", "Максимум"), max),
            ] {
                if ui
                    .selectable_label(p.pcvr_rate == target, format!("{name}  {target}"))
                    .clicked()
                {
                    p.pcvr_rate = target;
                }
            }
            if ui.button(tr("Save", "Сохранить")).clicked() {
                self.notice = p
                    .save()
                    .map(|_| tr("OrbitDesk settings saved", "Настройки OrbitDesk сохранены").into())
                    .unwrap_or_else(|e| e.to_string());
            }
        });
        if before != (p.pcvr_rate, p.pcvr_auto)
            && let Some(host) = &self.host
        {
            host.live.lock().video_override = Some((p.pcvr_rate, p.pcvr_auto));
        }
    }
    fn vr(&mut self, ui: &mut Ui, active: bool) {
        let pcvr = self.in_pcvr();
        let overlay = self.overlay.as_ref().is_some_and(Overlay::running);
        card(ui, |ui| {
            let previous = self.prefs.emulate_touch;
            ui.horizontal_wrapped(|ui| {
                title(ui, tr("Hand tracking", "Свободные руки"));
                ui.selectable_value(
                    &mut self.prefs.emulate_touch,
                    false,
                    tr("SteamVR hands", "Руки SteamVR"),
                );
                ui.selectable_value(
                    &mut self.prefs.emulate_touch,
                    true,
                    tr("Emulate Touch", "Имитация Touch"),
                );
            });
            if previous != self.prefs.emulate_touch {
                if let Some(h) = &self.host {
                    h.live.lock().emulate_touch = self.prefs.emulate_touch;
                }
                if let Err(e) = self.prefs.save() {
                    self.notice = e.to_string();
                }
            }
            label(
                ui,
                if self.prefs.emulate_touch {
                    tr(
                        "For games that use buttons and sticks. Your hands act as Touch controllers.",
                        "Для игр с кнопками и стиками. Свободные руки работают как контроллеры Touch.",
                    )
                } else {
                    tr(
                        "Show both palms before starting a game. For calibration, pinch your right thumb and pinky for 1 s.",
                        "Покажите ладони до запуска игры. Для подстройки соедините большой палец с мизинцем справа на 1 с.",
                    )
                },
            );
        });
        self.finger_status(ui, pcvr);
        card(ui, |ui| self.vr_video(ui, active));
        if self
            .vr_runtime
            .as_ref()
            .is_ok_and(|rt| rt.openxr_valve == Some(false))
        {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    PEACH,
                    tr(
                        "A different OpenXR runtime is selected.",
                        "Для OpenXR выбрана другая среда.",
                    ),
                );
                label(
                    ui,
                    tr(
                        "The runtime matters for OpenXR games. Maestro uses SteamVR Input.",
                        "Выбор среды важен для игр OpenXR. В Maestro используется SteamVR Input.",
                    ),
                );
                if ui.small_button(tr("Check", "Проверить")).clicked() {
                    self.check_vr();
                }
            });
        }
        if pcvr {
            self.stats(ui);
            card(ui, |ui| {
                title(ui, tr("Touch and hands", "Touch и руки"));
                label(
                    ui,
                    tr(
                        "Put Touch down and open your palms. Pinch your index finger for trigger or middle finger for grip.",
                        "Отложите Touch и раскройте ладони. Сведите большой палец с указательным для курка, со средним для хвата.",
                    ),
                );
                label(
                    ui,
                    tr(
                        "Pinch your left pinky or press Menu to toggle the SteamVR dashboard. Hold for 1 s to return to your monitors. In Emulate Touch, pinch your ring finger for A/X, move it for stick input, or tap your right pinky for B. Hold the right pinky pinch for 1 s to align hands and wrists.",
                        "Левый мизинец или кнопка меню открывает и закрывает SteamVR. Удержание 1 с возвращает к мониторам. В режиме «Имитация Touch» безымянный даёт A/X, с движением — стик, правый мизинец коротко — B. Для положения и поворота кистей удерживайте щипок с правым мизинцем 1 с.",
                    ),
                );
                if ui
                    .button(tr("Retry SteamVR", "Повторить запуск SteamVR"))
                    .clicked()
                {
                    self.notice = tools::steamvr()
                        .err()
                        .map(|e| e.to_string())
                        .unwrap_or_default();
                }
            });
        } else {
            card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    title(ui, tr("SteamVR only", "Только SteamVR"));
                    if ui
                        .small_button(tr("Refresh status", "Обновить статус"))
                        .clicked()
                    {
                        self.check_vr();
                    }
                });
                let result = self.vr_runtime.clone();
                let mut can_start = false;
                match result {
                    Err(err) => {
                        ui.colored_label(PEACH, err);
                    }
                    Ok(vr) => {
                        can_start = vr.ready().is_ok();
                        if can_start {
                            ui.colored_label(
                                GREEN,
                                tr(
                                    "OrbitDesk driver registered in SteamVR",
                                    "Драйвер OrbitDesk зарегистрирован в SteamVR",
                                ),
                            );
                        } else if let Err(e) = vr.ready() {
                            ui.colored_label(PEACH, e.to_string());
                        }
                        if !vr.installed && vr.present() && !vr.different && !active && !overlay {
                            if action(ui, tr("Add driver", "Добавить драйвер"), GREEN)
                            {
                                self.notice=vr.register(true).map(|_|tr("Driver added. Close SteamVR before the first connection.", "Драйвер добавлен. Закройте SteamVR перед первым подключением.").into()).unwrap_or_else(|e|e.to_string());
                                self.check_vr();
                            }
                            label(
                                ui,
                                tr(
                                    "SteamVR will load this driver at startup. You can unregister it below.",
                                    "Драйвер будет загружаться вместе со SteamVR. Удалить его можно ниже.",
                                ),
                            );
                        }
                    }
                }
                ui.add_space(5.);
                label(
                    ui,
                    tr(
                        "Connect here without desktop access. Choose Home on the left to switch between modes.",
                        "Здесь можно подключиться без доступа к рабочему столу. Для смены режимов выберите «Главная» слева.",
                    ),
                );
                label(
                    ui,
                    tr(
                        "SteamVR will start after approval on the PC and in Quest.",
                        "После подтверждения на ПК и в Quest SteamVR откроется автоматически.",
                    ),
                );
                ui.add_space(7.);
                ui.add_enabled_ui(!active && !overlay, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        egui::ComboBox::from_id_salt("pcvr_lan")
                            .width(275.)
                            .selected_text(
                                self.interfaces
                                    .get(self.nic)
                                    .map(|i| format!("{}   •   {}", i.ip, i.name))
                                    .unwrap_or(
                                        tr("No local IPv4 address", "Нет локального IPv4").into(),
                                    ),
                            )
                            .show_ui(ui, |ui| {
                                for (i, net) in self.interfaces.iter().enumerate() {
                                    ui.selectable_value(
                                        &mut self.nic,
                                        i,
                                        format!("{}   •   {}", net.ip, net.name),
                                    );
                                }
                            });
                        ui.checkbox(&mut self.prefs.audio, tr("PC audio", "Звук ПК"));
                    });
                    ui.add_space(5.);
                    ui.add_enabled_ui(can_start, |ui| {
                        if action(ui, tr("SteamVR only", "Только SteamVR"), GREEN) {
                            self.request_steam();
                        }
                    });
                });
                if active || overlay {
                    ui.colored_label(
                        PEACH,
                        tr(
                            "To switch from Desktop to SteamVR, open Home.",
                            "Для перехода из рабочего стола в SteamVR откройте главную страницу.",
                        ),
                    );
                }
            });
        }
        card(ui, |ui| {
            title(
                ui,
                tr("Desktop inside SteamVR", "Рабочий стол внутри SteamVR"),
            );
            label(
                ui,
                tr(
                    "Open this tab after connecting your headset. View a monitor over your game and enable the mouse separately.",
                    "Откройте вкладку после подключения шлема. Можно показать монитор поверх игры и включить мышь отдельно.",
                ),
            );
            file_row(ui, &mut self.prefs.tools.openvr, "OpenVR", "openvr_api.dll");
            let running = self.overlay.as_ref().is_some_and(Overlay::running);
            let monitors: Vec<_> = self.sources.iter().filter(|s| s.is_monitor()).collect();
            ui.add_enabled_ui(!running, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for (i, m) in monitors.iter().enumerate() {
                        ui.selectable_value(&mut self.vr_monitor, i, &m.label);
                    }
                });
                ui.checkbox(
                    &mut self.vr_input,
                    tr(
                        "Control the mouse with a SteamVR controller",
                        "Управлять мышью с контроллера SteamVR",
                    ),
                );
            });
            if let Some(overlay) = &self.overlay {
                ui.colored_label(PEACH, overlay.note.lock().clone());
            }
            if running {
                if action(ui, tr("Close tab", "Закрыть вкладку"), CORAL)
                    && let Some(overlay) = &self.overlay
                {
                    overlay.shutdown();
                }
            } else if active && !pcvr {
                label(
                    ui,
                    tr(
                        "Press B or Y in the headset and select SteamVR. If it is missing, stop sharing and click “Connect Quest”.",
                        "В шлеме нажмите B или Y, затем SteamVR. Если кнопки нет, остановите показ и нажмите «Подключить Quest».",
                    ),
                );
            } else if let Some(source) = monitors.get(self.vr_monitor)
                && action(ui, tr("Open tab", "Запустить вкладку"), GREEN)
            {
                match Overlay::start(
                    self.prefs.tools.openvr.clone(),
                    (*source).clone(),
                    self.vr_input,
                ) {
                    Ok(o) => {
                        if self.idle_listener() {
                            self.stop();
                        }
                        self.overlay = Some(o);
                        self.notice.clear();
                    }
                    Err(e) => self.notice = e.to_string(),
                }
            }
        });
        if !active && !overlay {
            card(ui, |ui| {
                ui.collapsing(tr("Other connections and driver settings", "Другие подключения и управление драйвером"),|ui|{
                    label(ui,tr("For Steam Link or ALVR, first connect your headset in that app.", "Для Steam Link или ALVR сначала подключите шлем в соответствующем приложении."));
                    file_row(ui,&mut self.prefs.tools.alvr,"ALVR","*.exe");
                    ui.horizontal_wrapped(|ui|{
                        if ui.button(tr("Open ALVR", "Открыть ALVR")).clicked(){
                            self.notice=tools::alvr(&self.prefs.tools.alvr).map(|_|tr("ALVR started", "ALVR запущен").into()).unwrap_or_else(|e|e.to_string());
                        }
                        if ui.button(tr("Open SteamVR", "Открыть SteamVR")).clicked(){
                            self.notice=tools::steamvr().map(|_|tr("Request sent to Steam", "Запрос отправлен Steam").into()).unwrap_or_else(|e|e.to_string());
                        }
                    });
                    if let Ok(vr)=self.vr_runtime.clone() && vr.installed {
                        label(ui,trf!("Driver   •   {}", "Драйвер   •   {}",vr.package.display()));
                        if ui.button(tr("Unregister OrbitDesk from SteamVR", "Снять регистрацию OrbitDesk в SteamVR")).clicked(){
                            self.notice=vr.register(false).map(|_|tr("Driver unregistered. Restart SteamVR to apply the change.", "Регистрация снята. Изменения вступят в силу при перезапуске SteamVR.").into()).unwrap_or_else(|e|e.to_string());
                            self.check_vr();
                        }
                    }
                });
            });
        }
    }
    fn popout(&mut self, ctx: &egui::Context) {
        if !self.popped {
            return;
        }
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("mirror-window"),
            egui::ViewportBuilder::default()
                .with_title(tr("OrbitDesk • Headset view", "OrbitDesk • Вид из шлема"))
                .with_inner_size([840., 540.]),
            |ctx, _| {
                if ctx.input(|i| i.viewport().close_requested()) {
                    self.popped = false
                }
                egui::CentralPanel::default()
                    .frame(Frame::new().fill(Color::BLACK))
                    .show(ctx, |ui| {
                        ui.centered_and_justified(|ui| {
                            if let Some(t) = &self.image {
                                let size = fit(t.size_vec2(), ui.available_size());
                                ui.add(egui::Image::new(t).fit_to_exact_size(size));
                            } else {
                                ui.label(tr("Stream paused", "Трансляция приостановлена"));
                            }
                        });
                    });
            },
        );
    }
}
fn fit(texture: egui::Vec2, max: egui::Vec2) -> egui::Vec2 {
    texture * (max.x / texture.x).min(max.y / texture.y)
}
fn file_row(ui: &mut Ui, path: &mut PathBuf, text: &str, filter: &str) {
    ui.horizontal_wrapped(|ui| {
        if ui.button(trf!("Choose {text}", "Выбрать {text}")).clicked()
            && let Some(file) = tools::select(text, filter)
        {
            *path = file;
        }
        let label = path
            .file_name()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| tr("No file selected", "Файл не выбран").into());
        ui.label(RichText::new(label).color(SUB))
            .on_hover_text(path.display().to_string());
    });
}
impl eframe::App for Desk {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if let Some(route) = self.instance.as_ref().and_then(Instance::take) {
            self.route(ctx, route);
        }
        if windows::panic_key() {
            self.stop_all(ctx);
        }
        let overlay = self.overlay.as_ref().is_some_and(Overlay::running);
        self.apply_pending(overlay);
        let active = self.active();
        if let Some(c) = &mut self.scrcpy
            && let Ok(Some(status)) = c.try_wait()
        {
            self.scrcpy = None;
            if !status.success() {
                self.notice = tr(
                    "scrcpy failed. Check the address in adb devices and verify access.",
                    "scrcpy завершился с ошибкой. Сверьте адрес с adb devices и проверьте доступ.",
                )
                .into();
            }
        }
        let mut pairing = false;
        if let Some(h) = &self.host {
            let mut s = h.live.lock();
            pairing = matches!(s.phase, Phase::Verify(..) | Phase::Waiting(_));
            if pairing || std::mem::take(&mut s.changed_mode) {
                if self.page != Page::Cast
                    && (pairing || matches!(self.page, Page::Desk | Page::Vr))
                {
                    self.page = Page::Home;
                }
                self.notice.clear();
                self.history.clear();
                self.bytes = 0;
                self.sample = Instant::now();
            }
            if self.pending != Pending::Apply {
                self.input = active && *h.input.borrow();
            }
            if active && matches!(s.phase, Phase::Reconnecting(..)) {
                self.history.clear();
                self.bytes = 0;
                self.sample = Instant::now();
            }
            if s.casting && !s.paused && active && (self.popped || self.page == Page::Mirror) {
                if let Some((when, img)) = s.last_cast.take() {
                    self.image_at = Some(when);
                    if let Some(t) = &mut self.image {
                        t.set(img, egui::TextureOptions::LINEAR)
                    } else {
                        self.image =
                            Some(ctx.load_texture("desk-eye", img, egui::TextureOptions::LINEAR));
                    }
                }
            } else {
                self.image = None
            }
        }
        if self
            .image_at
            .is_some_and(|t| t.elapsed() > Duration::from_secs(2))
        {
            self.image = None;
            self.image_at = None;
        }
        self.draw(ctx, active, overlay, pairing);
    }
    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        self.stop();
        self.stop_scrcpy();
        if let Some(o) = &self.overlay {
            o.shutdown();
        }
    }
}
impl Desk {
    fn sync_cast(&mut self, ctx: &egui::Context) {
        let desktop = self.host.as_ref().and_then(|host| {
            let mut s = host.live.lock();
            let request = s.cast_requested.take();
            match s.phase {
                Phase::Connected(ip) if !s.pcvr => Some((
                    ip,
                    request.is_some_and(|t| t.elapsed() < Duration::from_secs(3)),
                )),
                _ => None,
            }
        });
        if let Some((ip, true)) = desktop {
            self.route(ctx, Route::Cast);
            self.receiver.request_from_desktop(ip);
        }
        self.receiver
            .update(ctx, self.page == Page::Cast, desktop.map(|p| p.0));
    }
    fn draw(&mut self, ctx: &egui::Context, active: bool, overlay: bool, pairing: bool) {
        self.sync_cast(ctx);
        if !self.receiver.fullscreen() {
            self.nav(ctx, pairing);
        }
        match self.page {
            Page::Home => self.home(ctx, overlay),
            Page::Cast => self.receiver.show(ctx),
            _ => self.preferences(ctx, active, overlay),
        }
        self.popout(ctx);
        let ms = if self.popped || self.page == Page::Mirror && self.image.is_some() {
            34
        } else if active || overlay || self.scrcpy.is_some() || self.receiver.status().active() {
            95
        } else {
            360
        };
        ctx.request_repaint_after(Duration::from_millis(ms));
    }
}
