//! Dedicated local SteamVR session only. Publishes a known moving hand
//! through the driver, then reads it back via game-facing OpenXR.
#![cfg(windows)]
use anyhow::{Context, Result, ensure};
use glam::{Quat, Vec3};
use openxr as xr;
mod common;
use common::{specimen, virtual_hands};
use orbit_pcvr::ipc::Host;
use std::{
    ffi::c_void,
    path::PathBuf,
    ptr,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
    time::{Duration, Instant},
};

#[link(name = "d3d11")]
unsafe extern "system" {
    fn D3D11CreateDevice(
        adapter: *mut c_void,
        driver: u32,
        software: *mut c_void,
        flags: u32,
        levels: *const i32,
        count: u32,
        sdk: u32,
        device: *mut *mut c_void,
        selected: *mut i32,
        immediate: *mut *mut c_void,
    ) -> i32;
}
struct Device(*mut c_void);
impl Drop for Device {
    fn drop(&mut self) {
        // Third IUnknown method on this ID3D11Device.
        unsafe {
            let table = *(self.0 as *const *const *const c_void);
            let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                std::mem::transmute(*table.add(2));
            release(self.0);
        }
    }
}
fn read_client(phase: &AtomicUsize) -> Result<()> {
    let manifest = PathBuf::from(
        std::env::var_os("XR_RUNTIME_JSON")
            .context("test needs a process-local SteamVR runtime")?,
    );
    ensure!(
        manifest.ends_with("steamxr_win64.json") && manifest.is_absolute() && manifest.is_file()
    );
    let path = manifest
        .parent()
        .unwrap()
        .join(r"bin\win64\openxr_loader.dll");
    ensure!(path.is_file());
    let entry = unsafe { xr::Entry::load_from(&path, &()) }?;
    let extensions = entry.enumerate_extensions()?;
    println!(
        "SteamXR advertises hands={} hand interaction={} data sources={}",
        extensions.ext_hand_tracking,
        extensions.ext_hand_interaction,
        extensions.ext_hand_tracking_data_source
    );
    ensure!(
        extensions.khr_d3d11_enable && extensions.ext_hand_tracking,
        "SteamVR not advertising hand tracking"
    );
    let mut ext = xr::ExtensionSet::default();
    ext.khr_d3d11_enable = true;
    ext.ext_hand_tracking = true;
    ext.ext_hand_tracking_data_source = extensions.ext_hand_tracking_data_source;
    let instance = entry.create_instance(
        &xr::ApplicationInfo {
            application_name: "OrbitDesk hand lab",
            application_version: 1,
            engine_name: "OrbitDesk",
            engine_version: 1,
            api_version: xr::Version::new(1, 0, 0),
        },
        &ext,
        &[],
        &(),
    )?;
    let runtime = instance.properties()?.runtime_name;
    println!("XR runtime {runtime}");
    ensure!(
        runtime.to_ascii_lowercase().contains("steam"),
        "test requires SteamVR runtime"
    );
    let system = instance.system(xr::FormFactor::HEAD_MOUNTED_DISPLAY)?;
    let support = instance.supports_hand_tracking(system)?;
    println!("System hand tracking support={support}");
    ensure!(support, "runtime did not expose hands");
    let _requirements = instance.graphics_requirements::<xr::D3D11>(system)?;
    let mut device = ptr::null_mut();
    let code = unsafe {
        D3D11CreateDevice(
            ptr::null_mut(),
            1,
            ptr::null_mut(),
            0,
            ptr::null(),
            0,
            7,
            &mut device,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    };
    ensure!(code >= 0 && !device.is_null(), "no test graphics device");
    let device = Device(device);
    let binding = xr::d3d::SessionCreateInfoD3D11 {
        device: device.0.cast(),
    };
    let (session, mut waiter, mut frames) =
        unsafe { instance.create_session::<xr::D3D11>(system, &binding) }?;
    let space =
        session.create_reference_space(xr::ReferenceSpaceType::VIEW, xr::Posef::IDENTITY)?;
    let create = |side| {
        if ext.ext_hand_tracking_data_source && std::env::var_os("ORBIT_HANDS_ONLY").is_some() {
            session.create_hand_tracker_with_data_sources(
                side,
                &[xr::HandTrackingDataSourceEXT::UNOBSTRUCTED],
            )
        } else {
            session.create_hand_tracker(side)
        }
    };
    let trackers = [create(xr::Hand::LEFT)?, create(xr::Hand::RIGHT)?];
    let mut events = xr::EventDataBuffer::new();
    let mut started = false;
    let clock = Instant::now();
    let mut valid = [0; 2];
    let mut min = [10f32; 2];
    let mut max = [0f32; 2];
    let mut count = 0;
    let mut samples = [[0u32; 2]; 5];
    let mut worst = [[0f32; 2]; 26];
    let mut printed = false;
    while clock.elapsed() < Duration::from_secs(8) {
        while let Some(ev) = instance.poll_event(&mut events)? {
            if let xr::Event::SessionStateChanged(state) = ev {
                println!("Game session {:?}", state.state());
                match state.state() {
                    xr::SessionState::READY => {
                        session.begin(xr::ViewConfigurationType::PRIMARY_STEREO)?;
                        started = true;
                    }
                    xr::SessionState::STOPPING => {
                        session.end()?;
                        started = false;
                    }
                    _ => {}
                }
            }
        }
        if !started {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        let f = waiter.wait()?;
        frames.begin()?;
        for (side, tracker) in trackers.iter().enumerate() {
            if let Some(joints) = space.locate_hand_joints(tracker, f.predicted_display_time)? {
                let flags = xr::SpaceLocationFlags::POSITION_VALID
                    | xr::SpaceLocationFlags::ORIENTATION_VALID;
                if joints.iter().any(|j| !j.location_flags.contains(flags)) {
                    continue;
                }
                let position = |i: usize| {
                    let p = joints[i].pose.position;
                    Vec3::new(p.x, p.y, p.z)
                };
                let posture = phase.load(Relaxed);
                let delta = position(10) - position(1);
                if count % 44 >= 24 && count < 220 {
                    let targets = specimen(side, posture, 0.);
                    let mut mm = [0f32; 26];
                    let mut angles = [0f32; 26];
                    for i in 0..26 {
                        if posture == 0 && (7..=10).contains(&i) {
                            continue;
                        }
                        let p = targets[i].position - Vec3::Y * 1.62;
                        let q = joints[i].pose.orientation;
                        let rot = Quat::from_xyzw(q.x, q.y, q.z, q.w);
                        mm[i] = (position(i) - p).length() * 1000.;
                        let err = targets[i].orientation.conjugate() * rot;
                        angles[i] = (2. * err.xyz().length().atan2(err.w.abs())).to_degrees();
                    }
                    samples[posture][side] += 1;
                    for i in 0..26 {
                        worst[i][0] = worst[i][0].max(mm[i]);
                        worst[i][1] = worst[i][1].max(angles[i]);
                    }
                    if samples[posture][side] == 1 {
                        println!(
                            "ALIGN pose={posture} side={side} peak_mm={:.3} peak_deg={:.3}",
                            mm.into_iter().fold(0., f32::max),
                            angles.into_iter().fold(0., f32::max)
                        );
                    }
                }
                if !printed || valid[side] == 0 {
                    println!(
                        "game side {side} wrist {:?} index-minus-wrist {delta:?}",
                        position(1)
                    );
                    printed = true;
                }
                valid[side] += 1;
                min[side] = min[side].min(delta.length());
                max[side] = max[side].max(delta.length());
            }
        }
        frames.end(
            f.predicted_display_time,
            xr::EnvironmentBlendMode::OPAQUE,
            &[],
        )?;
        count += 1;
        phase.store((count / 44).min(4), Relaxed);
        if count > 220 {
            break;
        }
    }
    let _ = session.request_exit();
    println!(
        "Game received {valid:?} complete 26-joint hands across {count} frames, index-to-wrist range {min:?}..{max:?} m"
    );
    println!("ALIGN samples={samples:?} worst_mm_deg={worst:.3?}");
    ensure!(
        samples.iter().flatten().all(|n| *n >= 10),
        "unobserved pose"
    );
    for (i, [mm, deg]) in worst.into_iter().enumerate() {
        ensure!(
            mm < 1.0 && deg < 0.25,
            "alignment joint {i} off by {mm} mm, {deg} degrees"
        );
    }
    for i in 0..2 {
        ensure!(
            valid[i] >= 60 && max[i] - min[i] > 0.025 && max[i] < 0.30,
            "missing or static hand {i}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "uses the installed SteamVR driver in a dedicated local test session"]
fn game_hands() -> Result<()> {
    ensure!(std::env::var("ORBIT_STEAMVR_PROBE").as_deref() == Ok("1"));
    let host = Host::create()?;
    let stop = AtomicBool::new(false);
    let phase = AtomicUsize::new(0);
    let result = std::thread::scope(|scope| {
        scope.spawn(|| {
            let start = Instant::now();
            let (mut seq, mut seen) = (0, 0);
            while !stop.load(Relaxed) && start.elapsed() < Duration::from_secs(40) {
                seq += 1;
                host.publish(virtual_hands(
                    start.elapsed().as_secs_f32(),
                    seq,
                    phase.load(Relaxed),
                ));
                if let Some((frame, _, _)) = host.frame(seen) {
                    seen = frame;
                    host.copied(seen);
                }
                std::thread::sleep(Duration::from_millis(8));
            }
        });
        let start = Instant::now();
        while !host.active() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let result = if host.active() {
            read_client(&phase)
        } else {
            Err(anyhow::anyhow!("driver not active"))
        };
        stop.store(true, Relaxed);
        result
    });
    host.pause();
    result
}
