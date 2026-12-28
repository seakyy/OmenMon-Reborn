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

# 2. Verify formatting & build debug CLI first (mandatory before E2E ProcessRunner tests!)
cargo fmt --all -- --check
cargo build --locked -p omenmon-cli

# 3. Run zero-warning Clippy gate & full workspace test suite (578 passed, 0 failed)
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked --no-fail-fast

# 4. Optional: export & visually inspect all 25 software-rendered GUI screenshots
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

# 9. GitHub Actions automatically runs Stage 1 (`validate-and-build` on windows-2022:
#    tag/SemVer/manifest gate, rustfmt/Clippy/tests, release build, mt.exe PE manifest gate,
#    optional Authenticode sign+verify, ZIP & UTF-8 no-BOM SHA256SUMS.txt bundle) and
#    Stage 2 (`publish-release` on ubuntu-latest: strict sha256sum verification, CHANGELOG
#    notes + checksums, SLSA build provenance attestation, and GitHub Release publication).
```

That's the whole flow. The rest of this document explains the **why**, the workflow architecture, and the **what if**.

---

## Prerequisites (One-Time)

Install once on your Windows x64 build machine:

- **Rust stable toolchain** supporting **Rust edition 2024** with `rustfmt` and `clippy`:
  ```powershell
  rustup update stable
  rustup component add rustfmt clippy
  rustc --version
  ```
- **Visual Studio 2022+ C++ Build Tools** (MSVC x64 toolset + Windows 10/11 SDK for `link.exe`, Win32 import libraries, `rc.exe` used by `winresource`, and `mt.exe`/`signtool.exe`).
- **No GPU / OpenGL SDKs required**: `omenmon-gui` compiles Slint 1.18 with `renderer-software` + `backend-winit` (`default-features = false`).
- **PawnIO** installed from <https://pawnio.eu/> for live hardware smoke testing on an HP laptop.
- **`gh` CLI** (optional) if managing releases from the terminal; GitHub Actions handles publication automatically via `GITHUB_TOKEN`.

Verify the signed PawnIO module and embedded GUI/config assets exist before any Release build:

```powershell
Get-Item Resources\LpcACPIEC.bin, Resources\IoMon.ttf, Resources\Logo128.png, OmenMon.xml, OmenMon.manifest |
  Select-Object Name, Length
```

Both `.github/workflows/ci.yml` (`checks` job) and `.github/workflows/release.yml` (`validate-and-build` gate) fail fast if any required embedded asset (`Resources/LpcACPIEC.bin`, `Resources/IoMon.ttf`, `Resources/Logo128.png`, well-formed `OmenMon.xml`) is missing or empty, or if `Cargo.toml` and `OmenMon.manifest` versions drift. See `Resources/PAWN_BUILD.md` for PawnIO module details.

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

Both CI (`checks` + `build-and-test`) and Release (`validate-and-build`) enforce two strict checks:
1. Source-level alignment: `Cargo.toml` `[workspace.package] version` (`X.Y.Z`) must match `OmenMon.manifest` `version="X.Y.Z.0"` (and the release tag's base `vX.Y.Z`).
2. Post-build PE verification: Windows Kits `mt.exe` extracts embedded resource `#1` from both `target\release\omenmon.exe` and `target\release\omenmon-gui.exe` and asserts `requireAdministrator`, `PerMonitorV2`, `UTF-8`, and `version="X.Y.Z.0"`.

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

`.github/workflows/release.yml` (`publish-release`) extracts release notes from `CHANGELOG.md` using `awk`:
- For tag `v2.0.0` (`VERSION="2.0.0"`), it matches `## [2.0.0]` or `## [2.0.0-reborn]` and copies everything until the next `## ` heading.
- For pre-release tags like `v2.0.0-rc1`, it looks for `## [2.0.0-rc1]` first and falls back to the base version (`## [2.0.0]`) if no dedicated pre-release heading exists.
- It automatically appends a formatted **SHA-256 Checksums & Verification** section (covering `Get-FileHash`, `sha256sum -c`, `gh attestation verify`, and Authenticode signing status).
- **Do not** include a `v` inside the brackets (`## [v2.0.0]` will not match).

