# OmenMon-Reborn v2.0.0 — Release Runbook

A concrete, copy-paste-able checklist for cutting a Rust v2.0.0+ release. Written for the maintainer (`seakyy`) on Windows 10/11 x64 with Rust stable + Visual Studio 2022+ C++ Build Tools installed.

The first time you run through this flow on a new branch, test on a pre-release tag (e.g. `v2.0.0-rc1`) or trigger `.github/workflows/release.yml` manually via `workflow_dispatch` so any rough edges show up before a public release.

---

## TL;DR — Every Release, in Order

```powershell
# 1. Bump version & promote changelog
#    Edit: Cargo.toml         ([workspace.package] version = "2.X.Y")
#    Edit: OmenMon.manifest   (<a1:assemblyIdentity version="2.X.Y.0" .../>)
#    Edit: CHANGELOG.md       (promote "## [Unreleased]" to "## [2.X.Y] - YYYY-MM-DD")
#    Edit: docs/MANUAL.md     (update header version if major/minor changed)

# 2. Build debug CLI first (mandatory before E2E ProcessRunner tests!)
cargo build --locked -p omenmon-cli

# 3. Run zero-warning Clippy gate & full workspace test suite (550+ tests)
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked --no-fail-fast

# 4. Optional: export & visually inspect all 21 software-rendered GUI screenshots
$env:OMENMON_SNAPSHOT_DIR = "$env:TEMP\omenmon-snapshots"
cargo test --locked -p omenmon-gui --lib test_software_renderer_all_7_tabs_and_min_width_render_cleanly -- --nocapture

# 5. Build optimized release binaries (embeds OmenMon.manifest with requireAdministrator)
cargo build --release --locked --workspace

# 6. Verify release outputs & inspect local SHA-256 hashes
Get-Item target\release\omenmon.exe, target\release\omenmon-gui.exe, OmenMon.xml | Select-Object Name, Length
Get-FileHash -Algorithm SHA256 target\release\omenmon.exe, target\release\omenmon-gui.exe

# 7. Commit version bump + changelog & push
git add -A
git commit -m "Release v2.0.0"
git push origin main

# 8. Tag and push the tag — fires .github/workflows/release.yml automatically
git tag v2.0.0
git push origin v2.0.0

# 9. GitHub Actions automatically runs Stage 1 (Test & Lint), Stage 2 (Build & Optional Sign),
#    and Stage 3 (Package OmenMon-v2.0.0-Release.zip, SHA256SUMS.txt, publish GitHub Release).
```

That's the whole flow. The rest of this document explains the **why**, the workflow architecture, and the **what if**.

---

## Prerequisites (One-Time)

Install once on your Windows x64 build machine:

- **Rust stable toolchain** supporting **Rust edition 2024** with `clippy`:
  ```powershell
  rustup update stable
  rustup component add clippy
  rustc --version
  ```
- **Visual Studio 2022+ C++ Build Tools** (MSVC x64 toolset + Windows 10/11 SDK for `link.exe`, Win32 import libraries, and `rc.exe` used by `winresource`).
- **No GPU / OpenGL SDKs required**: `omenmon-gui` compiles Slint 1.18 with `renderer-software` + `backend-winit` (`default-features = false`).
- **PawnIO** installed from <https://pawnio.eu/> for live hardware smoke testing on an HP laptop.
- **`gh` CLI** (optional) if managing releases from the terminal; GitHub Actions handles publication automatically via `GITHUB_TOKEN`.

Verify the signed PawnIO module exists before any Release build:

```powershell
Test-Path Resources\LpcACPIEC.bin
Get-Item Resources\LpcACPIEC.bin | Select-Object Name, Length
```

Both `.github/workflows/ci.yml` and `.github/workflows/release.yml` fail fast if `Resources\LpcACPIEC.bin` is missing, because `omenmon-core` embeds it via `include_bytes!`. See `Resources/PAWN_BUILD.md` for details.

---

## Step 1 — Version Bump & Changelog

Keep these files in sync:

