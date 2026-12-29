use super::*;
use crate::windows::{Area, Kind};
#[path = "../../../tools/headless.rs"]
mod headless;

#[test]
fn fresh_launcher_opens_in_english() {
    assert_eq!(Page::Home.label(), "Home");
    assert_eq!(Page::Desk.label(), "Desktop");
    assert_eq!(Page::Install.label(), "Install");
}

#[tokio::test]
#[ignore = "changes the process language, run in isolation via tools/Check.ps1"]
async fn language_toggle_keeps_the_desktop_listener_and_cast_panel() {
    let mut desk = sandbox_desk();
    let root = std::env::temp_dir().join(format!("orbit-launcher-language-{}", std::process::id()));
    desk.language_dir = Some(root.clone());
    let ctx = egui::Context::default();
    style(&ctx);
    desk.host = Some(Host::preview(Phase::Listening));
    desk.navigate(Page::Desk);
    let frame = |desk: &mut Desk, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(875., 620.))),
                events,
                ..Default::default()
            },
            |ctx| desk.draw(ctx, true, false, false),
        )
    };
    let find = |out: &egui::FullOutput, label: &str| {
        out.shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::epaint::Shape::Text(t) if t.galley.text() == label => {
                    let center = t.visual_bounding_rect().center();
                    assert!(s.clip_rect.contains(center) && center.y <= 620.);
                    Some(center)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing label {label}"))
    };
    for (choice, home, language) in [("RU", "Главная", "ru"), ("EN", "Home", "en")] {
        let _ = frame(&mut desk, vec![]);
        let pos = find(&frame(&mut desk, vec![]), choice);
        for pressed in [true, false] {
            let _ = frame(
                &mut desk,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        find(&frame(&mut desk, vec![]), home);
        assert_eq!(
            std::fs::read_to_string(root.join("ui-language")).unwrap(),
            language
        );
        assert!(desk.pending == Pending::None && desk.idle_listener());
        desk.navigate(Page::Cast);
        find(
            &frame(&mut desk, vec![]),
            if choice == "RU" {
                "Звук ПК и показ игр Quest"
            } else {
                "PC audio and Quest casting"
            },
        );
        desk.navigate(Page::Desk);
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn pages_fit_desktop_and_small_viewports() {
    let ctx = egui::Context::default();
    style(&ctx);
    let sources = ["Main monitor", "Code editor", "Browser"]
        .into_iter()
        .enumerate()
        .map(|(i, name)| Source {
            label: name.into(),
            area: Area {
                left: 0,
                top: 0,
                width: [2560, 1440, 1280][i],
                height: [1440, 1000, 960][i],
            },
            kind: if i == 0 {
                Kind::Monitor {
                    primary: true,
                    handle: 0,
                }
            } else {
                Kind::Window { hwnd: i, pid: 0 }
            },
        })
        .collect();
    let lan = Lan {
        name: "Ethernet".into(),
        ip: [192, 168, 0, 42].into(),
        mask: [255, 255, 255, 0].into(),
    };
    let mut desk = Desk::with_sources(
        tokio::runtime::Handle::current(),
        sources,
        vec![lan],
        Prefs::default(),
    );
    desk.selected = desk.sources.clone();
    desk.vr_runtime = Ok(crate::pcvr::runtime::Runtime {
        openxr_valve: None,
        root: std::path::PathBuf::from(r"C:\Program Files (x86)\Steam\steamapps\common\SteamVR"),
        package: std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dist/orbitdesk"),
        installed: true,
        disabled: false,
        different: false,
    });
    let mut preview = headless::Preview::default();
    for [w, h] in [[1200, 790], [875, 620]] {
        for (page, name) in [
            (Page::Home, "welcome"),
            (Page::Home, "connected"),
            (Page::Home, "game"),
            (Page::Home, "game-summary"),
            (Page::Home, "connect-code"),
            (Page::Home, "connect-quick"),
            (Page::Desk, "desktop"),
            (Page::Quality, "quality"),
            (Page::Quality, "nvenc"),
            (Page::Mirror, "cast"),
            (Page::Cast, "receiver"),
            (Page::Install, "install"),
            (Page::Vr, "steamvr"),
            (Page::Desk, "sharing"),
            (Page::Desk, "recover"),
        ] {
            desk.page = page;
            desk.prefs = Prefs::default();
            if matches!(
                name,
                "nvenc" | "welcome" | "connected" | "game" | "connect-code" | "connect-quick"
            ) {
                desk.prefs.backend = Backend::Nvidia;
                desk.prefs.res = 3440;
                desk.prefs.fps = 72;
                desk.prefs.rate = 56;
                desk.prefs.tools.ffmpeg = std::path::PathBuf::from(r"C:\Tools\FFmpeg\ffmpeg.exe");
            }
            let ip = [192, 168, 0, 15].into();
            desk.host = match name {
                "welcome" => Some(Host::preview(Phase::Listening)),
                "game-summary" => Some(Host::preview(Phase::Stopped)),
                "connect-code" | "connect-quick" => {
                    Some(Host::preview(Phase::Verify(ip, "1234 5678".into())))
                }
                "connected" | "game" | "sharing" => Some(Host::preview(Phase::Connected(ip))),
                "recover" => Some(Host::preview(Phase::Reconnecting(
                    ip,
                    Instant::now() + Duration::from_secs(41),
                ))),
                _ => None,
            };
            if page == Page::Home
                && let Some(h) = &desk.host
            {
                let mut s = h.live.lock();
                s.pcvr = name == "game";
                s.allow_game = true;
                s.game_available = true;
                s.input_requested = false;
                s.meters[0].lock().decoder_fps = 71;
                if matches!(name, "game" | "game-summary") {
                    use orbit_pcvr::ipc::{DriverInput, HandStatus};
                    let mut first = DriverInput::default();
                    first.hands = [HandStatus {
                        source: HandStatus::HAND,
                        bend: [0; 5],
                    }; 2];
                    s.last_vr.input(Some(first));
                    first.seq = 1;
                    first.hands[0].bend = [37, 68, 85, 54, 23];
                    first.hands[1].bend = [41, 26, 96, 79, 67];
                    s.last_vr.input(Some(first));
                    for _ in 0..22 {
                        s.last_vr.video(71, 0);
                    }
                    if name == "game-summary" {
                        s.last_vr.clear_live();
                    }
                }
                if name == "game" {
                    let mut m = s.meters[0].lock();
                    m.received_kbps = 126_300;
                    m.kbps = 140_000;
                    m.optical = 2;
                    m.encoder = "NVENC H.265".into();
                }
                if name == "connect-code" || name == "connect-quick" {
                    s.quick = name == "connect-quick";
                    s.approval = Some(tokio::sync::oneshot::channel().0);
                }
            }
            let active = desk.active();
            for pass in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(w as f32, h as f32),
                    )),
                    ..Default::default()
                };
                let out = ctx.run(input, |ctx| desk.draw(ctx, active, false, false));
                if pass == 2 {
                    if name.starts_with("connect-") {
                        let shown = |key: &str| {
                            out.shapes.iter().any(|s|matches!(&s.shape,egui::epaint::Shape::Text(t) if t.galley.text().contains(key)))
                        };
                        assert_eq!(shown("1234 5678"), name == "connect-code");
                        assert_eq!(shown("Allow sharing"), name == "connect-quick");
                    }
                    if name == "install" {
                        let labels: Vec<_> = out
                            .shapes
                            .iter()
                            .filter_map(|s| match &s.shape {
                                egui::epaint::Shape::Text(t) => Some(t.galley.text()),
                                _ => None,
                            })
                            .collect();
                        assert!(labels.contains(&"One APK"));
                        assert_eq!(
                            labels
                                .iter()
                                .filter(|text| text.contains("via USB"))
                                .count(),
                            1
                        );
                        assert!(labels.contains(&"Update Quest via USB"));
                    }
                    for s in &out.shapes {
                        if let egui::epaint::Shape::Text(t) = &s.shape {
                            let r = t.visual_bounding_rect().intersect(s.clip_rect);
                            assert!(
                                r.right() <= w as f32 + 1. && r.left() >= -1.,
                                "{:?} at {r:?}",
                                t.galley.text()
                            );
                        }
                    }
                }
                let file = if w == 1200 {
                    name.to_string()
                } else {
                    format!("{name}-{w}")
                };
                preview.draw(&ctx, out, [w, h], (pass == 2).then_some(&file));
            }
        }
    }
}

