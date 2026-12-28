//! OpenVR provider. The SDK's C++ vtables are in openvr.cpp. All process
//! communication and the virtual scanout clock stay in Rust.
#![cfg(all(windows, target_arch = "x86_64"))]

use orbit_pcvr::{HEIGHT, HZ, Haptic, Tracking, View, WIDTH, ipc::Driver};
use std::ffi::{c_char, c_int, c_void};
use std::sync::RwLock;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

unsafe extern "C" {
    fn orbit_factory(name: *const c_char, code: *mut c_int) -> *mut c_void;
}
/// Valve's single exported entry point.
///
/// # Safety
/// The runtime passes a valid NUL-terminated name and optional writable code.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn HmdDriverFactory(name: *const c_char, code: *mut c_int) -> *mut c_void {
    unsafe { orbit_factory(name, code) }
}

/// SteamVR queues the compositor work for the outgoing backbuffer before
/// the next scanout pose takes effect. Rotate metadata, never queue pixels.
/// Count scanouts (including repeated poses), independent of the client's
/// packet numbers and any missed datagrams. Standby clears both slots.
#[derive(Default)]
struct Scanout {
    rendered: Option<View>,
    submitted: Option<View>,
}
impl Scanout {
    fn submit(&mut self, next: Option<View>) {
        self.rendered = next.and(self.submitted).or(next);
        self.submitted = next;
    }
}
/// The C++ side supplies exactly 31 contiguous VRBoneTransform_t entries.
/// Null input resets the hand when tracking is lost.
#[unsafe(no_mangle)]
unsafe extern "C" fn od_bones(
    sample: *const Tracking,
    side: u32,
    dst: *mut [orbit_pcvr::skeleton::Bone; 31],
) -> bool {
    if dst.is_null() || side > 1 {
        return false;
    }
    let empty = Tracking::default();
    let t = unsafe { sample.as_ref() }.unwrap_or(&empty);
    let Some(bones) = orbit_pcvr::skeleton::bones(t, side as usize) else {
        return false;
    };
    unsafe {
        dst.write(bones);
    }
    true
}

/// The SDK calls synchronously with a read-only sample and one writable
/// HandFrame. Both layouts are asserted on the Rust and C++ sides.
#[unsafe(no_mangle)]
unsafe extern "C" fn od_hand_frame(
    sample: *const Tracking,
    side: u32,
    dst: *mut orbit_pcvr::skeleton::HandFrame,
) -> bool {
    if dst.is_null() || sample.is_null() {
        return false;
    }
    let Some(frame) = orbit_pcvr::skeleton::hand_frame(unsafe { &*sample }, side as usize) else {
        return false;
    };
    unsafe { dst.write(frame) };
    true
}

struct Bridge {
    link: Driver,
    start: Instant,
    last: AtomicU32,
    submitted: RwLock<Scanout>,
}
static BRIDGE: RwLock<Option<Bridge>> = RwLock::new(None);