### `Cargo.toml`
```toml
[workspace.package]
version = "2.0.0"
edition = "2024"
```
All four workspace crates (`omenmon-core`, `omenmon-cli`, `omenmon-gui`, `omenmon-e2e`) inherit `version.workspace = true`, and `winresource` stamps Windows `VERSIONINFO` metadata on `omenmon.exe` and `omenmon-gui.exe` from Cargo's package version.

### `OmenMon.manifest`
```xml
<a1:assemblyIdentity version="2.0.0.0" processorArchitecture="*" name="OmenMon" type="win32"/>
```
`crates/omenmon-cli/build.rs` and `crates/omenmon-gui/build.rs` embed `OmenMon.manifest` (which declares `requireAdministrator`, `PerMonitorV2`, `longPathAware=true`, and `activeCodePage=UTF-8`) **only in `--release` builds** so debug builds and `cargo test` run unprivileged.

### `CHANGELOG.md`
Promote `## [Unreleased]` to a real version section:

```markdown
## [2.0.0] - 2026-12-27

> Short one-paragraph summary.

### Added
- ...
### Fixed
- ...
```

`.github/workflows/release.yml` extracts release notes from `CHANGELOG.md` using `awk`:
- For tag `v2.0.0` (`VERSION="2.0.0"`), it matches either `## [2.0.0]` or `## [2.0.0-reborn]` and copies everything until the next `## ` heading.
- **Do not** include a `v` inside the brackets (`## [v2.0.0]` will not match).

---

## Step 2 — Local Build, Lint, Test & Visual Gate

Run the exact commands CI runs:

```powershell
# 1. Build fresh debug CLI before E2E (required by omenmon-e2e ProcessRunner & t5_027)
cargo build --locked -p omenmon-cli

# 2. Zero-warning Clippy lint across all workspace targets
cargo clippy --workspace --all-targets --locked -- -D warnings

# 3. Full automated workspace suite (555 passed, 0 failed, 3 live-hardware ignored)
cargo test --workspace --locked --no-fail-fast

# 4. Release binaries (thin LTO, opt-level="z", codegen-units=1, strip="symbols", overflow-checks=true)
cargo build --release --locked --workspace
```

Check four things before tagging:

1. **Clippy exits `0` with 0 warnings.** Never ship with warnings.
2. **All runnable tests pass (`0` failures).** Current v2.0.0 baseline: **555 passed, 0 failed, 3 ignored** (`omenmon-core` 207, `omenmon-cli` 80, `omenmon-gui` 58 [`lib` 49 + `bin` 9], `omenmon-e2e` 210).
   - If you edited `docs/MANUAL.md`, make sure Step 1 (`cargo build --locked -p omenmon-cli`) ran **after** your edit so `t5_027_cli_subprocess_man_manual_suite` tests the newly embedded manual.
3. **Optional live-hardware tests** (on an elevated HP Omen/Victus laptop):
   ```powershell
   cargo test -p omenmon-core -- --ignored --nocapture
   ```
4. **Optional 21-screenshot visual verification (`OMENMON_SNAPSHOT_DIR`)**:
   ```powershell
   $env:OMENMON_SNAPSHOT_DIR = "$env:TEMP\omenmon-snapshots"
   cargo test --locked -p omenmon-gui --lib test_software_renderer_all_7_tabs_and_min_width_render_cleanly -- --nocapture
   ```
   Exports `tab0_dashboard.png`..`tab6_help.png` (`1100×720`), `narrow_tab0.png`..`narrow_tab6.png` (`880×600`), and `dialog0.png`..`dialog6.png` (`1100×720`) via headless `MinimalSoftwareWindow`.
5. **Release outputs exist and sizes look sane**:
   - `target\release\omenmon.exe` (~2.34 MiB / `2,454,528` bytes)
   - `target\release\omenmon-gui.exe` (~18.11 MiB / `18,986,496` bytes)
   - `OmenMon.xml` present at repository root.

---

## Step 3 — CI & Release Workflow Map