fn sandbox_desk() -> Desk {
    Desk::with_sources(
        tokio::runtime::Handle::current(),
        Vec::new(),
        Vec::new(),
        Prefs::default(),
    )
}

#[tokio::test]
async fn navigation_never_grants_input_or_interrupts_a_connected_headset() {
    let mut desk = sandbox_desk();
    let ip = [192, 168, 0, 9].into();
    desk.host = Some(Host::preview(Phase::Connected(ip)));
    let first = desk.host.as_ref().unwrap().live.clone();
    for page in [
        Page::Cast,
        Page::Install,
        Page::Home,
        Page::Mirror,
        Page::Quality,
        Page::Desk,
        Page::Home,
    ] {
        desk.navigate(page);
        assert_eq!(desk.page, page);
        assert!(std::sync::Arc::ptr_eq(
            &first,
            &desk.host.as_ref().unwrap().live
        ));
        assert!(desk.active() && desk.pending == Pending::None);
        assert!(!desk.input && !*desk.host.as_ref().unwrap().input.borrow());
        assert_eq!(first.lock().phase, Phase::Connected(ip));
        assert!(first.lock().requested_mode.is_none());
        assert!(!desk.receiver.status().active());
    }
    first.lock().phase = Phase::Verify(ip, "1234 5678".into());
    desk.navigate(Page::Quality);
    assert_eq!(desk.page, Page::Home);
    assert!(matches!(desk.phase(), Phase::Verify(..)));
}

