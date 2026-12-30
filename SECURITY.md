# Security Policy

## Supported Versions

Only the **v2.0.x** Rust release line of OmenMon-Reborn receives security fixes and updates. Legacy C# / .NET Framework (`< 2.0`) builds are End-of-Life (EOL) and unsupported — please upgrade to v2.0.0+.

| Version | Status | Supported |
| :--- | :--- | :--- |
| `2.0.x` (Native Rust) | Active | :white_check_mark: Yes |
| `< 2.0` (Legacy C# / .NET) | End-of-Life | :x: No |

---

## Reporting a Vulnerability

OmenMon-Reborn interacts with HP WMI BIOS firmware interfaces and the ACPI Embedded Controller (via the Microsoft-signed PawnIO kernel driver). Security issues in privileged paths, IPC boundaries, configuration parsing, or update verification can carry high impact. **Please do not report security vulnerabilities in public GitHub issues, discussions, or pull requests.**

### Private Reporting Channels

1. **GitHub Private Security Advisory (Preferred):** Open a private report via [GitHub Security Advisories](https://github.com/seakyy/OmenMon-Reborn/security/advisories/new).
2. **Discord:** Direct message **`vsun`** (`835146076016607323`) with the word `"security"` in the opening line.

### What to Include

- OmenMon-Reborn version (`omenmon --version` or GUI **About** dialog) and install type (MSI or Portable ZIP).
- Windows version/build (`winver`) and whether Memory Integrity (HVCI) is enabled.
- PawnIO installation version and status (available via `omenmon diag`, which redacts baseboard serials and user profile paths by default).
- A clear description of the vulnerability, reproduction steps, and expected security impact.

### Response Expectations

- Initial acknowledgement within a few days.
- Coordinated disclosure timeline once severity and remediation are confirmed.
- Optional credit in the advisory and release notes (anonymous reports welcome).

### Out of Scope

- Heuristic antivirus alerts on legacy `< 1.4.0` WinRing0 releases (EOL; PawnIO replaced WinRing0 in v1.4.0+).
- Issues requiring an attacker who already holds local Administrator / `SYSTEM` privileges (they already have direct kernel/EC access).
- Non-exploitable UI glitches or hardware firmware bugs outside OmenMon-Reborn's control (please file standard GitHub issues).
- Vulnerabilities inside the upstream PawnIO kernel driver itself — report those directly to [namazso/PawnIO Security](https://github.com/namazso/PawnIO/security).

---

## Security Architecture (v2.0.0)

OmenMon-Reborn v2.0.0 is designed around least-privilege Windows security boundaries, strict opt-in networking, and verifiable release artifacts:

### 1. Opt-In Networking & Hard Offline Mode
- **Zero telemetry and zero silent network calls on fresh install:** `<AutoUpdateEnabled>` defaults to `false`.
- **Single audited network boundary:** Windows native WinHTTP (`Win32_Networking_WinHttp`) is confined exclusively to `crates/omenmon-core/src/os/updater.rs` (zero third-party HTTP/socket crates in `Cargo.lock`).
- **Hard Offline Mode kill-switch:** Setting `<NetworkOfflineMode>true</NetworkOfflineMode>` (via Settings, System Tray, `OmenMon.xml`, or `omenmon config set offline-mode true`) blocks all outbound requests before `WinHttpOpen` is ever called.
- **Strict transport controls:** OS Schannel TLS 1.2/1.3 only, manual redirect validation (max 5 hops) restricted to an exact HTTPS port-443 host/path allowlist for `seakyy/OmenMon-Reborn`, and a static non-identifying `User-Agent` (`OmenMon-Reborn/<version>`).

### 2. Update Integrity & Downgrade Protection
- **Native CNG SHA-256 verification:** Downloaded binaries (`omenmon-gui.exe` and sibling `omenmon.exe`) are verified in constant time against the release `SHA256SUMS.txt` using Windows CNG `BCrypt`, plus PE `"MZ"` header and minimum size validation.
- **Authenticode downgrade protection:** Before replacing binaries, the updater checks Authenticode trust via `WinVerifyTrust`. If the currently installed executable carries a valid Authenticode signature, downloaded binaries must also pass `WinVerifyTrust`, blocking signed-to-unsigned downgrade attacks. (Unsigned community/dev builds remain protected by SHA-256 verification.)
- **TOCTOU-resistant atomic staging:** Updates are staged in a newly created unique temporary directory (`create_new`) protected by an owner+`SYSTEM` DACL and swapped atomically with `MoveFileExW(..., MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)` — zero `.bat` or PowerShell scripts are executed during update.

### 3. Privilege Separation & Persistence Transparency
- **Manifest split:** `omenmon-gui.exe` embeds `OmenMon.manifest` (`requireAdministrator`) because interactive hardware control requires elevation; `omenmon.exe` embeds `OmenMon-cli.manifest` (`asInvoker`) so non-hardware operations (`--help`, `man`, `config`, `completions`, piping) do not force UAC prompts while hardware commands report clean error exit codes when run unprivileged.
- **Opt-in system persistence:** OmenMon-Reborn only creates Windows persistence entries when explicitly enabled by the user (GUI Settings / `omenmon task`):
  - **Task Scheduler (`AutoStartup` / `OmenMon`, `OmenMon Key`, `OmenMon Mux`):** Registers UTF-16LE Task Scheduler XML tasks. When registering a `HighestAvailable` task whose executable resides in a user-writable directory (such as `Downloads`, `Desktop`, `%TEMP%`, or `%USERPROFILE%`), OmenMon emits a security warning recommending a read-only `C:\Program Files\OmenMon` MSI installation instead.
  - **WMI `root\subscription` permanent event consumers (`Key` / `Mux`):** Optional permanent `__EventFilter`, `CommandLineEventConsumer`, and `__FilterToConsumerBinding` instances (`OmenMon*`) for physical OMEN key and GPU MUX events when the GUI is closed.
  - **Clean removal:** The WiX v4 MSI uninstaller executes an elevated deferred cleanup action on full uninstall that stops any running GUI instance and removes all `OmenMon*` Scheduled Tasks and `root\subscription` WMI consumers.
- **No default shell-execution hook:** The legacy C# hidden-PowerShell `<KeyCustomAction>` default has been removed from `OmenMon.xml`.

### 4. Kernel Driver & DLL Planting Defenses
- **Signed PawnIO driver:** EC access goes through the Microsoft-signed [PawnIO](https://pawnio.eu/) driver (`PawnIO.sys`) rather than WinRing0.
- **Embedded-only `LpcACPIEC.bin`:** The official namazso-signed `LpcACPIEC.bin` module (restricted strictly to ACPI EC ports `0x62`/`0x66`) is compiled into the binary via `include_bytes!`. No sidecar `LpcACPIEC.bin` file is loaded from disk at runtime.
- **Hardened `PawnIOLib.dll` loading:** Lookup proceeds strictly in trust order — `HKLM\SOFTWARE\PawnIO\InstallDir` -> `C:\Program Files\PawnIO\` / `C:\Program Files (x86)\PawnIO\` -> signed sidecar `<exe_dir>\PawnIOLib.dll`. Libraries are loaded with `LoadLibraryExW` (`LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32`), and when elevated, any sidecar `PawnIOLib.dll` in a user-writable folder must pass `WinVerifyTrust` Authenticode verification or is refused.

### 5. Named Pipes, Mutexes, Parsers & Privacy
- **Win32 SDDL DACLs (`os/security.rs`):**
  - `\\.\pipe\OmenMon_GUI_IPC`: `SDDL_ADMIN_ONLY_PIPE` (Administrators & `SYSTEM` only when elevated), `PIPE_REJECT_REMOTE_CLIENTS`, `SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS`, bounded overlapped I/O, sanitized single-line error responses.
  - `\\.\pipe\OmenMon_FanData`: `SDDL_FAN_DATA_PIPE` (Administrators & `SYSTEM` full control; Authenticated Users `GENERIC_READ` only), `FILE_FLAG_FIRST_PIPE_INSTANCE` on initial creation, `PIPE_REJECT_REMOTE_CLIENTS`, `MAX_PIPE_CLIENTS = 16`.
  - `SingleInstanceLock` mutexes: owner+`SYSTEM` DACL `SECURITY_ATTRIBUTES`.
  - `Global\Access_EC`: `SDDL_EC_MUTEX` preserving cross-tool compatibility with HWiNFO and vendor utilities while maintaining Administrators & `SYSTEM` ownership.
- **Memory & parser hardening:** Release builds compile with `overflow-checks = true`; XML configuration parsing uses XXE-safe `quick-xml` rejecting `DOCTYPE` declarations, enforcing a 4 MiB file cap and nesting-depth cap.
- **PII redaction:** Baseboard serial numbers are redacted (`[REDACTED]`) by default in `omenmon probe`, `omenmon diag`, and GUI diagnostics. Rotating crash logs (`OmenMon-crash-YYYYMMDD-HHMMSS.log`, max 10 files) redact user profile paths and serials before writing to disk.
- **CI/CD supply chain:** Automated `cargo-audit` (RustSec) and `cargo-deny` (licenses/sources/advisories) run on both CI and Release workflows, alongside CycloneDX SBOM generation and GitHub SLSA Build Provenance attestations.

---

## Verifying v2.0.0 Release Artifacts

Every official v2.0.0+ GitHub Release publishes the following artifacts alongside a UTF-8 (no BOM, LF) `SHA256SUMS.txt` manifest and SLSA Build Provenance attestations:

- `OmenMon-<tag>-x64.msi` — Enterprise WiX v4 x64 installer
- `OmenMon-<tag>-Release.zip` — Portable x64 bundle
- `omenmon-gui.exe` — Standalone Aurora GUI binary
- `omenmon.exe` — Standalone CLI binary
- `OmenMon-<tag>-sbom.cdx.json` — CycloneDX 1.5 Software Bill of Materials
- `SHA256SUMS.txt` — SHA-256 digests covering all artifacts above

> Every release build produces unique SHA-256 hashes. Always verify your downloads against the `SHA256SUMS.txt` attached to that specific release tag.

### 1. Verify SHA-256 Checksums

**Windows (PowerShell):**

```powershell
Get-FileHash -Algorithm SHA256 `
  .\OmenMon-v2.0.0-x64.msi, `
  .\OmenMon-v2.0.0-Release.zip, `
  .\omenmon-gui.exe, `
  .\omenmon.exe, `
  .\OmenMon-v2.0.0-sbom.cdx.json
Get-Content .\SHA256SUMS.txt
```

**Linux / WSL / Git Bash:**

```bash
sha256sum -c --ignore-missing SHA256SUMS.txt
```

### 2. Verify GitHub SLSA Build Provenance

With the [GitHub CLI (`gh`)](https://cli.github.com/) installed:

```powershell
gh attestation verify .\OmenMon-v2.0.0-x64.msi --repo seakyy/OmenMon-Reborn
gh attestation verify .\OmenMon-v2.0.0-Release.zip --repo seakyy/OmenMon-Reborn
```

### 3. Verify Authenticode Signatures (When Signed)

If the release (or an internal enterprise rebuild) is Authenticode-signed, verify the signature before deployment:

```powershell
Get-AuthenticodeSignature .\OmenMon-v2.0.0-x64.msi, .\omenmon-gui.exe, .\omenmon.exe |
  Format-Table Path, Status, @{N="Subject";E={$_.SignerCertificate.Subject}} -AutoSize
```

---

## Windows Defender & SmartScreen Guidance

OmenMon-Reborn v2.0.0 uses the Microsoft-signed PawnIO driver rather than WinRing0, has zero telemetry, and embeds no shell-execution defaults. However, newly compiled unsigned Rust binaries or low-level hardware utilities can occasionally trigger Microsoft Defender SmartScreen warnings or cloud heuristic alerts until reputation builds or an organization signs the binaries with an internal or commercial Authenticode certificate.

- **End users:** Always verify your download against `SHA256SUMS.txt` and `gh attestation verify` above. If Windows Defender raises a false positive on an official release build, please open an issue with the exact threat name and release version so a fresh Microsoft Security Intelligence (WDSI) submission can be filed. To refresh local Defender signatures after a false positive is cleared:
  ```cmd
  "C:\Program Files\Windows Defender\MpCmdRun.exe" -removedefinitions -dynamicsignatures
  "C:\Program Files\Windows Defender\MpCmdRun.exe" -SignatureUpdate
  ```
- **Enterprise IT administrators:** See [`docs/ENTERPRISE_DEPLOYMENT.md`](docs/ENTERPRISE_DEPLOYMENT.md) for guidance on internal Authenticode signing, WDAC / AppLocker certificate rules, and Windows Defender policies.
