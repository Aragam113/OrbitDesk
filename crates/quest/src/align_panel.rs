//! A gaze reticle is intentional: it leaves both hands free for registration
//! and remains stable while the user changes a hand's rotation.
use super::*;
use crate::alignment::{Alignment, Mode};
use glam::Quat;
use orbit_wire::language::tr;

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
                                tr(
                                    "Open your hands comfortably and hold still",
                                    "Раскройте кисти в удобной позе и замрите",
                                )
                            } else {
                                tr(
                                    "1 / 2   Open both palms and hold still",
                                    "1 / 2   Раскройте ладони и замрите",
                                )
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
                                tr(
                                    "2 / 2   Match your wrist angle in the game",
                                    "2 / 2   Повторите наклон кистей в игре",
                                )
                            } else {
                                tr(
                                    "2 / 2   Align the outlines with the in-game hands",
                                    "2 / 2   Совместите контуры с руками в игре",
                                )
                            })
                            .size(22.)
                            .color(TEAL),
                        );
                        caption(
                            ui,
                            if a.ready {
                                tr(
                                    "Aim at “Aligned” and pinch to confirm",
                                    "Наведите точку на «Совпало» и сделайте щипок",
                                )
                            } else {
                                tr("Hold your palms still", "Подержите ладони неподвижно")
                            },
                        );
                    }
                },
            );
            if a.mode == Mode::Match {
                ui.add_enabled_ui(a.ready, |ui| {
                    if button(ui, tr("Aligned", "Совпало"), a.ready, 178.) {
                        a.accept();
                    }
                });
            } else {
                ui.add_space(188.);
            }
            if button(ui, tr("Cancel", "Отмена"), false, 164.) {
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
        caption(ui, tr("Game axes", "Оси игры"));
        ui.add_space(9.);
        for (flag, text) in [
            (false, tr("Touch axes", "Как Touch")),
            (true, tr("Palm", "Ладонь")),
        ] {
            let enabled = (0..2).all(|i| !selected(i) || t[i].palm_axes == flag);
            if button(ui, text, enabled, 189.) {
                a.select_axes(flag);
            }
        }
        ui.add_space(81.);
        if button(ui, tr("Set neutral", "Задать ноль"), false, 278.) {
            a.tune(None);
        }
    });
    ui.separator();
    caption(ui, tr("Rotation gain", "Усиление поворота"));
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
    caption(
        ui,
        tr(
            "Rotation from neutral      Quest  /  SteamVR",
            "Поворот от нуля      На Quest  /  в SteamVR",
        ),
    );
    ui.columns(2, |cols| {
        for (i, name) in [tr("Left", "Левая"), tr("Right", "Правая")]
            .iter()
            .enumerate()
        {
            let value = if !t[i].centred() {
                tr("neutral not set", "ноль не задан").to_owned()
            } else if let Some([from, to]) = a.angles[i] {
                format!("{from:.0}°  /  {to:.0}°")
            } else {
                tr("hand out of view", "рука вне кадра").to_owned()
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
                tr("Wrist rotation", "Поворот кистей")
            } else {
                tr("Hand position", "Положение рук")
            },
        );
        ui.add_space(35.);
        if button(
            ui,
            if a.turn_page {
                tr("Position", "Положение")
            } else {
                tr("Rotation", "Поворот")
            },
            false,
            201.,
        ) {
            a.turn_page = !a.turn_page;
            a.message = "";
        }
        ui.add_space(22.);
        caption(ui, tr("Profile", "Профиль"));
        for (i, key) in ["1", "2", "3"].iter().enumerate() {
            if button(ui, key, a.draft.slot == i, 82.) {
                a.choose(i);
            }
        }
    });
    caption(
        ui,
        tr(
            "Aim the dot with your head. Pinch your thumb and index finger to select.",
            "Наведите точку поворотом головы. Для выбора соедините большой и указательный пальцы.",
        ),
    );
    ui.horizontal(|ui| {
        for (i, name) in [
            tr("Both", "Обе"),
            tr("Left", "Левая"),
            tr("Right", "Правая"),
        ]
        .iter()
        .enumerate()
        {
            if button(ui, name, a.target.scope == i, 127.) {
                a.target.scope = i;
                a.message = "";
            }
        }
        ui.add_space(22.);
        if button(
            ui,
            if a.turn_page {
                tr("Angle only", "Только угол")
            } else {
                tr("Align", "Совместить")
            },
            true,
            235.,
        ) {
            a.begin();
        }
        if button(
            ui,
            if a.turn_page {
                tr("Reset angle", "Сброс угла")
            } else {
                tr("Reset", "Сбросить")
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
            caption(ui, tr("Origin", "Опора"));
            for (w, name) in [
                (false, tr("Palm", "Ладонь")),
                (true, tr("Wrist", "Запястье")),
            ] {
                if button(ui, name, a.draft.profile().wrist == w, 161.) {
                    a.pivot(w);
                }
            }
            ui.add_space(21.);
            caption(ui, tr("Step", "Шаг"));
            for (fine, name) in [
                (false, tr("5 mm   /   2°", "5 мм   /   2°")),
                (true, tr("1 mm   /   0.5°", "1 мм   /   0,5°")),
            ] {
                if button(ui, name, a.fine == fine, 165.) {
                    a.fine = fine;
                }
            }
        });
        ui.separator();
        ui.columns(2, |cols| {
            caption(&mut cols[0], tr("Offset, mm", "Смещение, мм"));
            caption(&mut cols[1], tr("Rotation, °", "Поворот, °"));
            for (col, axis, label) in [
                (0, 2, tr("Farther", "Дальше")),
                (1, 3, tr("Fingers up", "Пальцы вверх")),
                (0, 1, tr("Higher", "Выше")),
                (1, 4, tr("Right", "Вправо")),
                (0, 0, tr("To the right", "Правее")),
                (1, 5, tr("Roll", "Крен")),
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
                            _ => tr("L / R", "Л / П").to_owned(),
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
            tr(
                "For a small boost try 1.5×. Choose 1:1 to turn off rotation gain.",
                "Для небольшого доворота попробуйте 1,5×. Выбор 1:1 отключает усиление.",
            )
        } else if a.message.is_empty() {
            tr(
                "Preview changes live. If hands are too close, press “+” next to “Farther”.",
                "Поправка видна сразу. Если руки слишком близко, нажмите «+» у «Дальше».",
            )
        } else {
            a.message
        },
    );
    ui.horizontal(|ui| {
        if button(ui, tr("Cancel", "Отменить"), false, 220.) {
            action = Some(false);
        }
        ui.add_space(365.);
        if button(ui, tr("Save", "Сохранить"), true, 280.) {
            action = Some(true);
        }
    });
    if let Some(save) = action {
        a.close(save);
    }
    action
}
