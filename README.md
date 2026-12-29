# OrbitDesk for Meta Quest

**[По-русски](README.ru.md)** · [Setup](#first-connection) · [Desktop](#desktop-and-xr) · [SteamVR](#steamvr-and-hand-tracking) · [Quest Cast](#quest-cast-and-discord) · [Build](docs/BUILD.md)

OrbitDesk is a free, open-source **virtual desktop and wireless PC VR** app for Meta Quest 3. Arrange up to three Windows screens in VR, then switch to a SteamVR game over local Wi-Fi. Playing a standalone Quest game? Cast it to your PC or stay on Discord with the headset microphone.

**[Download Windows + Quest](https://github.com/Aragam113/OrbitDesk/releases/download/v0.6.4/OrbitDesk-0.6.4-Windows.zip)** · [APK only](https://github.com/Aragam113/OrbitDesk/releases/download/v0.6.4/OrbitDesk-Quest.apk) · [Release notes and checksums](https://github.com/Aragam113/OrbitDesk/releases/tag/v0.6.4)

**0.6.4 preview** · Windows x64 · Horizon OS v69+ · SteamVR streaming requires NVIDIA NVENC

![An OrbitDesk training room with three curved panels and a floating control bar](docs/preview/scene.png)

## What works on your PC?

The Windows ZIP includes the launcher, SteamVR driver and matching Quest APK. OrbitDesk needs no subscription or cloud account. The interface is in Russian. This guide includes the exact button labels.

| What you want to do | What you need |
|---|---|
| Work with up to three monitors or windows, save layouts, resize panels and use passthrough | Windows x64 and a Quest with the OrbitDesk APK. The built-in OpenH264 encoder works without FFmpeg. |
| Play PC VR with Touch or tracked hands | SteamVR and an NVIDIA GPU with NVENC for H.265 or H.264. Hand and finger support varies by game. |
| Show a standalone Quest game on Windows | The **Quest Cast** tab and screen capture consent on the headset. Some apps block capture. |
| Listen to the PC in the background or use the Quest microphone for voice chat | Windows build 20348 or later for PC audio. The microphone route needs [VB-CABLE](https://vb-audio.com/Cable/) on Windows. |

This preview was tested on Quest 3. If Windows reports a missing VCRUNTIME140 or MSVCP140 DLL, install the [Microsoft Visual C++ Redistributable for x64](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist?view=msvc-170).

## First connection

1. **Download the [Windows bundle](https://github.com/Aragam113/OrbitDesk/releases/download/v0.6.4/OrbitDesk-0.6.4-Windows.zip)** and extract the entire `OrbitDesk` folder to a permanent location. It contains the matching APK and SteamVR driver. The Windows binaries are unsigned. [Compare the SHA-256 hashes](SECURITY.md#verify-a-download) before running them.
2. **Install the APK once.** Follow [Meta's device setup](https://developers.meta.com/horizon/documentation/native/android/mobile-device-setup/) for Developer Mode and install [Android SDK Platform-Tools](https://developer.android.com/tools/releases/platform-tools). Connect one Quest by USB and accept debugging for your own PC. Start `dist\OrbitDesk.exe` and click **Установка → Обновить Quest по USB**. The launcher looks for `platform-tools\adb.exe` under `%LOCALAPPDATA%\Android\Sdk`, `ANDROID_HOME` or `ANDROID_SDK_ROOT`.
3. **Connect over Wi-Fi.** Unplug USB. Use a trusted home network, preferably Ethernet for the PC and 5 GHz or better for the headset. In **Рабочий стол** (Desktop), select the sources you want to share. Return to **Главная** (Home). Click **Подключить Quest** if the launcher is idle.
4. **Open OrbitDesk on Quest** under Unknown Sources. Choose **ПК в шлеме → Рабочий стол** (PC in headset → Desktop). For one mutually discovered PC and headset, no code is shown. If a code appears, check all eight digits on both devices. Only approve the expected request on Windows with **Разрешить показ**. Allow mouse and keyboard input only when needed.

<details>
<summary>Install with ADB instead of the launcher</summary>

Run these commands from the extracted `OrbitDesk` folder with the official `adb` on your PATH. Connect a single USB headset. If `adb devices` says `unauthorized`, accept the prompt in the headset before continuing.

```powershell
adb devices
adb -d install -r .\dist\OrbitDesk-Quest.apk
```

For the standalone APK, use the actual path to your downloaded file. Keep the existing installation if Android reports a signing mismatch. [How updates work](SECURITY.md#updates-and-signing).

</details>

![The two Quest entry points for the immersive desktop and the background service](docs/preview/quest-home.png)

## In the headset

### Desktop and XR

Drag the bottom handle to move a virtual monitor. Pull a corner to resize it. Press **B/Y** or pinch your thumb and little finger together to open the desktop menu. **Столы** saves three layouts. **В XR** shows your room when passthrough is available.

### SteamVR and hand tracking

- **Enter SteamVR** after registering the driver once in **SteamVR → Добавить драйвер** on Windows. Close SteamVR before the first connection. Select **SteamVR** under a monitor. Hold the left Menu button for one second to return. The standalone **Только SteamVR** mode returns to discovery.
- **Play without Touch** by enabling hand tracking in Quest, then **B/Y → Параметры → Только руки** (Hands only) before switching to SteamVR. Pinch index for trigger and middle for grip. Optional Wide Motion uses a separate permission. Estimated hands can lag, and fingers outside camera view cannot be measured.

### Quest Cast and Discord

1. Open **Quest Cast** on Windows and **Фоновый режим** (Background mode) on Quest.
2. Choose **Показ игры** to mirror the headset screen on your PC, or **Только звук ПК** to hear PC audio without sharing your screen. Enable **Звук ПК в Quest** on Windows for return audio.
3. For voice chat, select **Микрофон Quest для Discord** before connecting and set the input in Discord to **CABLE Output**. The microphone is optional.
4. Press **Запустить фон**, approve the selected permissions, then **Свернуть и играть** to play a standalone game.

**Stop sharing** with **Ctrl + Alt + End** or **Остановить всё** on Windows. Stop the foreground service from the Quest panel or notification. Switching to another game can leave background capture running.

## Troubleshooting

| Symptom | First check |
|---|---|
| The devices cannot find each other | Check the selected network adapter, VPN routing, client isolation and private-network firewall access. Desktop uses UDP 49870–49871 and Cast uses UDP 49872–49873. Keep these ports off the public internet. |
| SteamVR reports 108 | Verify the driver is registered and enabled. Start from the connected headset. Leave the driver folder beside the launcher. |
| Stutter during movement | Use one screen first. For SteamVR, keep bitrate adaptation enabled and lower the limit. The configured limit is a ceiling. |
| Hands switch to idle controllers | Try **Только руки** and watch the two finger indicators in the launcher. The game must support skeletal input. |
| Moving or removing OrbitDesk | End the session and close SteamVR. In the old launcher choose **SteamVR → Снять регистрацию OrbitDesk в SteamVR** before moving its folder. Re-register from the new location if needed. |

## Build and contribute

OrbitDesk uses Rust, OpenXR on Quest and an OpenVR driver for SteamVR. The PC host runs on Windows x64.

[Build from source](docs/BUILD.md) · [Checks and manual tests](docs/TESTING.md) · [Contributing](CONTRIBUTING.md) · [Security and privacy](SECURITY.md) · [Changes](CHANGELOG.md)

Detailed guides in Russian cover [controls](docs/CONTROLS.md), [hands](docs/HANDS.md), [streaming](docs/STREAMING.md), [background audio and casting](docs/CAST.md) and [architecture](docs/ARCHITECTURE.md). Screenshots show test scenes and simulated devices.

OrbitDesk is an independent project. Original code is [MIT licensed](LICENSE). See [third-party notices](docs/THIRD-PARTY.txt) for bundled components. Android Platform-Tools, SteamVR, FFmpeg and VB-CABLE are separate downloads.
