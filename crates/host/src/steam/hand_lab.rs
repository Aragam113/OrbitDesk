//! Dedicated local OpenVR test. Runs as an independent SteamVR client.
//! A game manifest, if supplied, is read in place. No app ID, saved
//! bindings, game binary, user preferences or game process are touched.
#[path = "../../../pcvr/tests/common/mod.rs"]
mod fixture;
mod scene;
use super::*;
use crate::pcvr::grip;
use glam::{Quat, Vec3};
use orbit_pcvr::{
    Tracking, buttons,
    ipc::Host,
    skeleton::{Bone, Joint, PackedHand, raw_from_aim},
};
use std::{ffi::CString, path::PathBuf, time::Instant};

#[repr(C)]
#[derive(Default)]
struct Set {
    main: u64,
    device: u64,
    secondary: u64,
    pad: u32,
    priority: i32,
}
#[repr(C)]
#[derive(Default)]
struct Skeletal {
    active: bool,
    origin: u64,
}
#[repr(C)]
struct Origin {
    path: u64,
    device: u32,
    component: [u8; 128],
}
#[repr(C)]
#[derive(Default)]
struct Summary {
    curl: [f32; 5],
    splay: [f32; 4],
}
const _: () = assert!(
    size_of::<Set>() == 32
        && size_of::<Skeletal>() == 16
        && size_of::<Origin>() == 144
        && size_of::<Summary>() == 36
        && size_of::<Bone>() == 32
);
type Manifest = unsafe extern "system" fn(*const c_char) -> i32;
type Lookup = unsafe extern "system" fn(*const c_char, *mut u64) -> i32;
type SyncActions = unsafe extern "system" fn(*const Set, u32, u32) -> i32;
type Data = unsafe extern "system" fn(u64, *mut Skeletal, u32) -> i32;
type GetOrigin = unsafe extern "system" fn(u64, *mut Origin, u32) -> i32;
type Count = unsafe extern "system" fn(u64, *mut u32) -> i32;
type Level = unsafe extern "system" fn(u64, *mut i32) -> i32;
type Bones = unsafe extern "system" fn(u64, i32, i32, *mut Bone, u32) -> i32;
type Curls = unsafe extern "system" fn(u64, i32, *mut Summary) -> i32;

type StringProp = unsafe extern "system" fn(u32, i32, *mut c_char, u32, *mut i32) -> u32;