---

## Step 2 — Local Build, Lint, Test & Visual Gate

Run the exact commands CI runs:

```powershell
# 1. Verify workspace formatting (enforced by CI `checks` and Release `validate-and-build`)
cargo fmt --all -- --check

# 2. Build fresh debug CLI before E2E (required by omenmon-e2e ProcessRunner & t5_027)
cargo build --locked -p omenmon-cli

# 3. Zero-warning Clippy lint across all workspace targets
cargo clippy --workspace --all-targets --locked -- -D warnings

# 4. Full automated workspace suite (578 passed, 0 failed, 3 live-hardware ignored)
cargo test --workspace --locked --no-fail-fast

# 5. Release binaries (thin LTO, opt-level="z", codegen-units=1, strip="symbols", overflow-checks=true)
cargo build --release --locked --workspace
```

Check five things before tagging:

1. **`rustfmt` and Clippy both exit `0` with 0 diffs/warnings.** Never ship unformatted code or warnings.
2. **All runnable tests pass (`0` failures).** Current v2.0.0 baseline: **578 passed, 0 failed, 3 ignored** (`omenmon-core` 221, `omenmon-cli` 80, `omenmon-gui` 65 [`lib` 55 + `bin` 10], `omenmon-e2e` 212 [`tier5_adversarial` 30]).
   - If you edited `docs/MANUAL.md`, make sure `cargo build --locked -p omenmon-cli` ran **after** your edit so `t5_027_cli_subprocess_man_manual_suite` tests the newly embedded manual.
3. **Optional live-hardware tests** (on an elevated HP Omen/Victus laptop):
   ```powershell
   cargo test -p omenmon-core -- --ignored --nocapture
   ```
4. **Optional 25-screenshot visual verification (`OMENMON_SNAPSHOT_DIR`)** (also automated in CI and uploaded as `OmenMon-UI-Screenshots`):
   ```powershell
   $env:OMENMON_SNAPSHOT_DIR = "$env:TEMP\omenmon-snapshots"
   cargo test --locked -p omenmon-gui --lib test_software_renderer_all_7_tabs_and_min_width_render_cleanly -- --nocapture
   ```
   Exports `tab0_dashboard.png`..`tab6_help.png`, `tab5_settings_updates.png`, `tab5_settings_offline.png` (`1100×720`), `narrow_tab0.png`..`narrow_tab6.png`, `narrow_tab5_updates.png` (`880×600`), and `dialog0.png`..`dialog7.png` (`1100×720`) via headless `MinimalSoftwareWindow`.
5. **Release outputs & embedded `#1` PE manifests look sane**:
   - `target\release\omenmon.exe` (~2.34 MiB / `2,454,528` bytes)
   - `target\release\omenmon-gui.exe` (~18.11 MiB / `18,986,496` bytes)
   - `OmenMon.xml` present at repository root.
   - Optional local manifest check with Windows Kits `mt.exe`:
     ```powershell
     mt.exe -nologo "-inputresource:target\release\omenmon.exe;#1" "-out:$env:TEMP\cli.manifest"
     Get-Content "$env:TEMP\cli.manifest"
     ```

---

## Step 3 — CI, Release & Dependabot Workflow Map

### `.github/workflows/ci.yml` (`OmenMon CI`)
- **Triggers:** Pushes to `master`, `main`, `release/*`, `v2.0.0*`; pull requests to `master`, `main`, `v2.0.0*`; `workflow_dispatch`.
- **Governance:** Top-level least-privilege `permissions: { contents: read }`, global `CARGO_TERM_COLOR: always`, Node-24 native GitHub Actions (`actions/checkout@v7`, `actions/upload-artifact@v7`), and per-PR/branch concurrency cancellation (never cancelling pushes to `master`/`main`).
- **Job 1 — `checks` (`ubuntu-latest`, 10m timeout):**
  1. `dtolnay/rust-toolchain@stable` (`components: rustfmt`) -> `cargo fmt --all -- --check`.
  2. Python asset & version integrity gate: verifies `Resources/LpcACPIEC.bin`, `Resources/IoMon.ttf`, `Resources/Logo128.png`, `OmenMon.xml` (well-formed `<OmenMon>` XML), and asserts `Cargo.toml` `[workspace.package] version` (`X.Y.Z`) matches `OmenMon.manifest` `version="X.Y.Z.0"` (plus `requireAdministrator`, `PerMonitorV2`, `UTF-8`).
