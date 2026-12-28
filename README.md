# OmenMon-Reborn

<p align="center">
  <a href="https://github.com/seakyy/OmenMon-Reborn/releases/latest"><img src="https://img.shields.io/github/v/release/seakyy/OmenMon-Reborn?color=brightgreen&label=Latest%20Release" alt="Latest release"></a>
  <a href="https://github.com/seakyy/OmenMon-Reborn/releases"><img src="https://img.shields.io/github/downloads/seakyy/OmenMon-Reborn/total?color=blue&label=Downloads" alt="Downloads"></a>
  <a href="https://github.com/seakyy/OmenMon-Reborn/stargazers"><img src="https://img.shields.io/github/stars/seakyy/OmenMon-Reborn?style=social" alt="Stars"></a>
  <a href="SECURITY.md#windows-defender-false-positives"><img src="https://img.shields.io/badge/Microsoft%20Defender-Cleared-brightgreen?logo=windows" alt="Microsoft Defender cleared"></a>
  <a href="https://www.virustotal.com/gui/file/21384a329e082b66bf12255c057e84fc8608a44785231ee58a9f0316bcdcf0d1"><img src="https://img.shields.io/badge/VirusTotal-0%20%2F%2071-brightgreen?logo=virustotal" alt="VirusTotal 0/71"></a>
</p>

<p align="center">
  <a href="https://buymeacoffee.com/seakyy"><img src="https://img.shields.io/badge/Buy%20me%20a%20coffee-seakyy-FFDD00?style=for-the-badge&logo=buy-me-a-coffee&logoColor=black" alt="Buy Me a Coffee"></a>
</p>

