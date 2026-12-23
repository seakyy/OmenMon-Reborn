# OmenMon Reborn v2.0.0 — E2E & Workspace Test Readiness Report

**Status:** READY FOR RELEASE (`0` failures, `0` clippy warnings under `-D warnings`)

---

## 1. Exact Workspace Verification Counts

Verified offline (`--offline --locked`) against the pure-Rust 4-crate workspace in `OmenMon-Reborn-Rust`:

| Crate / Target | Passed | Failed | Ignored | Notes |
|---|---:|---:|---:|---|
| `omenmon-core` (unit) | **183** | 0 | 3 | Enterprise-hardened HAL, COM MTA, pipe cap, crash log rotation, embedded 18-topic `manual.rs`; 3 live-hardware `#[ignore]`d tests (`test_wmi_baseboard`, `test_query_hpqbintm_instance`, `test_pawnio_open`) |
| `omenmon-cli` (unit) | **80** | 0 | 0 | Injectable HAL, chainable args, `man`/`-Man`, `batcare --password-stdin`, `bios --fantable` ceiling, `CTRL_LOGOFF/SHUTDOWN_EVENT`, `ecmon` overflow/cap guards, JSON & exit codes |
| `omenmon-gui` (`lib` unit) | **29** | 0 | 0 | Headless `HardwareActor`, deadlock-free `IpcServer`, `IoMon.ttf` rasterizer, `help_model`, `RotatingLogWriter`, UTF-8 tray tooltip, `MinimalSoftwareWindow` 7-tab + 880px render |
| `omenmon-gui` (`bin` unit) | **1** | 0 | 0 | Startup flag parsing (`--minimize`, `--toggle`, `-Run Gui`) |
| `omenmon-e2e` (`lib` unit) | **1** | 0 | 0 | Workspace link & safety harness sanity check |
| `omenmon-e2e` — **Tier 1 (`tier1_features.rs`)** | **75** | 0 | 0 | Isolated feature contracts across FA-01..FA-15 (`5 × 15`) |
| `omenmon-e2e` — **Tier 2 (`tier2_boundaries.rs`)** | **75** | 0 | 0 | Boundary values, negative inputs & asset/manifest checks (`5 × 15`) |
| `omenmon-e2e` — **Tier 3 (`tier3_pairwise.rs`)** | **16** | 0 | 0 | Cross-feature pairwise integration workflows |
| `omenmon-e2e` — **Tier 4 (`tier4_scenarios.rs`)** | **15** | 0 | 0 | Multi-feature real-world scenarios, stress & safety invariants |
| `omenmon-e2e` — **Tier 5 (`tier5_adversarial.rs`)** | **28** | 0 | 0 | M3/M5 engines, XXE/bounds/UTF-8 fuzzing, deadlock-free IPC/pipe cap DoS, lifecycle safety, crash-log rotation & Core/CLI/GUI `man` parity (`t5_001`–`t5_028`) |
| Doc-tests (`core`, `e2e`, `gui`) | **0** | 0 | 0 | Clean |
| **Total** | **503** | **0** | **3** | **506 total tests; 100% of runnable tests passing** |

- **Clippy Gate:** `cargo clippy --offline --locked --workspace --all-targets -- -D warnings` — **PASS (0 warnings)**
- **Zero Outbound Telemetry Audit:** Verified by `t4_005_workspace_zero_outbound_network_telemetry_audit`.
- **Hardware Safety:** Zero live EC (`0x62`/`0x66`) port writes or mutating host CLI commands are ever executed by the automated suite.

---

## 2. Tiers 1–5 E2E Coverage Matrix (`210` E2E Tests)

