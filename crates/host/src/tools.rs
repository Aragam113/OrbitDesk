//! Local-only, click-to-launch companion tools. Never evaluated as shell strings.
use anyhow::{Context, Result, ensure};
use orbit_wire::language::tr;
use serde::{Deserialize, Serialize};
use std::{
    net::SocketAddrV4,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command},
};
use windows_sys::Win32::UI::{
    Controls::Dialogs::*, Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL,
};
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
pub fn select(label: &str, filter: &str) -> Option<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    let filters = wide(&format!("{label}\0{filter}\0"));
    let title = wide(tr(
        "OrbitDesk • Choose a local file",
        "OrbitDesk • Выбор локального файла",
    ));
    let mut spec = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        lpstrFile: buffer.as_mut_ptr(),
        nMaxFile: buffer.len() as u32,
        lpstrTitle: title.as_ptr(),
        lpstrFilter: filters.as_ptr(),
        nFilterIndex: 1,
        Flags: OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST,
        ..Default::default()
    };
    if unsafe { GetOpenFileNameW(&mut spec) } == 0 {
        return None;
    }
    let end = buffer.iter().position(|v| *v == 0)?;
    Some(PathBuf::from(String::from_utf16(&buffer[..end]).ok()?))
}
pub fn nearby(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|dir| dir.join(name)))
        .filter(|p| p.is_file())
        .unwrap_or_default()
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub openvr: PathBuf,
    pub alvr: PathBuf,
    pub scrcpy: PathBuf,
}
impl Default for Tools {
    fn default() -> Self {
        Self {
            ffmpeg: nearby("ffmpeg.exe"),
            openvr: nearby("openvr_api.dll"),
            alvr: nearby("ALVR Launcher.exe"),
            scrcpy: nearby("scrcpy.exe"),
        }
    }
}
pub fn steamvr() -> Result<()> {
    let url = wide("steam://run/250820");
    let n = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            wide("open").as_ptr(),
            url.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    ensure!(
        (n as usize) > 32,
        tr(
            "Could not open Steam. Start SteamVR from your library.",
            "Не удалось открыть Steam. Запустите SteamVR в библиотеке."
        )
    );
    Ok(())
}
pub fn local_executable(p: &Path, names: &[&str]) -> bool {
    p.is_absolute()
        && !p.to_string_lossy().starts_with(r"\\")
        && p.is_file()
        && p.file_name()
            .is_some_and(|f| names.iter().any(|name| f.eq_ignore_ascii_case(name)))
}
pub fn alvr(p: &Path) -> Result<()> {
    ensure!(
        local_executable(
            p,
            &[
                "ALVR Launcher.exe",
                "alvr_launcher.exe",
                "alvr_dashboard.exe",
                "ALVR Dashboard.exe"
            ]
        ),
        tr(
            "Choose ALVR Launcher.exe or alvr_dashboard.exe",
            "Укажите ALVR Launcher.exe или alvr_dashboard.exe"
        )
    );
    Command::new(p)
        .current_dir(
            p.parent()
                .context(tr("ALVR folder not found", "Нет папки ALVR"))?,
        )
        .spawn()?;
    Ok(())
}
fn serial(raw: &str) -> Result<String> {
    let s = raw.trim();
    if let Ok(addr) = s.parse::<SocketAddrV4>() {
        ensure!(
            addr.ip().is_private() && addr.port() != 0,
            tr(
                "Use a local network address",
                "Только адрес из локальной сети"
            )
        );
    } else {
        ensure!(
            (3..=72).contains(&s.len())
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.')),
            tr(
                "Enter the IP:port from adb devices or the serial number",
                "Укажите адрес IP:порт из adb devices или серийный номер"
            )
        );
    }
    Ok(s.into())
}
pub fn cast(p: &Path, target: &str) -> Result<Child> {
    ensure!(
        local_executable(p, &["scrcpy.exe"]),
        tr(
            "Select the official scrcpy.exe",
            "Укажите scrcpy.exe из официальной поставки"
        )
    );
    let s = serial(target)?;
    Ok(Command::new(p)
        .current_dir(
            p.parent()
                .context(tr("scrcpy folder not found", "Нет папки scrcpy"))?,
        )
        .args([
            "--serial",
            &s,
            "--no-control",
            "--max-fps=60",
            "--max-size=1920",
            "--window-title=OrbitDesk | Quest",
        ])
        .creation_flags(0x08000000)
        .spawn()?)
}
#[cfg(test)]
mod tests {
    #[test]
    fn no_remote_targets() {
        for value in [
            "8.8.8.8:5555",
            "--tcpip=8.8.8.8",
            ";start cmd",
            "127.0.0.1:0",
            "",
        ] {
            assert!(super::serial(value).is_err())
        }
        assert!(super::serial("192.168.0.44:39923").is_ok());
    }
}
