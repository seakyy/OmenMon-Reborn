# E2E Test Infra: OmenMon-Reborn v2.0.0

## Test Philosophy
- **Opaque-box, requirement-driven**: Derived from `ARCHITECTURE.md`, `docs/V2_STATUS.md`, `INSTRUCTION.md`, `OmenMon.xml`, and C# v1.6.2 external contracts without coupling to private implementation internals.
- **Methodology**: Category-Partition (Tier 1) + Boundary Value Analysis & Negative Inputs (Tier 2) + Pairwise Cross-Feature Combinatorial Testing (Tier 3) + Real-World Application Scenarios & Invariants (Tier 4) + Production Engine, Adversarial Fuzzing, DoS & Manual Parity Testing (Tier 5).
- **Hardware & Environment Safety**: Zero live physical EC writes (`0x62`/`0x66`), zero `PawnIoDriver::open()` / `EmbeddedController::open()` / `BiosSession::connect()` calls inside test code, and zero mutating CLI invocations against host hardware. Hardware interactions run deterministically through `omenmon_core::hw::traits` mocks, isolated temp directories (`tempfile`), real Win32 named pipes (`\\.\pipe\OmenMon_*_E2E_*`), and strictly allowlisted non-mutating `omenmon.exe` subprocesses (`--help`, argument-validation checks, and read-only `probe` / `diag`).

## Feature Inventory (`N = 15`)
| # | Feature | Source (repository contract) | Tier 1 | Tier 2 | Tier 3 |
|---|---------|------------------------------|:------:|:------:|:------:|
| FA-01 | Model DB & Config (`OmenMon.xml`, 69 models, `DeviceProfile`, `omenmon.toml` migration) | `ARCHITECTURE.md`; `docs/V2_STATUS.md` §2.1; `OmenMon.xml` | 5 | 5 | ✓ |
| FA-02 | AutoCal Sidecar DB & `KnownBoards` (`OmenMon-AutoCal.xml`, 61 boards, `SingleFan`) | `ARCHITECTURE.md`; `docs/V2_STATUS.md` §2.2 | 5 | 5 | ✓ |
| FA-03 | Platform Engine (4 RPM encodings, temp sensors, `MaxOfCputAndWmi`, `GPTM` latch) | `ARCHITECTURE.md`; `docs/V2_STATUS.md` §2.3 | 5 | 5 | ✓ |
| FA-04 | Read-Only Heuristic `AutoDetector` | `ARCHITECTURE.md`; `docs/V2_STATUS.md` §2.3 | 5 | 5 | ✓ |
| FA-05 | Fan Curve & Fan Program Engine (`FanCurve`, `FanProgram`, `XFCD`, `<OmenMonFanProfile>`) | `ARCHITECTURE.md`; `docs/V2_STATUS.md` §2.1, §4; `INSTRUCTION.md` | 5 | 5 | ✓ |
| FA-06 | `EcDiffScanner` & Auto-Calibration Sweep Contracts | `ARCHITECTURE.md`; `docs/V2_STATUS.md` §4; `INSTRUCTION.md` | 5 | 5 | ✓ |
| FA-07 | Unified `PowerPolicy` & Safety Guards (`BatteryGlitch`, `AcFlicker`, `ThermalPanic`, `ResumeGrace`) | `ARCHITECTURE.md`; `docs/V2_STATUS.md` §1.3, §4 | 5 | 5 | ✓ |
| FA-08 | EC Controller, Mutex, Torn-Read & `EcTrace` (`EcIo`, `EcPortIo`, `EcLockBackend`) | `ARCHITECTURE.md`; `docs/V2_STATUS.md` §1.3, §2.4 | 5 | 5 | ✓ |
| FA-09 | WMI BIOS (`hpqBIntM`), `8E41` Safety & System Info (`BiosClient`, `WmiSysInfo`, RGB/Power/Readback) | `ARCHITECTURE.md`; `docs/V2_STATUS.md` §1.4, §2.4 | 5 | 5 | ✓ |
| FA-10 | Named-Pipe Fan Telemetry Server (`\\.\pipe\OmenMon_FanData`) | `ARCHITECTURE.md`; `docs/V2_STATUS.md` §4 | 5 | 5 | ✓ |
| FA-11 | Task Scheduler & WMI Event Subscriptions (`OmenMon`, `OmenMon Key`, `OmenMon Mux`) | `ARCHITECTURE.md`; `docs/V2_STATUS.md` §1.2, §4; `INSTRUCTION.md` | 5 | 5 | ✓ |
| FA-12 | CLI Verbs, Chaining, `--json` & Serial Redaction (`omenmon.exe`) | `INSTRUCTION.md`; `docs/V2_STATUS.md` §4 | 5 | 5 | ✓ |
| FA-13 | GUI IPC (`\\.\pipe\OmenMon_GUI_IPC`), `HardwareActor` & Dynamic Tray (`IoMon.ttf`) | `ARCHITECTURE.md`; `docs/V2_STATUS.md` §4 | 5 | 5 | ✓ |
| FA-14 | GUI Workflows (Dashboard, 9 Temps, 4-Zone RGB, Curve Editor, AutoCal Wizard, EC Inspector) | `ARCHITECTURE.md`; `docs/V2_STATUS.md` §4; `INSTRUCTION.md` | 5 | 5 | ✓ |
| FA-15 | Hardware Safety, Zero Telemetry & Assets (`TNT2–5`, `HasMaxFanFreeze` 23, `8E41`, `Resources/`) | `ARCHITECTURE.md`; `docs/V2_STATUS.md` §1.4, §2.3, §2.5; `OmenMon.manifest` | 5 | 5 | ✓ |