- **Tier 1 (`tier1_features.rs`, 75 tests):** Category-partition happy-path and contract tests spanning all 15 feature areas (FA-01 through FA-15), including real `FanDataPipeServer` (FA-10) and `IpcServer` (FA-13).
- **Tier 2 (`tier2_boundaries.rs`, 75 tests):** Boundary values, error handling, malformed payloads, 23-board `HasMaxFanFreeze` bounds, `OmenMon.manifest` validation, and `Resources/` icon/font/PNG asset verification.
- **Tier 3 (`tier3_pairwise.rs`, 16 tests):** Pairwise feature combinations (unknown board cold boot -> `AutoDetector` -> `OmenMon.xml` reload; `AutoCal` restart; `FanProgram` XFCD lifecycle; `8E41` safe session; legacy `omenmon.toml` upgrade; 4-zone RGB preset cycling; real `FanDataPipeServer` & `IpcServer` end-to-end).
- **Tier 4 (`tier4_scenarios.rs`, 15 tests):** 256-seed zero-write `AutoDetector` fuzz, 23-board ceiling audit, 12-op `8E41` freeze matrix, `TNT2–5` 99 °C isolation, zero-telemetry static scan, 8-thread EC & 6-thread BIOS lock stress, torn-read fault injection, 500-tick `FanData` pipe churn, 100-burst GUI IPC resilience, 20× atomic XML roundtrip, 1000-tick `PowerPolicy` simulation, and CLI subprocess safety allowlist audit.
- **Tier 5 (`tier5_adversarial.rs`, 28 tests):**
  - *5A M3 Engines (`t5_001`–`t5_005`):* `FanCurve`/`FanProgramRunner` 54 ceiling & AC/Battery switching, `EcDiffScanner` freeze-safe sweep & RAII teardown, `PowerPolicy` coordinated wake-lock & Thermal Panic, `BatteryCareClient` WMI & legacy `0x24`, `Win32TaskScheduler` XML v1.2 escaping.
  - *5B M5 GUI Engines (`t5_006`–`t5_007`):* Headless `HardwareActor` slider scaling/4-zone RGB/power events, `IoMon.ttf` RGBA badge rasterization.
  - *5C Adversarial Fuzz & Storms (`t5_008`–`t5_011`):* XXE/billion-laughs/truncated XML fuzzing, extreme `0..=255` temp & `u64::MAX`/`Duration::MAX` bounds, concurrent `FanDataPipeServer` & `IpcServer` storms.
  - *5D Post-M6 Hardening & Pre-Release Bug Regressions (`t5_012`–`t5_019`):* `TNT2–5` `Use="true"` XML roundtrip, EC `0xFF` word `InvalidRegister` guard (BUG-07), `KbdType::PerKeyRgb` exclusion, `Adaptive Battery Extender` (`Enable`/`Disable`/`CurrentValue`/50% rejection), `Win32TaskScheduler` permanent `WmiSubscriptionBackend` lifecycle (`Key`/`Mux` vs `Gui`), `Platform` fan rates/off/max + `DirectMultiplier8` no-LE16-fallback + LE16 `8000` RPM cap + atomic save + `AppConfig::message()`, live `omenmon.exe` subprocess regression matrix (BUG-07/08/09/10, `-?`/`-Usage`/`--usage`/`-v -bios --help`, `-Run InvalidTask` exit `4`), `parse_ui_fan_mode("Quiet")` + `IpcCommand::OmenKey`, low-EC-footprint hidden/Dashboard `HardwareActor`, and Color Preset Save/Delete CRUD persisted to `OmenMon.xml`.
  - *5E Enterprise Hardening, Adversarial Edge-Cases & Manual Parity (`t5_020`–`t5_028`):* UTF-8 slicing & integer overflow fuzzing (`RgbColor::from_hex`, live `omenmon.exe` `bios --anim 日本`, `bios --fantable 日本`, `ecmon --timeout u64::MAX`, `format_tray_tooltip` 120+ byte Unicode/CJK/emoji across `°` boundary), `IpcServer` stalled non-reading client non-deadlock + `<3s` `stop()` + CRLF response-splitting sanitization + `>512B` `ERR:command too long`, `FanDataPipeServer` `MAX_PIPE_CLIENTS = 16` cap & stalled-client publish bounds, freeze-board (`8C30`) `SetFanMax(true)->(false)` release + `Shutdown` fan restore across manual/Fan-Off/Max-Fan + `ResetSafeDefaults` preserving all 69 models, `SingleFan` (`8BB3`/`8BA9`/`8A50`) `AutoCalStore` roundtrip + corrupt sidecar self-heal + `EcRetryLimit = 1` consistent `read_word` + `DirectMultiplier8`/`PeriodEncoded8` `8000` RPM cap, `FanProgramRunner` partial-error best-effort baseline restore + `split_windows_args` on shipped `KeyCustomAction` + `write_crash_log_in_dir` rotation/PII redaction + hardened `OmenMon.manifest` checks, Core `manual` + GUI `help_model` 18-topic parity, live `omenmon.exe` `man`/`-Man` suite (`man`, `man fan`, `-Man bios --json`, `man --list --json`, `man --search pawnio`, `man --all`, `man batcar`), and `batcare --password-stdin` / `bios --fantable` ceiling edge validation.

---

## 3. Ignored Live-Hardware Tests (`3` tests)

The following 3 tests in `crates/omenmon-core/src/lib.rs` are marked `#[ignore]` because they probe physical HP WMI/PawnIO interfaces on the host machine:
1. `tests::test_wmi_baseboard` — queries live `root\cimv2` `Win32_BaseBoard`.
2. `tests::test_query_hpqbintm_instance` — queries live `root\wmi` `hpqBIntM` HP BIOS WMI class.
3. `tests::test_pawnio_open` — probes installed `PawnIOLib.dll` / `PawnIO.sys` driver handle.

Run them explicitly on a real HP Omen/Victus laptop (elevated PowerShell):
```powershell
cargo test -p omenmon-core -- --ignored --nocapture
```

---

## 4. How to Run the Full Verification Suite

> **Prerequisite:** Always build `omenmon-cli` before running `omenmon-e2e` so `ProcessRunner` executes a fresh `target\debug\omenmon.exe`.

### Standard Online / Local Developer Shell (MSVC Developer PowerShell)
```powershell
cargo build --locked -p omenmon-cli
cargo test --locked --workspace --no-fail-fast
cargo clippy --locked --workspace --all-targets -- -D warnings
```

### Offline / Sandboxed Verification (Windows PowerShell 5.1 with VS 2022 MSVC)
```powershell
$msvc = "C:\Program Files\Microsoft Visual Studio\2022\Enterprise\VC\Tools\MSVC\14.44.35207"
$sdk = "C:\Program Files (x86)\Windows Kits\10"
$sdkVer = "10.0.26100.0"
$env:PATH = "$msvc\bin\Hostx64\x64;$sdk\bin\$sdkVer\x64;$env:PATH"
$env:LIB = "$msvc\lib\x64;$sdk\Lib\$sdkVer\um\x64;$sdk\Lib\$sdkVer\ucrt\x64"
$env:INCLUDE = "$msvc\include;$sdk\Include\$sdkVer\ucrt;$sdk\Include\$sdkVer\um;$sdk\Include\$sdkVer\shared"

cargo build --offline --locked -p omenmon-cli
cargo test --offline --locked --workspace --no-fail-fast
cargo clippy --offline --locked --workspace --all-targets -- -D warnings
```

### Release Binary Build Check
```powershell
cargo build --offline --locked --release --workspace
```