### `.github/workflows/ci.yml` (`OmenMon CI`)
- **Triggers:** Pushes to `master`, `main`, `release/*`, `v2.0.0*`; pull requests to `master` / `main`; `workflow_dispatch`.
- **Runner:** `windows-2022` with `dtolnay/rust-toolchain@stable` (`clippy`) and `Swatinem/rust-cache@v2`.
- **Steps:**
  1. Verifies `Resources\LpcACPIEC.bin` exists.
  2. `cargo build --locked -p omenmon-cli`
  3. `cargo clippy --workspace --all-targets --locked -- -D warnings`
  4. `cargo test --workspace --locked --no-fail-fast`
  5. `cargo build --release --locked --workspace`
  6. Verifies `target\release\omenmon.exe`, `target\release\omenmon-gui.exe`, and `OmenMon.xml`.
  7. Uploads `OmenMon-CI-Binaries` artifact.

### `.github/workflows/release.yml` (`OmenMon Release`)
- **Triggers:** Push of any `v*` tag (`git push origin v2.0.0`) or manual `workflow_dispatch` with `tag_name` input.
- **Stage 1 — `test-and-lint` (`windows-2022`):**
  - Runs `cargo build --locked -p omenmon-cli`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, and `cargo test --workspace --locked --no-fail-fast`. Blocks release if any lint or test fails.
- **Stage 2 — `build-release` (`windows-2022`, `needs: test-and-lint`):**
  - Verifies `Resources\LpcACPIEC.bin` and runs `cargo build --release --locked --workspace`.
  - If repository secret `CODE_SIGN_CERT` (base64-encoded `.pfx`) is configured, decodes it and Authenticode-signs `target\release\omenmon.exe` and `target\release\omenmon-gui.exe` using Windows Kits 10 `signtool.exe` (`/fd sha256 /td sha256 /tr http://timestamp.digicert.com/`).
  - Uploads `release-binaries` artifact (`omenmon.exe`, `omenmon-gui.exe`, `OmenMon.xml`).
- **Stage 3 — `package-and-release` (`windows-2022`, `needs: [test-and-lint, build-release]`):**
  - Extracts the matching version section from `CHANGELOG.md` into `release-notes.md`.
  - Stages and zips `OmenMon-<tag>-Release.zip` containing:
    - `omenmon.exe`, `omenmon-gui.exe`, `OmenMon.xml`
    - `README.md`, `get-started.md`, `CHANGELOG.md`, `ARCHITECTURE.md`, `LICENSE.md`, `SECURITY.md`
    - `docs\MANUAL.md`
  - Generates `SHA256SUMS.txt` containing SHA-256 digests for `OmenMon-<tag>-Release.zip`, `omenmon.exe`, and `omenmon-gui.exe`.
  - Publishes or updates (`--clobber`) the GitHub Release via `gh release create` / `gh release edit` with `OmenMon-<tag>-Release.zip`, `omenmon.exe`, `omenmon-gui.exe`, and `SHA256SUMS.txt` attached.

---

## Step 4 — Tagging, Re-Running & Rollback

```powershell
git tag v2.0.0
git push origin v2.0.0
```

- **Re-running a release idempotently:** Trigger **Actions -> OmenMon Release -> Run workflow** and enter `v2.0.0`. Stage 3 detects an existing release via `gh release view` and updates its notes and assets (`--clobber`) without creating duplicates.
- **Deleting a bad tag (last resort):**
  ```powershell
  git tag -d v2.0.0
  git push origin :refs/tags/v2.0.0
  ```
  Then remove the GitHub Release from the Releases UI.

### Verifying Release Checksums
Users verify downloads against the CI-generated `SHA256SUMS.txt`:
```powershell
Get-FileHash -Algorithm SHA256 .\OmenMon-v2.0.0-Release.zip, .\omenmon.exe, .\omenmon-gui.exe
```
```bash
sha256sum -c SHA256SUMS.txt
```

---

## Step 5 — Post-Release Housekeeping

1. **Pin major/security releases** on the GitHub Releases page (`... -> Pin release`).
2. **Comment & close resolved issues** with the release tag so affected users know to re-test.
3. **Ensure `## [Unreleased]` remains at the top of `CHANGELOG.md`** for the next development cycle.

---

## Module Rotation (PawnIO `LpcACPIEC.bin`)

The PawnIO module ships as an unmodified Microsoft-signed binary from upstream. When `PawnIO.Modules` publishes an update:

