//! Windows coordinates are physical desktop pixels for every call in this module.
use anyhow::{Result, bail, ensure};
use orbit_wire::Monitor;
use orbit_wire::language::tr;
use orbit_wire::{Button, Desktop, Input, Interruption, Key, Point, Sequence};
#[path = "viewport.rs"]
mod viewport;
use std::{
    mem::size_of,
    ptr::{null, null_mut},
};
use viewport::Route;
pub use viewport::Viewport;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT},
    Graphics::{
        Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
        Gdi::*,
    },
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub fn set_dpi() {
    // eframe may have already set this for us.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}
pub fn panic_key() -> bool {
    unsafe {
        [VK_CONTROL, VK_MENU, VK_END]
            .iter()
            .all(|&key| GetAsyncKeyState(key as i32) < 0)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
}
impl Area {
    fn new(r: RECT) -> Self {
        Self {
            left: r.left,
            top: r.top,
            width: r.right - r.left,
            height: r.bottom - r.top,
        }
    }
    fn valid(&self) -> bool {
        self.width >= 64 && self.height >= 64 && self.width <= 16384 && self.height <= 16384
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    #[cfg(test)]
    Synthetic(usize),
    Monitor {
        primary: bool,
        handle: usize,
    },
    Window {
        hwnd: usize,
        pid: u32,
    },
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub label: String,
    pub area: Area,
    pub kind: Kind,
}
impl Source {
    pub fn localize_monitor(&mut self) {
        if let Some(monitor) = self.monitor() {
            self.label = monitor.caption().into_owned();
        }
    }
    pub fn monitor(&self) -> Option<Monitor> {
        if let Kind::Monitor { primary, .. } = self.kind {
            Some(monitor_info(primary, self.area))
        } else {
            None
        }
    }

    pub fn is_monitor(&self) -> bool {
        matches!(self.kind, Kind::Monitor { .. })
    }
    pub fn inspect(&self) -> std::result::Result<Area, Interruption> {
        use Interruption::*;
        match self.kind {
            #[cfg(test)]
            Kind::Synthetic(n) => crate::server::tests::source(n),
            Kind::Monitor { handle, primary } => {
                let (now, is_primary) = monitor(handle as HMONITOR).ok_or(DisplayChanged)?;
                if now != self.area || primary != is_primary {
                    return Err(DisplayChanged);
                }
                Ok(now)
            }
            Kind::Window { hwnd, pid } => {
                let h = hwnd as HWND;
                let mut owner = 0;
                let mut affinity = 0u32;
                unsafe {
                    if IsWindow(h) == 0
                        || GetWindowThreadProcessId(h, &mut owner) == 0
                        || owner != pid
                    {
                        return Err(Closed);
                    }
                    if GetWindowDisplayAffinity(h, &mut affinity) != 0 && affinity != 0 {
                        return Err(Protected);
                    }
                }
                let (now, current) = window(h).ok_or(Minimized)?;
                if current != pid {
                    return Err(Closed);
                }
                Ok(now)
            }
        }
    }
    pub fn current(&self) -> Option<Area> {
        let now = self.inspect().ok()?;
        (now.width == self.area.width && now.height == self.area.height).then_some(now)
    }
    fn map(&self, p: Point, activate: bool) -> Option<(i32, i32)> {
        #[cfg(test)]
        if matches!(self.kind, Kind::Synthetic(_)) {
            return None;
        }
        let r = self.current()?;
        let (x, y) = p.pixel(r.left, r.top, r.width, r.height);
        if let Kind::Window { hwnd, .. } = self.kind {
            // An obscuring unrelated window must not receive the click.
            unsafe {
                if activate && GetForegroundWindow() != hwnd as HWND {
                    SetForegroundWindow(hwnd as HWND);
                }
                if GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT) != hwnd as HWND {
                    return None;
                }
            }
        }
        Some((x, y))
    }
}
fn monitor(handle: HMONITOR) -> Option<(Area, bool)> {
    let mut m = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if unsafe { GetMonitorInfoW(handle, &mut m) } == 0 {
        return None;
    }
    let area = Area::new(m.rcMonitor);
    area.valid()
        .then_some((area, m.dwFlags & MONITORINFOF_PRIMARY != 0))
}
fn window(h: HWND) -> Option<(Area, u32)> {
    unsafe {
        let mut pid = 0;
        let mut r = RECT::default();
        let mut pos = POINT::default();
        let mut cloaked = 0u32;
        let mut affinity = 0u32;
        DwmGetWindowAttribute(
            h,
            DWMWA_CLOAKED as u32,
            (&mut cloaked as *mut u32).cast(),
            4,
        );
        GetWindowDisplayAffinity(h, &mut affinity);
        if IsWindowVisible(h) == 0
            || IsIconic(h) != 0
            || cloaked != 0
            || affinity != 0
            || GetWindowThreadProcessId(h, &mut pid) == 0
            || pid == std::process::id()
            || GetClientRect(h, &mut r) == 0
            || ClientToScreen(h, &mut pos) == 0
        {
            return None;
        }
        let mut a = Area::new(r);
        a.left = pos.x;
        a.top = pos.y;
        a.valid().then_some((a, pid))
    }
}
fn monitor_info(primary: bool, area: Area) -> Monitor {
    if primary {
        Monitor::Primary
    } else {
        Monitor::At(area.left, area.top)
    }
}

pub fn sources() -> Vec<Source> {
    // Enum callbacks are synchronous and only access this call's Vec.
    unsafe extern "system" fn display(h: HMONITOR, _: HDC, _: *mut RECT, arg: LPARAM) -> i32 {
        if let Some((area, primary)) = monitor(h) {
            let rows = unsafe { &mut *(arg as *mut Vec<Source>) };
            let label = monitor_info(primary, area).caption().into_owned();
            rows.push(Source {
                label,
                area,
                kind: Kind::Monitor {
                    primary,
                    handle: h as usize,
                },
            });
        }
        1
    }
    unsafe extern "system" fn app(h: HWND, arg: LPARAM) -> i32 {
        if let Some((area, pid)) = window(h) {
            let mut title = [0u16; 160];
            let n = unsafe { GetWindowTextW(h, title.as_mut_ptr(), title.len() as i32) };
            if n > 0 && unsafe { GetWindowLongW(h, GWL_EXSTYLE) } & WS_EX_TOOLWINDOW as i32 == 0 {
                let label: String = String::from_utf16_lossy(&title[..n as usize])
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(60)
                    .collect();
                let rows = unsafe { &mut *(arg as *mut Vec<Source>) };
                if !label.trim().is_empty() {
                    rows.push(Source {
                        label,
                        area,
                        kind: Kind::Window {
                            hwnd: h as usize,
                            pid,
                        },
                    });
                }
            }
        }
        1
    }
    let mut rows: Vec<Source> = Vec::new();
    let data = &mut rows as *mut Vec<Source> as LPARAM;
    unsafe {
        EnumDisplayMonitors(null_mut(), null(), Some(display), data);
        EnumWindows(Some(app), data);
    }
    rows.sort_by_key(|s| match s.kind {
        Kind::Monitor { primary: true, .. } => 0,
        Kind::Monitor { .. } => 1,
        _ => 2,
    });
    rows
}

fn inject(batch: &[INPUT]) -> bool {
    unsafe {
        SendInput(
            batch.len() as u32,
            batch.as_ptr(),
            size_of::<INPUT>() as i32,
        ) == batch.len() as u32
    }
}
fn key(v: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: v,
                wScan: scan,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }
}
fn editor_chord(action: orbit_wire::EditKey) -> [u16; 2] {
    use orbit_wire::EditKey::*;
    [
        VK_CONTROL,
        match action {
            SelectAll => VK_A,
            Copy => VK_C,
            Paste => VK_V,
            Undo => VK_Z,
            Redo => VK_Y,
            Find => VK_F,
        },
    ]
}
fn chord(keys: &[u16]) {
    let press = |k, up| {
        let extended = matches!(
            k,
            VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_DELETE | VK_LWIN
        );
        key(
            k,
            0,
            if extended { KEYEVENTF_EXTENDEDKEY } else { 0 } | if up { KEYEVENTF_KEYUP } else { 0 },
        )
    };
    let mut batch = Vec::with_capacity(keys.len() * 2);
    batch.extend(keys.iter().map(|&k| press(k, false)));
    batch.extend(keys.iter().rev().map(|&k| press(k, true)));
    if !inject(&batch) {
        inject(&batch[keys.len()..]);
    }
}
fn mouse(flags: u32, data: i32) -> bool {
    inject(&[INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: flags,
                mouseData: data as u32,
                ..Default::default()
            },
        },
    }])
}
fn button(b: Button, down: bool) -> bool {
    let flag = match (b, down) {
        (Button::Left, true) => MOUSEEVENTF_LEFTDOWN,
        (Button::Left, false) => MOUSEEVENTF_LEFTUP,
        (Button::Right, true) => MOUSEEVENTF_RIGHTDOWN,
        (Button::Right, false) => MOUSEEVENTF_RIGHTUP,
        (Button::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
        (Button::Middle, false) => MOUSEEVENTF_MIDDLEUP,
    };
    mouse(flag, 0)
}

#[derive(Default)]
pub struct RemoteInput {
    seq: Sequence,
    held: Vec<Button>,
    routes: [Route; 3],
    held_panel: Option<u8>,
}
impl RemoteInput {
    pub fn route(&mut self, id: usize, fit: Option<Viewport>) {
        if let Some(slot) = self.routes.get_mut(id) {
            *slot = fit.map_or(Route::Blocked, Route::Mapped);
            if self.held_panel == Some(id as u8) {
                self.release();
            }
        }
    }
    pub fn release(&mut self) {
        self.held_panel = None;
        for b in self.held.drain(..) {
            button(b, false);
        }
    }
    pub fn motion(&mut self, sources: &[Source], seq: u32, at: Point) {
        if self.seq.take(seq) {
            self.place(sources, at, false);
        }
    }
    fn place(&self, sources: &[Source], at: Point, activate: bool) -> bool {
        if self.held_panel.is_some_and(|id| id != at.panel) {
            return false;
        }
        let Some(at) = self
            .routes
            .get(at.panel as usize)
            .and_then(|route| route.point(at))
        else {
            return false;
        };
        if let Some((x, y)) = sources
            .get(at.panel as usize)
            .and_then(|s| s.map(at, activate))
        {
            unsafe { SetCursorPos(x, y) != 0 }
        } else {
            false
        }
    }
    pub fn apply(&mut self, sources: &[Source], command: Input) {
        let may_type = || {
            sources.iter().zip(self.routes).any(|(s, route)| {
                route.active()
                    && match s.kind {
                        #[cfg(test)]
                        Kind::Synthetic(_) => false,
                        Kind::Monitor { .. } => s.current().is_some(),
                        Kind::Window { hwnd, .. } => unsafe {
                            GetForegroundWindow() == hwnd as HWND && s.current().is_some()
                        },
                    }
            })
        };
        match command {
            Input::ReleaseAll => self.release(),
            Input::Button {
                at,
                button: b,
                down,
                seq,
            } => {
                self.seq.take(seq);
                let ok = self.place(sources, at, down);
                if down {
                    if ok && !self.held.contains(&b) && button(b, true) {
                        self.held.push(b);
                        self.held_panel = Some(at.panel);
                    }
                } else if self.held.contains(&b) {
                    button(b, false);
                    self.held.retain(|v| *v != b);
                    if self.held.is_empty() {
                        self.held_panel = None;
                    }
                }
            }
            Input::Wheel { seq, at, lines } => {
                self.seq.take(seq);
                if self.place(sources, at, false) {
                    mouse(MOUSEEVENTF_WHEEL, lines.clamp(-6, 6) as i32 * 120);
                }
            }
            Input::Text(s)
                if may_type() && s.len() <= 128 && !s.chars().any(|c| c.is_control()) =>
            {
                let batch: Vec<_> = s
                    .encode_utf16()
                    .flat_map(|u| {
                        [
                            key(0, u, KEYEVENTF_UNICODE),
                            key(0, u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP),
                        ]
                    })
                    .collect();
                if !batch.is_empty() {
                    inject(&batch);
                }
            }
            Input::Edit(cmd) if may_type() => chord(&editor_chord(cmd)),
            Input::Key(k) if may_type() => chord(&[match k {
                Key::Enter => VK_RETURN,
                Key::Escape => VK_ESCAPE,
                Key::Backspace => VK_BACK,
                Key::Tab => VK_TAB,
                Key::Left => VK_LEFT,
                Key::Right => VK_RIGHT,
                Key::Up => VK_UP,
                Key::Down => VK_DOWN,
                Key::Delete => VK_DELETE,
                Key::Space => VK_SPACE,
            }]),
            Input::Desktop(action)
                if sources.iter().zip(self.routes).any(|(s, route)| {
                    route.active() && s.is_monitor() && s.current().is_some()
                }) =>
            {
                self.release();
                match action {
                    Desktop::Create => chord(&[VK_LWIN, VK_CONTROL, 0x44]),
                    Desktop::Previous => chord(&[VK_LWIN, VK_CONTROL, VK_LEFT]),
                    Desktop::Next => chord(&[VK_LWIN, VK_CONTROL, VK_RIGHT]),
                    Desktop::Overview => chord(&[VK_LWIN, VK_TAB]),
                }
            }
            _ => (),
        }
    }
}
impl Drop for RemoteInput {
    fn drop(&mut self) {
        self.release();
    }
}

#[derive(Clone, Copy)]
struct CursorShape {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}
impl CursorShape {
    fn query(icon: HCURSOR) -> Self {
        let mut metrics = Self {
            x: 0,
            y: 0,
            w: 32,
            h: 32,
        };
        let mut info = ICONINFO::default();
        unsafe {
            if GetIconInfo(icon, &mut info) != 0 {
                let mono = info.hbmColor.is_null();
                let bitmap = if mono { info.hbmMask } else { info.hbmColor };
                let mut size = BITMAP::default();
                if !bitmap.is_null()
                    && GetObjectW(
                        bitmap,
                        size_of::<BITMAP>() as i32,
                        (&mut size as *mut BITMAP).cast(),
                    ) != 0
                {
                    metrics.w = size.bmWidth.clamp(1, 512);
                    metrics.h = (size.bmHeight / if mono { 2 } else { 1 }).clamp(1, 512);
                }
                metrics.x = (info.xHotspot as i32).clamp(0, metrics.w - 1);
                metrics.y = (info.yHotspot as i32).clamp(0, metrics.h - 1);
                for bmp in [info.hbmColor, info.hbmMask] {
                    if !bmp.is_null() {
                        DeleteObject(bmp);
                    }
                }
            }
        }
        metrics
    }
    fn scaled(self, fit: Viewport, r: Area) -> (i32, i32, i32, i32) {
        let w = (self.w * fit.w / r.width).clamp(16, 160);
        let h = (self.h * fit.h / r.height).clamp(16, 160);
        (self.x * w / self.w, self.y * h / self.h, w, h)
    }
}
/// Persistent top-down DIB. The DC and its selected bitmap have thread
/// affinity and never outlive the capture thread. Pixels are BGRA.
pub struct Grabber {
    dc: HDC,
    mem: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    owner: HWND,
    fit: Viewport,
    icon: Option<(usize, CursorShape)>,
    ptr: *mut u8,
    width: i32,
    height: i32,
    source: Source,
}
impl Grabber {
    pub fn new(source: &Source, w: i32, h: i32) -> Result<Self> {
        ensure!(
            (32..=4096).contains(&w) && (32..=4096).contains(&h),
            "invalid size"
        );
        let owner = match source.kind {
            #[cfg(test)]
            Kind::Synthetic(_) => bail!("Synthetic frames cannot open a desktop DC"),
            Kind::Monitor { .. } => null_mut(),
            Kind::Window { hwnd, .. } => hwnd as HWND,
        };
        ensure!(
            source.current().is_some(),
            tr("Source changed", "Источник изменился")
        );
        unsafe {
            let dc = GetDC(owner);
            ensure!(
                !dc.is_null(),
                tr("no screen access", "нет доступа к экрану")
            );
            let mem = CreateCompatibleDC(dc);
            if mem.is_null() {
                ReleaseDC(owner, dc);
                bail!("CreateCompatibleDC")
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut ptr = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut ptr, null_mut(), 0);
            if bitmap.is_null() || ptr.is_null() {
                if !bitmap.is_null() {
                    DeleteObject(bitmap);
                }
                DeleteDC(mem);
                ReleaseDC(owner, dc);
                bail!("CreateDIBSection")
            }
            let previous = SelectObject(mem, bitmap);
            let result = Self {
                dc,
                mem,
                bitmap,
                previous,
                owner,
                fit: Viewport::new(source.area, w, h),
                icon: None,
                ptr: ptr.cast(),
                width: w,
                height: h,
                source: source.clone(),
            };
            ensure!(!previous.is_null(), "SelectObject");
            SetStretchBltMode(mem, COLORONCOLOR);
            if result.fit.padded() {
                ensure!(
                    PatBlt(mem, 0, 0, w, h, BLACKNESS) != 0,
                    tr("Could not fill margins", "Не удалось заполнить поля")
                );
                let f = result.fit;
                ensure!(
                    IntersectClipRect(mem, f.x, f.y, f.x + f.w, f.y + f.h) != 0,
                    tr(
                        "Could not set frame bounds",
                        "Не удалось задать границы кадра"
                    )
                );
            }
            Ok(result)
        }
    }
    pub fn frame(&mut self, cursor: bool) -> Result<&[u8]> {
        let Some(r) = self.source.current() else {
            bail!(tr(
                "Source closed, minimized or resized",
                "Источник закрыт, свёрнут или изменил размер"
            ))
        };
        let (x, y, op) = if self.owner.is_null() {
            (r.left, r.top, SRCCOPY | CAPTUREBLT)
        } else {
            (0, 0, SRCCOPY)
        };
        unsafe {
            ensure!(
                StretchBlt(
                    self.mem, self.fit.x, self.fit.y, self.fit.w, self.fit.h, self.dc, x, y,
                    r.width, r.height, op
                ) != 0,
                tr(
                    "Could not capture the image",
                    "Не удалось получить изображение"
                )
            );
            if cursor {
                let mut c = CURSORINFO {
                    cbSize: size_of::<CURSORINFO>() as u32,
                    ..Default::default()
                };
                if GetCursorInfo(&mut c) != 0 && c.flags == CURSOR_SHOWING {
                    let p = c.ptScreenPos;
                    if let Some((sx, sy)) = self.fit.cursor(r, p.x, p.y) {
                        if self
                            .icon
                            .is_none_or(|(handle, _)| handle != c.hCursor as usize)
                        {
                            self.icon = Some((c.hCursor as usize, CursorShape::query(c.hCursor)));
                        }
                        if let Some((_, shape)) = self.icon {
                            let (x, y, w, h) = shape.scaled(self.fit, r);
                            DrawIconEx(
                                self.mem,
                                sx - x,
                                sy - y,
                                c.hCursor,
                                w,
                                h,
                                0,
                                null_mut(),
                                DI_NORMAL,
                            );
                        }
                    }
                }
            }
            GdiFlush();
            // The desktop may move or close during a blit. Drop that frame
            // before encoding if it no longer describes the approved source.
            ensure!(
                self.source.current().is_some(),
                tr(
                    "Source changed during capture",
                    "Источник изменился во время захвата"
                )
            );
            Ok(std::slice::from_raw_parts(
                self.ptr,
                self.width as usize * self.height as usize * 4,
            ))
        }
    }
}
impl Drop for Grabber {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem, self.previous);
            DeleteObject(self.bitmap);
            DeleteDC(self.mem);
            ReleaseDC(self.owner, self.dc);
        }
    }
}
