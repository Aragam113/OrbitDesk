//! A gaze reticle is intentional: it leaves both hands free for registration
//! and remains stable while the user changes a hand's rotation.
use super::*;
use crate::alignment::{Alignment, Mode};
use glam::Quat;

impl Room {
    pub(super) fn cancel_alignment(&mut self) {
        self.alignment.cancel();
        if self.align_plane.take().is_some() {
            self.ui_plane = None;
            self.laser = None;
        }
        // If a gesture closed the page on button-down, clear egui's
        // pressed state on a future pointer event outside the panel.
        if self.align_down {
            self.ui_down = true;
            self.cancel_ui = true;
        }
        self.align_down = false;
    }
    pub(super) fn align_panel(&mut self, head: Pose, seconds: f64) -> egui::FullOutput {
        let first = self.align_plane.is_none();
        let base = *self.align_plane.get_or_insert_with(|| {
            let mut plane = Plane::menu(head, false);
            let rot = head.rotation * Quat::from_rotation_x(0.135);
            plane.pose = Pose {
                position: head.position + rot * (Vec3::NEG_Z * 1.35),
                rotation: rot,
            };
            plane.size = Vec2::new(1.16, 1.16 * UI_HEIGHT / UI_WIDTH);
            plane
        });
        let strip = self.alignment.mode != Mode::Edit;
        let mut plane = base;
        let height = if strip { DOCK_HEIGHT } else { UI_HEIGHT };
        if strip {
            plane.size.y = base.size.y * height / UI_HEIGHT;
            plane.pose.position += base.pose.rotation * Vec3::Y * 0.095;
        }
        self.ui_plane = Some((plane, strip));
        let cursor = plane.hit(head).map(|p| {
            self.laser = Some(Laser {
                from: head.position,
                to: plane.point(p.uv),
                uv: p.uv,
                target: None,
            });
            pos2(p.uv.x * UI_WIDTH, p.uv.y * height)
        });
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(UI_WIDTH, UI_HEIGHT),
            )),
            time: Some(seconds),
            focused: true,
            ..Default::default()
        };
        let vp = raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
        vp.native_pixels_per_point = Some(1.5);
        vp.focused = Some(true);
        let away = pos2(-80., -80.);
        let pointer = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Default::default(),
        };
        if first {
            raw.events.push(egui::Event::PointerMoved(away));
            raw.events.push(pointer(away, false));
            self.ui_down = false;
            self.cancel_ui = false;
        }
        raw.events
            .push(egui::Event::PointerMoved(cursor.unwrap_or(away)));
        if self.alignment.down != self.align_down {
            self.align_down = self.alignment.down;
            raw.events
                .push(pointer(cursor.unwrap_or(away), self.align_down));
        }
        if cursor.is_none() {
            raw.events.push(egui::Event::PointerGone);
        }
        let ctx = self.egui.clone();
        let mut commit = false;
        let result = ctx.run(raw, |ctx| {
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(PANEL)
                        .inner_margin(if strip { 16 } else { 24 }),
                )
                .show(ctx, |ui| {
                    ui.spacing_mut().item_spacing = vec2(10., 10.);
                    if strip {
                        progress(ui, &mut self.alignment);
                    } else if matches!(editor(ui, &mut self.alignment), Some(true)) {
                        commit = true;
                    }
                });
        });
        if commit {
            self.save();
        }
        result
    }
}
fn progress(ui: &mut Ui, a: &mut Alignment) {
    ui.allocate_ui_with_layout(
        vec2(927., 82.),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            // Keep the entire prompt inside the toolbar crop.
            ui.allocate_ui_with_layout(
                vec2(540., 80.),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_min_width(540.);
                    if matches!(a.mode, Mode::Settle | Mode::Centre) {
                        ui.label(
                            RichText::new(if a.mode == Mode::Centre {
                                "Раскройте кисти в удобной позе и замрите"
                            } else {
                                "1 / 2   Раскройте ладони и замрите"
                            })
                            .size(23.)
                            .color(TEAL),
                        );
                        if !a.message.is_empty() {
                            caption(ui, a.message)
                        } else {
                            ui.add(
                                egui::ProgressBar::new(a.progress)
                                    .desired_width(515.)
                                    .fill(TEAL),
                            );
                        }
                    } else {
                        ui.label(
                            RichText::new(if a.turn_page {
                                "2 / 2   Повторите наклон кистей в игре"
                            } else {
                                "2 / 2   Совместите контуры с руками в игре"
                            })
                            .size(22.)
                            .color(TEAL),
                        );
                        caption(
                            ui,
                            if a.ready {
                                "Наведите точку на «Совпало» и сделайте щипок"
                            } else {
                                "Подержите ладони неподвижно"
                            },
                        );
                    }
                },
            );
            if a.mode == Mode::Match {
                ui.add_enabled_ui(a.ready, |ui| {
                    if button(ui, "Совпало", a.ready, 178.) {
                        a.accept();
                    }
                });
            } else {
                ui.add_space(188.);
            }
            if button(ui, "Отмена", false, 164.) {
                a.finish_step("");
            }
        },
    );
}