> **Welcome to OmenMon-Reborn v2.0.0 (Native Rust)** — an active rewrite and continuation by **[seakyy](https://github.com/seakyy)**, updated December 2026.  
> The original OmenMon hardcoded the EC hardware layout for 2023 devices, causing severe issues (fans stuck at 100%, wrong temperatures) on newer and older HP Omen and Victus laptops.  
>
> **OmenMon-Reborn v2.0.0** is a pure-Rust Windows x64 rewrite (`omenmon.exe` ~2.34 MiB + `omenmon-gui.exe` ~18.11 MiB) built on Rust edition 2024 with zero `.NET Framework` dependency, zero telemetry & zero silent network calls on fresh install (opt-in SHA-256 verified GitHub Releases auto-updater + hard Offline Mode kill-switch), Slint 1.18 software-only rendering (zero OpenGL/dGPU wake-up), a 69-model XML database, read-only **Heuristic Auto-Detector**, Win32 SDDL security boundaries, an Aurora desktop GUI, an embedded Linux `man`-style reference manual, and **578 passing automated tests** (0 clippy warnings).

## What's New in Reborn v2.0.0?

| Feature | Description |
|---------|-------------|
| **Pure Native Rust Workspace** | 4-crate Cargo workspace (Rust edition 2024: `omenmon-core`, `omenmon-cli`, `omenmon-gui`, `omenmon-e2e`) producing native Windows x64 binaries (`omenmon.exe` ~2.34 MiB, `omenmon-gui.exe` ~18.11 MiB) with embedded `LpcACPIEC.bin`, `IoMon.ttf`, `Logo128.png`, icons, `OmenMon.xml`, and `docs/MANUAL.md`. |
| **Aurora Desktop GUI (Slint 1.18 Software Renderer)** | CPU software-only rendering (`renderer-software` + `backend-winit`, zero OpenGL/FemtoVG/dGPU wake-up, `SLINT_DESTROY_WINDOW_ON_HIDE=1` + `EmptyWorkingSet` RAM trim on tray hide) with centralized Aurora `Theme`, custom keyboard/drag `AuroraSlider`, Lucide stroke vector icons, `IoMon.ttf` figures, 60-second 1-Hz sparklines with dynamic fan RPM headroom, `XFCD` countdown & BIOS Adapter/Throttling pills, Linked/Independent CPU & GPU manual fan sliders, `Detected:` display refresh-rate quick-pick chips, 6-row vector 4-zone keyboard grid with two-step preset delete confirmation, collapsed Experimental `AnimTable 0x07` card, `AdvancedMode`-gated EC Inspector with `Pause Live Dump`, absolute app-dir default export/diag paths, live `UpdateMonitorIntervalMs` (`100–5000 ms`, default `250 ms`), decoupled switch saves, `Battery Care` tray submenu + GPU-mode reboot balloons, and 3-digit `>= 100 °C` tray badges. |
| **Single-Source Linux `man`-Style Docs** | Canonical `docs/MANUAL.md` compiled directly into both binaries — browse 18 categorized topics offline via `omenmon man [topic]` (`--list`, `--search`, `--all`, `--json`) or the in-app **Help & Manual** tab (`F1`) with live search and 1-click copyable examples. |
| **Opt-In Auto-Updater & Offline Kill-Switch (Issue #270)** | Strictly opt-in GitHub Releases auto-updater (`<AutoUpdateEnabled>false</AutoUpdateEnabled>` default — zero silent network calls on fresh install) with configurable cadence (`Every Startup` / `Daily` / `Weekly`), optional pre-releases, `Skip This Version`, and a master **Disconnect from Internet (Offline Mode)** kill-switch (`<NetworkOfflineMode>`) in Settings and System Tray that blocks all outbound network access before `WinHttpOpen` is ever called. Uses zero external network crates — implemented solely with Windows native WinHTTP (TLS 1.2/1.3, strict GitHub HTTPS host/redirect allowlist, zero identifying headers), CNG `BCrypt` constant-time SHA-256 verification against `SHA256SUMS.txt`, and pure-Win32 `MoveFileExW` atomic binary swap (zero `.bat`/PowerShell scripts) preserving `OmenMon.xml`, `OmenMon-AutoCal.xml`, and custom fan profiles. |
| **Enterprise Security, SDDL DACLs & CI Supply Chain** | Explicit Win32 SDDL DACLs (`SDDL_EC_MUTEX` on `Global\Access_EC`, `SDDL_FAN_DATA_PIPE` read-only for Authenticated Users on `\\.\pipe\OmenMon_FanData`, `SDDL_ADMIN_ONLY_PIPE` Admin-only on `\\.\pipe\OmenMon_GUI_IPC`), `PIPE_REJECT_REMOTE_CLIENTS`, `SECURITY_SQOS_PRESENT \| SECURITY_ANONYMOUS`, `MAX_PIPE_CLIENTS = 16`, deadlock-free overlapped pipes, automatic WMI COM & resume event multiplexer reconnect, UTF-16LE Task Scheduler XML launching sibling `omenmon-gui.exe --minimize`, global crash hook (`OmenMon-crash-*.log`, 10-file rotation, PII redaction), hidden top-level `WM_POWERBROADCAST` / `WM_ENDSESSION` + CLI `CTRL_SHUTDOWN_EVENT` graceful fan restore, hardened `OmenMon.manifest` (`PerMonitorV2`, `longPathAware`, `UTF-8`), `[profile.release] overflow-checks = true`, `quick-xml 0.41` / `serde_json 1.0.157` / `url 2.5.9` security upgrades, RustSec `cargo-audit` + `.cargo/audit.toml`, `mt.exe` embedded manifest gates, and SLSA Build Provenance attestations. |
| **Self-Healing Model DB & Auto-Calibration** | 69 confirmed HP models + 61 `KnownBoards` mappings (preserving wide-spaced boards in `AutoCalStore`), read-only `AutoDetector` with live preset reload, freeze-safe Auto-Calibration sweep (`< 100%` on all 23 `HasMaxFanFreeze` boards) with RAII program suspend/resume, Transcend 14 (`8E41`) safe BIOS startup, and `TNT2–TNT5` ghost sensors excluded from fan curves by default. |
| **Chainable CLI + JSON Scripting** | Modern subcommands and legacy C# v1.6.2 chainable `-Verb` syntax (`-Bios`, `-Fan`, `-Ec`, `-EcMon`, `-Prog`, `-Probe`, `-Diag`, `-Cal`, `-BatCare`, `-Task`, `-Run`, `-Gui`, `-Man`), global `--json`, serial redaction by default, `--password-stdin` / `OMENMON_BIOS_PASSWORD` for Battery Care, and exact exit codes (`0`–`4`). |

See [docs/MANUAL.md](docs/MANUAL.md) for the complete command & safety manual, [get-started.md](get-started.md) for the quick-start guide, [CHANGELOG.md](CHANGELOG.md) for full release notes, [docs/V2_STATUS.md](docs/V2_STATUS.md) for architecture and verification status, and [ARCHITECTURE.md](ARCHITECTURE.md) for design rationale.

## Interactive 2D Fan Curve Editor

Open the **Fan Curves** tab in `omenmon-gui.exe` to edit multi-point step curves visually without hand-editing XML:

- Click or drag setpoints directly on the 2D step-curve canvas, or start from **1-click curve templates** (`Quiet`, `Balanced`, `Performance`, or `Reset`).
- Each temperature threshold configures independent CPU and GPU fan levels, clamped automatically to the board's safe writable ceiling (`55` standard, or `54` across all 23 `HasMaxFanFreeze` boards).
- Configure base `FanMode`, `GpuPower`, and `Shared Temperature` (for shared heat-pipe designs), and import/export `<OmenMonFanProfile>` XML files via native Windows file dialogs.
- Curves save atomically to `<exe_dir>/OmenMon.xml` alongside all other settings and remain accessible from both the system tray menu and `omenmon prog`.

### Workspace Layout

| Crate | Purpose |
|-------|---------|
| `crates/omenmon-core` | Trait-abstracted HAL (`EcIo`, `BiosClient`, `WmiSysInfo`, `DisplayController`, `BatteryCareClient`, `TaskSchedulerBackend`, `UpdateTransport`), PawnIO/EC/WMI backends with COM & event auto-reconnect, Win32 SDDL security (`os/security.rs`), audited WinHTTP opt-in auto-updater (`os/updater.rs`) & CNG `BCrypt` SHA-256 (`os/sha256.rs`), `FanCurve`/`FanProgramRunner`, `EcDiffScanner`, `PowerPolicy`, `FanDataPipeServer`, XXE-safe `quick-xml 0.41` engine, and embedded `manual` parser (**221** unit tests + 3 live-hardware `#[ignore]`). |
| `crates/omenmon-cli` | Native `omenmon.exe` CLI (~2.34 MiB release) with modern + legacy chainable verbs, `--json`, `omenmon man`, and injectable HAL tests (**80** unit tests). |
| `crates/omenmon-gui` | Native `omenmon-gui.exe` Slint 1.18 software-rendered desktop GUI (~18.11 MiB release), Aurora `Theme`/`AuroraSlider`/Lucide vector icons, Settings **Updates & Internet Access** + Update Modal (Dialog 8), dedicated COM-MTA `HardwareActor`, SDDL-hardened `IpcServer`, `IoMon.ttf` tray icon rasterizer, and interactive `Help & Manual` tab (**65** unit tests: 55 `lib` + 10 `bin`). |
| `crates/omenmon-e2e` | 5-tier opaque-box E2E and adversarial verification suite (**212** tests across Tiers 1–5: feature contracts, boundaries, pairwise integration, multi-feature scenarios, fuzzing, IPC/pipe DoS resilience, updater/offline audits, and live CLI verification). |

### Building from Source & Verification

**Requirements:**
- **Rust stable toolchain** supporting **Rust edition 2024** (`rustup update stable`) with `clippy` component.
- **Windows 10/11 x64** with Visual Studio 2022+ C++ Build Tools (MSVC linker + Windows 10/11 SDK).
- **No GPU/OpenGL build or runtime dependencies** — Slint 1.18 compiles with `renderer-software` + `backend-winit` so the GUI runs purely on CPU without waking discrete GPUs.
- **Signed PawnIO module**: `Resources/LpcACPIEC.bin` present in the repo (and [PawnIO](https://pawnio.eu/) installed on the host for live EC access).

```powershell
# 1. Build CLI debug binary first (required so E2E ProcessRunner runs a fresh omenmon.exe)
cargo build --locked -p omenmon-cli

# 2. Lint with zero warnings
cargo clippy --workspace --all-targets --locked -- -D warnings

# 3. Run the full workspace test suite (578 passed, 0 failed, 3 live-hardware ignored)
cargo test --workspace --locked --no-fail-fast

# 4. Build optimized release binaries with embedded OmenMon.manifest (requireAdministrator)
cargo build --release --locked --workspace
# Outputs: target\release\omenmon.exe (~2.34 MiB) & target\release\omenmon-gui.exe (~18.11 MiB)
```

> **Launching CLI vs GUI:** Running `omenmon.exe` with no arguments wakes an existing `omenmon-gui.exe` via IPC or launches sibling `omenmon-gui.exe` (or prints `omenmon fan` status if `--json` is passed or the GUI binary is absent). Use `omenmon-gui.exe --minimize` (or `omenmon gui --minimize`) to launch directly to the system tray. Release builds embed `OmenMon.manifest` (`requireAdministrator`, `PerMonitorV2`, `longPathAware`, `UTF-8`); debug builds stay unprivileged for local development and testing.

## Differences from Upstream OmenMon

| Area | Upstream OmenMon (C#) | OmenMon-Reborn v2.0.0 (Rust) |
|------|-----------------------|-------------------------------|
| **Runtime & Safety** | .NET Framework 4.8 WinForms with static hardware coupling. | Pure native Rust x64 binaries with RAII teardown guards, `overflow-checks = true`, crash hook + rotating logs, and `WM_ENDSESSION` fan restore. |
| **Hardware Layout** | Hardcoded EC layout for 2023 models. | 69-model XXE-safe `OmenMon.xml` DB + 61 `KnownBoards` + read-only `AutoDetector` + freeze-safe `Auto-Calibration`. |
| **Fan Control & UI** | Basic WinForms tray dialog and raw XML curves. | Slint 1.18 software-rendered Aurora GUI (zero dGPU wake-up) with 60s sparklines, Linked/Independent CPU & GPU manual sliders, 2D Fan Curve Editor, 1-click curve templates, 6-row keyboard grid, `Reset to Safe Defaults`, and 23-board `HasMaxFanFreeze` ceiling (`54`). |
| **Updates & Privacy** | Manual download only; serials printed verbatim. | Strictly opt-in GitHub Releases auto-updater (`AutoUpdateEnabled=false` default, zero silent network calls, hard **Offline Mode** kill-switch, native WinHTTP TLS 1.2/1.3 + CNG SHA-256 verification + `MoveFileExW` atomic swap); baseboard serials and user paths redacted (`[REDACTED]`) by default across `probe`, `diag`, `bios baseboard`, and crash logs. |
| **Ghost Sensors** | TNT2–TNT5 could pin fans at 100%. | TNT2–TNT5 excluded from fan curves by default (`Use="false"`). |
| **Telemetry & IPC** | None / single-process only. | SDDL-hardened `\\.\pipe\OmenMon_FanData` JSON stream (Authenticated Users read-only, `MAX_PIPE_CLIENTS = 16`, `PIPE_REJECT_REMOTE_CLIENTS`) and Admin-only deadlock-free `\\.\pipe\OmenMon_GUI_IPC`. |
| **Documentation** | External web pages only. | Offline single-source `docs/MANUAL.md` accessible in both `omenmon man [topic]` and the in-app **Help & Manual** (`F1`) tab. |

---

<p align="center"><a href="https://omenmon.github.io/">Project Page &amp; Documentation</a> • <a href="https://omenmon.github.io/build">How to Build</a> • <a href="https://omenmon.github.io/build#history">Version History</a> • <a href="https://github.com/OmenMon/Localization">Translations</a> • <a href="https://github.com/OmenMon/OmenMon/releases/latest">Download ⭳</a></p>

![OmenMon graphical mode overview](https://omenmon.github.io/pic/gui-overview.png)

**OmenMon** is a lightweight application that interacts with the Embedded Controller (EC) and WMI BIOS routines of an _HP Omen_ laptop in order to access hardware settings, in particular to [query temperature sensors](https://omenmon.github.io/gui#temperature) and dynamically [adjust fan speeds](https://omenmon.github.io/gui#fan-control). It also helps you pick your favorite [keyboard backlight colors](https://omenmon.github.io/gui#keyboard) and put the [_Omen_ key](https://omenmon.github.io/config#key) to better use.

**OmenMon** endeavors to replace all the useful functionality of the _Omen Hub_ (a.k.a. _Omen Control Center_), the laptop manufacturer's application, without any of its numerous anti-features. It has zero telemetry, makes zero silent network connections by default (the optional GitHub Releases auto-updater is strictly opt-in and can be hard-blocked with the **Disconnect from Internet (Offline Mode)** kill-switch), and has no advertising, built-in store, or social-media integration. It does only what you expect it to do and nothing else.

**OmenMon** is designed to run with minimal resource overhead. It comes with a clear and compact [graphical interface](https://omenmon.github.io/gui), offering a great degree of [configurability](https://omenmon.github.io/config) while also featuring an extensive [command-line mode](https://omenmon.github.io/cli) where various BIOS and EC read and write operations can be performed manually. 

Most features are specific to _HP_ devices with a compatible BIOS interface exposed by the `ACPI\PNP0C14` driver but command-line [Embedded Controller operations](https://omenmon.github.io/cli#ec) should work on all laptops.

## License

**OmenMon** Copyright © 2023-2024 [Piotr Szczepański](https://piotr.szczepanski.name/)  
**OmenMon-Reborn** modifications Copyright © 2026 [seakyy](https://github.com/seakyy)

This application is _free software_: you can redistribute it and/or modify it under the terms of the [GNU General Public License Version 3](https://www.gnu.org/licenses/gpl-3.0.html#license-text) as published by the [Free Software Foundation](https://www.fsf.org/). The full text of the license is available as `LICENSE.md` in this repository or on the [Web page](https://omenmon.github.io/more#license).

**OmenMon** builds upon the work of several other projects. Please see the [acknowledgements](https://omenmon.github.io/more#acknowledgements) for details.

_This software is not affiliated with or endorsed by HP. Any brand names are used for informational purposes only._

## Related Projects

* [XML Translator](https://github.com/Initsnow/xmltranslator) by **[@Initsnow](https://github.com/Initsnow)** – for [translating OmenMon](https://github.com/OmenMon/Localization) into other languages
* [HP Omen Sequencer Keyboard Lights Control Utility](https://github.com/slysherz/lights-for-omen-sequencer) by **[@slysherz](https://github.com/slysherz/)**