## Test Architecture
- **Prerequisite build step**: Cargo does not automatically compile the `omenmon-cli` binary target when running `omenmon-e2e` integration tests. Always build `omenmon.exe` first (and re-run after editing `docs/MANUAL.md` or `omenmon-cli`) so `ProcessRunner` executes a fresh binary:
  ```powershell
  cargo build -p omenmon-cli --locked
  cargo test --workspace --locked --no-fail-fast
  ```
- **Test runner**: Standard Cargo integration test harness (`cargo test -p omenmon-e2e --locked`).
  - Compile check: `cargo test --no-run -p omenmon-e2e --locked` and `cargo check --workspace --all-targets --locked`
  - Full E2E run: `cargo test -p omenmon-e2e --locked --no-fail-fast`
  - Per-tier runs:
    - `cargo test -p omenmon-e2e --locked --test tier1_features`
    - `cargo test -p omenmon-e2e --locked --test tier2_boundaries`
    - `cargo test -p omenmon-e2e --locked --test tier3_pairwise`
    - `cargo test -p omenmon-e2e --locked --test tier4_scenarios`
    - `cargo test -p omenmon-e2e --locked --test tier5_adversarial`
  - Pass/fail semantics: Exit code `0` means all tests in the invoked tier pass; non-zero means one or more requirement/safety assertions failed.
- **Test case format**:
  - Inputs: In-memory `MockEcIo` / `MockEcPortIo` / `MockEcLockBackend` / `MockBiosTransport` / `MockBiosClient` / `MockWmiSysInfo` / `MockPowerStatusSource` / `MockClock` / `MockTaskSchedulerBackend` fixtures, isolated `tempfile::TempDir` workspaces containing synthetic or repo-shipped XML/TOML configs, real Win32 named pipes using unique per-test pipe names (`\\.\pipe\OmenMon_*_E2E_<pid>_<seq>`), and non-mutating `omenmon.exe` CLI subprocess invocations.
  - Expected outputs: Exact XML/JSON/Markdown structure assertions, register/BIOS command sequence verification, deterministic guard state transitions, wire-protocol framing (`{"cpu":<u32>,"gpu":<u32>}\n` and `OK\n`), non-zero/exact exit codes (`1` BIOS, `2` EC, `3` Locale, `4` Task), and zero-violation safety invariant checks.
