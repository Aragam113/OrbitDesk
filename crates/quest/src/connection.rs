use super::*;
use orbit_wire::language::tr;
use orbit_wire::trf;
use orbit_wire::{Interruption, Quality};

#[derive(Default)]
pub(crate) struct StreamInfo {
    pub quality: Quality,
    pub hud: bool,
    pub display_hz: u16,
    pub render_fps: u16,
    pub layer_error: bool,
    pub issues: [Option<Interruption>; 3],
    pub drops: [u32; 3],
    pub backlog: [u16; 3],
    pub denied: bool,
    sent: Option<(u8, Quality)>,
}
impl Room {
    pub(super) fn poll_connection(&mut self) {
        if self.manifest.is_none() || self.practicing() {
            return;
        }
        if self.net.shared.declined.swap(false, Ordering::AcqRel) {
            self.tools.requested_at = None;
            self.stream.denied = true;
        }
        let mut visible = 0u8;
        let mut interrupted = false;
        for (i, p) in self.screens.iter().enumerate() {
            if p.is_some() {
                visible |= 1 << i;
            }
            let issue = self.net.shared.panels[i].lock().issue();
            if issue != self.stream.issues[i] {
                self.stream.issues[i] = issue;
                self.fps[i] = 0;
                self.stream.backlog[i] = 0;
                interrupted |= issue.is_some() && self.tools.stick_panel == i;
            }
        }
        if interrupted {
            if let Some(cmd) = self.pointer.release() {
                self.dispatch(cmd);
            }
            self.guard = true;
        }
        let update = (visible, self.stream.quality);
        if visible != 0
            && self.net.shared.panels_v2.load(Ordering::Relaxed)
            && self.stream.sent != Some(update)
        {
            self.stream.sent = Some(update);
            self.net.send(Client::View {
                visible,
                quality: self.stream.quality,
            });
        }
    }
    pub(super) fn network_page(&mut self, ui: &mut Ui, session: &Session) {
        if self.practicing() {
            title(ui, tr("Practice offline", "Тренировка без ПК"));
            caption(
                ui,
                tr(
                    "No stream in practice mode. Connect to a PC for statistics and quality controls.",
                    "Здесь нет сетевого потока. Подключитесь к компьютеру, чтобы увидеть статистику и выбрать качество.",
                ),
            );
            if button(ui, tr("Find PC", "К поиску"), true, 200.) {
                self.net.discover(None);
            }
            return;
        }
        let supported = self.net.shared.panels_v2.load(Ordering::Relaxed);
        ui.horizontal(|ui| {
            ui.add_enabled_ui(supported, |ui| {
                ui.horizontal(|ui| {
                    for (q, name) in [
                        (Quality::Native, tr("PC settings", "Как на ПК")),
                        (Quality::Balanced, tr("Balanced", "Баланс")),
                        (Quality::Saver, tr("Saver", "Экономия")),
                    ] {
                        if button(ui, name, q == self.stream.quality, 160.) {
                            self.stream.quality = q;
                        }
                    }
                });
            });
            if button(ui, tr("Statistics", "Статистика"), self.stream.hud, 155.) {
                self.stream.hud = !self.stream.hud;
            }
            if button(
                ui,
                tr("HD layer", "Слой HD"),
                self.settings.hd_layer && !self.stream.layer_error,
                140.,
            ) {
                self.settings.hd_layer = !self.settings.hd_layer || self.stream.layer_error;
                self.stream.layer_error = false;
                self.save();
            }
        });
        caption(
            ui,
            if !supported {
                tr(
                    "Update the PC app to version 0.3.0 or later to change quality.",
                    "Для изменения качества обновите приложение на ПК до 0.3.0.",
                )
            } else {
                match self.stream.quality {
                    Quality::Native => tr(
                        "Set limits on the PC. Hidden screens use no bandwidth.",
                        "Пределы задаются на ПК. Скрытые экраны не занимают канал.",
                    ),
                    Quality::Balanced => tr(
                        "Up to 30 fps and 75% of the PC bitrate. Good for reading.",
                        "До 30 кадров/с и 75 % битрейта ПК. Подходит для работы с текстом.",
                    ),
                    Quality::Saver => tr(
                        "Up to 20 fps and 45% of the PC bitrate. For busy Wi-Fi networks.",
                        "До 20 кадров/с и 45 % битрейта ПК. Для загруженной сети Wi-Fi.",
                    ),
                }
            },
        );
        for (i, p) in session.panels.iter().enumerate() {
            let (fps, limit) = self.stream.quality.limit(p.fps, p.bitrate_kbps);
            let name = p.label.chars().take(17).collect::<String>();
            let status = if self.screens[i].is_none() && supported {
                tr("Paused", "На паузе").to_string()
            } else if let Some(issue) = self.stream.issues[i] {
                issue.title().to_string()
            } else {
                trf!(
                    "{} of {} fps    •    {:.1} Mbps",
                    "{} из {} к/с    •    {:.1} Мбит/с",
                    self.fps[i],
                    fps,
                    self.net.bitrate(i)
                )
            };
            egui::Frame::new().fill(Color::from_rgb(27,41,60)).corner_radius(10.).inner_margin(10).show(ui,|ui|{
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing.y=4.;
                ui.horizontal(|ui|{
                    ui.colored_label(TEAL,format!("{}   {name}",i+1));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center),|ui|{ui.label(status);});
                });
                caption(ui,trf!("{} × {}     •     up to {:.1} Mbps     •     queue {} ms     •     dropped {}", "{} × {}     •     до {:.1} Мбит/с     •     очередь {} мс     •     пропуски {}",p.width,p.height,limit as f32/1000.,self.stream.backlog[i],self.stream.drops[i]));
            });
        }
        caption(
            ui,
            trf!(
                "RTT {} ms    •    Scene {} fps    •    Display {} Hz    •    {}",
                "RTT {} мс    •    Сцена {} к/с    •    Дисплей {} Гц    •    {}",
                self.net.shared.rtt.load(Ordering::Relaxed),
                self.stream.render_fps,
                self.stream.display_hz,
                if self.stream.layer_error {
                    tr("HD layer unavailable", "Слой HD недоступен")
                } else if self.settings.hd_layer {
                    tr("HD on focused screen", "Высокая чёткость в фокусе")
                } else {
                    tr("Standard rendering", "Обычный рендер")
                }
            ),
        );
    }
}
