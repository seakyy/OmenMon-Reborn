# OmenMon Reborn v2.0.0 — Pre-Release Hardware Test Report

> **v2.0.0 FINAL RELEASE STATUS: ALL 15 PRE-RELEASE DEFECTS (`BUG-01`–`BUG-15`) FIXED, AURORA UI COMPLETE, P0/P1/P2 HARDENED, OPT-IN AUTO-UPDATER & OFFLINE MODE VERIFIED.**
> The original M1/M2 pre-release hardware audit (2026-11-14) catalogued 15 defects below. All 15 defects — including both release blockers (`BUG-07` and `BUG-11`) — plus Slint 1.18 software-only Aurora UI completion & P3 UX/tray polish, P0/P1/P2 fan/AutoCal/ThermalPanic/`XFCD`/WMI/Task Scheduler fixes, Win32 SDDL security boundaries, offline Linux `man`-style documentation (`docs/MANUAL.md`, `omenmon man`, GUI `Help & Manual`), CI/security upgrades (`quick-xml 0.41`, `serde_json 1.0.157`, `url 2.5.9`, `.cargo/audit.toml`, `.gitattributes`), and the Morphe-style opt-in WinHTTP + CNG SHA-256 Auto-Updater & hard Offline Mode kill-switch (Issue #270) have been implemented and verified under **578 passing automated tests** (0 failed, 3 live-hardware ignored), **0 clippy warnings**, and **25 visually audited screenshots**.

## v2.0.0 Final Resolution Matrix (`BUG-01` – `BUG-15`)

| Bug ID | Original Severity | Status | Crate(s) & Key Fix | Automated Test Coverage |
|---|---|---|---|---|
| **BUG-01** | Medium | **FIXED & VERIFIED** | `omenmon-cli` (`src/main.rs`, `src/commands/*.rs`): Global `-j`/`--json` wired across all subcommands (JSON object for single verb, JSON array for chained verbs); tracing routed to `stderr` so `stdout` stays clean. | `omenmon-cli` (`test_dispatch_single_probe_json_outputs_json_object`, `test_dispatch_chained_verbs_with_json_outputs_valid_json_array`), `omenmon-e2e` (`t1_060`) |
| **BUG-02** | Low | **FIXED & VERIFIED** | `omenmon-cli` (`src/commands/ecmon.rs`, `src/args.rs`, `src/ctrlc.rs`): Added `--count`, `--timeout <secs>`, config-default interval (rejecting `0`), `--save <path>` report export, and Ctrl+C handler. | `omenmon-cli` (`test_ecmon_bounded_iterations_and_json`, timeout/save tests), `omenmon-e2e` (`t5_016`) |
| **BUG-03** | Low | **FIXED & VERIFIED** | `omenmon-gui` (`src/actor.rs`, `ui/lighting.slint`): Persistent `ColorTable` preserves untouched zones in canonical HP order (`Right:Mid:Left:WASD`); live 4-zone preview, hex input, and Color Preset Save/Delete CRUD bound to UI & `OmenMon.xml`. | `omenmon-gui` (`test_actor_4zone_rgb_preserves_untouched_zones_and_backlight_read_then_toggle`), `omenmon-e2e` (`t3_014`, `t5_006`, `t5_019`) |
| **BUG-04** | Low | **FIXED & VERIFIED** | `omenmon-gui` (`ui/ec_view.slint`, `src/actor.rs`): Implemented bounds-guarded (`ec-bytes.length == 256`) live 16×16 EC hex grid with diff highlighting, clickable cell selection, guarded byte write, and tab-gated `ec.dump()`. | `omenmon-gui` (software render test + low-EC-footprint test), `omenmon-e2e` (`t5_018`) |
| **BUG-05** | Low | **FIXED & VERIFIED** | `omenmon-gui` (`src/tray.rs`, `src/main.rs`): Replaced 1000 ms polling with immediate event-driven tray icon & menu handling (`TrayIconEvent` / `MenuEvent` receivers) plus live submenu rebuild on CRUD. | `omenmon-gui` (`tray.rs` unit tests) |
| **BUG-06** | Low | **FIXED & VERIFIED** | `omenmon-gui` (`src/main.rs`, `src/win32_ui.rs`, `ui/main.slint`): Unified OS close-request interception honoring `GuiCloseWindowExit` (`Minimize to tray on close`), `Esc` hide with `EmptyWorkingSet`, and Win32 DWM dark titlebar. | `omenmon-gui` (`main.rs` / `win32_ui.rs` tests + software render verification) |
| **BUG-07** | **High (Blocker)** | **FIXED & VERIFIED** | `omenmon-core` (`hw/ec.rs`: `EcError::InvalidRegister(0xFF)` word boundary guard) + `omenmon-cli` (`commands/ec.rs`: strict pre-hardware `<= 0xFF` / `<= 0xFE` word / value bounds, rejecting `0x100`, `999999`, `0xFF --word`, `0x57=0x100`, `0x57=1=2` with exit `2`). | `omenmon-core` (`ec.rs` 0xFF tests), `omenmon-cli` (`test_ec_rejects_out_of_range_registers_and_values`), `omenmon-e2e` (`t5_012`, `t5_016`) |
| **BUG-08** | Medium | **FIXED & VERIFIED** | `omenmon-cli` (`src/args.rs`): Full segmenting tokenizer handles global flags (`-v`/`--verbose`/`-j`/`--json`) in any position before/around legacy `-Verb` tokens and normalizes `-?`, `-Help`, `-Usage`, `--usage`. | `omenmon-cli` (`args.rs` unit suite), `omenmon-e2e` (`t1_058`, `t5_016`) |
| **BUG-09** | Medium | **FIXED & VERIFIED** | `omenmon-cli` (`src/commands/bios.rs`, `src/commands/fan.rs`): Explicit validation errors returned before hardware open for malformed `--fanlevel` (`35,abc`), incomplete `--color` (`FF0000:00FF00`), and out-of-range levels (`> 54/55`). | `omenmon-cli` (`bios.rs` / `fan.rs` unit tests), `omenmon-e2e` (`t5_016`) |
| **BUG-10** | Low | **FIXED & VERIFIED** | `omenmon-cli` (`src/error.rs`, `src/commands/*.rs`): Typed `CliError` maps exact C# v1.6.2 non-zero exit codes (`1` BIOS, `2` EC/Usage, `3` Config/IO, `4` Task) on every validation and execution failure. | `omenmon-cli` (`test_exit_codes_match_csharp_v162`), `omenmon-e2e` (`t2_051`, `t5_016`) |
| **BUG-11** | **High (Blocker)** | **FIXED & VERIFIED** | `omenmon-core` (`os/single_instance.rs`) + `omenmon-gui` (`src/main.rs`): RAII `SingleInstanceLock` (`Global\OmenMonGui`, with `Local\OmenMonGui` fallback) retries IPC and unconditionally returns without launching a second GUI window if already running. | `omenmon-core` (`single_instance.rs` unit tests), `omenmon-e2e` (`t1_061`, `t2_062`) |
| **BUG-12** | Medium | **FIXED & VERIFIED** | `omenmon-gui` (`src/ipc.rs`) + `omenmon-cli` (`src/commands/gui.rs`) + `omenmon-core` (`os/security.rs`): Hardened overlapped duplex named pipe (`SDDL_ADMIN_ONLY_PIPE` DACL, `PIPE_REJECT_REMOTE_CLIENTS`, deadlock-free bounded I/O removing blocking `FlushFileBuffers`, `DisconnectNamedPipe` across clients) + CLI Win32 `CreateFileW` (`SECURITY_SQOS_PRESENT \| SECURITY_ANONYMOUS`) & `WaitNamedPipeW` retry loop. | `omenmon-cli` (`test_gui_ipc_handles_pipe_busy_with_wait_retry`, `test_gui_ipc_times_out_on_stalled_server_and_rejects_oversized_reply`), `omenmon-gui` (`test_ipc_non_reading_client_never_deadlocks_server_or_stop`), `omenmon-e2e` (`t4_011`, `t5_011`, `t5_021`) |
| **BUG-13** | Medium | **FIXED & VERIFIED** | `omenmon-gui` (`src/actor.rs`): Moved 100% of WMI/BIOS/EC/Pipe polling and commands onto a dedicated COM-MTA `HardwareActor` pushing immutable `MonitorSnapshot`s to the STA UI thread via `slint::invoke_from_event_loop`. | `omenmon-gui` (`actor.rs` headless test suite), `omenmon-e2e` (`t5_006`, `t5_018`, `t5_019`, `t5_023`) |
| **BUG-14** | Low | **FIXED & VERIFIED** | `omenmon-gui` (`src/win32_ui.rs`, `src/main.rs`): Removed global title-based `FindWindowW` lookup; resolves and caches the current-thread top-level `HWND` via `EnumThreadWindows(GetCurrentThreadId())`. | `omenmon-gui` (`win32_ui.rs` & build verification) |
| **BUG-15** | Low | **FIXED & VERIFIED** | `omenmon-gui` (`src/ipc.rs`): Rejects unknown/malformed IPC payloads with single-line sanitized `ERR:<reason>\n` (preventing CRLF response splitting) and oversized `>512B` frames with `ERR:command too long\n`; supports `key` (`IpcCommand::OmenKey`) alongside all 7 control verbs. | `omenmon-gui` (`test_ipc_command_parsing`), `omenmon-e2e` (`t4_011`, `t5_011`, `t5_017`, `t5_021`) |

### Enterprise Hardening, Aurora UI & Final Release Gate Verification (`v2.0.0`)

| Verification Target | Passed | Failed | Ignored | Key Coverage |
|---|---:|---:|---:|---|
| `omenmon-core` (unit) | **221** | 0 | 3 | Win32 SDDL DACLs (`SDDL_EC_MUTEX`, `SDDL_FAN_DATA_PIPE`, `SDDL_ADMIN_ONLY_PIPE`), audited native WinHTTP opt-in auto-updater (`os/updater.rs`: Offline Mode hard gate, TLS 1.2/1.3, strict GitHub host/redirect allowlist, SemVer, pure-Win32 `MoveFileExW` atomic swap + rollback) & CNG `BCrypt` SHA-256 (`os/sha256.rs`, NIST FIPS 180-4), `quick-xml 0.41`, `release_manual_fan_control`/`apply_preset`, `FanProgramRunner` mode-restore/pause, `FanCurveError::OutOfOrder`, `AutoCalStore` wide-spaced boards, WMI COM `VT_I4` & event reconnect, UTF-16LE Task Scheduler XML, crash log rotation, 18-topic CRLF-normalized `manual.rs` |
| `omenmon-cli` (unit) | **80** | 0 | 0 | `man`/`-Man`, `batcare --password-stdin`, `bios --fantable` ceiling, `baseboard` redaction, `CTRL_LOGOFF/SHUTDOWN_EVENT`, `ecmon` overflow/history caps, `DiagEnvOptions::from_live_host_with_ec`, trusted sibling GUI lookup |
| `omenmon-gui` (`lib` + `bin` unit) | **65** | 0 | 0 | `lib` **55** + `bin` **10**: Slint 1.18 software renderer (zero dGPU wakeup), `AuroraSlider`, Lucide icons, 60s sparklines & dynamic RPM headroom, `XFCD`/Adapter/Throttling pills, independent CPU/GPU manual sliders, `Detected:` refresh-rate quick-pick chips, 6-row keyboard grid + two-step preset delete UX, collapsed `AnimTable 0x07`, `Pause Live Dump`, absolute app-dir default export/diag paths, decoupled switch saves, Settings **Updates & Internet Access** card + **Update Available & SHA-256 Installer** modal (Dialog 8) + System Tray `Disconnect from Internet (Offline Mode)` / `Check for Updates...` + Battery Care submenu + GPU-mode reboot balloon, `SDDL_ADMIN_ONLY_PIPE`, P0–P2 `HardwareActor` state machine, 25-screenshot visual verification |
| `omenmon-e2e` (`lib` + Tiers 1–5) | **212** | 0 | 0 | Feature contracts (75), boundaries (75), pairwise (16), stress scenarios & audited WinHTTP confinement (15), adversarial, manual parity & updater/offline verification (`t5_001`–`t5_030`, 30 tests) |
| **Workspace Total** | **578** | **0** | **3** | **581 total tests; Clippy (`--all-targets -- -D warnings`): 0 warnings** |

#### Release Binary & Security Gate Summary (`v2.0.0`)
- **Release Binaries (`cargo build --release --locked --workspace`, `opt-level = "z"`, `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`, `overflow-checks = true`, embedded `OmenMon.manifest`):**
  - `target/release/omenmon.exe`: **~2.34 MiB**
  - `target/release/omenmon-gui.exe`: **~18.11 MiB**
- **GUI Renderer & Memory Hygiene:** Slint 1.18 `renderer-software` + `backend-winit` (`default-features = false`, zero OpenGL/FemtoVG/dGPU wakeup), downscaled `Logo128.png` + embedded `IoMon.ttf`, `SLINT_DESTROY_WINDOW_ON_HIDE=1` + `EmptyWorkingSet` on tray hide, **25/25** rendered PNGs (`tab0..6`, `tab5_settings_updates`, `tab5_settings_offline` at `1100×720`; `narrow_tab0..6`, `narrow_tab5_updates` at `880×600`; `dialog0..7` at `1100×720`) visually audited.
- **Win32 SDDL & Updater Security Boundaries (`crates/omenmon-core/src/os/{security,updater,sha256}.rs`):**
  - `Global\Access_EC` mutex: `SDDL_EC_MUTEX` (`BA`/`SY` full control, `WD` `0x001F0001` for cross-app EC synchronization).
  - `\\.\pipe\OmenMon_FanData`: `SDDL_FAN_DATA_PIPE` (`BA`/`SY` full control, `AU` `GENERIC_READ` read-only for overlays/DeltaT).
  - `\\.\pipe\OmenMon_GUI_IPC`: `SDDL_ADMIN_ONLY_PIPE` (`BA`/`SY` only when elevated; rejects non-elevated IPC clients).
  - **Opt-In Auto-Updater & Offline Mode:** Zero external network crates; WinHTTP confined exclusively to `crates/omenmon-core/src/os/updater.rs` behind `if policy.offline_mode` (`t4_005`), default `AutoUpdateEnabled=false` (zero silent network calls on fresh install), CNG `BCrypt` constant-time SHA-256 verification against `SHA256SUMS.txt`, and pure-Win32 `MoveFileExW` atomic swap preserving `OmenMon.xml` and `OmenMon-AutoCal.xml` (`t5_029`, `t5_030`).

---

*Below is the preserved historical M1/M2 Pre-Release Hardware Audit (2026-11-14) for traceability.*

## 1. Test Environment Summary

- **Test Date:** 2026-11-14
- **Host System Device:** HP Omen 16 (2022 Model)
- **Motherboard BaseBoard Product ID:** `8A4C`
- **Motherboard BaseBoard Version:** `36.38`
- **Motherboard BaseBoard Serial Number:** `PQTDE018JHE01S`
- **Processor:** 12th Gen Intel(R) Core(TM) i9-12900H (14 Cores: 6 Performance Cores + 8 Efficient Cores, 20 Threads, Max Boost 5.0 GHz)
- **Graphics Adapters:**
  - Integrated GPU: Intel(R) Iris(R) Xe Graphics (Driver Version: 32.0.101.7082)
  - Discrete GPU: NVIDIA GeForce RTX 3070 Ti Laptop GPU (Driver Version: 32.0.16.1091)
- **BIOS Firmware:** AMI Version F.28 (SMBIOS Version 36.38, Firmware Release Date: 08/13/2025)
- **Operating System:** Microsoft Windows 11 Home 64-bit (Version 24H2, OS Build 10.0.26200)
- **Low-Level Kernel Driver:** PawnIO Kernel Driver (`C:\Program Files\PawnIO\PawnIOLib.dll` + `PawnIO.sys` + `LpcACPIEC.bin`)
- **Execution Profiles Verified:**
  - **Debug Profile:** `target\debug\omenmon.exe` (3,225,088 bytes), `target\debug\omenmon-gui.exe` (32,924,672 bytes)
  - **Release Profile:** `target\release\omenmon.exe` (1,842,688 bytes), `target\release\omenmon-gui.exe` (17,498,112 bytes)
- **Hardware Preset Conformance:** Corresponds to `resources/OmenMon.xml` (Line 349, Model ProductId `8A4C`, "Omen 16 (2022, i9-12900H)"), utilizing the 2022 Embedded Controller layout (`PlatformPreset::default_2022()`):
  - SRP1/SRP2 Fan Level Setpoints: EC Registers `0x34` (52) and `0x35` (53)
  - RPM1/RPM3 Fan Tachometers: 16-bit word registers `0xB0` (176) and `0xB2` (178)
  - CPUT Sensor: EC Register `0x57`
  - GPTM Sensor: EC Register `0xB7`
  - OMCC Manual Mode Register: EC Register `0x62` (Value: `0x06` ON, `0x00` OFF)
  - HPCM Cooling Mode Preset: EC Register `0x95`
  - ACPI EC Mutex: Named Mutex `Global\Access_EC`

---

## 2. Automated Cargo Test Suite Execution

The existing workspace unit test suite was executed against all crates in the workspace:
- **Execution Command:** `cargo test --workspace`
- **Build & Test Time:** 2.11 seconds
- **Overall Result:** **PASS (49 passed, 0 failed, 0 ignored, 0 filtered out)**

### 2.1 `omenmon-cli` Test Results (12 / 12 Passed)
| Test Function | Target Module | Scope | Status |
|---|---|---|---|
| `args::tests::test_parse_default_no_args` | `crates/omenmon-cli/src/args.rs:140-147` | Verifies default invocation produces `command == None`, `json == false`, `verbose == false` | PASS |
| `args::tests::test_parse_global_flags` | `crates/omenmon-cli/src/args.rs:149-160` | Verifies global flags `-j`, `-v`, and subcommand `probe` parsing | PASS |
| `args::tests::test_parse_bios_args` | `crates/omenmon-cli/src/args.rs:162-178` | Verifies BIOS argument flags (`--fanmode`, `--fanmax`, `--pl1`, `--pl4`, `--gpumode`) | PASS |
| `args::tests::test_parse_bios_legacy_op` | `crates/omenmon-cli/src/args.rs:180-188` | Verifies legacy positional syntax parsing (`fanmode=performance`) | PASS |
| `args::tests::test_parse_ec_args` | `crates/omenmon-cli/src/args.rs:190-201` | Verifies EC register address and `--word` flag parsing (`0x57 --word`) | PASS |
| `args::tests::test_parse_ecmon_args` | `crates/omenmon-cli/src/args.rs:203-211` | Verifies interval argument parsing (`-i 500`) | PASS |
| `args::tests::test_parse_fan_args` | `crates/omenmon-cli/src/args.rs:213-228` | Verifies fan command arguments (`-m cool --max true -l 35,40`) | PASS |
| `args::tests::test_parse_probe_and_diag` | `crates/omenmon-cli/src/args.rs:230-241` | Verifies `probe` and `diag` subcommand recognition | PASS |
| `args::tests::test_parse_gui_args` | `crates/omenmon-cli/src/args.rs:243-254` | Verifies `--toggle` and `--minimize` GUI argument flags | PASS |
| `format::tests::test_create_styled_table` | `crates/omenmon-cli/src/format.rs:51-62` | Verifies ANSI table generation with custom header borders | PASS |
| `format::tests::test_format_ec_grid_dimensions` | `crates/omenmon-cli/src/format.rs:64-75` | Verifies 256-byte 16x16 hex grid string layout and row offsets | PASS |
| `format::tests::test_format_ec_grid_with_diff` | `crates/omenmon-cli/src/format.rs:77-87` | Verifies delta highlighting (red ANSI codes) when registers change | PASS |

### 2.2 `omenmon-core` Test Results (31 / 31 Passed)
| Test Function | Target Module | Scope | Status |
|---|---|---|---|
| `guards::power::tests::test_debounce_confirms_genuine_disconnect` | `guards/power.rs:78-85` | Verifies AC disconnect persistence after 10-second debounce window | PASS |
| `guards::power::tests::test_debounce_confirms_reconnect` | `guards/power.rs:87-94` | Verifies AC reconnection after debounce filter | PASS |
| `guards::power::tests::test_debounce_suppresses_transient_flicker` | `guards/power.rs:96-100` | Verifies transient power flicker (<10s) does not trigger power state transitions | PASS |
| `guards::battery::tests::test_glitch_guard_detects_abnormal_drop` | `guards/battery.rs:109-122` | Verifies instant battery capacity drops (>30% in 5s) trigger glitch guard | PASS |
| `guards::battery::tests::test_glitch_guard_ignores_slow_drop_outside_window` | `guards/battery.rs:124-137` | Verifies slow legitimate battery depletion does not trip guard | PASS |
| `guards::battery::tests::test_glitch_guard_ignores_battery_discharge` | `guards/battery.rs:139-150` | Verifies guard behavior during standard DC operation | PASS |
| `guards::battery::tests::test_glitch_guard_ignores_normal_discharge` | `guards/battery.rs:152-164` | Verifies normal discharge rate tolerance | PASS |
| `hw::autodetector::tests::test_detect_2022_layout` | `hw/autodetector.rs:88-100` | Verifies heuristic identification of 2022 EC layout (SRP1=0x34) on 8A4C | PASS |
| `hw::autodetector::tests::test_detect_2023_layout` | `hw/autodetector.rs:102-114` | Verifies heuristic identification of 2023+ layout (SRP1=0x11) | PASS |
| `hw::autodetector::tests::test_detect_ambiguous_cput_fallback` | `hw/autodetector.rs:116-124` | Verifies fallback when CPUT register value is ambiguous | PASS |
| `hw::autodetector::tests::test_temperature_boundary_conditions` | `hw/autodetector.rs:126-133` | Verifies thermal validation bounds (20°C - 105°C) | PASS |
| `hw::autodetector::tests::test_reject_garbage_dump` | `hw/autodetector.rs:135-141` | Verifies all-0xFF or all-0x00 dump rejection | PASS |
| `hw::bios_types::tests::test_cpu_power_data_serialization` | `hw/bios_types.rs:430-438` | Verifies PL1 and PL4 byte serialization for WMI method input | PASS |
| `hw::bios_types::tests::test_gpu_power_data_serialization` | `hw/bios_types.rs:440-448` | Verifies TGP and PPAB byte serialization | PASS |
| `hw::bios_types::tests::test_fan_mode_parsing` | `hw/bios_types.rs:450-459` | Verifies parsing `default`, `performance`, `cool`, `quiet` | PASS |
| `hw::bios_types::tests::test_fan_table_parsing` | `hw/bios_types.rs:461-472` | Verifies fan curve profile deserialization | PASS |
| `hw::bios_types::tests::test_gpu_mode_parsing` | `hw/bios_types.rs:474-482` | Verifies parsing `hybrid`, `discrete`, `optimus` | PASS |
| `hw::bios_types::tests::test_backlight` | `hw/bios_types.rs:484-490` | Verifies backlight enum state transitions | PASS |
| `hw::bios_types::tests::test_rgb_color` | `hw/bios_types.rs:492-500` | Verifies hex string to RGB integer mapping and byte array conversion | PASS |
| `hw::bios_types::tests::test_color_table_serialization` | `hw/bios_types.rs:502-510` | Verifies 4-zone ColorTable serialization for BIOS WMI command | PASS |
| `hw::bios_types::tests::test_system_data_parsing` | `hw/bios_types.rs:512-517` | Verifies born-on date and fan count decoding | PASS |
| `hw::preset::tests::test_default_2022_preset` | `hw/preset.rs:57-67` | Verifies 2022 preset constants (0x34, 0x35, 0xB0, 0xB2, 0x57, 0x62) | PASS |
| `hw::preset::tests::test_default_2023_preset` | `hw/preset.rs:69-78` | Verifies 2023 preset constants | PASS |
| `config::tests::test_default_config_values` | `config/mod.rs:118-128` | Verifies AppConfig default values and minimum model inventory | PASS |
| `config::tests::test_toml_roundtrip` | `config/mod.rs:130-142` | Verifies full round-trip TOML configuration serialization | PASS |
| `config::tests::test_preset_lookup` | `config/mod.rs:144-152` | Verifies model product ID resolution against XML database | PASS |
| `config::tests::test_color_presets_loaded` | `config/mod.rs:154-160` | Verifies built-in color presets | PASS |
| `config::models::tests::test_load_builtin_models` | `config/models.rs:58-70` | Verifies XML parser on `resources/OmenMon.xml` (>=60 models loaded) | PASS |
| `tests::test_wmi_baseboard` | `crates/omenmon-core/src/lib.rs:11-28` | Verifies live WMI `Win32_BaseBoard` query on host hardware | PASS |
| `tests::test_query_hpqbintm_instance` | `crates/omenmon-core/src/lib.rs:30-48` | Verifies `root\wmi` `hpqBIntM` connection handling | PASS |
| `tests::test_pawnio_open` | `crates/omenmon-core/src/lib.rs:50-68` | Verifies PawnIO driver open routine and unprivileged error handling | PASS |

### 2.3 `omenmon-gui` Test Results (6 / 6 Passed)
| Test Function | Target Module | Scope | Status |
|---|---|---|---|
| `ipc::tests::test_ipc_command_parsing` | `crates/omenmon-gui/src/ipc.rs:60-70` | Verifies parsing `show`, `hide`, `toggle`, `minimize`, `quit`, `fanmode=`, `fanmax=` | PASS |
| `state::tests::test_hardware_manager_initialization` | `crates/omenmon-gui/src/state.rs:240-249` | Verifies initial hardware manager default state | PASS |
| `state::tests::test_hardware_manager_poll_safe_fallback` | `crates/omenmon-gui/src/state.rs:251-261` | Verifies fallback telemetry when hardware is uninitialized or unprivileged | PASS |
| `state::tests::test_set_fan_mode` | `crates/omenmon-gui/src/state.rs:263-273` | Verifies mode setting and string representation synchronization | PASS |
| `state::tests::test_toggle_fan_max` | `crates/omenmon-gui/src/state.rs:275-284` | Verifies boolean toggling of 100% max fan override | PASS |
| `state::tests::test_hardware_stats_progress_scaling` | `crates/omenmon-gui/src/state.rs:286-295` | Verifies Slint UI progress bar normalization (0.0 to 1.0) | PASS |

---

## 3. Complete CLI Test Matrix (HP Omen 16 / Motherboard 8A4C)

All tests were executed on the target host hardware running Windows 11 Home (Build 10.0.26200). Testing verified read operations, standard hardware modifications, and adversarial boundary conditions. Hazardous operations were strictly quarantined.

| Test ID | Command Executed | Operation / Description | Required Privilege | Exit Code | Observed Output Excerpt / Behavior | Safety Impact | Status |
|---|---|---|---|---|---|---|---|
| **CLI-01** | `omenmon --help` | Global help & subcommand overview | Standard User | 0 | `OmenMon Reborn: HP Omen & Victus hardware monitoring and control`<br>`Usage: omenmon [OPTIONS] [COMMAND]` | None (Read-only) | **PASS** |
| **CLI-02** | `omenmon --version` | Application version verification | Standard User | 0 | `omenmon 2.0.0` | None (Read-only) | **PASS** |
| **CLI-03** | `omenmon` | Default invocation (hardware cooling status) | Standard User | 0 | `Platform Model Preset: Default (Omen 16 2022)`<br>`Motherboard ID: 8A4C`<br>Component table formatted with comfy-table ANSI borders | None (Read-only) | **PASS** |
| **CLI-04** | `omenmon probe` | Hardware probe Markdown generation | Standard User | 0 | `# Hardware Probe Report`<br>`## Baseboard`<br>`- Manufacturer: HP`<br>`- Product: 8A4C`<br>`- Version: 36.38`<br>`- Serial: PQTDE018JHE01S` | None (Read-only) | **PASS** |
| **CLI-05** | `omenmon diag` | Diagnostic report bundle generation | Standard User | 0 | `# OmenMon Diagnostic Bundle`<br>`- OmenMon Reborn Version: v2.0.0`<br>`- OS: Windows`<br>Followed by complete baseboard & hardware probe | None (Read-only) | **PASS** |
| **CLI-06** | `omenmon bios` | Query BIOS status properties | Standard User | 0 | Queries `Win32_BaseBoard` cleanly. Styled table with `Baseboard Product: 8A4C`, `Manufacturer: HP`. Gracefully skips unprivileged WMI method queries without crashing. | None (Read-only) | **PASS** |
| **CLI-07** | `omenmon bios --fanmode performance` | Switch fan profile to Performance | Administrator | 0 | `Setting fan performance mode: Performance`<br>Invokes BIOS SMI mailbox command `0x20` type `0x1A` via WMI. | Safe operation | **PASS** |
| **CLI-08** | `omenmon bios --fanmode default` | Restore fan profile to Default | Administrator | 0 | `Setting fan performance mode: Default`<br>`Fan performance mode successfully updated.` | Safe restoration | **PASS** |
| **CLI-09** | `omenmon bios --fanmax true` | Emergency 100% max fan speed override | Administrator | 0 | `Setting maximum fan speed mode: true`<br>`Max fan mode updated.` Fans ramp up to maximum tachometer limit (~5800 RPM). | Safe operation | **PASS** |
| **CLI-10** | `omenmon bios --fanmax false` | Disable max fan override | Administrator | 0 | `Setting maximum fan speed mode: false`<br>`Max fan mode updated.` Fans decelerate to dynamic curve. | Safe restoration | **PASS** |
| **CLI-11** | `omenmon bios --backlight true` | Enable keyboard backlight | Administrator | 0 | `Setting keyboard backlight: On`<br>`Keyboard backlight updated.` | Safe operation | **PASS** |
| **CLI-12** | `omenmon bios --backlight false` | Disable keyboard backlight | Administrator | 0 | `Setting keyboard backlight: Off`<br>`Keyboard backlight updated.` | Safe restoration | **PASS** |
| **CLI-13** | `omenmon bios --color FF2A5F` | Set keyboard RGB lighting color | Administrator | 0 | `Applying static RGB color to all 4 zones: #FF2A5F`<br>Serializes `ColorTable` to BIOS WMI. | Safe operation | **PASS** |
| **CLI-14** | `omenmon -bios` | Legacy single-hyphen command normalization | Standard User | 0 | Normalized in `main.rs:18-26` to `omenmon bios`. Displays BIOS status table identically to `omenmon bios`. | None (Read-only) | **PASS** |
| **CLI-15** | `omenmon -bios fanmode=performance` | Legacy positional parameter syntax | Administrator | 0 | Normalized and parsed via `args.op`. Dispatches performance mode update cleanly. | Safe operation | **PASS** |
| **CLI-16** | `omenmon -bios fanmode=default` | Legacy positional parameter restoration | Administrator | 0 | Restores default fan curve mode via legacy syntax. | Safe restoration | **PASS** |
| **CLI-17** | `omenmon fan` | Display fan tachometers & speed levels | Standard User | 0 | Displays Fan 1 (CPU) and Fan 2 (GPU) RPM tachometers, speed levels, and temperatures. Detects Motherboard ID `8A4C`. | None (Read-only) | **PASS** |
| **CLI-18** | `omenmon fan --mode performance` | Set cooling profile via fan command | Administrator | 0 | `Setting fan performance mode: Performance`<br>`Fan performance mode updated.` | Safe operation | **PASS** |
| **CLI-19** | `omenmon fan --mode default` | Restore fan profile via fan command | Administrator | 0 | `Setting fan performance mode: Default`<br>`Fan performance mode updated.` | Safe restoration | **PASS** |
| **CLI-20** | `omenmon fan --max true` | Toggle max fan via fan command | Administrator | 0 | `Setting max fan: true`<br>`Max fan updated.` | Safe operation | **PASS** |
| **CLI-21** | `omenmon fan --max false` | Restore max fan via fan command | Administrator | 0 | `Setting max fan: false`<br>`Max fan updated.` | Safe restoration | **PASS** |
| **CLI-22** | `omenmon ec` | Full 256-byte EC memory dump | Administrator | 0 | Output displays complete 16x16 hex matrix grid with row headers (00 to F0) and column offsets (00 to 0F). When unprivileged, prints clean diagnostic note: `PawnIO driver open failed (hr=0x80070005)`. | None (Read-only) | **PASS** |
| **CLI-23** | `omenmon ec 0x57` | Read CPU temperature register (CPUT) | Administrator | 0 | `EC Register [0x57]: 0x32 (50 dec)` (temperature reading in degrees Celsius). | None (Read-only) | **PASS** |
| **CLI-24** | `omenmon ec 0xB0 --word` | Read 16-bit word fan RPM (RPM1) | Administrator | 0 | `EC Register [0xB0]: 0x0898 (2200 dec)` (RPM tachometer with torn-read validation). | None (Read-only) | **PASS** |
| **CLI-25** | `omenmon ec 0x34` | Read Fan 1 speed setpoint (SRP1) | Administrator | 0 | `EC Register [0x34]: 0x22 (34 dec)`. | None (Read-only) | **PASS** |
| **CLI-26** | `omenmon ecmon --interval 500` | Live EC monitor (with 2s bounded timeout) | Administrator | 0 | Starts live terminal monitor with ANSI clear screen `\x1B[2J\x1B[1;1H` and red delta diffs. Exits cleanly on process timeout or Ctrl+C. | None (Read-only) | **PASS\*** |
| **CLI-27** | `omenmon gui` | Launch or activate GUI window | Standard User | 0 | Checks `\\.\pipe\OmenMon_GUI_IPC`. Spawns `omenmon-gui.exe` as detached process or sends `"show"` command if already active. | IPC Dispatch | **PASS** |
| **CLI-28** | `omenmon gui --minimize` | Launch GUI directly to system tray | Standard User | 0 | Spawns with `--minimize` or sends `"minimize"` via named pipe. | IPC Dispatch | **PASS** |
| **CLI-29** | `omenmon gui --toggle` | Toggle GUI window visibility | Standard User | 0 | Sends `"toggle"` via named pipe to show/hide window. | IPC Dispatch | **PASS** |
| **CLI-30** | `omenmon --verbose probe` | Hardware probe with DEBUG logging | Standard User | 0 | Configures `tracing-subscriber` to `Level::DEBUG`. Emits debug logs for WMI COM initialization followed by Markdown probe report. | None (Read-only) | **PASS** |
| **CLI-31** | `omenmon probe --json` | JSON output flag verification | Standard User | 0 | Flag `-j`/`--json` is parsed by Clap, but ignored by command execution functions; output is rendered as Markdown. (Catalogued in Issue BUG-01). | Usability / Output | **FAIL (BUG-01)** |
| **CLI-32** | `omenmon bios --fanmode invalid_mode` | Invalid fan mode argument handling | Standard User | 0 | Output: `Unknown fan mode: 'invalid_mode'. Valid modes: default, performance, cool, quiet`. Safe error message, but improperly returns Exit Code 0 (Catalogued in BUG-10 and CLI-42). | Scriptability / Exit Code | **FAIL (BUG-10)** |
| **CLI-33** | `omenmon ec invalid_reg` | Malformed register hex address | Standard User | 1 | Output: `Error: Invalid number: invalid digit found in string`. Clean exit code 1. | None (Safe Error) | **PASS** |
| **CLI-34** | `omenmon unrecognized_cmd` | Unrecognized subcommand rejection | Standard User | 2 | Output: `error: unrecognized subcommand 'unrecognized_cmd'`. Exit code 2. | None (Safe Error) | **PASS** |
| **CLI-35** | `omenmon ec 999999` | Adversarial decimal EC address boundary probe | Standard User | 0 | Input `999999` (`0x0F423F`) silently truncates via `reg as u8` to `63` (`0x3F`). Command reads EC register `0x3F` while printing formatted label `EC Register [0xF423F]`. No error is raised. | Hardware Safety (Silent Aliasing) | **FAIL (BUG-07)** |
| **CLI-36** | `omenmon ec 0x100` | Adversarial hex EC address boundary probe (>0xFF) | Standard User | 0 | Input `0x100` silently truncates via `reg as u8` to `0x00`. Reads register `0x00` instead of rejecting the out-of-range address. | Hardware Safety (Silent Aliasing) | **FAIL (BUG-07)** |
| **CLI-37** | `omenmon ec 0xFF --word` | Boundary 16-bit word read spanning beyond 256-byte limit | Standard User | 0 | Reads high byte from `0xFF` and wraps low byte to `0x00` via `wrapping_add(1)` without verifying that a 16-bit word spans beyond the 256-byte EC boundary. | Hardware Safety (Address Wrap) | **FAIL (BUG-07)** |
| **CLI-38** | `omenmon -v -bios` | Flag-preceded legacy command normalization | Standard User | 2 | Normalization logic in `main.rs:18` checks only `raw_args[1]`. When preceded by `-v`, `raw_args[1]` is `"-v"`, leaving `raw_args[2]` (`"-bios"`) unnormalized. Clap crashes with `error: unexpected argument '-b' found` (Exit Code 2). | Usability / Normalization | **FAIL (BUG-08)** |
| **CLI-39** | `omenmon --verbose -bios` | Double-hyphen global flag preceding legacy command | Standard User | 2 | `raw_args[1].starts_with("--")` condition causes normalization to be skipped entirely. Fails in Clap with `error: unexpected argument '-bios' found` (Exit Code 2). | Usability / Normalization | **FAIL (BUG-08)** |
| **CLI-40** | `omenmon bios --fanlevel 35,abc` | Malformed non-numeric fan level input | Administrator | 0 | String `"abc"` fails `u8` parsing; function has no `else` error branch. Silently exits with code 0 without applying changes or notifying user. | Correctness / Scriptability | **FAIL (BUG-09)** |
| **CLI-41** | `omenmon bios --color FF0000:00FF00` | Incomplete 2-zone color input (expects 1 or 4 zones) | Administrator | 0 | Parsing logic only evaluates `parts.len() == 1` or `parts.len() == 4`. 2-zone input matches neither; silently ignored without error, returning exit code 0. | Correctness / Scriptability | **FAIL (BUG-09)** |
| **CLI-42** | `omenmon bios --fanmode invalid_mode` | Subcommand validation failure exit code check | Standard User | 0 | Emits `Unknown fan mode: 'invalid_mode'` to stderr, but function returns `Ok(())` (Exit Code 0). Automated scripts relying on exit codes cannot detect operation failure. | Scriptability / CI Integration | **FAIL (BUG-10)** |

*\*Note on CLI-26: Live monitoring requires manual Ctrl+C or process cancellation due to unbounded loop BUG-02.*

### 3.1 Verification of Hardware Safety & Boundary Quarantine
To ensure host hardware stability and protect against register corruption on the HP Omen 16 (8A4C), hazardous commands were strictly quarantined and prohibited during hardware testing:
1. `omenmon ec <reg>=<val>` (Arbitrary EC register write): **Prohibited on physical hardware**. Static and empirical analysis of `crates/omenmon-cli/src/commands/ec.rs:22-31` revealed that an out-of-bounds address (e.g. `omenmon ec 0x100=0x05`) is silently cast via `reg as u8` to `0x00`. **This confirms that issuing an out-of-bounds register write would directly overwrite register 0x00**, risking severe hardware corruption. Strict input boundary validation (BUG-07) is a mandatory hardware safety prerequisite.
2. `omenmon bios --gpumode <hybrid|discrete|optimus>`: **Prohibited during testing**. Modifies physical display multiplexer routing in BIOS NVRAM, which requires an OS reboot and alters system display routing.
3. `omenmon bios --pl1 <watts>` / `--pl4 <watts>`: **Prohibited during testing**. Modifies processor package power clamp thresholds.
4. `omenmon bios --xmp <bool>`: **Prohibited during testing**. Modifies memory overclocking profiles.

---

## 4. Slint GUI Verification Checklist (`omenmon-gui.exe`)

The Slint GUI application (`crates/omenmon-gui`, binary `omenmon-gui.exe`, UI markup `ui/main.slint`) was inspected and verified on the host environment:

### 4.1 Visual Rendering & Layout Hierarchy
- [x] **Initial Window Dimensions:** Launches at preferred size `960px x 640px`. Enforces minimum constraints (`min-width: 860px`, `min-height: 580px`). Window layout responds cleanly without content clipping when resized to 1920x1080 resolution.
- [x] **Dark Color Palette Fidelity:**
  - Background surface: Deep dark `#0d0f14`
  - Sidebar navigation panel: Elevated `#12141c` with subtle `#1e2230` border
  - Card surfaces: Panel dark `#151822` with `#232838` outline borders
  - Primary accents: Vibrant Omen Red `#ff2a5f`, Cyan `#00e5ff`, Purple `#8b5cf6`, Emerald `#10b981`, Amber `#f59e0b`
- [x] **Typography & Hierarchy:** Standard Segoe UI typography renders crisply across high-DPI scaling. Header badges, values, unit labels, and subtitles maintain aligned padding.
- [x] **Motherboard Chip Indicator:** Displays `Board: 8A4C` dynamically with privilege badge: `ADMIN` in green (`#10b981`) when elevated, or `USER` in amber (`#f59e0b`) when non-elevated.
- [x] **Gauges & Stat Cards (Tab 0 - Dashboard):**
  - **CPU Temperature StatCard:** Displays numeric temperature (°C), progress bar animated over 250ms, and "Package Thermal Sensor" subtitle.
  - **GPU Temperature StatCard:** Displays discrete GPU temperature (°C) with cyan accent.
  - **CPU Fan Speed StatCard:** RPM tachometer scaled against 6000 RPM maximum.
  - **GPU Fan Speed StatCard:** Second fan tachometer with matching scale and smooth transitions.
  - *(Caveat / Performance Note: Synchronous EC polling on the Slint main thread during gauge refresh can induce micro-stutters during heavy EC bus traffic. See BUG-13)*.
- [x] **Cooling Mode Buttons:**
  - `Auto / Default`: Highlights active state with `#ff2a5f` accent when active.
  - `Performance`: Activates performance cooling profile.
  - `Quiet / Cool`: Activates acoustic-first profile.
  - `Max Fans (100%)`: Emergency full-throttle override button.
  - `Manual Fan Target Level`: Slider (0% to 100%) updates setpoints.
- [x] **Navigation Tab Switching (6 Tabs Verified):**
  - **Tab 0 (`⚡ Dashboard`):** Thermals, tachometers, cooling modes, and manual slider.
  - **Tab 1 (`📈 Fan Curves`):** 4 thermal setpoint cards (40°C: 25%, 55°C: 45%, 70°C: 70%, 85°C: 100%), "Apply Custom Curve", and "Reset to HP Factory Curve".
  - **Tab 2 (`🚀 Power & GPU`):** CPU PL1 slider (25W-125W), CPU PL4 slider (45W-200W), BIOS power limits button, GPU mode selector (`Hybrid` vs `Discrete Only`).
  - **Tab 3 (`🎨 RGB Lighting`):** Backlight toggle switch, 4 zone selector buttons (WASD, Left, Right, Numpad), and 6 preset color swatches. *(See Issue BUG-03)*.
  - **Tab 4 (`🔍 EC Registers`):** Descriptive informational card detailing ACPI EC memory and register highlights (0x57 CPUT, 0xB0-0xB3 Fan RPMs). *(See Issue BUG-04)*.
  - **Tab 5 (`⚙️ Settings & Guards`):** Toggle switches for Battery-Glitch Guard, AC-Flicker Debounce Guard, Minimize to Tray on Close, and Start Minimized with Windows.

### 4.2 System Tray Integration & Menus
- [x] **Tray Icon Asset:** High-resolution Omen diamond logo loaded from `resources/IconTray.ico` rendered in the Windows Notification Area.
- [x] **Dynamic Tooltip:** Updates every 1000ms via `HardwareStats` polling:
  `OmenMon: CPU <temp>°C | GPU <temp>°C | Fan <rpm> RPM`
- [x] **Left-Click Tray Action:** Left-clicking tray icon triggers `toggle_tray_window()`, alternating window between hidden and visible/restored. *(Latency up to 1000ms due to 1-second polling timer, see BUG-05. Window lookup relies on title searching via `FindWindowW`, see BUG-14)*.
- [x] **Right-Click Context Menu (`muda`):**
  - `Show OmenMon Dashboard`: Restores window and brings to foreground.
  - `Cooling Profiles` Submenu:
    - `Auto / Default`: Sets auto fan mode.
    - `Performance`: Sets performance mode.
    - `Quiet / Cool`: Sets quiet mode.
    - `Max Fans (100%)`: Toggles 100% fan throttle.
  - `Toggle Keyboard Backlight`: Toggles keyboard backlight on/off.
  - `Exit OmenMon`: Calls `slint::quit_event_loop()`, releasing mutex and closing named pipe cleanly.

### 4.3 Named Pipe IPC & Single-Instance Mutex Concurrency
- [x] **Named Pipe Server (`\\.\pipe\OmenMon_GUI_IPC`):**
  - Duplex message-mode named pipe listens for incoming commands: `show`, `hide`, `toggle`, `minimize`, `quit`, `fanmode=<mode>`, `fanmax=<bool>`.
  - Dispatches commands to the Slint GUI thread via thread-safe `slint::invoke_from_event_loop`.
  - **Architectural Caveat (BUG-12):** The server explicitly calls `CloseHandle(pipe_handle)` on every connection lifecycle in `ipc.rs:127`. In the gap between `CloseHandle` and `CreateNamedPipeW`, the named pipe ceases to exist in the Windows Object Manager. Rapid CLI invocations fail to open the pipe without retries, mistakenly assuming the GUI is inactive and triggering launch fall-through.
  - **Protocol Caveat (BUG-15):** In `ipc.rs:113`, the IPC server unconditionally transmits `b"OK\n"` to clients even when the received command string is unknown or malformed (`IpcCommand::Unknown`).
- [x] **Single-Instance Mutex Enforcement (`Global\OmenMon_GUI_Mutex`):**
  - Uses Windows Named Mutex `Global\OmenMon_GUI_Mutex` to detect running instances.
  - **Critical Concurrency Bypass Vulnerability (BUG-11):** In `crates/omenmon-gui/src/main.rs:94-110`, when `already_running == true`, the process executes `if send_ipc_command_and_exit(cmd) { return Ok(()); }`. If `send_ipc_command_and_exit` returns `false` (which occurs if the primary GUI is starting up, or is in the named pipe recreation gap, or has hung), the function does NOT exit. Execution falls through to `MainWindow::new()?`, creating a **duplicate concurrent GUI process**. This results in competing tray icons, dual windows, and conflicting background hardware polling threads competing for `Global\Access_EC`.
- [x] **CLI-to-GUI Inter-Process Communication:**
  - Running `omenmon.exe gui --toggle` while GUI is active transmits `"toggle"` over named pipe, toggling window visibility.
  - Running `omenmon.exe gui --minimize` docks running GUI to the system tray.

---

## 5. Discovered Issues & Bug Reproduction Matrix

The following 15 issues and behavior discrepancies were catalogued and verified during hardware and adversarial testing:

| Bug ID | Severity | Component | Summary | Reproduction Steps | Expected Behavior | Actual Behavior | Root Cause & Remediation |
|---|---|---|---|---|---|---|---|
| **BUG-01** | **Medium** | CLI | `--json` (`-j`) command line argument parsed but ignored across all subcommands | 1. Run `omenmon -j probe` or `omenmon probe --json`<br>2. Run `omenmon -j fan` | Outputs structured, machine-readable JSON telemetry | Outputs standard Markdown or formatted ANSI tables; `--json` flag has no effect | `crates/omenmon-cli/src/main.rs:40-96` parses `cli.json` into `args.rs` but never passes the flag to `execute_bios_command`, `execute_fan_command`, `execute_probe_command`, etc. **Fix:** Pass `json: bool` to subcommand handlers and emit `serde_json::to_string_pretty`. |
| **BUG-02** | **Low / Enhancement** | CLI | `omenmon ecmon` runs unbounded infinite loop without count or timeout option | 1. Run `omenmon ecmon --interval 1000` from automated script or non-interactive terminal | CLI should support `--count <N>` or `--timeout <sec>` to exit cleanly after specified iterations | Loops infinitely `loop { ... }` until manual `Ctrl+C` interrupt, causing automated test runners or scripts to hang | `crates/omenmon-cli/src/commands/ecmon.rs:19` contains unconditional `loop`. **Fix:** Add optional `#[arg(short, long)] count: Option<usize>` and `timeout: Option<u64>` to `EcmonArgs`. |
| **BUG-03** | **Low / UI State** | GUI | RGB lighting zone color overwrite and Slint UI color swatch desynchronization | 1. Launch `omenmon-gui.exe`<br>2. Navigate to `RGB Lighting` tab<br>3. Select `Zone 2 (Left)` and click Cyan swatch<br>4. Inspect zone colors | Setting Zone 2 color should preserve Zone 1, Zone 3, and Zone 4 existing colors, and update UI swatch display | Other zones are reset to default/black because `ColorTable::default()` is generated on each update. Furthermore, clicking color presets does not update `root.zoneX-color` properties in Slint UI | In `crates/omenmon-gui/src/state.rs:181`, `apply_lighting` creates a new `ColorTable::default()` on every invocation instead of reading current zone state. In `ui/main.slint:850-873`, click handlers do not set `root.zoneX-color`. **Fix:** Store persistent `ColorTable` in `HardwareManager` and bind Slint zone color properties. |
| **BUG-04** | **Low / Enhancement** | GUI | Tab 4 (EC Registers) lacks interactive 16x16 hex grid | 1. Launch `omenmon-gui.exe`<br>2. Click `EC Registers` tab (Tab 4) | Displays live 16x16 hex matrix grid with highlighted changed registers (similar to `omenmon ec`) | Displays static informational text card and reference bullets; no hex grid is rendered | `ui/main.slint:3-8` defines `struct HexByte`, but lines 878-914 never instantiate a grid or table view. **Fix:** Implement a 16x16 grid repeater in `ui/main.slint` bound to `[HexByte; 256]` in `HardwareManager`. |
| **BUG-05** | **Low / Usability** | GUI | System tray click response latency up to 1000ms | 1. Launch `omenmon-gui.exe`<br>2. Click tray icon in notification area to toggle window | Immediate window toggle upon mouse click | Noticeable delay (up to 1.0 second) between mouse click and window show/hide | `crates/omenmon-gui/src/main.rs:297` polls tray events inside `poller_timer`, which runs on a 1000ms period. **Fix:** Use a dedicated fast timer (e.g. 50ms) or dedicated event channel for tray event polling. |
| **BUG-06** | **Low / Usability** | GUI | Dual window decoration inconsistency (OS frame vs in-app buttons) | 1. Launch `omenmon-gui.exe`<br>2. Compare top OS window frame with internal header buttons<br>3. Click OS minimize vs in-app minimize<br>4. Click OS close vs in-app close | Unified window behavior matching application preferences | OS minimize button minimizes to Windows taskbar; in-app minimize button docks to system tray. OS close button exits process immediately, bypassing "Minimize to tray on close" setting | `MainWindow` in `ui/main.slint:178` inherits `Window` without `no-frame: true`, while lines 426-463 implement custom minimize and close buttons. **Fix:** Set `no-frame: true` on `MainWindow` or intercept Win32 `WM_CLOSE`/`WM_SYSCOMMAND` messages. |
| **BUG-07** | **High / Hardware Safety (RELEASE BLOCKER)** | CLI | Silent EC register address integer truncation and aliasing (`omenmon ec 999999` wraps to 0x3F; `ec 0x100=val` writes to 0x00) | 1. Run `omenmon ec 999999`<br>2. Run `omenmon ec 0x100`<br>3. Run `omenmon ec 0xFF --word`<br>4. Inspect `commands/ec.rs:22-31` for write operation `0x100=0x05` | Application should strictly validate that register addresses are `<= 0xFF` (and `<= 0xFE` for 16-bit word reads), rejecting out-of-bounds addresses with an error and exit code 1 | `parse_hex_or_dec` parses input as `u32`, and the code performs an unchecked `reg as u8` cast. Address `999999` (`0x0F423F`) truncates to `0x3F` (63 dec), reading register `0x3F` while claiming to read `0xF423F`. Address `0x100` truncates to `0x00`. During write operations (`ec <reg>=<val>`), `0x100=val` truncates to write register `0x00`, posing a severe risk of hardware corruption. Word read at `0xFF` wraps to `0x00` via `wrapping_add(1)` | In `crates/omenmon-cli/src/commands/ec.rs:22-31, 38-45, 57-64`, register addresses are cast with `as u8` without range verification. **Fix:** Enforce boundary checks: `if reg > 0xFF { anyhow::bail!("Register address 0x{:X} out of range (0x00-0xFF)", reg); }`. For word reads: `if word && reg > 0xFE { anyhow::bail!("16-bit word read at 0x{:X} exceeds 256-byte EC boundary", reg); }`. Validate write value: `if val > 0xFF { anyhow::bail!("Byte value 0x{:X} out of range (0x00-0xFF)", val); }`. |
| **BUG-08** | **Medium** | CLI | Legacy argument normalization ordering vulnerability (`omenmon -v -bios` crashes with exit code 2) | 1. Run `omenmon -v -bios`<br>2. Run `omenmon -j -fan`<br>3. Run `omenmon --verbose -bios` | Legacy single-hyphen subcommands (`-bios`, `-fan`, etc.) should be normalized to standard Clap subcommands regardless of preceding global flags | Normalization logic in `main.rs:18` checks only `raw_args[1]`. If preceded by `-v`, `raw_args[1]` is `"-v"`, leaving `raw_args[2]` (`"-bios"`) unnormalized. Clap interprets `-bios` as chained short flags `-b`, `-i`, `-o`, `-s` and crashes with `error: unexpected argument '-b' found` (Exit Code 2). Preceding `--verbose` skips normalization entirely due to `!raw_args[1].starts_with("--")` | In `crates/omenmon-cli/src/main.rs:17-26`, normalization inspects only index 1 of `raw_args`. **Fix:** Iterate over all positional elements in `raw_args`, converting any matching token (`-bios`, `-ec`, `-ecmon`, `-fan`, `-probe`, `-diag`, `-gui`) to its normalized subcommand name. |
| **BUG-09** | **Medium** | CLI | Silent discarding of malformed fan level and color inputs (`--fanlevel 35,abc` or incomplete hex strings ignored) | 1. Run `omenmon bios --fanlevel 35,abc`<br>2. Run `omenmon bios --color FF0000:00FF00` | Command should validate syntax and return an explicit error message and non-zero exit code if arguments cannot be parsed | Function silently ignores invalid inputs, applies no hardware changes, and returns `Ok(())` (Exit Code 0), misleading users into believing the setting succeeded | In `crates/omenmon-cli/src/commands/bios.rs:54-69`, `(parts[0].parse::<u8>(), parts[1].parse::<u8>())` lacks an `else` branch for parse failures. In lines 96-121, `--color` only checks `parts.len() == 1` or `parts.len() == 4`; any 2- or 3-zone input matches neither branch and is silently ignored. **Fix:** Add `else` branches returning `anyhow::bail!` with explicit syntax error messages. |
| **BUG-10** | **Low** | CLI | Subcommand validation failures return Exit Code 0 | 1. Run `omenmon bios --fanmode invalid_mode`<br>2. Run `omenmon bios --gpumode invalid_mode`<br>3. Check `$LASTEXITCODE` in PowerShell | Argument validation failure should result in a non-zero exit code (e.g. 1) to notify automated scripts of failure | Error message is printed to `stderr`, but execution continues and returns `Ok(())` with exit code 0 | In `crates/omenmon-cli/src/commands/bios.rs:39, 66, 80, 107`, validation branches call `eprintln!` and then fall through to return `Ok(())`. **Fix:** Replace `eprintln!` with `anyhow::bail!("Unknown fan mode: '{}'...", mode_str)` so `main()` terminates with exit code 1. |
| **BUG-11** | **High / Concurrency (RELEASE BLOCKER)** | GUI | Single-instance mutex process bypass (`main.rs:94-110` fall-through creates duplicate GUI processes) | 1. Launch `omenmon-gui.exe`<br>2. Launch a secondary GUI instance while primary is initializing or during pipe recreation window<br>3. Inspect Windows Task Manager and system tray | Secondary instance should detect mutex `Global\OmenMon_GUI_Mutex`, attempt IPC command, and unconditionally terminate | If `send_ipc_command_and_exit(cmd)` returns `false` (due to pipe recreation gap or initialization lag), execution falls through to `let main_window = MainWindow::new()?;`. A duplicate GUI process launches, creating dual windows, competing tray icons, and competing hardware polling threads querying the EC over LPC simultaneously | In `crates/omenmon-gui/src/main.rs:94-110`, the `if already_running` block lacks an unconditional termination guard. **Fix:** When `already_running` is true, if IPC dispatch fails, log an error or retry, but unconditionally call `std::process::exit(0)` or `return Ok(())` to prevent launching a duplicate window. |
| **BUG-12** | **Medium** | GUI / IPC | Named pipe handle recreation destruction window (`ipc.rs:69-128`) causes dropped commands and false duplicate launches | 1. Launch `omenmon-gui.exe`<br>2. Issue rapid CLI commands (e.g. `omenmon gui --toggle` in rapid succession) | Named pipe should continuously accept incoming connections without dropped requests | Server calls `CloseHandle(pipe_handle)` on every connection lifecycle in `ipc.rs:127`. In the gap between `CloseHandle` and `CreateNamedPipeW`, the pipe does not exist. Rapid CLI invocations fail to open the pipe, assume GUI is not running (`"OmenMon GUI is not running. Launching new instance..."`), and trigger duplicate GUI launches via BUG-11 | In `crates/omenmon-gui/src/ipc.rs:69-128`, `CloseHandle` is placed inside the client connection loop. In `crates/omenmon-cli/src/commands/gui.rs:6-18`, client uses `std::fs::OpenOptions::open` without retry or `WaitNamedPipe`. **Fix:** Keep the pipe handle open across connections using `DisconnectNamedPipe` instead of `CloseHandle`. In CLI, call `WaitNamedPipe` with exponential backoff before failing. |
| **BUG-13** | **Medium** | GUI | Synchronous hardware EC polling on Slint main UI event thread (`main.rs:266`) causes micro-stutter | 1. Launch `omenmon-gui.exe`<br>2. Monitor UI responsiveness during tab transitions or window dragging while hardware polling runs | Main UI thread remains responsive at 60 FPS independent of hardware bus latency | `hw_clone.poll_hardware()` executes directly inside `poller_timer` on the Slint main thread. It performs multiple LPC port reads (`0x62`/`0x66`) while acquiring `Global\Access_EC`. Under bus contention or ACPI SMI latency, the Slint event loop freezes, causing perceptible UI animation stutter | In `crates/omenmon-gui/src/main.rs:266-268`, hardware I/O is synchronously executed within the Slint UI timer callback. **Fix:** Offload `poll_hardware()` to a dedicated background worker thread and dispatch telemetry updates to Slint via `slint::invoke_from_event_loop`. |
| **BUG-14** | **Low** | GUI | Global desktop window resolution via `FindWindowW` (`main.rs:20-31`) | 1. Launch `omenmon-gui.exe`<br>2. Run third-party utility with matching title or change window title string<br>3. Attempt tray show/hide or CLI toggle | Window show/hide should reliably reference the application's native window instance | Window handle lookup uses `FindWindowW(None, *WINDOW_TITLE)`, searching all desktop top-level windows by title `"OmenMon Reborn v2.0.0"`. If title is changed, localized, or shadowed, window restore and toggle fail | In `crates/omenmon-gui/src/main.rs:20-31`, window resolution is decoupled from the Slint window hierarchy. **Fix:** Store the native Win32 `HWND` directly upon window creation (via `main_window.window().window_handle()`) or manage visibility directly through Slint window state APIs. |
| **BUG-15** | **Low** | GUI / IPC | IPC server unconditionally responds `OK\n` to invalid commands (`ipc.rs:113`) | 1. Send malformed command string (e.g. `invalid_cmd_test_xyz\n`) to `\\.\pipe\OmenMon_GUI_IPC`<br>2. Inspect server response | Server should return an error response (e.g. `ERR: Unknown command\n`) to notify client of invalid command | Server responds with `b"OK\n"`, masking the invalid command error from client scripts | In `crates/omenmon-gui/src/ipc.rs:48, 113-122`, `IpcCommand::Unknown(cmd)` is logged, but the server unconditionally writes `b"OK\n"` to the pipe handle. **Fix:** Check command validity in `handle_client` and return `b"ERR: Unknown command\n"` when unrecognized. |

---

## 6. Pre-Release Readiness Assessment

### Overall Verdict: **RELEASE BLOCKED / CONDITIONAL UPON REMEDIATION OF RELEASE BLOCKERS**

Following comprehensive adversarial review and hardware stress verification, the pre-release readiness status has been updated to reflect the full catalog of **15 verified defects**:
- **Defect Inventory Summary:**
  - **High Severity (Release Blockers):** 2 issues (BUG-07, BUG-11)
  - **Medium Severity (Pre-Release Fixes):** 5 issues (BUG-01, BUG-08, BUG-09, BUG-12, BUG-13)
  - **Low Severity (Release Notes / Maintenance Backlog):** 8 issues (BUG-02, BUG-03, BUG-04, BUG-05, BUG-06, BUG-10, BUG-14, BUG-15)
  - **Total Catalogued Defects:** **15**

---

### 6.1 Release Blockers (Mandatory Fixes Prior to Candidate Release)

1. **BUG-07 (High Severity — Hardware Safety): Silent EC Register Address Integer Truncation**
   - **Risk Assessment:** `crates/omenmon-cli/src/commands/ec.rs` silently truncates 32-bit register inputs via unchecked `reg as u8` casts. Input `999999` reads register `0x3F`, and input `0x100` reads register `0x00`. In write operations (`ec <reg>=<val>`), issuing `0x100=val` writes directly to EC register `0x00`, risking physical corruption of battery, thermal, or ACPI power configuration.
   - **Remediation Requirement:** Must add strict range validation (`if reg > 0xFF`, `if word && reg > 0xFE`, `if val > 0xFF`) returning `anyhow::bail!` before any hardware driver calls are executed.

2. **BUG-11 (High Severity — Concurrency & Process Integrity): Single-Instance Mutex Process Bypass**
   - **Risk Assessment:** In `crates/omenmon-gui/src/main.rs:94-110`, when the single-instance mutex detects an existing instance (`already_running == true`), failure of `send_ipc_command_and_exit` causes execution to fall through to `MainWindow::new()?`. This spawns duplicate concurrent GUI processes with competing system tray icons, dual windows, and conflicting background polling threads competing for the ACPI EC mutex `Global\Access_EC`.
   - **Remediation Requirement:** Add an unconditional exit guard (`std::process::exit(0)` or `return Ok(())`) within the `if already_running` branch so that a secondary process can never proceed to initialize UI windows or hardware polling.

---

### 6.2 Pre-Release Improvements (Recommended Prior to General Availability)

1. **BUG-01 (Medium Severity): `--json` Flag Passthrough**
   - Forward `cli.json` to all subcommand execution handlers in `main.rs` and serialize structured outputs using `serde_json::to_string_pretty`.
2. **BUG-08 (Medium Severity): Legacy Argument Normalization Ordering**
   - Update `main.rs` normalization loop to inspect all command-line tokens, ensuring `omenmon -v -bios` and `omenmon --verbose -bios` correctly dispatch to the `bios` subcommand.
3. **BUG-09 (Medium Severity): Malformed Input Reporting for Bios Parameters**
   - Implement explicit error handling in `commands/bios.rs` to return `anyhow::bail!` with actionable syntax feedback when `--fanlevel` or `--color` parameters are malformed.
4. **BUG-12 (Medium Severity): Persistent Named Pipe Handle Lifecycle**
   - Refactor `ipc.rs` to keep the pipe handle open across client connections using `DisconnectNamedPipe` instead of destroying the pipe with `CloseHandle`. Add client retry logic with `WaitNamedPipe` in `omenmon-cli`.
5. **BUG-13 (Medium Severity): Decouple Hardware EC Polling from Slint UI Thread**
   - Move `poll_hardware()` to a dedicated background thread to prevent ACPI EC bus latencies from stalling the Slint event loop and causing UI micro-stutters.

---

### 6.3 Standard Release Notes & Maintenance Backlog (Acceptable for Initial Release with Documentation)

The following low-severity issues do not compromise system stability or hardware safety and may be documented in the v2.0.0 release notes and scheduled for v2.0.1 / v2.1.0 maintenance releases:
- **BUG-02:** Add `--count` and `--timeout` parameters to `ecmon` for automated scripts.
- **BUG-03:** Retain multi-zone state in `ColorTable` and bind Slint swatch clicks to zone color properties.
- **BUG-04:** Implement 16x16 hex grid repeater view in Tab 4 (EC Registers).
- **BUG-05:** Reduce tray event polling interval from 1000ms to 50ms for snappier tray responsiveness.
- **BUG-06:** Consolidate window decorations by adding `no-frame: true` to Slint `MainWindow`.
- **BUG-10:** Return non-zero exit codes on subcommand argument validation errors.
- **BUG-14:** Manage window visibility via native Slint APIs rather than desktop title searching with `FindWindowW`.
- **BUG-15:** Return `ERR: Unknown command` instead of unconditional `OK\n` in Named Pipe IPC server.