type Available = unsafe extern "system" fn() -> bool;
type CurrentScene = unsafe extern "system" fn() -> u32;
#[repr(C)]
#[derive(Default)]
struct Digital {
    active: bool,
    origin: u64,
    state: bool,
    changed: bool,
    time: f32,
}
#[repr(C)]
#[derive(Default)]
struct JointPose {
    active: bool,
    origin: u64,
    matrix: [[f32; 4]; 3],
    linear: [f32; 3],
    angular: [f32; 3],
    result: i32,
    valid: bool,
    connected: bool,
}
const _: () = assert!(size_of::<Digital>() == 24 && size_of::<JointPose>() == 96);
type ReadDigital = unsafe extern "system" fn(u64, *mut Digital, u32, u64) -> i32;
type ReadPose = unsafe extern "system" fn(u64, i32, f32, *mut JointPose, u32, u64) -> i32;
struct Lab {
    pose: [u64; 2],
    triggers: [u64; 2],
    grips: [u64; 2],
    surface: scene::Surface,
    _client: Runtime,
    apps: Table,
    input: Table,
    set: Set,
    actions: [u64; 2],
}
struct Reading {
    model: [Bone; 31],
    device: u32,
    level: i32,
    profile: String,
    flex: [f32; 5],
    excursion: [f32; 5],
    summary: [[f32; 5]; 2],
}
impl Lab {
    fn open(manifest: &Path) -> Result<Self> {
        ensure!(
            manifest.is_absolute()
                && manifest.is_file()
                && manifest.extension().is_some_and(|s| s == "json")
        );
        let path = CString::new(manifest.to_str().context("manifest path")?)?;
        let client = Runtime::connect_as(&crate::pcvr::runtime::detect()?.api(), 1)?;
        // Checked by tools/Check-OpenVR.ps1 against Valve's Win64 C API.
        unsafe {
            let query = *client._lib.get::<Query>(b"VR_GetGenericInterface\0")?;
            let mut err = 0;
            let v = query(c"FnTable:IVRInput_011".as_ptr(), &mut err);
            ensure!(!v.is_null() && err == 0, "missing IVRInput_011");
            ok(method!(v, 0, Manifest)(path.as_ptr()), "manifest")?;
            let mut set = Set::default();
            ok(
                method!(v, 1, Lookup)(c"/actions/main".as_ptr(), &mut set.main),
                "main action set",
            )?;
            let mut actions = [0; 2];
            for (dst, name) in actions.iter_mut().zip([
                c"/actions/main/in/skeletonleft",
                c"/actions/main/in/skeletonright",
            ]) {
                ok(method!(v, 2, Lookup)(name.as_ptr(), dst), "skeleton action")?;
                ensure!(*dst != 0);
            }
            let apps = query(c"FnTable:IVRApplications_008".as_ptr(), &mut err);
            ensure!(!apps.is_null() && err == 0, "missing IVRApplications_008");
            let comp = query(c"FnTable:IVRCompositor_029".as_ptr(), &mut err);
            ensure!(!comp.is_null() && err == 0, "missing IVRCompositor_029");
            let surface = scene::Surface::new(comp)?;
            let lookup = |name: &std::ffi::CStr| -> Result<u64> {
                let mut h = 0;
                ok(
                    method!(v, 2, Lookup)(name.as_ptr(), &mut h),
                    "controller action",
                )?;
                Ok(h)
            };
            let pose = [
                lookup(c"/actions/main/in/controllerleft")?,
                lookup(c"/actions/main/in/controllerright")?,
            ];
            let triggers = [
                lookup(c"/actions/main/in/JJHMD_Left_Trigger")?,
                lookup(c"/actions/main/in/JJHMD_Right_Trigger")?,
            ];
            let grips = [
                lookup(c"/actions/main/in/JJHMD_Left_Grip")?,
                lookup(c"/actions/main/in/JJHMD_Right_Grip")?,
            ];
            Ok(Self {
                pose,
                triggers,
                grips,
                surface,
                _client: client,
                apps,
                input: v,
                set,
                actions,
            })
        }
    }
    fn focused(&self) -> (bool, bool) {
        let s = self._client.system;
        unsafe {
            (
                method!(self.apps, 30, CurrentScene)() == std::process::id(),
                method!(s, 42, Available)(),
            )
        }
    }
    fn dashboard(&self) -> bool {
        unsafe { method!(self._client.overlay, 68, Available)() }
    }
    fn sync(&self) -> Result<()> {
        self.surface.present()?;
        unsafe {
            ok(
                method!(self.input, 4, SyncActions)(&self.set, size_of::<Set>() as _, 1),
                "UpdateActionState",
            )
        }
    }
    fn controls(&self, side: usize) -> Result<([bool; 2], Joint)> {
        let mut pose = JointPose::default();
        let v = self.input;
        let mut pressed = [false; 2];
        unsafe {
            ok(
                method!(v, 7, ReadPose)(
                    self.pose[side],
                    2,
                    0.,
                    &mut pose,
                    size_of::<JointPose>() as _,
                    0,
                ),
                "game pose action",
            )?;
            ensure!(
                pose.active && pose.valid && pose.connected,
                "no pose for {side}"
            );
            for (dst, id) in pressed
                .iter_mut()
                .zip([self.triggers[side], self.grips[side]])
            {
                let mut d = Digital::default();
                ok(
                    method!(v, 5, ReadDigital)(id, &mut d, size_of::<Digital>() as _, 0),
                    "digital",
                )?;
                ensure!(d.active, "no trigger or grip for {side}");
                *dst = d.state;
            }
        }
        let [x, y, z] = pose.matrix.map(|r| Vec3::from_slice(&r));
        Ok((
            pressed,
            Joint {
                position: Vec3::from_array(pose.matrix.map(|r| r[3])),
                orientation: Quat::from_mat3(&glam::Mat3::from_cols(x, y, z).transpose())
                    .normalize(),
            },
        ))
    }
    // The local wrist is the bridge between an application's raw action
    // and its anatomical hand. Record just the orientation for comparison.
    fn reference_wrist(&self, side: usize, posture: i32) -> Result<Quat> {
        let mut model = [Bone::from(Joint::default()); 31];
        unsafe {
            ok(
                method!(self.input, 17, Bones)(
                    self.actions[side],
                    0,
                    posture,
                    model.as_mut_ptr(),
                    31,
                ),
                "GetSkeletalReferenceTransforms",
            )?;
        }
        Ok(bone_rotation(model[1]))
    }
    fn read(&self, side: usize) -> Result<Option<Reading>> {
        let v = self.input;
        let s = self._client.system;
        let a = self.actions[side];
        unsafe {
            let mut data = Skeletal::default();
            ok(
                method!(v, 9, Data)(a, &mut data, size_of::<Skeletal>() as _),
                "GetSkeletalActionData",
            )?;
            if !data.active {
                return Ok(None);
            }
            let mut origin = Origin {
                path: 0,
                device: u32::MAX,
                component: [0; 128],
            };
            ok(
                method!(v, 26, GetOrigin)(data.origin, &mut origin, size_of::<Origin>() as _),
                "GetOriginTrackedDeviceInfo",
            )?;
            let device = origin.device;
            let mut expected = 0;
            let source = if side == 0 {
                c"/user/hand/left"
            } else {
                c"/user/hand/right"
            };
            ok(
                method!(v, 3, Lookup)(source.as_ptr(), &mut expected),
                "GetInputSourceHandle",
            )?;
            ensure!(
                origin.path == expected,
                "incorrect action origin for side {side}: {device}"
            );
            let mut buf = [0u8; 128];
            let mut err = 0;
            let n =
                method!(s, 28, StringProp)(device, 7000, buf.as_mut_ptr().cast(), 128, &mut err);
            ensure!(err == 0 && n > 1 && n <= 128);
            let profile = String::from_utf8_lossy(&buf[..n as usize - 1]).to_string();
            let mut level = -1;
            let mut count = 0;
            ok(method!(v, 14, Count)(a, &mut count), "GetBoneCount")?;
            ensure!(count == 31);
            ok(
                method!(v, 18, Level)(a, &mut level),
                "GetSkeletalTrackingLevel",
            )?;
            let mut local = [Bone::from(Joint::default()); 31];
            let mut model = local;
            let get = method!(v, 19, Bones);
            ok(
                get(a, 1, 0, local.as_mut_ptr(), 31),
                "parent with controller",
            )?;
            ok(
                get(a, 0, 1, model.as_mut_ptr(), 31),
                "model without controller",
            )?;
            for b in local.iter().chain(model.iter()) {
                ensure!(
                    b.position.iter().all(|n| n.is_finite())
                        && (b.wxyz.iter().map(|n| n * n).sum::<f32>() - 1.).abs() < 0.01,
                    "invalid bone"
                );
            }
            let flex = [3, 8, 13, 18, 23].map(|i| 2. * local[i].wxyz[0].abs().min(1.).acos());
            let position = |i: usize| Vec3::from_slice(&model[i].position);
            let excursion = [5, 10, 15, 20, 25].map(|i| position(i).distance(position(1)));
            let mut summary = [[0.; 5]; 2];
            for (i, dst) in summary.iter_mut().enumerate() {
                let mut d = Summary::default();
                ok(
                    method!(v, 20, Curls)(a, i as _, &mut d),
                    "GetSkeletalSummaryData",
                )?;
                ensure!(d.curl.iter().all(|x| x.is_finite()));
                *dst = d.curl;
            }
            Ok(Some(Reading {
                model,
                device,
                level,
                profile,
                flex,
                excursion,
                summary,
            }))
        }
    }
}

