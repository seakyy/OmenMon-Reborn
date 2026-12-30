# OmenMon-Reborn

<p align="center">
  <a href="https://github.com/seakyy/OmenMon-Reborn/releases/latest"><img src="https://img.shields.io/github/v/release/seakyy/OmenMon-Reborn?color=brightgreen&label=Latest%20Release" alt="Latest release"></a>
  <a href="https://github.com/seakyy/OmenMon-Reborn/releases"><img src="https://img.shields.io/github/downloads/seakyy/OmenMon-Reborn/total?color=blue&label=Downloads" alt="Downloads"></a>
  <a href="https://github.com/seakyy/OmenMon-Reborn/stargazers"><img src="https://img.shields.io/github/stars/seakyy/OmenMon-Reborn?style=social" alt="Stars"></a>
  <a href="LICENSE.md"><img src="https://img.shields.io/badge/License-GPL--3.0--only%20%2F%20GPL--3.0--or--later-blue" alt="License GPL-3.0"></a>
  <a href="SECURITY.md"><img src="https://img.shields.io/badge/Security-SLSA%20%2B%20SBOM%20%2B%20SHA256-brightgreen" alt="Security Policy"></a>
</p>

<p align="center">
  <a href="https://github.com/seakyy/OmenMon-Reborn/releases/latest">Download v2.0.0</a> •
  <a href="get-started.md">Getting Started</a> •
  <a href="docs/MANUAL.md">Full Manual</a> •
  <a href="docs/ENTERPRISE_DEPLOYMENT.md">Enterprise Deployment</a> •
  <a href="docs/release-notes/v2.0.0.md">v2.0.0 Release Notes</a> •
  <a href="SECURITY.md">Security</a>
</p>

<p align="center">
  <a href="https://buymeacoffee.com/seakyy"><img src="https://img.shields.io/badge/Buy%20me%20a%20coffee-seakyy-FFDD00?style=for-the-badge&logo=buy-me-a-coffee&logoColor=black" alt="Buy Me a Coffee"></a>
</p>

