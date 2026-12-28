//! Same-login Windows shared memory. The SteamVR process has no sockets and
//! no access to the host's pairing keys. No pointers or unbounded lengths cross
//! the boundary. One host writer and one provider writer per direction.
use super::{Haptic, Tracking, View, valid_rotation};
use bytemuck::{Pod, Zeroable};
use std::io;
use std::ptr::{NonNull, null};
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, INVALID_HANDLE_VALUE},
    System::{
        Memory::{
            CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
            OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
        },
        SystemInformation::GetTickCount64,
        Threading::CreateMutexW,
    },
};

const MAGIC: u32 = u32::from_le_bytes(*b"ODV7");
pub const MAX_AGE_MS: u32 = 240;
const NAME: &str = r"Local\OrbitDesk.OpenVR.7";
fn now() -> u32 {
    unsafe { GetTickCount64() as u32 }
}
fn recent(t: u32) -> bool {
    now().wrapping_sub(t) <= MAX_AGE_MS
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

// All words are atomic so even a failed optimistic read is a defined operation.
// The seqlock's single writer is guaranteed by server ownership / driver roles.
#[repr(C)]
struct Slot<const N: usize> {
    version: AtomicU32,
    data: [AtomicU32; N],
}
impl<const N: usize> Slot<N> {
    fn write<T: Pod>(&self, data: &T) -> u32 {
        let ints: &[u32] = bytemuck::cast_slice(std::slice::from_ref(data));
        debug_assert_eq!(ints.len(), N);
        let seq = (self.version.load(SeqCst) | 1).wrapping_add(1).max(2);
        self.version.store(seq - 1, SeqCst);
        for (dst, src) in self.data.iter().zip(ints) {
            dst.store(*src, SeqCst)
        }
        self.version.store(seq, SeqCst);
        seq
    }
    fn read<T: Pod>(&self, previous: u32) -> Option<(u32, T)> {
        debug_assert_eq!(size_of::<T>(), 4 * N);
        for _ in 0..4 {
            let seq = self.version.load(SeqCst);
            if seq == 0 || seq == previous {
                return None;
            }
            if seq & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let words: [u32; N] = std::array::from_fn(|i| self.data[i].load(SeqCst));
            if seq == self.version.load(SeqCst) {
                return Some((
                    seq,
                    bytemuck::pod_read_unaligned(bytemuck::cast_slice(&words)),
                ));
            }
        }
        None
    }
}
#[derive(Copy, Clone, Pod, Zeroable)]
#[repr(C)]
struct Sample {
    generation: u32,
    tick: u32,
    tracking: Tracking,
}
#[derive(Copy, Clone, Pod, Zeroable)]
#[repr(C)]
struct Video {
    generation: u32,
    tick: u32,
    handle: [u32; 2],
    view: View,
}
#[derive(Copy, Clone, Pod, Zeroable)]
#[repr(C)]
struct Pulse {
    generation: u32,
    tick: u32,
    value: Haptic,
}

/// Per-frame acknowledgment from the driver, never sent over the network.
/// Readings are five flexion indicators (0..100), no images or joint poses.
#[derive(Copy, Clone, Default, PartialEq, Eq, Debug, Pod, Zeroable)]
#[repr(C)]
pub struct HandStatus {
    pub source: u32,
    pub bend: [u32; 5],
}
impl HandStatus {
    pub const TOUCH: u32 = 1;
    pub const HAND: u32 = 2;
    pub const EMULATED: u32 = 3;
    pub const REJECTED: u32 = 4;
    pub fn measured(&self) -> bool {
        matches!(self.source, Self::HAND | Self::EMULATED)
    }
}
#[derive(Copy, Clone, Default, Debug, Pod, Zeroable)]
#[repr(C)]
pub struct DriverInput {
    generation: u32,
    tick: u32,
    pub seq: u32,
    pub hands: [HandStatus; 2],
}
#[repr(C)]
struct Page {
    magic: AtomicU32,
    epoch: AtomicU32,
    online: AtomicU32,
    activated: AtomicU32,
    copied: AtomicU32,
    emulate: AtomicU32,
    input: Slot<{ size_of::<DriverInput>() / 4 }>,
    sample: Slot<{ size_of::<Sample>() / 4 }>,
    video: Slot<{ size_of::<Video>() / 4 }>,
    pulses: [Slot<{ size_of::<Pulse>() / 4 }>; 2],
}

struct Owned(HANDLE);
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
struct Mapping {
    raw: NonNull<Page>,
    _object: Owned,
}
// SAFETY: handles are not thread-affine. Shared state contains only naturally
// aligned atomics. Mapping stays alive until the last reference is dropped.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}
unsafe impl Send for Owned {}
unsafe impl Sync for Owned {}
impl Mapping {
    fn open(name: &str, create: bool) -> io::Result<Self> {
        let name = wide(name);
        let size = size_of::<Page>();
        let handle = unsafe {
            if create {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    null(),
                    PAGE_READWRITE,
                    0,
                    size as u32,
                    name.as_ptr(),
                )
            } else {
                OpenFileMappingW(FILE_MAP_ALL_ACCESS, 0, name.as_ptr())
            }
        };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let object = Owned(handle);
        let mem = unsafe { MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, size) };
        let raw = NonNull::new(mem.Value.cast()).ok_or_else(io::Error::last_os_error)?;
        Ok(Self {
            raw,
            _object: object,
        })
    }
    fn page(&self) -> &Page {
        unsafe { self.raw.as_ref() }
    }
}
impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.raw.as_ptr().cast(),
            });
        }
    }
}

