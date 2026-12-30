# Enterprise & IT Fleet Deployment Guide (v2.0.0)

This guide covers deploying, configuring, securing, automating, and cleanly uninstalling **OmenMon-Reborn v2.0.0** across managed Windows 10/11 x64 HP Omen and Victus laptop fleets using MSI, Microsoft Intune, Group Policy (GPO), or `winget`.

---

## 1. Prerequisites & Supply-Chain Verification

Before promoting OmenMon-Reborn to internal deployment rings, verify the release bundle against its published checksums, Software Bill of Materials (SBOM), and SLSA Build Provenance attestations:

- **Release Artifacts (per tag `<tag>`):**
  - `OmenMon-<tag>-x64.msi` — WiX v4 x64 per-machine installer
  - `OmenMon-<tag>-Release.zip` — Portable x64 bundle
  - `omenmon-gui.exe` & `omenmon.exe` — Standalone x64 executables
  - `OmenMon-<tag>-sbom.cdx.json` — CycloneDX 1.5 SBOM for vulnerability/license ingestion
  - `SHA256SUMS.txt` — UTF-8 (no BOM, LF) SHA-256 manifest
- **Verification commands:**
  ```powershell
  Get-FileHash -Algorithm SHA256 .\OmenMon-v2.0.0-x64.msi, .\OmenMon-v2.0.0-sbom.cdx.json
  Get-Content .\SHA256SUMS.txt
  gh attestation verify .\OmenMon-v2.0.0-x64.msi --repo seakyy/OmenMon-Reborn
  ```