fn turns(ui: &mut Ui, a: &mut Alignment) {
    let t = a.draft.profile().turns;
    let target = a.target;
    let selected = |side: usize| target.includes(side);
    ui.horizontal(|ui| {
        caption(ui, "Оси игры");
        ui.add_space(9.);
        for (flag, text) in [(false, "Как Touch"), (true, "Ладонь")] {
            let enabled = (0..2).all(|i| !selected(i) || t[i].palm_axes == flag);
            if button(ui, text, enabled, 189.) {
                a.select_axes(flag);
            }
        }
        ui.add_space(81.);
        if button(ui, "Задать ноль", false, 278.) {
            a.tune(None);
        }
    });
    ui.separator();
    caption(ui, "Усиление поворота");
    ui.horizontal(|ui| {
        for (i, name) in ["1:1", "1,25×", "1,5×", "2×", "3×", "4×"]
            .iter()
            .enumerate()
        {
            let enabled = (0..2).all(|k| !selected(k) || t[k].level == i as u8);
            if button(ui, name, enabled, 142.) {
                a.tune(Some(i as u8));
            }
        }
    });
    ui.add_space(5.);
    caption(ui, "Поворот от нуля      На Quest  /  в SteamVR");
    ui.columns(2, |cols| {
        for (i, name) in ["Левая", "Правая"].iter().enumerate() {
            let value = if !t[i].centred() {
                "ноль не задан".to_owned()
            } else if let Some([from, to]) = a.angles[i] {
                format!("{from:.0}°  /  {to:.0}°")
            } else {
                "рука вне кадра".to_owned()
            };
            cols[i].horizontal(|ui| {
                ui.add_sized(
                    [124., 47.],
                    egui::Label::new(RichText::new(*name).size(21.).color(INK)),
                );
                ui.label(RichText::new(value).size(21.).strong().color(TEAL));
            });
        }
    });
}

