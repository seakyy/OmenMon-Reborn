# CLAUDE.md

Guidance for AI coding assistants and contributors working in this repository.

## Project at a glance

**OmenMon-Reborn v2.0.0 (Native Rust)** — Pure-Rust Windows x64 CLI + desktop tray/GUI utility for monitoring and controlling HP Omen and HP Victus laptop hardware (fans, BIOS WMI, ACPI EC, keyboard RGB, power limits, GPU MUX, Battery Care, Task Scheduler). Fork and rewrite of OmenMon maintained by @seakyy.

- **Workspace:** 4-crate Cargo workspace (`Cargo.toml`, resolver `3`, **Rust edition 2024**, `Cargo.lock` committed, `rust-toolchain.toml`, `deny.toml`, `.gitattributes` LF policy), targeting Windows x64 only, zero `.NET` dependency, zero telemetry & zero silent network calls on fresh install (opt-in GitHub Releases auto-updater confined strictly to `os/updater.rs` + hard `NetworkOfflineMode` kill-switch):
  - `crates/omenmon-core` (`GPL-3.0-or-later`) — Trait-abstracted HAL (`EcIo`, `BiosClient`, `WmiSysInfo`, `DisplayController`, `BatteryCareClient`, `TaskSchedulerBackend`, `UpdateTransport`), PawnIO (`hw/pawnio.rs`: `HKLM -> Program Files -> Authenticode-verified sidecar` via `LoadLibraryExW`, embedded-only `LpcACPIEC.bin`), EC controller & trace (`hw/ec.rs`, `hw/ec_mutex.rs`), WMI BIOS (`hw/bios.rs`, `os/com.rs`), Win32 SDDL DACLs (`os/security.rs`), audited Windows native WinHTTP opt-in auto-updater (`os/updater.rs`, unique owner+SYSTEM staging dir & `WinVerifyTrust` downgrade protection) & CNG `BCrypt` SHA-256 (`os/sha256.rs`), XXE-safe `quick-xml 0.41` `OmenMon.xml` & `OmenMon-AutoCal.xml` engines (enterprise config resolution: `--config` / `OMENMON_CONFIG` -> writable portable `<exe_dir>\OmenMon.xml` -> `%PROGRAMDATA%\OmenMon\OmenMon.xml` -> `%APPDATA%\OmenMon\OmenMon.xml`), `Platform` / `AutoDetector` / `EcDiffScanner`, `FanCurve` / `FanProgramRunner`, `PowerPolicy`, overlapped `FanDataPipeServer` (`\\.\pipe\OmenMon_FanData`, `FILE_FLAG_FIRST_PIPE_INSTANCE`), UTF-16LE `Win32TaskScheduler`, `WmiEventMultiplexer`, `ProbeReport`/`DiagReport`, and embedded 18-topic `manual.rs` (`include_str!("../../../docs/MANUAL.md")` with CRLF normalization).
  - `crates/omenmon-cli` (`GPL-3.0-or-later`) — Native CLI (`omenmon.exe`, 2.63 MiB / `2,753,024` bytes release, `asInvoker` manifest) supporting modern `clap` subcommands (including `update`, `config`, `display`, `completions`) and legacy chainable `-Verb` syntax (`-Bios`, `-Ec`, `-EcMon`, `-Fan`, `-Prog`, `-Probe`, `-Diag`, `-Cal`, `-BatCare`, `-Task`, `-Run`, `-Gui`, `-Man`), `--json`, `--no-color`/`NO_COLOR`, and C# v1.6.2 exit codes (`0`–`4`).
  - `crates/omenmon-gui` (`GPL-3.0-only`, matching Slint 1.18.1) — Native desktop GUI (`omenmon-gui.exe`, 19.12 MiB / `20,043,776` bytes release, `requireAdministrator` manifest) built on **Slint 1.18 software-only rendering** (`default-features = false`, `features = ["compat-1-2", "std", "backend-winit", "renderer-software"]` — zero OpenGL/FemtoVG/dGPU wake-up), Aurora `Theme` (`ui/theme.slint`, embedded `IoMon.ttf` + `Logo128.png`), custom `AuroraSlider`, Lucide vector icons (`ISC`), 60s sparklines, Settings **Updates & Internet Access** card + **Update Available & SHA-256 Installer** modal (Dialog 8), dedicated COM-MTA `HardwareActor` (`src/actor.rs`), Admin-only SDDL `IpcServer` (`\\.\pipe\OmenMon_GUI_IPC`, `src/ipc.rs`), `muda` + `tray-icon` system tray (with `Disconnect from Internet (Offline Mode)` & `Check for Updates...`), and Win32 DWM/window/balloon helpers (`src/win32_ui.rs`).
  - `crates/omenmon-e2e` (`GPL-3.0-or-later`) — 5-tier opaque-box & adversarial verification suite (`tests/tier1_features.rs`..`tests/tier5_adversarial.rs`, **219** E2E tests [`tier5_adversarial`: 37 tests `t5_001`–`t5_037`]).
