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
  - Skips freeze-prone BIOS operations (`get_gpu_power`, `set_gpu_power`, `get_fan_table`, `set_fan_table`, `get_throttling`, `has_overclock`, `has_memory_overclock`, `has_undervolt_bios`, `has_kbd_color_support`, `get_color_table`, `set_color_table`, `get_anim_table`, `set_anim_table`) with zero transport calls.
  - Emits `tracing::warn!` in `BiosSession::connect()` if `Win32_BaseBoard` lookup fails or yields an empty `board_id`.
- **Keyboard Lighting & ColorTable Fix**:
  - `ColorTable::from_bytes(&[])` returns `zone_count: 0` and `BiosSession::get_color_table()` returns `zone_count: 0` on `rc != 0 || data.is_empty()`, preventing false-positive `has_kbd_color_support()` on soft-failed BIOS responses (e.g., `rc = 4`).
  - `RgbColor::to_u32_rgb()` packs `0x00RRGGBB` alongside `to_u32_bgr()` (`0x00BBGGRR`).
- **Fan, Power & BiosCtl Parity**:
  - `set_gpu_power` preserves non-zero `peak_temperature` or defaults to `0x57` (87 °C) with a 200 ms double-write.
  - `set_max_fan` and `set_fan_table` perform readback verification and populate/clear independent warnings (`last_max_fan_warning` / `last_fan_table_warning`, exposed via `last_warning()`).
  - `set_fan_level` issues `0x10` fan-count ping before `0x2E`.
  - `FanTable` supports 42 levels (128-byte buffer) with clamping and structural `PartialEq`.
  - Implemented `get_adapter`, `get_born_date`, `get_anim_table`, `set_anim_table`, `get_fan_table`, `set_fan_table`, `get_fan_type`, `get_kbd_type`, `get_system_data`, and `FanMode::parse_str` (`boot`, `l0`–`l8`, OGH modes).
- **`WmiInfo` (`hw/wmi_info.rs`)**: Implements `WmiSysInfo` (`Win32_BaseBoard`, `Win32_BIOS`, `Win32_OperatingSystem`, `Win32_ComputerSystem`).

---

## 2. Completed Work (Milestone M2)

### 2.1 `OmenMon.xml` Database & Runtime Config (`config/{xml_schema.rs, models.rs, mod.rs}`)
- Replaced naive line-scanning with XXE-safe `quick-xml` parsing and serialization (`Event::DocType` explicitly rejected with `ConfigError::Parse`, and truncated/empty XML rejected on `Event::Eof` across `parse_omenmon_xml`, `parse_models_quick_xml`, and `parse_fan_profile_xml` so damaged side-by-side `OmenMon.xml` cleanly triggers fallback to the embedded 69-model DB).
- Side-by-side `<exe_dir>/OmenMon.xml` lookup (shared by both `omenmon.exe` and `omenmon-gui.exe`, not `with_extension("xml")`) with fallback to embedded `OmenMon.xml` (all **69** `<Model>` entries) and optional legacy `<exe_dir>/omenmon.toml` migration when `OmenMon.xml` is absent on disk.
- Added deterministic `load_from_path`, `save_to_path`, `from_xml_str`, `to_xml_string`, `export_fan_program`, and `import_fan_program` (`<OmenMonFanProfile>` with name deduplication).
- Full schema coverage: all `<Config>` scalar settings (including `<BiosHeartbeatIntervalMs>` roundtrip) + validation bounds (`BatteryGlitch*`, `AcFlicker*`, `ThermalPanic*` nonsensical-disable rule), `<ColorPresets>`, `<FanPrograms>`, `<KeyCustomAction>`, `<Temperature>` (9 sensors, self-closing and `<Sensor></Sensor>` forms, `TNT2–TNT5` default `Use = false`), `<Models>` (69 entries, case-insensitive lookup, `ManualValueOn`/`ManualValueOff` paired validation), `<CustomPreset>`, `<Messages>`, and optional unified `DeviceProfile` attributes (`RpmEncoding`, `MaxFanLevelSafe`, `SingleFan`, `TempPolicy`, `Capabilities`).

### 2.2 `AutoCal` XML & `KnownBoards` (`hw/autocal.rs`)
- Implemented XXE-safe `OmenMon-AutoCal.xml` load, save, and validation (`Event::DocType` and truncated/unclosed XML rejected).
- Preserves sidecar when transient `"?"` or empty `ProductId` is read; auto-deletes `OmenMon-AutoCal.xml` on:
  - `ProductId` mismatch
  - `>16B` offset distance collision on native boards
  - `KnownBoards` disagreement
  - `CollidesWithNativePreset`
- Primed all **61** C# `KnownBoards` entries (60 unique runtime keys, with `8E9A` resolving to `0x70`/`0x7E` `LittleEndian16`, `SingleFan = false` matching C# runtime and `OmenMon.xml`) plus `SingleFan` GPU mirroring (`8BB3`, `8BA9`, `8A50`).

