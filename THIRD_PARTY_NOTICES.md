# Third-Party Notices and License Attributions

**OmenMon-Reborn v2.0.0** includes and links against open-source software, fonts, icons, and signed hardware modules licensed under several open-source licenses. This document provides attribution, license summaries, corresponding-source pointers, and the complete resolved Windows x64 (`x86_64-pc-windows-msvc`) crate inventory generated from `Cargo.lock` via `cargo metadata --locked --filter-platform x86_64-pc-windows-msvc`.

---

## 1. Project License Alignment (Option A)

| Component / Artifact | SPDX License | Notes |
| :--- | :--- | :--- |
| `omenmon-core` (library crate) | `GPL-3.0-or-later` | Core HAL, EC/BIOS/WMI engines, safety guards, configuration, and updater. |
| `omenmon-cli` (`omenmon.exe`) | `GPL-3.0-or-later` | Command-line interface binary (no Slint linkage). |
| `omenmon-gui` (`omenmon-gui.exe`) | `GPL-3.0-only` | Links Slint 1.18.1 under `GPL-3.0-only`; aligned accordingly. |
| Combined Release Distribution (MSI & ZIP) | `GPL-3.0-only` | Because the combined release ships `omenmon-gui.exe`, the combined distribution is conveyed under GNU GPL v3.0 only. |

- **OmenMon** Copyright Â© 2023â€“2024 Piotr SzczepaÅ„ski
- **OmenMon-Reborn** modifications Copyright Â© 2026 seakyy and contributors

The full text of the GNU General Public License Version 3 is included in [`LICENSE.md`](LICENSE.md). This software is provided **WITHOUT ANY WARRANTY**, without even the implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.

---

## 2. Notable Embedded & Linked Third-Party Components

### 2.1 Slint UI Toolkit (`1.18.1`)
- **Upstream:** <https://github.com/slint-ui/slint>
- **Copyright:** SixtyFPS GmbH and contributors
- **SPDX License:** `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0`
- **OmenMon-Reborn Selection:** Used under **`GPL-3.0-only`** in `omenmon-gui` (`default-features = false`, `renderer-software` + `backend-winit` + `accessibility` / AccessKit UIA).
- **Resolved Crates (12):** `slint`, `slint-build`, `slint-macros`, `i-slint-backend-selector`, `i-slint-backend-testing`, `i-slint-backend-winit`, `i-slint-common`, `i-slint-compiler`, `i-slint-core`, `i-slint-core-macros`, `i-slint-renderer-skia`, `i-slint-renderer-software` (all `1.18.1`).

### 2.2 Lucide Icons
- **Upstream:** <https://lucide.dev/> / <https://github.com/lucide-icons/lucide>
- **Copyright:** Copyright (c) for portions of Lucide are held by Cole Bemis 2013â€“2022 as part of Feather (MIT). All other copyright (c) for Lucide are held by Lucide Contributors 2022â€“present.
- **SPDX License:** `ISC`
- **Usage in OmenMon-Reborn:** Stroke vector SVG path definitions rendered in the Slint Aurora sidebar navigation and controls (`crates/omenmon-gui/ui/main.slint` and `crates/omenmon-gui/ui/common.slint`).