#[tokio::test]
async fn cast_shortcut_consumes_only_a_fresh_request_from_live_desktop() {
    let mut desk = sandbox_desk();
    let ip = [192, 168, 0, 9].into();
    desk.host = Some(Host::preview(Phase::Connected(ip)));
    let live = desk.host.as_ref().unwrap().live.clone();
    let ctx = egui::Context::default();
    for (phase, vr, age, opened) in [
        (Phase::Listening, false, 0, false),
        (Phase::Connected(ip), true, 0, false),
        (Phase::Connected(ip), false, 5, false),
        (Phase::Connected(ip), false, 0, true),
    ] {
        desk.page = Page::Home;
        {
            let mut s = live.lock();
            s.phase = phase.clone();
            s.pcvr = vr;
            s.cast_requested = Some(Instant::now() - Duration::from_secs(age));
        }
        desk.sync_cast(&ctx);
        assert!(live.lock().cast_requested.is_none());
        assert_eq!(desk.page == Page::Cast, opened);
        assert_eq!(desk.phase(), phase);
        assert!(!desk.input && !desk.receiver.status().active());
        desk.page = Page::Home;
        desk.sync_cast(&ctx);
        assert_eq!(desk.page, Page::Home);
    }
}
#[tokio::test]
async fn only_an_idle_settings_snapshot_resumes_on_return() {
    let mut desk = sandbox_desk();
    desk.host = Some(Host::preview(Phase::Listening));
    let ctx = egui::Context::default();
    for route in [Route::Cast, Route::Focus, Route::Install] {
        desk.route(&ctx, route);
        assert!(desk.pending == Pending::None);
        assert_eq!(desk.phase(), Phase::Listening);
    }
    desk.route(&ctx, Route::Settings);
    assert_eq!(desk.page, Page::Desk);
    assert!(desk.pending == Pending::None);
    assert_eq!(desk.phase(), Phase::Listening);
    for page in [Page::Desk, Page::Quality, Page::Vr, Page::Home] {
        desk.page = page;
        let _ = ctx.run(Default::default(), |ctx| desk.draw(ctx, true, false, false));
        assert!(desk.pending == Pending::None);
        assert!(desk.idle_listener());
    }
    desk.request_steam();
    assert!(desk.pending == Pending::SteamOnly);
    desk.stop_all(&ctx);
    desk.navigate(Page::Home);
    assert!(desk.pending == Pending::None);
    assert!(!desk.input);
    assert_eq!(desk.receiver.status(), Default::default());
}

#[tokio::test]
async fn real_launcher_clicks_reach_cast_and_return_without_a_second_window() {
    let mut desk = sandbox_desk();
    let ctx = egui::Context::default();
    style(&ctx);
    let frame = |desk: &mut Desk, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200., 790.))),
            events,
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| desk.draw(ctx, false, false, false));
        assert_eq!(out.viewport_output.len(), 1);
    };
    for _ in 0..3 {
        frame(&mut desk, Vec::new());
    }
    let click = |desk: &mut Desk, pos: egui::Pos2| {
        for pressed in [true, false] {
            frame(
                desk,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        frame(desk, Vec::new());
    };
    click(&mut desk, pos2(1015., 390.));
    assert_eq!(desk.page, Page::Cast);
    click(&mut desk, pos2(97., 108.));
    assert_eq!(desk.page, Page::Home);
    click(&mut desk, pos2(93., 262.));
    assert_eq!(desk.page, Page::Cast);
    click(&mut desk, pos2(91., 442.));
    assert_eq!(desk.page, Page::Install);
    assert!(desk.host.is_none() && desk.scrcpy.is_none() && !desk.receiver.status().active());
}

#[tokio::test]
async fn previewing_a_tab_has_no_side_effect_but_changing_a_capture_option_invalidates_the_snapshot()
 {
    let mut desk = sandbox_desk();
    let ctx = egui::Context::default();
    style(&ctx);
    desk.host = Some(Host::preview(Phase::Listening));
    desk.navigate(Page::Desk);
    let frame = |desk: &mut Desk, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200., 900.))),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| desk.draw(ctx, true, false, false))
    };
    let _ = frame(&mut desk, Vec::new());
    let out = frame(&mut desk, Vec::new());
    assert!(desk.pending == Pending::None && desk.idle_listener());
    let pos = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::epaint::Shape::Text(t) if t.galley.text() == "PC audio" => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
        .expect("idle desktop controls must be editable");
    for pressed in [true, false] {
        let _ = frame(
            &mut desk,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    assert!(desk.pending == Pending::Apply);
    assert!(!desk.prefs.audio);
    desk.host = Some(Host::preview(Phase::Stopped));
    desk.apply_pending(false);
    assert!(desk.pending == Pending::Apply);
    desk.stop_all(&ctx);
    desk.navigate(Page::Home);
    desk.apply_pending(false);
    assert!(desk.pending == Pending::None && !desk.active());
}