fn editor(ui: &mut Ui, a: &mut Alignment) -> Option<bool> {
    let mut action = None;
    ui.horizontal(|ui| {
        title(
            ui,
            if a.turn_page {
                "Поворот кистей"
            } else {
                "Положение рук"
            },
        );
        ui.add_space(35.);
        if button(
            ui,
            if a.turn_page {
                "Положение"
            } else {
                "Поворот"
            },
            false,
            201.,
        ) {
            a.turn_page = !a.turn_page;
            a.message = "";
        }
        ui.add_space(22.);
        caption(ui, "Профиль");
        for (i, key) in ["1", "2", "3"].iter().enumerate() {
            if button(ui, key, a.draft.slot == i, 82.) {
                a.choose(i);
            }
        }
    });
    caption(
        ui,
        "Наведите точку поворотом головы. Для выбора соедините большой и указательный пальцы.",
    );
    ui.horizontal(|ui| {
        for (i, name) in ["Обе", "Левая", "Правая"].iter().enumerate() {
            if button(ui, name, a.target.scope == i, 127.) {
                a.target.scope = i;
                a.message = "";
            }
        }
        ui.add_space(22.);
        if button(
            ui,
            if a.turn_page {
                "Только угол"
            } else {
                "Совместить"
            },
            true,
            235.,
        ) {
            a.begin();
        }
        if button(
            ui,
            if a.turn_page {
                "Сброс угла"
            } else {
                "Сбросить"
            },
            false,
            202.,
        ) {
            if a.turn_page {
                a.reset_angles();
            } else {
                a.reset();
            }
        }
    });
    ui.separator();
    if a.turn_page {
        turns(ui, a);
    } else {
        ui.horizontal(|ui| {
            caption(ui, "Опора");
            for (w, name) in [(false, "Ладонь"), (true, "Запястье")] {
                if button(ui, name, a.draft.profile().wrist == w, 161.) {
                    a.pivot(w);
                }
            }
            ui.add_space(21.);
            caption(ui, "Шаг");
            for (fine, name) in [(false, "5 мм   /   2°"), (true, "1 мм   /   0,5°")] {
                if button(ui, name, a.fine == fine, 165.) {
                    a.fine = fine;
                }
            }
        });
        ui.separator();
        ui.columns(2, |cols| {
            caption(&mut cols[0], "Смещение, мм");
            caption(&mut cols[1], "Поворот, °");
            for (col, axis, label) in [
                (0, 2, "Дальше"),
                (1, 3, "Пальцы вверх"),
                (0, 1, "Выше"),
                (1, 4, "Вправо"),
                (0, 0, "Правее"),
                (1, 5, "Крен"),
            ] {
                cols[col].push_id(axis, |ui| {
                    ui.horizontal(|ui| {
                        let sign = if matches!(axis, 2 | 4) { -1. } else { 1. };
                        let values = a.draft.profile().hands.map(|h| {
                            if axis < 3 {
                                h.mm[axis] * sign
                            } else {
                                h.deg[axis - 3] * sign
                            }
                        });
                        let value = |v: f32| {
                            if v.abs() < 0.05 {
                                "0".into()
                            } else {
                                format!("{v:+.1}")
                            }
                        };
                        let text = match a.target.scope {
                            1 => value(values[0]),
                            2 => value(values[1]),
                            _ if (values[0] - values[1]).abs() < 0.1 => value(values[0]),
                            _ => "Л / П".to_owned(),
                        };
                        ui.add_sized(
                            [144., 48.],
                            egui::Label::new(RichText::new(label).size(19.)).truncate(),
                        );
                        if button(ui, "−", false, 75.) {
                            a.nudge(axis, -sign);
                        }
                        ui.add_sized(
                            [79., 48.],
                            egui::Label::new(RichText::new(text).size(19.).color(TEAL)).truncate(),
                        );
                        if button(ui, "+", false, 75.) {
                            a.nudge(axis, sign);
                        }
                    })
                });
            }
        });
    }
    ui.separator();
    caption(
        ui,
        if a.message.is_empty() && a.turn_page {
            "Для небольшого доворота попробуйте 1,5×. Выбор 1:1 отключает усиление."
        } else if a.message.is_empty() {
            "Поправка видна сразу. Если руки слишком близко, нажмите «+» у «Дальше»."
        } else {
            a.message
        },
    );
    ui.horizontal(|ui| {
        if button(ui, "Отменить", false, 220.) {
            action = Some(false);
        }
        ui.add_space(365.);
        if button(ui, "Сохранить", true, 280.) {
            action = Some(true);
        }
    });
    if let Some(save) = action {
        a.close(save);
    }
    action
}