> **OmenMon-Reborn v2.0.0 (Native Rust)** — an active pure-Rust rewrite and continuation by **[seakyy](https://github.com/seakyy)** for HP Omen and HP Victus laptops on Windows 10/11 x64.  
>
> Built on Rust edition 2024 (`omenmon-gui.exe` 19.12 MiB / `20,043,776` bytes + `omenmon.exe` 2.63 MiB / `2,753,024` bytes) with **zero `.NET Framework` dependency**, **zero telemetry**, **zero silent network calls on fresh install** (opt-in WinHTTP auto-updater + hard Offline Mode kill-switch), **Slint 1.18 software-only rendering** (zero OpenGL / discrete GPU wake-ups), a **69-model XML database**, read-only **Heuristic Auto-Detector**, enterprise **WiX v4 MSI** & **Portable ZIP** packaging, CycloneDX SBOM & SLSA provenance, Win32 SDDL security boundaries, and **625 passing automated tests** (0 failed, 3 live-hardware ignored).

**OmenMon-Reborn** replaces bulky OEM suites (OMEN Gaming Hub) with direct HP WMI BIOS (`hpqBIntM`) and Microsoft-signed [PawnIO](https://pawnio.eu/) Embedded Controller (EC) control — giving you temperature monitoring, custom 2D fan curves, CPU power limits (PL1/PL4), GPU MUX switching, HP Battery Care, 4-zone RGB keyboard lighting, and full CLI automation without bloat, ads, or background telemetry.

---

## Quick Start

### Prerequisite (For Embedded Controller / Fan Tachometer Access)
Install the Microsoft-signed **[PawnIO](https://pawnio.eu/)** kernel driver (`PawnIO.sys` + `PawnIOLib.dll`). OmenMon-Reborn embeds the official namazso-signed `LpcACPIEC.bin` module directly at compile time and replaces WinRing0 completely.

### Option 1: Windows MSI Installer (Recommended for Desktop & Enterprise)
1. Download `OmenMon-v2.0.0-x64.msi` from the [Latest Release](https://github.com/seakyy/OmenMon-Reborn/releases/latest) and verify its digest against `SHA256SUMS.txt` (see [SECURITY.md](SECURITY.md)).
2. Double-click the MSI (or deploy silently for enterprise fleets):
   ```powershell
   msiexec /i OmenMon-v2.0.0-x64.msi /qn
   ```
3. Installs to `C:\Program Files\OmenMon\`, adds `omenmon.exe` to Machine `PATH` (optional `CliPathFeature`), stores writable configuration in `%PROGRAMDATA%\OmenMon\OmenMon.xml`, and includes a clean uninstaller that removes Task Scheduler tasks and WMI subscriptions.

### Option 2: Portable ZIP Bundle
1. Download `OmenMon-v2.0.0-Release.zip` from the [Latest Release](https://github.com/seakyy/OmenMon-Reborn/releases/latest) and verify it against `SHA256SUMS.txt`.
2. Extract to a writable folder and launch `omenmon-gui.exe` (prompts for UAC via `requireAdministrator`) or run `omenmon.exe` from PowerShell.
3. Configuration saves side-by-side in `<exe_dir>\OmenMon.xml`.

> **Enterprise & `winget`:** Silent MSI flags, Intune/GPO deployment, `%PROGRAMDATA%\OmenMon\OmenMon.xml` / `OMENMON_CONFIG` baselines, air-gapped Offline Mode, and `winget` manifests (`packaging/winget/`) are documented in [docs/ENTERPRISE_DEPLOYMENT.md](docs/ENTERPRISE_DEPLOYMENT.md).

---

## What's New in Reborn v2.0.0

| Feature | Highlights |
| :--- | :--- |
| **Pure Native Rust x64 Workspace** | 4-crate Cargo workspace (Rust edition 2024: `omenmon-core`, `omenmon-cli`, `omenmon-gui`, `omenmon-e2e`) producing `omenmon-gui.exe` (19.12 MiB) and `omenmon.exe` (2.63 MiB) with `[profile.release] overflow-checks = true`, **625 passing automated tests**, and zero `.NET` dependency. |
| **Aurora Desktop GUI (Slint 1.18 Software Renderer)** | CPU software-only rendering (`renderer-software` + `backend-winit`, zero OpenGL/dGPU wake-up; `SLINT_DESTROY_WINDOW_ON_HIDE=1` + `EmptyWorkingSet` RAM trim on tray hide), keyboard- and drag-accessible `AuroraSlider` controls, Lucide vector icons, `IoMon.ttf` tabular figures, 60-second 1-Hz sparklines, `XFCD` countdown & BIOS Adapter/Throttling badges, Linked/Independent CPU & GPU manual fan sliders, Interactive 2D Fan Curve Editor with 1-click templates, 6-row vector 4-zone RGB keyboard grid, `AdvancedMode`-gated EC Register Inspector, and dynamic `IoMon.ttf` system tray temperature badge. |
| **Enterprise & Scriptable CLI (`asInvoker`)** | `omenmon.exe` uses `asInvoker` so `--help`, `man`, `config`, `completions`, and piping never force UAC (hardware writes report clean exit codes `0`–`4` when unprivileged). Supports modern subcommands (`bios`, `fan`, `ec`, `ecmon`, `prog`, `probe`, `diag`, `cal`, `batcare`, `task`, `run`, `gui`, `man`, plus new `update check\|install`, `config path\|get\|set\|reset`, `display refresh\|off\|reload-color`, `completions <powershell\|bash\|zsh>`), `--no-color`/`NO_COLOR`, `--json`, and full legacy C# v1.6.2 chainable `-Verb` syntax. |
| **Offline `man`-Style Manual** | Canonical [`docs/MANUAL.md`](docs/MANUAL.md) compiled directly into both binaries — browse 18 categorized topics offline via `omenmon man [topic]` (`--list`, `--search`, `--all`, `--json`) or press `F1` in the GUI **Help & Manual** tab. |
| **Opt-In Auto-Updater & Hard Offline Mode** | Strictly opt-in GitHub Releases updater (`<AutoUpdateEnabled>false</AutoUpdateEnabled>` default) using Windows native WinHTTP (OS TLS 1.2/1.3, strict GitHub HTTPS allowlist), CNG `BCrypt` constant-time SHA-256 + `WinVerifyTrust` Authenticode downgrade protection, TOCTOU-safe unique owner+SYSTEM staging dir, and `MoveFileExW` atomic swap (zero `.bat`/PowerShell scripts). Master **Offline Mode** (`<NetworkOfflineMode>true</NetworkOfflineMode>` or `omenmon config set offline-mode true`) blocks all outbound access before `WinHttpOpen`. |
| **Hardware Safety & 69-Model Database** | 69 confirmed HP models + 61 `KnownBoards`, read-only `AutoDetector`, freeze-safe Auto-Calibration (`< 100%` sweep), internal level-54 ceiling across all 23 `HasMaxFanFreeze` boards, Transcend 14 (`8E41`) safe BIOS startup, `SetGpuPower` unsupported latch, `TNT2–TNT5` ghost sensors excluded by default, and coordinated `BatteryGlitchGuard`, `AcFlickerGuard`, `ThermalPanicGuard`, and `DisplayOffKeepAwakeGuard`. |
| **Enterprise Security & Supply Chain** | Win32 SDDL DACLs on Named Pipes (`FILE_FLAG_FIRST_PIPE_INSTANCE`, `PIPE_REJECT_REMOTE_CLIENTS`) and Mutexes, `LoadLibraryExW` + Authenticode verification against elevated `PawnIOLib.dll` planting, embedded-only `LpcACPIEC.bin`, PII-redacting crash logs & default serial redaction, `cargo-audit` + `cargo-deny`, CycloneDX SBOM (`OmenMon-<tag>-sbom.cdx.json`), and GitHub SLSA Build Provenance attestations. |

---

## Documentation Map

- **[Getting Started Guide](get-started.md)** — Installation, CLI & GUI walkthrough, OMEN key setup, safety guards, and FAQ.
- **[Complete Reference Manual](docs/MANUAL.md)** — Canonical 18-topic reference embedded inside `omenmon man` and GUI `F1`.
- **[Enterprise Deployment Guide](docs/ENTERPRISE_DEPLOYMENT.md)** — Silent MSI, Intune/GPO, managed `%PROGRAMDATA%` config, air-gapped Offline Mode, fleet PawnIO, CLI automation, code signing, and clean uninstallation.
- **[v2.0.0 Release Notes](docs/release-notes/v2.0.0.md)** — Highlights, migration from C# v1.6.2 / v1.4.x, breaking changes, and checksum/SBOM verification.
- **[Security Policy](SECURITY.md)** — Supported versions, private disclosure, security architecture, and artifact verification.
- **[Architecture Notes](ARCHITECTURE.md)** — 4-crate workspace, HAL trait boundaries, safety invariants, and concurrency model.
- **[Changelog](CHANGELOG.md)** — Detailed engineering changelog across releases.
- **[Third-Party Notices](THIRD_PARTY_NOTICES.md)** — Complete 353-crate Windows x64 inventory, Slint/Lucide/IoMon/PawnIO attributions, and license texts.

---

## Workspace Layout

| Crate | License | Purpose |
| :--- | :--- | :--- |
| `crates/omenmon-core` | `GPL-3.0-or-later` | Trait-abstracted HAL (`EcIo`, `BiosClient`, `WmiSysInfo`, `DisplayController`, `BatteryCareClient`, `TaskSchedulerBackend`, `UpdateTransport`), PawnIO/EC/WMI backends, SDDL security (`os/security.rs`), audited WinHTTP updater (`os/updater.rs`) & CNG SHA-256 (`os/sha256.rs`), XXE-safe `OmenMon.xml` engine & enterprise config resolution, `FanCurve`/`FanProgramRunner`, `EcDiffScanner`, `PowerPolicy`, `FanDataPipeServer`, and embedded `manual` parser. |
| `crates/omenmon-cli` | `GPL-3.0-or-later` | Native `omenmon.exe` CLI (2.63 MiB release, `asInvoker` manifest) with modern + legacy chainable verbs, `update`/`config`/`display`/`completions`, `--json`, `--no-color`, and `omenmon man`. |
| `crates/omenmon-gui` | `GPL-3.0-only` | Native `omenmon-gui.exe` Slint 1.18 software-rendered Aurora GUI (19.12 MiB release, `requireAdministrator` manifest), dedicated COM-MTA `HardwareActor`, Admin-only `IpcServer`, `IoMon.ttf` dynamic tray badge, and interactive `Help & Manual` (`F1`) tab. |
| `crates/omenmon-e2e` | `GPL-3.0-or-later` | 5-tier opaque-box and adversarial verification suite covering feature contracts, boundaries, pairwise integration, multi-feature scenarios, fuzzing, IPC/pipe DoS resilience, updater/offline audits, and CLI verification. |

---

## Building from Source

**Requirements:**
- **Rust stable toolchain** supporting **Rust edition 2024** (`rustup update stable`) with `rustfmt` and `clippy`.
- **Windows 10/11 x64** with Visual Studio 2022+ C++ Build Tools (MSVC linker + Windows 10/11 SDK).
- **No GPU/OpenGL SDKs required** — Slint 1.18 compiles purely with `renderer-software` + `backend-winit`.
- **Signed PawnIO module:** `Resources/LpcACPIEC.bin` present in the repository (and [PawnIO](https://pawnio.eu/) installed on the host for live EC access).

```powershell
# 1. Build CLI debug binary first (required so omenmon-e2e runs a fresh omenmon.exe)
cargo build --locked -p omenmon-cli

# 2. Check formatting & lint with zero warnings
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings

# 3. Run the full workspace test suite (625 passed, 0 failed, 3 live-hardware ignored)
cargo test --workspace --locked --no-fail-fast

# 4. Build optimized release binaries
cargo build --release --locked --workspace
# Outputs: target\release\omenmon.exe (2.63 MiB / 2,753,024 B) & target\release\omenmon-gui.exe (19.12 MiB / 20,043,776 B)
```

> **Launching CLI vs GUI:** Running bare `omenmon.exe` with no arguments wakes an existing `omenmon-gui.exe` via IPC or launches sibling `omenmon-gui.exe` (or prints `omenmon fan` status if `--json` is passed or the GUI binary is absent). Use `omenmon-gui.exe --minimize` (or `omenmon gui --minimize`) to start directly in the system tray. Release builds embed `OmenMon.manifest` (`requireAdministrator`) in `omenmon-gui.exe` and `OmenMon-cli.manifest` (`asInvoker`) in `omenmon.exe`.

---

## Differences from Legacy Upstream OmenMon (C#)

| Area | Upstream OmenMon (C# / .NET) | OmenMon-Reborn v2.0.0 (Native Rust) |
| :--- | :--- | :--- |
| **Runtime & Distribution** | .NET Framework 4.8 WinForms; portable EXE only. | Pure native Rust x64 (`omenmon-gui.exe` + `omenmon.exe`), WiX v4 MSI installer with clean uninstaller, Portable ZIP, `winget` manifests, CycloneDX SBOM, and SLSA attestations. |
| **Hardware Layout** | Hardcoded 2023 EC layout. | 69-model XXE-safe `OmenMon.xml` DB + 61 `KnownBoards` + read-only `AutoDetector` + freeze-safe `Auto-Calibration`. |
| **UI & GPU Efficiency** | Basic WinForms tray dialog. | Slint 1.18 CPU software-rendered Aurora GUI (zero OpenGL / dGPU wake-ups), 60s sparklines, Linked/Independent fan sliders, 2D Fan Curve Editor, 6-row keyboard grid, and keyboard-accessible controls. |
| **Privilege & Enterprise Config** | Forced UAC on all CLI calls; single portable XML only. | `asInvoker` CLI + `requireAdministrator` GUI; managed config hierarchy (`--config` / `OMENMON_CONFIG` -> portable -> `%PROGRAMDATA%\OmenMon\OmenMon.xml` -> `%APPDATA%\OmenMon\OmenMon.xml`). |
| **Security & Privacy** | WinRing0 (upstream) / serials printed verbatim; hidden-PowerShell `<KeyCustomAction>` default. | Microsoft-signed PawnIO + embedded-only `LpcACPIEC.bin` + Authenticode-verified sidecar DLL defense; SDDL DACLs on pipes/mutexes; opt-in WinHTTP updater + hard Offline Mode; default serial & crash-log PII redaction; legacy PowerShell `<KeyCustomAction>` default removed. |
| **Documentation** | External website only. | Offline single-source `docs/MANUAL.md` built into `omenmon man [topic]` and the GUI **Help & Manual** (`F1`) tab. |

---

## License & Legal Notices

**OmenMon** Copyright © 2023–2024 Piotr Szczepański  
**OmenMon-Reborn** modifications Copyright © 2026 [seakyy](https://github.com/seakyy) and contributors

- **`omenmon-gui` (`omenmon-gui.exe`) and combined release distributions (`MSI`, `ZIP`)** are licensed under the **GNU General Public License Version 3 only (`GPL-3.0-only`)**, aligned with Slint 1.18.1.
- **`omenmon-core` and `omenmon-cli` (`omenmon.exe`)** are licensed under the **GNU General Public License Version 3 or later (`GPL-3.0-or-later`)**.

The full text of the GNU General Public License Version 3 is available in [`LICENSE.md`](LICENSE.md). Third-party attributions, license preservation notices, font provenance (`IoMon.ttf`), Lucide (`ISC`), Slint (`GPL-3.0-only`), and GPL-3.0 §6 corresponding-source references for `Resources/LpcACPIEC.bin` are documented in [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).

_This software is provided WITHOUT ANY WARRANTY. It is not affiliated with or endorsed by HP Inc. All trademarks and product names are used for informational purposes only._
