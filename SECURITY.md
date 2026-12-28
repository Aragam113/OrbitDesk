# Security and privacy

OrbitDesk is a preview for a trusted private network. A PC can share a desktop, system audio and control of the current Windows session. A headset can share its screen, game sound, microphone and tracking data. Treat each request like a request to sit at your computer.

## Before you connect

- Use a home LAN you control. Keep the Windows firewall enabled. Restrict any exception to the trusted private network. Do not forward the UDP ports to the internet. Check [Windows firewall documentation](https://learn.microsoft.com/en-us/windows/security/operating-system-security/network-security/windows-firewall/configure-with-command-line) for profile settings.
- Discovery uses the local network. The transport uses QUIC with TLS. Finding just one device on each side skips the numeric comparison. Discovery alone cannot prove who controls the other device. Cancel unexpected prompts. If a code appears, check all eight digits on both devices.
- Grant keyboard and mouse control only for a session you initiated. Use the launcher as a normal user. Selecting one window can still expose notifications and other application audio. The PC audio mix can include private conversations.
- Quest Cast can continue while another app is open. Screen sharing, audio-only mode and the headset microphone have different controls. Muting the PC input stops forwarding to the virtual cable. To stop microphone capture, turn it off on Quest or end the service.
- Optional Wide Motion uses a Quest body-tracking permission. The fallback processes upper-body joints locally to estimate hand poses. This feature sends hand data to the PC without a full body skeleton. See [the hand guide](docs/HANDS.md).
- To stop both directions of sharing, press **Ctrl + Alt + End** or **Остановить всё** in the Windows launcher. Check the Quest panel or notification to end any background service.

The Windows preferences live in `%LOCALAPPDATA%\OrbitDesk\settings.json`. Quest layout data stays in app storage. Keep settings, diagnostics and screenshots private. The launcher can start external tools you select. Use copies from sources you trust. The SteamVR driver remains registered across launches until you unregister it. OrbitDesk has not undergone an independent security audit.

## Verify a download

Get [SHA256SUMS.txt](https://github.com/Aragam113/OrbitDesk/releases/download/v0.6.4/SHA256SUMS.txt) and the desired asset from the same release. For example, from your download folder run

```powershell
$file = 'OrbitDesk-0.6.4-Windows.zip'
$hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash
$expected = Get-Content -LiteralPath .\SHA256SUMS.txt
if ($expected -notcontains "$hash  $file") { throw 'Checksum mismatch' }
"Verified $file"
```

For the APK or source ZIP, change `$file` to its exact filename. There are two spaces between the digest and the filename. The ZIP also includes `dist\SHA256SUMS.txt` for its extracted program files. Checksums detect mismatches. Authenticity also depends on the security of the download source. Windows EXE and DLL files in 0.6.4 have no Authenticode signature.

## Updates and signing

The APK is signed. Check it with Android SDK Build Tools [apksigner](https://developer.android.com/tools/apksigner) using `apksigner verify --verbose --print-certs OrbitDesk-Quest.apk`. The **certificate** SHA-256 for the public 0.6.4 APK is

```text
e9a890e0ca8c1cf247339a53c11e808804a89c0b4d20f5e32b3f46aa3dae5130
```

The digest of the APK file changes with each build. The launcher checks the exact file digest before USB installation. Android also checks the [app signing identity](https://developer.android.com/studio/publish/app-signing) when updating an existing package.

Self-builds use a local signing key and a Windows-protected password file under `%LOCALAPPDATA%\OrbitDesk\keys` by default. Keep both out of source control. Preserve the signing identity if you plan to update that installation. A self-build signed with a different key cannot update the release in place. Uninstalling an app can erase its data.

## Reporting a vulnerability

Use **Security → Report a vulnerability** on [the project security page](https://github.com/Aragam113/OrbitDesk/security) if available. Otherwise, open a minimal issue asking the maintainer for a private channel. Leave technical details, logs, proofs of concept, local addresses, user names, tokens, pairing codes and recordings out of public issues. Include the affected version, platform and impact in the private report.

## Коротко о безопасности

Подключайся только в доверенной сети и подтверждай свои запросы. Автоматический выбор единственной пары устройств пропускает сверку кода. Перед показом закрой личные окна и отключи лишние источники звука. **Ctrl + Alt + End** останавливает передачу на ПК. В шлеме завершай фон через панель или уведомление. О возможной уязвимости сообщи приватно через вкладку **Security**. Если кнопки для приватного отчёта нет, открой заявку с просьбой о личном канале связи. Технические подробности оставь для личного сообщения.
