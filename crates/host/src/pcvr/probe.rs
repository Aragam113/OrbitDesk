//! Explicit local test only. Provides stationary tracking for a bounded time,
//! never sends input to the desktop and never stores or transmits VR pixels.
use super::gpu::Encoder;
use super::test_decoder::Decoder;
use anyhow::{Result, ensure};
use openh264::formats::YUVSource;
use orbit_pcvr::{Tracking, View, buttons, ipc::Host};
use std::time::{Duration, Instant};

#[test]
#[ignore = "opt-in SteamVR hardware integration test"]
fn steamvr_display() -> Result<()> {
    ensure!(
        std::env::var("ORBIT_STEAMVR_PROBE").as_deref() == Ok("1"),
        "manual opt in required"
    );
    let mut gpu = Encoder::open(orbit_pcvr::DEFAULT_MBPS, true)?;
    let link = Host::create()?;
    let decoder = Decoder::new()?;
    let mut t = Tracking::default();
    t.head.position = [0., 1.62, 0.];
    for (i, c) in t.hands.iter_mut().enumerate() {
        c.buttons = buttons::TRACKED;
        c.pose.position = [if i == 0 { -0.24 } else { 0.24 }, 1.2, -0.43];
    }
    link.publish(t);
    println!("PROBE authorized locally. Starting SteamVR with test poses");
    crate::tools::steamvr()?;
    let start = Instant::now();
    let mut active = false;
    let mut first = None;
    let mut previous = 0;
    let mut count = 0u32;
    let mut decoded = 0;
    let mut nonuniform = false;
    let mut total = 0usize;
    let mut update = start;
    while start.elapsed() < Duration::from_secs(52) {
        if update.elapsed() >= Duration::from_millis(10) {
            t.seq += 1;
            link.publish(t);
            update = Instant::now();
        }
        if !active && link.active() {
            active = true;
            println!("PROBE activated at {:.2}s", start.elapsed().as_secs_f32());
        }
        if let Some((seq, handle, v)) = link.frame(previous) {
            previous = seq;
            gpu.copy(handle)?;
            link.copied(seq);
            let (key, data) = gpu.encode(v, count == 0)?;
            total += data.len();
            if key {
                let (view, video) = View::split(&data).unwrap();
                ensure!(view == v);
                let frame = decoder.decode(video)?;
                ensure!(
                    frame.dimensions() == (orbit_pcvr::WIDTH as usize, orbit_pcvr::HEIGHT as usize)
                );
                let y = frame.y().iter().step_by(101).copied();
                nonuniform |= y.clone().max().unwrap().saturating_sub(y.min().unwrap()) > 20;
                decoded += 1;
            }
            if first.is_none() {
                println!("PROBE received first real compositor backbuffer");
            }
            let since = first.get_or_insert_with(Instant::now);
            count += 1;
            if since.elapsed() > Duration::from_secs(10) && count > 60 && nonuniform {
                break;
            }
        } else {
            std::thread::sleep(Duration::from_micros(450));
        }
    }
    let elapsed = first.map(|inst| inst.elapsed().as_secs_f32()).unwrap_or(1.);
    println!(
        "PROBE activated={active} frames={count} decoded_IDR={decoded} varied_pixels={nonuniform} rate={:.1} encoded_Mbps={:.1}",
        count as f32 / elapsed,
        total as f32 * 8. / elapsed / 1e6
    );
    ensure!(
        active && count >= 60 && decoded > 0 && nonuniform,
        "no usable frames from SteamVR"
    );
    Ok(())
}

use crate::steam::geometry::{Scene, expected};
use glam::{Quat, Vec2};
use orbit_pcvr::{HEIGHT, WIDTH};

// Collect only sampled marker colours and aggregate extrema. No
// screenshots or frame contents are saved during the calibration.
fn marker_levels(frame: &impl YUVSource, t: &Tracking, eye: usize) -> String {
    let (ys, us, vs) = frame.strides();
    let x0 = eye * WIDTH as usize / 2;
    let [x, y] = expected(t, eye)[0];
    let x = x0 + x as usize;
    let y = y as usize;
    let yuv = |x: usize, y: usize| {
        [
            frame.y()[y * ys + x],
            frame.u()[y / 2 * us + x / 2],
            frame.v()[y / 2 * vs + x / 2],
        ]
    };
    let mut lo = [255u8; 3];
    let mut hi = [0u8; 3];
    for y in (0..HEIGHT as usize).step_by(12) {
        for x in (x0..x0 + WIDTH as usize / 2).step_by(12) {
            let sample = yuv(x, y);
            for k in 0..3 {
                lo[k] = lo[k].min(sample[k]);
                hi[k] = hi[k].max(sample[k]);
            }
        }
    }
    format!(
        "marker={:?} surround={:?} min={lo:?} max={hi:?}",
        yuv(x, y),
        yuv(x + 55, y)
    )
}

