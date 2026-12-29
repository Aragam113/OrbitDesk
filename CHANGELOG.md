# Release notes

## [0.6.5](https://github.com/Aragam113/OrbitDesk/releases/tag/v0.6.5) · Quest build 21

- OrbitDesk starts in English. Use **EN / RU** in the Windows sidebar and on Quest above the mode cards or under **B/Y → Settings**. Each device remembers its choice.
- Cast shares the headset preference with the VR menus. Change language during a session without restarting the audio service or changing your keyboard layout.
- The [gallery](README.md) shows a three-screen setup and a single curved monitor with the move and resize handles. The Quest renderer draws sample desktop content.
- On both devices, update to 0.6.5 to see the language controls. Existing layouts stay in place. The Windows ZIP includes the matching Quest APK.

[Инструкция на русском](README.ru.md#как-включить-русский-язык) · [Test coverage](docs/TESTING.md#language-and-screenshots) · [Checksums and signing](SECURITY.md#verify-a-download)

## [0.6.4](https://github.com/Aragam113/OrbitDesk/releases/tag/v0.6.4) · Quest build 20

First public preview for Windows x64 and Meta Quest.

- One Windows launcher and one Quest app for a multi-panel desktop, SteamVR and background casting.
- Move and resize up to three sources with Touch or hand rays, save layouts and switch to passthrough.
- Stream PC VR using the included OpenVR driver and NVIDIA NVENC. Adaptive video supports H.265 up to 240 Mbit/s and H.264 up to 300 Mbit/s, subject to hardware and network capacity.
- Use tracked hands with an optional hands-only mode, Fast Motion on supported devices, Wide Motion and a local wrist fallback. Hand alignment and wrist rotation are adjustable.
- Cast standalone Quest gameplay and game sound, listen to Windows audio and optionally route the Quest mic to VB-CABLE. Screen, audio-only and microphone modes have separate controls.
- Mutual single-device discovery skips numeric comparison. Manual and ambiguous pairings use a comparison code. Use a trusted LAN.

The interface is in Russian. Hand behavior depends on game support and camera visibility. This build has no Linux host. The Windows binaries are unsigned. The Quest APK and launcher are paired by digest. [Setup](README.md) · [Инструкция на русском](README.ru.md) · [Limitations and verification](SECURITY.md).
