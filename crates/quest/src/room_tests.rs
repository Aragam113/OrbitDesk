use super::*;
#[path = "../../../tools/headless.rs"]
mod headless;
use egui::epaint::Shape;
use orbit_wire::Panel;
fn session() -> Session {
    Session {
        mode_epoch: None,
        pcvr: false,
        input_prompt: true,
        desktops: true,
        panels: (0..3)
            .map(|id| Panel {
                id,
                label: ["Monitor", "Code editor", "Browser"][id as usize].into(),
                monitor: None,
                width: 1920,
                height: 1080,
                fps: 60,
                bitrate_kbps: 10000,
            })
            .collect(),
        input: true,
        mirror: true,
        audio: true,
    }
}
fn validate(out: egui::FullOutput, expect: &str) {
    let mut found = false;
    for shape in out.shapes {
        if let Shape::Text(t) = shape.shape {
            let text = t.galley.text();
            if text.contains(expect) {
                found = true;
            }
            let bounds = t.visual_bounding_rect();
            assert!(
                bounds.right() <= UI_WIDTH + 1.
                    && bounds.bottom() <= UI_HEIGHT + 1.
                    && bounds.left() >= -1.,
                "{text:?} escapes the panel: {bounds:?}"
            );
        }
    }
    assert!(found, "missing display text: {expect}");
}
#[tokio::test]
async fn immersive_pages_fit_and_keep_cyrillic() {
    let mut room = Room::new(tokio::runtime::Handle::current(), None);
    let head = Pose::default();
    let draw = |room: &mut Room, expected: &str| {
        room.sync(head);
        for _ in 0..2 {
            let out = room.step(head, [Hand::default(); 2], 0.014, 1.).unwrap();
            validate(out, expected);
        }
    };
    draw(&mut room, "Looking for PCs");
    room.egui
        .fonts_mut(|f| assert!(f.has_glyphs(&egui::FontId::proportional(20.), "Рабочее место Ёж")));
    let peer = orbit_wire::discovery::Candidate {
        ip: std::net::Ipv4Addr::new(192, 168, 0, 42),
        name: "OrbitDesk".into(),
        cert: vec![],
    };
    *room.net.shared.phase.lock() = Stage::Choose(vec![peer; 5]);
    draw(&mut room, "PC address");
    *room.net.shared.phase.lock() = Stage::Confirm("1234 5678".into());
    draw(&mut room, "1234 5678");
    room.net.shared.handoff.store(true, Ordering::Relaxed);
    draw(&mut room, "SteamVR");
    *room.net.shared.phase.lock() = Stage::Live(session());
    room.net.shared.input.store(true, Ordering::Relaxed);
    room.sync(head);
    room.menu = Some(Plane::menu(head, true));
    draw(&mut room, "Arc");
    for (p, name) in [
        (Page::Spaces, "Space 1"),
        (Page::Keyboard, "Space"),
        (Page::Preferences, "Scale"),
    ] {
        room.tab = p;
        draw(&mut room, name);
    }
    let wide_center = |output: &egui::FullOutput| {
        output.shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == "Wide Motion" => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
    };
    let out = room.step(head, [Hand::default(); 2], 0.014, 1.01).unwrap();
    assert!(wide_center(&out).is_none());
    room.wide_supported = true;
    let out = room.step(head, [Hand::default(); 2], 0.014, 1.03).unwrap();
    let center = wide_center(&out).expect("Wide Motion unavailable");
    validate(out, "Cast");
    let plane = room.ui_plane.unwrap().0;
    let target = plane.point(Vec2::new(center.x / UI_WIDTH, center.y / UI_HEIGHT));
    let ray = Pose {
        position: Vec3::ZERO,
        rotation: glam::Quat::from_rotation_arc(Vec3::NEG_Z, target.normalize()),
    };
    let outlines = room.settings.vr_fingers;
    assert!(room.settings.vr_wide);
    for (i, trigger) in [0., 0., 0.9, 0.9, 0.9, 0.].into_iter().enumerate() {
        let hand = Hand {
            ray: Some(ray),
            trigger,
            ..Default::default()
        };
        let _ = room.step(
            head,
            [Hand::default(), hand],
            0.014,
            1.06 + i as f64 * 0.014,
        );
    }
    assert!(!room.settings.vr_wide);
    assert_eq!(room.settings.vr_fingers, outlines);
    assert!(!room.show_cast);
    let out = room.step(head, [Hand::default(); 2], 0.014, 1.30).unwrap();
    let only = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == "Hands only" => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .expect("hands-only control missing");
    let target = plane.point(Vec2::new(only.x / UI_WIDTH, only.y / UI_HEIGHT));
    let ray = Pose {
        position: Vec3::ZERO,
        rotation: glam::Quat::from_rotation_arc(Vec3::NEG_Z, target.normalize()),
    };
    assert!(!room.settings.vr_hands_only);
    for (i, trigger) in [0., 0., 0.9, 0.9, 0.9, 0.].into_iter().enumerate() {
        let hand = Hand {
            ray: Some(ray),
            trigger,
            ..Default::default()
        };
        let _ = room.step(
            head,
            [Hand::default(), hand],
            0.014,
            1.36 + i as f64 * 0.014,
        );
    }
    assert!(room.settings.vr_hands_only);
    assert!(!room.show_cast && !room.settings.vr_wide);
    room.wide_supported = false;
    draw(&mut room, "Hands only");
}
#[tokio::test]
async fn cast_panel_button_reaches_android_once_without_quitting_or_mirroring() {
    for (connected, dock) in [(false, false), (true, false), (true, true)] {
        let mut room = Room::new(tokio::runtime::Handle::current(), None);
        let head = Pose::default();
        *room.net.shared.phase.lock() = if connected {
            Stage::Live(session())
        } else {
            Stage::Choose(vec![])
        };
        room.sync(head);
        if connected && !dock {
            room.menu = Some(Plane::menu(head, true));
            room.tab = Page::Preferences;
        }
        let out = room.step(head, [Hand::default(); 2], 0.014, 1.).unwrap();
        let center = out
            .shapes
            .iter()
            .find_map(|s| {
                if let Shape::Text(t) = &s.shape {
                    (t.galley.text() == "Cast").then_some(t.visual_bounding_rect().center())
                } else {
                    None
                }
            })
            .expect("Background shortcut on dock, search and settings");
        let (plane, bar) = room.ui_plane.unwrap();
        assert_eq!(bar, dock);
        let target = plane.point(Vec2::new(
            center.x / UI_WIDTH,
            center.y / if dock { DOCK_HEIGHT } else { UI_HEIGHT },
        ));
        let ray = Pose {
            position: Vec3::ZERO,
            rotation: glam::Quat::from_rotation_arc(Vec3::NEG_Z, target.normalize()),
        };
        let mut requests = 0;
        for (i, t) in [0., 0., 0.9, 0.9, 0.9, 0.].into_iter().enumerate() {
            let hand = Hand {
                ray: Some(ray),
                trigger: t,
                ..Default::default()
            };
            let _ = room.step(head, [Hand::default(), hand], 0.014, 1.1 + i as f64 * 0.014);
            if std::mem::take(&mut room.show_cast) {
                requests += 1;
            }
            assert!(!room.quit && !room.casting);
            assert_eq!(room.manifest.is_some(), connected);
        }
        assert_eq!(requests, 1);
    }
}

