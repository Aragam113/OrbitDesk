//! Synthetic replay for PC and Quest. Built only for tests or the lab.
//! Exercise the real joint resolver, source selection, packet and SteamVR
//! coordinate conversion. No assertions about actual camera reliability.
use super::*;
use orbit_pcvr::{Tracking, skeleton::hand_frame};
use std::time::{Duration, Instant};

pub(super) fn knuckles(side: usize, truth: Quat, observed: Quat) -> Measurement {
    let wrist = Vec3::new(0.18, 1.34, -0.46);
    let mut positions = [Some(wrist); 26];
    positions[0] = Some(wrist + truth * Vec3::NEG_Z * 0.047);
    let sign = if side == 0 { 1. } else { -1. };
    let mut rotations = [Some(truth); 26];
    rotations[0] = Some(observed);
    rotations[1] = Some(observed);
    for (finger, start) in [2, 6, 11, 16, 21].into_iter().enumerate() {
        let across = sign * (2. - finger as f32) * 0.019;
        let mut p = wrist + truth * Vec3::new(across * 0.58, 0., -0.017);
        for j in 0..(if start == 2 { 4 } else { 5 }) {
            positions[start + j] = Some(p);
            let angle = if j == 0 { 0. } else { -0.52 * j as f32 };
            let q = truth * Quat::from_rotation_x(angle);
            rotations[start + j] = Some(q);
            p += if j == 0 {
                truth * Vec3::new(across * 0.42, 0., -0.060)
            } else {
                q * Vec3::NEG_Z * 0.022
            };
        }
    }
    Measurement {
        positions,
        rotations,
        tracked: [true; 26],
    }
}

#[derive(Default)]
struct Channel {
    history: JointHistory,
    selector: Selector,
    delivery: Delivery,
}

#[cfg_attr(test, test)]
pub fn run_hand_lab() {
    const DT: f32 = 1. / 72.;
    const FRAMES: usize = 1440;
    for wide in [false, true] {
        let start = Instant::now();
        let mut channels = [Channel::default(), Channel::default()];
        let mut missing_raw = 0;
        let mut missing_game = 0;
        let mut partial = 0;
        let mut predicted = 0;
        let mut first_miss = Vec::new();
        let mut motion_error = Vec::new();
        for n in 0..FRAMES {
            let time = n as f32 * DT;
            let mut t = Tracking {
                seq: n as _,
                ..Default::default()
            };
            let mut truth = [Vec3::ZERO; 2];
            let mut since = [0; 2];
            for (side, c) in channels.iter_mut().enumerate() {
                let phase = (n + side * 85) % 144;
                // Stagger losses so one side must survive the other's outage.
                let gap = [(10, 1), (20, 2), (30, 3), (40, 4), (50, 5), (70, 12)]
                    .into_iter()
                    .find(|&(at, len)| (at..at + len).contains(&phase))
                    .map_or(0, |(at, _)| phase - at + 1);
                since[side] = gap;
                let sign = if side == 0 { -1. } else { 1. };
                let angle = time * 10. + sign;
                let rot = Quat::from_rotation_z(angle.sin() * 0.9);
                let palm = Joint {
                    position: Vec3::new(
                        sign * 0.32 + 0.28 * angle.sin(),
                        1.28 + 0.16 * angle.cos(),
                        -0.5,
                    ),
                    orientation: rot,
                };
                truth[side] = palm.position;
                let mut m = knuckles(side, rot, rot);
                let delta = palm.position - m.positions[0].unwrap();
                for p in m.positions.iter_mut().flatten() {
                    *p += delta;
                }
                if (100..104).contains(&phase) {
                    let i = [1, 8, 13, 22][phase - 100];
                    m.positions[i] = None;
                    m.rotations[i] = None;
                    m.tracked[i] = false;
                }
                if gap > 0 {
                    m.tracked.fill(false);
                }
                // Independent baseline: unassisted visibility at the camera input.
                missing_raw += usize::from(m.joints(side).is_err());
                let h = c
                    .history
                    .resolve(m, side, Duration::from_secs_f32(time))
                    .map(|joints| Optical {
                        joints,
                        motion: PalmMotion {
                            linear: Some(Vec3::new(2.8 * angle.cos(), -1.6 * angle.sin(), 0.)),
                            angular: Some(Vec3::Z * (9. * angle.cos())),
                        },
                        aim: None,
                        strengths: [0.; 4],
                        reserved: c.history.repaired(),
                        tip_radii: [0.; 5],
                    });
                partial += usize::from(c.history.repaired());
                let mut touch = Controller::default();
                if n >= 5 {
                    touch.buttons = TRACKED | REST_TOUCH;
                    touch.pose.position = [sign * 0.8, 0.68, 0.25];
                    // Inject a stale velocity from a stationary controller.
                    if gap > 0 {
                        touch.pose.velocity = [0.8, 0., 0.];
                    }
                }
                let raw = c.selector.sample(side, touch, h.ok(), Quat::IDENTITY, DT);
                let estimate = (wide && (70..82).contains(&phase)).then_some(palm);
                let out = c.delivery.finish(raw, h.map(|h| h.joints[0]), estimate, DT);
                assert!(!out.menu);
                assert_eq!(out.controller.buttons & !(OPTICAL | TRACKED), 0);
                assert_eq!(out.controller.trigger, 0.);
                assert_eq!(out.controller.squeeze, 0.);
                assert_eq!(out.controller.stick, [0.; 2]);
                t.hands[side] = out.controller;
                t.fingers[side] = out.fingers;
            }
            let t = Tracking::decode(&t.encode()).expect("invalid tracking datagram");
            for side in 0..2 {
                let Some(frame) = hand_frame(&t, side) else {
                    assert!(
                        !wide && since[side] > 5,
                        "unexpected loss at frame {n}, side {side}"
                    );
                    missing_game += 1;
                    continue;
                };
                let error_mm =
                    1000. * truth[side].distance(Vec3::from_array(frame.anchor.position));
                if since[side] == 0 {
                    assert!(error_mm < 0.1, "lag after recovery at {n}, side {side}");
                } else {
                    predicted += 1;
                    if since[side] == 1 {
                        first_miss.push(error_mm);
                    }
                    motion_error.push(error_mm);
                }
            }
        }
        let p95 = |xs: &mut Vec<f32>| {
            xs.sort_by(f32::total_cmp);
            xs[xs.len() * 95 / 100]
        };
        let first = p95(&mut first_miss);
        let all = p95(&mut motion_error);
        println!(
            "synthetic wide={wide} frames={} raw_missing={missing_raw} partial={partial} bridged={predicted} missing={missing_game} p95_first_mm={first:.2} p95_all_bridged_mm={all:.2} elapsed_ms={}",
            FRAMES * 2,
            start.elapsed().as_millis()
        );
        assert_eq!(missing_raw, 620);
        assert_eq!(partial, 80);
        assert_eq!(missing_game, if wide { 0 } else { 140 });
        assert_eq!(missing_game + predicted + partial, missing_raw);
        assert!(first < 3. && all < 130.);
    }
}