- **Job 2 — `security-audit` (`ubuntu-latest`, push & PRs, 10m timeout):**
  - Installs `cargo-audit` via `taiki-e/install-action@v2` and audits `Cargo.lock` against the RustSec Advisory Database (`--target-os windows --target-arch x86_64`), honoring `.cargo/audit.toml` (which ignores only Linux-only `RUSTSEC-2026-0724` in `zbus`, pulled in exclusively on Linux targets by `i-slint-backend-winit`) on both pushes and pull requests (no GitHub Dependency Graph required), writing a Markdown summary to `$GITHUB_STEP_SUMMARY` and failing on security vulnerabilities.
- **Job 3 — `build-and-test` (`windows-2022`, `pwsh`, 35m timeout):**
  - Configures LF checkout (`git config --global core.autocrlf false`, matching `.gitattributes`), and uses `dtolnay/rust-toolchain@stable` (`components: clippy`) and `Swatinem/rust-cache@v2` (`shared-key: omenmon-win-x64`).
  1. `cargo build --locked -p omenmon-cli`
  2. `cargo clippy --workspace --all-targets --locked -- -D warnings`
  3. `cargo test --workspace --locked --no-fail-fast`
  4. **Headless Aurora UI Visual Snapshot Check:** runs `test_software_renderer_all_7_tabs_and_min_width_render_cleanly` with `OMENMON_SNAPSHOT_DIR` pointed at `<workspace>/ci-screenshots`, asserts `>= 21` PNGs were rendered (exporting all **25** PNGs including `tab5_settings_updates.png`, `tab5_settings_offline.png`, `narrow_tab5_updates.png`, and `dialog7.png`), and uploads `OmenMon-UI-Screenshots` (`retention-days: 14`).
  5. `cargo build --release --locked --workspace`
  6. **Release Output, PE Manifest & Checksum Gate:** verifies `omenmon.exe`, `omenmon-gui.exe`, and `OmenMon.xml`; extracts embedded `#1` manifests from both EXEs using Windows Kits `mt.exe` and asserts `requireAdministrator`, `PerMonitorV2`, `UTF-8`, and matching workspace version; generates `SHA256SUMS.txt` in **UTF-8 without BOM + LF** (`utf8NoBOM`); and writes a Markdown summary table (sizes, SHA-256, manifest gate, screenshot count) to `$GITHUB_STEP_SUMMARY`.
  7. Uploads `OmenMon-CI-Binaries` (`omenmon.exe`, `omenmon-gui.exe`, `OmenMon.xml`, `SHA256SUMS.txt`, `retention-days: 14`).

### `.github/workflows/release.yml` (`OmenMon Release`)
- **Triggers:** Push of any `v*` tag (`git push origin v2.0.0`) or manual `workflow_dispatch` with inputs:
  - `tag_name` (string, required) — exact git tag to check out and release (e.g. `v2.0.0` or `v2.0.0-rc1`).
  - `draft` (boolean, default `false`) — create/update the GitHub Release as a draft.
  - `prerelease` (choice: `auto` / `true` / `false`, default `auto`) — `auto` marks tags containing a `-` suffix (e.g. `v2.0.0-rc1`) as pre-releases.