### 2.3 `Resources/IoMon.ttf` (Derived from Iosevka)
- **Embedded File:** `Resources/IoMon.ttf` (29,244 bytes)
- **Upstream Font Family:** Iosevka (<https://be5invis.github.io/Iosevka>, <https://github.com/be5invis/Iosevka>)
- **Embedded TrueType `name` Table Metadata:**
  - **Family / Subfamily:** `IoMon` Regular
  - **Version:** `Iosevka Version 27.0.1, IoMon Version 1`
  - **Designer / Manufacturer:** Renzhi Li (aka Belleve Invis)
  - **Copyright Notice:** *Based on Iosevka: Copyright 2015â€“2023 by Renzhi Li (aka Belleve Invis) `<belleve@typeof.net>`. Derived work for specific use only. Do not contact the author about any issues with this version.*
  - **License:** SIL Open Font License, Version 1.1 (`OFL-1.1`) â€” <https://scripts.sil.org/OFL>
- **Provenance Note:** `IoMon.ttf` is a subsetted/customized derivative of Iosevka 27.0.1 originally produced for the OmenMon project (see `Resources/README.md`) to render compact tabular telemetry figures in the GUI and dynamic system-tray temperature badge. Per SIL OFL 1.1, the derived font does not use the Reserved Font Name "Iosevka" and is distributed under OFL 1.1 alongside this notice.

### 2.4 `Resources/LpcACPIEC.bin` (`namazso/PawnIO.Modules`)
- **Embedded File:** `Resources/LpcACPIEC.bin` (2,612 bytes, embedded into `omenmon-core` at compile time via `include_bytes!`; no untrusted sidecar override is loaded at runtime)
- **SHA-256:** `C38FD116E7AFF4D1FDB0A494E296BE0A6708E5A22FC72F14587442FB7F8F7906`
- **Upstream Project & Author:** `PawnIO.Modules` by namazso (<https://github.com/namazso/PawnIO.Modules>)
- **License:** GNU General Public License Version 2 or later (`GPL-2.0-or-later`, compatible with GPL-3.0)
- **GPL-3.0 Â§6 Corresponding Source:** The complete source code for `LpcACPIEC.bin` is `LpcACPIEC.p`, publicly available at <https://github.com/namazso/PawnIO.Modules/blob/main/LpcACPIEC.p>, and official signed release archives are published at <https://github.com/namazso/PawnIO.Modules/releases>.
- **Runtime Driver Dependency (Installed Separately by User):** The Microsoft-signed PawnIO kernel driver (`PawnIO.sys` / `PawnIOLib.dll`) is **not** bundled inside OmenMon-Reborn. Users install PawnIO separately from <https://pawnio.eu/> (source: <https://github.com/namazso/PawnIO>).

### 2.5 Icons & Brand Graphics (`Resources/`)
- `Resources/Icon.ico`, `Resources/IconTray.ico`, `Resources/IconTrayOutline.ico`, `Resources/Logo.png`, `Resources/Logo128.png`, `Resources/Keyboard.png`, and `Resources/KeyboardOff.png` originate from the OmenMon project (Copyright Â© 2023â€“2024 Piotr SzczepaÅ„ski; `Logo128.png` downscaled derivative for OmenMon-Reborn v2.0.0) and are redistributed with the project under compatible terms.

---

## 3. Complete Resolved Windows x64 Rust Crate Inventory

The table below lists all **361** resolved third-party crates for target `x86_64-pc-windows-msvc` (excluding the 4 workspace crates `omenmon-core`, `omenmon-cli`, `omenmon-gui`, and `omenmon-e2e`), generated from `Cargo.lock` with `cargo metadata --locked --filter-platform x86_64-pc-windows-msvc`.

### License Distribution Summary (`x86_64-pc-windows-msvc`)

- Permissive dual-licensed `MIT` / `Apache-2.0` (including `MIT OR Apache-2.0`, `Apache-2.0 OR MIT`, `MIT/Apache-2.0`, `Apache-2.0/MIT`, `Apache-2.0 AND MIT`): **217** crates
- `MIT`: **52** crates
- `Unicode-3.0` (ICU4X / Unicode data crates, plus `unicode-ident` dual): **28** crates
- `Apache-2.0`: **13** crates
- `GPL-3.0-only` (Slint 1.18.1): **12** crates
- `Zlib` / `Zlib` dual-licensed (`MIT`/`Apache-2.0`/`Zlib`): **13** crates
- `BSD-2-Clause` / `BSD-3-Clause` / `0BSD` (standalone or dual): **11** crates
- `Unlicense OR MIT`: **3** crates
- `BSL-1.0` (Boost Software License 1.0): **2** crates
- `ISC`: **1** crate (`libloading`)
- `CC0-1.0 OR Apache-2.0`: **1** crate (`imgref`)

### Resolved Crates (361)

| Crate | Version | License (SPDX) | Repository / Authors |
| :--- | :--- | :--- | :--- |
| `ab_glyph` | `0.2.32` | `Apache-2.0` | https://github.com/alexheretic/ab-glyph (Alex Butler) |
| `ab_glyph_rasterizer` | `0.1.10` | `Apache-2.0` | https://github.com/alexheretic/ab-glyph (Alex Butler) |
| `accesskit` | `0.24.1` | `MIT OR Apache-2.0` | https://github.com/AccessKit/accesskit (The AccessKit contributors) |
| `accesskit_consumer` | `0.38.0` | `MIT OR Apache-2.0` | https://github.com/AccessKit/accesskit (The AccessKit contributors) |
| `accesskit_windows` | `0.34.0` | `MIT OR Apache-2.0` | https://github.com/AccessKit/accesskit (The AccessKit contributors) |
| `accesskit_winit` | `0.33.2` | `Apache-2.0` | https://github.com/AccessKit/accesskit (The AccessKit contributors) |
| `adler2` | `2.0.1` | `0BSD OR MIT OR Apache-2.0` | https://github.com/oyvindln/adler2 (Jonas Schievink, oyvindln) |
| `aho-corasick` | `1.1.5` | `Unlicense OR MIT` | https://github.com/BurntSushi/aho-corasick (Andrew Gallant) |
| `allocator-api2` | `0.2.21` | `MIT OR Apache-2.0` | https://github.com/zakarumych/allocator-api2 (Zakarum) |
| `annotate-snippets` | `0.12.18` | `MIT OR Apache-2.0` | https://github.com/rust-lang/annotate-snippets-rs |
| `anstream` | `1.0.0` | `MIT OR Apache-2.0` | https://github.com/rust-cli/anstyle.git |
| `anstyle` | `1.0.14` | `MIT OR Apache-2.0` | https://github.com/rust-cli/anstyle.git |
| `anstyle-parse` | `1.0.0` | `MIT OR Apache-2.0` | https://github.com/rust-cli/anstyle.git |
| `anstyle-query` | `1.1.5` | `MIT OR Apache-2.0` | https://github.com/rust-cli/anstyle.git |
| `anstyle-wincon` | `3.0.11` | `MIT OR Apache-2.0` | https://github.com/rust-cli/anstyle.git |
| `anyhow` | `1.0.104` | `MIT OR Apache-2.0` | https://github.com/dtolnay/anyhow (David Tolnay) |
| `arboard` | `3.7.0` | `MIT OR Apache-2.0` | https://github.com/1Password/arboard |
| `arrayref` | `0.3.9` | `BSD-2-Clause` | https://github.com/droundy/arrayref (David Roundy) |
| `arrayvec` | `0.7.8` | `MIT OR Apache-2.0` | https://github.com/bluss/arrayvec (bluss) |
| `ash` | `0.38.0+1.3.281` | `MIT OR Apache-2.0` | https://github.com/ash-rs/ash (Maik Klein, Benjamin Saunders et al.) |
| `autocfg` | `1.5.1` | `Apache-2.0 OR MIT` | https://github.com/cuviper/autocfg (Josh Stone) |
| `base64` | `0.23.1` | `MIT OR Apache-2.0` | https://github.com/marshallpierce/rust-base64 (Marshall Pierce) |
| `bincode` | `2.0.1` | `MIT` | https://github.com/bincode-org/bincode (Ty Overby, Zoey Riordan et al.) |
| `bindgen` | `0.72.1` | `BSD-3-Clause` | https://github.com/rust-lang/rust-bindgen (Jyun-Yan You, Emilio Cobos Álvarez et al.) |
| `bitflags` | `2.13.2` | `MIT OR Apache-2.0` | https://github.com/bitflags/bitflags (The Rust Project Developers) |
| `bit-set` | `0.10.0` | `Apache-2.0 OR MIT` | https://github.com/contain-rs/bit-set (Alexis Beingessner) |
| `bit-vec` | `0.9.1` | `Apache-2.0 OR MIT` | https://github.com/contain-rs/bit-vec (Alexis Beingessner) |
| `borsh` | `1.8.1` | `MIT OR Apache-2.0` | https://github.com/near/borsh-rs (Near Inc) |
| `by_address` | `1.2.1` | `MIT OR Apache-2.0` | https://github.com/mbrubeck/by_address (Matt Brubeck) |
| `bytemuck` | `1.25.2` | `Zlib OR Apache-2.0 OR MIT` | https://github.com/Lokathor/bytemuck (Lokathor) |
| `bytemuck_derive` | `1.12.1` | `Zlib OR Apache-2.0 OR MIT` | https://github.com/Lokathor/bytemuck (Lokathor) |
| `byteorder-lite` | `0.1.0` | `Unlicense OR MIT` | https://github.com/image-rs/byteorder-lite |
| `bytes` | `1.12.1` | `MIT` | https://github.com/tokio-rs/bytes (Carl Lerche, Sean McArthur) |
| `cc` | `1.11.2` | `MIT OR Apache-2.0` | https://github.com/rust-lang/cc-rs |
| `cexpr` | `0.6.0` | `Apache-2.0/MIT` | https://github.com/jethrogb/rust-cexpr (Jethro Beekman) |
| `cfg_aliases` | `0.2.2` | `MIT` | https://github.com/katharostech/cfg_aliases (Zicklag) |
| `cfg-if` | `1.0.5` | `MIT OR Apache-2.0` | https://github.com/rust-lang/cfg-if (Alex Crichton) |
| `chrono` | `0.4.45` | `MIT OR Apache-2.0` | https://github.com/chronotope/chrono |
| `clang-sys` | `1.9.1` | `Apache-2.0` | https://github.com/KyleMayes/clang-sys (Kyle Mayes) |
| `clap` | `4.6.7` | `MIT OR Apache-2.0` | https://github.com/clap-rs/clap |
| `clap_builder` | `4.6.7` | `MIT OR Apache-2.0` | https://github.com/clap-rs/clap |
| `clap_derive` | `4.6.7` | `MIT OR Apache-2.0` | https://github.com/clap-rs/clap |
| `clap_lex` | `1.1.1` | `MIT OR Apache-2.0` | https://github.com/clap-rs/clap |
| `clipboard-win` | `5.4.3` | `BSL-1.0` | https://github.com/DoumanAsh/clipboard-win (Douman) |
| `clru` | `0.6.3` | `MIT` | https://github.com/marmeladema/clru-rs (marmeladema) |
| `codespan-reporting` | `0.13.1` | `Apache-2.0` | https://github.com/brendanzab/codespan (Brendan Zabarauskas) |
| `color_quant` | `1.1.0` | `MIT` | https://github.com/image-rs/color_quant.git (nwin) |
| `colorchoice` | `1.0.5` | `MIT OR Apache-2.0` | https://github.com/rust-cli/anstyle.git |
| `comfy-table` | `8.0.1` | `MIT` | https://github.com/nukesor/comfy-table (Arne Beer) |
| `const-field-offset` | `0.2.1` | `MIT OR Apache-2.0` | https://github.com/slint-ui/slint (Slint Developers) |
| `const-field-offset-macro` | `0.2.1` | `MIT OR Apache-2.0` | https://github.com/slint-ui/slint (Slint Developers) |
| `convert_case` | `0.10.0` | `MIT` | https://github.com/rutrum/convert-case (rutrum) |
| `countme` | `3.0.1` | `MIT OR Apache-2.0` | https://github.com/matklad/countme (Aleksey Kladov) |
| `crc32fast` | `1.5.5` | `MIT OR Apache-2.0` | https://github.com/srijs/rust-crc32fast (Sam Rijs, Alex Crichton) |
| `critical-section` | `1.2.0` | `MIT OR Apache-2.0` | https://github.com/rust-embedded/critical-section |
| `crossbeam-channel` | `0.5.17` | `MIT OR Apache-2.0` | https://github.com/crossbeam-rs/crossbeam |
| `crossbeam-deque` | `0.8.8` | `MIT OR Apache-2.0` | https://github.com/crossbeam-rs/crossbeam |
| `crossbeam-epoch` | `0.9.21` | `MIT OR Apache-2.0` | https://github.com/crossbeam-rs/crossbeam |
| `crossbeam-utils` | `0.8.23` | `MIT OR Apache-2.0` | https://github.com/crossbeam-rs/crossbeam |
| `crossterm` | `0.29.0` | `MIT` | https://github.com/crossterm-rs/crossterm (T. Post) |
| `crossterm_winapi` | `0.9.1` | `MIT` | https://github.com/crossterm-rs/crossterm-winapi (T. Post) |
| `cursor-icon` | `1.2.0` | `MIT OR Apache-2.0 OR Zlib` | https://github.com/rust-windowing/cursor-icon (Kirill Chibisov) |
| `data-url` | `0.3.2` | `MIT OR Apache-2.0` | https://github.com/servo/rust-url (Simon Sapin) |
| `derive_more` | `2.1.1` | `MIT` | https://github.com/JelteF/derive_more (Jelte Fennema) |
| `derive_more-impl` | `2.1.1` | `MIT` | https://github.com/JelteF/derive_more (Jelte Fennema) |
| `displaydoc` | `0.2.7` | `MIT OR Apache-2.0` | https://github.com/yaahc/displaydoc (Jane Lusby) |
| `document-features` | `0.2.12` | `MIT OR Apache-2.0` | https://github.com/slint-ui/document-features (Slint Developers) |
| `dpi` | `0.1.2` | `Apache-2.0 AND MIT` | https://github.com/rust-windowing/winit |
| `either` | `1.19.0` | `MIT OR Apache-2.0` | https://github.com/rayon-rs/either |
| `equivalent` | `1.0.3` | `Apache-2.0 OR MIT` | https://github.com/indexmap-rs/equivalent |
| `error-code` | `3.4.0` | `BSL-1.0` | https://github.com/DoumanAsh/error-code (Douman) |
| `euclid` | `0.22.14` | `MIT OR Apache-2.0` | https://github.com/servo/euclid (The Servo Project Developers) |
| `fastrand` | `2.5.0` | `Apache-2.0 OR MIT` | https://github.com/smol-rs/fastrand (Stjepan Glavina) |
| `fdeflate` | `0.3.7` | `MIT OR Apache-2.0` | https://github.com/image-rs/fdeflate (The image-rs Developers) |
| `field-offset` | `0.3.6` | `MIT OR Apache-2.0` | https://github.com/Diggsey/rust-field-offset (Diggory Blake) |
| `filetime` | `0.2.29` | `MIT/Apache-2.0` | https://github.com/alexcrichton/filetime (Alex Crichton) |
| `find-msvc-tools` | `0.1.15` | `MIT OR Apache-2.0` | https://github.com/rust-lang/cc-rs |
| `fixed_decimal` | `0.7.3` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `flate2` | `1.1.11` | `MIT OR Apache-2.0` | https://github.com/rust-lang/flate2-rs (Alex Crichton, Josh Triplett) |
| `float-cmp` | `0.9.0` | `MIT` | https://github.com/mikedilger/float-cmp (Mike Dilger) |
| `foldhash` | `0.2.0` | `Zlib` | https://github.com/orlp/foldhash (Orson Peters) |
| `fontdb` | `0.24.0` | `MIT` | https://github.com/RazrFalcon/fontdb (Yevhenii Reizner) |
| `fontique` | `0.11.1` | `Apache-2.0 OR MIT` | https://github.com/linebender/parley |
| `font-types` | `0.12.7` | `MIT OR Apache-2.0` | https://github.com/googlefonts/fontations |
| `form_urlencoded` | `1.2.3` | `MIT OR Apache-2.0` | https://github.com/servo/rust-url (The rust-url developers) |
| `getrandom` | `0.3.4` | `MIT OR Apache-2.0` | https://github.com/rust-random/getrandom (The Rand Project Developers) |
| `getrandom` | `0.4.3` | `MIT OR Apache-2.0` | https://github.com/rust-random/getrandom (The Rand Project Developers) |
| `gif` | `0.14.2` | `MIT OR Apache-2.0` | https://github.com/image-rs/image-gif (The image-rs Developers) |
| `gl_generator` | `0.14.0` | `Apache-2.0` | https://github.com/brendanzab/gl-rs/ (Brendan Zabarauskas, Corey Richardson et al.) |
| `glob` | `0.3.4` | `MIT OR Apache-2.0` | https://github.com/rust-lang/glob (The Rust Project Developers) |
| `glow` | `0.18.0` | `MIT OR Apache-2.0 OR Zlib` | https://github.com/grovesNL/glow (Joshua Groves, Dzmitry Malyshau) |
| `glutin` | `0.32.3` | `Apache-2.0` | https://github.com/rust-windowing/glutin (Kirill Chibisov) |
| `glutin_egl_sys` | `0.7.1` | `Apache-2.0` | https://github.com/rust-windowing/glutin (Kirill Chibisov) |
| `glutin_wgl_sys` | `0.6.1` | `Apache-2.0` | https://github.com/rust-windowing/glutin (Kirill Chibisov) |
| `glutin-winit` | `0.5.0` | `MIT` | https://github.com/rust-windowing/glutin (Kirill Chibisov) |
| `gpu-allocator` | `0.28.0` | `MIT OR Apache-2.0` | https://github.com/Traverse-Research/gpu-allocator (Traverse Research) |
| `grid` | `1.0.1` | `MIT` | https://github.com/becheran/grid (Armin Becher) |
| `half` | `2.7.1` | `MIT OR Apache-2.0` | https://github.com/VoidStarKat/half-rs (Kathryn Long) |
| `harfrust` | `0.12.0` | `MIT` | https://github.com/harfbuzz/harfrust |
| `hashbrown` | `0.14.5` | `MIT OR Apache-2.0` | https://github.com/rust-lang/hashbrown (Amanieu d'Antras) |
| `hashbrown` | `0.16.1` | `MIT OR Apache-2.0` | https://github.com/rust-lang/hashbrown (Amanieu d'Antras) |
| `hashbrown` | `0.17.1` | `MIT OR Apache-2.0` | https://github.com/rust-lang/hashbrown |
| `heck` | `0.5.0` | `MIT OR Apache-2.0` | https://github.com/withoutboats/heck |
| `htmlparser` | `0.2.1` | `MIT OR Apache-2.0` | https://github.com/jdrouet/htmlparser.git (Jeremie Drouet) |
| `icu_collections` | `2.4.0` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `icu_decimal` | `2.4.0` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `icu_decimal_data` | `2.4.0` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `icu_locale_core` | `2.4.0` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `icu_locale_fallback` | `2.4.0` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `icu_locale_fallback_data` | `2.4.0` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `icu_normalizer` | `2.4.0` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `icu_normalizer_data` | `2.4.0` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `icu_plurals` | `2.4.0` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `icu_plurals_data` | `2.4.0` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `icu_properties` | `2.4.0` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `icu_properties_data` | `2.4.0` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `icu_provider` | `2.4.0` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `icu_segmenter` | `2.4.0` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `icu_segmenter_data` | `2.4.0` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `idna` | `1.1.0` | `MIT OR Apache-2.0` | https://github.com/servo/rust-url/ (The rust-url developers) |
| `idna_adapter` | `1.2.2` | `Apache-2.0 OR MIT` | https://github.com/hsivonen/idna_adapter (The rust-url developers) |
| `image` | `0.25.10` | `MIT OR Apache-2.0` | https://github.com/image-rs/image (The image-rs Developers) |
| `imagesize` | `0.15.0` | `MIT` | https://github.com/Roughsketch/imagesize (Maid Dog) |
| `image-webp` | `0.2.4` | `MIT OR Apache-2.0` | https://github.com/image-rs/image-webp |
| `imgref` | `1.12.3` | `CC0-1.0 OR Apache-2.0` | https://github.com/kornelski/imgref (Kornel Lesiński) |
| `indexmap` | `2.14.2` | `Apache-2.0 OR MIT` | https://github.com/indexmap-rs/indexmap |
| `is_terminal_polyfill` | `1.70.2` | `MIT OR Apache-2.0` | https://github.com/polyfill-rs/is_terminal_polyfill |
| `i-slint-backend-selector` | `1.18.1` | `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0` | https://github.com/slint-ui/slint (Slint Developers) |
| `i-slint-backend-testing` | `1.18.1` | `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0` | https://github.com/slint-ui/slint (Slint Developers) |
| `i-slint-backend-winit` | `1.18.1` | `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0` | https://github.com/slint-ui/slint (Slint Developers) |
| `i-slint-common` | `1.18.1` | `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0` | https://github.com/slint-ui/slint (Slint Developers) |
| `i-slint-compiler` | `1.18.1` | `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0` | https://github.com/slint-ui/slint (Slint Developers) |
| `i-slint-core` | `1.18.1` | `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0` | https://github.com/slint-ui/slint (Slint Developers) |
| `i-slint-core-macros` | `1.18.1` | `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0` | https://github.com/slint-ui/slint (Slint Developers) |
| `i-slint-renderer-skia` | `1.18.1` | `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0` | https://github.com/slint-ui/slint (Slint Developers) |
| `i-slint-renderer-software` | `1.18.1` | `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0` | https://github.com/slint-ui/slint (Slint Developers) |
| `itertools` | `0.13.0` | `MIT OR Apache-2.0` | https://github.com/rust-itertools/itertools (bluss) |
| `itertools` | `0.15.0` | `MIT OR Apache-2.0` | https://github.com/rust-itertools/itertools (bluss) |
| `itoa` | `1.0.19` | `MIT OR Apache-2.0` | https://github.com/dtolnay/itoa (David Tolnay) |
| `jobserver` | `0.1.35` | `MIT OR Apache-2.0` | https://github.com/rust-lang/jobserver-rs (Alex Crichton) |
| `keyboard-types` | `0.7.0` | `MIT OR Apache-2.0` | https://github.com/pyfisch/keyboard-types (Pyfisch) |
| `keyboard-types` | `0.8.3` | `MIT OR Apache-2.0` | https://github.com/rust-windowing/keyboard-types (Pyfisch) |
| `khronos_api` | `3.1.0` | `Apache-2.0` | https://github.com/brendanzab/gl-rs/ (Brendan Zabarauskas, Corey Richardson et al.) |
| `kurbo` | `0.13.1` | `Apache-2.0 OR MIT` | https://github.com/linebender/kurbo |
| `lazy_static` | `1.5.1` | `MIT OR Apache-2.0` | https://github.com/rust-lang-nursery/lazy-static.rs (Marvin Löbel) |
| `libc` | `0.2.191` | `MIT OR Apache-2.0` | https://github.com/rust-lang/libc |
| `libloading` | `0.8.9` | `ISC` | https://github.com/nagisa/rust_libloading/ (Simonas Kazlauskas) |
| `libm` | `0.2.16` | `MIT` | https://github.com/rust-lang/compiler-builtins (Alex Crichton, Amanieu d'Antras et al.) |
| `linebender_resource_handle` | `0.1.1` | `Apache-2.0 OR MIT` | https://github.com/linebender/raw_resource_handle |
| `litemap` | `0.8.3` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `litrs` | `1.0.1` | `MIT OR Apache-2.0` | https://github.com/LukasKalbertodt/litrs (Lukas Kalbertodt) |
| `lock_api` | `0.4.14` | `MIT OR Apache-2.0` | https://github.com/Amanieu/parking_lot (Amanieu d'Antras) |
| `log` | `0.4.35` | `MIT OR Apache-2.0` | https://github.com/rust-lang/log (The Rust Project Developers) |
| `lyon_algorithms` | `1.0.22` | `MIT OR Apache-2.0` | https://github.com/nical/lyon (Nicolas Silva) |
| `lyon_extra` | `1.1.0` | `MIT OR Apache-2.0` | https://github.com/nical/lyon (Nicolas Silva) |
| `lyon_geom` | `1.0.20` | `MIT OR Apache-2.0` | https://github.com/nical/lyon (Nicolas Silva) |
| `lyon_path` | `1.0.19` | `MIT OR Apache-2.0` | https://github.com/nical/lyon (Nicolas Silva) |
| `matchers` | `0.2.0` | `MIT` | https://github.com/hawkw/matchers (Eliza Weisman) |
| `memchr` | `2.8.3` | `Unlicense OR MIT` | https://github.com/BurntSushi/memchr (Andrew Gallant, bluss) |
| `memmap2` | `0.9.12` | `MIT OR Apache-2.0` | https://github.com/RazrFalcon/memmap2-rs (Dan Burkert, Yevhenii Reizner et al.) |
| `memoffset` | `0.9.1` | `MIT` | https://github.com/Gilnaa/memoffset (Gilad Naaman) |
| `minimal-lexical` | `0.2.1` | `MIT/Apache-2.0` | https://github.com/Alexhuszagh/minimal-lexical (Alex Huszagh) |
| `miniz_oxide` | `0.8.9` | `MIT OR Zlib OR Apache-2.0` | https://github.com/Frommi/miniz_oxide/tree/master/miniz_oxide (Frommi, oyvindln et al.) |
| `miniz_oxide` | `0.9.1` | `MIT OR Zlib OR Apache-2.0` | https://github.com/Frommi/miniz_oxide/tree/master/miniz_oxide (Frommi, oyvindln et al.) |
| `moxcms` | `0.8.1` | `BSD-3-Clause OR Apache-2.0` | https://github.com/awxkee/moxcms.git (Radzivon Bartoshyk) |
| `muda` | `0.19.3` | `Apache-2.0 OR MIT` | https://github.com/tauri-apps/muda |
| `muda` | `0.21.2` | `Apache-2.0 OR MIT` | https://github.com/tauri-apps/muda |
| `naga` | `30.0.2` | `MIT OR Apache-2.0` | https://github.com/gfx-rs/wgpu (gfx-rs developers) |
| `naga-types` | `30.0.2` | `MIT OR Apache-2.0` | https://github.com/gfx-rs/wgpu (gfx-rs developers) |
| `natord` | `1.0.9` | `MIT` | https://github.com/lifthrasiir/rust-natord (Kang Seonghoon) |
| `nom` | `7.1.3` | `MIT` | https://github.com/Geal/nom (contact@geoffroycouprie.com) |
| `nu-ansi-term` | `0.50.3` | `MIT` | https://github.com/nushell/nu-ansi-term (ogham@bsago.me, Ryan Scheel (Havvy) et al.) |
| `num_enum` | `0.7.6` | `BSD-3-Clause OR MIT OR Apache-2.0` | https://github.com/illicitonion/num_enum (Daniel Wagner-Hall, Daniel Henry-Mantilla et al.) |
| `num_enum_derive` | `0.7.6` | `BSD-3-Clause OR MIT OR Apache-2.0` | https://github.com/illicitonion/num_enum (Daniel Wagner-Hall, Daniel Henry-Mantilla et al.) |
| `num-traits` | `0.2.19` | `MIT OR Apache-2.0` | https://github.com/rust-num/num-traits (The Rust Project Developers) |
| `once_cell` | `1.21.4` | `MIT OR Apache-2.0` | https://github.com/matklad/once_cell (Aleksey Kladov) |
| `once_cell_polyfill` | `1.70.2` | `MIT OR Apache-2.0` | https://github.com/polyfill-rs/once_cell_polyfill |
| `ordered-float` | `5.5.1` | `MIT` | https://github.com/reem/rust-ordered-float (Jonathan Reem, Matt Brubeck) |
| `owned_ttf_parser` | `0.25.1` | `Apache-2.0` | https://github.com/alexheretic/owned-ttf-parser (Alex Butler) |
| `parking_lot` | `0.12.5` | `MIT OR Apache-2.0` | https://github.com/Amanieu/parking_lot (Amanieu d'Antras) |
| `parking_lot_core` | `0.9.12` | `MIT OR Apache-2.0` | https://github.com/Amanieu/parking_lot (Amanieu d'Antras) |
| `parlance` | `0.1.1` | `Apache-2.0 OR MIT` | https://github.com/linebender/parley |
| `parley` | `0.11.1` | `Apache-2.0 OR MIT` | https://github.com/linebender/parley |
| `parley_data` | `0.11.1` | `Apache-2.0 OR MIT` | https://github.com/linebender/parley |
| `percent-encoding` | `2.3.2` | `MIT OR Apache-2.0` | https://github.com/servo/rust-url/ (The rust-url developers) |
| `pico-args` | `0.5.0` | `MIT` | https://github.com/RazrFalcon/pico-args (Yevhenii Reizner) |
| `pin-project` | `1.1.13` | `Apache-2.0 OR MIT` | https://github.com/taiki-e/pin-project |
| `pin-project-internal` | `1.1.13` | `Apache-2.0 OR MIT` | https://github.com/taiki-e/pin-project |
| `pin-project-lite` | `0.2.17` | `Apache-2.0 OR MIT` | https://github.com/taiki-e/pin-project-lite |
| `pin-utils` | `0.1.1` | `MIT OR Apache-2.0` | https://github.com/rust-lang/pin-utils (Josef Brandl) |
| `pin-weak` | `1.1.0` | `MIT` | https://github.com/sixtyfpsui/pin-weak (Olivier Goffart) |
| `pkg-config` | `0.3.34` | `MIT OR Apache-2.0` | https://github.com/rust-lang/pkg-config-rs (Alex Crichton) |
| `png` | `0.18.1` | `MIT OR Apache-2.0` | https://github.com/image-rs/image-png (The image-rs Developers) |
| `polycool` | `0.4.0` | `MIT OR Apache-2.0` | https://github.com/linebender/kurbo |
| `portable-atomic` | `1.15.0` | `Apache-2.0 OR MIT` | https://github.com/taiki-e/portable-atomic |
| `potential_utf` | `0.1.6` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `presser` | `0.3.1` | `MIT OR Apache-2.0` | https://github.com/EmbarkStudios/presser (Embark, Gray Olson <gray@grayolson.com) |
| `prettyplease` | `0.2.37` | `MIT OR Apache-2.0` | https://github.com/dtolnay/prettyplease (David Tolnay) |
| `proc-macro2` | `1.0.107` | `MIT OR Apache-2.0` | https://github.com/dtolnay/proc-macro2 (David Tolnay, Alex Crichton) |
| `proc-macro-crate` | `1.3.1` | `MIT OR Apache-2.0` | https://github.com/bkchr/proc-macro-crate (Bastian Köcher) |
| `profiling` | `1.0.18` | `MIT OR Apache-2.0` | https://github.com/aclysma/profiling (Philip Degarmo) |
| `pulldown-cmark` | `0.13.6` | `MIT` | https://github.com/raphlinus/pulldown-cmark (Raph Levien, Marcus Klaas de Vries) |
| `pxfm` | `0.1.30` | `BSD-3-Clause OR Apache-2.0` | https://github.com/awxkee/pxfm (Radzivon Bartoshyk) |
| `quick-error` | `2.0.1` | `MIT/Apache-2.0` | http://github.com/tailhook/quick-error (Paul Colomiets, Colin Kiegel) |
| `quick-xml` | `0.41.0` | `MIT` | https://github.com/tafia/quick-xml |
| `quote` | `1.0.47` | `MIT OR Apache-2.0` | https://github.com/dtolnay/quote (David Tolnay) |
| `range-alloc` | `0.1.5` | `MIT OR Apache-2.0` | https://github.com/gfx-rs/range-alloc (the gfx-rs Developers) |
| `raw-window-handle` | `0.6.2` | `MIT OR Apache-2.0 OR Zlib` | https://github.com/rust-windowing/raw-window-handle (Osspial) |
| `rayon` | `1.12.0` | `MIT OR Apache-2.0` | https://github.com/rayon-rs/rayon |
| `rayon-core` | `1.13.0` | `MIT OR Apache-2.0` | https://github.com/rayon-rs/rayon |
| `read-fonts` | `0.41.0` | `MIT OR Apache-2.0` | https://github.com/googlefonts/fontations |
| `regex` | `1.13.1` | `MIT OR Apache-2.0` | https://github.com/rust-lang/regex (The Rust Project Developers, Andrew Gallant) |
| `regex-automata` | `0.4.18` | `MIT OR Apache-2.0` | https://github.com/rust-lang/regex (The Rust Project Developers, Andrew Gallant) |
| `regex-syntax` | `0.8.11` | `MIT OR Apache-2.0` | https://github.com/rust-lang/regex (The Rust Project Developers, Andrew Gallant) |
| `renderdoc-sys` | `1.1.0` | `MIT OR Apache-2.0` | https://github.com/ebkalderon/renderdoc-rs (Eyal Kalderon) |
| `resvg` | `0.48.1` | `Apache-2.0 OR MIT` | https://github.com/linebender/resvg |
| `rgb` | `0.8.53` | `MIT` | https://github.com/kornelski/rust-rgb (Kornel Lesiński, James Forster) |
| `rowan` | `0.17.0` | `MIT OR Apache-2.0` | https://github.com/rust-analyzer/rowan (Aleksey Kladov) |
| `roxmltree` | `0.21.2` | `MIT OR Apache-2.0` | https://github.com/RazrFalcon/roxmltree (Yevhenii Reizner) |
| `rspolib` | `0.1.2` | `MIT` | https://github.com/mondeja/rspolib |
| `rustc_version` | `0.4.1` | `MIT OR Apache-2.0` | https://github.com/djc/rustc-version-rs |
| `rustc-hash` | `1.1.0` | `Apache-2.0/MIT` | https://github.com/rust-lang-nursery/rustc-hash (The Rust Project Developers) |
| `rustc-hash` | `2.1.3` | `Apache-2.0 OR MIT` | https://github.com/rust-lang/rustc-hash (The Rust Project Developers) |
| `rustversion` | `1.0.23` | `MIT OR Apache-2.0` | https://github.com/dtolnay/rustversion (David Tolnay) |
| `scoped-tls-hkt` | `0.1.5` | `MIT/Apache-2.0` | https://github.com/Diggsey/scoped-tls-hkt (Diggory Blake) |
| `scopeguard` | `1.2.0` | `MIT OR Apache-2.0` | https://github.com/bluss/scopeguard (bluss) |
| `semver` | `1.0.28` | `MIT OR Apache-2.0` | https://github.com/dtolnay/semver (David Tolnay) |
| `serde` | `1.0.229` | `MIT OR Apache-2.0` | https://github.com/serde-rs/serde (Erick Tryzelaar, David Tolnay) |
| `serde_core` | `1.0.229` | `MIT OR Apache-2.0` | https://github.com/serde-rs/serde (Erick Tryzelaar, David Tolnay) |
| `serde_derive` | `1.0.229` | `MIT OR Apache-2.0` | https://github.com/serde-rs/serde (Erick Tryzelaar, David Tolnay) |
| `serde_json` | `1.0.157` | `MIT OR Apache-2.0` | https://github.com/serde-rs/json |
| `serde_spanned` | `0.6.9` | `MIT OR Apache-2.0` | https://github.com/toml-rs/toml |
| `serde_spanned` | `1.1.3` | `MIT OR Apache-2.0` | https://github.com/toml-rs/toml |
| `sharded-slab` | `0.1.7` | `MIT` | https://github.com/hawkw/sharded-slab (Eliza Weisman) |
| `shlex` | `1.3.0` | `MIT OR Apache-2.0` | https://github.com/comex/rust-shlex (comex, Fenhl et al.) |
| `shlex` | `2.0.1` | `MIT OR Apache-2.0` | https://github.com/comex/rust-shlex (comex, Fenhl et al.) |
| `simd-adler32` | `0.3.10` | `MIT` | https://github.com/mcountryman/simd-adler32 (Marvin Countryman) |
| `simplecss` | `0.2.2` | `Apache-2.0 OR MIT` | https://github.com/linebender/simplecss |
| `siphasher` | `1.0.4` | `MIT OR Apache-2.0` | https://github.com/jedisct1/rust-siphash (Frank Denis) |
| `skia-bindings` | `0.153.3` | `MIT` | https://github.com/rust-skia/rust-skia (LongYinan, Armin Sander) |
| `skia-safe` | `0.153.3` | `MIT` | https://github.com/rust-skia/rust-skia (Armin Sander) |
| `skrifa` | `0.44.0` | `MIT OR Apache-2.0` | https://github.com/googlefonts/fontations |
| `slab` | `0.4.12` | `MIT` | https://github.com/tokio-rs/slab (Carl Lerche) |
| `slint` | `1.18.1` | `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0` | https://github.com/slint-ui/slint (Slint Developers) |
| `slint-build` | `1.18.1` | `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0` | https://github.com/slint-ui/slint (Slint Developers) |
| `slint-macros` | `1.18.1` | `GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0` | https://github.com/slint-ui/slint (Slint Developers) |
| `slotmap` | `1.1.1` | `Zlib` | https://github.com/orlp/slotmap (Orson Peters) |
| `smallvec` | `1.16.5` | `MIT OR Apache-2.0` | https://github.com/servo/rust-smallvec (The Servo Project Developers) |
| `smol_str` | `0.2.2` | `MIT OR Apache-2.0` | https://github.com/rust-analyzer/smol_str (Aleksey Kladov) |
| `smol_str` | `0.3.7` | `MIT OR Apache-2.0` | https://github.com/rust-lang/rust-analyzer/tree/master/lib/smol_str (Aleksey Kladov, Lukas Wirth) |
| `snafu` | `0.8.9` | `MIT OR Apache-2.0` | https://github.com/shepmaster/snafu (Jake Goulding) |
| `snafu-derive` | `0.8.9` | `MIT OR Apache-2.0` | https://github.com/shepmaster/snafu (Jake Goulding) |
| `softbuffer` | `0.4.8` | `MIT OR Apache-2.0` | https://github.com/rust-windowing/softbuffer |
| `spin_on` | `0.1.1` | `Apache-2.0 OR MIT` | https://crates.io/crates/spin_on (paulkernfeld) |
| `spirv` | `0.4.0+sdk-1.4.341.0` | `Apache-2.0` | https://github.com/gfx-rs/rspirv (Lei Zhang) |
| `stable_deref_trait` | `1.2.1` | `MIT OR Apache-2.0` | https://github.com/storyyeller/stable_deref_trait (Robert Grosse) |
| `static_assertions` | `1.1.0` | `MIT OR Apache-2.0` | https://github.com/nvzqz/static-assertions-rs (Nikolai Vazquez) |
| `strict-num` | `0.1.1` | `MIT` | https://github.com/RazrFalcon/strict-num (Yevhenii Reizner) |
| `strsim` | `0.11.1` | `MIT` | https://github.com/rapidfuzz/strsim-rs (Danny Guo, maxbachmann) |
| `strum` | `0.28.0` | `MIT` | https://github.com/Peternator7/strum (Peter Glotfelty) |
| `strum_macros` | `0.28.0` | `MIT` | https://github.com/Peternator7/strum (Peter Glotfelty) |
| `svgtypes` | `0.16.2` | `Apache-2.0 OR MIT` | https://github.com/linebender/svgtypes |
| `swash` | `0.2.10` | `Apache-2.0 OR MIT` | https://github.com/dfrg/swash (Chad Brokaw) |
| `syn` | `2.0.119` | `MIT OR Apache-2.0` | https://github.com/dtolnay/syn (David Tolnay) |
| `syn` | `3.0.10` | `MIT OR Apache-2.0` | https://github.com/dtolnay/syn (David Tolnay) |
| `synstructure` | `0.14.0` | `MIT` | https://github.com/mystor/synstructure (Nika Layzell) |
| `sys-locale` | `0.3.2` | `MIT OR Apache-2.0` | https://github.com/1Password/sys-locale (1Password) |
| `taffy` | `0.10.1` | `MIT` | https://github.com/DioxusLabs/taffy (Alice Cecile, Johnathan Kelley et al.) |
| `tar` | `0.4.46` | `MIT OR Apache-2.0` | https://github.com/composefs/tar-rs (Alex Crichton) |
| `tempfile` | `3.27.0` | `MIT OR Apache-2.0` | https://github.com/Stebalien/tempfile (Steven Allen, The Rust Project Developers et al.) |
| `text-size` | `1.1.1` | `MIT OR Apache-2.0` | https://github.com/rust-analyzer/text-size (Aleksey Kladov, Christopher Durham (CAD97)) |
| `thiserror` | `2.0.21` | `MIT OR Apache-2.0` | https://github.com/dtolnay/thiserror (David Tolnay) |
| `thiserror-impl` | `2.0.21` | `MIT OR Apache-2.0` | https://github.com/dtolnay/thiserror (David Tolnay) |
| `thread_local` | `1.1.10` | `MIT OR Apache-2.0` | https://github.com/Amanieu/thread_local-rs (Amanieu d'Antras) |
| `tiny-skia` | `0.12.0` | `BSD-3-Clause` | https://github.com/linebender/tiny-skia (Yevhenii Reizner) |
| `tiny-skia-path` | `0.12.0` | `BSD-3-Clause` | https://github.com/linebender/tiny-skia/tree/master/path (Yevhenii Reizner) |
| `tinystr` | `0.8.5` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `tinyvec` | `1.13.3` | `Zlib OR Apache-2.0 OR MIT` | https://github.com/Lokathor/tinyvec (Lokathor) |
| `toml` | `0.8.2` | `MIT OR Apache-2.0` | https://github.com/toml-rs/toml (Alex Crichton) |
| `toml` | `1.2.1+spec-1.1.0` | `MIT OR Apache-2.0` | https://github.com/toml-rs/toml |
| `toml_datetime` | `0.6.3` | `MIT OR Apache-2.0` | https://github.com/toml-rs/toml (Alex Crichton) |
| `toml_datetime` | `1.1.3+spec-1.1.0` | `MIT OR Apache-2.0` | https://github.com/toml-rs/toml |
| `toml_edit` | `0.19.15` | `MIT OR Apache-2.0` | https://github.com/toml-rs/toml (Andronik Ordian, Ed Page) |
| `toml_edit` | `0.20.2` | `MIT OR Apache-2.0` | https://github.com/toml-rs/toml (Andronik Ordian, Ed Page) |
| `toml_edit` | `0.25.19+spec-1.1.0` | `MIT OR Apache-2.0` | https://github.com/toml-rs/toml |
| `toml_parser` | `1.1.5+spec-1.1.0` | `MIT OR Apache-2.0` | https://github.com/toml-rs/toml |
| `toml_writer` | `1.2.0+spec-1.1.0` | `MIT OR Apache-2.0` | https://github.com/toml-rs/toml |
| `tracing` | `0.1.44` | `MIT` | https://github.com/tokio-rs/tracing (Eliza Weisman, Tokio Contributors) |
| `tracing-attributes` | `0.1.31` | `MIT` | https://github.com/tokio-rs/tracing (Tokio Contributors, Eliza Weisman et al.) |
| `tracing-core` | `0.1.36` | `MIT` | https://github.com/tokio-rs/tracing (Tokio Contributors) |
| `tracing-log` | `0.2.0` | `MIT` | https://github.com/tokio-rs/tracing (Tokio Contributors) |
| `tracing-subscriber` | `0.3.23` | `MIT` | https://github.com/tokio-rs/tracing (Eliza Weisman, David Barsky et al.) |
| `tray-icon` | `0.26.1` | `MIT OR Apache-2.0` | https://github.com/tauri-apps/tray-icon |
| `ttf-parser` | `0.25.1` | `MIT OR Apache-2.0` | https://github.com/harfbuzz/ttf-parser (Caleb Maclennan, Laurenz Stampfl et al.) |
| `typed-index-collections` | `3.5.0` | `MIT OR Apache-2.0` | https://github.com/zheland/typed-index-collections (Andrey Zheleznov) |
| `unicase` | `2.10.0` | `MIT OR Apache-2.0` | https://github.com/seanmonstar/unicase (Sean McArthur) |
| `unicode-bidi` | `0.3.18` | `MIT OR Apache-2.0` | https://github.com/servo/unicode-bidi (The Servo Project Developers) |
| `unicode-ident` | `1.0.27` | `(MIT OR Apache-2.0) AND Unicode-3.0` | https://github.com/dtolnay/unicode-ident (David Tolnay) |
| `unicode-linebreak` | `0.1.5` | `Apache-2.0` | https://github.com/axelf4/unicode-linebreak (Axel Forsman) |
| `unicode-script` | `0.5.9` | `MIT OR Apache-2.0` | https://github.com/unicode-rs/unicode-script (Manish Goregaokar) |
| `unicode-segmentation` | `1.13.3` | `MIT OR Apache-2.0` | https://github.com/unicode-rs/unicode-segmentation (kwantam, Manish Goregaokar) |
| `unicode-vo` | `0.1.0` | `MIT/Apache-2.0` | https://github.com/RazrFalcon/unicode-vo (Evgeniy Reizner) |
| `unicode-width` | `0.2.3` | `MIT OR Apache-2.0` | https://github.com/unicode-rs/unicode-width (kwantam, Manish Goregaokar) |
| `unicode-xid` | `0.2.6` | `MIT OR Apache-2.0` | https://github.com/unicode-rs/unicode-xid (erick.tryzelaar, kwantam et al.) |
| `unty` | `0.0.4` | `MIT OR Apache-2.0` | https://github.com/bincode-org/unty (Victor Koenders) |
| `url` | `2.5.9` | `MIT OR Apache-2.0` | https://github.com/servo/rust-url (The rust-url developers) |
| `usvg` | `0.48.1` | `Apache-2.0 OR MIT` | https://github.com/linebender/resvg |
| `utf_types` | `1.0.0` | `Apache-2.0 OR MIT` | https://github.com/hsivonen/utf_types (Henri Sivonen) |
| `utf8_iter` | `1.1.0` | `Apache-2.0 OR MIT` | https://github.com/hsivonen/utf8_iter (Henri Sivonen) |
| `utf8parse` | `0.2.2` | `Apache-2.0 OR MIT` | https://github.com/alacritty/vte (Joe Wilm, Christian Duerr) |
| `uuid` | `1.29.2` | `Apache-2.0 OR MIT` | https://github.com/uuid-rs/uuid |
| `version_check` | `0.9.5` | `MIT/Apache-2.0` | https://github.com/SergioBenitez/version_check (Sergio Benitez) |
| `vtable` | `0.5.0` | `MIT OR Apache-2.0` | https://github.com/slint-ui/slint (Slint Developers) |
| `vtable-macro` | `0.5.0` | `MIT OR Apache-2.0` | https://github.com/slint-ui/slint (Slint Developers) |
| `webbrowser` | `1.2.7` | `MIT OR Apache-2.0` | https://github.com/amodm/webbrowser-rs (Amod Malviya @amodm) |
| `weezl` | `0.1.12` | `MIT OR Apache-2.0` | https://github.com/image-rs/weezl (The image-rs Developers) |
| `wgpu` | `30.0.2` | `MIT OR Apache-2.0` | https://github.com/gfx-rs/wgpu (gfx-rs developers) |
| `wgpu-core` | `30.0.2` | `MIT OR Apache-2.0` | https://github.com/gfx-rs/wgpu (gfx-rs developers) |
| `wgpu-core-deps-windows-linux-android` | `30.0.2` | `MIT OR Apache-2.0` | https://github.com/gfx-rs/wgpu (gfx-rs developers) |
| `wgpu-hal` | `30.0.2` | `MIT OR Apache-2.0` | https://github.com/gfx-rs/wgpu (gfx-rs developers) |
| `wgpu-naga-bridge` | `30.0.2` | `MIT OR Apache-2.0` | https://github.com/gfx-rs/wgpu (gfx-rs developers) |
| `wgpu-types` | `30.0.2` | `MIT OR Apache-2.0` | https://github.com/gfx-rs/wgpu (gfx-rs developers) |
| `winapi` | `0.3.9` | `MIT/Apache-2.0` | https://github.com/retep998/winapi-rs (Peter Atashian) |
| `windows` | `0.62.2` | `MIT OR Apache-2.0` | https://github.com/microsoft/windows-rs |
| `windows_x86_64_msvc` | `0.52.6` | `MIT OR Apache-2.0` | https://github.com/microsoft/windows-rs (Microsoft) |
| `windows-collections` | `0.3.2` | `MIT OR Apache-2.0` | https://github.com/microsoft/windows-rs |
| `windows-core` | `0.62.2` | `MIT OR Apache-2.0` | https://github.com/microsoft/windows-rs |
| `windows-future` | `0.3.2` | `MIT OR Apache-2.0` | https://github.com/microsoft/windows-rs |
| `windows-implement` | `0.60.2` | `MIT OR Apache-2.0` | https://github.com/microsoft/windows-rs |
| `windows-interface` | `0.59.3` | `MIT OR Apache-2.0` | https://github.com/microsoft/windows-rs |
| `windows-link` | `0.2.1` | `MIT OR Apache-2.0` | https://github.com/microsoft/windows-rs |
| `windows-numerics` | `0.3.1` | `MIT OR Apache-2.0` | https://github.com/microsoft/windows-rs |
| `windows-result` | `0.4.1` | `MIT OR Apache-2.0` | https://github.com/microsoft/windows-rs |
| `windows-strings` | `0.5.1` | `MIT OR Apache-2.0` | https://github.com/microsoft/windows-rs |
| `windows-sys` | `0.52.0` | `MIT OR Apache-2.0` | https://github.com/microsoft/windows-rs (Microsoft) |
| `windows-sys` | `0.59.0` | `MIT OR Apache-2.0` | https://github.com/microsoft/windows-rs (Microsoft) |
| `windows-sys` | `0.61.2` | `MIT OR Apache-2.0` | https://github.com/microsoft/windows-rs |
| `windows-targets` | `0.52.6` | `MIT OR Apache-2.0` | https://github.com/microsoft/windows-rs (Microsoft) |
| `windows-threading` | `0.2.1` | `MIT OR Apache-2.0` | https://github.com/microsoft/windows-rs |
| `winit` | `0.30.13` | `Apache-2.0` | https://github.com/rust-windowing/winit (The winit contributors, Pierre Krieger) |
| `winnow` | `0.5.40` | `MIT` | https://github.com/winnow-rs/winnow |
| `winnow` | `1.0.5` | `MIT` | https://github.com/winnow-rs/winnow |
| `winresource` | `0.1.34` | `MIT` | https://github.com/BenjaminRi/winresource (Max Resch) |
| `writeable` | `0.6.4` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `xml-rs` | `0.8.29` | `MIT` | https://github.com/kornelski/xml-rs (Vladimir Matveev) |
| `xmlwriter` | `0.1.0` | `MIT` | https://github.com/RazrFalcon/xmlwriter (Evgeniy Reizner) |
| `yazi` | `0.2.2` | `Apache-2.0 OR MIT` | https://github.com/dfrg/yazi (Chad Brokaw) |
| `yoke` | `0.8.4` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (Manish Goregaokar) |
| `yoke-derive` | `0.8.4` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (Manish Goregaokar) |
| `zeno` | `0.3.3` | `Apache-2.0 OR MIT` | https://github.com/dfrg/zeno (Chad Brokaw) |
| `zerocopy` | `0.8.63` | `BSD-2-Clause OR Apache-2.0 OR MIT` | https://github.com/google/zerocopy |
| `zerocopy-derive` | `0.8.63` | `BSD-2-Clause OR Apache-2.0 OR MIT` | https://github.com/google/zerocopy |
| `zerofrom` | `0.1.8` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `zerofrom-derive` | `0.1.8` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (Manish Goregaokar) |
| `zerotrie` | `0.2.5` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `zerovec` | `0.11.9` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (The ICU4X Project Developers) |
| `zerovec-derive` | `0.11.7` | `Unicode-3.0` | https://github.com/unicode-org/icu4x (Manish Goregaokar) |
| `zlib-rs` | `0.6.8` | `Zlib` | https://github.com/trifectatechfoundation/zlib-rs |
| `zmij` | `1.0.23` | `MIT` | https://github.com/dtolnay/zmij (David Tolnay) |
| `zune-core` | `0.5.3` | `MIT OR Apache-2.0 OR Zlib` | https://github.com/etemesi254/zune-image |
| `zune-jpeg` | `0.5.15` | `MIT OR Apache-2.0 OR Zlib` | https://github.com/etemesi254/zune-image/tree/dev/crates/zune-jpeg (caleb) |
---

## 4. License Preservation & Attribution Notices

Where crates are dual- or multi-licensed (such as `MIT OR Apache-2.0`), OmenMon-Reborn elects a GPL-3.0-compatible license option (such as `MIT`, `Apache-2.0`, `BSD-2-Clause`, `BSD-3-Clause`, `ISC`, `Zlib`, `BSL-1.0`, `Unicode-3.0`, `0BSD`, `Unlicense`, or `CC0-1.0`). Full license texts for every crate are preserved in their respective upstream repositories and crate packages on `crates.io`.

### MIT License
Permission is hereby granted, free of charge, to any person obtaining a copy of the respective MIT-licensed software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notices and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

### Apache License, Version 2.0
Licensed under the Apache License, Version 2.0 (the "License"); you may not use Apache-2.0-licensed components except in compliance with the License. You may obtain a copy of the License at:

- <https://www.apache.org/licenses/LICENSE-2.0>

Unless required by applicable law or agreed to in writing, software distributed under the License is distributed on an "AS IS" BASIS, WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied. See the License for the specific language governing permissions and limitations under the License.

### ISC License (Lucide Icons, `libloading`)
Permission to use, copy, modify, and/or distribute this software for any purpose with or without fee is hereby granted, provided that the above copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

### BSD 2-Clause & BSD 3-Clause Licenses
Redistribution and use in source and binary forms, with or without modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the original copyright notice, this list of conditions, and the following disclaimer.
2. Redistributions in binary form must reproduce the original copyright notice, this list of conditions, and the following disclaimer in the documentation and/or other materials provided with the distribution.
3. (BSD-3-Clause only) Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote products derived from this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED.

### zlib License
This software is provided 'as-is', without any express or implied warranty. In no event will the authors be held liable for any damages arising from the use of this software. Permission is granted to anyone to use this software for any purpose, including commercial applications, and to alter it and redistribute it freely, subject to the following restrictions: (1) the origin of the software must not be misrepresented; (2) altered source versions must be plainly marked as such; and (3) this notice may not be removed or altered from any source distribution.

### Boost Software License 1.0 (`BSL-1.0`)
Distributed under the Boost Software License, Version 1.0 (<https://www.boost.org/LICENSE_1_0.txt>). Permission is granted to use, copy, modify, distribute, and perform the software without warranty, provided copyright notices and the license are retained in source copies.

### Unicode License v3 (`Unicode-3.0`)
Copyright Â© 1991â€“2026 Unicode, Inc. Distributed under the Unicode License v3 (<https://www.unicode.org/license.txt>) for ICU4X and Unicode property data crates without warranty.

### SIL Open Font License, Version 1.1 (`OFL-1.1`)
`Resources/IoMon.ttf` is licensed under the SIL Open Font License, Version 1.1 (<https://scripts.sil.org/OFL>). The font software may be used, studied, modified, and redistributed freely as long as it is not sold by itself, retains its copyright and OFL-1.1 license notice, and derivative versions do not use the Reserved Font Name of the upstream font ("Iosevka"). The font is provided "AS IS", without warranty of any kind.