#[tokio::test]
async fn controller_trigger_reaches_real_virtual_button() {
    let mut room = Room::new(tokio::runtime::Handle::current(), None);
    let head = Pose::default();
    room.sync(head);
    *room.net.shared.phase.lock() = Stage::Choose(vec![]);
    let out = room.step(head, [Hand::default(); 2], 0.014, 1.).unwrap();
    let center = out
        .shapes
        .iter()
        .find_map(|s| {
            if let Shape::Text(t) = &s.shape {
                (t.galley.text() == "5").then_some(t.visual_bounding_rect().center())
            } else {
                None
            }
        })
        .unwrap();
    let panel = room.menu.unwrap();
    let dir = panel
        .point(Vec2::new(center.x / UI_WIDTH, center.y / UI_HEIGHT))
        .normalize();
    let ray = Pose {
        position: Vec3::ZERO,
        rotation: glam::Quat::from_rotation_arc(Vec3::NEG_Z, dir),
    };
    for (i, t) in [0., 0., 0.9, 0.9, 0.].into_iter().enumerate() {
        let hand = Hand {
            ray: Some(ray),
            trigger: t,
            ..Default::default()
        };
        let _ = room.step(head, [Hand::default(), hand], 0.014, 1.1 + i as f64 * 0.014);
    }
    assert_eq!(room.ip, "5");
    for (i, t) in [0.0, 0.9, 0.9, 0.9, 0.0].into_iter().enumerate() {
        // Lose focus mid-press. Neither the old release nor a held trigger on
        // resume may append another digit to the IP address.
        room.paused(i == 2);
        let hand = Hand {
            ray: Some(ray),
            trigger: t,
            ..Default::default()
        };
        let _ = room.step(head, [Hand::default(), hand], 0.014, 2.1 + i as f64 * 0.014);
    }
    assert_eq!(room.ip, "55"); // committed before pause, never repeated on resume
    for (i, t) in [0.0, 0.9, 0.0].into_iter().enumerate() {
        if i == 2 {
            room.paused(true);
            room.paused(false);
        }
        let hand = Hand {
            ray: Some(ray),
            trigger: t,
            ..Default::default()
        };
        let _ = room.step(head, [Hand::default(), hand], 0.014, 3.1 + i as f64 * 0.014);
    }
    assert_eq!(room.ip, "555");
}

#[test]
fn keyboard_handles_symbols_and_cyrillic() {
    assert_eq!(
        "йёa1-[];\\/".chars().map(shifted).collect::<String>(),
        "ЙЁA!_{}:|?"
    );
}

async fn press_digit_with_motion(drift: f32, held: usize, assert_early: bool) {
    let mut room = Room::new(tokio::runtime::Handle::current(), None);
    let head = Pose::default();
    room.sync(head);
    *room.net.shared.phase.lock() = Stage::Choose(vec![]);
    let out = room.step(head, [Hand::default(); 2], 0.014, 1.).unwrap();
    let center = out
        .shapes
        .iter()
        .find_map(|s| {
            if let Shape::Text(t) = &s.shape {
                (t.galley.text() == "5").then_some(t.visual_bounding_rect().center())
            } else {
                None
            }
        })
        .unwrap();
    let plane = room.menu.unwrap();
    let mut drawn = false;
    for i in 0..held + 6 {
        let slide = if i >= 4 { drift } else { 0. };
        let dir = plane
            .point(Vec2::new(
                (center.x + slide) / UI_WIDTH,
                center.y / UI_HEIGHT,
            ))
            .normalize();
        let ray = Pose {
            position: Vec3::ZERO,
            rotation: glam::Quat::from_rotation_arc(Vec3::NEG_Z, dir),
        };
        let trigger = if (3..held + 3).contains(&i) { 0.97 } else { 0. };
        let hand = Hand {
            ray: Some(ray),
            trigger,
            ..Default::default()
        };
        let out = room
            .step(head, [Hand::default(), hand], 0.014, 1.1 + i as f64 / 72.)
            .unwrap();
        if assert_early && i == 4 {
            assert_eq!(room.ip, "5", "digit must appear before release");
        }
        drawn |= out
            .shapes
            .iter()
            .filter(|s| matches!(&s.shape,Shape::Text(t) if t.galley.text()=="5"))
            .count()
            == 2;
    }
    assert_eq!(
        room.ip, "5",
        "one press in the same button should enter a single digit"
    );
    assert!(drawn, "the address field should be repainted");
}
#[tokio::test]
async fn keypad_survives_ray_motion() {
    press_digit_with_motion(15., 10, false).await
}
#[tokio::test]
async fn keypad_survives_long_hold() {
    press_digit_with_motion(0., 74, false).await
}
#[tokio::test]
async fn keypad_draws_without_motion() {
    press_digit_with_motion(0., 10, false).await
}
#[tokio::test]
async fn keypad_feedback_on_press() {
    press_digit_with_motion(0., 10, true).await
}

