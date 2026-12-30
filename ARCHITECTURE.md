# OmenMon-Reborn: Architecture Notes

This document explains the architectural design of **OmenMon-Reborn v2.0.0** (pure Rust). It is aimed at contributors, reviewers, and maintainers.

---

## 1. v2.0.0 Pure-Rust 4-Crate Workspace & HAL Trait Boundaries

OmenMon-Reborn v2.0.0 is structured as a 4-member synchronous Rust workspace (`Cargo.toml`, `Cargo.lock`) targeting native Windows x64 with zero `.NET` dependency, zero telemetry, and zero silent network calls on fresh install (the opt-in GitHub Releases auto-updater is confined exclusively to `crates/omenmon-core/src/os/updater.rs` behind a hard `NetworkOfflineMode` kill-switch):

- **`crates/omenmon-core`** (`GPL-3.0-or-later`) — Hardware Abstraction Layer (HAL), PawnIO kernel driver interface, ACPI EC controller & trace ring buffer, WMI BIOS (`hpqBIntM`, with COM `VT_I4`, bounded timeouts & auto-reconnect) & Battery Care (`root\HP\InstrumentedBIOS`) clients, Win32 SDDL DACLs (`os/security.rs`), audited Windows native WinHTTP opt-in auto-updater (`os/updater.rs`, with unique owner+SYSTEM staging dir & `WinVerifyTrust` Authenticode downgrade protection) & CNG `BCrypt` SHA-256 (`os/sha256.rs`), XXE-safe `quick-xml 0.41` `OmenMon.xml` / `OmenMon-AutoCal.xml` engines with enterprise config resolution, `Platform` & `AutoDetector`, `FanCurve` & `FanProgramRunner` (with `SetGpuPower` unsupported latch), `EcDiffScanner`, unified `PowerPolicy` safety guards, overlapped Win32 `FanDataPipeServer`, OS services (`display`, `single_instance`, UTF-16LE `task_scheduler`, reconnecting `wmi_event`), `ProbeReport` / `DiagReport` builders, and embedded 18-topic `manual.rs` (`docs/MANUAL.md` with CRLF normalization).
- **`crates/omenmon-cli`** (`GPL-3.0-or-later`) — Native CLI binary (`omenmon.exe`, 2.63 MiB / `2,753,024` bytes release, `asInvoker` manifest) with chainable legacy (`-Bios`, `-Ec`, `-EcMon`, `-Fan`, `-Prog`, `-Task`, `-Run`, `-Probe`, `-Diag`, `-Cal`, `-Gui`, `-BatCare`, `-Man`) and `clap` subcommands (including `update`, `config`, `display`, `completions`), global `--json`, `--no-color`/`NO_COLOR`, offline Linux `man`-style docs, C# v1.6.2 exit codes (`0`–`4`), Ctrl+C / `CTRL_SHUTDOWN_EVENT` RAII hardware teardown, and injectable HAL contexts.
- **`crates/omenmon-gui`** (`GPL-3.0-only`, matching Slint 1.18.1) — Native Slint 1.18 software-rendered desktop GUI (`omenmon-gui.exe`, 19.12 MiB / `20,043,776` bytes release, `requireAdministrator` manifest + `omenmon_gui` library target, zero OpenGL/dGPU wake-up) with Aurora `Theme` (`ui/theme.slint`, embedded `IoMon.ttf` + `Logo128.png`), `AuroraSlider`, Lucide stroke vector icons (`ISC`), 60s sparklines, Settings **Updates & Internet Access** card + **Update Available & SHA-256 Installer** modal (Dialog 8), dedicated COM-MTA `HardwareActor`, SDDL Admin-only overlapped duplex Win32 `IpcServer` (`\\.\pipe\OmenMon_GUI_IPC`), dynamic `IoMon.ttf` + `ab_glyph` RGBA tray badge, dynamic `muda` system tray menu (with `Disconnect from Internet (Offline Mode)` & `Check for Updates...`), Win32 DWM dark titlebar & native file pickers (`comdlg32`), `SLINT_DESTROY_WINDOW_ON_HIDE=1` + `EmptyWorkingSet`, and modular Slint UI views (`ui/{theme,main,common,dashboard,fan_curves,power_gpu,lighting,ec_view,settings,help,dialogs}.slint`).
- **`crates/omenmon-e2e`** — Opaque-box 5-tier end-to-end verification harness (`tests/tier1_features.rs` through `tests/tier5_adversarial.rs`, **219** E2E tests; **625** passed workspace tests total, 0 failed, 3 ignored) exercising real production engines, Win32 named pipes, audited updater/offline invariants, and strictly allowlisted `omenmon.exe` / `omenmon-gui.exe` subprocesses without live physical EC writes.