pub struct Host {
    map: Mapping,
    generation: u32,
    _lease: Owned,
}
impl Host {
    pub fn create() -> io::Result<Self> {
        Self::create_named(NAME)
    }
    fn create_named(name: &str) -> io::Result<Self> {
        let lease_name = wide(&format!("{name}.Owner"));
        let lease = unsafe { CreateMutexW(null(), 0, lease_name.as_ptr()) };
        if lease.is_null() {
            return Err(io::Error::last_os_error());
        }
        let lease = Owned(lease);
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        let map = Mapping::open(name, true)?;
        let p = map.page();
        p.online.store(0, SeqCst);
        let generation = p.epoch.load(SeqCst).wrapping_add(1).max(1);
        p.epoch.store(generation, SeqCst);
        p.activated.store(0, SeqCst);
        p.copied.store(0, SeqCst);
        p.emulate.store(0, SeqCst);
        p.magic.store(MAGIC, SeqCst);
        Ok(Self {
            map,
            generation,
            _lease: lease,
        })
    }
    pub fn emulate_touch(&self, enabled: bool) {
        self.map
            .page()
            .emulate
            .store(if enabled { self.generation } else { 0 }, SeqCst);
    }
    pub fn input(&self) -> Option<DriverInput> {
        let p = self.map.page();
        let (_, v) = p.input.read::<DriverInput>(0)?;
        (v.generation == self.generation
            && recent(v.tick)
            && p.online.load(SeqCst) == self.generation
            && v.hands
                .iter()
                .all(|h| h.source <= HandStatus::REJECTED && h.bend.iter().all(|n| *n <= 100)))
        .then_some(v)
    }
    pub fn publish(&self, tracking: Tracking) -> bool {
        if !tracking.valid() {
            return false;
        }
        let p = self.map.page();
        p.sample.write(&Sample {
            generation: self.generation,
            tick: now(),
            tracking,
        });
        p.online.store(self.generation, SeqCst);
        true
    }
    pub fn pause(&self) {
        self.map.page().online.store(0, SeqCst);
    }
    pub fn active(&self) -> bool {
        self.map.page().activated.load(SeqCst) == self.generation
    }
    pub fn frame(&self, previous: u32) -> Option<(u32, u64, View)> {
        let p = self.map.page();
        if p.online.load(SeqCst) != self.generation {
            return None;
        }
        let (seq, v) = p.video.read::<Video>(previous)?;
        let handle = (v.handle[0] as u64) | ((v.handle[1] as u64) << 32);
        (v.generation == self.generation
            && recent(v.tick)
            && handle != 0
            && valid_rotation(v.view.rotation))
        .then_some((seq, handle, v.view))
    }
    pub fn copied(&self, seq: u32) {
        self.map.page().copied.store(seq, SeqCst);
    }
    pub fn pulse(&self, hand: usize, previous: u32) -> Option<(u32, Haptic)> {
        let (seq, v) = self.map.page().pulses.get(hand)?.read::<Pulse>(previous)?;
        (v.generation == self.generation
            && recent(v.tick)
            && v.value.valid()
            && v.value.hand == hand as u32)
            .then_some((seq, v.value))
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        self.pause();
    }
}

