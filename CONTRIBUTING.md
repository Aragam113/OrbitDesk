# Contributing to OrbitDesk

Bug reports, translations, documentation and patches are welcome in English or Russian. Use the [issue tracker](https://github.com/Aragam113/OrbitDesk/issues) for ordinary bugs. For security concerns, follow [SECURITY.md](SECURITY.md).

## Reproduce a problem

Include the PC and Quest versions, headset model, Windows build, GPU and driver, and the shortest steps that reproduce the problem. State the affected mode and whether the problem survives reconnecting. For streaming problems include codec, configured limit, receive rate and decoder FPS if available. For hands, describe whether Touch was active and which indicators moved.

Remove pairing codes, serial numbers, IP addresses, local paths and personal content. Never post raw desktop recordings, a full ADB log, settings files or signing material.

## Find the relevant code

| Path | Responsibility |
|---|---|
| `crates/host` | Windows launcher, screen capture, audio, input and video encoding |
| `crates/quest` and `android/src` | Immersive OpenXR client, Android decoding, rendering and hand tracking |
| `crates/cast` and `android/cast` | Cast panel, Android foreground service, audio and Windows receiver |
| `crates/wire` | Discovery, transport, pairing and messages |
| `crates/space` | Panel layout, geometry and interaction |
| `crates/pcvr` | Shared PC VR packet types and Windows shared memory |
| `crates/driver` | OpenVR server driver, bindings and resources |
| `tools` | Builds, signing, packaging and opt-in diagnostics |

## Submit a patch

1. Fork the repository, branch from `main` and follow the [build guide](docs/BUILD.md).
2. Keep the patch focused and add a regression test for behavior changes. For wire or shared-memory changes, document version compatibility and test both endpoints. Keep screen, microphone and input permissions explicit.
3. Run `.\tools\Check.ps1 -SkipQuest`. Run the Android checks and [relevant hardware tests](docs/TESTING.md) when available. Describe which checks you ran and what still needs a device.
4. Update affected instructions. For UI changes use generated previews or sanitized screenshots. Review your staged diff and keep local output, logs, keys, SDKs and private configuration out of Git.
5. Explain the effect on users, relevant hardware and how a reviewer can verify it. Make sure that you can contribute the code under the project [MIT license](LICENSE). Keep third-party attribution with any external material.

## По-русски

Можно писать по-русски. В заявке укажи версии, режим, шаги для повторения, ожидаемое и фактическое поведение. Перед отправкой убери личные данные. Для правок кода опиши результат тестов и ограничения проверки. Ошибки безопасности обсуждай [в приватном канале](SECURITY.md).
