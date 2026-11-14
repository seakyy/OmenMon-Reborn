# OmenMon Reborn (Rust v2.0.0) — Getting Started Guide

Welcome to **OmenMon Reborn v2.0.0**, a complete rewrite of the HP Omen & Victus hardware monitoring and fan control suite in modern Rust.

OmenMon Reborn provides fine-grained control over HP cooling profiles, CPU power limits (PL1/PL4), GPU MUX switching, 4-zone RGB keyboard lighting, and Embedded Controller (EC) direct register monitoring—all with native performance, zero telemetry, and robust safety guards.

---

## Table of Contents
1. [Key Features & Highlights](#key-features--highlights)
2. [Installation & Requirements](#installation--requirements)
3. [CLI Reference (`omenmon.exe`)](#cli-reference-omenmonexe)
   - [Basic System Status](#1-basic-system-status)
   - [BIOS Configuration (`bios`)](#2-bios-configuration-bios)
   - [Fan Control (`fan`)](#3-fan-control-fan)
   - [Embedded Controller Registers (`ec` & `ecmon`)](#4-embedded-controller-registers-ec--ecmon)
   - [Hardware Probing & Diagnostics (`probe` & `diag`)](#5-hardware-probing--diagnostics-probe--diag)
   - [Controlling the GUI from CLI (`gui`)](#6-controlling-the-gui-from-cli-gui)
   - [JSON Scripting Mode (`--json`)](#7-json-scripting-mode---json)
4. [GUI & System Tray Reference (`omenmon-gui.exe`)](#gui--system-tray-reference-omenmon-guiexe)
   - [Dashboard View](#dashboard-view)
   - [Interactive Fan Curve Editor](#interactive-fan-curve-editor)
   - [Power Limits & GPU MUX Switching](#power-limits--gpu-mux-switching)
   - [4-Zone RGB Keyboard Lighting](#4-zone-rgb-keyboard-lighting)
   - [EC Register Inspector](#ec-register-inspector)
   - [Settings & Safety Guards](#settings--safety-guards)
5. [Binding the Physical Omen Diamond Key](#binding-the-physical-omen-diamond-key)
6. [Safety Guards Explained](#safety-guards-explained)
7. [Troubleshooting & FAQ](#troubleshooting--faq)

---

## Key Features & Highlights

- **Pure Native Speed**: Compiled natively in Rust (<35 MB total memory footprint vs ~120 MB in the legacy .NET Framework version).
- **Dual Interface**:
  - Full-featured **Command-Line Interface** (`omenmon.exe`) with ANSI color tables and JSON output.
  - Modern, hardware-accelerated **Graphical User Interface** (`omenmon-gui.exe`) built with Slint and native vector graphics.
- **Unified IPC**: CLI commands seamlessly send instant messages to the background GUI via Windows Named Pipes (`\\.\pipe\OmenMon_GUI_IPC`).
- **PawnIO Kernel Integration**: Low-level port I/O (0x62/0x66) with torn-read protection and graduated ACPI backoff loops.
- **Hardware Stability Guards**: Built-in protection against battery-glitch shutdowns and transient AC power flickers under heavy gaming loads.
- **69 Confirmed HP Presets**: Automatic model detection across Omen 15, 16, 17, Transcend 14/16, and Victus 15/16 laptops.

---

## Installation & Requirements

### System Requirements
- **Operating System**: Windows 10 (64-bit) or Windows 11 (build 1809+).
- **Supported Hardware**: HP Omen & Victus gaming laptops.
- **Permissions**:
  - **Administrator Privileges**: Required for direct Embedded Controller (EC) port I/O and low-level fan speed overrides via PawnIO.
  - **Standard User Privileges**: Supported for read-only BIOS queries and basic thermal monitoring.

### Binary Locations
After building or downloading the release bundle:
- `omenmon.exe` — Command-line interface.
- `omenmon-gui.exe` — GUI and System Tray application.
- `resources/LpcACPIEC.bin` — Signed kernel driver module (placed alongside the executable).

---

## CLI Reference (`omenmon.exe`)

The CLI binary provides fast, scriptable access to every hardware control and sensor.

### 1. Basic System Status
Running `omenmon` with no arguments automatically detects your motherboard and displays live fan speeds and temperatures:
```powershell
omenmon
```
*Example Output:*
```
Motherboard: HP 8A4C (Auto-detected 2022 layout (8A4C))
+----------+-------+--------+
| Fan      | Speed | Target |
+==========+=======+========+
| Fan 1    | 2400  | 50%    |
| Fan 2    | 2500  | 50%    |
+----------+-------+--------+
```

### 2. BIOS Configuration (`bios`)
Query or modify HP WMI BIOS parameters:
```powershell
# Query all BIOS statuses (Fan mode, GPU mode, backlight, limits, throttling)
omenmon bios

# Switch cooling fan performance mode (auto / performance / cool / quiet)
omenmon bios --fanmode performance
omenmon bios --fanmode quiet
omenmon bios --fanmode auto

# Toggle 100% emergency maximum fan speed
omenmon bios --fanmax true
omenmon bios --fanmax false

# Set manual fan level percentages (CPU,GPU)
omenmon bios --fanlevel 45,50

# Switch GPU graphics mode (takes effect on reboot)
omenmon bios --gpumode discrete
omenmon bios --gpumode hybrid

# Adjust CPU Sustained (PL1) and Peak (PL4) power limits [Watts]
omenmon bios --pl1 65 --pl4 115

# Toggle keyboard backlight power
omenmon bios --backlight true
omenmon bios --backlight false

# Set keyboard RGB color
omenmon bios --color FF2A5F
```

#### Legacy Syntax Compatibility
OmenMon Reborn fully supports legacy syntax flags from original OmenMon:
```powershell
omenmon -bios fanmode=performance fanmax=on
omenmon -bios cpu:pl1=65 cpu:pl4=115
omenmon -bios gpumode=discrete
```

### 3. Fan Control (`fan`)
Dedicated fan monitoring and speed override:
```powershell
# Show current fan speeds and mode
omenmon fan

# Set performance mode with max fans
omenmon fan --mode performance --max true

# Set custom fan levels (e.g. 60% CPU, 60% GPU)
omenmon fan --level 60,60
```

### 4. Embedded Controller Registers (`ec` & `ecmon`)
Inspect and interact directly with the 256-byte ACPI Embedded Controller memory:
```powershell
# Display full 16x16 hex matrix of all 256 EC registers
omenmon ec

# Read a specific register (e.g. CPU temperature register 0x57)
omenmon ec 0x57

# Read 16-bit word register (e.g. Fan 1 RPM register 0xB0)
omenmon ec 0xB0 --word

# Write to an EC register (Requires Administrator)
omenmon ec 0x62=0x06

# Live interactive terminal monitor (updates every 500ms, highlights changed registers in red)
omenmon ecmon --interval 500
```

### 5. Hardware Probing & Diagnostics (`probe` & `diag`)
Generate detailed hardware reports for troubleshooting:
```powershell
# Generate formatted Markdown summary of motherboard, BIOS, and EC state
omenmon probe

# Generate comprehensive diagnostic bundle for issue reports
omenmon diag
```

### 6. Controlling the GUI from CLI (`gui`)
The CLI can launch, focus, or toggle the graphical interface:
```powershell
# Launch GUI or bring existing window to the front
omenmon gui

# Launch GUI directly minimized to the system tray
omenmon gui --minimize

# Toggle window visibility (Show if hidden, dock to tray if visible)
omenmon gui --toggle
```

### 7. JSON Scripting Mode (`--json`)
Append `-j` or `--json` to any command for clean machine-readable JSON output (ideal for Rainmeter, DeltaT, or custom automation scripts):
```powershell
omenmon bios --json
omenmon fan --json
omenmon ec 0x57 --json
```

---

## GUI & System Tray Reference (`omenmon-gui.exe`)

The GUI provides an intuitive dashboard styled with HP Omen's dark aesthetic (`#0d0f14`, glowing magenta `#ff2a5f`, and cyan `#00e5ff`).

### Dashboard View
- **Thermal Gauges**: Real-time CPU and GPU temperature cards with color-coded warning bars (Green `<70°C`, Amber `70-85°C`, Red `>85°C`).
- **Fan Tachometers**: Real-time RPM readout and tachometer speed bars for both cooling fans.
- **Cooling Profiles**: One-click switching between:
  - `[Auto / Default]` — Dynamic firmware cooling policy.
  - `[Performance]` — Maximum clock sustain with aggressive ramp.
  - `[Quiet / Cool]` — Prioritizes whisper-quiet acoustic levels.
  - `[Max Fans (100%)]` — Instant full-speed emergency cooling override.
- **Manual Level Slider**: Smoothly adjust fan speeds from 0% to 100%.

### Interactive Fan Curve Editor
- Configure graduated custom fan curves with 5 temperature setpoints:
  - **40°C (Idle Target)**: e.g. 25%
  - **55°C (Light Workload)**: e.g. 45%
  - **70°C (Gaming Ramp)**: e.g. 70%
  - **80°C (High Load)**: e.g. 85%
  - **90°C (Max Cooling)**: 100%
- One-click `[Apply Custom Curve]` and `[Reset to HP Factory Curve]`.

### Power Limits & GPU MUX Switching
- **CPU Sustained Power Limit (PL1)**: Adjust long-term package power tracking (25W to 125W).
- **CPU Peak Power Limit (PL4)**: Adjust instantaneous boost threshold (45W to 200W).
- **GPU Mode (Advanced Optimus / MUX Switch)**:
  - `[Hybrid Mode]` — Dynamic iGPU + dGPU switching for battery savings.
  - `[Discrete Only]` — Bypasses integrated GPU for minimum display latency.

### 4-Zone RGB Keyboard Lighting
- **Zone Selector**: Choose between Zone 1 (WASD), Zone 2 (Left), Zone 3 (Right), or Zone 4 (Numpad).
- **Color Presets**: Instant swatches for Omen Neon Red, Ice Blue, Electric Purple, Emerald Green, Sunset Orange, and Pure White.
- **Backlight Master Power**: Toggle keyboard LEDs on/off.

### EC Register Inspector
- Interactive 16x16 hex matrix displaying live values across all 256 EC addresses (`0x00`–`0xFF`).
- Key registers annotated: `0x57` (CPUT), `0xB0`–`0xB3` (Fan RPM words).

### Settings & Safety Guards
- **Battery-Glitch Guard**: Toggle automated keep-alive protection.
- **AC-Flicker Debounce**: Toggle power debounce protection.
- **Start with Windows**: Automatically start OmenMon minimized to tray on logon.
- **Minimize to Tray on Close**: Clicking `✕` keeps OmenMon active in the tray.

---

## Binding the Physical Omen Diamond Key

HP Omen laptops feature a dedicated physical diamond key on the keyboard. You can configure this key to toggle the OmenMon dashboard:

1. **Option A: Windows Task Scheduler (Recommended)**:
   - Create a Task named `OmenMon_Toggle` that runs `omenmon.exe gui --toggle`.
   - Set the trigger to the WMI Event for the HP Omen hotkey.
2. **Option B: PowerToys / AutoHotkey**:
   - In AutoHotkey or PowerToys Keyboard Manager, remap the Omen Key scan code to run:
     ```
     omenmon.exe gui --toggle
     ```
   - Each press will smoothly toggle the dashboard in and out of the system tray!

---

## Safety Guards Explained

OmenMon Reborn incorporates safety mitigations ported from extensive hardware testing:

### 1. Battery-Glitch Guard
- **The Issue**: Certain HP Omen models (e.g. 16-b1xxx / Transcend 14) occasionally suffer from a transient firmware glitch where the battery percentage momentarily misreports a sudden drop (e.g. from 85% to 40% in under 2 seconds) even while connected to AC power. This causes Windows to initiate an immediate Critical Battery Hibernate.
- **The Mitigation**: `BatteryGlitchGuard` detects drops `>=30%` within a 5-second window while on AC, and immediately issues `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)` to block the forced hibernation until the reading stabilizes.

### 2. AC-Flicker Debounce Guard
- **The Issue**: Under heavy gaming loads with high wattage draw, power adapter connections can experience microsecond signal flickers, causing fan policies to rapidly flap between AC and Battery modes.
- **The Mitigation**: `AcFlickerGuard` holds power transitions for 10 seconds before committing to a profile change, eliminating fan speed oscillation.

### 3. Graduated Backoff Waiting Loop
- Prevents high-frequency port polling on ports `0x62`/`0x66` from causing EC bus contention or ACPI panic thermal shutdowns.

---

## Troubleshooting & FAQ

#### Q: Why does the app say "Running in Safe BIOS-only mode"?
**A**: Direct port I/O to the Embedded Controller requires Windows Administrator privileges. Run `omenmon` or `omenmon-gui` by right-clicking and selecting **Run as Administrator** to enable full manual fan control and EC register access.

#### Q: Is Omen Gaming Hub required?
**A**: No! OmenMon is a complete standalone replacement. You can safely disable or uninstall Omen Gaming Hub and Omen Command Center background services to save system memory and CPU cycles.

#### Q: How do I generate a bug report?
**A**: Run `omenmon diag` in PowerShell. This produces a complete hardware diagnostic bundle detailing BIOS capabilities, detected baseboard product ID, and register layout.