fn bone_rotation(bone: Bone) -> Quat {
    let [w, x, y, z] = bone.wxyz;
    Quat::from_xyzw(x, y, z, w).normalize()
}
fn angle_degrees(a: Quat, b: Quat) -> f32 {
    let dq = a.conjugate() * b;
    (2. * dq.xyz().length().atan2(dq.w.abs())).to_degrees()
}

// Reconstruct through the actual action matrix and the model-space
// skeleton returned by SteamVR, without using the driver's conversion code.
fn pose_error(side: usize, posture: usize, base: Joint, model: &[Bone; 31]) -> Result<()> {
    let joints = fixture::specimen(side, posture, 0.);
    let pivot = joints[0];
    // Infer anatomical axes independently from a neutral hand gripping a
    // Touch. Test the returned device, then all world-space bones below.
    let sign = if side == 0 { 1. } else { -1. };
    let palm_axes =
        Quat::from_rotation_z(sign * std::f32::consts::FRAC_PI_2) * Quat::from_rotation_x(-0.2);
    ensure!(
        base.position.distance(pivot.position) < 0.00015
            && angle_degrees(base.orientation * palm_axes, pivot.orientation) < 0.01,
        "controller not on palm: {base:?} {pivot:?}"
    );
    let mut mm = [0f32; 26];
    let mut deg = [0f32; 26];
    let signed = if side == 0 { 1. } else { -1. };
    for i in 1..26 {
        let p = base.position + base.orientation * Vec3::from_slice(&model[i].position);
        let [w, x, y, z] = model[i].wxyz;
        let rot = base.orientation * Quat::from_xyzw(x, y, z, w);
        let q = joints[i].orientation;
        let expected = if i == 1 {
            glam::Mat3::from_cols(q * Vec3::Y * signed, q * Vec3::X * signed, q * Vec3::NEG_Z)
        } else {
            glam::Mat3::from_cols(
                q * Vec3::NEG_Z * signed,
                q * Vec3::NEG_Y * signed,
                q * Vec3::NEG_X,
            )
        };
        let angle = Quat::from_mat3(&expected).conjugate() * rot;
        deg[i] = (2. * angle.xyz().length().atan2(angle.w.abs())).to_degrees();
        mm[i] = p.distance(fixture::outer(&joints, i).position) * 1000.;
    }
    let peak = |v: [f32; 26]| v.into_iter().fold(0., f32::max);
    println!(
        "ALIGN OpenVR side={side} pose={posture} peak={:.3}mm {:.3}deg, wrist={:.3}mm {:.3}deg",
        peak(mm),
        peak(deg),
        mm[1],
        deg[1]
    );
    ensure!(
        peak(mm) < 0.2 && peak(deg) < 0.1,
        "pose {posture} side={side} errors mm={mm:.3?} deg={deg:.3?}"
    );
    Ok(())
}

