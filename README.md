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
> **OmenMon-Reborn v2.0.0** is a pure-Rust Windows x64 rewrite (`omenmon.exe` + `omenmon-gui.exe`) with zero `.NET Framework` dependency, zero outbound telemetry, a 69-model XML database, read-only **Heuristic Auto-Detector**, enterprise security & lifecycle hardening, a simplified Aurora Slint desktop GUI, and an embedded Linux `man`-style reference manual.

## What's New in Reborn v2.0.0?

| Feature | Description |
|---------|-------------|
| **Pure Native Rust Workspace** | 4-crate Cargo workspace (`omenmon-core`, `omenmon-cli`, `omenmon-gui`, `omenmon-e2e`) producing native Windows x64 binaries with embedded `LpcACPIEC.bin`, `IoMon.ttf`, icons, `OmenMon.xml`, and `docs/MANUAL.md` fallbacks. |
| **Simplified Aurora Desktop GUI** | Slint dark UI (`omenmon-gui.exe`) with a grouped `CONTROL` / `SYSTEM` sidebar, `Advanced Mode` gate for the 16×16 EC Register Inspector, plain-language labels, global dismissible warning banner, 1-click fan curve templates (`Quiet` / `Balanced` / `Performance` / `Reset`), `Reset to Safe Defaults` (preserving all 69 models), and dynamic `IoMon.ttf` tray icon. |
| **Single-Source Linux `man`-Style Docs** | Canonical `docs/MANUAL.md` compiled directly into both binaries — browse 18 categorized topics offline via `omenmon man [topic]` (`--list`, `--search`, `--all`, `--json`) or the in-app **Help & Manual** tab (`F1`) with live search and 1-click copyable examples. |
| **Enterprise Security & Lifecycle Hardening** | Named-pipe hardening (`PIPE_REJECT_REMOTE_CLIENTS`, `SECURITY_SQOS_PRESENT \| SECURITY_ANONYMOUS`, `MAX_PIPE_CLIENTS = 16`, lock-free overlapped writes, deadlock-free `IpcServer`), global crash hook (`OmenMon-crash-*.log`, 10-file rotation, PII path redaction), rotating GUI file log, hidden top-level `WM_POWERBROADCAST` / `WM_QUERYENDSESSION` / `WM_ENDSESSION` + CLI `CTRL_SHUTDOWN_EVENT` graceful fan restoration, hardened `OmenMon.manifest` (`PerMonitorV2`, `longPathAware`, `UTF-8`), `[profile.release] overflow-checks = true`, volatile registry `RebootOnceLock`, trusted DLL/binary path resolution, and strict zero-panic UTF-8 / `SAFEARRAY` / COM MTA hygiene. |
| **Self-Healing Model DB & Auto-Calibration** | 69 confirmed HP models + 61 `KnownBoards` mappings, read-only `AutoDetector` for unknown laptops, freeze-safe Auto-Calibration sweep (`< 100%` on all 23 `HasMaxFanFreeze` boards), self-healing `OmenMon-AutoCal.xml`, and `TNT2–TNT5` ghost sensors excluded from fan curves by default. |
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
| `crates/omenmon-core` | Trait-abstracted HAL (`EcIo`, `BiosClient`, `WmiSysInfo`, `DisplayController`, `BatteryCareClient`, `TaskSchedulerBackend`), PawnIO/EC/WMI backends, `FanCurve`/`FanProgramRunner`, `EcDiffScanner`, `PowerPolicy`, `FanDataPipeServer`, XXE-safe XML engine, and embedded `manual` parser. |
| `crates/omenmon-cli` | Native `omenmon.exe` CLI with modern + legacy chainable verbs, `--json`, `omenmon man`, and injectable HAL tests. |
| `crates/omenmon-gui` | Native `omenmon-gui.exe` Slint desktop GUI, dedicated COM-MTA `HardwareActor`, hardened `IpcServer`, `IoMon.ttf` tray icon rasterizer, and interactive `Help & Manual` tab. |
| `crates/omenmon-e2e` | 5-tier opaque-box E2E and adversarial verification suite (feature contracts, boundaries, pairwise integration, multi-feature scenarios, fuzzing, IPC/pipe DoS resilience, and live CLI verification). |

## Differences from Upstream OmenMon

| Area | Upstream OmenMon (C#) | OmenMon-Reborn v2.0.0 (Rust) |
|------|-----------------------|-------------------------------|
| **Runtime & Safety** | .NET Framework 4.8 WinForms with static hardware coupling. | Pure native Rust x64 binaries with RAII teardown guards, `overflow-checks = true`, crash hook + rotating logs, and `WM_ENDSESSION` fan restore. |
| **Hardware Layout** | Hardcoded EC layout for 2023 models. | 69-model XXE-safe `OmenMon.xml` DB + 61 `KnownBoards` + read-only `AutoDetector` + freeze-safe `Auto-Calibration`. |
| **Fan Control & UI** | Basic WinForms tray dialog and raw XML curves. | Simplified Aurora Slint GUI with 2D Fan Curve Editor, 1-click curve templates, `Reset to Safe Defaults`, and 23-board `HasMaxFanFreeze` ceiling (`54`). |
| **Ghost Sensors & Privacy** | TNT2–TNT5 could pin fans at 100%; serials printed verbatim. | TNT2–TNT5 excluded from fan curves by default; baseboard serials and user paths redacted (`[REDACTED]`) by default across `probe`, `diag`, `bios baseboard`, and crash logs. |
| **Telemetry & IPC** | None / single-process only. | Hardened `\\.\pipe\OmenMon_FanData` JSON stream (`MAX_PIPE_CLIENTS = 16`, `PIPE_REJECT_REMOTE_CLIENTS`) and deadlock-free `\\.\pipe\OmenMon_GUI_IPC`. |
| **Documentation** | External web pages only. | Offline single-source `docs/MANUAL.md` accessible in both `omenmon man [topic]` and the in-app **Help & Manual** (`F1`) tab. |

---

<p align="center"><a href="https://omenmon.github.io/">Project Page &amp; Documentation</a> • <a href="https://omenmon.github.io/build">How to Build</a> • <a href="https://omenmon.github.io/build#history">Version History</a> • <a href="https://github.com/OmenMon/Localization">Translations</a> • <a href="https://github.com/OmenMon/OmenMon/releases/latest">Download ⭳</a></p>

![OmenMon graphical mode overview](https://omenmon.github.io/pic/gui-overview.png)

**OmenMon** is a lightweight application that interacts with the Embedded Controller (EC) and WMI BIOS routines of an _HP Omen_ laptop in order to access hardware settings, in particular to [query temperature sensors](https://omenmon.github.io/gui#temperature) and dynamically [adjust fan speeds](https://omenmon.github.io/gui#fan-control). It also helps you pick your favorite [keyboard backlight colors](https://omenmon.github.io/gui#keyboard) and put the [_Omen_ key](https://omenmon.github.io/config#key) to better use.

**OmenMon** endeavors to replace all the useful functionality of the _Omen Hub_ (a.k.a. _Omen Control Center_), the laptop manufacturer's application, without any of its numerous anti-features. It does not connect to the network at all, does not have advertising, built-in store, social-media integration and whatnot. It does only what you expect it to do and nothing else.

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