- **Directory layout** (`crates/omenmon-e2e/`):
  - `Cargo.toml` — workspace-aligned dependencies (`omenmon-core`, `omenmon-gui`, `serde_json`, `tempfile`)
  - `TEST_INFRA.md` — this test infrastructure specification
  - `src/lib.rs` — harness module exports & workspace link check (`1` unit test)
  - `src/mocks.rs` — deterministic HAL trait mocks (`EcIo`, `EcPortIo`, `EcLockBackend`, `BiosTransport`, `BiosClient`, `WmiSysInfo`, `PowerStatusSource`, `Clock`, `TaskSchedulerBackend`)
  - `src/fixtures.rs` — `TempDir` workspace builder, repo root locator, `OmenMon.xml` / `<OmenMonFanProfile>` / `OmenMon-AutoCal.xml` fixtures, synthetic 256B EC dumps (2022, 2023+, `8E41`, garbage)
  - `src/process.rs` — sibling binary locator (`omenmon.exe`) & safe non-mutating CLI runner with timeout & hardware-mutation blocklist
  - `src/pipe.rs` — Win32 named-pipe test client/server helpers for `OmenMon_FanData` & `OmenMon_GUI_IPC` wire contracts
  - `src/validators.rs` — hand-rolled XXE-safe XML tokenizer and schema validators (`validate_omenmon_xml`, `validate_autocal_xml`, `validate_fan_profile_xml`, `validate_manifest`) plus `serde_json` `AppConfig` round-trip validator (`roundtrip_app_config_json`)
  - `src/safety.rs` — safety invariant checkers (`AutoDetector` write=0, `TNT2–5` `Use=false`, `8E41` 12-op bypass, workspace zero-telemetry & audited WinHTTP confinement scan enforcing `WinHttp*` exclusively in `crates/omenmon-core/src/os/updater.rs` + `if policy.offline_mode` hard gate)
  - `tests/tier1_features.rs` — Tier 1 isolated happy-path & contract tests (`75` tests)
  - `tests/tier2_boundaries.rs` — Tier 2 boundary, edge & negative-input tests (`75` tests)
  - `tests/tier3_pairwise.rs` — Tier 3 pairwise cross-feature combination tests (`16` tests)
  - `tests/tier4_scenarios.rs` — Tier 4 real-world multi-feature application & stress/invariant scenarios (`15` tests)
  - `tests/tier5_adversarial.rs` — Tier 5 production M3/M5 engines, adversarial fuzz/storms, Post-M6 Core/CLI/GUI regressions, Enterprise hardening, Core/CLI/GUI `man` parity & opt-in auto-updater / Offline Mode adversarial tests (`30` tests, `t5_001`–`t5_030`)
  - `TEST_READY.md` — release readiness summary and exact verification counts (**`212` E2E tests**; **`578` passing workspace tests, `3` live-hardware ignored** across all 4 crates)

## Real-World Application Scenarios (Tier 4)
| # | Scenario | Features Exercised | Complexity |
|---|----------|--------------------|------------|
| 1 | `AutoDetector` zero-write fuzz across 256 random/adversarial 256B dumps | FA-04, FA-15 | Medium |
| 2 | 23-board `HasMaxFanFreeze` ceiling & `OmenMon.xml` cross-check | FA-01, FA-05, FA-15 | Medium |
| 3 | 12-op `8E41` Transcend 14 freeze-guard matrix | FA-09, FA-15 | High |
| 4 | `TNT2–5` default exclusion under extreme sensor readings (`99 °C`) | FA-03, FA-15 | Medium |
| 5 | Workspace-wide zero telemetry & audited WinHTTP updater confinement static audit | FA-15 | Medium |
| 6 | Guard Ledger & 69-model `OmenMon.xml` full schema + config round-trip | FA-01, FA-15 | High |
| 7 | Concurrent 8-thread EC R/W/Dump stress & 1024-entry `EcTrace` integrity | FA-08 | High |
| 8 | Torn-read fault injection stress across 16-bit EC tachometer reads | FA-08 | High |
| 9 | 6-thread `BiosSession` `BIOS_LOCK` mutual exclusion stress | FA-09 | High |
| 10 | Named-pipe `OmenMon_FanData` multi-client churn stress (500 ticks) | FA-10 | High |
| 11 | `OmenMon_GUI_IPC` rapid burst & malformed payload resilience | FA-13 | Medium |
| 12 | Atomic/concurrent `OmenMon.xml` & `AppConfig` persistence cycles | FA-01, FA-02 | Medium |
| 13 | Deterministic long-horizon `BatteryGlitchGuard` + `AcFlickerGuard` + `Clock` simulation (1000 ticks) | FA-07 | High |
| 14 | CLI `-Probe` / `-Diag` / `-h` safe subprocess isolation & serial redaction audit | FA-12, FA-15 | Medium |
| 15 | Full cold-start pipeline: `OmenMon.xml` + `AutoDetector` + `Platform` + `BiosSession` + `EcTrace` + `OmenMon_FanData` | FA-01, FA-03, FA-04, FA-08, FA-09, FA-10 | High |

## Coverage Thresholds
For `N = 15` feature areas:
- **Lib sanity (`src/lib.rs`)**: **1** test
- **Tier 1**: `>= 5 * N = 75` tests (actual: **75**)
- **Tier 2**: `>= 5 * N = 75` tests (actual: **75**)
- **Tier 3**: `>= N = 15` tests (actual: **16**)
- **Tier 4**: `>= max(5, N / 2) = 8` tests (actual: **15**)
- **Tier 5**: M3/M5 engines, adversarial fuzz/storms, regressions, `man` parity & updater/offline verification (actual: **30**)
- **Total E2E**: **212** passing E2E tests (Tiers 1–5 + `lib`), part of **578** passing automated workspace tests (+ `3` live-hardware `#[ignore]`d tests in `omenmon-core`).
