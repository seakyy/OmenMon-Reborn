# PawnIO module

OmenMon Reborn (Rust v2.0.0) talks to the HP Omen / Victus Embedded Controller via
[PawnIO](https://pawnio.eu/) instead of WinRing0. PawnIO ships a
Microsoft-signed kernel driver, so Windows Defender does not flag it.

## How it works

The production PawnIO driver only loads modules signed with the
maintainer's RSA-2048 key. To stay compatible with the unmodified,
signed driver — which is the whole point of moving away from WinRing0
— OmenMon uses the official, namazso-signed module
[`LpcACPIEC`](https://github.com/namazso/PawnIO.Modules/blob/main/LpcACPIEC.p).
That module exposes byte-granular I/O port read/write restricted to
the ACPI EC ports `0x62` and `0x66`, which is exactly what
`crates/omenmon-core/src/hw/ec.rs` talks to.

The signed `LpcACPIEC.bin` lives in `Resources/LpcACPIEC.bin` and is
embedded directly at compile time into `omenmon-core` via `include_bytes!`
in `crates/omenmon-core/src/hw/pawnio.rs` (`EMBEDDED_LPC_ACPI_EC`), with
an optional side-by-side `<exe_dir>/LpcACPIEC.bin` override.
`PawnIoDriver` calls its exports `ioctl_pio_read` / `ioctl_pio_write`
through `PawnIOLib.dll` and frees the DLL deterministically on error and
in `Drop`.

## End-user setup

1. Install PawnIO from <https://pawnio.eu/>. The MSI puts
   `PawnIOLib.dll` in `C:\Program Files\PawnIO` and registers the
   signed `PawnIO.sys` kernel driver.
2. Run `omenmon.exe` or `omenmon-gui.exe` as administrator (release
   builds embed `OmenMon.manifest` with `requireAdministrator`).

## Updating the embedded module

When namazso publishes a new release of `PawnIO.Modules`:

1. Download the `release_X_Y_Z.zip` from
   <https://github.com/namazso/PawnIO.Modules/releases>.
2. Replace `Resources/LpcACPIEC.bin` with the new one from the zip.
3. Rebuild the workspace (`cargo build --release --workspace`).

## Adding new kernel-mode operations

Custom Pawn modules can't be loaded into the production driver — they
would need namazso to sign them. So extending OmenMon's kernel-mode
surface means picking up an additional officially-signed module that
exposes the operation you need:

| Need               | Use module                              |
|--------------------|-----------------------------------------|
| MSR read/write     | `IntelMSR.bin` / `AMDFamily17.bin` etc. |
| Generic LPC ports  | `LpcIO.bin`                             |
| PCI config         | `IntelMCHBAR.bin`, `SmbusI801.bin`, …   |
| Dell SMM           | `DellSMM.bin`                           |

The same `crates/omenmon-core/src/hw/pawnio.rs` pattern works: open a
second `PawnIoDriver` handle, load the additional module, add function
name constants pointing at its exports, and invoke `PawnIoDriver::execute`.

If you genuinely need a custom Pawn module signed with your own key,
you'd have to use the unrestricted PawnIO driver build — but that
defeats the migration's purpose because it isn't Microsoft-signed and
will trigger Defender just like WinRing0 did.

## Troubleshooting

- **`PawnIOLib.dll not found`** at runtime → PawnIO is not installed.
  Install from <https://pawnio.eu/>.
- **`pawnio_load returned 0x80070057`** → your `LpcACPIEC.bin` is
  missing, corrupted, or out of date. Re-download it from
  [PawnIO.Modules releases](https://github.com/namazso/PawnIO.Modules/releases).
  If you're an end user, place `LpcACPIEC.bin` next to `omenmon.exe` /
  `omenmon-gui.exe` so `crates/omenmon-core/src/hw/pawnio.rs` loads it
  as a side-by-side override. If you're updating the embedded copy
  in-source, replace `Resources/LpcACPIEC.bin` and rebuild the workspace.
- **EC operations time out** → another process holds the
  `Global\Access_EC` mutex. Close HP Omen Gaming Hub and similar
  vendor utilities while running OmenMon.
