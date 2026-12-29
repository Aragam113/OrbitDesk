//! Original desktop, editor and browser fixtures for the off-screen renderer.
//! Everything, including the small landscapes, is drawn locally.
use super::*;

const WHITE: u32 = 0xf2f6ff;
const DARK: u32 = 0x11182a;
const SUB: u32 = 0x273149;
const DIM: u32 = 0x9caecb;
const TEAL: u32 = 0x66eac6;
const BLUE: u32 = 0x76bdff;
fn color(c: u32) -> C {
    C::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}
fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_min_size(xy(x, y), vec2(w, h))
}
fn fill(p: &Painter, r: Rect, radius: u8, c: u32) {
    p.rect_filled(r, radius, color(c));
}
fn label(p: &Painter, x: f32, y: f32, s: &str, size: f32, c: u32) {
    p.text(
        xy(x, y),
        Align2::LEFT_CENTER,
        s,
        FontId::proportional(size),
        color(c),
    );
}
fn line(p: &Painter, a: (f32, f32), b: (f32, f32), w: f32, c: u32) {
    p.line_segment([xy(a.0, a.1), xy(b.0, b.1)], Stroke::new(w, color(c)));
}
fn solid(p: &Painter, points: &[(f32, f32)], c: u32) {
    p.add(egui::Shape::convex_polygon(
        points.iter().map(|&(x, y)| xy(x, y)).collect(),
        color(c),
        Stroke::NONE,
    ));
}
fn gradient(p: &Painter, r: Rect, a: u32, b: u32) {
    let mut m = egui::Mesh::default();
    for (pt, c) in [
        (r.left_top(), a),
        (r.right_top(), a),
        (r.right_bottom(), b),
        (r.left_bottom(), b),
    ] {
        m.colored_vertex(pt, color(c));
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(2, 3, 0);
    p.add(m);
}
fn landscape(parent: &Painter, r: Rect, theme: usize) {
    let p = &parent.with_clip_rect(r);
    let [zenith, sky, haze, mist, far, slope, near, shore] = [
        [
            0x102358, 0x765ad7, 0xff879f, 0xffc98b, 0x9e62ac, 0x5c4ba7, 0x243b80, 0x101f49,
        ],
        [
            0x116c94, 0x48c1bf, 0xffda91, 0xfff0c1, 0x5faab1, 0x228d97, 0x136884, 0x08324c,
        ],
        [
            0x784579, 0xed7763, 0xfab272, 0xffe6a3, 0xd9755b, 0x97495c, 0x51294e, 0x211e43,
        ],
        [
            0x0f1943, 0x375eba, 0x60dcdf, 0xa6ffdb, 0x5395be, 0x4054a5, 0x242c65, 0x10142b,
        ],
    ][theme % 4];
    let x = |q: f32| r.left() + r.width() * q;
    let y = |q: f32| r.top() + r.height() * q;
    let unit = r.height() / 900.;
    let band = |a, b, c, d| {
        gradient(
            p,
            Rect::from_min_max(xy(x(0.), y(a)), xy(x(1.), y(b))),
            c,
            d,
        )
    };
    band(0., 0.405, zenith, sky);
    band(0.405, 0.61, sky, haze);
    band(0.61, 0.74, haze, mist);
    band(0.74, 1., sky, shore);
    let mut seed = 1721 + theme as u32;
    let mut random = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 8) as f32 / 16777216.
    };
    for _ in 0..165 {
        let at = xy(x(random()), y(random() * 0.43));
        let scale = random();
        p.circle_filled(
            at,
            unit * (0.6 + 1.5 * scale),
            C::from_white_alpha((145. * scale) as u8),
        );
    }
    let sun = xy(
        x([0.613, 0.71, 0.39, 0.68, 0.49, 0.59][theme % 6]),
        y(if theme >= 4 { 0.33 } else { 0.48 }),
    );
    for n in (1..=16).rev() {
        p.circle_filled(
            sun,
            (81. + n as f32 * 9.) * unit,
            color(mist).gamma_multiply(0.031),
        );
    }
    p.circle_filled(sun, 81. * unit, color(0xffefbf));
    for _ in 0..28 {
        let u = random();
        let v = 0.36 + random() * 0.26;
        let width = (0.007 + random() * 0.14) * r.width();
        p.line_segment(
            [xy(x(u), y(v)), xy(x(u) + width, y(v))],
            Stroke::new(
                unit * (1. + 3. * random()),
                color(mist).gamma_multiply(0.26),
            ),
        );
    }
    // A ridge mesh with a different silhouette on each side of the lake.
    let ridge = |heights: &[f32], base: f32, top: u32, bottom: u32| {
        let mut mesh = egui::Mesh::default();
        for (i, &height) in heights.iter().enumerate() {
            let u = i as f32 / (heights.len() - 1) as f32;
            mesh.colored_vertex(xy(x(u), y(height)), color(top));
            mesh.colored_vertex(xy(x(u), y(base)), color(bottom));
            if i != 0 {
                let a = 2 * i as u32;
                mesh.add_triangle(a - 2, a - 1, a);
                mesh.add_triangle(a - 1, a + 1, a);
            }
        }
        p.add(mesh);
    };
    ridge(
        &[
            0.51, 0.47, 0.55, 0.57, 0.48, 0.54, 0.505, 0.57, 0.59, 0.56, 0.61, 0.565, 0.54, 0.575,
            0.48, 0.50, 0.405, 0.47, 0.52,
        ],
        0.74,
        far,
        haze,
    );
    ridge(
        &[
            0.59, 0.55, 0.47, 0.44, 0.36, 0.414, 0.476, 0.46, 0.54, 0.557, 0.59, 0.63, 0.66, 0.62,
            0.57, 0.53, 0.48, 0.49, 0.43, 0.48, 0.46,
        ],
        0.74,
        slope,
        far,
    );
    let facet = |pts: &[(f32, f32)], c| {
        solid(
            p,
            &pts.iter().map(|&(u, v)| (x(u), y(v))).collect::<Vec<_>>(),
            c,
        )
    };
    facet(
        &[(0.20, 0.36), (0.25, 0.414), (0.30, 0.476), (0.223, 0.435)],
        mist,
    );
    facet(&[(0.20, 0.36), (0.223, 0.435), (0.189, 0.418)], haze);
    facet(&[(0.20, 0.36), (0.182, 0.418), (0.15, 0.44)], far);
    facet(&[(0.35, 0.46), (0.40, 0.54), (0.37, 0.51)], haze);
    ridge(
        &[
            0.48, 0.54, 0.53, 0.595, 0.615, 0.66, 0.665, 0.699, 0.72, 0.74, 0.70, 0.66, 0.654, 0.6,
            0.58, 0.51, 0.525,
        ],
        0.74,
        near,
        slope,
    );
    band(0.739, 0.805, haze, far);
    band(0.805, 1., far, near);
    for _ in 0..132 {
        let a = random();
        let w = (random() * 0.071 + 0.001) * r.width();
        let sx = if random() < 0.45 {
            sun.x + (random() - 0.5) * a * 280. * unit
        } else {
            x(random())
        };
        let sy = y(0.742 + a * 0.23);
        p.line_segment(
            [xy(sx - w, sy), xy(sx + w, sy)],
            Stroke::new(
                (1.1 + 2.7 * random()) * unit,
                color(mist).gamma_multiply(0.44),
            ),
        );
    }
    for (side, end) in [(0., 0.42), (1., 0.35)] {
        let edge = |u: f32| 0.606 + 0.32 * u + 0.022 * (u * 11. + side).sin();
        let mut mesh = egui::Mesh::default();
        for i in 0..=125 {
            let u = i as f32 / 125.;
            let px = x((side - u * end).abs());
            let py = y(edge(u));
            let h = (0.035 + 0.14 * random()) * (1. - u) * r.height();
            for n in 0..3 {
                let dy = h * 0.225 * n as f32;
                let d = h * (0.095 + 0.028 * n as f32);
                let low = py - h * 0.50 + dy;
                solid(p, &[(px - d, low), (px, py - h + dy), (px + d, low)], shore);
            }
            mesh.colored_vertex(xy(px, py - h * 0.08), color(shore));
            mesh.colored_vertex(xy(px, y(0.94 - 0.01 * u)), color(shore));
            let k = i * 2;
            if i > 0 {
                mesh.add_triangle(k - 2, k - 1, k);
                mesh.add_triangle(k - 1, k + 1, k);
            }
        }
        p.add(mesh);
    }
    ridge(
        &[
            0.75, 0.789, 0.842, 0.865, 0.89, 0.91, 0.934, 0.976, 1., 1., 0.97, 0.94, 0.927, 0.902,
            0.838, 0.81,
        ],
        1.,
        shore,
        shore,
    );
}