pub struct Driver {
    map: Mapping,
    // Small reader-side cache only. Never hold this lock while calling
    // OpenVR, copying a texture, or waiting for the host.
    last: std::sync::Mutex<Option<Sample>>,
}
impl Driver {
    pub fn open() -> Option<Self> {
        Self::named(NAME)
    }
    fn named(name: &str) -> Option<Self> {
        let link = Self {
            map: Mapping::open(name, false).ok()?,
            last: std::sync::Mutex::new(None),
        };
        link.tracking()?;
        Some(link)
    }
    fn live(&self) -> Option<Sample> {
        let p = self.map.page();
        let mut last = self.last.lock().ok()?;
        let online = p.online.load(SeqCst);
        if online == 0 || p.magic.load(SeqCst) != MAGIC || p.epoch.load(SeqCst) != online {
            *last = None;
            return None;
        }
        // A writer can span all four optimistic read attempts. This is
        // contention, not a disconnected headset. During that interval
        // reuse the last complete sample without refreshing its timestamp.
        // An explicitly invalid or stale new sample supersedes the cache.
        if let Some((_, sample)) = p.sample.read::<Sample>(0) {
            *last = Some(sample);
        }
        let v = (*last)?;
        if v.generation != online
            || !recent(v.tick)
            || !v.tracking.valid()
            || p.online.load(SeqCst) != online
            || p.epoch.load(SeqCst) != online
        {
            *last = None;
            return None;
        }
        Some(v)
    }
    pub fn input_sample(&self) -> Option<(Tracking, u32, bool)> {
        let v = self.live()?;
        Some((
            v.tracking,
            v.generation,
            self.map.page().emulate.load(SeqCst) == v.generation,
        ))
    }
    /// Called only on the provider's RunFrame thread, after submission.
    pub fn confirm(&self, generation: u32, tracking: &Tracking, sources: [u32; 2]) {
        let p = self.map.page();
        if generation == 0 || p.online.load(SeqCst) != generation {
            return;
        }
        let hands = std::array::from_fn(|i| {
            let mut status = HandStatus {
                source: sources[i],
                ..Default::default()
            };
            if status.measured() {
                if let Some(bend) = tracking.fingers[i].bend() {
                    status.bend = bend;
                } else {
                    status.source = HandStatus::REJECTED;
                }
            }
            status
        });
        p.input.write(&DriverInput {
            generation,
            tick: now(),
            seq: tracking.seq,
            hands,
        });
    }
    pub fn tracking(&self) -> Option<Tracking> {
        Some(self.live()?.tracking)
    }
    pub fn activate(&self, active: bool) {
        let p = self.map.page();
        p.activated
            .store(if active { p.online.load(SeqCst) } else { 0 }, SeqCst);
    }
    pub fn present(&self, handle: u64, view: View) -> Option<u32> {
        if handle == 0 || !valid_rotation(view.rotation) {
            return None;
        }
        let sample = self.live()?;
        let p = self.map.page();
        p.activated.store(sample.generation, SeqCst);
        Some(p.video.write(&Video {
            generation: sample.generation,
            tick: now(),
            handle: [handle as u32, (handle >> 32) as u32],
            view,
        }))
    }
    pub fn copied(&self, seq: u32) -> bool {
        self.map.page().copied.load(SeqCst) == seq
    }
    pub fn vibrate(&self, value: Haptic) {
        if value.valid()
            && let Some(s) = self.live()
        {
            self.map.page().pulses[value.hand as usize].write(&Pulse {
                generation: s.generation,
                tick: now(),
                value,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn test_name(reason: &str) -> String {
        format!("{NAME}.test.{}.{reason}", std::process::id())
    }
    #[test]
    fn native_feedback_and_emulation_cannot_cross_sessions() {
        let name = test_name("hands");
        let a = Host::create_named(&name).unwrap();
        let t = Tracking::default();
        assert!(a.publish(t));
        let d = Driver::named(&name).unwrap();
        let (_, first, mode) = d.input_sample().unwrap();
        assert!(!mode);
        a.emulate_touch(true);
        assert!(d.input_sample().unwrap().2);
        d.confirm(first, &t, [HandStatus::TOUCH, HandStatus::HAND]);
        let ack = a.input().unwrap();
        assert_eq!(ack.hands[0].source, HandStatus::TOUCH);
        assert_eq!(ack.hands[1].source, HandStatus::REJECTED);
        a.pause();
        assert!(a.input().is_none());
        drop(a);
        let b = Host::create_named(&name).unwrap();
        b.publish(t);
        let (_, second, mode) = d.input_sample().unwrap();
        assert_ne!(first, second);
        assert!(!mode);
        d.confirm(first, &t, [1, 1]);
        assert!(b.input().is_none());
        d.confirm(second, &t, [0, 1]);
        assert_eq!(b.input().unwrap().hands[1].source, HandStatus::TOUCH);
    }
    #[test]
    fn no_device_without_tracking_and_no_stale_sessions() {
        let name = test_name("sessions");
        let h = Host::create_named(&name).unwrap();
        assert!(Host::create_named(&name).is_err());
        assert!(Driver::named(&name).is_none());
        let t = Tracking::default();
        assert!(h.publish(t));
        let d = Driver::named(&name).unwrap();
        assert_eq!(d.tracking(), Some(t));
        d.activate(true);
        assert!(h.active());
        let v = View {
            seq: 1,
            rotation: t.head.rotation,
        };
        let seq = d.present(0x1234_5678_8800, v).unwrap();
        assert_eq!(h.frame(0), Some((seq, 0x1234_5678_8800, v)));
        assert!(h.frame(seq).is_none() && !d.copied(seq));
        h.copied(seq);
        assert!(d.copied(seq));
        let pulse = Haptic {
            hand: 1,
            duration: 0.03,
            amplitude: 0.4,
            frequency: 0.,
        };
        d.vibrate(pulse);
        assert_eq!(h.pulse(1, 0).unwrap().1, pulse);
        assert!(h.pulse(0, 0).is_none());
        drop(h);
        assert!(d.tracking().is_none());
        let other = Host::create_named(&name).unwrap();
        other.publish(t);
        assert!(other.pulse(1, 0).is_none() && other.frame(0).is_none() && !other.active());
        assert_eq!(d.tracking(), Some(t));
        other.pause();
        assert!(d.tracking().is_none());
    }
    #[test]
    fn lost_tracker_expires_even_after_unclean_exit() {
        let name = test_name("age");
        let h = Host::create_named(&name).unwrap();
        h.publish(Tracking::default());
        let d = Driver::named(&name).unwrap();
        h.map.page().sample.write(&Sample {
            generation: h.generation,
            tick: now().wrapping_sub(MAX_AGE_MS + 10),
            tracking: Tracking::default(),
        });
        assert!(d.tracking().is_none());
    }
    #[test]
    fn in_progress_write_does_not_suspend_tracking() {
        let name = test_name("overlap");
        let h = Host::create_named(&name).unwrap();
        let first = Tracking {
            seq: 80,
            ..Tracking::default()
        };
        assert!(h.publish(first));
        let d = Driver::named(&name).unwrap();
        // Hold the seqlock open at precisely the writer's usual odd phase.
        h.map.page().sample.version.fetch_or(1, SeqCst);
        assert_eq!(d.tracking().map(|t| t.seq), Some(80));
        h.pause();
        assert!(d.tracking().is_none());
        let next = Tracking { seq: 81, ..first };
        assert!(h.publish(next));
        assert_eq!(d.tracking(), Some(next));
        drop(h);
        let other = Host::create_named(&name).unwrap();
        other.publish(Tracking::default());
        other.map.page().sample.version.fetch_or(1, SeqCst);
        assert!(d.tracking().is_none());
    }
    #[test]
    fn held_pose_never_extends_a_session_or_overrides_bad_tracking() {
        let name = test_name("cutoff");
        let h = Host::create_named(&name).unwrap();
        h.publish(Tracking::default());
        let d = Driver::named(&name).unwrap();
        h.map.page().sample.version.fetch_or(1, SeqCst);
        d.last.lock().unwrap().as_mut().unwrap().tick = now().wrapping_sub(MAX_AGE_MS + 10);
        assert!(d.tracking().is_none());
        assert!(d.last.lock().unwrap().is_none());
        h.publish(Tracking::default());
        assert!(d.tracking().is_some());
        h.map.page().sample.write(&Sample {
            generation: h.generation,
            tick: now(),
            tracking: Tracking {
                ipd: f32::NAN,
                ..Default::default()
            },
        });
        assert!(d.tracking().is_none());
        assert!(d.last.lock().unwrap().is_none());
    }
    #[test]
    fn snapshots_never_tear() {
        let name = test_name("atomic");
        let h = Host::create_named(&name).unwrap();
        h.publish(Tracking::default());
        let d = Driver::named(&name).unwrap();
        std::thread::scope(|s| {
            s.spawn(|| {
                for i in 1..30000 {
                    let mut t = Tracking {
                        seq: i,
                        ..Default::default()
                    };
                    t.head.position[0] = (i % 100) as f32;
                    h.publish(t);
                }
            });
            let mut lost = 0;
            for _ in 0..30000 {
                if let Some(t) = d.tracking() {
                    assert_eq!(t.head.position[0], (t.seq % 100) as f32);
                } else {
                    lost += 1;
                }
            }
            println!("Unnecessary tracking losses during contention: {lost}/30000");
            assert_eq!(lost, 0);
        });
    }
}

/// Read only aggregate health information from our own local driver page.
/// Does not create a device, signal the copy fence, or record poses.
#[cfg(test)]
#[test]
#[ignore = "requires a running local OrbitDesk session"]
fn live_health() -> io::Result<()> {
    use std::time::{Duration, Instant};
    let map = Mapping::open(NAME, false)?;
    let p = map.page();
    assert_eq!(p.magic.load(SeqCst), MAGIC);
    if let Some((_, last)) = p.sample.read::<Sample>(0) {
        println!(
            "Last FOV tangents {:?} online={} age_ms={}",
            last.tracking.fov,
            p.online.load(SeqCst) != 0,
            now().wrapping_sub(last.tick)
        );
    }
    let mut previous = None::<Tracking>;
    let mut interval = Instant::now();
    for _ in 0..5 {
        let mut valid = 0;
        let mut degrees = 0f32;
        let mut moving = 0f32;
        let first = p.video.version.load(SeqCst);
        let copied = p.copied.load(SeqCst);
        let mut max_speed = 0f32;
        let mut lag = Vec::new();
        let mut max_hands = 0;
        let mut optical = [0u32; 2];
        let mut touch = [0u32; 2];
        let mut pinches = [0u32; 2];
        let mut grips = [0u32; 2];
        let mut skeletal = [0u32; 2];
        while interval.elapsed() < Duration::from_secs(1) {
            if let Some((_, v)) = p.sample.read::<Sample>(0)
                && p.online.load(SeqCst) == v.generation
                && recent(v.tick)
                && previous.is_none_or(|t| t.seq != v.tracking.seq)
            {
                let t = v.tracking;
                let norm = |a: [f32; 3]| a.into_iter().map(|x| x * x).sum::<f32>().sqrt();
                if let Some(a) = previous {
                    let dot = a
                        .head
                        .rotation
                        .iter()
                        .zip(t.head.rotation)
                        .map(|(x, y)| x * y)
                        .sum::<f32>();
                    degrees = degrees.max(2. * dot.abs().min(1.).acos().to_degrees());
                    moving = moving.max(norm(std::array::from_fn(|i| {
                        a.head.position[i] - t.head.position[i]
                    })));
                } else {
                    println!("View tangent extents L/R/D/U {:?}", t.fov);
                }
                max_speed = max_speed.max(norm(t.head.angular));
                use crate::buttons::{OPTICAL, TRACKED};
                max_hands =
                    max_hands.max(t.hands.iter().filter(|h| h.buttons & TRACKED != 0).count());
                for (i, hand) in t.hands.iter().enumerate() {
                    if hand.buttons & OPTICAL != 0 {
                        optical[i] += 1;
                        skeletal[i] += u32::from(crate::skeleton::bones(&t, i).is_some());
                        if let Some(old) = previous.map(|v| v.hands[i])
                            && old.buttons & OPTICAL != 0
                        {
                            pinches[i] += u32::from(old.trigger < 0.5 && hand.trigger >= 0.5);
                            grips[i] += u32::from(old.squeeze < 0.5 && hand.squeeze >= 0.5);
                        }
                    } else if hand.buttons & TRACKED != 0 {
                        touch[i] += 1;
                    }
                }
                if let Some((_, v)) = p.video.read::<Video>(0) {
                    lag.push(t.seq.wrapping_sub(v.view.seq));
                }
                previous = Some(t);
                valid += 1;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        if let Some((_, a)) = p.input.read::<DriverInput>(0)
            && p.online.load(SeqCst) == a.generation
            && recent(a.tick)
        {
            println!(
                "SteamVR confirmed input {:?}, fingers active {:?}",
                a.hands.map(|h| h.source),
                a.hands.map(|h| h.measured())
            );
        }
        let frames = p.video.version.load(SeqCst).wrapping_sub(first) / 2;
        let ack = p.copied.load(SeqCst).wrapping_sub(copied) / 2;
        lag.sort_unstable();
        println!(
            "health: {valid} poses, {frames} SteamVR frames, {ack} copied/retired, {max_hands} hands, max_step={degrees:.2} deg / {moving:.3} m, max_angular={max_speed:.1} rad/s, median seq gap {:?}",
            lag.get(lag.len() / 2)
        );
        println!(
            "Sources [left,right] samples: Touch={touch:?} optical={optical:?} skeleton={skeletal:?}; optical trigger edges={pinches:?} grip edges={grips:?}"
        );
        interval = Instant::now();
    }
    Ok(())
}
