# OmenMon-Reborn Resources

This directory contains binary assets embedded into **OmenMon-Reborn v2.0.0** at compile time, along with PawnIO documentation.

## Embedded Assets

| File | Embedded In | Description & License |
| :--- | :--- | :--- |
| `LpcACPIEC.bin` | `omenmon-core` (`include_bytes!`) | Official namazso-signed PawnIO ACPI EC port module (`0x62`/`0x66`) from [namazso/PawnIO.Modules](https://github.com/namazso/PawnIO.Modules) (`LpcACPIEC.p`, GPL-2.0-or-later). See [`PAWN_BUILD.md`](PAWN_BUILD.md). |
| `IoMon.ttf` | `omenmon-gui` (Slint UI & tray icon rasterizer) | Custom monospace figure font derived from Iosevka 27.0.1 (Copyright 2015–2023 Renzhi Li / Belleve Invis, SIL Open Font License 1.1). |
| `Logo128.png` | `omenmon-gui` (window icon & UI branding) | Downscaled 128×128 OmenMon emblem. |
| `Icon.ico` | `omenmon.exe`, `omenmon-gui.exe`, WiX MSI | Windows executable and Start Menu / ARP application icon. |
| `IconTray.ico` / `IconTrayOutline.ico` | `omenmon-gui` (static tray fallback) | Static system tray icons when dynamic temperature icon is disabled. |

Additional legacy/reference artwork (`Logo.png`, `Keyboard.png`, `KeyboardOff.png`) is retained in this directory for repository completeness.

## Attribution & Further Reading

- Full third-party copyright notices, font provenance, and GPL-3.0 §6 corresponding-source references are documented in [`../THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md).
- PawnIO module signing, lookup order, and module rotation procedures are documented in [`PAWN_BUILD.md`](PAWN_BUILD.md).
- For OmenMon-Reborn documentation, see [`../README.md`](../README.md), [`../get-started.md`](../get-started.md), and [`../docs/MANUAL.md`](../docs/MANUAL.md).
