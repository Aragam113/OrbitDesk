//! Manual, offline optical calibration for the OrbitDesk SteamVR driver.
//! No screenshots leave memory and the overlay is dropped with the test.
use super::*;
use glam::{Quat, Vec3};
use orbit_pcvr::{HEIGHT, Tracking, WIDTH};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct M34([[f32; 4]; 3]);
#[repr(C)]
struct M44([[f32; 4]; 4]);
#[repr(C)]
#[derive(Default)]
struct Pose {
    transform: M34,
    velocity: [f32; 3],
    angular: [f32; 3],
    result: i32,
    valid: bool,
    connected: bool,
}
const _: () = assert!(size_of::<Pose>() == 80);
type Projection = unsafe extern "system" fn(i32, f32, f32) -> M44;
type Frustum = unsafe extern "system" fn(i32, *mut f32, *mut f32, *mut f32, *mut f32);
type Eye = unsafe extern "system" fn(i32) -> M34;
type Poses = unsafe extern "system" fn(i32, f32, *mut Pose, u32);
type RawToStanding = unsafe extern "system" fn() -> M34;
type CreateMarker = unsafe extern "system" fn(*const c_char, *const c_char, *mut Handle) -> i32;
type Absolute = unsafe extern "system" fn(Handle, i32, *const M34) -> i32;
type Sort = unsafe extern "system" fn(Handle, u32) -> i32;
type Show = unsafe extern "system" fn(Handle) -> i32;

pub struct Scene(Runtime);
impl Scene {
    pub fn new(t: &Tracking) -> Result<Self> {
        let mut vr = Runtime::connect(&crate::pcvr::runtime::detect()?.api())?;
        let v = vr.overlay;
        let s = vr.system;
        // FnTable versions and these exact slots are checked by Check-OpenVR.ps1.
        unsafe {
            for eye in 0..2 {
                let (mut l, mut r, mut b, mut u) = (0., 0., 0., 0.);
                method!(s, 2, Frustum)(eye, &mut l, &mut r, &mut b, &mut u);
                let m = method!(s, 1, Projection)(eye, 0.1, 100.).0;
                let [left, right, down, up] = t.fov[eye as usize];
                let expected = [
                    2. / (right - left),
                    (right + left) / (right - left),
                    2. / (up - down),
                    (up + down) / (up - down),
                ];
                let actual = [m[0][0], m[0][2], m[1][1], m[1][2]];
                let offset = method!(s, 5, Eye)(eye).0;
                println!(
                    "OPTICS eye={eye} raw={:?} matrix={actual:.5?} expected={expected:.5?} offset={:.5?}",
                    [l, r, b, u],
                    offset.map(|row| row[3])
                );
                ensure!(
                    actual
                        .iter()
                        .zip(expected)
                        .all(|(a, b)| (*a - b).abs() < 0.0001),
                    "Unexpected projection matrix"
                );
                let expected_x = (eye as f32 - 0.5) * t.ipd;
                ensure!(
                    (offset[0][3] - expected_x).abs() < 0.0001
                        && offset[1][3].abs() < 0.0001
                        && offset[2][3].abs() < 0.0001,
                    "Incorrect eye offset"
                );
            }
            ok(
                method!(v, 1, CreateMarker)(
                    c"local.orbitdesk.calibration".as_ptr(),
                    c"Optical test".as_ptr(),
                    &mut vr.main,
                ),
                "CreateOverlay",
            )?;
            let h = vr.main;
            ok(method!(v, 11, Flags)(h, 16384, true), "NonScene")?;
            ok(method!(v, 11, Flags)(h, 32768, true), "VisibleInDashboard")?;
            ok(method!(v, 20, Sort)(h, 100000), "SetOverlaySortOrder")?;
            let mut transform = method!(s, 14, RawToStanding)();
            // The marker is fixed, 0.8 m in front of the zero pose.
            for row in &mut transform.0 {
                row[3] += 1.62 * row[1] - 0.8 * row[2];
            }
            ok(
                method!(v, 33, Absolute)(h, 1, &transform),
                "SetOverlayTransformAbsolute",
            )?;
            ok(method!(v, 22, Width)(h, 0.64), "SetOverlayWidthInMeters")?;
            let mut board = Vec::with_capacity(800 * 640 * 4);
            for y in -320_i32..320 {
                for x in -400_i32..400 {
                    let center = (-28..28).contains(&x) && (-28..28).contains(&y);
                    let edge = (304..336).contains(&x.abs()) && (224..256).contains(&y.abs());
                    board.extend_from_slice(if center || edge {
                        &[0, 255, 0, 255]
                    } else {
                        &[13, 13, 13, 255]
                    });
                }
            }
            vr.upload(h, &board, 800, 640)?;
            ok(method!(v, 43, Show)(h), "ShowOverlay")?;
        }
        Ok(Self(vr))
    }
    pub fn pose(&self, t: &Tracking) -> Result<()> {
        let s = self.0.system;
        let mut pose = Pose::default();
        unsafe { method!(s, 12, Poses)(2, 0., &mut pose, 1) };
        ensure!(pose.connected && pose.valid, "SteamVR lost raw tracking");
        let p = pose.transform.0;
        let pos = Vec3::from_array(p.map(|r| r[3]));
        let front = -Vec3::from_array(p.map(|r| r[2]));
        let diff_pos = pos.distance(Vec3::from_array(t.head.position));
        let diff_ang = front
            .angle_between(Quat::from_array(t.head.rotation) * Vec3::NEG_Z)
            .to_degrees();
        println!(
            "OPTICS tracking error {:.2} mm, {diff_ang:.3} deg",
            diff_pos * 1000.
        );
        ensure!(
            diff_pos < 0.003 && diff_ang < 0.15,
            "Incorrect absolute tracking pose"
        );
        Ok(())
    }
}

/// Project the five fixed points independently of SteamVR. Coordinates are
/// in pixels of the top-down H.264 image, relative to this eye's own half.
pub fn expected(t: &Tracking, eye: usize) -> [[f32; 2]; 5] {
    let [l, r, d, u] = t.fov[eye];
    let inv = Quat::from_array(t.head.rotation).inverse();
    let eye_x = (eye as f32 - 0.5) * t.ipd;
    [
        [0., 0.],
        [-0.64, 0.48],
        [0.64, 0.48],
        [-0.64, -0.48],
        [0.64, -0.48],
    ]
    .map(|[x, y]| {
        let p = inv
            * (Vec3::new(0.4 * x, 1.62 + 0.4 * y, -0.8) - Vec3::from_array(t.head.position))
            - Vec3::X * eye_x;
        [
            ((p.x / -p.z - l) / (r - l)) * (WIDTH / 2) as f32,
            ((u - p.y / -p.z) / (u - d)) * HEIGHT as f32,
        ]
    })
}