- **Legal & License Review:** See [`THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md) and [`LICENSE.md`](../LICENSE.md). The combined MSI/ZIP release and `omenmon-gui.exe` are distributed under `GPL-3.0-only` (matching Slint 1.18.1); `omenmon-core` and `omenmon-cli` are `GPL-3.0-or-later`.

---

## 2. Fleet-Wide PawnIO Driver Deployment

Direct Embedded Controller (EC) telemetry and fan curve control require the Microsoft-signed **[PawnIO](https://pawnio.eu/)** kernel driver (`PawnIO.sys` + `PawnIOLib.dll`). PawnIO is **not** bundled inside the OmenMon-Reborn MSI because it is distributed and maintained upstream by [namazso/PawnIO](https://github.com/namazso/PawnIO).

### Deployment Recommendations

1. **Install PawnIO before OmenMon-Reborn** (or declare PawnIO as a prerequisite dependency in Intune / SCCM).
2. **Silent PawnIO installation:** Package the official signed PawnIO installer from <https://pawnio.eu/> using its silent flag (verify current silent arguments for your downloaded PawnIO release, e.g., `PawnIO_setup.exe -install -silent`).
3. **HVCI / Memory Integrity Compatibility:** PawnIO is Microsoft-signed and compatible with Windows 11 Memory Integrity (HVCI). OmenMon-Reborn embeds the official namazso-signed `LpcACPIEC.bin` module directly inside the binary (ports `0x62`/`0x66` only; no untrusted sidecar `.bin` files are loaded from disk).
4. **Hardened DLL Resolution:** `omenmon-core` resolves `PawnIOLib.dll` strictly in trust order:
   1. `HKLM\SOFTWARE\PawnIO\InstallDir`
   2. `C:\Program Files\PawnIO\PawnIOLib.dll` and `C:\Program Files (x86)\PawnIO\PawnIOLib.dll`
   3. Authenticode-verified sidecar `<exe_dir>\PawnIOLib.dll` (when running elevated, unsigned sidecar DLLs in user-writable folders are refused via `WinVerifyTrust`).
5. **WMI-Only Fleets (Optional):** If your fleet only needs BIOS WMI operations (performance modes, GPU MUX, Battery Care, PL1/PL4 limits), OmenMon-Reborn still operates gracefully without PawnIO while reporting EC unavailability cleanly.

---

## 3. Silent MSI Installation (`OmenMon-v2.0.0-x64.msi`)

The WiX v4 MSI installs per-machine (`Scope="perMachine"`) to `C:\Program Files\OmenMon\` with `UpgradeCode` `8D4E9F2A-7B1C-4E6A-9F3D-2C5A1B8E4D70` and supports clean in-place upgrades (`MajorUpgrade`).

### MSI Features

| Feature ID | Default | Description |
| :--- | :--- | :--- |
| `MainFeature` | Always installed (`AllowAbsent="no"`) | `omenmon-gui.exe`, `omenmon.exe`, default `OmenMon.xml` (`NeverOverwrite="yes"`), `LICENSE.md`, `THIRD_PARTY_NOTICES.md`, `SECURITY.md`, `README.md`, `docs\MANUAL.md`, `uninstall-cleanup.ps1`, and Start Menu shortcut (`OmenMon Reborn`). |
| `CliPathFeature` | Enabled (`Level="1"`) | Appends `[INSTALLFOLDER]` to the Machine `PATH` environment variable so `omenmon.exe` is available in any terminal. |

### Command-Line Examples (`msiexec`)

```powershell
# Standard silent install (installs GUI, CLI, docs, Start Menu shortcut, and Machine PATH)
msiexec /i OmenMon-v2.0.0-x64.msi /qn /norestart /l*v "%TEMP%\OmenMon-install.log"

# Explicit full feature install
msiexec /i OmenMon-v2.0.0-x64.msi ADDLOCAL=ALL /qn /norestart

# Silent install WITHOUT modifying Machine PATH
msiexec /i OmenMon-v2.0.0-x64.msi ADDLOCAL=MainFeature /qn /norestart

# Silent install to a custom directory
msiexec /i OmenMon-v2.0.0-x64.msi INSTALLFOLDER="D:\Program Files\OmenMon\" /qn /norestart
```

### Microsoft Intune (Win32 App) Deployment

1. Wrap `OmenMon-v2.0.0-x64.msi` using `IntuneWinAppUtil.exe` (or upload directly as a Line-of-Business MSI).
2. **Install behavior:** `System`
3. **Install command:**
   ```cmd
   msiexec /i "OmenMon-v2.0.0-x64.msi" /qn /norestart
   ```
4. **Uninstall command:**
   ```cmd
   msiexec /x "OmenMon-v2.0.0-x64.msi" /qn /norestart
   ```
   *(Or use `msiexec /x {<ProductCode>} /qn /norestart` populated automatically by Intune.)*
5. **Detection rule (File or Registry):**
   - File: `C:\Program Files\OmenMon\omenmon-gui.exe` (Version `>= 2.0.0.0`), **or**
   - Registry: `HKLM\Software\OmenMon\Reborn` value `StartMenuShortcut` (`REG_DWORD == 1`), **or** MSI ProductCode detection.
6. **Dependencies:** Add your PawnIO Win32 package as a required dependency (`Auto install = Yes`).

### Group Policy (GPO) Software Installation

1. Copy `OmenMon-v2.0.0-x64.msi` (and any MST transform if customizing `ADDLOCAL`) to a read-only DFS/SYSVOL/UNC share accessible by `Domain Computers`.
2. In Group Policy Management Editor: **Computer Configuration -> Policies -> Software Settings -> Software installation -> New -> Package**.
3. Select the UNC path and choose **Assigned**.

### `winget` Package Management

Ready-to-submit Windows Package Manager (`winget`) 1.6+ manifests for package ID `OmenMon.OmenMonReborn` (covering both the MSI and Portable ZIP installers) live under `packaging/winget/`. Organizations running private `winget` REST sources can ingest those manifests directly after stamping internal URLs/hashes with `packaging/winget/update-manifests.ps1`.

---

## 4. Managed Configuration (`%PROGRAMDATA%` & `OMENMON_CONFIG`)

OmenMon-Reborn v2.0.0 resolves its active `OmenMon.xml` configuration in strict deterministic order:

1. **Explicit override:** `--config <path>` CLI argument or `OMENMON_CONFIG` environment variable.
2. **Writable portable sidecar:** `<exe_dir>\OmenMon.xml` (only when `<exe_dir>` is writable, such as a Portable ZIP deployment).
3. **Machine-wide managed path:** `%PROGRAMDATA%\OmenMon\OmenMon.xml` (automatically used for standard read-only `C:\Program Files\OmenMon\` MSI installations).
4. **Per-user fallback:** `%APPDATA%\OmenMon\OmenMon.xml`.

Verify the resolved path on any endpoint without elevation:

```powershell
omenmon config path
```

### Deploying a Standard Fleet Baseline

1. Prepare a golden `OmenMon.xml` (for example, configuring `NetworkOfflineMode=true`, `AutoUpdateEnabled=false`, corporate fan curves, `ThermalPanicEnabled`, or `BatteryGlitchGuard`).
2. Distribute the file via GPO File Preferences, Intune Proactive Remediations, or an MDT/SCCM post-install task to:
   ```text
   C:\ProgramData\OmenMon\OmenMon.xml
   ```
3. To lock configuration against standard-user edits, apply NTFS ACLs granting `Administrators` and `SYSTEM` Full Control and `Users` Read-only access on `C:\ProgramData\OmenMon\OmenMon.xml`.
4. Alternatively, define a Machine environment variable `OMENMON_CONFIG` pointing to a centrally managed local path (e.g., `C:\ProgramData\CorpConfig\OmenMon.xml`).

> **Upgrades preserve customizations:** The MSI `OmenMonDefaultConfig` component sets `NeverOverwrite="yes"`, and runtime edits under `%PROGRAMDATA%\OmenMon\OmenMon.xml` are untouched across MSI upgrades.

---

## 5. Air-Gapped & Strict Offline Fleets

OmenMon-Reborn ships with zero telemetry and zero silent network calls on fresh install (`<AutoUpdateEnabled>false</AutoUpdateEnabled>`). For air-gapped, classified, or change-controlled enterprise environments, enforce the master **Offline Mode** kill-switch so OmenMon never opens WinHTTP even if a user clicks **Check for Updates**:

### Via CLI (Scriptable)

```powershell
omenmon config set offline-mode true
omenmon config get offline-mode
```

### Via Managed `OmenMon.xml`

Ensure the `<Config>` section of `%PROGRAMDATA%\OmenMon\OmenMon.xml` contains:

```xml
<NetworkOfflineMode>true</NetworkOfflineMode>
<AutoUpdateEnabled>false</AutoUpdateEnabled>
```

When `<NetworkOfflineMode>true</NetworkOfflineMode>` is set:
- Every update check and download path returns `UpdateError::OfflineModeEnabled` before `WinHttpOpen` is ever called.
- Both `omenmon update check` / `omenmon update install` and the GUI **Check for Updates** controls refuse network access.
- Manage updates centrally via MSI superseding in Intune, SCCM, or GPO instead of self-updating.

---

## 6. CLI Automation & Fleet Scripting

### Privilege Model (`asInvoker` vs `requireAdministrator`)

- `omenmon.exe` embeds `OmenMon-cli.manifest` with **`asInvoker`**:
  - Read-only/non-hardware commands (`--help`, `--version`, `man`, `config`, `completions`) execute immediately in standard user shells and CI/RMM pipes without triggering UAC prompts.
  - Hardware-touching commands (`bios`, `fan`, `ec`, `ecmon`, `cal`, `batcare`, `task`) require an elevated Administrator or `SYSTEM` context (such as an Intune remediation script or Scheduled Task) and exit cleanly with documented error codes when run unprivileged.
- `omenmon-gui.exe` embeds `OmenMon.manifest` with **`requireAdministrator`** for interactive desktop use.

### Key Automation Commands & Flags

```powershell
# Machine-readable JSON output + disable ANSI color codes for log collectors
$env:NO_COLOR = "1"
omenmon probe --json --no-color
omenmon fan --json --no-color
omenmon bios --json --no-color

# Query or update configuration keys programmatically
omenmon config path
omenmon config get offline-mode
omenmon config set offline-mode true
omenmon config reset

# Manage display refresh rate, display sleep, or WCS color profiles
omenmon display refresh 60
omenmon display off
omenmon display reload-color

# Check or install updates (on online fleets with opt-in updater policy)
omenmon update check --json
omenmon update install

# Set HP Battery Care charge ceiling (80% recommended for docked fleet laptops)
omenmon batcare 80%
# With BIOS setup password via stdin or environment variable (avoids process cmdline leakage)
$env:OMENMON_BIOS_PASSWORD = $biosSecret; omenmon batcare 80%

# Generate shell tab completions for IT admin workstations
omenmon completions powershell | Out-File -Encoding utf8 "$PROFILE.CurrentUserAllHosts"
```

### Standard Exit Codes

| Exit Code | Meaning |
| :---: | :--- |
| `0` | Success |
| `1` | BIOS / WMI interface error (including insufficient privileges or unsupported BIOS call) |
| `2` | Embedded Controller / PawnIO error, safety-guard block, or invalid CLI arguments |
| `3` | Configuration (`OmenMon.xml`) or file I/O error |
| `4` | Task Scheduler, headless `-Run`, or GUI Named Pipe IPC error |

> **Privacy note:** `omenmon probe` and `omenmon diag` redact motherboard serial numbers (`[REDACTED]`) by default. Pass `--with-serial` only when explicitly collecting asset serials into a secure CMDB.

---

## 7. Internal Code Signing, Defender & SmartScreen Policies

If your organization enforces Windows Defender Application Control (WDAC), AppLocker, or Microsoft Defender SmartScreen in block mode:

1. **Internal Authenticode Signing (Recommended):**
   - Verify the upstream release via `SHA256SUMS.txt` and `gh attestation verify`.
   - Sign `omenmon-gui.exe`, `omenmon.exe`, and `OmenMon-v2.0.0-x64.msi` with your enterprise Authenticode certificate (trusted by fleet endpoints via GPO Trusted Publishers / Trusted Root CA):
     ```powershell
     signtool sign /fd sha256 /td sha256 /tr http://timestamp.digicert.com /f corp-codesign.pfx /p <password> `
       /d "OmenMon Reborn" /du "https://github.com/seakyy/OmenMon-Reborn" `
       .\omenmon-gui.exe .\omenmon.exe .\OmenMon-v2.0.0-x64.msi
     signtool verify /pa /v .\omenmon-gui.exe .\omenmon.exe .\OmenMon-v2.0.0-x64.msi
     ```
   - **Bonus security benefit:** Once the installed binaries carry a valid Authenticode signature, OmenMon-Reborn's updater enforces `WinVerifyTrust` parity and refuses unsigned updates automatically.
2. **WDAC / AppLocker Rules:** Prefer **Publisher (Certificate)** rules matching your internal signing certificate (plus the Microsoft/namazso certificate for `PawnIO.sys` / `PawnIOLib.dll`) rather than broad path exclusions.
3. **Defender for Endpoint:** Allow-list by certificate or verified SHA-256 indicator from `SHA256SUMS.txt`. Avoid adding user-writable folder exclusions; install strictly to `C:\Program Files\OmenMon\`.
4. **Auto-Startup Security Warning:** Registering `AutoStartup` / Scheduled Tasks (`omenmon task`) from user-writable folders (`Downloads`, `Desktop`, `%TEMP%`, `%USERPROFILE%`) triggers a security warning because elevated tasks should always execute from ACL-protected `C:\Program Files\OmenMon\`.

---

## 8. Clean Uninstallation

Uninstall silently via MSI:

```powershell
msiexec /x OmenMon-v2.0.0-x64.msi /qn /norestart /l*v "%TEMP%\OmenMon-uninstall.log"
```

During full uninstallation (`REMOVE="ALL" AND NOT UPGRADINGPRODUCTCODE`), the MSI executes an elevated deferred Custom Action (`CleanupTasksAndWmi` -> `uninstall-cleanup.ps1`) before removing files:

1. Gracefully signals any running `omenmon-gui.exe` via `omenmon.exe gui --quit` so active manual fan overrides are released cleanly.
2. Deletes elevated Windows Task Scheduler tasks (`OmenMon`, `OmenMon Key`, `OmenMon Mux`) if present.
3. Deletes permanent WMI event subscriptions under `root\subscription` (`__FilterToConsumerBinding`, `CommandLineEventConsumer`, and `__EventFilter` entries matching `OmenMon*`) if present.
4. Removes `[INSTALLFOLDER]` from the Machine `PATH`, deletes the Start Menu shortcut, and removes installed files from `C:\Program Files\OmenMon\`.

### Optional Post-Uninstall Data Purge

To preserve administrator-managed configurations across reinstallations, the MSI does **not** purge external state directories automatically. If your decommissioning workflow requires complete data removal, also delete:

```powershell
Remove-Item -Recurse -Force "$env:ProgramData\OmenMon" -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force "$env:LOCALAPPDATA\OmenMon" -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force "$env:APPDATA\OmenMon" -ErrorAction SilentlyContinue
```