```powershell
# 1. Download release_X_Y_Z.zip from https://github.com/namazso/PawnIO.Modules/releases
#    and extract LpcACPIEC.bin.

# 2. Replace the embedded copy
Copy-Item C:\path\to\LpcACPIEC.bin Resources\LpcACPIEC.bin -Force
Get-Item Resources\LpcACPIEC.bin | Select-Object Name, Length   # expect roughly 2-3 KB

# 3. Rebuild & run verification
cargo build --locked -p omenmon-cli
cargo test --workspace --locked --no-fail-fast
cargo build --release --locked --workspace

# 4. Smoke-test on elevated HP hardware
.\target\release\omenmon.exe diag   # verify PawnIO driver opens cleanly

# 5. Commit
git add Resources/LpcACPIEC.bin
git commit -m "chore(driver): rotate LpcACPIEC.bin to release_X_Y_Z"
```

See `Resources/PAWN_BUILD.md` for signing and compatibility details.

---

## Diagnostic Toolkit (Triaging User Issues)

Ask users reporting hardware or UI issues to run **one** of:
- **`omenmon.exe diag --save`** — writes serial-redacted `OmenMon-Diag-YYYYMMDD-HHMMSS.md` next to the binary.
- **GUI top bar -> Diagnostics -> Copy / Save** — identical bundle (with opt-in `Include Serial` unchecked by default).

Key sections to inspect:
- **Environment & Elevation:** OmenMon version, OS build, Administrator status, PawnIO DLL/driver status.
- **Model Resolution & AutoCal:** Native `<Model>` match vs `AutoDetector` vs `default_2022()`, plus `KnownBoards` / `OmenMon-AutoCal.xml` state.
- **Well-Known Registers & EC Trace:** Plausibility warnings and recent `EcTrace` operations.
- **Crash & Runtime Logs:** Timestamped `OmenMon-crash-YYYYMMDD-HHMMSS.log` (beside the binary or under `%LOCALAPPDATA%\OmenMon\logs\`, 10-file rotation, PII-redacted) and rotating GUI log at `%LOCALAPPDATA%\OmenMon\logs\omenmon-gui.log` (2 MiB rotation).

---

## Troubleshooting Release Issues

- **Release workflow did not trigger:** Confirm you pushed the tag itself (`git push origin v2.0.0`), not only the branch.
- **Release notes fell back to generic text:** Verify `CHANGELOG.md` contains `## [2.0.0]` or `## [2.0.0-reborn]` (without `v`).
- **`Resources\LpcACPIEC.bin missing!` error:** Restore the signed blob from `PawnIO.Modules` releases before building.
- **`t5_027_cli_subprocess_man_manual_suite` fails after editing `docs/MANUAL.md`:** Run `cargo build --locked -p omenmon-cli` first so `target\debug\omenmon.exe` embeds the updated `docs/MANUAL.md`.
- **Windows Defender false positive on a new release:** Submit the affected release binary (`omenmon.exe` or `omenmon-gui.exe`) to <https://www.microsoft.com/wdsi/filesubmission> as a false positive (typically cleared within 48 hours). See `SECURITY.md`.

---

## Release Checklist

```text
[ ] Version updated in Cargo.toml, OmenMon.manifest, and CHANGELOG.md (no "v" in brackets)
[ ] `cargo build --locked -p omenmon-cli` succeeded
[ ] `cargo clippy --workspace --all-targets --locked -- -D warnings` — 0 warnings
[ ] `cargo test --workspace --locked --no-fail-fast` — 550+ passed, 0 failed
[ ] Optional: 21 PNG screenshots audited via OMENMON_SNAPSHOT_DIR
[ ] `cargo build --release --locked --workspace` — omenmon.exe & omenmon-gui.exe verified
[ ] Branch commit pushed
[ ] Tag pushed: `git tag vX.Y.Z; git push origin vX.Y.Z`
[ ] `.github/workflows/release.yml` Stages 1, 2, 3 all green
[ ] GitHub Release contains OmenMon-vX.Y.Z-Release.zip, omenmon.exe, omenmon-gui.exe, SHA256SUMS.txt
[ ] Resolved issues commented & closed; `## [Unreleased]` present at top of CHANGELOG.md
```
