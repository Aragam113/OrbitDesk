# Build OrbitDesk on Windows

[Установка готовой версии](../README.ru.md) · [Инструкция на русском](#сборка-на-русском) · [Tests](TESTING.md)

For a ready-to-run build, download the **Windows** ZIP from [Releases](https://github.com/Aragam113/OrbitDesk/releases). GitHub's automatic source archives contain code only. A source build needs no connected headset, game, running SteamVR instance or administrator session.

## Toolchain

| Component | Configuration used for 0.6.4 |
|---|---|
| Host | Windows x64, PowerShell 7, Git |
| Native tools | Visual Studio Build Tools with **Desktop development with C++**, MSVC x64 and a recent Windows SDK |
| Rust | [rustup](https://rust-lang.org/tools/install/), Rust 1.98.1 for `x86_64-pc-windows-msvc`, rustfmt, Clippy, Android ARM64 target |
| Android | JDK 17, [SDK command-line tools](https://developer.android.com/tools/sdkmanager), Android platform 35, Build Tools 35.0.0, NDK 27.1.12297006, Platform-Tools for USB |
| Optional checks | Python 3 and the Android Emulator SDK package for ANGLE. See [testing](TESTING.md). |

Run the following in a fresh x64 PowerShell 7 session. If starting with an extracted source ZIP, skip the clone and enter the directory containing `Cargo.toml`. If a custom Android SDK is already configured, keep its actual path.

```powershell
git clone --branch v0.6.4 https://github.com/Aragam113/OrbitDesk.git
Set-Location OrbitDesk
$env:RUSTUP_TOOLCHAIN = '1.98.1-x86_64-pc-windows-msvc'
rustup toolchain install $env:RUSTUP_TOOLCHAIN --profile minimal --component rustfmt --component clippy
rustup target add aarch64-linux-android --toolchain $env:RUSTUP_TOOLCHAIN
if (!$env:ANDROID_HOME) { $env:ANDROID_HOME = Join-Path $env:LOCALAPPDATA 'Android\Sdk' }
$env:ANDROID_NDK_HOME = Join-Path $env:ANDROID_HOME 'ndk\27.1.12297006'
java -version
javac -version
rustc -Vv
```

Ensure that `JAVA_HOME` refers to JDK 17 and that its `bin` folder is on PATH. With the SDK command-line tools installed under `cmdline-tools\latest`, install missing components and review the Android licenses when prompted.

```powershell
$sdk = Join-Path $env:ANDROID_HOME 'cmdline-tools\latest\bin\sdkmanager.bat'
& $sdk 'platform-tools' 'platforms;android-35' 'build-tools;35.0.0' 'ndk;27.1.12297006'
```

The scripts invoke Cargo, javac, d8, aapt2, zipalign and apksigner directly. The OpenVR and NVENC headers are in the tree. OpenXR loader 1.1.63 comes from Maven Central. Its archive is checked against the SHA-256 in `tools/Build.ps1` before use.

## Full release

Run in the project root. Use a clean checkout for packaging so personal notes and local test output stay out of the source archive.

```powershell
.\tools\Check.ps1
.\tools\Build-Public.ps1
.\tools\Pack.ps1
```

The public build remaps local Rust source paths, signs the unified Quest APK, builds a launcher with the exact APK SHA-256, then builds the matching driver. It does not install a driver or app, change firewall rules or upload anything.

| Output | Contents |
|---|---|
| `dist\OrbitDesk.exe` | Desktop host, Cast receiver and USB installer |
| `dist\OrbitDesk-Quest.apk` | `local.orbitdesk.quest`, version code 20, ARM64, minimum API 29, target 34 |
| `dist\orbitdesk\` | OpenVR DLL, manifest, input bindings and settings. Keep the directory intact. |
| `dist\SHA256SUMS.txt` | Checksums relative to `dist` for the installed payload |
| `dist\packages\` | Windows and source ZIPs, standalone APK, download checksums and a local combined archive |

The first run needs network access to fetch locked dependencies. `-Offline` uses an existing Cargo cache and `pack-quest\openxr_loader_for_android-1.1.63.aar` under the Cargo target directory. `-CacheRoot` selects a separate Cargo home, target and temp directory. The scripts use `dist` by default. With a custom `-OutDir`, copy the complete distribution to `dist` before running the packer.

## Development builds

| Command | Scope |
|---|---|
| `.\tools\Check.ps1 -SkipQuest` | Windows checks including portable Quest logic. Skips Android cross-compilation. |
| `.\tools\Build.ps1 -Platform Host` | Windows host and driver. No embedded APK digest for USB updates. |
| `.\tools\Build.ps1 -Platform Quest` | Signed Quest APK only |
| `.\tools\Build-Driver.ps1` | Driver and resources only |
| `.\tools\Pack.ps1 -SourceOnly` | Source ZIP without building the programs |

If you update the APK alone, rebuild the matched launcher before using its USB installer. A launcher refuses a different APK. Run `.\tools\Install-Quest.ps1 -WhatIf` for USB checks with one authorized Quest, or omit `-WhatIf` to install your own build. The script checks the package, ABI and signature, then verifies the installed version code. [Signing and upgrades](../SECURITY.md#updates-and-signing).

## Сборка на русском

1. Установи PowerShell 7, Git, Visual Studio Build Tools с C++ и Windows SDK, rustup, JDK 17 и инструменты Android SDK. В начале файла есть точные версии и команды. Проверь, что `JAVA_HOME` и PATH указывают на один JDK.
2. Из корня проекта запусти `.\tools\Check.ps1`, затем `.\tools\Build-Public.ps1` и `.\tools\Pack.ps1`. Для проверки только Windows можно начать с `.\tools\Check.ps1 -SkipQuest` и `.\tools\Build.ps1 -Platform Host`.
3. Готовые программы окажутся в `dist`, архивы в `dist\packages`. Windows-лаунчер сверяет APK перед установкой. После изменения APK пересобери весь комплект.
4. При первой сборке создаётся локальный ключ подписи. Храни его и защищённый файл пароля вне репозитория. Своей сборкой нельзя обновить приложение, подписанное другим ключом. Для обычной установки используй [готовый релиз](../README.ru.md).