// Fixed palm centre, independent aim, three isolated axes. Verify the raw
// action and the anatomical wrist through a separate OpenVR application.
const SWEEPS: [f32; 4] = [30., 60., 90., 170.];
const SWEEP_START: usize = 22;
fn sweep(stage: usize, side: usize) -> (Quat, &'static str, f32) {
    let n = stage - SWEEP_START;
    let (a, label) = [(Vec3::Z, "roll"), (Vec3::X, "pitch"), (Vec3::Y, "yaw")][n / 4];
    let degrees = SWEEPS[n % 4] * if side == 0 { 1. } else { -1. };
    (
        Quat::from_axis_angle(a, degrees.to_radians()),
        label,
        degrees,
    )
}
fn sweep_sample(stage: usize, seq: u32) -> Tracking {
    let mut t = fixture::virtual_hands(0., seq, 0);
    for side in 0..2 {
        let c = t.hands[side];
        let raw = Joint {
            position: c.pose.position.into(),
            orientation: Quat::from_array(c.pose.rotation),
        };
        let joints = fixture::specimen(side, 0, 0.);
        let palm = joints[0];
        let (q, _, _) = sweep(stage, side);
        let turn = |j: Joint| {
            Joint {
                position: palm.position + q * (j.position - palm.position),
                orientation: (q * j.orientation).normalize(),
            }
            .relative_to(raw)
        };
        let local = std::array::from_fn(|i| turn(fixture::outer(&joints, i + 1)));
        t.fingers[side] = PackedHand::pack_at(&local, turn(palm)).unwrap();
    }
    t
}
// One bent finger at a time, different orders on the two hands. The
// virtual controller pose and all buttons stay still throughout.
fn hands(phase: usize, seq: u32) -> Tracking {
    if (SWEEP_START..SWEEP_START + 12).contains(&phase) {
        return sweep_sample(phase, seq);
    }
    if (17..=21).contains(&phase) {
        return fixture::virtual_hands(0., seq, phase - 17);
    }
    let mut t = Tracking {
        seq,
        ipd: 0.06773,
        ..Default::default()
    };
    t.head.position = [0., 1.62, 0.];
    for side in 0..2 {
        let sign = if side == 0 { 1. } else { -1. };
        let palm = Vec3::new(-sign * 0.2, 1.30, -0.48);
        let raw = raw_from_aim(side, palm, Quat::IDENTITY);
        let hand = &mut t.hands[side];
        hand.pose.position = raw.position.to_array();
        hand.pose.rotation = raw.orientation.to_array();
        if phase == 0 || phase == 10 || (phase == 8 && side == 0) {
            // A physical controller enters the host as an OpenXR grip.
            hand.buttons = buttons::TRACKED;
            hand.pose.position = palm.to_array();
            hand.pose.rotation = Quat::from_rotation_x(0.31).to_array();
            continue;
        }
        if phase == 7 && side == 0 {
            continue;
        }
        hand.buttons = buttons::TRACKED | buttons::OPTICAL;
        if side == 0 && phase == 99 {
            hand.buttons |= buttons::MENU;
        }
        if phase == 14 + side {
            hand.trigger = 1.;
            hand.buttons |= buttons::TRIGGER_TOUCH;
        }
        if phase == 15 - side {
            hand.squeeze = 1.;
        }
        let mut joints = [Joint::default(); 25];
        let wrist = palm + Vec3::Z * 0.05;
        joints[0].position = wrist;
        for (finger, start) in [2, 6, 11, 16, 21].into_iter().enumerate() {
            let bent = match phase {
                2..=6 => finger == (if side == 0 { phase - 2 } else { 6 - phase }),
                7 => finger == 3,
                8 => finger == 4,
                9 => true,
                _ => false,
            };
            let mut p = wrist + Vec3::new((2. - finger as f32) * 0.016 * sign, 0., -0.01);
            let mut q = if finger == 0 {
                Quat::from_rotation_y(-0.74 * sign)
            } else {
                Quat::IDENTITY
            };
            for step in 0..if finger == 0 { 4 } else { 5 } {
                if bent && step > 0 {
                    q *= Quat::from_rotation_x(-[0., 1., 1.25, 0.88, 0.][step]);
                }
                joints[start - 1 + step] = Joint {
                    position: p,
                    orientation: q,
                };
                p += q
                    * Vec3::NEG_Z
                    * if finger == 0 {
                        [0.034, 0.031, 0.024, 0.][step]
                    } else {
                        [0.063, 0.041, 0.025, 0.019, 0.][step]
                    };
            }
        }
        t.fingers[side] = PackedHand::pack(&joints.map(|j| j.relative_to(raw))).unwrap();
    }
    t
}

