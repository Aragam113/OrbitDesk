//! Use the runtime chosen by Valve. Never edit steamvr.vrsettings or remove
//! another vendor's entry. Register only the folder beside this executable.
use crate::tools::local_executable;
use anyhow::{Context, Result, bail, ensure};
use orbit_wire::language::tr;
use orbit_wire::trf;
use serde::Deserialize;
use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};
#[derive(Deserialize)]
struct Paths {
    runtime: Vec<PathBuf>,
    #[serde(default)]
    external_drivers: Option<Vec<PathBuf>>,
    #[serde(default)]
    config: Vec<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct Runtime {
    pub root: PathBuf,
    pub package: PathBuf,
    pub openxr_valve: Option<bool>,
    pub installed: bool,
    pub disabled: bool,
    pub different: bool,
}
fn same(a: &Path, b: &Path) -> bool {
    a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
        || matches!((a.canonicalize(),b.canonicalize()),(Ok(x),Ok(y)) if x.as_os_str().eq_ignore_ascii_case(y.as_os_str()))
}
/// Read the Windows x64 OpenXR default for an advisory only. Games can
/// override it per process. Never change which runtime owns other apps.
fn default_openxr_valve() -> Option<bool> {
    use windows_sys::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY, RegGetValueW,
    };
    use windows_sys::core::w;
    let mut buffer = [0u16; 2048];
    let mut size = size_of_val(&buffer) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Khronos\\OpenXR\\1"),
            w!("ActiveRuntime"),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let len = buffer.iter().position(|v| *v == 0)?;
    let value = String::from_utf16(&buffer[..len]).ok()?;
    Some(
        Path::new(&value)
            .file_name()?
            .eq_ignore_ascii_case("steamxr_win64.json"),
    )
}
pub fn detect() -> Result<Runtime> {
    let app = std::env::current_exe()?;
    let package = app
        .parent()
        .context(tr("App folder not found", "Нет папки приложения"))?
        .join("orbitdesk");
    let file = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA")?)
        .join(r"openvr\openvrpaths.vrpath");
    let p: Paths = serde_json::from_slice(&std::fs::read(file).context(tr(
        "Launch SteamVR once from the Steam library",
        "Один раз запустите SteamVR из библиотеки Steam",
    ))?)?;
    let root = p
        .runtime
        .into_iter()
        .find(|r| {
            local_executable(&r.join(r"bin\win64\vrpathreg.exe"), &["vrpathreg.exe"])
                && r.join(r"bin\win64\vrserver.exe").is_file()
        })
        .context(tr(
            "SteamVR for Windows x64 not found",
            "Не найден SteamVR для Windows x64",
        ))?;
    let mut installed = false;
    let mut different = false;
    for dir in p.external_drivers.unwrap_or_default() {
        if same(&dir, &package) {
            installed = true;
        } else if dir.is_absolute()
            && !dir.to_string_lossy().starts_with(r"\\")
            && dir.join(r"bin\win64\driver_orbitdesk.dll").is_file()
        {
            different = true;
        }
    }
    let disabled = p
        .config
        .first()
        .and_then(|d| std::fs::read(d.join("steamvr.vrsettings")).ok())
        .and_then(|data| serde_json::from_slice::<serde_json::Value>(&data).ok())
        .is_some_and(|cfg| {
            let d = &cfg["driver_orbitdesk"];
            d["blocked_by_safe_mode"] == true || d["enable"] == false
        });
    Ok(Runtime {
        openxr_valve: default_openxr_valve(),
        root,
        package,
        installed,
        disabled,
        different,
    })
}
impl Runtime {
    pub fn api(&self) -> PathBuf {
        self.root.join(r"bin\win64\openvr_api.dll")
    }
    pub fn present(&self) -> bool {
        self.package.join("driver.vrdrivermanifest").is_file()
            && self
                .package
                .join(r"bin\win64\driver_orbitdesk.dll")
                .is_file()
            && [
                "hand_profile.json",
                "hand_remap.json",
                "hand_maestro.json",
                "hand_dashboard.json",
                "hand_legacy.json",
            ]
            .iter()
            .all(|f| self.package.join(r"resources\input").join(f).is_file())
    }
    pub fn ready(&self) -> Result<()> {
        ensure!(
            self.present(),
            tr(
                "Place the orbitdesk folder from the archive next to OrbitDesk.exe",
                "Положите папку orbitdesk из архива рядом с OrbitDesk.exe"
            )
        );
        ensure!(
            !self.different,
            tr(
                "Another OrbitDesk driver is registered. Open the app in its folder.",
                "Уже есть другой экземпляр драйвера OrbitDesk. Откройте приложение из его папки."
            )
        );
        ensure!(
            self.installed,
            tr(
                "Add the OrbitDesk driver first",
                "Сначала добавьте драйвер OrbitDesk"
            )
        );
        ensure!(
            !self.disabled,
            tr(
                "Enable OrbitDesk under SteamVR → Startup / Shutdown → Manage Add-ons",
                "Включите OrbitDesk в SteamVR → Запуск и завершение → Управление дополнениями"
            )
        );
        Ok(())
    }
    pub fn register(&self, install: bool) -> Result<()> {
        if install {
            ensure!(
                self.present() && !self.different,
                tr(
                    "Check the driver folder and other copies of OrbitDesk",
                    "Проверьте папку драйвера и другие копии OrbitDesk"
                )
            );
        }
        ensure!(
            self.installed != install,
            tr("Refresh driver status", "Обновите статус драйвера")
        );
        let reg = self.root.join(r"bin\win64\vrpathreg.exe");
        let result = Command::new(&reg)
            .current_dir(reg.parent().unwrap())
            .creation_flags(0x0800_0000)
            .arg(if install { "adddriver" } else { "removedriver" })
            .arg(&self.package)
            .output()?;
        if !result.status.success() {
            bail!(trf!(
                "vrpathreg exited with code {}",
                "vrpathreg завершился с кодом {}",
                result.status
            ))
        }
        ensure!(
            detect()?.installed == install,
            tr(
                "SteamVR did not confirm the change",
                "SteamVR не подтвердил изменение"
            )
        );
        Ok(())
    }
}