fn folder(p: &Painter, x: f32, y: f32, k: f32) {
    let block = |a, b, w, h, c| fill(p, rect(x + k * a, y + k * b, k * w, k * h), 4, c);
    block(0., 0., 32., 16., 0xffb534);
    block(0., 8., 62., 41., 0xffae33);
    block(4., 12., 54., 32., 0xfff1c7);
    block(0., 16., 62., 35., 0xffcf52);
}
fn taskbar(p: &Painter, active: i32) {
    fill(p, rect(0., 840., 1600., 60.), 0, 0x151b33);
    for dx in [0., 17.] {
        for dy in [0., 17.] {
            fill(p, rect(570. + dx, 854. + dy, 14., 14.), 1, 0x51b9ff);
        }
    }
    p.circle_stroke(xy(654., 866.), 10., Stroke::new(3_f32, color(WHITE)));
    line(p, (662., 874.), (672., 884.), 3., WHITE);
    for (n, c) in [0xffcb53, 0x4abbee, 0x76a6fa, 0xac94ff, 0x253947]
        .into_iter()
        .enumerate()
    {
        let x = 724. + n as f32 * 68.;
        if n as i32 == active {
            fill(p, rect(x - 25., 845., 50., 50.), 8, SUB);
            fill(p, rect(x - 11., 893., 22., 3.), 1, TEAL);
        }
        match n {
            0 => folder(p, x - 17., 857., 0.55),
            1 => {
                p.circle_filled(xy(x, 870.), 17., color(c));
                p.circle_filled(xy(x + 2., 868.), 8., color(DARK));
                line(p, (x - 12., 877.), (x + 10., 880.), 5., TEAL);
            }
            2 => {
                fill(p, rect(x - 16., 854., 32., 32.), 6, 0x3461b5);
                label(p, x - 14., 869., "<>", 22., WHITE);
            }
            3 => {
                fill(p, rect(x - 16., 854., 32., 32.), 8, c);
                for (i, h) in [11., 20., 14., 8.].into_iter().enumerate() {
                    let dx = x - 9. + 6. * i as f32;
                    line(p, (dx, 870. - h / 2.), (dx, 870. + h / 2.), 3., DARK);
                }
            }
            _ => {
                p.circle_stroke(xy(x, 870.), 14., Stroke::new(4_f32, color(TEAL)));
                p.circle_filled(xy(x + 11., 859.), 5., color(0xffb66a));
                solid(
                    p,
                    &[
                        (x - 5., 866.),
                        (x + 7., 866.),
                        (x + 4., 874.),
                        (x - 8., 874.),
                    ],
                    WHITE,
                );
            }
        }
    }
    label(p, 1344., 870., "ENG", 17., WHITE);
    for i in 0..4 {
        let h = 5. + 4. * i as f32;
        fill(p, rect(1409. + i as f32 * 6., 880. - h, 4., h), 1, WHITE);
    }
    solid(
        p,
        &[(1446., 866.), (1458., 860.), (1458., 880.), (1446., 875.)],
        WHITE,
    );
    label(p, 1461., 869., "))", 17., WHITE);
    label(p, 1510., 859., "10:24", 18., WHITE);
    label(p, 1493., 880., "12/29/26", 17., WHITE);
}
fn chrome(p: &Painter, title: &str) {
    fill(p, rect(0., 0., 1600., 52.), 0, 0x161b30);
    label(p, 25., 25., title, 23., WHITE);
    label(p, 1402., 25., "—      □      ×", 24., DIM);
}
pub(super) fn desktop(p: &Painter, photos: bool) {
    landscape(p, rect(0., 0., 1600., 840.), 0);
    for (n, text) in ["Projects", "Pictures", "OrbitDesk"].iter().enumerate() {
        let y = 34. + n as f32 * 118.;
        if n == 2 {
            p.circle_filled(xy(73., y + 26.), 31., color(DARK));
            p.circle_stroke(xy(73., y + 26.), 23., Stroke::new(6_f32, color(TEAL)));
            p.circle_filled(xy(91., y + 10.), 8., color(0xffb66a));
            solid(
                p,
                &[
                    (64., y + 20.),
                    (84., y + 20.),
                    (80., y + 32.),
                    (60., y + 32.),
                ],
                WHITE,
            );
        } else {
            folder(p, 43., y, 1.);
        }
        for (dy, c) in [(2., DARK), (0., WHITE)] {
            p.text(
                xy(73., y + 76. + dy),
                Align2::CENTER_CENTER,
                text,
                FontId::proportional(22.),
                color(c),
            );
        }
    }
    if photos {
        let bounds = rect(223., 92., 1110., 645.);
        p.rect_filled(
            bounds.expand(6.).translate(vec2(0., 8.)),
            20,
            C::from_black_alpha(42),
        );
        fill(p, bounds, 16, 0x141d2e);
        p.rect_stroke(
            bounds,
            16,
            Stroke::new(1.5_f32, color(0x536889)),
            StrokeKind::Inside,
        );
        folder(p, 249., 113., 0.47);
        label(p, 291., 126., "Pictures", 23., WHITE);
        label(p, 415., 126., "×     +", 23., DIM);
        label(p, 1175., 126., "—     □     ×", 22., DIM);
        fill(p, rect(241., 158., 1074., 54.), 7, SUB);
        line(p, (266., 185.), (287., 185.), 2., WHITE);
        line(p, (266., 185.), (274., 177.), 2., WHITE);
        line(p, (266., 185.), (274., 193.), 2., WHITE);
        line(p, (322., 175.), (322., 196.), 2., WHITE);
        line(p, (322., 175.), (314., 183.), 2., WHITE);
        line(p, (322., 175.), (330., 183.), 2., WHITE);
        label(
            p,
            363.,
            184.,
            "This PC    ›    Pictures    ›    Landscapes",
            22.,
            WHITE,
        );
        for (i, s) in [
            "Home",
            "Desktop",
            "Downloads",
            "Documents",
            "Pictures",
            "Music",
            "Videos",
        ]
        .iter()
        .enumerate()
        {
            let y = 263. + i as f32 * 54.;
            if i == 4 {
                fill(p, rect(240., y - 22., 213., 46.), 7, 0x344961);
            }
            folder(p, 253., y - 10., 0.38);
            label(p, 291., y, s, 21., WHITE);
        }
        line(p, (468., 232.), (468., 685.), 1., SUB);
        let names = [
            "Last light",
            "High pass",
            "Canyon",
            "Blue hour",
            "North shore",
            "Evening sky",
        ];
        for (i, name) in names.iter().enumerate() {
            let x = 488. + (i % 3) as f32 * 276.;
            let y = 254. + (i / 3) as f32 * 217.;
            if i == 0 {
                fill(p, rect(x - 8., y - 8., 270., 198.), 8, 0x304960);
            }
            landscape(p, rect(x, y, 254., 143.), i);
            p.text(
                xy(x + 127., y + 166.),
                Align2::CENTER_CENTER,
                *name,
                FontId::proportional(21.),
                color(WHITE),
            );
        }
        label(p, 252., 708., "6 items       1 selected", 18., DIM);
    }
    taskbar(p, if photos { 0 } else { -1 });
}