### Testable HAL Trait Boundaries (`crates/omenmon-core/src/hw/traits.rs`, `os/updater.rs`)

All hardware, OS, and update transport interactions sit behind object-safe Rust traits:
- `EcIo` (`read_byte`, `read_word`, `write_byte`, `write_word`, `dump`, `trace_snapshot`, `is_in_resume_grace`, `notify_resume`, `lock_timeout_count`) with lower-level `EcPortIo` & `EcLockBackend` injection in `hw/ec.rs`.
- `BiosClient` (`board_id`, `send_raw`, `last_warning`, and typed BIOS operations) with `BiosTransport` injection in `hw/bios.rs`.
- `WmiSysInfo`, `BatteryCareClient` (`BatteryCareTransport`), `DisplayController`, `PowerStatusSource`, `ExecutionStateBackend`, `Clock`, `TaskSchedulerBackend` (`SchtasksRunner`), `WmiSubscriptionBackend`, and `UpdateTransport` (`WinHttpUpdateTransport`).

See [`docs/V2_STATUS.md`](docs/V2_STATUS.md) for the full milestone-by-milestone implementation ledger.

---

## 2. Embedded Controller, PawnIO & BIOS Safety Architecture

### PawnIO & EC Controller (`hw/pawnio.rs`, `hw/ec_mutex.rs`, `hw/ec.rs`, `hw/ec_trace.rs`)
- **Signed Kernel I/O**: `PawnIoDriver` resolves `PawnIOLib.dll` strictly in trust order (`HKLM\SOFTWARE\PawnIO\InstallDir` (`REG_SZ`/`REG_EXPAND_SZ` validated) -> `C:\Program Files\PawnIO` / `C:\Program Files (x86)\PawnIO` -> Authenticode-verified sidecar `<exe_dir>\PawnIOLib.dll` when elevated, refusing unsigned sidecar DLLs in user-writable folders), loads it via `LoadLibraryExW` (`LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32`), embeds `Resources/LpcACPIEC.bin` exclusively via `include_bytes!` (embedded-only; no sidecar `.bin` override is loaded at runtime), checks `return_size >= out_array.len()`, and releases the DLL deterministically via `FreeLibrary` on error and in `Drop`.
- **Cross-Process Mutex Synchronization**: `EcMutex` coordinates `Global\Access_EC` via `CreateMutexW` + `OpenMutexW(SYNCHRONIZE)` fallback (emitting `tracing::warn!` if degraded to local `Access_EC`), handles `WAIT_ABANDONED`, and supports thread-local `EcQuietGuard`.
- **EC Protocol Hardening**:
  - Immediate error propagation on `read_io_port`/`write_io_port` failures (zero phantom `EcTrace` writes).
  - Strict `0xFF` word boundary guard (`EcError::InvalidRegister`) preventing `0xFF -> 0x00` wraparound in `read_word`/`write_word`.
  - Consecutive-identical torn-read verification (`EcError::TornRead` vs `WaitTimeout`), single-lock atomic `write_word`, graduated backoff (`spin_loop -> yield_now -> sleep(1ms)`), 1024-entry `EcTrace` ring buffer, and 15-second wake-from-sleep `ResumeGracePeriod`.

### WMI BIOS (`hw/bios.rs`, `hw/bios_types.rs`)
- **Serialized COM/WMI Execution**: `WmiBiosTransport` dynamically discovers `hpqBIntM` (`SELECT __RELPATH, InstanceName FROM hpqBIntM`), serializes all calls under `BIOS_LOCK`, guards `SAFEARRAY` extraction against null/empty buffers, propagates all `Put()` errors, and wraps every `VARIANT` in an RAII `VariantGuard` (`VariantClear` on every exit path).
- **Transcend 14 (`8E41`) Freeze Guards**: Skips all 12 SMM-freeze-prone BIOS calls on `8E41` with zero WMI transport traffic.
- **Readback & Capability Guards**: `set_max_fan` and `set_fan_table` verify readback with independent warning channels (`last_warning()`); `has_backlight()` / `has_kbd_color_support()` exclude `KbdType::PerKeyRgb` (`3`) and soft-failed (`rc != 0`) payloads; `set_gpu_power_with_interval` preserves `peak_temperature` (default `0x57` = 87 °C) and honors `AppConfig.gpu_power_set_interval`.