- **Kernel access:** Microsoft-signed [PawnIO](https://pawnio.eu/) (`PawnIOLib.dll` resolved `HKLM -> Program Files -> signed sidecar` via `LoadLibraryExW` + embedded-only signed `Resources/LpcACPIEC.bin`) via `crates/omenmon-core/src/hw/pawnio.rs`, NOT WinRing0.
- **Manifest embedding:** In `--release` builds, `crates/omenmon-gui/build.rs` embeds `OmenMon.manifest` (`requireAdministrator`, `PerMonitorV2`, `longPathAware`, `activeCodePage=UTF-8`) and `crates/omenmon-cli/build.rs` embeds `OmenMon-cli.manifest` (`asInvoker`, `PerMonitorV2`, `longPathAware`, `activeCodePage=UTF-8`) via `winresource`. Debug builds remain unprivileged for local development and `cargo test`.

## House rules (apply always)

1. **Verify before asserting.** Names, line numbers, test counts, and UI properties drift. Read/grep the live source before claiming behavior.
2. **Zero telemetry & audited updater boundary.** Diagnostics (`probe`/`diag`) are strictly offline user-pasted Markdown/JSON with baseboard serials and user paths redacted by default (`[REDACTED]`). Never add third-party network crates (`reqwest`/`ureq`/`hyper`/`curl`), raw sockets, phone-home, or analytics. The opt-in GitHub Releases auto-updater is confined exclusively to `crates/omenmon-core/src/os/updater.rs` using Windows native WinHTTP (TLS 1.2/1.3, strict GitHub HTTPS host/redirect allowlist, zero identifying headers) behind the hard `if policy.offline_mode` kill-switch gate and `AutoUpdateEnabled=false` default (enforced by `t4_005_workspace_zero_outbound_network_telemetry_audit` and `t5_029`).
3. **Hardware safety > cleverness.** Never bypass the 23-board `HasMaxFanFreeze` ceiling (`54`), Transcend 14 (`8E41`) BIOS skips, `TNT2–TNT5` default `Use="false"`, or `EcError::InvalidRegister(0xFF)` word bounds. Prefer `OmenMon.xml` `<Model>` entries over code changes when adding laptop support, and never run live EC writes in automated tests.
4. **Preserve release hardening & `Cargo.lock`.** Keep `[profile.release] overflow-checks = true` and default `panic = "unwind"` (required for crash-log hooks and RAII fan restoration). Always pass `--locked` to Cargo commands; do not modify `Cargo.lock` or add crates without explicit justification.
5. **Keep Slint software-only & zero `std-widgets` sliders.** Do not re-enable Slint default features (`femtovg`/OpenGL/`accesskit`) — software rendering prevents dGPU wake-ups on Hybrid/Optimus laptops. Use `AuroraSlider` from `ui/common.slint` instead of `std-widgets` `Slider`.
6. **Preserve `docs/MANUAL.md` parser invariants.** `crates/omenmon-core/src/manual.rs` embeds `docs/MANUAL.md` at compile time and asserts exact topic count (`18`), exact topic order, categories (`Overview`, `Commands`, `Reference`), required `## NAME`/`## SYNOPSIS`/`## DESCRIPTION`/`## EXAMPLES`/`## SEE ALSO` sections, aliases, and search keywords (`HasMaxFanFreeze`, `freeze`, `exit`, `pawnio`). Always rebuild `omenmon-cli` after editing `docs/MANUAL.md` before running `omenmon-e2e`.
7. **Win32 SDDL least-privilege boundaries.** Preserve `SDDL_EC_MUTEX` (`Global\Access_EC`), `SDDL_FAN_DATA_PIPE` (`\\.\pipe\OmenMon_FanData`, read-only for `AU`), and `SDDL_ADMIN_ONLY_PIPE` (`\\.\pipe\OmenMon_GUI_IPC`, `BA`/`SY` only when elevated) in `crates/omenmon-core/src/os/security.rs`.

## Canonical documents (consult before guessing)

| Topic | Document |
|---|---|
| Complete CLI, GUI, safety & pipe reference (embedded single source of truth) | `docs/MANUAL.md` |
| Enterprise MSI, Intune/GPO, `%PROGRAMDATA%` config & Offline Mode deployment | `docs/ENTERPRISE_DEPLOYMENT.md` |
| Customer-facing v2.0.0 release notes & C# migration guide | `docs/release-notes/v2.0.0.md` |
| Third-party crate inventory (353 crates), Slint/Lucide/IoMon/PawnIO notices | `THIRD_PARTY_NOTICES.md` |
| Security policy, v2.0.0 architecture & SHA-256/SLSA verification | `SECURITY.md` |
| WiX v4 MSI, CycloneDX SBOM & `winget` packaging instructions | `packaging/README.md` |
| Implementation status, P0/P1/P2 fixes, release binary & test summary | `docs/V2_STATUS.md` |
| Release runbook, version bumps, CI/Release workflow map & `LpcACPIEC.bin` rotation | `docs/RELEASING.md` |
| Workspace architecture, HAL traits & safety invariants | `ARCHITECTURE.md` |
| E2E test readiness, exact counts & offline MSVC commands | `crates/omenmon-e2e/TEST_READY.md` |
| E2E 5-tier methodology & coverage inventory | `crates/omenmon-e2e/TEST_INFRA.md` |
| Why PawnIO, signing model, DLL lookup order & EC mutex coordination | `Resources/PAWN_BUILD.md` |
| Release history & rationale for guard clauses | `CHANGELOG.md` |
| Pre-release defect resolution matrix (`BUG-01`–`BUG-15`) & release gate | `PRE_RELEASE_TEST_REPORT.md` |

## Build, lint, test & visual verification (quick reference)

```powershell
# 1. Verify workspace formatting (enforced by CI `checks` and Release `validate-and-build`)
cargo fmt --all -- --check

# 2. Always build debug CLI first so omenmon-e2e ProcessRunner executes a fresh omenmon.exe
cargo build --locked -p omenmon-cli

# 3. Strict zero-warning lint across all workspace targets
cargo clippy --workspace --all-targets --locked -- -D warnings

# 4. Full workspace test suite (625 passed, 0 failed, 3 live-hardware #[ignore]d)
cargo test --workspace --locked --no-fail-fast

# 5. Optional: export all 25 software-rendered GUI PNGs (tab0..6, tab5_settings_updates/offline, narrow_tab0..6, narrow_tab5_updates, dialog0..7)
$env:OMENMON_SNAPSHOT_DIR = "$env:TEMP\omenmon-snapshots"
cargo test --locked -p omenmon-gui --lib test_software_renderer_all_7_tabs_and_min_width_render_cleanly -- --nocapture

# 6. Release build (thin LTO, opt-level="z", strip="symbols", overflow-checks=true; GUI requireAdministrator, CLI asInvoker)
cargo build --release --locked --workspace
# Outputs: target\release\omenmon.exe (2.63 MiB / 2,753,024 B) & target\release\omenmon-gui.exe (19.12 MiB / 20,043,776 B)
```

> Use `--offline` in sandboxed/offline environments (see `crates/omenmon-e2e/TEST_READY.md` for MSVC `PATH`/`LIB`/`INCLUDE` setup). Run live hardware smoke tests explicitly on an elevated HP laptop via `cargo test -p omenmon-core -- --ignored --nocapture`.

## CI & release automation

- **`.github/workflows/ci.yml`** (least-privilege `contents: read`, PR/branch concurrency cancellation, Node-24 native actions `actions/checkout@v7` & `actions/upload-artifact@v7`):
  - `checks` (`ubuntu-latest`): `cargo fmt --all -- --check`, embedded asset checks (`Resources/LpcACPIEC.bin`, `Resources/IoMon.ttf`, `Resources/Logo128.png`, valid `OmenMon.xml`), `Cargo.toml` (`X.Y.Z`) <-> `OmenMon.manifest` & `OmenMon-cli.manifest` (`X.Y.Z.0`) version alignment, hardcoded UI version literal regression check, and WiX `.wxs` XML validation.
  - `security-audit` (`ubuntu-latest`, push & PRs): `cargo-audit --target-os windows --target-arch x86_64` (honoring `.cargo/audit.toml`) + `cargo-deny check` (`deny.toml` license/source/advisory gate).
  - `build-and-test` (`windows-2022`, `pwsh`, `Swatinem/rust-cache@v2` `shared-key: omenmon-win-x64`): LF checkout, debug `omenmon-cli` build, zero-warning `clippy`, full `cargo test --workspace --locked --no-fail-fast`, headless Aurora UI PNG snapshot check (exact `== 25` PNGs uploaded to `OmenMon-UI-Screenshots`, 14d retention), `--release` workspace build, Windows Kits `mt.exe` embedded `#1` PE manifest gate (GUI `requireAdministrator`, CLI `asInvoker`, `PerMonitorV2`, `UTF-8`, workspace version), non-elevated release CLI/GUI smoke tests, WiX v4 MSI build check, UTF-8 without BOM (LF) `SHA256SUMS.txt`, `$GITHUB_STEP_SUMMARY` table, and `OmenMon-CI-Binaries` upload (14d retention).
- **`.github/workflows/release.yml`** (`v*` tag push or `workflow_dispatch` with `tag_name`, `draft`, `prerelease`; top-level `contents: read`; Node-24 native actions `actions/checkout@v7`, `actions/upload-artifact@v7`, `actions/download-artifact@v8`, `actions/attest-build-provenance@v4`):
  - Stage 1 `validate-and-build` (`windows-2022`, `pwsh`): checks out exact tag (`ref: ${{ inputs.tag_name || github.ref }}`), enforces strict SemVer/manifest gate + `cargo-audit` + `cargo-deny`, runs warm Cargo `fmt`/debug CLI/`clippy`/`test`/`--release`, verifies embedded `#1` PE manifests via `mt.exe`, runs post-build release smoke tests, builds WiX v4 `OmenMon-<tag>-x64.msi` (`packaging/wix/build-msi.ps1`), generates CycloneDX SBOM (`OmenMon-<tag>-sbom.cdx.json`), optionally Authenticode-signs & verifies (`signtool sign /d "OmenMon Reborn" /du "https://github.com/seakyy/OmenMon-Reborn"` + `verify /pa`) EXEs and MSI using `$env:RUNNER_TEMP` with `CODE_SIGN_CERT` + optional `CODE_SIGN_PASSWORD` and `if: always()` cleanup, packages `OmenMon-<tag>-Release.zip` (including `THIRD_PARTY_NOTICES.md`) + `OmenMon-<tag>-x64.msi` + standalone `omenmon-gui.exe` + `omenmon.exe` + `OmenMon-<tag>-sbom.cdx.json` + UTF-8 no-BOM LF `SHA256SUMS.txt` hashing all five artifacts into `release-bundle` (7d retention).
  - Stage 2 `publish-release` (`ubuntu-latest`, `contents/id-token/attestations: write`): enforces zero-BOM/zero-CRLF `sha256sum -c --strict SHA256SUMS.txt`, extracts `CHANGELOG.md` notes + checksum/verification section, generates SLSA Build Provenance Attestations (`actions/attest-build-provenance@v4`), and publishes/updates the GitHub Release via `gh release` honoring `--draft` and `--prerelease` with all release assets (`OmenMon-<tag>-x64.msi`, `OmenMon-<tag>-Release.zip`, `omenmon-gui.exe`, `omenmon.exe`, `OmenMon-<tag>-sbom.cdx.json`, `SHA256SUMS.txt`). Full runbook in `docs/RELEASING.md`.
- **`.github/dependabot.yml`**: Weekly Monday updates for `cargo` (`chore(deps)`) and `github-actions` (`chore(ci)`), `open-pull-requests-limit: 5`, with grouped `minor`/`patch` PRs.

## What changes go where

| Goal | Where to edit |
|---|---|
| Support a new laptop model | `OmenMon.xml` `<Models>` block (decimal register values) + optional `KnownBoards` in `crates/omenmon-core/src/hw/autocal.rs` |
| PawnIO / EC / BIOS / Battery Care HAL | `crates/omenmon-core/src/hw/{pawnio,ec,ec_mutex,bios,bios_types,battery_care,platform,preset}.rs` |
| Fan curves, programs, AutoCal & guards | `crates/omenmon-core/src/hw/{fan_curve,fan_program,ec_diff_scanner,autodetector}.rs`, `crates/omenmon-core/src/guards/*.rs` |
| Win32 SDDL DACLs, COM, Task Scheduler, WMI events, Display | `crates/omenmon-core/src/os/{security,com,task_scheduler,wmi_event,display,single_instance}.rs` |
| Opt-in WinHTTP Auto-Updater, Offline Mode & CNG SHA-256 | `crates/omenmon-core/src/os/{updater,sha256}.rs`, `crates/omenmon-gui/ui/{settings,dialogs}.slint` |
| Config XML schema & atomic persistence | `crates/omenmon-core/src/config/{mod,models,xml_schema}.rs` |
| Add or modify a CLI subcommand / verb | `crates/omenmon-cli/src/{args,main}.rs` & `crates/omenmon-cli/src/commands/*.rs` (+ `docs/MANUAL.md` drift guard) |
| GUI actor, IPC, tray icon/menu, Win32 helpers | `crates/omenmon-gui/src/{actor,state,main,ipc,tray,tray_icon_gen,win32_ui,help_model,lib}.rs` |
| Aurora Slint UI theme, widgets & views | `crates/omenmon-gui/ui/{theme,common,main,dashboard,fan_curves,power_gpu,lighting,ec_view,settings,help,dialogs}.slint` |
| Diagnostics & probe report formatting | `crates/omenmon-core/src/diag.rs`, `crates/omenmon-cli/src/commands/{diag,probe}.rs` |
| Embedded user manual (`omenmon man` + GUI `F1`) | `docs/MANUAL.md` (parsed by `crates/omenmon-core/src/manual.rs`) |
| E2E & adversarial tests | `crates/omenmon-e2e/tests/tier{1_features,2_boundaries,3_pairwise,4_scenarios,5_adversarial}.rs` |
| Packaging (WiX v4 MSI, CycloneDX SBOM, `winget`) | `packaging/{wix,sbom,winget}/`, `packaging/README.md` |
| CI, Release & Dependabot automation | `.github/workflows/{ci,release}.yml`, `.github/dependabot.yml`, `deny.toml`, `rust-toolchain.toml` — see `docs/RELEASING.md` |
