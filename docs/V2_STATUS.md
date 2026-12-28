# OmenMon-Reborn v2.0.0 (Rust) — Implementation Status & Roadmap

This document tracks the v2.0.0 Rust rewrite on branch `v2.0.0-rust-enterprise` (`master` remains untouched at C# v1.6.2-reborn `64029f7`).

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

## 3. Completed Work (Milestones M3–M6)

### 3.1 Milestone M3 — Core Engines, OS Services, Battery Care & Diagnostics (`omenmon-core`)
- **Fan Curve & Program Engine (`hw/fan_curve.rs`, `hw/fan_program.rs`)**:
  - `FanCurve` step-wise floor evaluation with downward hysteresis and `resolve_writable_ceiling` enforcing the `54` ceiling across all **23** `MAX_FAN_FREEZE_BOARDS` (and `55` otherwise).
  - `FanProgramRunner` lifecycle (`run`, `update`, `suspend`, `resume`, `terminate`), `XFCD` countdown maintenance, AC/Battery alternate profile switching (`FanProgramDefaultAlt`), `FanProgramSharedTemperature`, and `ResumeGracePeriod` deferral.
- **Auto-Calibration Sweep & Heuristic Scanner (`hw/ec_diff_scanner.rs`)**:
  - `EcDiffScanner` freeze-safe sweep (`FREEZE_SAFE_TOP_PERCENT = 95`, strictly `< 100%` and zero `set_max_fan(true)` calls on all 23 freeze boards), plateau detection, return-to-idle verification pass, `WRITE_REGISTERS` exclusion, RAII `FanStateGuard` teardown on completion/error/cancellation, and Markdown calibration report + `OmenMon-AutoCal.xml` persistence.
- **Unified Power & Thermal Policy (`guards/{policy,battery,power,mod}.rs`)**:
  - `PowerPolicy` coordinating `BatteryGlitchGuard`, `AcFlickerGuard`, `ThermalPanicGuard` (with hysteresis and degenerate-threshold disable guard), `DisplayOffKeepAwakeGuard` (via shared `CoordinatedExecHub` over `ExecutionStateBackend`), `BiosHeartbeatPauseOnBattery`, and `ResumeGracePeriod`.
- **Win32 Named-Pipe Telemetry Server (`ipc/pipe.rs`)**:
  - Production overlapped multi-client `FanDataPipeServer` (`\\.\pipe\OmenMon_FanData`, configurable via `with_pipe_name` / `start_with_pipe_name`), line-delimited JSON `{"cpu":<u32>,"gpu":<u32>}\n`, cached snapshot delivery on connect, bounded write-timeout stalled-client pruning (`CancelIoEx`), and instant stop/Drop unblock.
- **OS Services, Battery Care & Diagnostics (`os/{display,task_scheduler,wmi_event,single_instance}.rs`, `hw/battery_care.rs`, `diag.rs`)**:
  - `Win32TaskScheduler` v1.2 XML generation (`Gui` with `<LogonTrigger>`, `Key`/`Mux` without), XML escaping, and locale-independent `<Settings><Enabled>` parsing.
  - `DisplayController` (`Win32DisplayController`), `WmiEventWatcher` (`hpqBEvnt` / `InternalMuxState`), and `SingleInstanceGuard`.
  - `BatteryCareClient` (`WmiBatteryCareClient` over `root\HP\InstrumentedBIOS` with `BatteryCareLimit` 50%/80%/100% and optional BIOS password, plus legacy `hpqBIntM` `0x24` helpers) replacing legacy root `BatteryManager.cs`.
  - `ProbeReport` and `DiagReport` Markdown/JSON builders with default baseboard serial redaction (`[REDACTED]`) and opt-in `-WithSerial`.

### 3.2 Milestone M4 — Full CLI Parity (`omenmon-cli`)
- Chainable legacy (`-Bios`, `-Ec`, `-EcMon`, `-Fan`, `-Prog`, `-Task`, `-Run`, `-Probe`, `-Diag`, `-Cal`, `-Gui`, `-BatCare`) and modern `clap` subcommands with global `--json` output, C# v1.6.2 exit code parity (`0`..`4`), serial redaction / `-WithSerial`, and injectable HAL for headless CLI unit tests (**39 passed, 0 failed**).

### 3.3 Milestone M5 — Production Slint Desktop GUI (`omenmon-gui`)
- Dedicated MTA `HardwareActor` (`src/actor.rs`, `src/state.rs`) owning all WMI/EC/BIOS/Pipe I/O with injectable `ActorDeps`, manual fan slider `0..=100%` -> `0..=resolve_writable_ceiling` (`54`/`55`) scaling, 4-zone RGB HP canonical order preservation (`0=Right, 1=Mid, 2=Left, 3=WASD`), read-then-toggle keyboard backlight, Win32 `TokenElevation` `is_admin`, `WM_POWERBROADCAST` `Suspend`/`Resume(15s)`/`AcChange`, persistent `OmenMon.xml` updates, and Win32 clipboard export.
- Overlapped Win32 duplex named-pipe `IpcServer` (`\\.\pipe\OmenMon_GUI_IPC`, `with_pipe_name`, `OK\n`/`ERR:...\n` replies, instant `stop()`/`Drop`).
- Dynamic `IoMon.ttf` + `ab_glyph` RGBA temperature tray icon (`src/tray_icon_gen.rs`, `src/tray.rs`) with `IconTray.ico` fallback and zero-polling event-driven tray menu, plus modular Slint views (`ui/{main,common,dashboard,fan_curves,power_gpu,lighting,ec_view,settings,dialogs}.slint`).

### 3.4 Milestone M6 — Final Release Gate & Cleanup (`omenmon-e2e`, Workspace)
- Swapped all FA-10 (`t1_046..050`, `t2_046..050`, `t3_007`, `t4_010`) and FA-13 (`t1_061`, `t2_061..062`, `t3_008`, `t4_011`) E2E tests onto the real production `FanDataPipeServer` and `IpcServer` implementations.
- Added Tier 5 adversarial & production-engine E2E suite (`crates/omenmon-e2e/tests/tier5_adversarial.rs`, **11 tests**) covering M3 engines, M5 headless `HardwareActor` & `IoMon.ttf` rasterization, malformed/XXE/truncated XML fuzzing, extreme temperature/duration bounds, and concurrent pipe/IPC storms.
- Cleared all workspace clippy and manifest warnings (`cargo clippy --workspace --all-targets --offline --locked -- -D warnings` exits `0` with **0 warnings**) and removed legacy root `BatteryManager.cs`.

### 3.5 Post-M6 Final Hardening & Full Parity (`omenmon-core`, `omenmon-cli`, `omenmon-gui`, `omenmon-e2e`)
- **Core Hardening (`omenmon-core`):**
  - `config/xml_schema.rs` & `config/mod.rs`: Persisted explicit `Use="true"` for opted-in `TNT2`–`TNT5` and `BIOS` across XML roundtrips; aligned `default_temperature_sensors()` (`BIOS` `use_flag = true`); converted `AppConfig::save_to_path`, `export_fan_program`, and `AutoCalStore::save_to_path` to atomic sibling-temp + `sync_all` + `rename` writes; added `AppConfig::message()` localization lookup with English fallbacks (`default_message`).
  - `os/display.rs`, `os/wmi_event.rs`, `os/task_scheduler.rs`: Cleared `SetLastError(0)` before `SetThreadExecutionState`; added `mscms.dll` `reload_color_settings()` and privileged `restart_system()`; implemented permanent `root\subscription` WMI event subscriptions (`WmiSubscriptionBackend` / `Win32WmiSubscriptionBackend`) coordinated by `Win32TaskScheduler` for `Key`/`Mux` tasks.
  - `hw/battery_care.rs`: Added full `Adaptive Battery Extender` (`Enable`/`Disable`, `CurrentValue`, rejecting unsupported `50%`) alongside `Battery Care Function` (`50%`/`80%`/`100%`) and 3-variant legacy `hpqBIntM` `0x24` fallback.
  - `hw/ec.rs`, `hw/bios.rs`, `hw/platform.rs`, `hw/pawnio.rs`, `hw/ec_mutex.rs`: Rejected `0xFF` word ops with `EcError::InvalidRegister`; propagated all COM `Put()` errors + RAII `VariantGuard` + excluded `KbdType::PerKeyRgb` (`3`) from backlight/color support + added `set_gpu_power_with_interval` + guarded `rc != 0` soft-fail payloads; added `get_fan_rates`/`set_fan_rates`/`get_fan_off`/`get_max_fan`/`is_gpu_mode_supported`/`bios_init_error`/`ec_init_error`, prevented `DirectMultiplier8` -> LE16 fallback, and enforced `DEFAULT_MAX_BELIEVABLE_RPM = 8_000`; validated `REG_SZ`/`REG_EXPAND_SZ`, `return_size >= out_array.len()`, and `Global\Access_EC` fallback warnings.
- **CLI & Packaging Hardening (`omenmon-cli`):**
  - Normalized legacy `-?`, `-Help`, `-Usage`, `--usage` tokens; added C# `reg(2)` word notation, 65 named EC registers, and `0b...` literals with pre-hardware bounds enforcement (BUG-07); added `performancemode=` alias, `color_presets` lookup, C# `f1,f2,temp:f1,f2,temp` fan tables, `resolve_writable_ceiling`, `HasMaxFanFreeze` guard (`--force` opt-in), and `set_gpu_power_with_interval`.
  - Added `ecmon` config-default interval, `--timeout`, `--save` + Ctrl+C report flush; added `prog` continuous loop + `--once` + Ctrl+C RAII restore + `_` -> ` ` names; fixed `-Run Key` priority (`KeyToggleColorPreset > KeyToggleFanProgram > KeyCustomAction > GUI`) with GUI IPC delegation, `-Run Gui` minimized launch, and complete `-Run Mux` (`RebootOnceLock`, color reload, Explorer/NVDisplay refresh); wired Ctrl+C cancellation in `cal`; honored Fahrenheit in `fan`; hardened `build.rs` with `cargo:rerun-if-changed`, release compile-failure check, and GPL-3.0 metadata.
- **GUI Hardening & Visual Polish (`omenmon-gui`):**
  - Fixed `parse_ui_fan_mode("Quiet") -> FanMode::Quiet`; enforced single-pass low-EC-footprint polling and tab-gated `ec.dump()` (0 EC reads when hidden with dynamic icon/program/pipe/panic disabled); added live tray submenu rebuild on CRUD plus Display/Fan-Profile/Task-Scheduler tray actions; removed `FindWindowW` (BUG-14) in favor of `EnumThreadWindows(GetCurrentThreadId())` cached `HWND`, DWM dark titlebar, and `EmptyWorkingSet` trim on hide.
  - Added interactive 2D drag-to-edit fan curve canvas with `fan_writable_ceiling` clamping and native Win32 `comdlg32` file pickers; added 4-zone keyboard preview, hex input, Color Preset Save/Delete CRUD, and unsupported-RGB disable banner; exposed Power/GPU/Display/ABE/Settings/OMEN Key controls, `WmiEventWatcher` + `IpcCommand::OmenKey` (`"key"`), OSD/balloon notifications, Unknown Model `AutoDetector` modal, `HasMaxFanFreeze` confirmation modal, zero-emoji Aurora dark custom controls, `Esc`/`F1` shortcuts, and `ec-bytes.length == 256` grid bounds guard.
- **E2E Regression Expansion & Documentation Hygiene (`omenmon-e2e`, Docs):**
  - Expanded Tier 5 (`tier5_adversarial.rs`) with 8 additional Post-M6 Core/CLI/GUI regression tests (`t5_012`–`t5_019`, 19 Tier 5 tests total) and added `crates/omenmon-e2e/TEST_READY.md`.
  - Updated `get-started.md`, `ARCHITECTURE.md`, `Resources/PAWN_BUILD.md`, `PRE_RELEASE_TEST_REPORT.md` (BUG-01–BUG-15 Final Resolution Matrix), `CHANGELOG.md`, and `docs/V2_STATUS.md`.

### 3.6 Enterprise Hardening, Simplified Aurora UX & Single-Source `man` Manual
- **Manifest, Profile & Core Enterprise Hardening (`OmenMon.manifest`, `Cargo.toml`, `omenmon-core`):**
  - Hardened `OmenMon.manifest` with `<a1:assemblyIdentity version="2.0.0.0"/>`, unified `<a3:trustInfo>`, `dpiAware=true/pm`, `dpiAwareness=PerMonitorV2`, `longPathAware=true`, and `activeCodePage=UTF-8`; enabled `[profile.release] overflow-checks = true` (retaining `panic = "unwind"` for RAII fan-restore & crash hooks).
  - Hardened `FanDataPipeServer` (`PIPE_REJECT_REMOTE_CLIENTS`, `MAX_PIPE_CLIENTS = 16`, lock-free overlapped writes, exponential retry backoff).
  - Eliminated panics & COM/SafeArray soundness hazards: added `os/com.rs` (`ComInitGuard`, `ensure_thread_com_mta`, `set_wmi_proxy_blanket`), validated `SAFEARRAY` (`VT_UI1`, `!VT_BYREF`, `cDims == 1`, `cbElements == 1`), guarded UTF-8 slicing in `RgbColor::from_hex`, removed production `.unwrap()`/`.expect()`/`unreachable!()`, fixed `FanStateGuard` write-reg capture, added WMI rollback on partial task install.
  - Security & privilege hardening: trusted HKLM `RegGetValueW` + Program Files resolution for `PawnIOLib.dll`, `GetSystemDirectoryW` + `resolve_task_command` + private staging in `Win32TaskScheduler`, volatile `HKCU\Software\OmenMon\BootLocks` for `RebootOnceLock` + owner-thread `ReleaseMutex`, `LOAD_LIBRARY_SEARCH_SYSTEM32` + foreground/desktop target in `display.rs`, PII-safe crash-log writer (`write_crash_log` / `write_crash_log_in_dir`, `CRASH_LOG_MAX_FILES = 10`), `atomic_write_file`, `split_windows_args`, and `AppConfig::reset_safe_defaults()` preserving the 69-model DB.
  - Hardware edge-case hardening: `EcRetryLimit.max(2)` in `read_word`, uniform `max_believable_rpm = 8_000` across all 4 RPM encodings, `SingleFan` (`8BB3`/`8BA9`/`8A50`) `AutoCalStore` roundtrip & corrupt sidecar self-heal, `FanProgramRunner` best-effort baseline restore + `gpu_power_set_interval`, and `diag.rs` sidecar path redaction.
  - Added embedded `omenmon_core::manual` parsing canonical `docs/MANUAL.md` into 18 categorized `ManPage` topics with alias lookup, ranked search, and Levenshtein topic suggestions.
- **CLI Hardening & Linux `man` Subcommand (`omenmon-cli`):**
  - Added `omenmon man` / `-Man` (`[topic]`, `--list`, `--search <query>`, `--all`, `--json`, exit `2` typo suggestions, zero hardware init, 13-subcommand drift guard).
  - Hardened `bios` UTF-8 guards (`--anim`, `--fantable`), `baseboard` serial redaction (`REDACTED_SERIAL` unless `--with-serial`), and `--fantable` ceiling checks (`0..=55`, freeze boards `0..=54`); added `batcare --password-stdin` & `OMENMON_BIOS_PASSWORD`; upgraded `gui` pipe client to Win32 `CreateFileW` (`SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS`, bounded overlapped timeout, trusted sibling binary only); fixed `run` `KeyCustomAction` (`split_windows_args`) & `-Run Mux` Explorer restart (`GetWindowsDirectoryW`); added `CTRL_LOGOFF_EVENT` / `CTRL_SHUTDOWN_EVENT` teardown barrier; fixed `ecmon` `u64::MAX` overflow, `--json` cleanliness, interruptible sleeps, and `MAX_ECMON_HISTORY = 10_000`; fixed `prog` duplicate tick & transient error tolerance, `task` mixed update+query handling, and atomic `--save` across `probe`/`diag`/`ecmon`.
- **GUI Enterprise Hardening, Simplified Aurora UX & In-App Help (`omenmon-gui`):**
  - Removed blocking `FlushFileBuffers` deadlock in `IpcServer`, added `PIPE_REJECT_REMOTE_CLIENTS`, bounded instance cap (`8`), `ERROR_MORE_DATA` (`ERR:command too long\n`), sanitized single-line `ERR:` echo, and `SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS` client calls.
  - Upgraded `PowerBroadcastListener` from `HWND_MESSAGE` to hidden top-level `WS_OVERLAPPED` window handling `WM_POWERBROADCAST` + `WM_QUERYENDSESSION`/`WM_ENDSESSION` synchronous fan restore; installed global panic hook (`write_crash_log` + emergency fan restore) and rotating release GUI log (`%LOCALAPPDATA%\OmenMon\logs\omenmon-gui.log`, 2 MiB rotation); fixed freeze-board `apply_fan_max(false)` level-54 release, `Shutdown` restoration across manual/Fan-Off/Max-Fan + AutoCal join, `-Run Gui` parity, and `SetDisplayOff` wake-lock leak.
  - Simplified Aurora UX across all 7 tabs (`1100x720` and `880x660` software-render verified): grouped `CONTROL`/`SYSTEM` sidebar (`Advanced Mode` gate for EC Inspector), plain-language labels/subtitles, global dismissible warning banner, 1-click curve templates (`Quiet`/`Balanced`/`Performance`/`Reset`), `Reset to Safe Defaults`, exclusive 4-way OMEN Key picker, UTF-8 safe `char_indices()` tray tooltips, and interactive `Help & Manual` (`F1`) tab backed by `omenmon_core::manual`.
- **Tier 5E Adversarial E2E Suite (`omenmon-e2e`):**
  - Expanded `ProcessRunner` allowlist for read-only `man`/`-Man` and pre-hardware validation commands and added 9 adversarial tests (`t5_020`–`t5_028`, **28** Tier 5 tests / **210** total E2E tests) covering UTF-8/overflow fuzzing, IPC stalled-client non-deadlock/CRLF/oversized, `FanDataPipeServer` `MAX_PIPE_CLIENTS` cap, `HardwareActor` freeze-board release/shutdown/reset, `SingleFan` AutoCal & `EcRetryLimit=1` & RPM caps, partial-error baseline restore, `split_windows_args`, crash-log rotation, manifest checks, and full Core + CLI + GUI `man` parity.

### 3.7 Software Renderer, Aurora UI Finish, P0/P1/P2 Fixes & Win32 SDDL Security (`8e045e6`, `100d4f1`, Wave 1–4)
- **Slint 1.18 Software-Only Renderer & Binary Optimization (`100d4f1`):**
  - Configured `slint = { version = "1.18", default-features = false, features = ["compat-1-2", "std", "backend-winit", "renderer-software"] }`, eliminating OpenGL/FemtoVG/AccessKit overhead and preventing discrete GPU wake-ups on Hybrid/Optimus laptops.
  - Downscaled `Resources/Logo128.png` (-3.94 MiB RGBA), embedded `Resources/IoMon.ttf` (`ui/theme.slint` + `build.rs`), enabled release `opt-level = "z"`, `lto = "thin"`, `codegen-units = 1`, `strip = "symbols"` (retaining `overflow-checks = true`), and defaulted `SLINT_DESTROY_WINDOW_ON_HIDE=1` with `EmptyWorkingSet` trim on tray hide.
  - Added live configurable `UpdateMonitorIntervalMs` (`100–5000 ms`, default `250 ms`) with 3-tier telemetry polling, off-actor workers, non-blocking file dialogs, `Arc<AppConfig>` snapshots, and coalesced diff-skip UI updates.
- **Aurora UI Completion (`ui/theme.slint`, `ui/*.slint`, `src/{main,lib,tray,tray_icon_gen,win32_ui}.rs`):**
  - Centralized Aurora `Theme` global (`#07090f`/`#0f1426` surfaces, `#03ef9b`/`#4182c9`/`#8804ff` gradients, `IoMon` figure font, `Segoe UI`, `Consolas`), replaced every `std-widgets` `Slider` with keyboard/drag-accessible `AuroraSlider` (**0** leftover `std-widgets` slider imports), upgraded sidebar navigation to `18×18` Lucide stroke `Path` icons with `3px` Aurora active bars, and moved OSD toasts to bottom-right stacking above warning banners.
  - **Dashboard:** 60-second 1-Hz SVG sparklines (`400×30`) in all 4 `StatCard`s, dynamic fan RPM progress/sparkline headroom (`compute_fan_rpm_scale`), `XFCD` countdown pill, BIOS `Adapter` & `THROTTLING` danger pills, and independent CPU/GPU manual fan sliders with `Linked: CPU+GPU` toggle.
  - **Power & GPU, Lighting, EC, Fan Curves, Settings & Dialogs:** Clickable `Detected:` display refresh-rate quick-pick `ActionChip`s (`SetDisplayRefreshRate`), 6-row vector 4-zone keyboard grid (`3=WASD, 2=Left, 1=Mid, 0=Right`), Lighting preset two-step `Confirm Delete` / `Cancel` guard + input clear, collapsed-by-default Experimental `AnimTable (0x07)` card gated behind `AdvancedMode` with readback verification warning, `Pause Live Dump` toggle in EC Inspector (1 Hz throttled live dump), unsaved curve-switch inline confirmation, absolute app-dir default export/diag paths (`OmenMonFanProfile.xml`, `OmenMon-Diag.md`), decoupled switch saves (`save-toggle-settings`) with explicit numeric validation, `°F`-aware Thermal Panic & Fan Curve `Add Stop`, live `Include Serial` toggle in Diag/Probe dialog, window rect save/restore + `IsIconic` minimized polling, embedded exe icon in `TrayBalloonNotifier` (including GPU-mode reboot balloons when minimized/hidden), 3-digit `>= 100 °C` tray temperature badges, `Fan Max (Safe 98%)` label, `CheckMenuItem` active Color Presets, and capability-aware `Battery Care` tray submenu (`80%`, `50%`, `100% / Off`).
- **Win32 SDDL Security Boundaries (`crates/omenmon-core/src/os/security.rs`):**
  - Added RAII `OwnedSecurityAttributes` (`from_sddl` / `from_sddl_for_current_owner`, `LocalFree` on `Drop`):
    - `SDDL_EC_MUTEX` (`D:(A;;GA;;;BA)(A;;GA;;;SY)(A;;0x001F0001;;;WD)`) on `Global\Access_EC` + widened `OpenMutexW(SYNCHRONIZE | MUTEX_MODIFY_STATE)`.
    - `SDDL_FAN_DATA_PIPE` (`D:(A;;GA;;;BA)(A;;GA;;;SY)(A;;GR;;;AU)`) on `\\.\pipe\OmenMon_FanData` (read-only for Authenticated Users).
    - `SDDL_ADMIN_ONLY_PIPE` (`D:(A;;GA;;;BA)(A;;GA;;;SY)`) on `\\.\pipe\OmenMon_GUI_IPC` (strictly Administrators & SYSTEM when elevated).
- **P0/P1/P2 Hardware, State-Machine, COM & Task Scheduler Fixes (`8e045e6`, `100d4f1`, Wave 1/2):**
  - **P0 Fan/AutoCal/ThermalPanic/`XFCD`:** `Platform::release_manual_fan_control()` (never writes raw `0xFF` to EC `SRP1`/`SRP2` under `FanLevelUseEc`, clears `OMCC`, resets `XFCD=0`), `FanProgramRunner::terminate_with_mode_restore` & `pause_for_override()`, `SetFanMode` restoration ordering, RAII `AutoCalFinishNotifier` suspend/resume guard, freeze-board `Max Fan` safe ceiling (`54`) applied before flipping state + hidden `tray_floor` `<= 5s` poll cap for `XFCD` maintenance, `FanCurveError::OutOfOrder` (`next < prev`), `FanStateGuard::drop` EC-level guard, and immediate low-byte trace in `EmbeddedController::write_word`.
  - **P1/P2:** Transcend 14 (`8E41`) safe BIOS startup (gates only RGB color table & GPU power override), WMI COM `VT_I4` + `CoInitializeSecurity` + `WmiBiosTransport` reconnect-and-retry + `WmiEventMultiplexer` exponential-backoff reconnect (`1s..=30s`, triggered on `PowerEvent::Resume`), 1000ms WMI BIOS throttle (removed `|| cput_reading.is_none()`), `AutoCalStore` wide-spaced board fix preserving all 8 wide-spaced known boards (`8D87`, `8EEC`, `8DD6`, `8D41`, `8ED6`, `8EDC`, `8572`, `8575`), `Platform::apply_preset()` live unknown-model reload, `Shutdown` restore ordering (AutoCal join -> immediate fan/display/pipe restore -> bounded bg thread join), `DiagEnvOptions::from_live_host_with_ec`, Task Scheduler UTF-16LE BOM XML (fixing error `(1,40)`) + sibling `omenmon-gui.exe --minimize` preference, and `.github/workflows/{ci,release}.yml` Rust CI/Release automation.

### 3.8 Opt-In Auto-Updater, Hard Offline Mode Kill-Switch & CI/Security Overhaul (Issue #270, `de96f6f..2944c49`, Waves 1–3A)
- **Line-Ending & Security Upgrades (`de96f6f..2944c49`):**
  - Added repository-wide `.gitattributes` LF policy (`* text=auto eol=lf`, CRLF for `*.bat`/`*.cmd`, binary markers for assets) paired with `normalize_line_endings` CRLF normalization in `omenmon_core::manual` and `t5_026`.
  - Overhauled `.github/workflows/{ci,release}.yml` onto Node-24 native actions (`actions/checkout@v7`, `upload-artifact@v7`, `download-artifact@v8`, `attest-build-provenance@v4`), RustSec `cargo-audit --target-os windows --target-arch x86_64` + `.cargo/audit.toml` (ignoring only Linux-only `RUSTSEC-2026-0724` in `zbus`), Dependabot (`.github/dependabot.yml`), Windows Kits `mt.exe` embedded `#1` PE manifest gates, headless Aurora UI screenshot uploads, UTF-8 no-BOM `SHA256SUMS.txt`, and SLSA Build Provenance attestations.
  - Upgraded `quick-xml` to `0.41`, `serde_json` to `1.0.157`, and `url` to `2.5.9`.
- **Morphe-Style Opt-In Auto-Updater & Hard Offline Mode Kill-Switch (Issue #270):**
  - **Config & Defaults (`OmenMon.xml`, `crates/omenmon-core/src/config/{mod,xml_schema}.rs`):** Added `<NetworkOfflineMode>` (`false`), `<AutoUpdateEnabled>` (`false` — strictly opt-in with zero silent network calls on fresh install), `<AutoUpdateIntervalHours>` (`24` default; `0` startup / `24` daily / `168` weekly, max `720`), `<AutoUpdateIncludePrerelease>` (`false`), `<AutoUpdateSkippedTag>`, and `<AutoUpdateLastCheckUnix>`.
  - **Zero New External Network Crates (`crates/omenmon-core/src/os/{updater,sha256}.rs`):** `Cargo.lock` retains zero `reqwest`/`ureq`/`hyper`/`curl`/`winhttp`/`wininet` crates (only workspace edge `"serde_json"` added to `omenmon-core`). Implemented solely with Windows native `Win32_Networking_WinHttp` (OS Schannel TLS 1.2/1.3, manual redirect policy with strict GitHub HTTPS host/path allowlist validated on initial URLs and every redirect `Location`, static zero-telemetry User-Agent, hard `if policy.offline_mode` gate before `WinHttpOpen`) and `Win32_Security_Cryptography` (CNG `BCrypt` constant-time SHA-256 verification against `SHA256SUMS.txt` + PE `"MZ"` / 64 KiB check).
  - **Pure-Win32 Atomic Swap (`MoveFileExW`) & Cleanup:** Stages verified binaries (`omenmon-gui.exe` and sibling `omenmon.exe` when present) and swaps atomically via `MoveFileExW` (zero `.bat`/PowerShell/shell execution) with automatic rollback on error, 100% preservation of `OmenMon.xml`, `OmenMon-AutoCal.xml`, and custom fan profiles, clean `SingleInstanceLock` relaunch, and startup `.old` cleanup (`cleanup_old_update_artifacts`).
  - **Aurora Settings, Modal & Tray Integration (`omenmon-gui`):** Added the Settings **Updates & Internet Access** card (`Disconnect from Internet (Offline Mode)` kill-switch, cadence chips, pre-release toggle, manual check & progress bar), **Update Available & SHA-256 Installer** modal (Dialog 8: release notes, `Skip This Version`, `Open on GitHub`, `Download & Install`), About dialog check button, and System Tray `Settings -> Disconnect from Internet (Offline Mode)` + `Check for Updates...` (`Update Available (<tag>)...` / `Check for Updates (Offline)`).
  - **E2E Security & Adversarial Verification (`omenmon-e2e`):** Updated `t4_005_workspace_zero_outbound_network_telemetry_audit` to confine `WinHttp*` exclusively to `crates/omenmon-core/src/os/updater.rs` and assert the `if policy.offline_mode` gate, and added `t5_029_updater_offline_killswitch_host_allowlist_and_zero_background_calls` and `t5_030_updater_cng_sha256_tamper_rejection_and_atomic_swap_preserves_config`.

### 3.9 Final Release Gate Verification Summary (`v2.0.0`)
- `cargo build --offline --locked -p omenmon-cli`: **PASS** (0 warnings; fresh `target/debug/omenmon.exe` built prior to E2E)
- `cargo clippy --workspace --all-targets --offline --locked -- -D warnings`: **PASS** (**0 errors, 0 warnings**)
- `cargo test --workspace --offline --locked --no-fail-fast`: **PASS — 578 passed, 0 failed, 3 ignored** (**581** total tests, 0 doc-test failures):
  - `omenmon-core` unit: **221 passed**, 0 failed, 3 ignored (live-hardware `#[ignore]`d)
  - `omenmon-cli` unit: **80 passed**, 0 failed
  - `omenmon-gui` unit: **65 passed**, 0 failed (`lib` **55**, `bin` **10**)
  - `omenmon-e2e` (Tiers 1–5 + `lib`): **212 passed**, 0 failed (`lib` 1, `tier1_features` 75, `tier2_boundaries` 75, `tier3_pairwise` 16, `tier4_scenarios` 15, `tier5_adversarial` **30** [`t5_001`–`t5_030`])
- `cargo build --offline --release --locked --workspace`: **PASS** (thin LTO, `opt-level = "z"`, `codegen-units = 1`, `strip = "symbols"`, `overflow-checks = true`, embedded `OmenMon.manifest`):
  - `target/release/omenmon.exe`: **~2.34 MiB**
  - `target/release/omenmon-gui.exe`: **~18.11 MiB**
- **Visual Screenshot Audit (`OMENMON_SNAPSHOT_DIR`):** **25/25** rendered PNGs (`tab0..6`, `tab5_settings_updates`, `tab5_settings_offline` at `1100×720`; `narrow_tab0..6`, `narrow_tab5_updates` at `880×600`; `dialog0..7` at `1100×720`) verified with zero clipping, overlap, or missing glyphs.
- **Outbound Network Telemetry & Updater Confinement:** Zero telemetry and zero silent network calls on fresh install; zero external network crates; WinHTTP confined exclusively to `crates/omenmon-core/src/os/updater.rs` behind the hard `if policy.offline_mode` gate (verified by `t4_005_workspace_zero_outbound_network_telemetry_audit` and `t5_029`).

---

## 4. Key Improvements Over C# v1.x (Delivered)

| Area | C# v1.x | Rust v2.0.0 |
|---|---|---|
| Hardware testability | Direct static `Hw`/`Bios`/`Ec` coupling | Object-safe HAL traits (`EcIo`, `BiosClient`, `WmiSysInfo`, `PowerStatusSource`, `Clock`, `TaskSchedulerBackend`, `BatteryCareClient`, `DisplayController`) enabling full mock verification |
| Platform engine & `AutoDetector` | `Platform` tightly coupled to static singletons | `Platform` wired to `Arc<dyn EcIo>` + `Arc<dyn BiosClient>` with deterministic DB -> AutoDetector -> default resolution and `AutoCal` priming |
| Model & XML configuration | 6 scattered per-board lists + fragile `XmlDocument` | XXE-safe `quick-xml 0.41` parser/writer with optional unified `DeviceProfile` attributes, shared `<exe_dir>/OmenMon.xml` across CLI/GUI, and legacy TOML migration |
| EC I/O error handling | Status/port errors could silently read `0` | Immediate `EcError` propagation (`read_io_port`/`write_io_port`), `dump()` 100%-failure error return, zero phantom `EcTrace` entries, `WaitTimeout` vs `TornRead` |
| Atomic 16-bit EC writes | Two separate lock acquisitions in `WriteWord` | Single `EC_LOCAL_LOCK` + `Global\Access_EC` hold across both bytes in `write_word` |
| Keyboard color & backlight | `ColorTable` indexed `data[0]` without soft-fail guard | `ColorTable::from_bytes(&[])`, `get_color_table`, and `get_backlight` guards prevent false-positive RGB/backlight detection on `rc != 0` / zeroed payloads |
| Memory, UI & concurrency safety | WinForms + manual COM/GDI+ handle lifetimes | Rust ownership/RAII (`EcMutexGuard`, `EcQuietGuard`, `PawnIoDriver::drop`, `FanStateGuard`, `ComInitGuard`, `OwnedSecurityAttributes`, validated `SAFEARRAY` guard), `[profile.release] overflow-checks = true`, global crash hook + rotating logs, hidden top-level `WM_ENDSESSION` fan restore, MTA `HardwareActor` + WMI auto-reconnect, Slint 1.18 software-only Aurora UI (zero dGPU wakeup), and Win32 SDDL-hardened deadlock-free named pipes |
| Documentation & help | External wiki / basic `-Usage` output | Single-source `docs/MANUAL.md` compiled into both binaries: offline Linux `man`-style `omenmon man [topic]` (`--list`, `--search`, `--all`, `--json`) and in-app GUI `Help & Manual` (`F1`) tab |
| Packaging, updates & runtime | .NET Framework 4.8 dependency; manual downloads only | Native Windows x64 binaries (`omenmon.exe` ~2.34 MiB, `omenmon-gui.exe` ~18.11 MiB) with hardened `OmenMon.manifest` (`PerMonitorV2`, `longPathAware`, `UTF-8`), embedded `LpcACPIEC.bin`, `IoMon.ttf`, `Logo128.png`, icons, `OmenMon.xml`, and `docs/MANUAL.md`, opt-in SHA-256 verified WinHTTP auto-updater + hard Offline Mode kill-switch (zero external network crates, pure-Win32 `MoveFileExW` atomic swap), and Node-24 Rust CI/Release workflows with RustSec `cargo-audit` + SLSA Build Provenance attestations |
