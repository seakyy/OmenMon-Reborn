# OmenMon Reborn (Rust v2.0.0) — Getting Started Guide

Welcome to **OmenMon Reborn v2.0.0**, a complete native Rust rewrite of the HP Omen & Victus hardware monitoring and fan control suite.

OmenMon Reborn provides fine-grained control over HP cooling profiles, custom fan curves, CPU power limits (PL1/PL4), GPU MUX switching, HP Battery Care / Adaptive Battery Extender, 4-zone RGB keyboard lighting, Windows Task Scheduler & OMEN Key automation, and Embedded Controller (EC) direct register monitoring—with native performance, zero outbound telemetry, and production hardware safety guards.

---

## Table of Contents
1. [Key Features & Highlights](#key-features--highlights)
2. [Installation & Requirements](#installation--requirements)
3. [CLI Reference (`omenmon.exe`)](#cli-reference-omenmonexe)
   - [Basic System Status](#1-basic-system-status)
   - [BIOS Configuration (`bios`)](#2-bios-configuration-bios)
   - [Fan Control (`fan`) & Fan Programs (`prog`)](#3-fan-control-fan--fan-programs-prog)
   - [Embedded Controller Registers (`ec`, `ecmon`, `cal`)](#4-embedded-controller-registers-ec-ecmon-cal)
   - [Battery Care (`batcare`), Tasks (`task`) & Headless Triggers (`run`)](#5-battery-care-batcare-tasks-task--headless-triggers-run)
   - [Hardware Probing & Diagnostics (`probe` & `diag`)](#6-hardware-probing--diagnostics-probe--diag)
   - [Controlling the GUI from CLI (`gui`)](#7-controlling-the-gui-from-cli-gui)
   - [JSON Scripting Mode (`--json`) & Exit Codes](#8-json-scripting-mode---json--exit-codes)
4. [GUI & System Tray Reference (`omenmon-gui.exe`)](#gui--system-tray-reference-omenmon-guiexe)
   - [Dashboard View](#dashboard-view)
   - [Interactive 2D Fan Curve Editor](#interactive-2d-fan-curve-editor)
   - [Power Limits, GPU MUX, Display & Battery Care](#power-limits-gpu-mux-display--battery-care)
   - [4-Zone RGB Keyboard Lighting](#4-zone-rgb-keyboard-lighting)
   - [EC Register Inspector](#ec-register-inspector)
   - [Settings, OMEN Key & Safety Guards](#settings-omen-key--safety-guards)
5. [Binding the Physical OMEN Diamond Key](#binding-the-physical-omen-diamond-key)
6. [Safety Guards Explained](#safety-guards-explained)
7. [Troubleshooting & FAQ](#troubleshooting--faq)

---

## Key Features & Highlights

- **Pure Native Rust**: Compiled natively to Windows x64 (`omenmon.exe` and `omenmon-gui.exe`) with zero `.NET Framework` runtime dependency and zero outbound network telemetry.
- **Dual Interface & Chainable CLI**:
  - Full-featured **Command-Line Interface** (`omenmon.exe`) supporting both modern subcommands and legacy chainable `-Verb` syntax (`-Bios`, `-Ec`, `-EcMon`, `-Fan`, `-Prog`, `-Task`, `-Run`, `-Probe`, `-Diag`, `-Cal`, `-Gui`, `-BatCare`), plus `--json` output and C# v1.6.2 exit codes (`0`–`4`).
  - Zero-emoji Aurora dark **Graphical User Interface** (`omenmon-gui.exe`) built with Slint, Win32 DWM dark titlebar, dedicated MTA `HardwareActor`, and dynamic `IoMon.ttf` temperature tray badge.
- **Unified Named-Pipe IPC & Telemetry**:
  - CLI commands communicate with the running GUI over `\\.\pipe\OmenMon_GUI_IPC`.
  - External monitor tools (DeltaT, HWiNFO, scripts) can read live fan RPMs over `\\.\pipe\OmenMon_FanData` (`{"cpu":<rpm>,"gpu":<rpm>}\n`) without contending on the EC mutex.
- **PawnIO Kernel Integration**: Low-level port I/O (`0x62`/`0x66`) via the Microsoft-signed PawnIO kernel driver and embedded `LpcACPIEC.bin` module, with torn-read protection, `Global\Access_EC` synchronization, and graduated ACPI backoff loops.
- **Hardware Safety Guards**: Built-in `HasMaxFanFreeze` 23-board ceiling (`54` max writable level), `8E41` Transcend 14 freeze-call skips, `TNT2–TNT5` sensor exclusion by default, `BatteryGlitchGuard`, `AcFlickerGuard`, `ThermalPanicGuard`, `DisplayOffKeepAwakeGuard`, and 15-second wake-from-sleep EC grace window.
- **69 Confirmed HP Models + 61 KnownBoards**: Automatic detection across HP OMEN 15/16/17, OMEN MAX 16, Transcend 14/16, and Victus 15/16 laptops, backed by read-only `AutoDetector` and freeze-safe `Auto-Calibration`.

---

## Installation & Requirements

### System Requirements
- **Operating System**: Windows 10 (64-bit) or Windows 11 (build 1809+).
- **Supported Hardware**: HP Omen & Victus gaming laptops.
- **Kernel Driver (Required for EC Access)**: Install the Microsoft-signed **[PawnIO](https://pawnio.eu/)** MSI installer (`PawnIO.sys` + `PawnIOLib.dll`).
- **Administrator Privileges & UAC Manifest**:
  - **Release binaries (`omenmon.exe`, `omenmon-gui.exe`)** embed `OmenMon.manifest` with `requireAdministrator`, so Windows automatically prompts for UAC elevation at launch. Direct EC port I/O, WMI BIOS writes, PawnIO loading, and Task Scheduler / WMI subscription setup require Administrator privileges.
  - **Development / debug builds** omit `requireAdministrator` so `cargo test` and read-only BIOS/probe inspection can run unprivileged in dev/CI environments (falling back gracefully with clear PawnIO / elevation hints when EC access is unavailable).

### Binary & Configuration Layout
- `omenmon.exe` — Command-line interface.
- `omenmon-gui.exe` — Slint desktop GUI and System Tray application.
- `OmenMon.xml` *(optional sidecar next to the binaries)* — Shared configuration, custom fan programs, color presets, locale overrides, and 69-model database. Both binaries embed the default `OmenMon.xml` as fallback and write edits atomically side-by-side.
- `LpcACPIEC.bin` *(embedded in the binaries; optional sidecar override)* — Signed PawnIO ACPI EC module (`Resources/LpcACPIEC.bin` in source). You do **not** need to ship a separate `LpcACPIEC.bin` unless overriding the embedded module with a newer PawnIO.Modules release.
- `OmenMon-AutoCal.xml` *(generated automatically if you run Auto-Calibration)* — Persisted tachometer offset sidecar with self-healing mismatch detection.

---

## CLI Reference (`omenmon.exe`)

The CLI supports both modern subcommands and legacy single-dash chainable verbs (`-Bios`, `-Fan`, `-Ec`, etc.), plus legacy help flags (`-?`, `-Help`, `-Usage`, `--usage`).

### 1. Basic System Status
Running `omenmon` with no arguments automatically resolves your motherboard preset and prints live fan speeds and temperatures:
```powershell
omenmon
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

### 5. Battery Care (`batcare`), Tasks (`task`) & Headless Triggers (`run`)
```powershell
# Query or set HP Battery Care Function (50% / 80% / 100%) or Adaptive Battery Extender (Enable / Disable)
omenmon batcare
omenmon batcare --limit 80
omenmon batcare --limit 100 --password YourBiosPassword

# Manage Windows Task Scheduler entries + permanent WMI event subscriptions (Gui, Key, Mux)
omenmon task
omenmon -Task Gui=true Key=true Mux=true

# Execute headless trigger handlers (used by Task Scheduler / WMI subscriptions)
omenmon -Run Gui
omenmon -Run Key
omenmon -Run Mux
```

### 6. Hardware Probing & Diagnostics (`probe` & `diag`)
Baseboard serial numbers are redacted (`[REDACTED]`) by default for safe sharing in GitHub issues; pass `--with-serial` / `-WithSerial` only if you intentionally need the raw serial:
```powershell
omenmon probe
omenmon diag
omenmon probe --with-serial
```

### 7. Controlling the GUI from CLI (`gui`)
```powershell
# Launch GUI or bring existing window to the front
omenmon gui

# Launch GUI directly minimized to the system tray
omenmon gui --minimize

# Toggle window visibility (Show if hidden, hide to tray if visible)
omenmon gui --toggle
```

### 8. JSON Scripting Mode (`--json`) & Exit Codes
Pass `-j` or `--json` on any command (including chained commands, which emit a JSON array) for machine-readable output:
```powershell
omenmon -j probe
omenmon bios --json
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

The GUI uses a zero-emoji Aurora dark theme with native Win32 DWM dark titlebar, `Esc` to hide to tray (trimming standby RAM via `EmptyWorkingSet`), `F1` for About, and an event-driven dynamic `IoMon.ttf` temperature tray badge. All hardware I/O runs off the UI thread inside a dedicated MTA `HardwareActor`.

### Dashboard View
- **Thermal Gauges & 9 Sensors**: Real-time CPU (`MaxOfCputAndWmi`), GPU (strict `GPTM` latch — displays parked/N/A when dGPU sleeps), and all 9 configured sensors (`CPUT`, `GPTM`, `BIOS`, `RTMP`, `TMP1`, and opt-in `TNT2–TNT5`).
- **Fan Tachometers**: Live RPM readouts and fan level indicators across all 4 HP RPM encodings.
- **Cooling Profiles & Safety**: One-click switching (`Default`, `Performance`, `Cool`, `Quiet`, `Max Fans`, `Fan Off`) plus ceiling-scaled manual fan slider (`0–100%` scaled safely to `0..=54` on freeze boards or `0..=55` otherwise). Enabling `Max Fans` on a `HasMaxFanFreeze` board displays an explicit safety confirmation modal first.
- **Unknown Model Banner**: Offers read-only `AutoDetector` probing on first launch when a board is not yet in `OmenMon.xml`.

### Interactive 2D Fan Curve Editor
- **Interactive 2D Step-Curve Canvas**: Click or drag directly on the curve chart to edit temperature/level setpoints, with live CPU/GPU temperature vertical indicators synced to the numeric stop-point table.
- **Program Management**: Create, edit, delete, run, and stop `FanProgram` curves (all levels clamped to the board's safe writable ceiling), configure `Shared Temperature`, `FanMode`, and `GpuPower`, and **Import / Export** `<OmenMonFanProfile>` XML files via native Windows file dialogs.

### Power Limits, GPU MUX, Display & Battery Care
- **CPU Power Limits**: Adjust PL1 (sustained) and PL4 (peak) power limits and Memory XMP / Idle controls.
- **GPU Mode & Power**: Switch between `Hybrid`, `Discrete`, and `Optimus` (with `Restart System` confirmation helper and `Reload Color Settings` WCS refresh) and GPU TGP (`Minimum`, `Medium`, `Maximum`).
- **Display Controls**: High/Low refresh rate switcher and `Turn Display Off` (with `DisplayOffKeepAwake` protection on Modern Standby).
- **Battery Care**: Automatically detects `Battery Care Function` (`50%`/`80%`/`100%`) or `Adaptive Battery Extender` (`Enable`/`Disable`, guarding unsupported `50%`), with optional BIOS password support.

### 4-Zone RGB Keyboard Lighting
- **Visual 4-Zone Keyboard Preview**: Live interactive preview (`WASD | Left | Mid | Right`) mapped cleanly to HP canonical zone order (`0=Right, 1=Mid, 2=Left, 3=WASD`).
- **Per-Zone & Hex Input**: Adjust individual zones without overwriting untouched zones, apply direct `RRGGBB:RRGGBB:RRGGBB:RRGGBB` hex strings, toggle backlight (read-then-toggle), and **Save / Delete** custom Color Presets persisted to `OmenMon.xml` (dynamically rebuilding the tray submenu).
- **Hardware Capability Guard**: Cleanly disables 4-zone ACPI controls with an explanatory banner on unsupported hardware (e.g., `PerKeyRgb` USB keyboards or Transcend 14 `8E41`).

### EC Register Inspector
- **Live 16x16 Hex Matrix**: Displays all 256 EC registers (`0x00`–`0xFF`) with clickable cell inspection, changed-byte highlighting, guarded byte read/write, and live 1024-entry `EcTrace` log.
- **Low-EC-Footprint Polling**: Full 256-byte `ec.dump()` only runs while the window is visible on the EC Registers tab (or when Refresh is clicked), preventing unnecessary EC traffic when minimized to tray.

### Settings, OMEN Key & Safety Guards
- Configure **AutoConfig**, AC/Battery default fan programs (`FanProgramDefault` / `FanProgramDefaultAlt`), High/Low refresh rate presets, **Battery-Glitch Guard**, **AC-Flicker Guard**, **Thermal Panic Guard**, **DisplayOffKeepAwake**, **BIOS Heartbeat Pause on Battery**, **FanData Named Pipe Server**, **°C / °F units**, **OMEN Key** actions, **Dynamic Tray Icon**, and **Windows Task Scheduler (`Gui`, `Key`, `Mux`)**—all saved atomically to `OmenMon.xml`.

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
**A**: Run `omenmon diag` (or click **Diagnostics** in the GUI). Baseboard serial numbers are automatically redacted (`[REDACTED]`), and the report includes board resolution, BIOS capabilities, well-known EC register plausibility checks, and recent EC trace entries.