- **Governance:** Non-cancelling per-tag concurrency (`release-${{ inputs.tag_name || github.ref_name }}`), top-level least-privilege `permissions: { contents: read }`, and Node-24 native GitHub Actions (`actions/checkout@v7`, `actions/upload-artifact@v7`, `actions/download-artifact@v8`, `actions/attest-build-provenance@v4`).
- **Stage 1 — `validate-and-build` (`windows-2022`, `pwsh`, 45m timeout, `permissions: { contents: read }`):**
  1. Checks out the exact release ref (`ref: ${{ inputs.tag_name || github.ref }}`) — works identically for both tag pushes and `workflow_dispatch`.
  2. **Strict Tag / SemVer / Asset / Manifest Gate:** validates `^v(\d+\.\d+\.\d+)(-[0-9A-Za-z.-]+)?$`, verifies embedded assets, and asserts `Cargo.toml` (`X.Y.Z`) and `OmenMon.manifest` (`X.Y.Z.0`) match the tag's base version.
  3. **Single warm Cargo pipeline** (`dtolnay/rust-toolchain@stable` with `rustfmt, clippy` + `Swatinem/rust-cache@v2` `shared-key: omenmon-win-x64`): runs `cargo fmt --all -- --check`, debug `omenmon-cli`, zero-warning `clippy`, full `cargo test --workspace --locked --no-fail-fast`, and `cargo build --release --locked --workspace`.
  4. **Embedded PE Manifest Gate (`mt.exe`):** extracts resource `#1` from both release EXEs and verifies `requireAdministrator`, `PerMonitorV2`, `UTF-8`, and `version="X.Y.Z.0"`.
  5. **Hardened Optional Authenticode Signing:** if repository secret `CODE_SIGN_CERT` (base64-encoded `.pfx`) is configured, decodes it via `[Convert]::FromBase64String` into `$env:RUNNER_TEMP\omenmon-sign.pfx` (never inside the repo workspace), passes optional `CODE_SIGN_PASSWORD` via `/p` when non-empty, runs `signtool sign` (`/fd sha256 /td sha256 /tr http://timestamp.digicert.com/`) and `signtool verify /pa /v` on both EXEs, and removes the `.pfx` in an `if: always()` cleanup step.
  6. **Packaging & Checksums:** stages and zips `OmenMon-<tag>-Release.zip` (`omenmon.exe`, `omenmon-gui.exe`, `OmenMon.xml`, `README.md`, `get-started.md`, `CHANGELOG.md`, `ARCHITECTURE.md`, `LICENSE.md`, `SECURITY.md`, `docs/MANUAL.md`), generates **UTF-8 without BOM (LF)** `SHA256SUMS.txt` covering the ZIP and both EXEs, and uploads `release-bundle` (`retention-days: 7`).
