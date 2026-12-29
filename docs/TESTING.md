# Testing OrbitDesk

[Environment and build](BUILD.md) · [Проверка на шлеме](#проверка-на-шлеме) · [Network lab](STREAMING.md) · [Hands](HANDS.md)

## Local checks

Run commands from the source root in PowerShell 7. A normal test run uses synthetic panels, generated frames and local loopback connections. It needs no physical headset and starts no game.

```powershell
.\tools\Check.ps1 -SkipQuest
```

This runs formatting, Clippy and the workspace library and binary tests with the lockfile. With the Android ARM64 target and NDK installed, run `.\tools\Check.ps1` to include Clippy checks for both Android libraries.

For the additional graphics checks, install Python 3 and the Android SDK Emulator package with `emulator\lib64\gles_angle`. Download [Valve's OpenVR 2.15.6 C API header](https://github.com/ValveSoftware/openvr/blob/v2.15.6/headers/openvr_capi.h) separately. Pass the path to `openvr_capi.h`, which contains the client function tables. The bundled `openvr_driver.h` serves a different purpose.

```powershell
$header = Join-Path $env:USERPROFILE 'Downloads\openvr_capi.h'
.\tools\Check.ps1 -Shaders -OpenVrHeader $header
```

The extra checks compile the Quest shader programs, render a stereo scene off screen via ANGLE and verify OpenVR table offsets without starting SteamVR. Set `ORBIT_PREVIEW_DIR` to an empty directory outside the checkout to save test screenshots. The [gallery notes](#language-and-screenshots) cover the Android panel and the desktop examples.

| Targeted check | Command or guide |
|---|---|
| Loss of optical hand tracking on a generated trajectory | `cargo test --locked -p orbit-quest --lib optical::sweep -- --nocapture` |
| Discovery, pairing and stream messages | `cargo test --locked -p orbit-wire --lib` |
| Three high-resolution synthetic video streams over loopback | `.\tools\Check.ps1 -Media`. Allow time for release compilation and CPU load. |
| Android decoding over real Wi-Fi | [Streaming lab](STREAMING.md). Requires a dedicated idle Quest, USB debugging and an NVENC PC. |
| Finger data reaching the running OpenVR driver | `.\tools\Measure-Hands.ps1 -Seconds 20`. Read-only aggregate counters, no raw hand recordings. |

The initial public source passed 229 regular tests on Windows, the extra ANGLE stereo test, the three-stream synthetic video test and 41 OpenVR function-table checks. Hardware tests marked `ignored` have individual prerequisites. Some can start SteamVR or interact with a connected Quest. Run them selectively in a dedicated session.

## Language and screenshots

The 0.6.5 checks cover the Windows launcher, the Quest renderer and an isolated x86_64 Android 15 emulator. All 232 regular tests and the two isolated language click tests passed. We also ran the ANGLE stereo test and OpenVR table checks. There was no physical Quest or game session in this release check.

- Run `tools/Check.ps1` to exercise local preference storage and the EN / RU buttons. The click tests run in separate processes to keep language changes isolated from the English layout tests.
- To regenerate the Windows and VR screenshots, set `ORBIT_PREVIEW_DIR` before running the graphics checks above. The stereo test renders `workspace.png` and `desktop-focus.png` using the Quest scene, controls and projection. The desktop textures are fictional examples drawn by [the test fixture](https://github.com/Aragam113/OrbitDesk/blob/v0.6.5/crates/quest/src/example_windows.rs). The test checks framing, the active handle and the dock. It never captures the developer's desktop.
- The Quest home and background panels are screenshots of the Android app on a blank emulator. We switched from English to Russian and back, restarted the app after each change and tested a 360 dp window. The audio-only session kept playing synthetic PC audio through both changes. The test received no screen or microphone data from the guest. The example uses Android's system bars. Horizon OS supplies its own controls on Quest.

## Проверка на шлеме

[Как переключить интерфейс на русский](../README.ru.md#как-включить-русский-язык)

| Проверка | Действие | Ожидаемый результат |
|---|---|---|
| Установка | Сверь SHA-256, распакуй весь комплект и установи APK через вкладку **Установка** | В библиотеке один вход OrbitDesk с двумя режимами |
| Сопряжение | Включи поиск на одном ПК и одном Quest, затем повтори с ручным вводом адреса | При однозначном поиске доступен выбор без цифр. При ручном подключении нужно сверить код |
| Доступ к ПК | При первом подключении оставь ввод выключенным. Затем разреши его и попробуй щелчок в пустом тестовом окне | Управление Windows начинает работать только с разрешения |
| Экраны | Перетащи нижнюю полоску, потяни угол, переключи рабочее место и вернись | Меняются положение и размер выбранной панели. Раскладки хранятся отдельно |
| SteamVR | Зарегистрируй драйвер один раз, закрой SteamVR и зайди из шлема. Удерживай левую кнопку меню секунду | В обычном сеансе происходит возврат к мониторам без нового сопряжения |
| Руки | Включи **Только руки**, отложи Touch, поочерёдно согни пальцы и ненадолго выведи кисти за края обзора | Индикаторы меняются. При потере измерений временная поза не создаёт новых нажатий. Проверь восстановление обеих рук |
| Только звук | Включи звук ПК в Quest и запусти **Только звук ПК** без микрофона | Слышно аудио компьютера. Изображение и голос с Quest не передаются |
| Показ и микрофон | Запусти новый фоновый сеанс, выбери нужные источники, выдай разрешения и сверни панель | На ПК доступны только выбранные потоки. Отключение микрофона в шлеме останавливает его захват |
| Завершение | Нажми **Ctrl + Alt + End** на ПК и проверь состояние панели Quest | Показ и управление завершены. Если служба ещё активна, останови её в шлеме |

При проблеме приложи версии, выбранный режим и шаги для повторения. Перед публикацией убери коды, серийные номера, адреса, имена окон и личные данные. [Как сообщить об ошибке](../CONTRIBUTING.md).
