# PawnIO Module (`LpcACPIEC.bin`)

OmenMon-Reborn (Rust v2.0.0) communicates with the HP Omen / Victus Embedded Controller via [PawnIO](https://pawnio.eu/) instead of WinRing0. PawnIO ships a Microsoft-signed kernel driver (`PawnIO.sys`), avoiding WinRing0 vulnerabilities and HVCI/Defender blocks.

## How It Works

The production PawnIO driver only loads modules signed with the PawnIO maintainer's RSA-2048 key. To remain compatible with the unmodified, Microsoft-signed driver, OmenMon-Reborn uses the official namazso-signed module [`LpcACPIEC`](https://github.com/namazso/PawnIO.Modules/blob/main/LpcACPIEC.p). That module restricts byte-granular I/O port reads and writes exclusively to the ACPI EC ports `0x62` and `0x66`, which is all `crates/omenmon-core/src/hw/ec.rs` requires.

### Embedded-Only Module & Hardened DLL Resolution

- **Embedded-only `LpcACPIEC.bin`:** `Resources/LpcACPIEC.bin` is compiled directly into `omenmon-core` via `include_bytes!` (`crates/omenmon-core/src/hw/pawnio.rs`). OmenMon-Reborn does **not** load untrusted sidecar `LpcACPIEC.bin` files from disk at runtime, preventing elevated kernel-module hijacking.
- **Trusted `PawnIOLib.dll` lookup order:** `PawnIoDriver::open()` resolves `PawnIOLib.dll` in strict trust order:
  1. `HKLM\SOFTWARE\PawnIO\InstallDir` (`REG_SZ` / `REG_EXPAND_SZ` validated)
  2. Standard ACL-protected installation directories (`C:\Program Files\PawnIO\PawnIOLib.dll`, `C:\Program Files (x86)\PawnIO\PawnIOLib.dll`)
  3. Signed portable sidecar (`<exe_dir>\PawnIOLib.dll`) — when running elevated, sidecar DLLs are Authenticode-verified via `WinVerifyTrust`, and unsigned sidecar DLLs in user-writable folders are refused.
- **Safe dynamic loading:** `PawnIOLib.dll` is loaded via `LoadLibraryExW` with `LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32` and freed deterministically via `FreeLibrary` on error and in `Drop`.
- `PawnIoDriver` invokes `ioctl_pio_read` and `ioctl_pio_write`, validating `return_size >= out_array.len()` on every call.

## End-User Setup

1. Install PawnIO from <https://pawnio.eu/> (MSI installer). This installs `PawnIOLib.dll` under `C:\Program Files\PawnIO` and registers the Microsoft-signed `PawnIO.sys` kernel driver.
2. Launch `omenmon-gui.exe` (embeds `requireAdministrator`) or run `omenmon.exe` from an elevated terminal for hardware/EC operations. (Non-hardware CLI commands such as `omenmon --help`, `omenmon man`, `omenmon config`, and `omenmon completions` run unprivileged via `asInvoker`.)

## Updating the Embedded Module (Maintainers / Contributors)

Because `LpcACPIEC.bin` is embedded-only at compile time, updating it requires rebuilding the binaries:

1. Download the latest `release_X_Y_Z.zip` from <https://github.com/namazso/PawnIO.Modules/releases>.
2. Replace `Resources/LpcACPIEC.bin` with the signed `LpcACPIEC.bin` from the archive.
3. Rebuild and verify the workspace:
   ```powershell
   cargo build --locked -p omenmon-cli
   cargo test --workspace --locked --no-fail-fast
   cargo build --release --locked --workspace
   ```

See [`../docs/RELEASING.md`](../docs/RELEASING.md) for the full module rotation checklist and [`../THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md) for GPL-3.0 §6 corresponding-source attribution.

## Adding New Kernel-Mode Operations

Custom Pawn modules cannot be loaded into the production signed PawnIO driver unless signed by namazso. Extending OmenMon-Reborn's kernel-mode surface therefore requires using another officially signed module from `PawnIO.Modules`:

| Need | Signed Module |
| :--- | :--- |
| MSR read/write | `IntelMSR.bin` / `AMDFamily17.bin` etc. |
| Generic LPC ports | `LpcIO.bin` |
| PCI config | `IntelMCHBAR.bin`, `SmbusI801.bin`, ... |
| Dell SMM | `DellSMM.bin` |

The same `crates/omenmon-core/src/hw/pawnio.rs` pattern applies: embed the signed module via `include_bytes!`, open a `PawnIoDriver` handle, load the embedded module, and invoke its exported functions through `PawnIoDriver::execute`.

## Troubleshooting

- **`PawnIOLib.dll not found`** at runtime -> PawnIO is not installed. Install the official PawnIO MSI from <https://pawnio.eu/>.
- **Unsigned sidecar `PawnIOLib.dll` refused** -> Remove any stray `PawnIOLib.dll` from the OmenMon executable directory and install the official signed PawnIO package into `C:\Program Files\PawnIO`.
- **`pawnio_load returned 0x80070057`** -> Ensure your installed PawnIO driver version is up to date (reinstall the latest PawnIO MSI from <https://pawnio.eu/>) and that you are running an unmodified official OmenMon-Reborn build. If building from source, verify `Resources/LpcACPIEC.bin` against <https://github.com/namazso/PawnIO.Modules/releases> and rebuild the workspace.
- **EC operations time out** -> Another utility holds the `Global\Access_EC` mutex. Close HP OMEN Gaming Hub or conflicting hardware monitors while running OmenMon-Reborn.
