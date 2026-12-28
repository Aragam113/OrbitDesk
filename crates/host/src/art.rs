//! Small scale-independent launcher artwork, drawn with the rest of the UI.
use super::*;
use egui::{Painter, Pos2, Shape, StrokeKind};

pub(super) fn logo(p: &Painter, c: Pos2, size: f32) {
    let teal = Stroke::new(size * 0.102, GREEN);
    p.circle_stroke(c, size * 0.365, teal);
    let at = |x, y| c + vec2(x, y) * size;
    p.add(Shape::convex_polygon(
        vec![
            at(-0.2, 0.11),
            at(-0.1, -0.11),
            at(0.2, -0.11),
            at(0.1, 0.11),
        ],
        INK,
        Stroke::NONE,
    ));
    p.circle_filled(at(0.257, -0.257), size * 0.17, RAIL);
    p.circle_filled(at(0.257, -0.257), size * 0.116, PEACH);
}

pub(super) fn icon(p: &Painter, c: Pos2, page: Page, tint: Color, size: f32) {
    let k = size / 24.;
    let pt = |x, y| c + vec2(x, y) * k;
    let s = Stroke::new(1.75 * k, tint);
    let line = |points: &[(f32, f32)]| {
        p.add(Shape::line(
            points.iter().map(|&(x, y)| pt(x, y)).collect(),
            s,
        ));
    };
    let frame = |x, y, w, h| {
        p.rect_stroke(
            Rect::from_center_size(pt(x, y), vec2(w, h) * k),
            2. * k,
            s,
            StrokeKind::Middle,
        );
    };
    match page {
        Page::Home => {
            for x in [-5., 5.] {
                for y in [-5., 5.] {
                    frame(x, y, 7., 7.);
                }
            }
        }
        Page::Desk => {
            frame(0., -2., 20., 13.);
            line(&[(0., 4.5), (0., 8.5)]);
            line(&[(-5., 8.5), (5., 8.5)]);
        }
        Page::Vr => {
            line(&[
                (-10., -3.),
                (-8., -5.),
                (8., -5.),
                (10., -3.),
                (10., 5.),
                (8., 7.),
                (4., 7.),
                (1., 4.),
                (-1., 4.),
                (-4., 7.),
                (-8., 7.),
                (-10., 5.),
                (-10., -3.),
            ]);
            line(&[(-5., -8.5), (5., -8.5)]);
            for x in [-5.5, 0., 5.5] {
                line(&[(x, -1.5), (x, 2.)]);
            }
        }
        Page::Cast => {
            line(&[
                (-10., -3.),
                (-10., -6.),
                (-8., -8.),
                (8., -8.),
                (10., -6.),
                (10., 6.),
                (8., 8.),
                (2., 8.),
            ]);
            let o = pt(-10., 8.);
            p.circle_filled(o, 1.4 * k, tint);
            for r in [5., 9.] {
                p.add(Shape::line(
                    (0..=14)
                        .map(|i| {
                            o + egui::Vec2::angled(-std::f32::consts::FRAC_PI_2 * i as f32 / 14.)
                                * r
                                * k
                        })
                        .collect(),
                    s,
                ));
            }
        }
        Page::Quality => {
            for (x, y) in [(-7., -4.), (0., 3.), (7., -2.)] {
                line(&[(x, -9.), (x, y - 2.5)]);
                p.circle_stroke(pt(x, y), 2.3 * k, s);
                line(&[(x, y + 2.5), (x, 9.)]);
            }
        }
        Page::Mirror => {
            for flip in [-1., 1.] {
                let points = (0..=22)
                    .map(|i| {
                        let x = i as f32 / 11. - 1.;
                        pt(x * 10.8, flip * 6.8 * (1. - x * x))
                    })
                    .collect();
                p.add(Shape::line(points, s));
            }
            p.circle_stroke(c, 3. * k, s);
        }
        Page::Install => {
            line(&[(0., -10.), (0., 3.)]);
            line(&[(-5., -2.), (0., 3.), (5., -2.)]);
            line(&[
                (-9., 3.),
                (-9., 7.),
                (-7., 9.),
                (7., 9.),
                (9., 7.),
                (9., 3.),
            ]);
        }
    }
}