---

## 3. Dynamic Model Database & XXE-Safe Configuration (`config/{mod,models,xml_schema}.rs`)

### Historical Context & Design
Earlier OmenMon versions hardcoded a single baseboard `switch` that fell through to the 2022 layout for unrecognized laptops—causing broken temperature readings or stuck 100% fans on newer boards.

### Rust v2.0.0 Implementation
- **`PlatformPreset` (`hw/preset.rs`)**: Encapsulates all EC fan setpoints (`fan_level_reg0/1`), rate read/write registers (`fan_rate_read_reg0/1`, `fan_rate_write_reg0/1`), tachometer registers (`fan_speed_reg0/1`), control bytes (`countdown_reg`, `manual_reg`, `manual_value_on/off`, `mode_reg`, `fan_off_reg`), temperature registers (`temp_cpu_reg`, `temp_gpu_reg`), and optional `DeviceProfile` attributes (`rpm_encoding`, `max_fan_level_safe`, `single_fan`, `temp_policy`, `capabilities`).
- **`OmenMon.xml` (`config/xml_schema.rs`, `config/models.rs`)**: Parsed and serialized with XXE-safe `quick-xml 0.41` (`Event::DocType`, truncated/unclosed XML, files `> 4 MiB`, and excessive nesting depth are explicitly rejected). Embeds all **69** confirmed `<Model>` entries via `include_str!("../../OmenMon.xml")` and resolves active configuration in enterprise order: `--config` / `OMENMON_CONFIG` -> writable portable `<exe_dir>\OmenMon.xml` -> `%PROGRAMDATA%\OmenMon\OmenMon.xml` (for read-only `Program Files` MSI installs) -> `%APPDATA%\OmenMon\OmenMon.xml` (with legacy `omenmon.toml` migration when XML is absent).
- **Atomic Persistence & Localization (`config/mod.rs`)**: `AppConfig::save_to_path`, `export_fan_program`, and `AutoCalStore::save_to_path` write via sibling temp-file + `sync_all` + `rename` (`atomic_write_bytes`, with brief retry backoff on transient Windows Defender `ERROR_ACCESS_DENIED`). `AppConfig::message()` resolves `<Messages>` overrides with built-in English fallbacks.
- **Resolution Order (`hw/platform.rs`)**: `Platform::from_config_and_interfaces` resolves `OmenMon.xml` DB (case-insensitive) -> read-only `AutoDetector` -> `PlatformPreset::default_2022()`, overlaid with `OmenMon-AutoCal.xml` and the **61** curated `KnownBoards` mappings (`hw/autocal.rs`).

---

## 4. Critical Safety Invariants & Thermal Policies

- **TNT2–TNT5 Sensor Isolation**: Auxiliary EC sensors `TNT2`–`TNT5` (`0x47`–`0x4B`) default to `Use="false"` in `OmenMon.xml` so bogus 84–97 °C readings cannot pin fan curves, while remaining visible in UI/diagnostics and persisting `Use="true"` across save/reload if explicitly opted in by the user.
- **CPU & GPU Temperature Policies (`hw/platform.rs`)**:
  - `get_cpu_temperature()` implements `MaxOfCputAndWmi` (preventing stuck ASCII-byte CPUT readings from under-cooling).
  - `get_gpu_temperature()` enforces a strict sticky `GPTM` latch without CPU fallback when the dGPU is parked.