#[tokio::test]
async fn whole_address_via_trigger_and_face_button() {
    let mut room = Room::new(tokio::runtime::Handle::current(), None);
    let head = Pose::default();
    room.sync(head);
    *room.net.shared.phase.lock() = Stage::Choose(vec![]);
    let initial = room.step(head, [Hand::default(); 2], 0.014, 1.).unwrap();
    let mut preview = headless::Preview::default();
    let keys = initial
        .shapes
        .iter()
        .filter_map(|s| {
            if let Shape::Text(t) = &s.shape {
                Some((
                    t.galley.text().to_owned(),
                    t.visual_bounding_rect().center(),
                ))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    preview.draw(&room.egui, initial, [1440, 930], None);
    let mut now = 1.;
    for (i, key) in ["4", "Clear", "192.168.", "0", ".", "4", "4", "Delete", "2"]
        .iter()
        .enumerate()
    {
        let (_, pos) = keys
            .iter()
            .find(|(k, _)| k == key)
            .expect("key must be drawn");
        let dir = room
            .menu
            .unwrap()
            .point(Vec2::new(pos.x / UI_WIDTH, pos.y / UI_HEIGHT))
            .normalize();
        let ray = Pose {
            position: Vec3::ZERO,
            rotation: glam::Quat::from_rotation_arc(Vec3::NEG_Z, dir),
        };
        for n in 0..15 {
            now += 0.014;
            let down = (8..=12).contains(&n);
            let hand = Hand {
                ray: Some(ray),
                trigger: if down && i % 2 == 0 { 0.95 } else { 0. },
                secondary: down && i % 2 == 1,
                ..Hand::default()
            };
            let out = room
                .step(head, [Hand::default(), hand], 0.014, now)
                .unwrap();
            preview.draw(&room.egui, out, [1440, 930], None);
        }
    }
    assert_eq!(room.ip, "192.168.0.42");
    let out = room
        .step(head, [Hand::default(); 2], 0.014, now + 0.014)
        .unwrap();
    preview.draw(&room.egui, out.clone(), [1440, 930], Some("address"));
    validate(out, "192.168.0.42");
}

#[tokio::test]
async fn headset_control_panels() {
    let head = Pose::default();
    let mut room = Room::new(tokio::runtime::Handle::current(), None);
    let mut desk = session();
    desk.mode_epoch = Some(0);
    *room.net.shared.phase.lock() = Stage::Live(desk);
    room.net.shared.input.store(true, Ordering::Relaxed);
    room.sync(head);
    room.menu = Some(Plane::menu(head, true));
    room.fps = [30, 24, 24];
    room.stream.render_fps = 72;
    room.stream.display_hz = 72;
    room.net.shared.rtt.store(8, Ordering::Relaxed);
    room.net.shared.panels_v2.store(true, Ordering::Relaxed);
    let mut preview = headless::Preview::default();
    room.xr_available = true;
    room.wide_supported = true;
    for (page, name) in [
        (Page::Screens, "headset"),
        (Page::Offer, "offer"),
        (Page::Move, "move"),
        (Page::Network, "network"),
        (Page::Preferences, "preferences"),
        (Page::Spaces, "spaces"),
        (Page::Keyboard, "keyboard"),
    ] {
        room.tab = page;
        room.ru = true;
        for i in 0..3 {
            let out = room
                .step(head, [Hand::default(); 2], 0.014, 1. + i as f64 * 0.014)
                .unwrap();
            assert_eq!(out.pixels_per_point, 1.5);
            if page == Page::Keyboard {
                validate(out.clone(), "Ctrl+V");
            }
            if page == Page::Network {
                validate(out.clone(), "Saver");
            }
            preview.draw(&room.egui, out, [1440, 930], (i == 2).then_some(name));
        }
    }
    room.tab = Page::Screens;
    let natural = Hand {
        natural: true,
        ray: Some(Pose::default()),
        ..Default::default()
    };
    let out = room
        .step(head, [Hand::default(), natural], 0.014, 2.)
        .unwrap();
    validate(out, "Index");
}

pub(super) fn live_room(enable_input: bool) -> Room {
    let mut room = Room::new(tokio::runtime::Handle::current(), None);
    room.xr_available = true;
    *room.net.shared.phase.lock() = Stage::Live(session());
    room.net.shared.input.store(enable_input, Ordering::Relaxed);
    room.sync(Pose::default());
    room
}
fn aimed(origin: Vec3, destination: Vec3) -> Hand {
    Hand {
        ray: Some(Pose {
            position: origin,
            rotation: glam::Quat::from_rotation_arc(
                Vec3::NEG_Z,
                (destination - origin).normalize(),
            ),
        }),
        ..Default::default()
    }
}
#[tokio::test]
#[ignore = "changes the process language, run in isolation via tools/Check.ps1"]
async fn language_toggle_from_vr_keeps_keyboard_and_layout_independent() {
    let root = std::env::temp_dir().join(format!("orbit-quest-language-{}", std::process::id()));
    let path = root.join("view.json");
    let head = Pose::default();
    let mut room = live_room(true);
    room.path = Some(path.clone());
    room.menu = Some(Plane::menu(head, true));
    room.tab = Page::Preferences;
    room.ru = false;
    let mut time = 1.;
    for (choice, label, file) in [("RU", "Параметры", "ru"), ("EN", "Settings", "en")] {
        let out = room.step(head, [Hand::default(); 2], 0.014, time).unwrap();
        let center = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == choice => {
                    Some(t.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("language missing from VR settings");
        let target = room
            .ui_plane
            .unwrap()
            .0
            .point(Vec2::new(center.x / UI_WIDTH, center.y / UI_HEIGHT));
        for trigger in [0., 0., 0.95, 0.95, 0.95, 0., 0.] {
            time += 0.014;
            let mut hand = aimed(Vec3::ZERO, target);
            hand.trigger = trigger;
            let _ = room.step(head, [Hand::default(), hand], 0.014, time);
        }
        time += 0.014;
        validate(
            room.step(head, [Hand::default(); 2], 0.014, time).unwrap(),
            label,
        );
        assert_eq!(
            std::fs::read_to_string(root.join("ui-language")).unwrap(),
            file
        );
        assert!(!room.ru && !room.quit && !room.show_cast);
        assert!(room.manifest.is_some());
        assert!(
            !path.exists(),
            "language changes cannot rewrite the user's workspace"
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn dock_scale_controls_and_return_to_menu_without_pc_input() {
    let mut room = live_room(false);
    let head = Pose::default();
    let mut preview = headless::Preview::default();
    let mut time = 0.;
    for (i, key) in ["+", "−", "Enter XR", "Menu"].iter().enumerate() {
        let out = room.step(head, [Hand::default(); 2], 0.014, time).unwrap();
        time += 0.014;
        let dock = room.ui_plane.expect("quick bar").0;
        let mut center = None;
        for s in &out.shapes {
            if let Shape::Text(t) = &s.shape {
                let rect = t.visual_bounding_rect();
                assert!(
                    !t.galley.elided,
                    "truncated dock label: {}",
                    t.galley.text()
                );
                assert!(
                    rect.bottom() <= DOCK_HEIGHT && rect.right() <= UI_WIDTH,
                    "{} cropped {rect:?}",
                    t.galley.text()
                );
                if t.galley.text() == *key {
                    center = Some(rect.center());
                }
            }
        }
        let center = center.unwrap();
        preview.draw(&room.egui, out, [1440, 174], (i == 0).then_some("dock"));
        let world = dock.point(Vec2::new(center.x / UI_WIDTH, center.y / DOCK_HEIGHT));
        let mut hand = aimed(Vec3::ZERO, world);
        let start = room.screens[0].unwrap().size.x;
        let other = room.screens[1].unwrap().size.x;
        for t in [0., 0., 0.9, 0.9, 0.] {
            hand.trigger = t;
            time += 0.014;
            let out = room
                .step(head, [Hand::default(), hand], 0.014, time)
                .unwrap();
            preview.draw(&room.egui, out, [1440, 930], None);
        }
        let width = room.screens[0].unwrap().size.x;
        assert_eq!(room.screens[1].unwrap().size.x, other);
        match i {
            0 => assert!((width - start * 1.1).abs() < 0.0001),
            1 => assert!((width - start / 1.1).abs() < 0.0001),
            2 => assert!(room.xr_enabled),
            _ => assert!(room.menu.is_some()),
        }
    }
}
#[tokio::test]
async fn either_ray_can_take_the_mouse_but_cannot_steal_a_drag() {
    let mut room = live_room(true);
    let origin = Vec3::X * 0.18;
    let mut left = aimed(-origin, room.screens[1].unwrap().pose.position);
    let mut right = aimed(origin, room.screens[0].unwrap().pose.position);
    for i in 0..4 {
        if i == 1 {
            left.trigger = 1.;
        }
        if i == 2 {
            right.trigger = 1.;
        }
        if i == 3 {
            left.trigger = 0.;
            right.trigger = 0.;
        }
        let _ = room.step(Pose::default(), [left, right], 0.014, i as f64 / 72.);
        if matches!(i, 1 | 2) {
            assert_eq!(room.hand, 0);
            assert!(room.pointer.held());
        }
    }
    assert!(!room.pointer.held());
}
#[tokio::test]
async fn two_hand_stretch_is_independent_of_mouse_permission() {
    let mut room = live_room(false);
    room.tools.move_mode = true;
    let screen = room.screens[0].unwrap();
    for (i, span) in [0.2, 0.2, 0.25, 0.3, 0.3].into_iter().enumerate() {
        let hands = [-span, span].map(|x| {
            let mut hand = aimed(Vec3::X * x, screen.pose.position);
            hand.natural = true;
            if i >= 1 {
                hand.trigger = 1.;
            }
            hand
        });
        let _ = room.step(Pose::default(), hands, 0.014, i as f64 / 72.);
    }
    assert!(room.screens[0].unwrap().size.x > screen.size.x * 1.35);
    assert!(!room.pointer.held());
}
#[test]
fn thumbstick_dead_zone_and_edges() {
    let mut c = InputTools::default();
    assert_eq!(c.advance(Vec2::splat(0.06), 1.6, 0.01), Vec2::splat(0.5));
    for _ in 0..100 {
        c.advance(Vec2::ONE, 1.6, 0.05);
    }
    assert_eq!(c.position, Vec2::X);
}

fn one_hand(room: &mut Room, pos: Vec3, down: bool, natural: bool, frame: &mut usize) {
    let mut hand = aimed(Vec3::new(0.13, -0.16, -0.2), pos);
    hand.trigger = if down { 1. } else { 0. };
    hand.natural = natural;
    *frame += 1;
    let out = room
        .step(
            Pose::default(),
            [Hand::default(), hand],
            1. / 72.,
            *frame as f64 / 72.,
        )
        .unwrap();
    if room.ui_plane.is_some_and(|(_, dock)| dock) {
        for s in &out.shapes {
            if let Shape::Text(t) = &s.shape {
                let b = t.visual_bounding_rect();
                assert!(
                    b.right() <= UI_WIDTH + 1. && b.bottom() <= DOCK_HEIGHT + 1.,
                    "{} {b:?}",
                    t.galley.text()
                );
            }
        }
    }
}
#[tokio::test]
async fn handle_capture_has_no_mouse_leak_and_supports_undo_when_input_is_on() {
    for natural in [false, true] {
        let mut room = live_room(true);
        let mut f = 0;
        let p = room.screens[0].unwrap();
        let other = room.screens[1].unwrap();
        let spot = p.handle(Handle::Move).pose.position;
        for _ in 0..4 {
            one_hand(&mut room, spot, false, natural, &mut f);
        }
        assert!(room.handles(0) && room.over_handle());
        assert!(room.highlighted(0, Handle::Move));
        one_hand(&mut room, spot, true, natural, &mut f);
        assert!(room.grabbing.is_some());
        assert!(
            room.screens[0]
                .unwrap()
                .pose
                .position
                .distance(p.pose.position)
                < 1e-4
        );
        for _ in 0..12 {
            one_hand(
                &mut room,
                spot + Vec3::new(0.34, 0.22, 0.),
                true,
                natural,
                &mut f,
            );
            assert!(!room.pointer.held());
        }
        let moved = room.screens[0].unwrap();
        assert!(moved.pose.position.x > p.pose.position.x + 0.20);
        assert_eq!(other.pose.position, room.screens[1].unwrap().pose.position);
        one_hand(&mut room, moved.pose.position, false, natural, &mut f);
        assert!(!room.pointer.held() && room.grabbing.is_none());
        assert!(room.desks.can_step(false));
        room.history_step(false);
        assert!(
            room.screens[0]
                .unwrap()
                .pose
                .position
                .distance(p.pose.position)
                < 1e-4
        );
        assert!(!room.desks.can_step(false));
        room.history_step(true);
        assert!(
            room.screens[0]
                .unwrap()
                .pose
                .position
                .distance(moved.pose.position)
                < 1e-4
        );
    }
}
#[tokio::test]
async fn all_four_corners_resize_with_pinch_even_when_mouse_is_denied() {
    for h in Handle::CORNERS {
        let mut room = live_room(false);
        room.desks.set_curve(0, orbit_space::Curve::Cinema);
        room.rearrange();
        let mut f = 0;
        let p = room.screens[0].unwrap();
        let sign = h.side();
        let fixed = Vec2::ONE - h.uv();
        let at = p.handle(h).pose.position;
        for _ in 0..3 {
            one_hand(&mut room, at, false, true, &mut f);
        }
        one_hand(&mut room, at, true, true, &mut f);
        assert!(room.highlighted(0, h));
        for _ in 0..14 {
            one_hand(
                &mut room,
                at + Vec3::new(sign * 0.65, if h.top() { 0.28 } else { -0.28 }, 0.),
                true,
                true,
                &mut f,
            );
        }
        one_hand(&mut room, at, false, true, &mut f);
        let last = room.screens[0].unwrap();
        assert!(last.size.x > p.size.x * 1.17);
        assert!((last.size.x / last.size.y - p.size.x / p.size.y).abs() < 1e-5);
        assert!(p.point(fixed).distance(last.point(fixed)) < 1e-5);
    }
}
#[tokio::test]
async fn lock_disables_all_geometric_changes_but_keeps_mouse() {
    let mut room = live_room(true);
    let mut f = 0;
    let p = room.screens[0].unwrap();
    room.toggle_lock();
    assert!(!room.handles(0));
    let bar = p.handle(Handle::Move).pose.position;
    for _ in 0..3 {
        one_hand(&mut room, bar, false, false, &mut f);
    }
    one_hand(&mut room, bar, true, false, &mut f);
    assert!(!room.over_handle() && room.grabbing.is_none());
    for _ in 0..12 {
        one_hand(&mut room, p.pose.position, false, false, &mut f);
    }
    one_hand(&mut room, p.pose.position, true, false, &mut f);
    assert!(room.pointer.held());
    assert_eq!(p.size, room.screens[0].unwrap().size);
    one_hand(&mut room, p.pose.position, false, false, &mut f);
    room.toggle_lock();
    assert!(room.handles(0));
}
#[tokio::test]
async fn losing_tracking_terminates_edit_without_rearming_on_held_trigger() {
    let mut room = live_room(true);
    let mut f = 0;
    let p = room.screens[0].unwrap();
    let bar = p.handle(Handle::Move).pose.position;
    for _ in 0..3 {
        one_hand(&mut room, bar, false, true, &mut f);
    }
    one_hand(&mut room, bar, true, true, &mut f);
    assert!(room.grabbing.is_some());
    f += 1;
    let _ = room.step(
        Pose::default(),
        [Hand::default(); 2],
        1. / 72.,
        f as f64 / 72.,
    );
    for _ in 0..10 {
        one_hand(&mut room, p.pose.position, true, true, &mut f);
    }
    assert!(room.grabbing.is_none() && !room.pointer.held());
}

#[tokio::test]
async fn training_is_local_and_preserves_every_original_slot() {
    use crate::board::Card;
    let mut room = Room::new(tokio::runtime::Handle::current(), None);
    let head = Pose::default();
    room.sync(head);
    room.settings.left_handed = true;
    room.desks.activate(1, &mut room.settings, 2);
    room.desks.set_curve(1, orbit_space::Curve::Cinema);
    room.settings.volume = 0.4;
    let before = serde_json::to_string(&room.desks).unwrap();
    room.train();
    assert!(room.sync(head) && room.practicing());
    assert!(room.menu.is_none() && !room.net.can_cast());
    assert!(room.net.shared.input.load(Ordering::Relaxed));
    assert_eq!(room.desks.index(), 0);
    assert_eq!(room.screens.len(), 3);
    let mut frame = 0;
    let center = room.screens[0].unwrap().pose.position;
    for down in [false, false, true, true, false] {
        one_hand(&mut room, center, down, false, &mut frame);
    }
    assert!(matches!(room.card(0), Some(Card::Aim { hits: 1, .. })));
    room.dispatch(Input::Text("Привет".into()));
    room.dispatch(Input::Key(Key::Enter));
    assert!(matches!(room.card(2),Some(Card::Typing{text,done:true}) if text=="Привет"));
    room.toggle_lock();
    room.settings.volume = 0.5;
    room.observe_training();
    assert!(matches!(
        room.card(1),
        Some(Card::Arrange { locked: true, .. })
    ));
    room.save();
    *room.net.shared.phase.lock() = Stage::Choose(vec![]);
    assert!(room.sync(head) && !room.practicing());
    assert!(room.menu.is_some() && room.screens.is_empty());
    assert_eq!(serde_json::to_string(&room.desks).unwrap(), before);
    assert_eq!(room.settings.volume, 0.4);
    assert!(room.settings.left_handed);
}
#[tokio::test]
async fn training_cards_and_controls_fit_both_stages() {
    let mut room = Room::new(tokio::runtime::Handle::current(), None);
    let head = Pose::default();
    room.sync(head);
    *room.net.shared.phase.lock() = Stage::Choose(vec![]);
    let out = room.step(head, [Hand::default(); 2], 0.014, 1.).unwrap();
    validate(out, "Practice offline");
    room.train();
    room.sync(head);
    let ctx = egui::Context::default();
    let mut raster = headless::Preview::default();
    for (i, name) in ["aim", "arrange", "typing"].into_iter().enumerate() {
        let card = room.card(i).unwrap();
        let out = card.paint(&ctx);
        for shape in &out.shapes {
            if let Shape::Text(t) = &shape.shape {
                let b = t.visual_bounding_rect();
                assert!(
                    b.right() < 1280. && b.bottom() <= 720. && b.left() >= 0.,
                    "{} {b:?}",
                    t.galley.text()
                );
            }
        }
        raster.draw(&ctx, out, [1280, 720], Some(name));
    }
    room.menu = Some(Plane::menu(head, true));
    for page in [
        Page::Screens,
        Page::Move,
        Page::Spaces,
        Page::Keyboard,
        Page::Preferences,
    ] {
        room.tab = page;
        let out = room.step(head, [Hand::default(); 2], 0.014, 2.).unwrap();
        validate(out, "Find PC");
    }
}
#[test]
fn legacy_settings_migrate_without_dropping_the_pinned_screen() {
    let data = r#"{"settings":{"height":0.2,"volume":0.33},"desks":{"index":0,"slots":[
        {"layout":"Arc","focus":0,"scale":1.0,"height":0.2,"distance":2.1,"pins":[{"offset":[0.4,0.7,-1.7],"rotation":[0,0,0,1],"width":1.9},null,null]},
        {"layout":"Studio","focus":0,"scale":1.0,"height":0.0,"distance":2.1,"pins":[null,null,null]},
        {"layout":"Focus","focus":0,"scale":1.0,"height":0.0,"distance":2.1,"pins":[null,null,null]}]}}"#;
    let mut saved: Saved = serde_json::from_str(data).unwrap();
    let p = saved
        .desks
        .arrange(Pose::default(), &[1.9], &saved.settings, 0)[0]
        .unwrap();
    assert_eq!(p.size.x, 1.9);
    assert_eq!(p.pose.position, Vec3::new(0.4, 0.7, -1.7));
    assert_eq!(saved.settings.volume, 0.33);
    assert!(saved.settings.vr_wide);
    assert!(!saved.settings.vr_hands_only);
    saved.settings.vr_hands_only = true;
    saved.settings.vr_wide = false;
    assert!(!saved.desks.locked(0));
    saved.desks.checkpoint(&saved.settings, 0);
    saved.desks.set_curve(0, orbit_space::Curve::Cinema);
    saved.desks.toggle_lock(0, Pose::default(), p);
    let disk = serde_json::to_string(&saved).unwrap();
    assert!(!disk.contains("history"));
    let restored: Saved = serde_json::from_str(&disk).unwrap();
    assert!(!restored.settings.vr_wide);
    assert!(restored.settings.vr_hands_only);
    assert_eq!(restored.desks.curve(0), orbit_space::Curve::Cinema);
    assert!(restored.desks.locked(0));
}

#[tokio::test]
async fn hiding_keeps_other_pins_and_history_and_prevents_an_empty_desk() {
    let mut room = live_room(false);
    let initial = room.screens.clone();
    room.hide_selected();
    assert!(room.screens[0].is_none() && room.desks.hidden(0));
    assert_eq!(room.focus, 1);
    assert_eq!(
        room.screens[1].unwrap().pose.position,
        initial[1].unwrap().pose.position
    );
    room.hide_selected();
    room.hide_selected();
    assert_eq!(room.screens.iter().flatten().count(), 1);
    assert_eq!(room.focus, 2);
    room.panel_focus(0);
    assert_eq!(
        room.screens[0].unwrap().pose.position,
        initial[0].unwrap().pose.position
    );
    assert!(room.desks.hidden(1));
    room.history_step(false);
    assert!(room.desks.hidden(0) && room.desks.hidden(1));
    room.history_step(true);
    assert!(!room.desks.hidden(0));
    room.hide_selected();
    // Returning with fewer monitors must always expose the dock.
    room.focus = room.desks.activate(0, &mut room.settings, 1);
    assert_eq!(room.focus, 0);
    assert!(!room.desks.hidden(0));
}
#[tokio::test]
async fn stick_flick_selects_once_and_never_steals_mouse_motion() {
    let mut room = live_room(false);
    let mut h = aimed(Vec3::ZERO, room.screens[0].unwrap().pose.position);
    for (i, (x, focus)) in [
        (0., 0),
        (0.96, 1),
        (1., 1),
        (0.34, 1),
        (0.93, 1),
        (0., 1),
        (-1., 0),
    ]
    .into_iter()
    .enumerate()
    {
        h.stick.x = x;
        let _ = room.step(Pose::default(), [Hand::default(), h], 0.014, i as f64 / 72.);
        assert_eq!(room.focus, focus);
    }
    room.tools.mode = CursorMode::Stick;
    for (i, x) in [0., 1., 0., -1.].into_iter().enumerate() {
        h.stick.x = x;
        let _ = room.step(
            Pose::default(),
            [Hand::default(), h],
            0.014,
            1. + i as f64 / 72.,
        );
        assert_eq!(room.focus, 0);
    }
}
#[tokio::test]
async fn offscreen_pinch_scrolls_without_stealing_pointer_or_clicking() {
    use crate::board::Card;
    let mut room = Room::new(tokio::runtime::Handle::current(), None);
    let head = Pose::default();
    room.sync(head);
    room.train();
    room.sync(head);
    let mut right = aimed(Vec3::X * 0.15, room.screens[0].unwrap().pose.position);
    right.natural = true;
    for i in 0..22 {
        let mut left = aimed(
            Vec3::NEG_X * 0.15,
            if i < 8 {
                Vec3::Y * 2.
            } else {
                room.screens[0].unwrap().pose.position
            },
        );
        left.natural = true;
        if (4..18).contains(&i) {
            left.trigger = 1.;
            left.auxiliary.y = 1.;
        }
        let _ = room.step(head, [left, right], 0.014, i as f64 / 72.);
        assert_eq!(room.hand, 1);
        assert!(!room.pointer.held());
    }
    assert!(matches!(
        room.card(0),
        Some(Card::Aim {
            hits: 0,
            scrolled: true,
            ..
        })
    ));
}
#[tokio::test]
async fn interruption_releases_mouse_and_keeps_layout_editable() {
    use orbit_wire::Interruption::*;
    let mut room = live_room(true);
    let c = room.screens[0].unwrap().pose.position;
    let mut f = 0;
    for down in [false, false, true] {
        one_hand(&mut room, c, down, false, &mut f);
    }
    assert!(room.pointer.held());
    room.net.shared.panels[0].lock().interrupt(4, Minimized);
    one_hand(&mut room, c, true, false, &mut f);
    assert!(!room.pointer.held());
    assert!(room.card(0).is_some());
    assert!(room.card(1).is_none());
    let ctx = egui::Context::default();
    let mut raster = headless::Preview::default();
    let card = room.card(0).unwrap();
    raster.draw(&ctx, card.paint(&ctx), [1280, 720], Some("interrupted"));
    let grip = room.screens[0].unwrap().handle(Handle::Move).pose.position;
    for _ in 0..10 {
        one_hand(&mut room, grip, false, false, &mut f);
    }
    one_hand(&mut room, grip, true, false, &mut f);
    assert!(room.grabbing.is_some());
}

#[tokio::test]
async fn shortcut_buttons_only_for_a_new_host_with_input_permission() {
    let mut room = live_room(true);
    let head = Pose::default();
    room.open_tab(head, Page::Keyboard);
    for (i, (support, allow, expect)) in [
        (false, true, false),
        (true, false, false),
        (true, true, true),
    ]
    .into_iter()
    .enumerate()
    {
        room.net.shared.panels_v2.store(support, Ordering::Relaxed);
        room.net.shared.input.store(allow, Ordering::Relaxed);
        let out = room
            .step(head, [Hand::default(); 2], 0.014, i as f64)
            .unwrap();
        let has = out
            .shapes
            .iter()
            .any(|s| matches!(&s.shape,Shape::Text(t) if t.galley.text()=="Ctrl+C"));
        assert_eq!(has, expect);
    }
}
#[tokio::test]
async fn view_file_survives_training_without_saving_typed_text_or_ips() {
    let root = std::env::temp_dir().join(format!(
        "orbit-03-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let file = root.join("view.json");
    let mut room = live_room(true);
    room.path = Some(file.clone());
    room.ip = "192.168.10.11".into();
    room.settings.volume = 0.1;
    room.save();
    room.settings.volume = 0.53;
    room.desks.set_curve(0, orbit_space::Curve::Gentle);
    room.save();
    let data = std::fs::read_to_string(&file).unwrap();
    assert!(data.contains("0.53") && data.contains("Gentle"));
    assert!(!data.contains(&room.ip) && !data.contains("Monitor"));
    assert!(!file.with_extension("json.tmp").exists());
    *room.net.shared.phase.lock() = Stage::Choose(vec![]);
    room.sync(Pose::default());
    room.train();
    room.sync(Pose::default());
    room.dispatch(Input::Text("пример".into()));
    room.toggle_lock();
    room.save();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), data);
    std::fs::remove_file(file).unwrap();
    std::fs::remove_dir(root).unwrap();
}

#[tokio::test]
async fn one_tap_pcvr_from_the_dock_restores_xr_and_room_coordinates() {
    let mut room = Room::new(tokio::runtime::Handle::current(), None);
    let mut desk = session();
    desk.mode_epoch = Some(0);
    room.xr_available = true;
    let head = Pose::default();
    let mut preview = headless::Preview::default();
    room.sync(head);
    *room.net.shared.phase.lock() = Stage::Choose(vec![orbit_wire::discovery::Candidate {
        name: "OrbitDesk".into(),
        ip: [192, 168, 0, 42].into(),
        cert: vec![],
    }]);
    for pass in 0..3 {
        let out = room
            .step(head, [Hand::default(); 2], 0.014, pass as f64 * 0.014)
            .unwrap();
        validate(out.clone(), "PC found");
        preview.draw(
            &room.egui,
            out,
            [1440, 930],
            (pass == 2).then_some("discover"),
        );
    }
    room.net.shared.handoff.store(true, Ordering::Release);
    *room.net.shared.phase.lock() = Stage::Confirm("1234 5678".into());
    for pass in 0..3 {
        let out = room
            .step(head, [Hand::default(); 2], 0.014, 0.2 + pass as f64 * 0.014)
            .unwrap();
        validate(out.clone(), "Desktop");
        validate(out.clone(), "SteamVR");
        preview.draw(
            &room.egui,
            out,
            [1440, 930],
            (pass == 2).then_some("quest-code"),
        );
    }
    room.net.shared.quick.store(true, Ordering::Release);
    for pass in 0..3 {
        let out = room
            .step(
                head,
                [Hand::default(); 2],
                0.014,
                0.35 + pass as f64 * 0.014,
            )
            .unwrap();
        validate(out.clone(), "PC found");
        assert!(
            !out.shapes.iter().any(
                |s| matches!(&s.shape,Shape::Text(t) if t.galley.text().contains("1234 5678"))
            )
        );
        preview.draw(
            &room.egui,
            out,
            [1440, 930],
            (pass == 2).then_some("quest-quick"),
        );
    }
    *room.net.shared.phase.lock() = Stage::Live(desk.clone());
    room.sync(head);
    room.xr_enabled = true;
    let before = room.screens[0].unwrap();
    let out = room.step(head, [Hand::default(); 2], 0.014, 0.7).unwrap();
    let plane = room.ui_plane.expect("dock").0;
    let mut launch = None;
    for shape in &out.shapes {
        if let Shape::Text(t) = &shape.shape {
            let bounds = t.visual_bounding_rect();
            assert!(bounds.right() <= UI_WIDTH && bounds.bottom() <= DOCK_HEIGHT);
            if t.galley.text() == "SteamVR" {
                launch = Some(bounds.center());
            }
        }
    }
    preview.draw(&room.egui, out, [1440, 174], Some("dock-vr"));
    let target = launch.expect("SteamVR action on dock");
    let pos = plane.point(Vec2::new(target.x / UI_WIDTH, target.y / DOCK_HEIGHT));
    let mut hand = aimed(Vec3::ZERO, pos);
    for (i, p) in [0., 0., 0.9, 0.9, 0.].into_iter().enumerate() {
        hand.trigger = p;
        room.step(head, [Hand::default(), hand], 0.014, 0.8 + i as f64 * 0.014);
    }
    assert_eq!(*room.net.shared.switching.lock(), Some(true));
    let game = Session {
        mode_epoch: Some(1),
        pcvr: true,
        panels: vec![Panel {
            id: 0,
            width: orbit_pcvr::WIDTH as u16,
            height: orbit_pcvr::HEIGHT as u16,
            fps: 72,
            label: "SteamVR".into(),
            monitor: None,
            bitrate_kbps: 56000,
        }],
        input: false,
        desktops: false,
        mirror: false,
        audio: true,
        input_prompt: false,
    };
    *room.net.shared.phase.lock() = Stage::Live(game);
    let turned = Pose {
        position: Vec3::new(0.3, 0., 0.12),
        rotation: glam::Quat::from_rotation_y(0.7),
    };
    room.sync(turned);
    assert!(room.pcvr_step(turned, true, 1.).is_none());
    assert!(!room.xr_enabled && room.screens.is_empty());
    desk.mode_epoch = Some(2);
    *room.net.shared.phase.lock() = Stage::Live(desk);
    room.sync(turned);
    assert!(room.xr_enabled && room.menu.is_none());
    let after = room.screens[0].unwrap();
    for uv in [Vec2::ZERO, Vec2::ONE, Vec2::splat(0.5)] {
        assert!(before.point(uv).distance(after.point(uv)) < 0.0001);
    }
    room.net.shared.offer.store(true, Ordering::Release);
    let out = room.step(turned, [Hand::default(); 2], 0.014, 1.3).unwrap();
    validate(out, "Open SteamVR?");
    assert!(!room.net.shared.pcvr.load(Ordering::Acquire));
}

#[tokio::test]
async fn game_alignment_gaze_operates_the_live_panel_and_strip() {
    use crate::alignment::Mode;
    let mut room = Room::new(tokio::runtime::Handle::current(), None);
    let mut scene = session();
    scene.pcvr = true;
    *room.net.shared.phase.lock() = Stage::Live(scene);
    let head = Pose::default();
    room.sync(head);
    room.alignment.edit();
    let mut preview = headless::Preview::default();
    let mut now = 1.;
    let mut draw = |room: &mut Room, view: Pose, name: Option<&str>| {
        now += 0.016;
        let output = room.pcvr_step(view, true, now).unwrap();
        let strip = room.ui_plane.unwrap().1;
        let pixels = if strip { 174 } else { 930 };
        for shape in &output.shapes {
            if let Shape::Text(t) = &shape.shape {
                let b = t.visual_bounding_rect();
                assert!(
                    b.right() <= UI_WIDTH + 1.
                        && b.left() >= -1.
                        && b.bottom() <= pixels as f32 / 1.5 + 1.,
                    "text {:?} escapes alignment page at {b:?}",
                    t.galley.text()
                );
            }
        }
        preview.draw(&room.egui, output.clone(), [1440, pixels], name);
        output
    };
    let locate = |room: &Room, o: &egui::FullOutput, key: &str| {
        let xy = o
            .shapes
            .iter()
            .find_map(|s| {
                if let Shape::Text(t) = &s.shape {
                    (t.galley.text() == key).then_some(t.visual_bounding_rect().center())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| panic!("no control {key}"));
        let (plane, strip) = room.ui_plane.unwrap();
        let h = if strip { DOCK_HEIGHT } else { UI_HEIGHT };
        let goal = plane.point(Vec2::new(xy.x / UI_WIDTH, xy.y / h));
        Pose {
            rotation: glam::Quat::from_rotation_arc(Vec3::NEG_Z, goal.normalize()),
            ..Default::default()
        }
    };
    draw(&mut room, head, None);
    let o = draw(&mut room, head, Some("hand-alignment"));
    validate(o.clone(), "Align");
    let plus = locate(&room, &o, "+");
    room.alignment.down = true;
    draw(&mut room, plus, None);
    draw(&mut room, plus, None);
    room.alignment.down = false;
    let o = draw(&mut room, plus, None);
    assert_eq!(room.alignment.draft.profile().hands[0].mm[2], -5.);
    let rotate = locate(&room, &o, "Rotation");
    room.alignment.down = true;
    draw(&mut room, rotate, None);
    room.alignment.down = false;
    assert!(room.alignment.turn_page);
    let o = draw(&mut room, head, Some("hand-turn"));
    validate(o.clone(), "Rotation gain");
    let boost = locate(&room, &o, "1,5×");
    room.alignment.down = true;
    draw(&mut room, boost, None);
    room.alignment.down = false;
    assert_eq!(room.alignment.mode, Mode::Centre);
    let o = draw(&mut room, head, Some("hand-centre"));
    validate(o.clone(), "comfortably");
    let back = locate(&room, &o, "Cancel");
    room.alignment.down = true;
    draw(&mut room, back, None);
    room.alignment.down = false;
    assert_eq!(room.alignment.mode, Mode::Edit);
    let o = draw(&mut room, head, None);
    let axes = locate(&room, &o, "Palm");
    room.alignment.down = true;
    draw(&mut room, axes, None);
    room.alignment.down = false;
    assert!(
        room.alignment
            .draft
            .profile()
            .turns
            .iter()
            .all(|t| t.palm_axes)
    );
    let o = draw(&mut room, head, None);
    let reset = locate(&room, &o, "Reset angle");
    room.alignment.down = true;
    draw(&mut room, reset, None);
    room.alignment.down = false;
    assert_eq!(room.alignment.draft.profile().hands[1].mm[2], -5.);
    assert!(
        room.alignment
            .draft
            .profile()
            .turns
            .iter()
            .all(|t| !t.palm_axes)
    );
    // Centre both hands, turn them by known amounts and check the same
    // values the user will see. Render by the live input path.
    room.alignment.tune(Some(2));
    let mut selectors = [
        crate::optical::Selector::default(),
        crate::optical::Selector::default(),
    ];
    for frame in 0..75 {
        let hands = [0, 1].map(|i| {
            let angle: f32 = if frame < 68 {
                0.
            } else if i == 0 {
                30.
            } else {
                -45.
            };
            let q = glam::Quat::from_rotation_z(angle.to_radians());
            let palm = orbit_pcvr::skeleton::Joint {
                position: Vec3::new(i as f32 * 0.36 - 0.18, 1.3, -0.5),
                orientation: q,
            };
            let mut points = [palm; 26];
            points[1].position += q * Vec3::Z * 0.046;
            Some(crate::optical::Optical {
                joints: points,
                motion: Default::default(),
                aim: Some(glam::Quat::IDENTITY),
                strengths: [0.; 4],
                reserved: false,
                tip_radii: [0.; 5],
            })
        });
        let mut sample = [0, 1].map(|i| {
            selectors[i].sample(
                i,
                orbit_pcvr::Controller::default(),
                hands[i],
                glam::Quat::IDENTITY,
                1. / 72.,
            )
        });
        room.alignment.process(&mut sample, hands, 1. / 72., true);
    }
    assert_eq!(room.alignment.mode, Mode::Edit);
    let o = draw(&mut room, head, Some("hand-turn-live"));
    validate(o.clone(), "30°  /  44°");
    validate(o.clone(), "45°  /  64°");
    let angle = locate(&room, &o, "Angle only");
    room.alignment.down = true;
    draw(&mut room, angle, None);
    room.alignment.down = false;
    assert_eq!(room.alignment.mode, Mode::Settle);
    room.alignment.mode = Mode::Match;
    room.alignment.ready = true;
    let o = draw(&mut room, head, Some("hand-angle-only"));
    validate(o.clone(), "Match your wrist");
    let cancel = locate(&room, &o, "Cancel");
    room.alignment.down = true;
    draw(&mut room, cancel, None);
    room.alignment.down = false;
    assert_eq!(room.alignment.mode, Mode::Edit);
    let o = draw(&mut room, head, None);
    let position = locate(&room, &o, "Position");
    room.alignment.down = true;
    draw(&mut room, position, None);
    room.alignment.down = false;
    assert!(!room.alignment.turn_page);
    let o = draw(&mut room, head, None);
    let start = locate(&room, &o, "Align");
    room.alignment.down = true;
    draw(&mut room, start, None);
    room.alignment.down = false;
    assert_eq!(room.alignment.mode, Mode::Settle);
    let o = draw(&mut room, head, Some("hand-settle"));
    validate(o, "Open");
    room.alignment.mode = Mode::Match;
    room.alignment.ready = true;
    let o = draw(&mut room, head, Some("hand-match"));
    validate(o.clone(), "Aligned");
    let cancel = locate(&room, &o, "Cancel");
    room.alignment.down = true;
    draw(&mut room, cancel, None);
    room.alignment.down = false;
    assert_eq!(room.alignment.mode, Mode::Edit);
    let o = draw(&mut room, head, None);
    let save = locate(&room, &o, "Save");
    room.alignment.down = true;
    draw(&mut room, save, None);
    assert!(!room.alignment.active);
    assert!(room.pcvr_step(head, true, 4.).is_none());
    assert_eq!(room.alignment.saved.profile().hands[1].mm[2], -5.);
    assert!(room.ui_plane.is_none());
}