### 2.3 Platform Engine, Safety Guards & Read-Only `AutoDetector` (`hw/{preset.rs, platform.rs, autodetector.rs}`)
- Refactored `Platform` to trait abstractions `pub bios: Option<Arc<dyn BiosClient>>` and `pub ec: Option<Arc<dyn EcIo>>` with `Platform::with_interfaces(...)` and `Platform::from_config_and_interfaces(...)` alongside `Platform::new()`.
- Wired resolution order: `OmenMon.xml` DB (case-insensitive) -> read-only `AutoDetector` -> `PlatformPreset::default_2022()`, plus `AutoCal` sidecar load + `KnownBoards` prime + `DeviceProfile` attributes.
- Implemented all 4 RPM encodings (`LittleEndian16`, `DirectMultiplier8`, `PeriodEncoded8` with `0` guard and `u16::MAX` saturation, `BiosLevelMirror`).
- Enforced `MaxOfCputAndWmi` in `get_cpu_temperature()` (Issue #97), strict sticky `GPTM` latch + `has_observed_gpu_temperature()` in `get_gpu_temperature()` without CPU fallback (Issue #66), all **23** `HasMaxFanFreeze` boards (`MAX_FAN_FREEZE_BOARDS`), `is_transcend_14`, `TNT2–TNT5` `Use = false` default in `get_max_temperature()`, and `FanLevelUseEc` / `FanLevelNeedManual` / `XFCD` (`countdown_reg`) + `get_manual`/`set_manual`/`get_fan_mode`/`set_fan_off`.
- Extended `AutoDetector` with strictly read-only `detect_from_ec(ec: &dyn EcIo, product_id: &str)` (single `ec.dump()`, zero writes) and `detect_and_persist(...)` (rejecting empty/`"?"` `product_id`).

### 2.4 M1 Challenger HAL Hardening (`hw/{ec.rs, bios.rs}`)
- `EmbeddedController::dump()` tracks `any_ok` and `first_err`, returning `Err` when 100% of EC reads fail.
- `EmbeddedController::notify_resume(u64::MAX)` uses `checked_add` with saturated long-duration fallback so it never panics and keeps `is_in_resume_grace() == true`.
- `BiosSession::get_backlight()` calls `self.check(rc, false)?` and requires `rc == 0 && !data.is_empty() && data[0] != Backlight::Off as u8 && data[0] != 0` so `(rc=4, [0,0,0,0])` returns `Ok(Backlight::Off)`; all 9 BIOS query helpers surface `rc = -1` (`BiosError::ClientException`).
- `BiosSession::set_fan_table()` skips early on `8E41` (`is_transcend_14()`) and maintains independent `last_max_fan_warning` / `last_fan_table_warning` fields so `set_max_fan(false)` never clears a `set_fan_table` warning.

### 2.5 Automated Verification Status (M2)
- `cargo check --offline --workspace --all-targets`: **pass** (0 errors).
- `cargo check --offline -p omenmon-core -p omenmon-cli -p omenmon-gui --all-targets`: **pass** (0 errors, 0 crate warnings).
- `cargo test --offline -p omenmon-core -p omenmon-cli -p omenmon-gui`: **103 passed, 0 failed, 3 ignored** (`omenmon-core`: 85 passed + 3 `#[ignore]` live-hardware tests; `omenmon-cli`: 12 passed; `omenmon-gui`: 6 passed).
- Outbound network telemetry: **none** (zero network crates or outbound sockets in workspace).

---

## 3. Key Improvements Over C# v1.x (Delivered & Planned)

| Area | C# v1.x | Rust v2.0.0 |
|---|---|---|
| Hardware testability | Direct static `Hw`/`Bios`/`Ec` coupling | Object-safe HAL traits (`EcIo`, `BiosClient`, `WmiSysInfo`, `PowerStatusSource`, `Clock`, `TaskSchedulerBackend`) enabling full mock verification |
| Platform engine & `AutoDetector` | `Platform` tightly coupled to static singletons | `Platform` wired to `Arc<dyn EcIo>` + `Arc<dyn BiosClient>` with deterministic DB -> AutoDetector -> default resolution and `AutoCal` priming |
| Model & XML configuration | 6 scattered per-board lists + fragile `XmlDocument` | XXE-safe `quick-xml` parser/writer with optional unified `DeviceProfile` attributes, shared `<exe_dir>/OmenMon.xml` across CLI/GUI, and legacy TOML migration |
| EC I/O error handling | Status/port errors could silently read `0` | Immediate `EcError` propagation (`read_io_port`/`write_io_port`), `dump()` 100%-failure error return, zero phantom `EcTrace` entries, `WaitTimeout` vs `TornRead` |
| Atomic 16-bit EC writes | Two separate lock acquisitions in `WriteWord` | Single `EC_LOCAL_LOCK` + `Global\Access_EC` hold across both bytes in `write_word` |
| Keyboard color & backlight | `ColorTable` indexed `data[0]` without soft-fail guard | `ColorTable::from_bytes(&[])`, `get_color_table`, and `get_backlight` guards prevent false-positive RGB/backlight detection on `rc != 0` / zeroed payloads |
| Memory & concurrency safety | WinForms + manual COM/GDI+ handle lifetimes | Rust ownership/RAII (`EcMutexGuard`, `EcQuietGuard`, `PawnIoDriver::drop`, null/empty `SAFEARRAY` guard) + pure synchronous threads + Slint UI |
| Packaging & runtime | .NET Framework 4.8 dependency | Native Windows x64 binary with embedded `LpcACPIEC.bin` and `OmenMon.xml` fallbacks |

---

## 4. Remaining Roadmap (Milestones M3–M6 & E2E Track)

- **E2E Testing Track (`crates/omenmon-e2e`)**:
  - Complete requirement-driven opaque-box E2E test suites (Tiers 1–4) exercising core engines, CLI verbs, and GUI/IPC contracts via mocked HAL backends.
- **Milestone M3 — Fan Curves, EcDiffScanner, PowerPolicy, Pipe & Task/WmiEvent**:
  - `FanCurve` / `FanProgram` engine (`ResolveWritableCeiling` 55->54, `TryBuildLevels`, `XFCD` countdown, `<OmenMonFanProfile>` XML import/export integration).
  - `EcDiffScanner` & Auto-Calibration sweep (3 RPM encodings, `WriteRegisters` exclusion, plateau detector, return-to-idle verification, `<100` freeze-safe sweep).
  - Unified `PowerPolicy` state machine (`BatteryGlitchGuard`, `AcFlickerGuard`, `BiosHeartbeatPauseOnBattery`, `DisplayOffKeepAwake`, `ThermalPanic`, `ResumeGracePeriod`).
  - Non-blocking multi-client `\\.\pipe\OmenMon_FanData` server (`{"cpu":<u32>,"gpu":<u32>}\n`), Windows Task Scheduler (`ITaskService`), and WMI event watcher (`hpqBEvnt` / `InternalMuxState`).
- **Milestone M4 — Full CLI Parity (`omenmon-cli`)**:
  - Chainable `-Bios`/`-Ec`/`-EcMon`/`-Prog`/`-Task`/`-Run`/`-Probe`/`-Diag`/`-Cal`/`-Gui` verbs + `clap` subcommands, global `--json`, serial redaction / `-WithSerial`.
- **Milestone M5 — Production Slint GUI (`omenmon-gui`)**:
  - Background `HardwareActor`, `MonitorSnapshot`, `WM_POWERBROADCAST`, instant tray wakeup, dynamic `IoMon.ttf` tray icon, full tray menu, `OmenMon_GUI_IPC`, Slint Main Window, Fan Curve Editor, AutoCal Wizard, EC Inspector, Settings/Guards, Unknown-Model prompt, Diag/About.
- **Milestone M6 — Final Release Gate**:
  - 100% E2E Tiers 1–4 pass, Tier 5 adversarial hardening, `cargo build --release` & `cargo test`, and independent parity & hardware-safety checklist sign-off.

---

## 5. Current Checkpoint & Resume Notes (`v2.0.0` in `OmenMon-Reborn-Rust`)

- **Committed Baseline**: `38cf65a` (`feat(m1,m2): sync hardened HAL, XML/AutoCal engine, and E2E harness`) on branch `v2.0.0`.
- **Unit Test Status**: `cargo test --offline -p omenmon-core -p omenmon-cli -p omenmon-gui` passes (**103 passed, 0 failed, 3 ignored**).
- **E2E Harness (`crates/omenmon-e2e`)**: Tiers 1–4 are in place (181 tests total; 5 expected pre-M3/M4 failures remain: `t4_009` `BIOS_LOCK` in `BiosSession::send_raw`, plus M4 CLI parity gaps `t1_058`, `t1_060`, `t2_051`, `t2_056`).
- **Next Steps to Resume**:
  1. **M3 (`omenmon-core`)**: Move `BIOS_LOCK` into `BiosSession::send_raw` (fixing `t4_009`); implement `hw/{fan_curve,fan_program,ec_diff}.rs`, `guards/policy.rs`, `ipc/fan_data.rs`, and `sys/{task_scheduler,wmi_event}.rs`.
  2. **M4 (`omenmon-cli`)**: Implement chainable single-dash verbs (`-Bios`, `-Ec`, `-EcMon`, `-Prog`, `-Task`, `-Run`, `-Probe`, `-Diag`, `-Cal`, `-Gui`), `--json`, default serial redaction (`--with-serial`), EC address bounds (`> 0xFF` / `0xFF --word`), and exact exit codes (`0/1/2/3/4`).
  3. **M5 (`omenmon-gui`)**: Implement `HardwareActor`, `WM_POWERBROADCAST` listener, `ab_glyph` + `IoMon.ttf` dynamic tray icon, full tray menu, hardened `OmenMon_GUI_IPC`, and full Slint UI panels.
  4. **M6**: Add Tier 5 adversarial E2E tests and run the release gate (`cargo build --offline --release --workspace` + full `cargo test --offline --workspace`).
