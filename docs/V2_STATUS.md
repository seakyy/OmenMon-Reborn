# OmenMon-Reborn v2.0.0 (Rust) — Implementation Status & Roadmap

This document tracks the v2.0.0 Rust rewrite on branch `v2.0.0` (`master` remains untouched at C# v1.6.2-reborn `64029f7`).

---

## 1. Completed Work (Milestone M1)

### 1.1 Repository & 4-Crate Workspace Setup
- Branched `v2.0.0` from `master` (`64029f769a459b7096fbf16eef18cab48c69ae2b`).
- Imported and restructured the Rust rewrite into a 4-member Cargo workspace (`Cargo.toml`, `Cargo.lock`):
  - `crates/omenmon-core` — Hardware Abstraction Layer (HAL), PawnIO/EC/WMI/BIOS backends, configuration, safety guards, and IPC foundations.
  - `crates/omenmon-cli` — Synchronous CLI application (resource/manifest paths remapped to `../../Resources/Icon.ico` and `../../OmenMon.manifest`).
  - `crates/omenmon-gui` — Slint desktop GUI and system tray (`Resources/IconTray.ico`).
  - `crates/omenmon-e2e` — Opaque-box end-to-end verification workspace crate (staged for the E2E testing track).
- Preserved canonical `OmenMon.xml`, `OmenMon.manifest`, `Resources/` (including signed `Resources/LpcACPIEC.bin`, `IoMon.ttf`, icons, and images), and documentation (`docs/`, `ARCHITECTURE.md`, `CLAUDE.md`, `CHANGELOG.md`).

### 1.2 Hardware Abstraction Layer (`omenmon-core::hw::traits`)
Defined object-safe trait boundaries for 100% deterministic mock testing without physical hardware or elevated privileges:
- `EcIo` (`read_byte`, `read_word`, `write_byte`, `write_word`, `dump`, `trace_snapshot`, `is_in_resume_grace`, `notify_resume`, `lock_timeout_count`)
- `BiosClient` (`board_id`, `send_raw`, `last_warning`, and all typed BIOS methods)
- `WmiSysInfo` (`get_baseboard`, `get_system_info`)
- `PowerStatusSource` (`Win32PowerStatusSource` + `PowerStatus`)
- `Clock` (`SystemClock` for deterministic timing in tests)
- `TaskSchedulerBackend` (`TaskKind`, `TaskStatus`)

### 1.3 PawnIO, Embedded Controller & Mutex Hardening (`hw/{pawnio,ec_mutex,ec,ec_trace}.rs`)
- **PawnIO (`hw/pawnio.rs`)**:
  - Uses `windows::Win32::Foundation::FreeLibrary` on every symbol/open/load failure and in `Drop`.
  - Resolves `PawnIOLib.dll` via sidecar -> `HKLM\SOFTWARE\PawnIO\InstallDir` -> Program Files, with NUL-safe UTF-16 registry decoding (`decode_reg_sz_utf16` with `.trim_end_matches('\0')`).
  - Implements `pawnio_version()` query and `LpcACPIEC.bin` sidecar -> embedded blob (`../../Resources/LpcACPIEC.bin`) fallback.
- **EC Mutex (`hw/ec_mutex.rs`)**:
  - Acquires `Global\Access_EC` via `CreateMutexW`; on `ERROR_ACCESS_DENIED`, opens existing mutex via `OpenMutexW(SYNCHRONIZATION_ACCESS_RIGHTS(SYNCHRONIZE.0), false, "Global\\Access_EC")` (matching C# `MutexRights.Synchronize`) before falling back to local `Access_EC`.
  - Handles `WAIT_ABANDONED` as acquired and provides thread-local RAII `EcQuietGuard` (`EC_LOCK_QUIET`).
- **EC Controller & Trace (`hw/ec.rs`, `hw/ec_trace.rs`)**:
  - Abstracted behind `EcPortIo` and `EcLockBackend` (`EmbeddedController::with_backends`).
  - Strict driver I/O error propagation in `wait_for_status`, `wait_write`, `wait_read`, `read_byte_internal`, and `write_byte_internal` (never swallows `read_io_port` / `write_io_port` failures, preventing phantom `EcTraceOp::Write` entries or false `Ok(())` returns).
  - Torn-read protection in `read_word`: requires two consecutive identical `read_word_internal` reads (`have_previous` resets on `Err`), distinguishes total `WaitTimeout` / driver I/O failures from `EcError::TornRead(register)`.
  - Single-lock atomic `write_word`: acquires `EC_LOCAL_LOCK` + `Global\Access_EC` once across both byte writes and records both `EcTraceOp::Write` entries only when both succeed.
  - Graduated backoff (`spin_loop` -> `yield_now` -> `sleep(1ms)`), 1024-entry `EcTrace` ring buffer, 15s resume grace window (`notify_resume` / `is_in_resume_grace`), and `lock_timeout_count` / `wait_read_fail_count` telemetry counters.

### 1.4 WMI BIOS (`hpqBIntM`), `bios_types` & `WmiInfo` (`hw/{bios,bios_types,wmi_info}.rs`)
- **`WmiBiosTransport`**: Queries `SELECT __RELPATH, InstanceName FROM hpqBIntM` with WMI-escaped fallback (`hpqBIntM.InstanceName="ACPI\\PNP0C14\\0_0"`), serializes calls under `BIOS_LOCK`, guards `get_bytes_from_variant` against empty/null `SAFEARRAY`s (`count == 0 || p_data.is_null()`), and uses `BiosTransport` for mockability.
- **Transcend 14 (`8E41`) Freeze Safety**:
  - Skips all 12 freeze-prone BIOS operations (`get_gpu_power`, `set_gpu_power`, `get_fan_table`, `get_throttling`, `has_overclock`, `has_memory_overclock`, `has_undervolt_bios`, `has_kbd_color_support`, `get_color_table`, `set_color_table`, `get_anim_table`, `set_anim_table`) with zero transport calls.
  - Emits `tracing::warn!` in `BiosSession::connect()` if `Win32_BaseBoard` lookup fails or yields an empty `board_id`.
- **Keyboard Lighting & ColorTable Fix**:
  - `ColorTable::from_bytes(&[])` returns `zone_count: 0` and `BiosSession::get_color_table()` returns `zone_count: 0` on `rc != 0 || data.is_empty()`, preventing false-positive `has_kbd_color_support()` on soft-failed BIOS responses (e.g., `rc = 4`).
  - `RgbColor::to_u32_rgb()` packs `0x00RRGGBB` alongside `to_u32_bgr()` (`0x00BBGGRR`).
- **Fan, Power & BiosCtl Parity**:
  - `set_gpu_power` preserves non-zero `peak_temperature` or defaults to `0x57` (87 °C) with a 200 ms double-write.
  - `set_max_fan` and `set_fan_table` perform readback verification and populate/clear `last_warning()`.
  - `set_fan_level` issues `0x10` fan-count ping before `0x2E`.
  - `FanTable` supports 42 levels (128-byte buffer) with clamping and structural `PartialEq`.
  - Implemented `get_adapter`, `get_born_date`, `get_anim_table`, `set_anim_table`, `get_fan_table`, `set_fan_table`, `get_fan_type`, `get_kbd_type`, `get_system_data`, and `FanMode::parse_str` (`boot`, `l0`–`l8`, OGH modes).
- **`WmiInfo` (`hw/wmi_info.rs`)**: Implements `WmiSysInfo` (`Win32_BaseBoard`, `Win32_BIOS`, `Win32_OperatingSystem`, `Win32_ComputerSystem`).

### 1.5 Automated Verification Status (M1)
- `cargo check --workspace --all-targets`: **pass** (0 Rust code errors/warnings).
- `cargo build --workspace`: **pass**.
- `cargo test --workspace`: **73 passed, 0 failed, 3 ignored** (`omenmon-core`: 54 passed + 3 `#[ignore]` live-hardware tests; `omenmon-cli`: 12 passed; `omenmon-gui`: 6 passed; `omenmon-e2e`: 1 passed).
- Outbound network telemetry: **none** (zero network crates or outbound sockets in workspace).

---

## 2. Key Improvements Over C# v1.x (Delivered & Planned)

| Area | C# v1.x | Rust v2.0.0 |
|---|---|---|
| Hardware testability | Direct static `Hw`/`Bios`/`Ec` coupling | Object-safe HAL traits (`EcIo`, `BiosClient`, `WmiSysInfo`, `PowerStatusSource`, `Clock`, `TaskSchedulerBackend`) enabling full mock verification |
| EC I/O error handling | Status/port errors could silently read `0` | Immediate `EcError` propagation (`read_io_port`/`write_io_port`), zero phantom `EcTrace` entries, `WaitTimeout` vs `TornRead` distinction |
| Atomic 16-bit EC writes | Two separate lock acquisitions in `WriteWord` | Single `EC_LOCAL_LOCK` + `Global\Access_EC` hold across both bytes in `write_word` |
| Keyboard color support | `ColorTable` indexed `data[0]` without soft-fail guard | `ColorTable::from_bytes(&[])` + `get_color_table` guard prevent false-positive RGB detection on `rc != 0` / empty payloads |
| Memory & concurrency safety | WinForms + manual COM/GDI+ handle lifetimes | Rust ownership/RAII (`EcMutexGuard`, `EcQuietGuard`, `PawnIoDriver::drop`, null/empty `SAFEARRAY` guard) + pure synchronous threads + Slint UI |
| Packaging & runtime | .NET Framework 4.8 dependency | Native Windows x64 binary with embedded `LpcACPIEC.bin` and `OmenMon.xml` fallbacks |

---

## 3. Remaining Roadmap (Milestones M2–M6 & E2E Track)

- **E2E Testing Track (`crates/omenmon-e2e`)**:
  - Build requirement-driven opaque-box E2E test suites (Tiers 1–4) exercising core engines, CLI verbs, and GUI/IPC contracts via mocked HAL backends.
- **Milestone M2 — Model DB, XML Config, AutoCal DB, Platform & AutoDetector**:
  - Full `quick-xml` XXE-safe parse/save parity for `OmenMon.xml` (69 `<Model>` entries, `<Config>`, `<FanPrograms>`, `<Temperature>`, unified `DeviceProfile`, legacy `omenmon.toml` import).
  - `OmenMon-AutoCal.xml` load/save/validation, `"?"` rejection, >16B collision auto-delete, 61 `KnownBoards`, `SingleFan` mirroring.
  - Platform engine (all 4 RPM encodings: `LE16`, `DirectMultiplier8`, `PeriodEncoded8`, `BiosLevelMirror`; `MaxOfCputAndWmi`; `GPTM` latch; 23 `HasMaxFanFreeze` boards; `TNT2–5` `Use=false` default) and read-only `AutoDetector`.
- **Milestone M3 — Fan Curves, EcDiffScanner, PowerPolicy, Pipe & Task/WmiEvent**:
  - `FanCurve` / `FanProgram` engine (`ResolveWritableCeiling` 55->54, `TryBuildLevels`, `XFCD` countdown, `<OmenMonFanProfile>` XML import/export).
  - `EcDiffScanner` & Auto-Calibration sweep (3 RPM encodings, `WriteRegisters` exclusion, plateau detector, return-to-idle verification, `<100` freeze-safe sweep).
  - Unified `PowerPolicy` state machine (`BatteryGlitchGuard`, `AcFlickerGuard`, `BiosHeartbeatPauseOnBattery`, `DisplayOffKeepAwake`, `ThermalPanic`, `ResumeGracePeriod`).
  - Non-blocking multi-client `\\.\pipe\OmenMon_FanData` server (`{"cpu":<u32>,"gpu":<u32>}\n`), Windows Task Scheduler (`ITaskService`), and WMI event watcher (`hpqBEvnt` / `InternalMuxState`).
- **Milestone M4 — Full CLI Parity (`omenmon-cli`)**:
  - Chainable `-Bios`/`-Ec`/`-EcMon`/`-Prog`/`-Task`/`-Run`/`-Probe`/`-Diag`/`-Cal`/`-Gui` verbs + `clap` subcommands, global `--json`, serial redaction / `-WithSerial`.
- **Milestone M5 — Production Slint GUI (`omenmon-gui`)**:
  - Background `HardwareActor`, `MonitorSnapshot`, `WM_POWERBROADCAST`, instant tray wakeup, dynamic `IoMon.ttf` tray icon, full tray menu, `OmenMon_GUI_IPC`, Slint Main Window, Fan Curve Editor, AutoCal Wizard, EC Inspector, Settings/Guards, Unknown-Model prompt, Diag/About.
- **Milestone M6 — Final Release Gate**:
  - 100% E2E Tiers 1–4 pass, Tier 5 adversarial hardening, `cargo build --release` & `cargo test`, and independent parity & hardware-safety checklist sign-off.