pub(super) fn browser(p: &Painter) {
    fill(p, rect(0., 0., 1600., 900.), 0, DARK);
    chrome(p, "  Northbound     ×       +");
    fill(p, rect(0., 52., 1600., 65.), 0, SUB);
    label(p, 30., 83., "‹       ›", 44., WHITE);
    fill(p, rect(175., 60., 1240., 49.), 24, DARK);
    label(p, 204., 84., "northbound.example   /   trails", 24., WHITE);
    label(p, 1469., 83., "+     ···", 26., WHITE);
    landscape(p, rect(0., 117., 1600., 719.), 1);
    let mut shade = egui::Mesh::default();
    for (x, y, a) in [
        (0., 117., 152),
        (1100., 117., 0),
        (1100., 836., 0),
        (0., 836., 152),
    ] {
        shade.colored_vertex(xy(x, y), C::from_black_alpha(a));
    }
    shade.add_triangle(0, 1, 2);
    shade.add_triangle(2, 3, 0);
    p.add(shade);
    solid(p, &[(80., 210.), (100., 168.), (124., 210.)], WHITE);
    solid(p, &[(109., 210.), (127., 185.), (141., 210.)], WHITE);
    label(p, 158., 189., "Northbound", 35., WHITE);
    label(
        p,
        1081.,
        189.,
        "Trails       Maps       Journal",
        32.,
        WHITE,
    );
    label(p, 80., 359., "FIELD NOTES    /    04", 28., 0xffefa8);
    label(p, 74., 454., "Alpine trails", 110., WHITE);
    label(p, 84., 553., "A weekend above the treeline", 38., WHITE);
    fill(p, rect(82., 643., 304., 79.), 39, 0xffe6a3);
    label(p, 121., 681., "Explore       ›", 38., DARK);
    taskbar(p, 1);
}
pub(super) fn editor(p: &Painter) {
    fill(p, rect(0., 0., 1600., 900.), 0, 0x151928);
    chrome(
        p,
        "  File     Edit     View     Run                          Landscape     /     src",
    );
    fill(p, rect(0., 52., 328., 741.), 0, DARK);
    label(p, 41., 98., "EXPLORER", 25., DIM);
    label(p, 40., 176., "-   landscape", 28., WHITE);
    label(p, 70., 239., "-   src", 28., WHITE);
    for (i, s) in ["main.rs", "sky.rs", "terrain.rs", "light.rs", "Cargo.toml"]
        .iter()
        .enumerate()
    {
        let y = 307. + i as f32 * 61.;
        if i == 1 {
            fill(p, rect(0., y - 27., 328., 55.), 0, 0x2d3f55);
        }
        p.circle_filled(xy(95., y), 7., color(if i == 1 { TEAL } else { 0xffb066 }));
        label(p, 123., y, s, 27., WHITE);
    }
    fill(p, rect(328., 52., 1272., 72.), 0, DARK);
    fill(p, rect(328., 52., 237., 72.), 0, 0x151928);
    fill(p, rect(328., 52., 237., 4.), 0, TEAL);
    label(p, 369., 89., "sky.rs     ×", 29., TEAL);
    label(p, 608., 89., "terrain.rs", 29., DIM);
    let code = [
        "use crate::scene::Sky;",
        "",
        "// Light over the ridge",
        "pub fn sunset(t: f32) -> Sky {",
        "    let hue = t * 0.8;",
        "    let sun = horizon(t);",
        "",
        "    Sky {",
        "        tint: amber(hue),",
        "        light: sun,",
        "    }",
        "}",
    ];
    for (i, s) in code.iter().enumerate() {
        let y = 166. + i as f32 * 52.;
        p.text(
            xy(406., y),
            Align2::RIGHT_CENTER,
            (i + 1).to_string(),
            FontId::monospace(26.),
            color(0x687d9f),
        );
        let mut x = 455.;
        for token in s.split_inclusive(' ') {
            let ink = if i == 2 {
                0x78a198
            } else {
                match token.trim() {
                    "pub" | "use" | "let" | "fn" => 0xe59efe,
                    word if word.contains('(') => 0xffc78d,
                    word if word.contains("Sky") || word.contains("f32") => TEAL,
                    "hue" | "sun" | "light:" | "tint:" => BLUE,
                    _ => WHITE,
                }
            };
            let r = p.text(
                xy(x, y),
                Align2::LEFT_CENTER,
                token,
                FontId::monospace(37.),
                color(ink),
            );
            x = r.right();
        }
    }
    fill(p, rect(0., 793., 1600., 47.), 0, 0x225688);
    label(p, 44., 816., "main       •    Ready", 25., WHITE);
    label(
        p,
        1065.,
        816.,
        "Ln 10, Col 20        UTF-8        Rust",
        24.,
        WHITE,
    );
    taskbar(p, 2);
}
