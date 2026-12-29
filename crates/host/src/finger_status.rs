//! Source indicator and driver acknowledgments. No raw poses or gameplay are saved.
use super::*;
use crate::pcvr::SessionReport;
use orbit_pcvr::ipc::HandStatus;
use orbit_wire::language::tr;
use orbit_wire::trf;

impl Desk {
    pub(super) fn finger_status(&self, ui: &mut Ui, current: bool) {
        let Some(host) = &self.host else {
            return;
        };
        let (report, paused) = {
            let s = host.live.lock();
            (s.last_vr, s.paused)
        };
        if !report.available() || (paused && current) {
            return;
        }
        card(ui, |ui| {
            if current {
                ui.columns(2, |cols| {
                    for (i, col) in cols.iter_mut().enumerate() {
                        let side = if i == 0 {
                            tr("Left", "Левая")
                        } else {
                            tr("Right", "Правая")
                        };
                        let hand = report.hands[i];
                        let h = hand.live;
                        let (text, color) = match h.source {
                            HandStatus::HAND => (tr("SteamVR hand", "рука SteamVR"), GREEN),
                            HandStatus::TOUCH => ("Touch", SUB),
                            HandStatus::EMULATED => {
                                (tr("Touch emulation", "имитация Touch"), PEACH)
                            }
                            HandStatus::REJECTED => (tr("skeleton error", "ошибка скелета"), CORAL),
                            _ => (tr("out of view", "вне поля зрения"), SUB),
                        };
                        col.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(side).strong());
                            ui.colored_label(color, text);
                        });
                        if h.measured() {
                            bars(col, h.bend);
                            col.label(
                                RichText::new(trf!(
                                    "Finger curl   {} of 5",
                                    "Сгибание пальцев   {} из 5",
                                    hand.changed()
                                ))
                                .size(13.)
                                .color(SUB),
                            );
                        }
                    }
                });
            } else {
                title(ui, tr("Last SteamVR session", "Последний сеанс SteamVR"));
                for row in summary(report) {
                    label(ui, row);
                }
            }
        });
    }
}
fn summary(report: SessionReport) -> Vec<String> {
    let mut rows = Vec::new();
    for (side, h) in [tr("Left", "Левая"), tr("Right", "Правая")]
        .into_iter()
        .zip(report.hands)
    {
        let status = if h.native || h.emulated {
            let mode = if h.native {
                tr("SteamVR hand", "рука SteamVR")
            } else {
                tr("Touch emulation", "имитация Touch")
            };
            trf!(
                "{mode}   •   fingers {} of 5   •   tracking losses {}",
                "{mode}   •   пальцы {} из 5   •   потери трекинга {}",
                h.changed(),
                h.gaps
            )
        } else if h.rejected {
            tr("driver rejected skeleton", "драйвер отклонил скелет").into()
        } else if h.touch {
            tr("Touch only", "только Touch").into()
        } else {
            tr("no driver data", "нет данных от драйвера").into()
        };
        rows.push(format!("{side}   •   {status}"));
    }
    if report.seconds > 0 {
        rows.push(trf!(
            "Average {:.0} fps   •   below 60 fps in {} of {} samples   •   stream resets {}",
            "В среднем {:.0} к/с   •   ниже 60 к/с в {} из {} замеров   •   сбросов потока {}",
            report.fps_total as f64 / f64::from(report.seconds),
            report.slow_seconds,
            report.seconds,
            report.resets
        ));
    }
    rows
}
fn bars(ui: &mut Ui, bend: [u32; 5]) {
    let (area, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), 26.), egui::Sense::hover());
    let pitch = area.width() / 5.;
    let labels = [
        tr("T", "Б"),
        tr("I", "У"),
        tr("M", "С"),
        tr("R", "Бз"),
        tr("P", "М"),
    ];
    for (i, b) in bend.into_iter().enumerate() {
        let x = area.min.x + pitch * i as f32;
        let y = area.center().y;
        ui.painter().text(
            pos2(x, y),
            egui::Align2::LEFT_CENTER,
            labels[i],
            egui::FontId::proportional(12.),
            SUB,
        );
        let width = (pitch - 23.).max(1.);
        let from = pos2(x + 17., y - 3.5);
        ui.painter()
            .rect_filled(Rect::from_min_size(from, vec2(width, 7.)), 3.5, EDGE);
        if b > 0 {
            ui.painter().rect_filled(
                Rect::from_min_size(from, vec2(width * (b as f32 / 100.), 7.)),
                3.5,
                GREEN,
            );
        }
    }
    response.on_hover_text(tr("Finger curl reported by the SteamVR driver. From left to right — thumb, index, middle, ring and pinky.", "Сгибание по данным драйвера SteamVR. Слева направо — большой, указательный, средний, безымянный, мизинец."));
}