pub(super) fn hero(p: &Painter, r: Rect, tint: Color) {
    p.rect_filled(r, 20., PANEL);
    let center = r.right_center() - vec2((r.width() * 0.219).min(r.height() * 0.95), 0.);
    let k = (r.width() / 790.).min(r.height() / 218.).min(1.35);
    let p = &p.with_clip_rect(p.clip_rect().intersect(r.shrink(2.)));
    let at = |x: f32, y: f32| center + vec2(x, y) * k;
    // A soft glow and thin, tilted orbit trails behind the headset.
    let mut glow = egui::Mesh::default();
    let steps = 48;
    glow.colored_vertex(center, tint.gamma_multiply(0.25));
    for n in 0..steps {
        let v = egui::Vec2::angled(n as f32 * std::f32::consts::TAU / steps as f32);
        glow.colored_vertex(at(v.x * 214., v.y * 145.), Color::TRANSPARENT);
        glow.add_triangle(0, n + 1, (n + 1) % steps + 1);
    }
    p.add(glow);
    for x in -12..=10 {
        for y in -6..=6 {
            let at = at(x as f32 * 16., y as f32 * 16.);
            if r.shrink(10.).contains(at) {
                p.circle_filled(at, 0.82 * k, tint.gamma_multiply(0.18));
            }
        }
    }
    let orbit = |angle: f32, a: f32, b: f32, tilt: f32| {
        let v = egui::Vec2::angled(angle);
        let x = a * v.x;
        let y = b * v.y;
        at(
            x * tilt.cos() - y * tilt.sin(),
            x * tilt.sin() + y * tilt.cos(),
        )
    };
    for (a, b, tilt, opacity) in [
        (194., 57., -0.31, 0.35),
        (169., 79., 0.24, 0.16),
        (133., 93., -0.42, 0.21),
    ] {
        let points = (0..108)
            .map(|i| orbit(i as f32 * std::f32::consts::TAU / 108., a, b, tilt))
            .collect();
        p.add(Shape::closed_line(
            points,
            Stroke::new(1.15 * k, tint.gamma_multiply(opacity)),
        ));
    }
    for (theta, color, radius) in [(2.64, tint, 4.), (5.41, LILAC, 4.2), (1.2, PEACH, 3.)] {
        let spot = orbit(theta, 194., 57., -0.31);
        p.circle_filled(spot, radius * k * 2., color.gamma_multiply(0.13));
        p.circle_filled(spot, radius * k, color);
    }
    for (x, y) in [(-128., -54.), (130., 36.), (71., -81.)] {
        let d = if x < 0. { 5. } else { 3. };
        p.line_segment([at(x - d, y), at(x + d, y)], Stroke::new(k, INK));
        p.line_segment([at(x, y - d), at(x, y + d)], Stroke::new(k, INK));
    }
    headset(p, center, k, tint);
    p.rect_stroke(
        r.shrink(2.),
        19.,
        Stroke::new(1_f32, tint.gamma_multiply(0.24)),
        StrokeKind::Inside,
    );
}