- **Stage 2 — `publish-release` (`ubuntu-latest`, `needs: validate-and-build`, 15m timeout, `permissions: { contents: write, id-token: write, attestations: write }`):**
  1. Checks out the release tag and downloads `release-bundle` into `dist/`.
  2. **Checksums & Zero-BOM Gate:** asserts `dist/SHA256SUMS.txt` has no UTF-8 BOM and no CRLF line endings, then runs `sha256sum -c --strict SHA256SUMS.txt` inside `dist/`.
  3. Extracts the matching version section from `CHANGELOG.md` and appends a formatted SHA-256 checksum, verification, SLSA attestation, and Authenticode status block.
  4. **SLSA Build Provenance Attestation:** runs `actions/attest-build-provenance@v4` across `dist/OmenMon-*.zip`, `dist/omenmon.exe`, and `dist/omenmon-gui.exe`.
  5. Publishes or updates (`--clobber`) the GitHub Release via `gh release create` / `gh release edit` honoring `--draft` and `--prerelease`, attaching `OmenMon-<tag>-Release.zip`, `omenmon.exe`, `omenmon-gui.exe`, and `SHA256SUMS.txt` (both standalone EXEs and `SHA256SUMS.txt` are required by OmenMon's opt-in CNG SHA-256 self-updater), and writes a release summary table to `$GITHUB_STEP_SUMMARY`.

### `.github/dependabot.yml` (Automated Dependency Updates)
- Schedules weekly Monday (06:00 UTC) update checks for both `cargo` (`/`, commit prefix `chore(deps)`) and `github-actions` (`/`, commit prefix `chore(ci)`), capped at `open-pull-requests-limit: 5` per ecosystem.
- Groups `minor` and `patch` updates into clean batched PRs while leaving `major` upgrades as individual PRs for explicit review.

---

## Step 4 — Tagging, Re-Running & Rollback

```powershell
git tag v2.0.0
git push origin v2.0.0
```

- **Dry-run draft or idempotent re-run:** Trigger **Actions -> OmenMon Release -> Run workflow**, enter `tag_name` (e.g. `v2.0.0` or `v2.0.0-rc1`), and optionally toggle `draft` (`true`/`false`) or `prerelease` (`auto`/`true`/`false`). Stage 1 checks out that exact tag, and Stage 2 detects any existing release via `gh release view` and updates its metadata and assets (`--clobber`) without creating duplicates.
- **Deleting a bad tag (last resort):**
  ```powershell
  git tag -d v2.0.0
  git push origin :refs/tags/v2.0.0
  ```
  Then remove the GitHub Release from the Releases UI.

### Verifying Release Checksums & SLSA Provenance
Users verify downloads against the UTF-8 (no BOM) `SHA256SUMS.txt` and GitHub SLSA Build Provenance attestations:
```powershell
Get-FileHash -Algorithm SHA256 .\OmenMon-v2.0.0-Release.zip, .\omenmon.exe, .\omenmon-gui.exe
gh attestation verify .\OmenMon-v2.0.0-Release.zip --repo seakyy/OmenMon-Reborn
```
```bash
sha256sum -c SHA256SUMS.txt
gh attestation verify OmenMon-v2.0.0-Release.zip --repo seakyy/OmenMon-Reborn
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
- **Tag / Version / Manifest gate failed:** Ensure the pushed tag matches `^vX.Y.Z(-prerelease)?$`, `Cargo.toml` `[workspace.package] version` equals `X.Y.Z`, and `OmenMon.manifest` `<a1:assemblyIdentity version="X.Y.Z.0" .../>` matches.
- **`rustfmt` gate failed:** Run `cargo fmt --all` locally, commit the formatting diff, and push again.
- **Authenticode signing failed:** Verify `CODE_SIGN_CERT` is valid base64 of the `.pfx` and set `CODE_SIGN_PASSWORD` if the `.pfx` is password-protected. (The temporary `.pfx` under `$env:RUNNER_TEMP` is always deleted even on failure.)
- **Release notes fell back to generic text:** Verify `CHANGELOG.md` contains `## [2.0.0]` or `## [2.0.0-reborn]` (without `v`).
- **`Resources\LpcACPIEC.bin missing!` error:** Restore the signed blob from `PawnIO.Modules` releases before building.
- **`t5_027_cli_subprocess_man_manual_suite` fails after editing `docs/MANUAL.md`:** Run `cargo build --locked -p omenmon-cli` first so `target\debug\omenmon.exe` embeds the updated `docs/MANUAL.md`.
- **Windows Defender false positive on a new release:** Submit the affected release binary (`omenmon.exe` or `omenmon-gui.exe`) to <https://www.microsoft.com/wdsi/filesubmission> as a false positive (typically cleared within 48 hours). See `SECURITY.md`.

---

## Release Checklist

```text
[ ] Version updated in Cargo.toml (X.Y.Z), OmenMon.manifest (X.Y.Z.0), and CHANGELOG.md (no "v" in brackets)
[ ] `cargo fmt --all -- --check` — 0 formatting diffs
[ ] `cargo build --locked -p omenmon-cli` succeeded
[ ] `cargo clippy --workspace --all-targets --locked -- -D warnings` — 0 warnings
[ ] `cargo test --workspace --locked --no-fail-fast` — 578 passed, 0 failed
[ ] Optional: 25 PNG screenshots audited via OMENMON_SNAPSHOT_DIR (also uploaded by CI)
[ ] `cargo build --release --locked --workspace` — omenmon.exe & omenmon-gui.exe + embedded manifests verified
[ ] Branch commit pushed
[ ] Tag pushed: `git tag vX.Y.Z; git push origin vX.Y.Z`
[ ] `.github/workflows/release.yml` Stage 1 (`validate-and-build`) & Stage 2 (`publish-release`) both green
[ ] GitHub Release contains OmenMon-vX.Y.Z-Release.zip, omenmon.exe, omenmon-gui.exe, UTF-8 no-BOM SHA256SUMS.txt, and SLSA build provenance attestations
[ ] Resolved issues commented & closed; `## [Unreleased]` present at top of CHANGELOG.md
```
