# OmenMon Reborn (Rust v2.0.0) — Getting Started Guide

Welcome to **OmenMon Reborn v2.0.0**, a complete native Rust rewrite of the HP Omen & Victus hardware monitoring and fan control suite.

OmenMon Reborn provides fine-grained control over HP cooling profiles, custom fan curves, CPU power limits (PL1/PL4), GPU MUX switching, HP Battery Care / Adaptive Battery Extender, 4-zone RGB keyboard lighting, Windows Task Scheduler & OMEN Key automation, Embedded Controller (EC) direct register monitoring, and an opt-in SHA-256 verified auto-updater with a hard Offline Mode kill-switch—with native performance, zero telemetry, and production hardware safety guards.

---

## Table of Contents
1. [Key Features & Highlights](#key-features--highlights)
2. [Installation & Requirements](#installation--requirements)
3. [CLI Reference (`omenmon.exe`)](#cli-reference-omenmonexe)
   - [Launching the GUI / Status (`omenmon`)](#1-launching-the-gui--basic-status)
   - [BIOS Configuration (`bios`)](#2-bios-configuration-bios)
   - [Fan Control (`fan`) & Fan Programs (`prog`)](#3-fan-control-fan--fan-programs-prog)
   - [Embedded Controller Registers (`ec`, `ecmon`, `cal`)](#4-embedded-controller-registers-ec-ecmon-cal)
   - [Battery Care (`batcare`), Display (`display`), Tasks (`task`) & Headless Triggers (`run`)](#5-battery-care-batcare-display-display-tasks-task--headless-triggers-run)
   - [Configuration (`config`), Auto-Updater (`update`) & Shell Completions (`completions`)](#6-configuration-config-auto-updater-update--shell-completions-completions)
   - [Hardware Probing & Diagnostics (`probe` & `diag`)](#7-hardware-probing--diagnostics-probe--diag)
   - [Controlling the GUI from CLI (`gui`)](#8-controlling-the-gui-from-cli-gui)
   - [Offline Reference Manual (`man`)](#9-offline-reference-manual-man)
   - [JSON Scripting Mode (`--json`), `--no-color` & Exit Codes](#10-json-scripting-mode---json---no-color--exit-codes)
4. [GUI & System Tray Reference (`omenmon-gui.exe`)](#gui--system-tray-reference-omenmon-guiexe)
   - [Dashboard View](#dashboard-view)
   - [Interactive 2D Fan Curve Editor](#interactive-2d-fan-curve-editor)
   - [Power Limits, GPU MUX, Display & Battery Care](#power-limits-gpu-mux-display--battery-care)
   - [4-Zone RGB Keyboard Lighting](#4-zone-rgb-keyboard-lighting)
   - [EC Register Inspector (Advanced Mode)](#ec-register-inspector-advanced-mode)
   - [Settings, Updates & Internet Access, OMEN Key & Safety Guards](#settings-updates--internet-access-omen-key--safety-guards)
   - [Help & Reference Manual (`F1`)](#help--reference-manual-f1)
5. [Binding the Physical OMEN Diamond Key](#binding-the-physical-omen-diamond-key)
6. [Safety Guards Explained](#safety-guards-explained)
7. [Troubleshooting & FAQ](#troubleshooting--faq)

---

## Key Features & Highlights

- **Pure Native Rust (Edition 2024)**: Compiled natively to Windows x64 (`omenmon.exe` 2.63 MiB / `2,753,024` bytes and `omenmon-gui.exe` 19.12 MiB / `20,043,776` bytes) with `[profile.release] overflow-checks = true`, thin LTO, zero `.NET Framework` runtime dependency, zero telemetry & zero silent network calls on fresh install, `quick-xml 0.41` / `serde_json 1.0.157` / `url 2.5.9` security upgrades, WiX v4 MSI + Portable ZIP packaging, CycloneDX SBOM / SLSA provenance, and **625 passing automated tests** (0 failed, 3 live-hardware ignored).
- **Opt-In Auto-Updater & Hard Offline Mode Kill-Switch**: Strictly opt-in GitHub Releases updater (`<AutoUpdateEnabled>false</AutoUpdateEnabled>` by default — zero silent background requests on fresh install) with configurable frequency (`Every Startup` / `Daily (24h)` / `Weekly (7d)`), optional pre-releases, `Skip This Version`, CLI support (`omenmon update check|install`), and a hard **Disconnect from Internet (Offline Mode)** kill-switch (`<NetworkOfflineMode>` / `omenmon config set offline-mode true`) in Settings and the System Tray that blocks all outbound WinHTTP calls before `WinHttpOpen` is ever called. Uses zero external network crates — only Windows native WinHTTP (TLS 1.2/1.3, strict GitHub HTTPS host/redirect allowlist, zero identifying headers), CNG `BCrypt` constant-time SHA-256 + `WinVerifyTrust` Authenticode downgrade protection, TOCTOU-safe unique owner+SYSTEM staging directory, and pure-Win32 `MoveFileExW` atomic binary swap (zero `.bat`/PowerShell scripts) preserving `OmenMon.xml`, `OmenMon-AutoCal.xml`, and custom fan profiles.
- **Dual Interface, Slint 1.18 Software Renderer & Offline `man` Pages**:
  - Full-featured **Command-Line Interface** (`omenmon.exe`, `asInvoker` manifest) supporting both modern subcommands (`bios`, `fan`, `ec`, `ecmon`, `prog`, `probe`, `diag`, `cal`, `batcare`, `task`, `run`, `gui`, `man`, `update`, `config`, `display`, `completions`) and legacy chainable `-Verb` syntax, plus `--json`, `--no-color`/`NO_COLOR`, and C# v1.6.2 exit codes (`0`–`4`).
  - Aurora dark **Graphical User Interface** (`omenmon-gui.exe`, `requireAdministrator` manifest) built on **Slint 1.18 software-only rendering** (`renderer-software` + `backend-winit` — zero OpenGL/Direct3D context, so opening the GUI never wakes a sleeping discrete GPU), with centralized Aurora `Theme`, custom `AuroraSlider`, Lucide stroke vector icons, `IoMon.ttf` figures, 60-second 1-Hz sparklines, `XFCD` countdown & BIOS Adapter/Throttling strip, Linked/Independent CPU & GPU manual fan sliders, 6-row vector 4-zone keyboard grid, live `UpdateMonitorIntervalMs` (`100–5000 ms`, default `250 ms`), grouped `CONTROL`/`SYSTEM` sidebar (`Advanced Mode` gate for EC Inspector & collapsed Experimental `AnimTable 0x07`), `SLINT_DESTROY_WINDOW_ON_HIDE=1` + `EmptyWorkingSet` RAM trim on tray hide, Win32 DWM dark titlebar, dedicated COM-MTA `HardwareActor`, 3-digit `>= 100 °C` dynamic `IoMon.ttf` tray badge, and built-in **Help & Manual** (`F1`) tab backed by `docs/MANUAL.md`.
- **Win32 SDDL-Hardened Named-Pipe IPC & Telemetry**:
  - CLI commands communicate with the running GUI over `\\.\pipe\OmenMon_GUI_IPC` protected by `SDDL_ADMIN_ONLY_PIPE` (strictly Administrators & SYSTEM when elevated), `PIPE_REJECT_REMOTE_CLIENTS`, `SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS`, bounded overlapped I/O (zero `FlushFileBuffers` deadlock), and sanitized single-line `ERR:` replies.
  - External monitor tools (DeltaT, HWiNFO, scripts) can read live fan RPMs over `\\.\pipe\OmenMon_FanData` (`{"cpu":<rpm>,"gpu":<rpm>}\n`, `SDDL_FAN_DATA_PIPE` granting Authenticated Users read-only `GENERIC_READ`, capped at `MAX_PIPE_CLIENTS = 16` with lock-free overlapped broadcast) without contending on the `Global\Access_EC` mutex (`SDDL_EC_MUTEX`).
- **Enterprise Reliability & Lifecycle Safety**:
  - Global panic hook writes PII-safe, timestamped `OmenMon-crash-YYYYMMDD-HHMMSS.log` (10-file rotation) and attempts emergency fan restoration; release GUI logs rotate automatically at `%LOCALAPPDATA%\OmenMon\logs\omenmon-gui.log`.
  - Hidden top-level `WM_POWERBROADCAST` / `WM_QUERYENDSESSION` / `WM_ENDSESSION` listener in GUI and `CTRL_LOGOFF_EVENT` / `CTRL_SHUTDOWN_EVENT` handler in CLI guarantee graceful fan restoration (`release_manual_fan_control()`) on sleep, logoff, and reboot; WMI BIOS transport and `WmiEventMultiplexer` automatically reconnect after transient COM errors or system resume.
  - Hardened `OmenMon.manifest` declares `assemblyIdentity` `2.0.0.0`, `PerMonitorV2` (`true/pm`), `longPathAware`, and `UTF-8` active code page; trusted DLL/exe resolution prevents untrusted `PATH` hijacking; Task Scheduler uses UTF-16LE XML and launches sibling `omenmon-gui.exe --minimize` cleanly at logon without flashing a console window.
- **PawnIO Kernel Integration**: Low-level port I/O (`0x62`/`0x66`) via the Microsoft-signed PawnIO kernel driver and embedded `LpcACPIEC.bin` module, with torn-read protection, `Global\Access_EC` synchronization, and graduated ACPI backoff loops.
- **Hardware Safety Guards**: Built-in `HasMaxFanFreeze` 23-board ceiling (`54` max writable level), `8E41` Transcend 14 freeze-call skips, `TNT2–TNT5` sensor exclusion by default, `BatteryGlitchGuard`, `AcFlickerGuard`, `ThermalPanicGuard`, `DisplayOffKeepAwakeGuard`, and 15-second wake-from-sleep EC grace window.
- **69 Confirmed HP Models + 61 KnownBoards**: Automatic detection across HP OMEN 15/16/17, OMEN MAX 16, Transcend 14/16, and Victus 15/16 laptops, backed by read-only `AutoDetector` and freeze-safe `Auto-Calibration`.

---

## Installation & Requirements

### System Requirements
- **Operating System**: Windows 10 (64-bit) or Windows 11 (build 1809+).
- **Supported Hardware**: HP Omen & Victus gaming laptops.
- **Kernel Driver (Required for EC Access)**: Install the Microsoft-signed **[PawnIO](https://pawnio.eu/)** MSI installer (`PawnIO.sys` + `PawnIOLib.dll`).
- **Administrator Privileges & Split UAC Manifests**:
  - **`omenmon-gui.exe` (release)** embeds `OmenMon.manifest` with `requireAdministrator`, so Windows automatically prompts for UAC elevation at launch.
  - **`omenmon.exe` (release)** embeds `OmenMon-cli.manifest` with `asInvoker`, so non-hardware commands (`--help`, `--version`, `man`, `config`, `completions`, piping) execute without forcing UAC prompts. Hardware commands (`bios`, `fan`, `ec`, `ecmon`, `cal`, `batcare`, `task`) require an elevated Administrator terminal and return clean exit codes when unprivileged.
  - **Development / debug builds** stay unprivileged so `cargo test` and read-only inspection can run in dev/CI environments.

### Choosing MSI Installer vs Portable ZIP
- **Windows MSI Installer (`OmenMon-v2.0.0-x64.msi`, recommended):** Installs cleanly to `C:\Program Files\OmenMon\`, adds `omenmon.exe` to Machine `PATH` (optional `CliPathFeature`), creates a Start Menu shortcut, stores writable runtime configuration in `%PROGRAMDATA%\OmenMon\OmenMon.xml`, and includes an elevated uninstaller that cleans up Task Scheduler tasks and WMI subscriptions. See [docs/ENTERPRISE_DEPLOYMENT.md](docs/ENTERPRISE_DEPLOYMENT.md) for silent `msiexec /qn`, Intune, GPO, and `winget` deployment.
- **Portable ZIP (`OmenMon-v2.0.0-Release.zip`):** Extract to any writable folder and run directly; configuration saves side-by-side in `<exe_dir>\OmenMon.xml`.

### Binary & Configuration Layout
- `omenmon.exe` (2.63 MiB / `2,753,024` bytes release, `asInvoker`) — Command-line interface. Invoking bare `omenmon` with no arguments wakes an already-running GUI window via named-pipe IPC or launches sibling `omenmon-gui.exe` (falling back to printing `omenmon fan` status if `--json` is passed or `omenmon-gui.exe` is absent).
- `omenmon-gui.exe` (19.12 MiB / `20,043,776` bytes release, `requireAdministrator`) — Slint 1.18 software-rendered desktop GUI and System Tray application (`--minimize` / `-m` starts hidden in tray; `--toggle` / `-t` toggles window visibility).
- `OmenMon.xml` — Resolved in deterministic order: `--config <path>` / `OMENMON_CONFIG` -> writable portable `<exe_dir>\OmenMon.xml` -> `%PROGRAMDATA%\OmenMon\OmenMon.xml` (for `Program Files` MSI installs) -> `%APPDATA%\OmenMon\OmenMon.xml`. Run `omenmon config path` to check the active path.
- `LpcACPIEC.bin` *(embedded-only)* — Official namazso-signed PawnIO ACPI EC module compiled directly into both binaries via `include_bytes!`. No sidecar `LpcACPIEC.bin` file is loaded from disk at runtime; `PawnIOLib.dll` is resolved strictly in trust order (`HKLM -> Program Files -> Authenticode-verified sidecar`).
- `OmenMon-AutoCal.xml` *(generated automatically if you run Auto-Calibration)* — Persisted tachometer offset sidecar with self-healing mismatch detection.

### Building from Source (Optional)
- **Prerequisites**: Rust stable toolchain (**Rust edition 2024**), Visual Studio 2022+ C++ Build Tools (MSVC x64 + Windows 10/11 SDK), and `Resources/LpcACPIEC.bin` present in the repo. No OpenGL or GPU SDKs are needed (Slint 1.18 runs in CPU `renderer-software` mode).
```powershell
cargo build --locked -p omenmon-cli              # Fresh debug CLI required before E2E
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked --no-fail-fast   # 625 passed, 0 failed, 3 ignored
cargo build --release --locked --workspace       # Release binaries (GUI requireAdministrator, CLI asInvoker)
```

---

## CLI Reference (`omenmon.exe`)

The CLI supports both modern subcommands and legacy single-dash chainable verbs (`-Bios`, `-Fan`, `-Ec`, etc.), plus legacy help flags (`-?`, `-Help`, `-Usage`, `--usage`).

### 1. Launching the GUI / Basic Status
Running `omenmon` with no arguments wakes an already-running `omenmon-gui.exe` window via IPC or launches sibling `omenmon-gui.exe`. When `--json` is passed or `omenmon-gui.exe` is not present alongside `omenmon.exe`, it prints live fan speeds and temperatures (`omenmon fan`):
```powershell
# Wake or launch the Aurora GUI
omenmon

# Print live fan speeds and temperatures directly in the terminal
omenmon fan
omenmon --json
```

### 2. BIOS Configuration (`bios`)
Query or modify HP WMI BIOS parameters:
```powershell
# Query all BIOS statuses (fan mode, GPU mode, backlight, power limits, throttling, warnings)
omenmon bios

# Switch cooling fan performance mode
# Valid modes: default, performance, cool, quiet, boot, eco, custom, l0..l8
omenmon bios --fanmode performance
omenmon bios --fanmode quiet
omenmon bios --fanmode default

# Toggle 100% emergency maximum fan speed (guarded on the 23 HasMaxFanFreeze boards; pass --force to override)
omenmon bios --fanmax true
omenmon bios --fanmax false

# Set manual fan level setpoints (CPU,GPU — clamped/validated against 0..=55, or 0..=54 on freeze boards)
omenmon bios --fanlevel 45,50

# Switch GPU graphics mode (takes effect after reboot)
omenmon bios --gpumode discrete
omenmon bios --gpumode hybrid

# Adjust CPU Sustained (PL1) and Peak (PL4) power limits [Watts]
omenmon bios --pl1 65 --pl4 115

# Toggle keyboard backlight power
omenmon bios --backlight true
omenmon bios --backlight false

# Set keyboard RGB color (single hex, 4-zone RRGGBB:RRGGBB:RRGGBB:RRGGBB, or OmenMon.xml preset name)
omenmon bios --color FF2A5F
omenmon bios --color 03EF9B:4182C9:8804FF:FFFFFF
```

#### Legacy Syntax & Multi-Verb Chaining
OmenMon Reborn fully supports multi-operation `-bios` arguments and chaining multiple verbs in a single command:
```powershell
omenmon -bios fanmode=performance fanmax=on
omenmon -bios cpu:pl1=65 cpu:pl4=115
omenmon -bios gpumode=discrete
omenmon -Bios FanMode=Performance -Ec 0x57 -Fan
```

### 3. Fan Control (`fan`) & Fan Programs (`prog`)
```powershell
# Show current fan tachometers, levels, and temperatures (honors TemperatureUseFahrenheit in OmenMon.xml)
omenmon fan

# Set mode, max fan, fan off, or manual levels (0..=55, or 0..=54 on freeze boards)
omenmon fan --mode performance
omenmon fan --max true
omenmon fan --level 40,40
omenmon fan --off false

# List configured fan programs from OmenMon.xml
omenmon prog

# Run a fan program continuously until Ctrl+C (restores fans cleanly on exit), or run a single tick with --once
omenmon prog Power
omenmon prog Silent --once
omenmon prog --export Power power_backup.xml
omenmon prog --import power_backup.xml
```

### 4. Embedded Controller Registers (`ec`, `ecmon`, `cal`)
Inspect and interact directly with the 256-byte ACPI Embedded Controller memory (`0x00`–`0xFF`, strictly validated before opening hardware):
```powershell
# Display full 16x16 hex matrix of all 256 EC registers (single atomic EC dump)
omenmon ec

# Read by hex/decimal address, named register (CPUT, GPTM, RPM1, OMCC, XFCD, ...), or 16-bit word
omenmon ec 0x57
omenmon ec CPUT
omenmon ec 0xB0 --word
omenmon ec "0xB0(2)"

# Write to an EC register (hex, decimal, or 0b... binary literal; requires Administrator)
omenmon ec 0x62=0x06

# Live terminal monitor (default interval from OmenMon.xml, optional --count / --timeout / --save report)
omenmon ecmon --interval 500 --timeout 10
omenmon -EcMon ec_changes.txt

# Freeze-safe Auto-Calibration tachometer sweep (Ctrl+C cleanly restores fans)
omenmon cal
```

### 5. Battery Care (`batcare`), Display (`display`), Tasks (`task`) & Headless Triggers (`run`)
```powershell
# Query or set HP Battery Care Function (50% / 80% / 100%) or Adaptive Battery Extender (Enable / Disable)
omenmon batcare
omenmon batcare 80%

# Pass a BIOS setup password securely via stdin or OMENMON_BIOS_PASSWORD (avoids command-line exposure)
Write-Output "YourBiosPassword" | omenmon batcare 100% --password-stdin
$env:OMENMON_BIOS_PASSWORD = "YourBiosPassword"; omenmon batcare 80%

# Display refresh rate, display sleep (with Modern Standby keep-awake), and WCS color profile reload
omenmon display refresh 165
omenmon display off
omenmon display reload-color

# Manage Windows Task Scheduler entries + permanent WMI event subscriptions (Gui, Key, Mux)
omenmon task
omenmon -Task Gui=true Key=true Mux=true

# Execute headless trigger handlers (used by Task Scheduler / WMI subscriptions)
omenmon -Run Gui
omenmon -Run Key
omenmon -Run Mux
```

### 6. Configuration (`config`), Auto-Updater (`update`) & Shell Completions (`completions`)
```powershell
# Inspect active config path, get/set configuration values, or reset to safe defaults (no UAC needed)
omenmon config path
omenmon config get offline-mode
omenmon config set offline-mode true
omenmon config reset

# Check for or install verified GitHub Releases updates (respects Offline Mode & SHA-256 / Authenticode)
omenmon update check
omenmon update install

# Generate tab-completion scripts for PowerShell, Bash, or Zsh (no UAC needed)
omenmon completions powershell
omenmon completions bash
omenmon completions zsh
```

### 7. Hardware Probing & Diagnostics (`probe` & `diag`)
Baseboard serial numbers are redacted (`[REDACTED]`) by default for safe sharing in GitHub issues; pass `--with-serial` / `-WithSerial` only if you intentionally need the raw serial:
```powershell
omenmon probe
omenmon diag
omenmon probe --with-serial
```

### 8. Controlling the GUI from CLI (`gui`)
```powershell
# Launch GUI or bring existing window to the front
omenmon gui

# Launch GUI directly minimized to the system tray
omenmon gui --minimize

# Toggle window visibility (Show if hidden, hide to tray if visible)
omenmon gui --toggle
```

### 9. Offline Reference Manual (`man`)
Read the embedded Linux `man`-style documentation (`docs/MANUAL.md`) completely offline with zero Administrator privileges or hardware access:
```powershell
# Show overview page + compact categorized 18-topic index
omenmon man

# Read a specific topic or alias (e.g. fan, bios, safety, exit-status, battery, freeze)
omenmon man fan
omenmon -Man bios --json

# Browse all 18 topics, search across all pages, or dump the full canonical Markdown
omenmon man --list
omenmon man --list --json
omenmon man --search pawnio
omenmon man --all
```

### 10. JSON Scripting Mode (`--json`), `--no-color` & Exit Codes
Pass `-j` or `--json` on any command (including chained commands, which emit a JSON array) for machine-readable output, and `--no-color` (or set `NO_COLOR=1`) to disable ANSI styling in logs and CI pipelines:
```powershell
omenmon -j probe
omenmon bios --json --no-color
omenmon fan --json
omenmon ec 0x57 --json
```
Exit codes match C# OmenMon v1.6.2 conventions:
- `0` — Success
- `1` — BIOS / WMI error
- `2` — EC / argument / usage validation error
- `3` — Config / I/O / locale error
- `4` — Task Scheduler / `-Run` error

---

## GUI & System Tray Reference (`omenmon-gui.exe`)

The GUI uses an Aurora dark theme rendered with **Slint 1.18 software-only rendering** (no OpenGL/dGPU wake-up), a grouped `CONTROL` / `SYSTEM` sidebar with Lucide vector icons, native Win32 DWM dark titlebar, bottom-right OSD toasts and global dismissible warning banner across all tabs, `F1` for **Help & Manual**, `Esc` (blurs inputs / closes dialogs first, then hides to tray, destroys the native HWND via `SLINT_DESTROY_WINDOW_ON_HIDE=1`, trims standby RAM via `EmptyWorkingSet`, and restores window position on show), and an event-driven dynamic `IoMon.ttf` temperature tray badge (supporting 3-digit `>= 100 °C` readings, `Fan Max (Safe 98%)` labeling, `CheckMenuItem` active Color Presets, a capability-aware `Battery Care` submenu, `Settings -> Disconnect from Internet (Offline Mode)`, `Check for Updates...`, and native tray reboot balloons on GPU MUX mode changes). All hardware I/O runs off the UI thread inside a dedicated COM-MTA `HardwareActor`, and a hidden top-level Win32 window handles `WM_POWERBROADCAST` and `WM_QUERYENDSESSION`/`WM_ENDSESSION` so fans always restore cleanly on sleep, logoff, or reboot.

### Dashboard View
- **Aurora StatCards, 60s Sparklines & 9 Sensors**: Real-time `IoMon.ttf` figures and 60-second 1-Hz sparklines (with dynamic RPM headroom scaling) for CPU (`MaxOfCputAndWmi`), GPU (strict `GPTM` latch — displays parked/N/A when dGPU sleeps without waking it), CPU Fan RPM, and GPU Fan RPM, plus all 9 configured sensors (`CPUT`, `GPTM`, `BIOS`, `RTMP`, `TMP1`, and opt-in `TNT2–TNT5`) with clear labels and active-state pills.
- **Status Strip**: Active cooling pill, Power source, active Guards summary, live `XFCD` countdown (`Countdown: <N>s`), BIOS `Adapter` pill, and `THROTTLING` danger badge.
- **Cooling Profiles & Linked/Independent Manual Sliders**: One-click switching (`Default`, `Performance`, `Cool`, `Quiet`, `Max Fans`, `Fan Off`) plus **Linked (`CPU+GPU`)** and **Independent (`CPU / GPU`)** `AuroraSlider` controls (`0–100%` scaled safely to `0..=54` on freeze boards or `0..=55` otherwise) with automatic `XFCD` countdown maintenance. Enabling `Max Fans` on a `HasMaxFanFreeze` board displays an explicit safety confirmation modal first, and turning it off cleanly releases manual level `54` back to automatic firmware control.
- **Unknown Model Banner**: Offers read-only `AutoDetector` probing on first launch (reloading sensors and `AutoCalStore` live) when a board is not yet in `OmenMon.xml`.

### Interactive 2D Fan Curve Editor
- **Interactive 2D Step-Curve Canvas & 1-Click Templates**: Click or drag directly on the curve chart to edit temperature/level setpoints, or apply 1-click **Quiet**, **Balanced**, **Performance**, or **Reset** curve templates, with live CPU/GPU temperature indicators synced to the numeric table.
- **Program Management**: Create, edit, delete (blocking deletion of the last program), run (auto-saving unsaved curve edits), and stop `FanProgram` curves (all levels clamped to the board's safe writable ceiling), configure `Shared Temperature`, `FanMode`, and `GpuPower`, and **Import / Export** `<OmenMonFanProfile>` XML files via native Windows file dialogs.

### Power Limits, GPU MUX, Display & Battery Care
- **CPU Power Limits**: Coupled PL1 (sustained) and PL4 (peak) power sliders (`PL1 <= PL4` enforced before applying) and Memory XMP / Idle controls.
- **GPU Mode & Power**: Switch between `Hybrid`, `Discrete`, and `Optimus` (emitting a reboot-required OSD/tray balloon notice, plus `Restart System` confirmation helper and `Reload Color Settings` WCS refresh) and GPU TGP (`Minimum`, `Medium`, `Maximum`).
- **Display Controls**: Clickable `Detected:` refresh-rate quick-pick chips (directly setting active display Hz), High/Low auto-switch refresh presets, and `Turn Display Off` (with `DisplayOffKeepAwake` protection on Modern Standby).
- **Battery Care**: Automatically detects `Battery Care Function` (`50%`/`80%`/`100%`) or `Adaptive Battery Extender` (`Enable`/`Disable`, guarding unsupported `50%`), accessible from both the Power & GPU tab and the system tray `Battery Care` submenu, with optional BIOS password support.

### 4-Zone RGB Keyboard Lighting
- **6-Row Vector Keyboard Grid**: Live clickable 6-row vector keycap preview (`WASD | Left | Mid | Right`) mapped cleanly to HP canonical zone order (`0=Right, 1=Mid, 2=Left, 3=WASD`), with tinted RGB `AuroraSlider`s and **Apply to Zone** / **Apply to All Zones** actions.
- **Per-Zone & Hex Input**: Adjust individual zones without overwriting untouched zones, apply direct `RRGGBB:RRGGBB:RRGGBB:RRGGBB` hex strings, toggle backlight (read-then-toggle), and **Save / Delete** custom Color Presets (with a two-step inline `Confirm Delete` / `Cancel` safety guard) persisted to `OmenMon.xml` (dynamically rebuilding the tray `CheckMenuItem` submenu).
- **Experimental Firmware Effects (`AnimTable 0x07`)**: Collapsed by default and gated behind **Advanced Mode** with an explicit warning and readback verification, since most HP 4-zone BIOS firmwares ignore `AnimTable (0x07)` brightness and animation commands.
- **Hardware Capability Guard**: Cleanly disables 4-zone ACPI controls and tray RGB presets on unsupported hardware (e.g., `PerKeyRgb` USB keyboards or Transcend 14 `8E41`).

### EC Register Inspector (Advanced Mode)
- **Advanced Mode Gate**: Hidden from the `SYSTEM` sidebar by default to prevent accidental EC writes; toggle **Advanced Mode** in Settings to reveal the EC Register Inspector (`ADV` pill).
- **Live 16x16 Hex Matrix & Pause Live Dump**: Displays all 256 EC registers (`0x00`–`0xFF`) with 1 Hz throttled live polling, a **Pause Live Dump** / **Resume Live Dump** toggle, selected-cell highlighting, changed-byte highlighting, validated hex byte read/write, and live `EcTrace` log.
- **Low-EC-Footprint Polling**: Full 256-byte `ec.dump()` only runs while the window is visible on the EC Registers tab and unpaused (or when Refresh is clicked), preventing unnecessary EC traffic when minimized to tray.

### Settings, Updates & Internet Access, OMEN Key & Safety Guards
- **Updates & Internet Access**: Master **Disconnect from Internet (Offline Mode)** kill-switch (`<NetworkOfflineMode>`, also in System Tray `Settings -> Disconnect from Internet (Offline Mode)`) hard-blocking all outbound network requests before `WinHttpOpen` is ever called; strictly opt-in **Automatic Update Checks** (`<AutoUpdateEnabled>false</AutoUpdateEnabled>` default), **Check Frequency** (`Every Startup`, `Daily (24h)`, `Weekly (7d)`), **Include Pre-Releases (RC / Beta)**, **Check for Updates Now**, and the **Update Available & SHA-256 Installer** modal (release notes, `Skip This Version`, `Open on GitHub`, and `Download & Install` with Windows CNG SHA-256 verification and `MoveFileExW` atomic swap preserving `OmenMon.xml`, `OmenMon-AutoCal.xml`, and custom fan profiles).
- Categorized plain-language controls for **UI Update Interval** (`<UpdateMonitorIntervalMs>`, `100–5000 ms`, default `250 ms` — live 3-tier telemetry refresh without restart), **AutoConfig**, AC/Battery default fan programs (`FanProgramDefault` / `FanProgramDefaultAlt`), High/Low refresh rate presets, **Battery-Glitch Guard**, **AC-Flicker Guard**, **Thermal Panic Guard** (`°F`-aware labels), **DisplayOffKeepAwake**, **BIOS Heartbeat Pause on Battery**, **FanData Named Pipe Server**, **°C / °F units**, exclusive 4-way **OMEN Key** action picker, **Dynamic Tray Icon**, **Advanced Mode**, **Windows Task Scheduler (`Gui`, `Key`, `Mux`)**, and **Reset to Safe Defaults** (which restores safe bounds and flags while preserving all 69 models in `OmenMon.xml`). Switch toggles save immediately (`save-toggle-settings`) without clobbering half-typed numeric inputs, while numeric thresholds validate explicitly on Apply/Save.

### Help & Reference Manual (`F1`)
- Built directly on the same embedded `docs/MANUAL.md` source as `omenmon man`, providing instant full-text search, a categorized 18-topic sidebar (`Overview`, `Commands`, `Reference`), Linux `man`-style `NAME`/`SYNOPSIS`/`DESCRIPTION`/`SAFETY` sections, cross-linked `SEE ALSO` chips, and **1-click Copy** buttons on every CLI example and raw Markdown page.

---

## Binding the Physical OMEN Diamond Key

HP Omen laptops include a physical OMEN diamond key (`hpqBEvnt` WMI event):

1. **Built-in Live Handling (GUI running)**: `omenmon-gui.exe` listens directly to `hpqBEvnt` via `WmiEventWatcher` and dispatches your configured OMEN Key priority (`KeyToggleColorPreset` -> `KeyToggleFanProgram` -> `KeyCustomAction` -> GUI window toggle), showing tray/OSD feedback.
2. **Built-in Permanent WMI Subscription (`Task Scheduler`)**: Enable the `Key` task in Settings (or run `omenmon -Task Key=true` as Administrator) to install the `root\subscription` WMI event subscription that runs `omenmon.exe -Run Key` even when the GUI is closed.
3. **Optional PowerToys / AutoHotkey**: You can also map any hotkey to `omenmon.exe gui --toggle` to toggle the dashboard cleanly via IPC.

---

## Safety Guards Explained

- **Battery-Glitch Guard**: Detects sudden transient battery drops (`>= 30%` within 5 seconds on AC) and asserts `ES_SYSTEM_REQUIRED` via a coordinated wake-lock hub to prevent forced Windows critical-battery hibernation until readings recover.
- **AC-Flicker Debounce Guard**: Debounces brief high-load AC power flickers (default 10 s hold) before switching AC/Battery fan programs.
- **Thermal Panic Guard**: Engages emergency cooling above your configured temperature threshold and releases cleanly after cooling past the hysteresis band (automatically disabled on nonsensical thresholds).
- **HasMaxFanFreeze 23-Board Guard**: Caps writable manual/curve fan levels to `54` (never `55`/100%) on all 23 known freeze-prone HP boards and guards `Max Fan` activation across CLI, GUI, and Auto-Calibration sweeps.
- **Transcend 14 (`8E41`) Safety**: Automatically skips the 12 SMM-freeze-prone WMI BIOS calls on board `8E41`.
- **15-Second Wake-from-Sleep Grace Window**: Suppresses aggressive EC/BIOS polling and contention errors for 15 seconds after resume from Sleep or Modern Standby.

---

## Troubleshooting & FAQ

#### Q: Why does the GUI or CLI report "EC unavailable" or "PawnIO not found"?
**A**: Direct EC access requires both the **[PawnIO](https://pawnio.eu/)** kernel driver (installed via its MSI) and Windows Administrator privileges. The GUI dashboard displays exact `ec_init_error` / `bios_init_error` diagnostics to help pinpoint whether PawnIO is missing or elevation is needed.

#### Q: Is OMEN Gaming Hub required?
**A**: No. OmenMon Reborn is a standalone replacement. Closing or disabling OMEN Gaming Hub services also avoids `Global\Access_EC` mutex contention.

#### Q: How do I generate a safe bug report?
**A**: Run `omenmon diag` (or click **Diagnostics** in the GUI). Baseboard serial numbers and user profile paths are automatically redacted (`[REDACTED]`), and the report includes board resolution, BIOS capabilities, well-known EC register plausibility checks, and recent EC trace entries.

#### Q: Where are crash and runtime logs stored?
**A**: If an unexpected panic occurs, OmenMon writes a PII-safe timestamped crash log (`OmenMon-crash-YYYYMMDD-HHMMSS.log`, keeping up to 10 rotating files) beside the executable or under `%LOCALAPPDATA%\OmenMon\logs`, and attempts emergency fan restoration. Release GUI runtime logs rotate automatically at `%LOCALAPPDATA%\OmenMon\logs\omenmon-gui.log`. For more troubleshooting tips offline, run `omenmon man troubleshooting` or press `F1` in the GUI.