- **RPM Encoding & Plausibility Bounds (`hw/platform.rs`)**: Supports all 4 HP RPM encodings (`LittleEndian16`, `DirectMultiplier8`, `PeriodEncoded8`, `BiosLevelMirror`), enforces `DEFAULT_MAX_BELIEVABLE_RPM` (`8000`) on raw LE16 reads, and never falls back to LE16 when `DirectMultiplier8` byte reads fail.
- **23-Board `HasMaxFanFreeze` Ceiling (`hw/preset.rs`, `hw/platform.rs`, `hw/fan_curve.rs`)**: `resolve_writable_ceiling` caps writable fan levels to `54` on all 23 freeze-prone boards internally inside `Platform::set_fan_levels` / `Platform::set_max_fan` (with explicit `*_forced` variants for `--force`), as well as across `FanCurve`, `FanProgramRunner`, CLI `bios`/`fan`, GUI manual slider / 2D curve canvas, and `EcDiffScanner`.
- **Resilient Fan Programs (`hw/fan_program.rs`)**: `FanProgramRunner::update()` latches `gpu_power_supported` when BIOS reports `SetGpuPower` unsupported (`rc=3`/`rc=4`), logging once and continuing countdown/heartbeat maintenance without retry storms.
- **Unified `PowerPolicy` (`guards/{policy,battery,power}.rs`)**: Coordinates `BatteryGlitchGuard`, `AcFlickerGuard`, `ThermalPanicGuard`, `DisplayOffKeepAwakeGuard` (via shared `CoordinatedExecHub` calling `SetLastError(0)` before `SetThreadExecutionState`), `BiosHeartbeatPauseOnBattery`, and `ResumeGracePeriod`.

---

## 5. Smart Fallback: Read-Only `AutoDetector` & Freeze-Safe `EcDiffScanner`

- **Read-Only `AutoDetector` (`hw/autodetector.rs`)**: Unknown motherboards are probed strictly read-only via a single `ec.dump()` (zero EC or BIOS writes). Plausible `CPUT` (`0x57`, 20–95 °C) and `RPM1` (`0xB0`, 0–7000 RPM) signatures map cleanly to `PlatformPreset::default_2022()` or `default_2023()` and can be persisted to `OmenMon.xml` via `detect_and_persist`.
- **Freeze-Safe Auto-Calibration (`hw/ec_diff_scanner.rs`)**: When a board uses non-standard tachometer registers, `EcDiffScanner` runs a 4-step sweep capped at `FREEZE_SAFE_TOP_PERCENT` (`95%`, never calling `set_max_fan(true)` on freeze boards), excludes all 10 `WRITE_REGISTERS`, executes a return-to-idle verification pass to reject monotonic counters, guarantees hardware restoration via RAII `FanStateGuard` (including on Ctrl+C cancellation in `omenmon cal` or UI cancel), and saves validated offsets to `OmenMon-AutoCal.xml` (with self-healing deletion on ProductId/native-offset collision).

---

## 6. Concurrency, IPC, Diagnostics & Community Contributions

- **MTA `HardwareActor` (`crates/omenmon-gui/src/actor.rs`)**: All WMI/EC/BIOS/Pipe I/O runs on a dedicated COM-MTA background thread communicating with the Slint STA UI via `mpsc::Sender<ActorCommand>` and `slint::invoke_from_event_loop`. Low-EC-footprint polling skips `ec.dump()` unless the window is visible on the EC Registers tab (and performs 0 EC reads when hidden with dynamic icon/program/pipe/panic disabled).
- **Overlapped Win32 Named Pipes & SDDL DACLs (`omenmon-core/src/os/security.rs`, `omenmon-core/src/ipc/pipe.rs`, `omenmon-gui/src/ipc.rs`)**:
  - `\\.\pipe\OmenMon_FanData`: Multi-client line-delimited JSON fan RPM stream (`{"cpu":<u32>,"gpu":<u32>}\n`, `FILE_FLAG_FIRST_PIPE_INSTANCE` on initial creation, `MAX_PIPE_CLIENTS = 16`, `PIPE_REJECT_REMOTE_CLIENTS`, `SDDL_FAN_DATA_PIPE` granting `AU` read-only `GENERIC_READ`) with bounded write timeouts and stalled-client pruning.
  - `\\.\pipe\OmenMon_GUI_IPC`: Persistent overlapped duplex command pipe (`PIPE_REJECT_REMOTE_CLIENTS`, `SDDL_ADMIN_ONLY_PIPE` strictly `BA`/`SY` when elevated; `show`, `hide`, `toggle`, `minimize`, `quit`, `key`, `fanmode=<mode>`, `fanmax=<bool>`) returning `OK\n` or sanitized single-line `ERR:<reason>\n`.
