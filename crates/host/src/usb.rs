//! Optional local USB update. Only a paired build may offer it. This module
//! is unreachable from the network and never uninstalls an app or enables ADB.
use anyhow::{Context, Result, bail, ensure};
use orbit_wire::language::tr;
use orbit_wire::trf;
use ring::digest::{self, SHA256};
use std::{
    fs::OpenOptions,
    io::Read,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{process::Command, sync::oneshot};

const EXPECTED: Option<&str> = option_env!("ORBIT_QUEST_SHA256");
const APP: &str = "local.orbitdesk.quest";
const APK: &str = "OrbitDesk-Quest.apk";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub fn available() -> bool {
    cfg!(test) || EXPECTED.is_some_and(|s| s.len() == 64)
}

#[derive(Default)]
pub struct Update {
    pending: Option<oneshot::Receiver<Result<String>>>,
    message: Option<(String, bool)>,
}
impl Update {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub fn button(&mut self, ui: &mut egui::Ui, rt: &tokio::runtime::Handle) {
        if self.pending.is_some() {
            ui.spinner();
            return;
        }
        let button = tr("Update Quest via USB", "Обновить Quest по USB");
        let hint = tr(
            "Update and open OrbitDesk on one headset. Your app data will be kept.",
            "Обновить и открыть OrbitDesk на одном шлеме. Данные приложения сохранятся.",
        );
        if ui.button(button).on_hover_text(hint).clicked() {
            self.message = None;
            let (tx, rx) = oneshot::channel();
            self.pending = Some(rx);
            rt.spawn(async move {
                let _ = tx.send(install().await);
            });
        }
    }
    pub fn status(&mut self, ui: &mut egui::Ui) {
        if let Some(rx) = &mut self.pending {
            match rx.try_recv() {
                Ok(Ok(note)) => self.message = Some((note, true)),
                Ok(Err(e)) => self.message = Some((format!("{e:#}"), false)),
                Err(oneshot::error::TryRecvError::Empty) => {
                    ui.label(tr(
                        "Checking the package and Quest connection. Keep the cable plugged in.",
                        "Проверяю пакет и подключение Quest. Оставьте кабель подключённым.",
                    ));
                    return;
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.message = Some((
                        tr(
                            "Operation interrupted. Check the USB connection.",
                            "Операция прервана. Проверьте подключение USB.",
                        )
                        .into(),
                        false,
                    ))
                }
            }
            self.pending = None;
        }
        if let Some((note, ok)) = &self.message {
            let mut hide = false;
            ui.horizontal_wrapped(|ui| {
                hide = ui.small_button("×").clicked();
                ui.colored_label(
                    if *ok {
                        egui::Color32::from_rgb(115, 232, 201)
                    } else {
                        egui::Color32::from_rgb(255, 182, 117)
                    },
                    note,
                );
            });
            if hide {
                self.message = None;
            }
        }
    }
}
fn validate_digest(input: &[u8], expected: &str) -> bool {
    let hash = digest::digest(&SHA256, input);
    let actual: String = hash.as_ref().iter().map(|b| format!("{b:02x}")).collect();
    actual.eq_ignore_ascii_case(expected)
}
fn adb() -> Result<PathBuf> {
    let roots = [
        std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join(r"Android\Sdk")),
        std::env::var_os("ANDROID_HOME").map(PathBuf::from),
        std::env::var_os("ANDROID_SDK_ROOT").map(PathBuf::from),
    ];
    roots
        .into_iter()
        .flatten()
        .map(|p| p.join(r"platform-tools\adb.exe"))
        .find(|p| crate::tools::local_executable(p, &["adb.exe"]))
        .context(tr(
            "ADB not found. Set ANDROID_HOME to the Android SDK folder.",
            "Не найден ADB. Укажите Android SDK в ANDROID_HOME.",
        ))
}
fn valid_id(id: &str) -> bool {
    (3..=72).contains(&id.len())
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn is_quest(name: &str) -> bool {
    let model = name.to_ascii_lowercase();
    let model = model
        .strip_prefix("meta ")
        .or_else(|| model.strip_prefix("oculus "))
        .unwrap_or(&model);
    model == "quest" || model.starts_with("quest ")
}
fn device_command(adb: &Path) -> Command {
    let mut cmd = Command::new(adb);
    cmd.env_remove("ADB_SERVER_SOCKET")
        .env_remove("ANDROID_ADB_SERVER_ADDRESS")
        .env_remove("ANDROID_ADB_SERVER_PORT")
        .env_remove("ANDROID_SERIAL")
        .kill_on_drop(true)
        .creation_flags(0x08000000);
    cmd
}
async fn output(mut cmd: Command, seconds: u64) -> Result<String> {
    let out = tokio::time::timeout(Duration::from_secs(seconds), cmd.output())
        .await
        .context(tr(
            "ADB timed out. Check USB.",
            "Истекло время ответа ADB. Проверьте USB.",
        ))??;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr);
        if text.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE") {
            bail!(tr(
                "Android rejected the signature. The existing installation was kept.",
                "Android отклонил подпись. Старая установка сохранена."
            ));
        }
        if text.contains("INSTALL_FAILED_VERSION_DOWNGRADE") {
            bail!(tr(
                "A newer version is already installed on Quest.",
                "На шлеме уже установлена более новая версия."
            ));
        }
        if text.contains("INSTALL_FAILED_INSUFFICIENT_STORAGE") {
            bail!(tr(
                "Not enough space on Quest.",
                "Недостаточно места на Quest."
            ));
        }
        bail!(tr(
            "Connect one Quest by USB. Check the cable and allow debugging in the headset.",
            "Нужен один Quest по USB. Проверьте кабель и разрешение отладки в шлеме."
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}
async fn install() -> Result<String> {
    let adb = adb()?;
    let apk = crate::tools::nearby(APK);
    // Keep an open read-only handle denying replacement until adb has finished.
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(&apk)
        .with_context(|| {
            trf!(
                "Place {APK} from this build next to OrbitDesk.exe",
                "Положите {APK} из этой сборки рядом с OrbitDesk.exe"
            )
        })?;
    ensure!(
        file.metadata()?.len() < 128 * 1024 * 1024,
        tr("Unexpected APK size", "Неожиданный размер APK")
    );
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    ensure!(
        validate_digest(
            &bytes,
            EXPECTED.context(tr(
                "Build the PC and Quest apps together",
                "Соберите ПК и Quest одновременно"
            ))?
        ),
        tr(
            "This APK does not match your OrbitDesk build",
            "APK не соответствует этой сборке OrbitDesk"
        )
    );
    drop(bytes);
    let mut usb = device_command(&adb);
    usb.args(["-d", "get-serialno"]);
    let id = output(usb, 12).await?;
    ensure!(
        valid_id(&id),
        tr(
            "Connect one headset by USB and allow debugging.",
            "Подключите один шлем по USB и разрешите отладку."
        )
    );
    let run = |args: &[&str]| {
        let mut cmd = device_command(&adb);
        cmd.args(["-s", &id]).args(args);
        cmd
    };
    let model = output(run(&["shell", "getprop", "ro.product.model"]), 10).await?;
    ensure!(
        is_quest(&model),
        tr(
            "The connected USB device is not a Quest",
            "Подключённое по USB устройство не является Quest"
        )
    );
    let abi = output(run(&["shell", "getprop", "ro.product.cpu.abilist"]), 10).await?;
    ensure!(
        abi.split(',').any(|s| s == "arm64-v8a"),
        tr("An ARM64 Quest is required", "Требуется Quest ARM64")
    );
    let mut install = run(&["install", "-r"]);
    install.arg(apk);
    let result = output(install, 120).await?;
    ensure!(
        result.lines().any(|s| s.trim() == "Success"),
        tr(
            "Android did not confirm the installation. Check available space and version.",
            "Android не подтвердил установку. Проверьте свободное место и версию."
        )
    );
    let check = output(run(&["shell", "dumpsys", "package", APP]), 12).await?;
    ensure!(
        check
            .lines()
            .any(|s| s.trim().strip_prefix("versionName=") == Some(VERSION)),
        tr(
            "Check the installed version on Quest.",
            "Проверьте установленную версию в шлеме."
        )
    );
    let open = output(
        run(&[
            "shell",
            "am",
            "start",
            "-a",
            "android.intent.action.MAIN",
            "-c",
            "android.intent.category.LAUNCHER",
            "-n",
            "local.orbitdesk.quest/local.orbitdesk.cast.Panel",
        ]),
        12,
    )
    .await;
    if open.is_ok_and(|msg| !msg.contains("Error:")) {
        Ok(trf!(
            "OrbitDesk {VERSION} installed. Choose “PC in headset” or “Background mode” on Quest.",
            "OrbitDesk {VERSION} установлен. В Quest выберите «ПК в шлеме» или «Фоновый режим»."
        ))
    } else {
        Ok(trf!(
            "OrbitDesk {VERSION} installed. Open the app on Quest.",
            "OrbitDesk {VERSION} установлен. Откройте приложение в шлеме."
        ))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_local_quest_and_matching_package() {
        for id in [
            "127.0.0.1:5555",
            "--usb",
            "a/b",
            "abc def",
            "emulator:5554",
            "",
        ] {
            assert!(!valid_id(id));
        }
        assert!(valid_id("QX_1234"));
        for model in ["Quest 3", "Meta Quest 3S", "Oculus Quest 2"] {
            assert!(is_quest(model));
        }
        for other in ["", "Headset", "Phone Quest", "QuestPhone"] {
            assert!(!is_quest(other));
        }
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(validate_digest(b"abc", hash));
        assert!(!validate_digest(b"changed", hash));
    }
}
