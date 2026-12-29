//! SteamVR dashboard client. No driver installation, DLL injection or runtime replacement.
//! Slots and ABI are pinned to Valve openvr_capi.h 2.15.6 (Win64).
//! Keep the exact version check. See tools/Check-OpenVR.ps1.
use crate::windows::{self, Grabber, RemoteInput, Source};
use anyhow::{Context, Result, bail, ensure};
use libloading::Library;
use orbit_wire::language::tr;
use orbit_wire::trf;
use orbit_wire::{Button, Input, Point};
use parking_lot::Mutex;
use std::{
    ffi::{c_char, c_void},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

type Table = *const *const c_void;
type Handle = u64;
type Init = unsafe extern "C" fn(*mut i32, i32, *const c_char) -> u32;
type Shutdown = unsafe extern "C" fn();
type Query = unsafe extern "C" fn(*const c_char, *mut i32) -> Table;
type SetSdk = unsafe extern "system" fn(u32, u32, u32) -> i32;
type Acknowledge = unsafe extern "system" fn();
type Create =
    unsafe extern "system" fn(*const c_char, *const c_char, *mut Handle, *mut Handle) -> i32;
type Destroy = unsafe extern "system" fn(Handle) -> i32;
type Visible = unsafe extern "system" fn(Handle) -> bool;
type Width = unsafe extern "system" fn(Handle, f32) -> i32;
type Flags = unsafe extern "system" fn(Handle, i32, bool) -> i32;
type Method = unsafe extern "system" fn(Handle, i32) -> i32;
type Scale = unsafe extern "system" fn(Handle, *const [f32; 2]) -> i32;
type Raw = unsafe extern "system" fn(Handle, *const c_void, u32, u32, u32) -> i32;
type Poll = unsafe extern "system" fn(Handle, *mut Event, u32) -> bool;
#[repr(C)]
#[derive(Default)]
struct Event {
    kind: u32,
    device: u32,
    age: f32,
    data: [u64; 6],
}
const _: () =
    assert!(std::mem::size_of::<Event>() == 64 && std::mem::offset_of!(Event, data) == 16);
impl Event {
    fn xy(&self) -> (f32, f32) {
        (
            f32::from_bits(self.data[0] as u32),
            f32::from_bits((self.data[0] >> 32) as u32),
        )
    }
}
/// Each invocation is audited by name, slot and exact signature. The FnTable
/// is owned by the runtime and used only on the owning thread before shutdown.
macro_rules! method {
    ($table:expr,$index:literal,$ty:ty) => {
        std::mem::transmute::<*const c_void, $ty>(*$table.add($index))
    };
}
#[cfg(test)]
pub(crate) mod geometry;
#[cfg(test)]
mod hand_lab;
struct Runtime {
    _lib: Library,
    shutdown: Shutdown,
    system: Table,
    overlay: Table,
    main: Handle,
    thumb: Handle,
}
fn ok(status: i32, op: &str) -> Result<()> {
    ensure!(
        status == 0,
        trf!("OpenVR {op} • code {status}", "OpenVR {op} • код {status}")
    );
    Ok(())
}
impl Runtime {
    fn connect(path: &Path) -> Result<Self> {
        Self::connect_as(path, 2)
    }
    fn connect_as(path: &Path, app_class: i32) -> Result<Self> {
        ensure!(
            crate::tools::local_executable(path, &["openvr_api.dll"]),
            tr(
                "Select the 64-bit openvr_api.dll from the Valve OpenVR SDK",
                "Укажите 64-битный openvr_api.dll из Valve OpenVR SDK"
            )
        );
        // SAFETY: user-selected SDK library, native Win64 ABI, typed by exact interface name.
        unsafe {
            let lib = Library::new(path).context(tr(
                "Could not open the OpenVR SDK",
                "Не удалось открыть OpenVR SDK",
            ))?;
            let init = *lib.get::<Init>(b"VR_InitInternal2\0")?;
            let shutdown = *lib.get::<Shutdown>(b"VR_ShutdownInternal\0")?;
            let query = *lib.get::<Query>(b"VR_GetGenericInterface\0")?;
            let mut err = 0;
            init(&mut err, app_class, std::ptr::null());
            ok(
                err,
                tr(
                    "VR_InitInternal2. Start SteamVR and connect the headset",
                    "VR_InitInternal2. Запустите SteamVR и подключите шлем",
                ),
            )?;
            let mut this = Self {
                _lib: lib,
                shutdown,
                system: std::ptr::null(),
                overlay: std::ptr::null(),
                main: 0,
                thumb: 0,
            };
            let system = query(c"FnTable:IVRSystem_026".as_ptr(), &mut err);
            ensure!(
                err == 0 && !system.is_null(),
                tr(
                    "IVRSystem_026 unavailable. Check your SteamVR version",
                    "Нет IVRSystem_026. Проверьте версию SteamVR"
                )
            );
            this.system = system;
            ok(method!(system, 50, SetSdk)(2, 15, 6), "SetSDKVersion")?;
            let v = query(c"FnTable:IVROverlay_028".as_ptr(), &mut err);
            ensure!(
                err == 0 && !v.is_null(),
                tr(
                    "IVROverlay_028 unavailable. Update SteamVR",
                    "Нет IVROverlay_028. Обновите SteamVR"
                )
            );
            this.overlay = v;
            Ok(this)
        }
    }
    fn open(path: &Path, controls: bool) -> Result<Self> {
        let mut this = Self::connect(path)?;
        let v = this.overlay;
        unsafe {
            ok(
                method!(v, 67, Create)(
                    c"local.orbitdesk.workspace".as_ptr(),
                    c"OrbitDesk".as_ptr(),
                    &mut this.main,
                    &mut this.thumb,
                ),
                "CreateDashboardOverlay",
            )?;
            let h = this.main;
            ok(method!(v, 22, Width)(h, 2.4), "SetOverlayWidthInMeters")?;
            if controls {
                ok(method!(v, 50, Method)(h, 1), "SetOverlayInputMethod")?;
                ok(method!(v, 52, Scale)(h, &[1., 1.]), "SetOverlayMouseScale")?;
                ok(method!(v, 11, Flags)(h, 64, true), "SetOverlayFlag")?;
            }
            this.upload(this.thumb, &icon(), 128, 128)?;
            Ok(this)
        }
    }
    fn upload(&self, h: Handle, pixels: &[u8], w: u32, height: u32) -> Result<()> {
        ensure!(
            pixels.len() == w as usize * height as usize * 4,
            tr("Invalid texture", "Некорректная текстура")
        );
        let v = self.overlay;
        unsafe {
            ok(
                method!(v, 62, Raw)(h, pixels.as_ptr().cast(), w, height, 4),
                "SetOverlayRaw",
            )
        }
    }
    fn visible(&self) -> bool {
        let v = self.overlay;
        unsafe { method!(v, 45, Visible)(self.main) }
    }
    fn poll(&self) -> Option<Event> {
        let v = self.overlay;
        let mut ev = Event::default();
        unsafe { method!(v, 48, Poll)(self.main, &mut ev, size_of::<Event>() as u32) }.then_some(ev)
    }
    fn acknowledge(&self) {
        let system = self.system;
        unsafe { method!(system, 47, Acknowledge)() }
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        unsafe {
            let v = self.overlay;
            if !v.is_null() {
                let destroy = method!(v, 3, Destroy);
                if self.thumb != 0 {
                    destroy(self.thumb);
                }
                if self.main != 0 {
                    destroy(self.main);
                }
            }
            (self.shutdown)();
        }
    }
}
fn icon() -> Vec<u8> {
    let mut image = Vec::with_capacity(128 * 128 * 4);
    for y in 0..128 {
        for x in 0..128 {
            let (u, v) = (x as f32 - 63.5, y as f32 - 63.5);
            let ring = (u * u + v * v).sqrt();
            let moon = (u - 31.).hypot(v + 28.);
            let color = if moon < 11. {
                [255, 184, 111, 255]
            } else if (36.0..46.0).contains(&ring) && moon > 16. {
                [100, 230, 202, 255]
            } else if (u + v * 0.42).abs() < 23. && v.abs() < 13. {
                [236, 248, 255, 255]
            } else {
                [16, 22, 37, 255]
            };
            image.extend_from_slice(&color);
        }
    }
    image
}

fn dashboard(
    stop: Arc<AtomicBool>,
    note: Arc<Mutex<String>>,
    path: &Path,
    source: Source,
    controls: bool,
) -> Result<()> {
    ensure!(
        source.is_monitor(),
        tr(
            "Choose a monitor for SteamVR",
            "Выберите монитор для SteamVR"
        )
    );
    let vr = Runtime::open(path, controls)?;
    let (a, b) = (source.area.width, source.area.height);
    let factor = (1440. / a as f32).min(960. / b as f32).min(1.);
    let (w, h) = ((a as f32 * factor) as i32, (b as f32 * factor) as i32);
    let mut capture = Grabber::new(&source, w, h)?;
    let mut input = RemoteInput::default();
    let mut frame = vec![0; w as usize * h as usize * 4];
    // Seed a texture for dashboard runtimes which query it before activation.
    vr.upload(vr.main, &frame, w as u32, h as u32)?;
    let sources = [source];
    let mut last = None;
    let mut seq = 0u32;
    *note.lock() = tr(
        "OrbitDesk tab ready. Open the SteamVR dashboard.",
        "Вкладка OrbitDesk готова. Откройте панель SteamVR.",
    )
    .into();
    while !stop.load(Ordering::Acquire) && !windows::panic_key() {
        let visible = vr.visible();
        if !visible {
            input.release();
            last = None;
        }
        for _ in 0..96 {
            let Some(ev) = vr.poll() else { break };
            if ev.kind == 700 {
                vr.acknowledge();
                return Ok(());
            }
            if !visible || !controls {
                continue;
            }
            let (x, y) = ev.xy();
            if !x.is_finite() || !y.is_finite() {
                continue;
            }
            let at = Point::new(0, x, 1. - y);
            seq = seq.wrapping_add(1);
            match ev.kind {
                300 => {
                    input.motion(&sources, seq, at);
                    last = Some(at);
                }
                301 | 302 => {
                    let button = match ev.data[1] as u32 {
                        1 => Button::Left,
                        2 => Button::Right,
                        4 => Button::Middle,
                        _ => continue,
                    };
                    input.apply(
                        &sources,
                        Input::Button {
                            at,
                            seq,
                            button,
                            down: ev.kind == 301,
                        },
                    );
                    last = Some(at);
                }
                305 if y != 0. => {
                    if let Some(at) = last {
                        input.apply(
                            &sources,
                            Input::Wheel {
                                at,
                                seq,
                                lines: if y > 0. { 1 } else { -1 },
                            },
                        )
                    }
                }
                _ => (),
            }
        }
        if visible {
            frame.copy_from_slice(capture.frame(true)?);
            for px in frame.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
                px[3] = 255;
            }
            vr.upload(vr.main, &frame, w as u32, h as u32)?;
        }
        thread::sleep(Duration::from_millis(if visible { 42 } else { 120 }));
    }
    Ok(())
}

pub struct Overlay {
    stop: Arc<AtomicBool>,
    pub note: Arc<Mutex<String>>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Overlay {
    pub fn start(path: std::path::PathBuf, source: Source, controls: bool) -> Result<Self> {
        if !cfg!(target_arch = "x86_64") {
            bail!(tr(
                "OpenVR is supported on Windows x64 only",
                "OpenVR поддерживается только на Windows x64"
            ))
        }
        let stop = Arc::new(AtomicBool::new(false));
        let note = Arc::new(Mutex::new(tr("Starting OpenVR…", "Запуск OpenVR…").into()));
        let (quit, message) = (stop.clone(), note.clone());
        let thread = thread::Builder::new()
            .name("openvr-dashboard".into())
            .spawn(move || {
                let result = dashboard(quit, message.clone(), &path, source, controls);
                *message.lock() = match result {
                    Ok(_) => tr("Tab closed", "Вкладка закрыта").into(),
                    Err(e) => format!("{e:#}"),
                };
            })?;
        Ok(Self {
            stop,
            note,
            thread: Some(thread),
        })
    }
    pub fn running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Release)
    }
}
impl Drop for Overlay {
    fn drop(&mut self) {
        self.shutdown();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
