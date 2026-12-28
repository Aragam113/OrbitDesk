//! One launcher per installation and interactive Windows session. A second
//! invocation only requests a tab or focus, never a connection or a privilege.
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError, WAIT_OBJECT_0},
    System::Threading::{CreateEventW, SetEvent, WaitForSingleObject},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Route {
    Focus,
    Home,
    Cast,
    Settings,
    Steam,
    Install,
}
impl Route {
    pub fn from_arg(arg: &str) -> Self {
        match arg {
            "--home" => Self::Home,
            "--cast" => Self::Cast,
            "--settings" => Self::Settings,
            "--vr-only" | "--steamvr" => Self::Steam,
            "--install" => Self::Install,
            _ => Self::Focus,
        }
    }
}

pub struct Instance(Vec<(Route, OwnedHandle)>);
impl Instance {
    pub fn open(request: Route) -> std::io::Result<Option<Self>> {
        let mut path = DefaultHasher::new();
        std::env::current_exe()?
            .to_string_lossy()
            .to_lowercase()
            .hash(&mut path);
        let result = Self::claim(path.finish(), request)?;
        if result.is_none() {
            focus_existing();
        }
        Ok(result)
    }

    fn claim(key: u64, request: Route) -> std::io::Result<Option<Self>> {
        // Create the focus event last. When it exists all routes can be signaled,
        // even while the owner is still initializing its first window.
        let mut entries = Vec::new();
        for route in [
            Route::Home,
            Route::Cast,
            Route::Settings,
            Route::Steam,
            Route::Install,
            Route::Focus,
        ] {
            let name: Vec<_> = format!(r"Local\OrbitDesk.{key:016x}.{route:?}")
                .encode_utf16()
                .chain([0])
                .collect();
            // SAFETY: null-terminated name, default security, owned event handle.
            let (raw, error) = unsafe {
                let handle = CreateEventW(std::ptr::null(), 0, 0, name.as_ptr());
                (handle, GetLastError())
            };
            if raw.is_null() {
                return Err(std::io::Error::from_raw_os_error(error as i32));
            }
            entries.push((route, unsafe { OwnedHandle::from_raw_handle(raw) }));
            if route == Route::Focus && error == ERROR_ALREADY_EXISTS {
                let signal = entries.iter().find(|e| e.0 == request).unwrap();
                if unsafe { SetEvent(signal.1.as_raw_handle()) } == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                return Ok(None);
            }
        }
        Ok(Some(Self(entries)))
    }
    pub fn take(&self) -> Option<Route> {
        self.0.iter().find_map(|(route, event)| {
            (unsafe { WaitForSingleObject(event.as_raw_handle(), 0) } == WAIT_OBJECT_0)
                .then_some(*route)
        })
    }
}

fn focus_existing() {
    // Restore a minimized window immediately, even when Windows has suspended
    // eframe redraws. Validate the executable before touching a window.
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
    use windows_sys::Win32::{
        System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        },
        UI::WindowsAndMessaging::{
            FindWindowW, GetWindowThreadProcessId, IsIconic, SW_RESTORE, SetForegroundWindow,
            ShowWindowAsync,
        },
    };
    let title: Vec<_> = "OrbitDesk".encode_utf16().chain([0]).collect();
    let Ok(expected) = std::env::current_exe() else {
        return;
    };
    unsafe {
        let window = FindWindowW(std::ptr::null(), title.as_ptr());
        let mut pid = 0;
        if window.is_null() || GetWindowThreadProcessId(window, &mut pid) == 0 || pid == 0 {
            return;
        }
        let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if raw.is_null() {
            return;
        }
        let process = OwnedHandle::from_raw_handle(raw);
        let mut path = vec![0u16; 32768];
        let mut n = path.len() as u32;
        if QueryFullProcessImageNameW(process.as_raw_handle(), 0, path.as_mut_ptr(), &mut n) == 0
            || n as usize > path.len()
        {
            return;
        }
        let actual = PathBuf::from(OsString::from_wide(&path[..n as usize]));
        if !actual
            .as_os_str()
            .eq_ignore_ascii_case(expected.as_os_str())
        {
            return;
        }
        if IsIconic(window) != 0 {
            ShowWindowAsync(window, SW_RESTORE);
        }
        SetForegroundWindow(window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_owner_and_only_navigation_on_relaunch() {
        let key = u64::from(std::process::id());
        let owner = Instance::claim(key, Route::Focus).unwrap().unwrap();
        assert_eq!(owner.take(), None);
        for route in [
            Route::Home,
            Route::Cast,
            Route::Focus,
            Route::Install,
            Route::Steam,
            Route::Settings,
        ] {
            assert!(Instance::claim(key, route).unwrap().is_none());
            assert_eq!(owner.take(), Some(route));
            assert_eq!(owner.take(), None);
        }
        drop(owner);
        assert!(Instance::claim(key, Route::Cast).unwrap().is_some());
        assert_eq!(Route::from_arg("--vr-only"), Route::Steam);
        assert_eq!(Route::from_arg("--cast"), Route::Cast);
        assert_eq!(Route::from_arg("--unknown"), Route::Focus);
    }
}