- **OS Event Integration (`omenmon-core/src/os/{task_scheduler,wmi_event,display,single_instance}.rs`)**:
  - `SingleInstanceLock` (`Global\OmenMonGui` / `Global\OmenMonCli` with owner+`SYSTEM` DACL and `Local\` fallback) prevents duplicate GUI processes unconditionally.
  - `Win32TaskScheduler` coordinates UTF-16LE Task Scheduler XML v1.2 tasks (`OmenMon` preferring sibling `omenmon-gui.exe --minimize`, `OmenMon Key`, `OmenMon Mux`, warning when registering `HighestAvailable` tasks from user-writable folders) alongside permanent `root\subscription` WMI event subscriptions (`__EventFilter`, `CommandLineEventConsumer`, `__FilterToConsumerBinding`) for `Key` and `Mux` (all removed cleanly on full MSI uninstall), and `WmiEventMultiplexer` automatically reconnects with `1s..=30s` backoff on poll error or resume.
  - `DisplayController` handles refresh rates, `DisplayOffKeepAwake`, `mscms.dll` color-profile reload (`reload_color_settings`), and privileged system reboot (`restart_system`).
- **Audited Opt-In Auto-Updater & Hard Offline Mode (`omenmon-core/src/os/{updater,sha256}.rs`)**:
  - **Zero New External Network Crates & Single Audited Boundary**: `Cargo.lock` retains zero `reqwest`/`ureq`/`hyper`/`curl`/`winhttp`/`wininet` crates (only workspace edge `"serde_json"` was added to `omenmon-core`). `crates/omenmon-core/src/os/updater.rs` is the sole module in the workspace permitted to invoke WinHTTP (`t4_005_workspace_zero_outbound_network_telemetry_audit` forbids third-party network crates and raw sockets workspace-wide, confines `WinHttp*` exclusively to `os/updater.rs`, and statically asserts the `if policy.offline_mode` hard gate).
  - **Opt-In Default & Hard Privacy Kill-Switch**: `<AutoUpdateEnabled>` defaults to `false` (zero silent network calls on fresh install), while `<NetworkOfflineMode>` (`Settings -> Updates & Internet Access`, System Tray `Settings -> Disconnect from Internet (Offline Mode)`, or `omenmon config set offline-mode true`) hard-blocks all outbound requests via `NetworkPolicy::OFFLINE` before `WinHttpOpen` is ever called and cancels any in-flight activity.
  - **OS TLS 1.2/1.3, Allowlist, CNG SHA-256 & Authenticode Downgrade Protection**: `WinHttpUpdateTransport` uses Windows native `Win32_Networking_WinHttp` (OS Schannel TLS 1.2/1.3, `WINHTTP_OPTION_REDIRECT_POLICY_NEVER` with manual redirect validation up to 5 hops against an exact HTTPS-only port-443 allowlist for `seakyy/OmenMon-Reborn`, static `OmenMon-Reborn/<version>` User-Agent with zero identifying headers). Downloaded executables are checked for PE `"MZ"` magic + minimum size (`64 KiB`), verified in constant time against `SHA256SUMS.txt` using Windows native CNG `BCrypt` (`os/sha256.rs`), and checked via `WinVerifyTrust` so signed installs refuse unsigned updates.
  - **TOCTOU-Safe Pure-Win32 Atomic Swap (`MoveFileExW`)**: Detects `current_exe` stem (`omenmon` vs `omenmon-gui`) so updates from either CLI or GUI stage verified binaries in a freshly created unique temporary directory (`create_new`, owner+`SYSTEM` DACL) with flush+sync and swap atomically via `MoveFileExW(..., MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)` with zero `.bat`/PowerShell/shell execution, automatic rollback on error, 100% preservation of `OmenMon.xml`, `OmenMon-AutoCal.xml`, and custom fan profiles, clean `SingleInstanceLock` handoff + relaunch, and startup `.old` cleanup (`cleanup_old_update_artifacts`).
- **Offline Diagnostics & Community Contributions (`omenmon-core/src/diag.rs`)**: `ProbeReport` and `DiagReport` generate structured Markdown and JSON reports with baseboard serial redaction (`[REDACTED]` by default, opt-in `--with-serial`), well-known EC register plausibility checks, and clipboard / native Save-As export in GUI—keeping diagnostics 100% offline with zero automatic upload or telemetry.