#[test]
#[ignore = "dedicated idle SteamVR session and local action manifest required"]
fn openvr_hand_actions() -> Result<()> {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    ensure!(std::env::var("ORBIT_STEAMVR_PROBE").as_deref() == Ok("1"));
    let manifest = PathBuf::from(
        std::env::var_os("ORBIT_INPUT_MANIFEST").context("provide a local OpenVR manifest")?,
    );
    let want_profile =
        std::env::var("ORBIT_EXPECT_PROFILE").unwrap_or_else(|_| "orbitdesk_hand".into());
    let native = std::env::var_os("ORBIT_NATIVE_HANDS").is_some();
    let calibration = grip::Calibration::load();
    let host = Host::create()?;
    let phase = AtomicUsize::new(1);
    let result = thread::scope(|scope| {
        scope.spawn(|| {
            let start = Instant::now();
            let (mut seq, mut seen) = (0, 0);
            let mut last_phase = usize::MAX;
            let mut picked_up = start;
            while start.elapsed() < Duration::from_secs(65) {
                let stage = phase.load(Relaxed);
                if stage == usize::MAX {
                    break;
                }
                seq += 1;
                let mut sample = hands(stage, seq);
                if last_phase != stage {
                    picked_up = Instant::now();
                    last_phase = stage;
                }
                // After a long idle period SteamVR waits for real controller
                // activity. Model a pickup before each stationary measurement
                // in the lab only. Leave the isolated curl stages untouched.
                let a = picked_up.elapsed().as_secs_f32() / 0.32;
                if matches!(stage, 0 | 1 | 10 | 11 | 12 | 13) && a < 1. {
                    for h in &mut sample.hands {
                        let rise = 0.11 * (a * std::f32::consts::PI).sin();
                        h.pose.position[1] -= rise;
                        h.pose.rotation = (Quat::from_array(h.pose.rotation)
                            * Quat::from_rotation_x(2.5 * rise))
                        .normalize()
                        .to_array();
                    }
                }
                let wire = Tracking::decode(&sample.encode()).unwrap();
                assert!(host.publish(grip::for_driver(wire, calibration)));
                if let Some((id, _, _)) = host.frame(seen) {
                    seen = id;
                    host.copied(seen);
                }
                thread::sleep(Duration::from_millis(9));
            }
        });
        let result = (|| -> Result<()> {
            let start = Instant::now();
            if std::env::var_os("ORBIT_START_STEAMVR").is_some() {
                crate::tools::steamvr()?;
            }
            while !host.active() && start.elapsed() < Duration::from_secs(32) {
                thread::sleep(Duration::from_millis(20));
            }
            ensure!(host.active(), "driver inactive");
            if std::env::var_os("ORBIT_START_STEAMVR").is_some() {
                thread::sleep(Duration::from_secs(8));
            }
            let client = Lab::open(&manifest)?;
            let wait = Instant::now();
            let mut menu = None;
            while client.focused() != (true, true) && wait.elapsed() < Duration::from_secs(6) {
                client.sync()?;
                if menu.is_none()
                    && client.focused().0
                    && client.dashboard()
                    && wait.elapsed() > Duration::from_millis(850)
                {
                    println!("INPUT focus: dashboard open, short optical menu gesture");
                    phase.store(99, Relaxed);
                    menu = Some(Instant::now());
                }
                if menu.is_some_and(|t| t.elapsed() > Duration::from_millis(140)) {
                    phase.store(1, Relaxed);
                }
            }
            phase.store(1, Relaxed);
            ensure!(
                client.focused() == (true, true),
                "input unavailable, active scene/input {:?}, dashboard={}",
                client.focused(),
                client.dashboard()
            );
            println!(
                "INPUT focus {:?} after {:?}, dashboard={}",
                client.focused(),
                wait.elapsed(),
                client.dashboard()
            );
            let mut rest = [None; 2];
            let mut touch_wrist = [None; 2];
            let mut baseline = [None, None];
            let mut passed = [0; 2];
            let mut open_curls = [[[0.; 5]; 2]; 2];
            let mut problems = Vec::new();
            for stage in 0..SWEEP_START + 12 {
                ensure!(
                    client.focused() == (true, true) && !client.dashboard(),
                    "scene lost focus, stop"
                );
                host.emulate_touch(stage == 12);
                phase.store(stage, Relaxed);
                let start = Instant::now();
                let mut valid = [0; 2];
                let limit = Duration::from_millis(if stage == 0 {
                    2400
                } else if matches!(stage, 1 | 9 | 10 | 11 | 12 | 13) {
                    1100
                } else {
                    445
                });
                while start.elapsed() < limit {
                    client.sync()?;
                    if start.elapsed() + Duration::from_millis(190) < limit {
                        continue;
                    }
                    for side in 0..2 {
                        if stage == 7 && side == 0 {
                            continue;
                        }
                        let Some(r) = client.read(side)? else {
                            continue;
                        };
                        let optical = stage != 0 && stage != 10 && !(stage == 8 && side == 0);
                        if valid[side] == 0 {
                            println!(
                                "INPUT stage={stage} side={side} id={} profile={} level={} flex={:.2?} reach={:.3?} curl={:.2?}",
                                r.device, r.profile, r.level, r.flex, r.excursion, r.summary
                            );
                        }
                        if optical
                            && stage != 12
                            && (r.level != 2 || (native && r.profile != want_profile))
                            && valid[side] == 0
                        {
                            problems.push(format!(
                                "hand type {stage}/{side} {} level {}",
                                r.profile, r.level
                            ));
                        }
                        if (!optical || stage == 12)
                            && r.profile != "oculus_touch"
                            && valid[side] == 0
                        {
                            problems.push(format!("lost Touch {stage}/{side}"));
                        }
                        if !optical && valid[side] == 0 && r.profile == "oculus_touch" {
                            let (_, actual) = client.controls(side)?;
                            let raw =
                                grip::for_driver(hands(stage, 1), calibration).hands[side].pose;
                            let offset = actual.position.distance(raw.position.into()) * 1000.;
                            let q = actual.orientation.conjugate() * Quat::from_array(raw.rotation);
                            let error = (2. * q.xyz().length().atan2(q.w.abs())).to_degrees();
                            println!(
                                "GRIP stage={stage} side={side} error={offset:.3}mm tilt={error:.3}deg"
                            );
                            if offset > 0.1 || error > 0.1 {
                                problems.push(format!(
                                    "Touch transform {stage}/{side}: {offset} mm {error} deg"
                                ));
                            }
                        }
                        if optical && stage != 12 && valid[side] == 0 {
                            let (buttons, action) = client.controls(side)?;
                            let expected = [stage == 14 + side, stage == 15 - side];
                            let goal = Vec3::new(if side == 0 { -0.2 } else { 0.2 }, 1.30, -0.4715);
                            ensure!(
                                buttons == expected,
                                "incorrect action {stage}/{side}: {buttons:?} vs {expected:?}"
                            );
                            if stage == 17 {
                                rest[side] =
                                    Some((action, action.orientation * bone_rotation(r.model[1])));
                            }
                            if stage >= SWEEP_START {
                                let (neutral, wrist) =
                                    rest[side].context("missing neutral wrist")?;
                                let (expected, axis, degrees) = sweep(stage, side);
                                let raw_turn = action.orientation * neutral.orientation.conjugate();
                                let wrist_turn = action.orientation
                                    * bone_rotation(r.model[1])
                                    * wrist.conjugate();
                                let raw_error = angle_degrees(expected, raw_turn);
                                let wrist_error = angle_degrees(expected, wrist_turn);
                                let offset = neutral.position.distance(action.position) * 1000.;
                                println!(
                                    "SWEEP side={side} axis={axis} in={degrees:.0} out={:.3} wrist={:.3} error={:.4}deg drift={offset:.3}mm",
                                    angle_degrees(Quat::IDENTITY, raw_turn),
                                    angle_degrees(Quat::IDENTITY, wrist_turn),
                                    raw_error.max(wrist_error)
                                );
                                if raw_error.max(wrist_error) > 0.1 || offset > 0.1 {
                                    problems.push(format!("bad turn {side}/{axis}/{degrees}"));
                                }
                            } else if stage >= 17 {
                                if let Err(e) = pose_error(side, stage - 17, action, &r.model) {
                                    problems.push(e.to_string());
                                }
                            } else {
                                ensure!(
                                    action.position.distance(goal) < 0.0005,
                                    "palm origin {side}: {action:?}"
                                );
                            }
                            if (14..=16).contains(&stage) {
                                println!("INPUT buttons {stage}/{side} {buttons:?}");
                            }
                        }
                        if stage <= 1 && valid[side] == 0 {
                            let wrist = bone_rotation(r.model[1]);
                            if stage == 0 {
                                touch_wrist[side] = Some(wrist);
                            }
                            if let Some(touch) = touch_wrist[side] {
                                let change = angle_degrees(touch, wrist);
                                let offsets = [0, 1, 2].map(|i| {
                                    client
                                        .reference_wrist(side, i)
                                        .ok()
                                        .map_or(-1., |q| angle_degrees(q, wrist))
                                });
                                println!(
                                    "BASIS stage={stage} side={side} local={wrist:.4?} touch={change:.3}deg reference={offsets:.3?}"
                                );
                                if change > 0.1 {
                                    problems.push(format!(
                                        "wrist basis {side} differs {change:.3} deg"
                                    ));
                                }
                            }
                        }
                        if stage == 1 {
                            baseline[side] = Some(r.excursion);
                            open_curls[side] = r.summary;
                        }
                        if (2..=6).contains(&stage) && valid[side] == 0 {
                            let which = if side == 0 { stage - 2 } else { 6 - stage };
                            if let Some(open) = baseline[side] {
                                let ok = (0..5).all(|i| {
                                    let delta = open[i] - r.excursion[i];
                                    if i == which {
                                        r.flex[i] > 0.75 && delta > 0.010
                                    } else {
                                        r.flex[i] < 0.15 && delta.abs() < 0.003
                                    }
                                });
                                if ok {
                                    passed[side] += 1;
                                } else {
                                    problems.push(format!("bone mix {stage}/{side}"));
                                }
                                for (summary, open) in r.summary.iter().zip(open_curls[side]) {
                                    if !summary.iter().zip(open).enumerate().all(
                                        |(f, (&curl, base))| {
                                            if f == which {
                                                curl - base > 0.25
                                            } else {
                                                (curl - base).abs() < 0.05
                                            }
                                        },
                                    ) {
                                        problems.push(format!("bad curl {stage}/{side}"));
                                    }
                                }
                            }
                        }
                        valid[side] += 1;
                    }
                }
                if client.focused() != (true, true) {
                    problems.push(format!(
                        "no app focus {stage} {:?} dashboard={}",
                        client.focused(),
                        client.dashboard()
                    ));
                }
                let ack = host.input().context("missing driver feedback")?;
                for (side, n) in valid.iter().enumerate() {
                    let source = ack.hands[side].source;
                    let want = match (stage, side) {
                        (0 | 10, _) | (8, 0) => 1,
                        (7, 0) => 0,
                        (12, _) => 3,
                        _ => 2,
                    };
                    if source != want {
                        problems.push(format!(
                            "driver ack stage {stage}/{side}: {source} instead of {want}"
                        ));
                    }
                    if (2..=6).contains(&stage) {
                        let bent = if side == 0 { stage - 2 } else { 6 - stage };
                        if ack.hands[side].bend[bent] < 60 {
                            problems.push(format!("finger meter {stage}/{side}"));
                        }
                    }
                    if *n < 3 && !(stage == 7 && side == 0) {
                        problems.push(format!("inactive {stage}/{side} n={n}"));
                    }
                }
            }
            println!("INPUT individually verified fingers {passed:?} issues {problems:?}");
            ensure!(
                passed == [5, 5] && problems.is_empty(),
                "incomplete skeleton or incorrect controller profile"
            );
            Ok(())
        })();
        phase.store(usize::MAX, Relaxed);
        result
    });
    host.pause();
    result
}