#[unsafe(no_mangle)]
unsafe extern "C" fn od_connect(
    out: *mut Tracking,
    w: *mut u32,
    h: *mut u32,
    hz: *mut u32,
) -> bool {
    let Some(link) = Driver::open() else {
        return false;
    };
    let Some(data) = link.tracking() else {
        return false;
    };
    let Ok(mut guard) = BRIDGE.write() else {
        return false;
    };
    unsafe {
        out.write(data);
        w.write(WIDTH);
        h.write(HEIGHT);
        hz.write(HZ);
    }
    *guard = Some(Bridge {
        link,
        start: Instant::now(),
        last: AtomicU32::new(0),
        submitted: RwLock::new(Scanout::default()),
    });
    true
}
#[unsafe(no_mangle)]
extern "C" fn od_close() {
    if let Ok(mut guard) = BRIDGE.write()
        && let Some(b) = guard.take()
    {
        b.link.activate(false);
    }
}
#[unsafe(no_mangle)]
extern "C" fn od_active(value: bool) {
    if let Ok(lock) = BRIDGE.read()
        && let Some(b) = lock.as_ref()
    {
        b.link.activate(value);
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn od_sample(out: *mut Tracking) -> bool {
    if let Ok(lock) = BRIDGE.read()
        && let Some(b) = lock.as_ref()
        && let Some(data) = b.link.tracking()
    {
        unsafe {
            out.write(data);
        }
        true
    } else {
        false
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn od_input_sample(out: *mut Tracking, emulate: *mut u32) -> u32 {
    if out.is_null() || emulate.is_null() {
        return 0;
    }
    if let Ok(lock) = BRIDGE.read()
        && let Some(b) = lock.as_ref()
        && let Some((data, generation, mode)) = b.link.input_sample()
    {
        unsafe {
            out.write(data);
            emulate.write(u32::from(mode));
        }
        return generation;
    }
    0
}

#[unsafe(no_mangle)]
unsafe extern "C" fn od_confirm(sample: *const Tracking, generation: u32, left: u32, right: u32) {
    if let Some(t) = unsafe { sample.as_ref() }
        && let Ok(lock) = BRIDGE.read()
        && let Some(b) = lock.as_ref()
    {
        b.link.confirm(generation, t, [left, right]);
    }
}

#[unsafe(no_mangle)]
extern "C" fn od_haptic(hand: u32, duration: f32, frequency: f32, amplitude: f32) {
    if let Ok(lock) = BRIDGE.read()
        && let Some(b) = lock.as_ref()
    {
        b.link.vibrate(Haptic {
            hand,
            duration: duration.clamp(0., 0.5),
            frequency: frequency.clamp(0., 1000.),
            amplitude: amplitude.clamp(0., 1.),
        });
    }
}
// Present can run on a different thread from RunFrame. Do not tag an
// already-rendered frame with a newer packet still waiting in the IPC slot.
#[unsafe(no_mangle)]
unsafe extern "C" fn od_submitted(raw: *const Tracking) {
    if let Ok(lock) = BRIDGE.read()
        && let Some(b) = lock.as_ref()
        && let Ok(mut sent) = b.submitted.write()
    {
        sent.submit(unsafe { raw.as_ref() }.map(|t| View {
            seq: t.seq,
            rotation: t.head.rotation,
        }));
    }
}
#[unsafe(no_mangle)]
extern "C" fn od_present(handle: u64) -> bool {
    if let Ok(lock) = BRIDGE.read()
        && let Some(b) = lock.as_ref()
        && let Some(view) = b.submitted.read().ok().and_then(|v| v.rendered)
        && let Some(seq) = b.link.present(handle, view)
    {
        b.last.store(seq, Relaxed);
        return true;
    }
    false
}

fn clock(elapsed: Duration) -> (u64, f64) {
    let cycles = elapsed.as_secs_f64() * HZ as f64;
    (1 + cycles as u64, cycles.fract() / HZ as f64)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn od_vsync(seconds: *mut f32, count: *mut u64) -> bool {
    if let Ok(lock) = BRIDGE.read()
        && let Some(b) = lock.as_ref()
    {
        let (frame, phase) = clock(b.start.elapsed());
        unsafe {
            if !seconds.is_null() {
                seconds.write(phase as f32);
            }
            if !count.is_null() {
                count.write(frame);
            }
        }
        true
    } else {
        false
    }
}
#[unsafe(no_mangle)]
extern "C" fn od_wait() {
    if let Ok(lock) = BRIDGE.read()
        && let Some(b) = lock.as_ref()
    {
        let (_, phase) = clock(b.start.elapsed());
        let target = Instant::now() + Duration::from_secs_f64((1.0 / HZ as f64 - phase).max(0.));
        let seq = b.last.load(Relaxed);
        // Keep the shared texture available until the host submitted its copy.
        // Never block the compositor longer than the scanout budget.
        while seq != 0
            && !b.link.copied(seq)
            && target.saturating_duration_since(Instant::now()) > Duration::from_micros(450)
        {
            std::thread::sleep(Duration::from_micros(200));
        }
        std::thread::sleep(target.saturating_duration_since(Instant::now()));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tags_the_rendered_scanout_even_when_tracking_skips() {
        let mut clock = Scanout::default();
        let sample = |seq| {
            Some(View {
                seq,
                rotation: orbit_pcvr::IDENTITY,
            })
        };
        clock.submit(sample(2));
        assert_eq!(clock.rendered, sample(2));
        clock.submit(sample(5));
        assert_eq!(clock.rendered, sample(2));
        clock.submit(sample(5));
        assert_eq!(clock.rendered, sample(5));
        clock.submit(None);
        assert!(clock.rendered.is_none());
        clock.submit(sample(1));
        assert_eq!(clock.rendered, sample(1));
    }
    #[test]
    fn clock_tracks_missed_cycles() {
        assert_eq!(clock(Duration::ZERO), (1, 0.));
        assert_eq!(clock(Duration::from_secs(30)), (2161, 0.));
        let (i, f) = clock(Duration::from_millis(126));
        assert_eq!(i, 10);
        assert!((f - 0.001).abs() < 0.00001);
    }
    #[test]
    fn valve_abi() {
        let mut code = 0;
        unsafe {
            assert!(HmdDriverFactory(c"IVRWatchdogProvider_001".as_ptr(), &mut code).is_null());
            assert_ne!(code, 0);
            assert!(
                !HmdDriverFactory(c"IServerTrackedDeviceProvider_004".as_ptr(), &mut code)
                    .is_null()
            );
            assert_eq!(code, 0);
            unsafe extern "C" {
                fn orbit_display_test() -> bool;
            }
            assert!(orbit_display_test());
        }
    }
}