fn dots(frame: &impl YUVSource, eye: usize) -> Vec<Vec2> {
    let (_, us, vs) = frame.strides();
    let w = WIDTH as usize / 4;
    let h = HEIGHT as usize / 2;
    let mut mask = vec![false; w * h];
    for y in 1..h - 1 {
        let start = eye * w;
        for x in 1..w - 1 {
            mask[y * w + x] =
                frame.u()[y * us + x + start] < 100 && frame.v()[y * vs + x + start] < 76;
        }
    }
    let mut blobs = Vec::new();
    let mut stack = Vec::new();
    for i in 0..mask.len() {
        if !mask[i] {
            continue;
        }
        stack.push(i);
        mask[i] = false;
        let mut center = Vec2::ZERO;
        let mut area = 0;
        while let Some(k) = stack.pop() {
            center += Vec2::new((2 * (k % w) + 1) as f32, (2 * (k / w) + 1) as f32);
            area += 1;
            for j in [k - 1, k + 1, k - w, k + w] {
                if mask[j] {
                    stack.push(j);
                    mask[j] = false;
                }
            }
        }
        if area >= 20 {
            blobs.push((area, center / (area as f32)));
        }
    }
    blobs.sort_by_key(|x| std::cmp::Reverse(x.0));
    blobs.into_iter().take(7).map(|p| p.1).collect()
}

// The asymmetric vertical tangents are intentional. A symmetric 90-degree
// dummy HMD cannot detect swapped top and bottom, even with exact poses.
fn optical_pose(yaw: f32, pitch: f32, roll: f32, x: f32, y: f32, z: f32) -> Tracking {
    let q = Quat::from_euler(
        glam::EulerRot::YXZ,
        yaw.to_radians(),
        pitch.to_radians(),
        roll.to_radians(),
    );
    let mut t = Tracking {
        ipd: 0.06773,
        fov: [
            [-1.3763818, 0.8390996, -1.4281479, 0.96568877],
            [-0.8390996, 1.3763818, -1.4281479, 0.96568877],
        ],
        ..Tracking::default()
    };
    t.head.rotation = q.to_array();
    t.head.position = [x * 0.4, 1.62 + y * 0.4, z * 0.4];
    t
}

// Independent perturbations around every axis. The client tracks poses by
// sequence, never by assuming one tracking datagram per display interval.
fn walk_pose(seconds: f32) -> Tracking {
    let curve = |s: f32| {
        let a = s * std::f32::consts::TAU;
        optical_pose(
            9.0 * (0.77 * a).sin(),
            6.0 * (0.66 * a).cos(),
            5.0 * (0.87 * a).sin(),
            0.18 * (0.63 * a).sin(),
            0.11 * (0.94 * a).cos(),
            0.14 * (0.51 * a).sin(),
        )
    };
    let mut t = curve(seconds);
    let next = curve(seconds + 0.001);
    t.head.velocity = std::array::from_fn(|i| (next.head.position[i] - t.head.position[i]) * 1000.);
    let delta = Quat::from_array(next.head.rotation) * Quat::from_array(t.head.rotation).inverse();
    t.head.angular = (1000. * delta.to_scaled_axis()).to_array();
    t
}

fn reprojection_error(frame: &impl YUVSource, t: &Tracking) -> Option<(f32, f32)> {
    let mut error = 0f32;
    let mut centers = [0f32; 2];
    let mut predicted = [0f32; 2];
    for eye in 0..2 {
        let mut points = dots(frame, eye);
        if points.len() < 5 {
            return None;
        }
        for (i, p) in expected(t, eye)
            .map(Vec2::from_array)
            .into_iter()
            .enumerate()
        {
            let (j, delta) = points
                .iter()
                .enumerate()
                .map(|(j, c)| (j, p.distance(*c)))
                .min_by(|a, b| a.1.total_cmp(&b.1))?;
            let got = points.swap_remove(j);
            if i == 0 {
                centers[eye] = got.x;
                predicted[eye] = p.x;
            }
            error = error.max(delta);
        }
    }
    let disparity = (centers[0] - centers[1]) - (predicted[0] - predicted[1]);
    Some((error, disparity.abs()))
}