fn headset(p: &Painter, center: Pos2, k: f32, tint: Color) {
    let at = |x: f32, y: f32| center + vec2(x * 0.986 + y * 0.166, y * 0.986 - x * 0.166) * k;
    let shade = Color::from_rgb;
    let stroke = |width: f32, col: Color| Stroke::new(k * width, col);
    let poly = |coords: &[(f32, f32)], color| {
        p.add(Shape::convex_polygon(
            coords.iter().map(|&(x, y)| at(x, y)).collect(),
            color,
            Stroke::NONE,
        ));
    };
    // Two straps behind the shell. Their outline stays sharp across DPI scales.
    let band = |offset: f32, y: f32, radius: f32, depth: f32| {
        (0..=48)
            .map(|i| {
                let v = egui::Vec2::angled(std::f32::consts::PI * i as f32 / 48.);
                at(offset + v.x * radius, y - v.y * depth)
            })
            .collect()
    };
    p.add(Shape::line(
        band(15., 10., 87., 65.),
        stroke(24., shade(66, 86, 111)),
    ));
    p.add(Shape::line(
        band(15., 5., 87., 65.),
        stroke(19., shade(151, 178, 203)),
    ));
    p.add(Shape::line(
        band(15., -2., 87., 65.),
        stroke(3., shade(221, 237, 254)),
    ));
    poly(
        &[
            (-8., -63.),
            (13., -68.),
            (25., -63.),
            (13., -20.),
            (-16., -21.),
        ],
        shade(105, 135, 166),
    );
    poly(
        &[(-8., -63.), (14., -66.), (10., -26.), (-15., -28.)],
        shade(201, 218, 237),
    );
    // Superellipses model the rounded face and the recess for the nose.
    let shell = |cx: f32, cy: f32, w: f32, h: f32| {
        (0..96)
            .map(|i| {
                let v = egui::Vec2::angled(std::f32::consts::TAU * i as f32 / 96.);
                let f = |x: f32| x.abs().powf(0.57) * x.signum();
                let x = f(v.x);
                let y = f(v.y);
                let bridge = if y > 0. {
                    6. * (-x * x * 15.).exp()
                } else {
                    0.
                };
                at(cx + x * w, cy + y * h * (1. - 0.065 * x) - bridge + 2. * x)
            })
            .collect::<Vec<_>>()
    };
    let layer = |cx, cy, w, h, fill| {
        // Fan fill handles the shallow concavity under the visor.
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(at(cx, cy), fill);
        for (i, pos) in shell(cx, cy, w, h).into_iter().enumerate() {
            mesh.colored_vertex(pos, fill);
            mesh.add_triangle(0, i as u32 + 1, ((i as u32 + 1) % 96) + 1);
        }
        p.add(mesh);
    };
    layer(14., 4., 92., 48., shade(11, 19, 32));
    layer(10., 0., 91., 48., shade(41, 58, 79));
    layer(1., 5., 92., 47., shade(97, 121, 151));
    layer(-1., 1., 92., 47., shade(188, 210, 231));
    poly(
        &[
            (65., -15.),
            (102., -18.),
            (113., -13.),
            (115., 2.),
            (109., 10.),
            (62., 17.),
        ],
        shade(122, 151, 179),
    );
    poly(
        &[
            (65., -15.),
            (102., -18.),
            (112., -13.),
            (113., -3.),
            (107., 5.),
            (62., 12.),
        ],
        shade(222, 235, 247),
    );
    p.line_segment([at(87., -5.), at(99., -6.)], stroke(3., shade(40, 55, 78)));
    layer(-12., 9., 87., 46., shade(73, 96, 124));
    layer(-13., 7., 87., 46., shade(233, 245, 254));
    let contour = shell(-13., 7., 85.5, 44.5);
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(at(-33., -10.), Color::WHITE);
    for (i, &pos) in contour.iter().enumerate() {
        let t = ((pos.y - center.y) / (k * 100.) + 0.46).clamp(0., 1.);
        let mid = |a: f32, b: f32| (a + (b - a) * t) as u8;
        mesh.colored_vertex(
            pos,
            shade(mid(252., 164.), mid(254., 191.), mid(255., 222.)),
        );
        mesh.add_triangle(0, i as u32 + 1, (i as u32 + 1) % 96 + 1);
    }
    p.add(mesh);
    p.add(Shape::closed_line(
        contour,
        stroke(1.2, shade(225, 237, 253)),
    ));
    for (x, y, dx) in [(-64., 6., -1.), (-16., 4., 0.), (33., 6., 1.)] {
        let a = at(x - dx, y - 13.);
        let b = at(x + dx, y + 13.);
        for (w, color) in [
            (18., shade(156, 180, 207)),
            (15.8, shade(34, 49, 71)),
            (12.5, shade(10, 18, 33)),
        ] {
            p.line_segment([a, b], stroke(w, color));
            for pt in [a, b] {
                p.circle_filled(pt, k * w / 2., color);
            }
        }
        for d in [-1., 1.] {
            let c = at(x + d * dx * 0.8, y + d * 10.);
            p.circle_filled(c, 4.8 * k, shade(46, 68, 95));
            p.circle_filled(c, 3.3 * k, shade(7, 15, 28));
            p.circle_filled(
                c + vec2(-1., -1.) * k,
                1.3 * k,
                if d < 0. { tint } else { LILAC },
            );
        }
    }
    for (x, y) in [(-83., 26.), (53., 25.)] {
        p.circle_filled(at(x, y), 2.6 * k, shade(31, 43, 65));
    }
    p.line_segment(
        [at(-21., -26.), at(-11., -26.)],
        stroke(2., shade(71, 110, 130)),
    );
    p.line_segment([at(-19., -26.), at(-13., -26.)], stroke(2., GREEN));
}
