//! Shared look and layout metrics for the launcher and integrated receiver.
use egui::{self, Color32 as Color, Stroke, vec2};

pub const BG: Color = Color::from_rgb(12, 17, 28);
pub const PANEL: Color = Color::from_rgb(22, 30, 46);
pub const RAIL: Color = Color::from_rgb(16, 23, 37);
pub const EDGE: Color = Color::from_rgb(44, 59, 80);
pub const INK: Color = Color::from_rgb(232, 239, 250);
pub const SUB: Color = Color::from_rgb(154, 174, 197);
pub const GREEN: Color = Color::from_rgb(115, 232, 201);
pub const PEACH: Color = Color::from_rgb(255, 182, 117);
pub const LILAC: Color = Color::from_rgb(174, 157, 254);
pub const CORAL: Color = Color::from_rgb(255, 131, 129);

pub fn style(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = PANEL;
    v.extreme_bg_color = BG;
    v.faint_bg_color = RAIL;
    v.override_text_color = Some(INK);
    v.selection.bg_fill = Color::from_rgb(33, 87, 82);
    v.selection.stroke = Stroke::new(1.5_f32, GREEN);
    v.widgets.inactive.bg_fill = EDGE;
    v.widgets.inactive.weak_bg_fill = EDGE;
    v.widgets.hovered.weak_bg_fill = Color::from_rgb(57, 78, 101);
    v.widgets.active.weak_bg_fill = Color::from_rgb(56, 100, 98);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, EDGE);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, SUB);
    v.hyperlink_color = GREEN;
    v.widgets.inactive.corner_radius = egui::CornerRadius::same(8);
    v.widgets.hovered.corner_radius = egui::CornerRadius::same(8);
    v.widgets.active.corner_radius = egui::CornerRadius::same(8);
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = vec2(10., 10.);
        s.spacing.button_padding = vec2(13., 8.);
        s.spacing.interact_size.y = 30.;
        s.spacing.slider_width = 160.;
        for (k, size) in [
            (egui::TextStyle::Body, 15.),
            (egui::TextStyle::Button, 15.),
            (egui::TextStyle::Small, 13.),
            (egui::TextStyle::Heading, 26.),
        ] {
            s.text_styles.insert(k, egui::FontId::proportional(size));
        }
    })
}