#[test]
fn full_motion_trajectory_stays_inside_both_eyes() {
    for tick in 0..720 {
        let pose = walk_pose(tick as f32 / 72.);
        assert!(pose.valid());
        for eye in 0..2 {
            for [x, y] in expected(&pose, eye) {
                assert!((20.0..(WIDTH / 2) as f32 - 20.).contains(&x));
                assert!((20.0..HEIGHT as f32 - 20.).contains(&y));
            }
        }
    }
}

#[test]
#[ignore = "opt-in: dedicated SteamVR session, no user apps or remote viewers"]
fn steamvr_geometry() -> Result<()> {
    ensure!(
        std::env::var("ORBIT_STEAMVR_PROBE").as_deref() == Ok("1"),
        "manual opt in required"
    );
    let mut gpu = Encoder::open(orbit_pcvr::DEFAULT_MBPS, true)?;
    let link = Host::create()?;
    let decoder = Decoder::new()?;
    let samples = [
        optical_pose(0., 0., 0., 0., 0., 0.),
        optical_pose(18., 0., 0., 0., 0., 0.),
        optical_pose(-18., 0., 0., 0., 0., 0.),
        optical_pose(0., 16., 0., 0., 0., 0.),
        optical_pose(0., -16., 0., 0., 0., 0.),
        optical_pose(0., 0., 15., 0., 0., 0.),
        optical_pose(0., 0., 0., 0.24, 0.15, -0.27),
        optical_pose(10., -9., -12., -0.18, -0.06, 0.20),
    ];
    let current = parking_lot::Mutex::new(samples[0]);
    let motion = parking_lot::Mutex::new(None::<Instant>);
    let walk = parking_lot::Mutex::new(None::<Instant>);
    let history = parking_lot::Mutex::new([None::<Tracking>; 256]);
    let velocities = parking_lot::Mutex::new([(0f32, Instant::now()); 256]);
    link.publish(samples[0]);
    let stop = std::sync::atomic::AtomicBool::new(false);
    use std::sync::atomic::Ordering::Relaxed;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut seq = 1u32;
            while !stop.load(Relaxed) {
                let mut t = *current.lock();
                if let Some(start) = *walk.lock() {
                    t = walk_pose(start.elapsed().as_secs_f32());
                    t.seq = seq;
                    history.lock()[seq as usize % 256] = Some(t);
                } else if let Some(start) = *motion.lock() {
                    let freq = std::f32::consts::TAU;
                    let a = start.elapsed().as_secs_f32() * freq;
                    let amp = 16f32.to_radians();
                    t = samples[0];
                    t.head.rotation = Quat::from_rotation_y(amp * a.sin()).to_array();
                    t.head.angular = [0., amp * freq * a.cos(), 0.];
                    velocities.lock()[seq as usize % 256] = (t.head.angular[1], Instant::now());
                }
                t.seq = seq;
                seq += 1;
                // Optional stress case. Keep the same sequence and pose, but
                // increase contention at the IPC boundary in bounded bursts.
                if std::env::var_os("ORBIT_STRESS_IPC").is_some() {
                    for _ in 0..128 {
                        link.publish(t);
                    }
                } else {
                    link.publish(t);
                }
                std::thread::sleep(Duration::from_secs_f64(1. / 72.));
            }
        });
        struct StopOnDrop<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for StopOnDrop<'_> {
            fn drop(&mut self) {
                self.0.store(true, Relaxed);
            }
        }
        let _stop_on_exit = StopOnDrop(&stop);
        let result = (|| -> Result<()> {
            if std::env::var_os("ORBIT_EXISTING_VR").is_none() {
                crate::tools::steamvr()?;
            }
            let mut previous = 0;
            let mut pump = |gpu: &mut Encoder, duration: Duration| -> Result<View> {
                let start = Instant::now();
                loop {
                    ensure!(
                        start.elapsed() < Duration::from_secs(30),
                        "No compositor frame"
                    );
                    if let Some((seq, handle, v)) = link.frame(previous) {
                        previous = seq;
                        let ready = start.elapsed() >= duration;
                        if ready {
                            gpu.copy(handle)?;
                        }
                        link.copied(seq);
                        if ready {
                            return Ok(v);
                        }
                    } else {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
            };
            pump(&mut gpu, Duration::from_secs(1))?;
            let scene = Scene::new(&samples[0])?;
            let mut worst = 0f32;
            let mut found = 0;
            for (step, t) in samples.iter().enumerate() {
                *current.lock() = *t;
                let v = pump(
                    &mut gpu,
                    if step == 0 {
                        Duration::from_secs(4)
                    } else {
                        Duration::from_millis(500)
                    },
                )?;
                scene.pose(t)?;
                let (key, data) = gpu.encode(v, true)?;
                ensure!(key);
                let (_, video) = View::split(&data).unwrap();
                let frame = decoder.decode(video)?;
                for eye in 0..2 {
                    let centers = dots(&frame, eye);
                    if centers.len() < 5 || std::env::var_os("ORBIT_TEST_LEVELS").is_some() {
                        println!(
                            "COLOR step={step} eye={eye} size={} {}",
                            video.len(),
                            marker_levels(&frame, t, eye)
                        );
                    }
                    let targets = expected(t, eye).map(Vec2::from_array);
                    let offset = centers.first().copied().unwrap_or(Vec2::NAN) - targets[0];
                    let error = targets
                        .iter()
                        .map(|p| {
                            centers
                                .iter()
                                .map(|c| p.distance(*c))
                                .fold(f32::INFINITY, f32::min)
                        })
                        .fold(0f32, f32::max);
                    if centers.len() >= 5 {
                        found += 1;
                    }
                    println!(
                        "OPTICS step={step} eye={eye} dots={} center delta=({:.1},{:.1}) max={error:.2}px",
                        centers.len(),
                        offset.x,
                        offset.y
                    );
                    if step == 0 {
                        println!("OPTICS observed {centers:.1?} targets {targets:.1?}");
                    }
                    worst = worst.max(error);
                }
            }
            println!("OPTICS detected={found}/16 worst={worst:.2}px");
            // Measure how well the pose carried by the frame matches the
            // actual rendered optical axis while turning at up to 100 deg/s.
            *motion.lock() = Some(Instant::now());
            pump(&mut gpu, Duration::from_millis(300))?;
            let start = Instant::now();
            let mut offsets = Vec::new();
            let mut errors = Vec::new();
            while start.elapsed() < Duration::from_secs(5) {
                let v = pump(&mut gpu, Duration::from_millis(1))?;
                let (speed, sent) = velocities.lock()[v.seq as usize % 256];
                let age_ms = sent.elapsed().as_secs_f32() * 1000.;
                let (_, data) = gpu.encode(v, true)?;
                let (_, video) = View::split(&data).unwrap();
                let frame = decoder.decode(video)?;
                let centers = dots(&frame, 0);
                if centers.len() < 5 {
                    continue;
                }
                let [left, right, _, _] = samples[0].fov[0];
                let tan = left + (right - left) * centers[0].x / (WIDTH / 2) as f32;
                let eye_x = -samples[0].ipd * 0.5;
                let observed = tan.atan() + (eye_x / (0.8 * tan.hypot(1.))).asin();
                let tagged = Quat::from_array(v.rotation).to_euler(glam::EulerRot::YXZ).0;
                let error = observed - tagged;
                errors.push(error.abs().to_degrees());
                if speed.abs() > 1.0 {
                    let skew = 1000. * error / speed;
                    if std::env::var_os("ORBIT_TEST_CLOCK").is_some() {
                        println!("CLOCK {age_ms:.3} {skew:.3}");
                    }
                    offsets.push(skew);
                }
            }
            ensure!(
                errors.len() >= 25 && !offsets.is_empty(),
                "Insufficient motion samples"
            );
            errors.sort_by(f32::total_cmp);
            offsets.sort_by(f32::total_cmp);
            println!(
                "OPTICS moving n={} angular error median={:.3} p95={:.3} max={:.3} degrees, apparent offset p10={:.2} median={:.2} p90={:.2}ms",
                errors.len(),
                errors[errors.len() / 2],
                errors[errors.len() * 95 / 100],
                errors.last().unwrap(),
                offsets[offsets.len() / 10],
                offsets[offsets.len() / 2],
                offsets[offsets.len() * 9 / 10]
            );
            ensure!(
                errors[errors.len() * 95 / 100] < 1.8,
                "Pose tag trails or leads the image"
            );
            // Even if a static marker is missing, collect independent motion data.
            // A head tilt changes both the apparent perspective and stereo
            // disparity. Compare all ten projected markers with the specific
            // pose associated with the transmitted frame, including translation.
            *walk.lock() = Some(Instant::now());
            pump(&mut gpu, Duration::from_millis(380))?;
            let start = Instant::now();
            let mut measured = Vec::new();
            let mut disparities = Vec::new();
            let mut examined = 0;
            while start.elapsed() < Duration::from_secs(6) {
                let v = pump(&mut gpu, Duration::from_millis(1))?;
                let Some(t) = history.lock()[v.seq as usize % 256] else {
                    continue;
                };
                ensure!(
                    t.seq == v.seq && t.head.rotation == v.rotation,
                    "pose mismatch"
                );
                let (_, data) = gpu.encode(v, true)?;
                let (_, video) = View::split(&data).unwrap();
                let frame = decoder.decode(video)?;
                examined += 1;
                if let Some((worst, parallax)) = reprojection_error(&frame, &t) {
                    measured.push(worst);
                    disparities.push(parallax);
                }
            }
            println!(
                "OPTICS stereo markers found {}/{}",
                measured.len(),
                examined
            );
            ensure!(
                measured.len() >= 25 && measured.len() * 10 >= examined * 9,
                "insufficient 6DoF samples"
            );
            measured.sort_by(f32::total_cmp);
            disparities.sort_by(f32::total_cmp);
            let n = measured.len();
            println!(
                "OPTICS 6DoF n={n}/{examined} maximum across ten marks median={:.2}px p95={:.2}px max={:.2}px, disparity p95={:.2}px max={:.2}px",
                measured[n / 2],
                measured[n * 95 / 100],
                measured[n - 1],
                disparities[n * 95 / 100],
                disparities[n - 1]
            );
            ensure!(
                measured[n * 95 / 100] < 5. && disparities[n * 95 / 100] < 3.,
                "Incorrect moving 6DoF projection"
            );
            ensure!(found == 16 && worst < 5.0, "Optical misalignment");
            Ok(())
        })();
        stop.store(true, Relaxed);
        result
    })
}
#[test]
#[ignore = "opt-in 72 Hz dedicated SteamVR compositor and NVENC comparison"]
fn steamvr_pacing() -> Result<()> {
    ensure!(std::env::var("ORBIT_STEAMVR_PROBE").as_deref() == Ok("1"));
    let link = Host::create()?;
    let mut previous = 0;
    let mut t = optical_pose(0., 0., 0., 0., 0., 0.);
    let mut t0 = Instant::now();
    for (profile, hevc, aq) in [
        (0, true, false),
        (4, true, true),
        (4, true, false),
        (3, true, true),
        (3, true, false),
        (2, true, true),
        (2, true, false),
        (3, false, true),
        (3, false, false),
    ] {
        let mut gpu = if profile > 0 {
            Some(Encoder::preset(140, hevc, profile, aq)?)
        } else {
            None
        };
        let started = Instant::now();
        let mut gap = Vec::new();
        let mut encode = Vec::new();
        let mut sleep = Vec::new();
        let mut last = None;
        let mut skipped = 0;
        let mut total = 0;
        while started.elapsed() < Duration::from_secs(5) {
            if t0.elapsed() > Duration::from_millis(10) || t.seq == 0 {
                t.seq += 1;
                link.publish(t);
                t0 = Instant::now();
            }
            if let Some((seq, handle, v)) = link.frame(previous) {
                let before = Instant::now();
                let missed = seq.wrapping_sub(previous) / 2;
                previous = seq;
                if let Some(g) = gpu.as_mut() {
                    g.copy(handle)?;
                }
                link.copied(seq);
                if let Some(g) = gpu.as_mut() {
                    let (_, data) = g.encode(v, false)?;
                    total += data.len();
                }
                if started.elapsed() > Duration::from_millis(750) {
                    if let Some(old) = last {
                        gap.push(before.duration_since(old).as_micros() as u32);
                        skipped += missed.saturating_sub(1);
                    }
                    last = Some(before);
                    encode.push(before.elapsed().as_micros() as u32);
                }
            } else {
                let begin = Instant::now();
                std::thread::sleep(Duration::from_micros(320));
                sleep.push(begin.elapsed().as_micros() as u32);
            }
        }
        ensure!(gap.len() >= 30 && !sleep.is_empty(), "no compositor frames");
        let percentiles = |v: &mut [u32]| {
            v.sort_unstable();
            [v[v.len() / 2], v[v.len() * 95 / 100], v[v.len() - 1]]
        };
        println!(
            "PACE P{profile} hevc={hevc} aq={aq} FPS={:.1} skipped={skipped} gap_us={:?} work_us={:?} sleep_us={:?} Mbps={:.1}",
            gap.len() as f32 * 1e6 / gap.iter().sum::<u32>() as f32,
            percentiles(&mut gap),
            percentiles(&mut encode),
            percentiles(&mut sleep),
            total as f32 * 8e-6 / started.elapsed().as_secs_f32()
        );
    }
    link.pause();
    Ok(())
}
