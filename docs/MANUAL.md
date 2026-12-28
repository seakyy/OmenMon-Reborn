<!-- man:topic=overview category=Overview aliases=omenmon,index,help,cli,start -->
# OMENMON(1) — OmenMon Reborn v2.0.0 Manual

## NAME

omenmon - HP Omen and Victus hardware monitoring, fan control, lighting, and power utility

## SYNOPSIS

```text
omenmon [GLOBAL OPTIONS] <COMMAND> [COMMAND OPTIONS]
omenmon [GLOBAL OPTIONS] -<Verb> [ARGS...] [-<Verb2> [ARGS...] ...]
omenmon
```

## DESCRIPTION

**OmenMon Reborn** is a lightweight, native Rust hardware monitoring and control tool for HP Omen and HP Victus laptops on Windows. It replaces bulky OEM suites with direct HP BIOS WMI (`hpqBIntM`) and PawnIO Embedded Controller (EC) control, built-in firmware freeze guards, a Slint 1.18 software-rendered desktop GUI (zero OpenGL/dGPU wake-up), and a scriptable CLI.

Running `omenmon` with no arguments wakes an already-running GUI window via named-pipe IPC or launches sibling `omenmon-gui.exe`. When `--json` is passed or the GUI binary is absent, it prints live fan and temperature status (`omenmon fan`).

Both modern subcommands (`omenmon fan --mode performance`) and legacy C# v1.6.2 chainable `-Verb` invocations (`omenmon -Bios FanMode=Performance -Ec CPUT -Prog -j`) are supported. When multiple commands are chained with `--json`, stdout emits a single JSON array containing each command's result in order.

## OPTIONS

- `-j`, `--json`, `-Json` — Emit machine-readable JSON to stdout (tracing and diagnostics stay on stderr).
- `-v`, `--verbose`, `-Verbose` — Enable verbose debug logging on stderr.
- `-h`, `--help`, `-?`, `-Help`, `-Usage`, `--usage` — Print concise CLI usage summary and exit `0`.
- `-V`, `--version` — Print OmenMon version and exit `0`.

### Available Commands

| Command | Summary |
| :--- | :--- |
| `bios` | Query or modify BIOS WMI settings (modes, GPU MUX/power, RGB, CPU PL1/PL4, XMP, idle) |
| `fan` | Inspect CPU/GPU fan RPM & temperatures; set mode, manual level, Fan Max, Fan Off, or countdown |
| `ec` | Read, write, or dump the 256-byte Embedded Controller register space |
| `ecmon` | Live real-time EC register change monitor with optional report export |
| `prog` | List, run, activate, import, or export custom fan curve programs |
| `probe` | Generate a serial-redacted read-only hardware probe report |
| `diag` | Generate a full troubleshooting bundle for GitHub issue reports |
| `cal` | Run the freeze-safe 4-step EC tachometer auto-calibration sweep |
| `batcare` | Query or set HP Battery Care / Adaptive Battery Extender charge limits |
| `task` | Register, query, or remove elevated Windows Scheduled Tasks (`Gui`, `Key`, `Mux`) |
| `run` | Execute headless scheduled task actions (`Gui`, `Key`, `Mux`, `Prog`) |
| `gui` | Launch or control the running GUI via named-pipe IPC |
| `man` | Display this embedded Linux `man`-style reference manual |

## LEGACY SYNTAX

Legacy C# single-dash verbs (`-Bios`, `-Fan`, `-Ec`, `-EcMon`, `-Prog`, `-Probe`, `-Diag`, `-Cal`, `-BatCare`, `-Task`, `-Run`, `-Gui`, `-Man`) are matched case-insensitively and may be chained in one invocation.

Standalone shorthand aliases are also accepted:

- `-FanMode <mode>` — Alias for `bios --fanmode <mode>`
- `-FanMax <bool>` — Alias for `bios --fanmax <bool>`
- `-FanOff <bool>` — Alias for `fan --off <bool>`
- `-FanLevel <cpu,gpu>` — Alias for `fan --level <cpu,gpu>`
- `-GpuPower <min|med|max>` — Alias for `bios --gpupower <level>`

Boolean options accept `true`/`false`, `on`/`off`, `1`/`0`, `yes`/`no`, and `enable`/`disable`.

## EXAMPLES

**Launch or wake the OmenMon GUI:**

```powershell
omenmon
```

**Inspect live fan speeds and temperatures as JSON:**

```powershell
omenmon fan --json
```

**Chain legacy verbs to switch cooling mode, read CPU temperature, and list programs:**

```powershell
omenmon -Bios FanMode=Performance -Ec CPUT -Prog
```

**Open the manual page for a specific command:**

```powershell
omenmon man fan
```

## SAFETY

> Hardware writes require Administrator privileges. EC register inspection additionally requires the signed PawnIO driver (`https://pawnio.eu/`). Built-in safety guards protect 23 known `HasMaxFanFreeze` boards, block 4-zone RGB writes on Omen Transcend 14 (`8E41`), and redact motherboard serial numbers by default.

## EXIT STATUS

- `0` — Command succeeded.
- `1` — BIOS / WMI interface error.
- `2` — Embedded Controller error or invalid CLI usage/arguments.
- `3` — Configuration (`OmenMon.xml`) or file I/O error.
- `4` — Task Scheduler, headless `-Run`, or GUI IPC error.

## FILES

- `OmenMon.xml` — Primary configuration, fan programs, color presets, guards, and model database.
- `OmenMon-AutoCal.xml` — Board-specific calibrated tachometer register sidecar.
- `OmenMon-crash-YYYYMMDD-HHMMSS.log` — Rotating panic/crash logs (PII-safe).

## SEE ALSO

`bios`, `fan`, `ec`, `prog`, `gui`, `man`, `safety`, `exit-status`, `files`, `troubleshooting`

<!-- man:topic=bios category=Commands aliases=-bios,wmi,rgb,mux,power,pl1,pl4,xmp -->
# OMENMON-BIOS(1) — BIOS WMI Hardware Settings & Telemetry

## NAME

omenmon bios - inspect or modify HP BIOS WMI performance, graphics, lighting, and CPU power settings

## SYNOPSIS

```text
omenmon bios [OPTIONS] [KEY=VALUE | QUERY_FIELD ...]
omenmon -Bios [KEY=VALUE | QUERY_FIELD ...]
```

## DESCRIPTION

Communicates with HP's `root\wmi` `hpqBIntM` BIOS interface to query hardware capabilities or apply thermal, GPU, keyboard RGB, and CPU wattage settings.

Running `omenmon bios` with no flags or positional arguments prints a full formatted status table (baseboard ID, born-on date, AC adapter status, fan count/type/levels/table, max fan state, BIOS package temperature, throttling, GPU mode/power, keyboard type/backlight/colors, and overclock/XMP/undervolt flags).

You may pass modern `--flag` options, positional `Key=Value` assignments, or single-field query names in the same command.

## OPTIONS

- `--fanmode <mode>` — Set BIOS performance mode (`default`, `performance`, `cool`, `quiet`, `boot`, `eco`, `l0`..`l8`).
- `--fanmax <bool>` — Enable or disable 100% maximum fan override (`on`/`off`, `true`/`false`).
- `--force` — Override the `HasMaxFanFreeze` safety block when enabling `--fanmax true` on an affected board.
- `--fanlevel <cpu,gpu>` — Set manual BIOS fan targets in tenths of kRPM (e.g. `35,40` = 3.5 / 4.0 kRPM), validated against board ceiling (`0..=55`, or `0..=54` on freeze boards).
- `--fantable <spec>` — Write BIOS fan table as `f1,f2,temp[:f1,f2,temp...]`, `fanCount:f1,f2,temp;...`, or raw hex bytes (max 42 entries).
- `--gpumode <mode>` — Switch hardware MUX graphics mode (`hybrid`, `discrete`, `optimus`). Requires reboot to take effect.
- `--gpupower <level>` — Set GPU TGP / Dynamic Boost level (`min`, `med`, `max`).
- `--backlight <bool>` — Turn keyboard backlight on or off (`on`/`off`, `true`/`false`).
- `--color <spec>` — Set 4-zone RGB colors using a preset name from `OmenMon.xml` (`_` matches spaces), a single 6-digit `RRGGBB` for all zones, or 4 colon-separated zones `Right:Mid:Left:WASD` (`RRGGBB:RRGGBB:RRGGBB:RRGGBB`).
- `--anim <hex>` — Write keyboard animation table (`AnimTable`, command `0x07`) as raw hex bytes (up to 128 bytes). Note: most HP 4-zone BIOS firmwares ignore `AnimTable 0x07` writes and provide no animation/brightness readback; in the GUI these controls live inside a collapsed Experimental card gated behind `AdvancedMode`.
- `--pl1 <watts>` — Set sustained CPU Power Limit 1 (`0..=255` W).
- `--pl4 <watts>` — Set peak instantaneous CPU Power Limit 4 (`0..=255` W).
- `--plgpu <watts>` — Set CPU power limit when discrete GPU is active (`0..=255` W).
- `--xmp <bool>` — Enable or disable memory XMP profile (requires reboot on supported boards).
- `--idle <bool>` — Toggle BIOS idle power mode.

### Positional Queries

Pass one or more field names with no `=` to query only those values: `adapter`, `anim`, `backlight`, `board`, `borndate`, `color`, `fancount`, `fanlevel`, `fanmax`, `fantable`, `fantype`, `gpumode`, `gpupower`, `hasoverclock`, `hasmemoryoverclock`, `hasundervolt`, `kbdtype`, `system`, `temp`, `throttling`.

## LEGACY SYNTAX

Positional `Key=Value` assignments match C# v1.6.2: `FanMode=`, `Performance=`, `FanMax=`, `FanLevel=`, `FanTable=`, `GpuMode=`, `Gpu=`/`GpuPower=`, `Backlight=`, `Color=`/`ColorTable=`, `Anim=`, `Cpu:Pl1=`, `Cpu:Pl4=`, `Cpu:PlGpu=`, `Xmp=`, `Idle=`.

Standalone aliases `-FanMode`, `-FanMax`, and `-GpuPower` also dispatch here.

## EXAMPLES

**Print full BIOS hardware status:**

```powershell
omenmon bios
```

**Switch to Performance mode and Maximum GPU power:**

```powershell
omenmon bios --fanmode performance --gpupower max
```

**Apply a named color preset or custom 4-zone hex (Right:Mid:Left:WASD):**

```powershell
omenmon bios --color All_Amber
omenmon bios --color 03EF9B:4182C9:8804FF:FF2A5F
```

**Set sustained (65 W) and peak (115 W) CPU power limits:**

```powershell
omenmon bios --pl1 65 --pl4 115
```

**Query only BIOS temperature and GPU mode as JSON:**

```powershell
omenmon -Bios temp gpumode --json
```

## SAFETY

> On all 23 `HasMaxFanFreeze` boards, `--fanmax true` is blocked by default because HP firmware can lock the EC fan controller until hard reboot; use manual level `54` instead, or pass `--force` at your own risk. On Omen Transcend 14 (`8E41`), 4-zone RGB color table writes and GPU power overrides are disabled to prevent firmware freezes while safe BIOS queries (backlight, GPU mode, max fan, adapter, throttling) remain active.

## EXIT STATUS

- `0` — BIOS query or write succeeded.
- `1` — BIOS WMI unavailable, Access Denied (run as Administrator), or unsupported command.
- `2` — Invalid flag value, out-of-range fan level, or blocked `HasMaxFanFreeze` call without `--force`.

## FILES

- `OmenMon.xml` — Supplies `<ColorPresets>`, `<FanLevelMax>`, `<GpuPowerSetInterval>`, and model capability database.

## SEE ALSO

`fan`, `batcare`, `prog`, `safety`, `exit-status`

<!-- man:topic=fan category=Commands aliases=-fan,cooling,rpm,fanmode,fanmax,fanoff,fanlevel,xfcd -->
# OMENMON-FAN(1) — Fan Speed Telemetry & Manual Cooling Control

## NAME

omenmon fan - display live cooling status and configure fan modes, manual speeds, or countdown timers

## SYNOPSIS

```text
omenmon fan [OPTIONS]
omenmon -Fan [OPTIONS]
```

## DESCRIPTION

Displays a live cooling summary combining BIOS WMI and Embedded Controller (EC) telemetry: platform preset, motherboard ID, active fan mode, manual override (`OMCC`), Max Fan state, manual countdown timer (`XFCD`), CPU/GPU RPM, hardware speed levels (in `0.1 krpm` steps), and temperatures.

Temperatures respect `<TemperatureUseFahrenheit>` in `OmenMon.xml`. When the discrete GPU is sleeping/parked (`GPTM == 0` unobserved), GPU temperature cleanly displays `N/A`.

Any control flags supplied are applied first, followed by the refreshed status readout. In the GUI **Dashboard**, manual speed overrides support both **Linked: CPU+GPU** and **Independent: CPU / GPU** sliders with live 60-second sparklines, `XFCD` countdown maintenance, and BIOS adapter/throttling badges. Releasing manual control cleanly clears `OMCC`/`XFCD` (and skips raw `0xFF` EC setpoint writes when `FanLevelUseEc` is enabled).

## OPTIONS

- `-m`, `--mode <mode>` — Set BIOS fan performance mode (`default`, `performance`, `cool`, `quiet`, `boot`, `eco`, `l0`..`l8`).
- `--max <bool>` — Engage or release 100% Max Fan override (`on`/`off`, `true`/`false`).
- `--force` — Bypass the `HasMaxFanFreeze` safety block when enabling `--max true` on affected boards.
- `--off`, `--fanoff <bool>` — Toggle the EC Fan-Off switch (`SFAN`, zero-RPM override).
- `--manual <bool>` — Toggle manual EC fan control register (`OMCC`).
- `--countdown <secs>` — Set EC manual-control countdown timer (`XFCD`, `0..=255` seconds). Firmware reverts to automatic fan curves when the timer expires.
- `-l`, `--level <cpu,gpu|single>` — Set manual fan speed level(s) in `0.1 krpm` units (e.g. `35,40` or `35` for both). Strictly clamped to board ceiling (`0..=55`, or `0..=54` on freeze boards).

## LEGACY SYNTAX

Supports `-Fan`, `-Force`, and standalone shorthand verbs `-FanMode <mode>`, `-FanMax <bool>`, `-FanOff <bool>`, and `-FanLevel <cpu,gpu>`.

## EXAMPLES

**Show current fan RPM, speed levels, and CPU/GPU temperatures:**

```powershell
omenmon fan
```

**Set Quiet mode for low-noise battery operation:**

```powershell
omenmon fan --mode quiet
```

**Set manual fan levels (CPU 3.5 kRPM, GPU 4.0 kRPM) with a 120-second safety countdown:**

```powershell
omenmon fan --manual on --countdown 120 --level 35,40
```

**Release manual override and restore automatic firmware curves:**

```powershell
omenmon fan --manual off --mode default
```

## SAFETY

> Never set `--off true` under sustained CPU/GPU load. On `HasMaxFanFreeze` boards, manual levels above `54` and `--max true` (without `--force`) are rejected to prevent EC lockups. Leaving `--countdown` non-zero acts as a hardware dead-man switch that returns fans to firmware control if scripts stop updating.

## EXIT STATUS

- `0` — Telemetry read and any requested updates succeeded.
- `1` — BIOS WMI write failure.
- `2` — EC write failure, invalid mode/level, out-of-bounds setpoint, or `HasMaxFanFreeze` block.

## FILES

- `OmenMon.xml` — Board register preset, `<FanLevelMax>`, `<FanLevelUseEc>`, `<TemperatureUseFahrenheit>`.
- `OmenMon-AutoCal.xml` — Overrides RPM tachometer registers when calibrated for the current board.

## SEE ALSO

`prog`, `bios`, `cal`, `ec`, `safety`

<!-- man:topic=ec category=Commands aliases=-ec,registers,pawnio,hex -->
# OMENMON-EC(1) — Embedded Controller (EC) Register Inspection

## NAME

omenmon ec - dump, read, or write HP Embedded Controller 256-byte register space via PawnIO

## SYNOPSIS

```text
omenmon ec [--word] [REG | REG=VAL ...]
omenmon -Ec [-Word] [REG | REG=VAL ...]
```

## DESCRIPTION

Provides direct, mutex-synchronized (`Global\Access_EC`) access to the 256-byte ACPI Embedded Controller register space (`0x00`..`0xFF`) through the signed PawnIO kernel driver.

Running `omenmon ec` with no positional arguments prints a formatted 16×16 hexadecimal dump of all 256 bytes (or a `dump` + `hex` array with `--json`).

Positional arguments may combine reads and writes in a single invocation, using hexadecimal (`0x57`), binary (`0b110`), decimal (`87`), or canonical HP register names (`CPUT`, `GPTM`, `RPM1`, `OMCC`, etc.). In the GUI, enabling `AdvancedMode` reveals the **EC Register Inspector** tab with a 1 Hz throttled 16×16 live hex map, **Pause Live Dump** / **Resume Live Dump** control, cell selection, and guarded byte writes.

## OPTIONS

- `-w`, `--word`, `-Word` — Treat reads and writes as 16-bit little-endian words spanning two consecutive registers (`reg` and `reg+1`, max base `0xFE`).
- Per-operand width suffixes override `--word`: append `(2)`, `:w`, or `:word` for 16-bit word access, or `:b` for 8-bit byte access (e.g. `RPM1(2)`, `0xB0:w`).

### Named EC Register Categories

- **Thermal Sensors**: `CPUT` (`0x57`), `RTMP` (`0x58`), `TMP1` (`0x59`), `GPTM` (`0xB7`), auxiliary `TNT2`–`TNT5` (`0x47`–`0x49`, `0x4B`).
- **Fan Tachometers**: `RPM1` (`0xB0`), `RPM2` (`0xB1`), `RPM3` (`0xB2`), `RPM4` (`0xB3`).
- **Fan Control & Modes**: `XSS1`/`XSS2` (`0x2C`/`0x2D`), `XGS1`/`XGS2` (`0x2E`/`0x2F`), `SRP1`/`SRP2` (`0x34`/`0x35`), `OMCC` (`0x62`), `XFCD` (`0x63`), `HPCM` (`0x95`), `SFAN` (`0xF4`), `FTHM` (`0xF9`).
- **Power / Platform Misc**: `IRSN` (`0x4A`), `XHID` (`0x5F`), `XBCH` (`0x96`), `QBHK` (`0xA0`), `QBBB` (`0xA2`), `CLOW` (`0xBA`), `CMAX` (`0xBB`), `FFFF` (`0xEC`).
- **DSDT SMBus Scratch Registers**: `SMPR` (`0x00`), `SMST` (`0x01`), `SMAD` (`0x02`), `SMCM` (`0x03`), `SMD0`–`SMDF` (`0x04`–`0x12`), `SME0`–`SMEE` (`0x13`–`0x22`).

## LEGACY SYNTAX

Matches C# `-Ec`: supports `REG(2)` word reads/writes, `0b...` binary literals, and named registers (e.g. `omenmon -Ec CPUT rpm1(2) OMCC=0b00000110`).

## EXAMPLES

**Dump the complete 256-byte EC memory map:**

```powershell
omenmon ec
```

**Read CPU temp, GPU temp, and 16-bit CPU fan RPM in one call:**

```powershell
omenmon ec CPUT GPTM RPM1(2)
```

**Read a single register in JSON format:**

```powershell
omenmon ec 0x57 --json
```

**Write manual control register OMCC (advanced/debugging only):**

```powershell
omenmon ec OMCC=0x06
```

## SAFETY

> Writing arbitrary EC registers can shut off fans, corrupt battery state, or trigger an immediate hardware reset. All addresses and values are strictly bounds-checked (`0x00..=0xFF` for bytes; `0x00..=0xFE` and `0x0000..=0xFFFF` for 16-bit words) before opening the EC driver. Prefer `omenmon fan` or `omenmon bios` for everyday control.

## EXIT STATUS

- `0` — All EC reads/writes succeeded.
- `2` — PawnIO missing, not Administrator, EC lock timeout, out-of-range register/value, or invalid syntax.

## FILES

- `OmenMon.xml` — EC timing parameters (`<EcFailLimit>`, `<EcMutexTimeout>`, `<EcRetryLimit>`, `<EcWaitLimit>`, `<EcWaitSpinCount>`, `<EcWaitYieldCount>`).

## SEE ALSO

`ecmon`, `cal`, `fan`, `probe`, `troubleshooting`

<!-- man:topic=ecmon category=Commands aliases=-ecmon,ec-mon,watch,monitor -->
# OMENMON-ECMON(1) — Live Embedded Controller Change Monitor

## NAME

omenmon ecmon - continuously monitor and highlight changing Embedded Controller registers

## SYNOPSIS

```text
omenmon ecmon [OPTIONS] [FILE]
omenmon -EcMon [INTERVAL_MS | FILE] [OPTIONS]
```

## DESCRIPTION

Polls all 256 EC bytes on a fixed interval and renders a live ANSI-refreshed 16×16 grid highlighting registers that changed since the previous sample in red. Ideal for reverse-engineering undocumented laptop models or verifying tachometer and sensor registers.

Pressing `Ctrl+C` cleanly exits the loop and flushes any requested changed-register history report (`#\Reg` format compatible with C# OmenMon analysis tools).

## OPTIONS

- `-i`, `--interval <ms>` — Polling interval in milliseconds (must be `> 0`; defaults to `<EcMonInterval>` in `OmenMon.xml`, typically `1000`).
- `-c`, `--count <n>` — Exit automatically after `n` snapshots.
- `-t`, `--timeout <secs>` — Exit automatically after `secs` seconds (must be `> 0`).
- `-s`, `--save <path>` — Save changed-register history table to `<path>` upon completion or `Ctrl+C`.
- `[FILE]` — Optional positional output report path (equivalent to `--save <FILE>`).

## LEGACY SYNTAX

- `omenmon -EcMon` — Monitor at `<EcMonInterval>` ms.
- `omenmon -EcMon 500` — Numeric single argument shorthand sets `--interval 500`.
- `omenmon -EcMon report.txt` — Non-numeric single argument saves the `#\Reg` report to `report.txt`.
- Supports `-Interval`, `-Count`, `-Timeout`, `-Save`.

## EXAMPLES

**Watch live EC register changes every 500 ms:**

```powershell
omenmon ecmon --interval 500
```

**Capture 30 seconds of EC deltas and write a change log:**

```powershell
omenmon ecmon --interval 1000 --timeout 30 --save ec_changes.txt
```

**Capture 5 samples as structured JSON for automated analysis:**

```powershell
omenmon ecmon --count 5 --interval 250 --json
```

## SAFETY

> `ecmon` is strictly read-only. Very short polling intervals (`< 200 ms`) increase ACPI EC bus traffic; keep `--interval` at `500–1000 ms` during normal diagnostics.

## EXIT STATUS

- `0` — Completed requested count/timeout or exited cleanly on `Ctrl+C`.
- `2` — Invalid interval/timeout (`0`) or EC unavailable / read error.
- `3` — Failed to write `--save` report file.

## FILES

- `OmenMon.xml` — `<EcMonInterval>` default polling cadence.

## SEE ALSO

`ec`, `cal`, `probe`, `diag`

<!-- man:topic=prog category=Commands aliases=-prog,program,curves,profile,xml -->
# OMENMON-PROG(1) — Custom Fan Curve Programs & XML Profiles

## NAME

omenmon prog - list, run, activate, import, or export custom temperature-to-fan-speed programs

## SYNOPSIS

```text
omenmon prog [list]
omenmon prog [--once] [activate] <NAME>
omenmon prog import <PATH>
omenmon prog export <NAME> <PATH>
omenmon -Prog [Name | import=<PATH> | export=<NAME>:<PATH>] [-Once]
```

## DESCRIPTION

Manages `<FanPrograms>` defined in `OmenMon.xml` (such as built-in `Power` and `Silent`, or user-created curves). Each program binds a BIOS performance mode, a GPU power level, and a step curve mapping temperature thresholds (°C) to CPU and GPU fan levels.

Running a program without `--once` starts a continuous control loop updating fan speeds every `<UpdateProgramInterval>` seconds until `Ctrl+C`. An RAII teardown guard guarantees firmware default fan control is restored on `Ctrl+C`, normal exit, or error so fans are never left stuck in manual mode.

Program names are matched case-insensitively with underscore-to-space substitution (`My_Custom_Curve` matches `My Custom Curve`).

## OPTIONS

- `list` (or no arguments) — Print all configured fan programs, AC/Battery roles, modes, and curve points.
- `<NAME>` / `activate <NAME>` / `run <NAME>` — Run the named program continuously (or apply one tick with `--once`).
- `--once`, `-Once` — Apply a single curve evaluation tick and exit immediately.
- `import <PATH>` — Import an `<OmenMonFanProfile>` XML file into `OmenMon.xml` (auto-deduplicates conflicting names).
- `export <NAME> <PATH>` — Export a configured program as a shareable `<OmenMonFanProfile>` XML file.

## LEGACY SYNTAX

- `omenmon -Prog` — List programs.
- `omenmon -Prog Power` — Run `Power` continuously until `Ctrl+C`.
- `omenmon -Prog import=C:\Profiles\Quiet.xml` — Import profile XML.
- `omenmon -Prog export=Power:C:\Profiles\Power.xml` — Export profile XML.

## EXAMPLES

**List all configured fan programs:**

```powershell
omenmon prog
```

**Run the Power fan curve continuously (Ctrl+C restores automatic fans):**

```powershell
omenmon prog Power
```

**Apply one immediate curve update for Silent (useful in scripts):**

```powershell
omenmon prog Silent --once
```

**Export and import shareable XML fan profiles:**

```powershell
omenmon prog export Power .\PowerProfile.xml
omenmon prog import .\QuietProfile.xml
```

## SAFETY

> Every curve setpoint is clamped to the board's freeze-safe writable ceiling (`54` on `HasMaxFanFreeze` boards, `55` otherwise). Pressing `Ctrl+C` restores the previous BIOS fan mode, releases manual fan levels (`0xFF, 0xFF`), and clears manual override (`OMCC`).

## EXIT STATUS

- `0` — Listing, run, activation, import, or export succeeded.
- `1` — Neither BIOS nor EC available, or BIOS write error.
- `2` — EC write error or invalid CLI syntax.
- `3` — Program not found, empty curve, or XML read/write failure.

## FILES

- `OmenMon.xml` — Stores `<FanPrograms>`, `<FanProgramDefault>`, `<FanProgramDefaultAlt>`, `<FanProgramSharedTemperature>`, `<UpdateProgramInterval>`.

## SEE ALSO

`fan`, `run`, `cal`, `safety`, `files`

<!-- man:topic=probe category=Commands aliases=-probe,contribute,hw,hardware -->
# OMENMON-PROBE(1) — Read-Only Hardware Probe Report

## NAME

omenmon probe - run a strictly read-only hardware probe and generate a Markdown or JSON report

## SYNOPSIS

```text
omenmon probe [OPTIONS]
omenmon -Probe [-WithSerial] [-EcDiff] [-DiffMs <MS>] [-Save [PATH]]
```

## DESCRIPTION

Collects a safe, read-only inventory of your laptop's SMBIOS/WMI baseboard metadata, BIOS WMI feature flags, thermal sensors, fan tachometers, active model preset, AutoCal sidecar state, and 256-byte EC snapshot.

Designed for sharing new or unrecognized HP Omen/Victus models on GitHub so they can be added to `OmenMon.xml`. Baseboard serial numbers are redacted to `[REDACTED]` by default.

## OPTIONS

- `--with-serial`, `-WithSerial` — Include the unredacted baseboard serial number (off by default).
- `--ec-diff`, `-EcDiff` — Capture two EC snapshots separated by `--diff-ms` and include a changed-register delta table.
- `--diff-ms <ms>`, `-DiffMs <ms>` — Delay between the two `--ec-diff` snapshots (default: `5000` ms).
- `--save [path]`, `-Save [path]` — Write the Markdown (or JSON with `--json`) report to disk. If passed without a filename, defaults to `OmenMon-Probe-YYYYMMDD.md`.

## LEGACY SYNTAX

Accepts `-Probe`, `-WithSerial`, `-EcDiff`, `-DiffMs`, `-Save`.

## EXAMPLES

**Print a serial-redacted Markdown hardware probe to stdout:**

```powershell
omenmon probe
```

**Save a hardware probe with a 5-second EC delta table for GitHub submission:**

```powershell
omenmon probe --ec-diff --save
```

**Export structured JSON hardware probe to a specific file:**

```powershell
omenmon probe --json --save .\my-board-probe.json
```

## SAFETY

> `probe` performs zero hardware writes and redacts baseboard serial numbers to `[REDACTED]` unless `--with-serial` is explicitly passed.

## EXIT STATUS

- `0` — Probe report generated (missing WMI/BIOS/EC layers are noted inside the report rather than crashing).
- `3` — Failed to serialize or write `--save` file.

## FILES

- `OmenMon-Probe-YYYYMMDD.md` — Default filename when `--save` is passed with no path.

## SEE ALSO

`diag`, `cal`, `ecmon`, `troubleshooting`

<!-- man:topic=diag category=Commands aliases=-diag,diagnostics,bug,bundle -->
# OMENMON-DIAG(1) — Full Diagnostic Issue Bundle

## NAME

omenmon diag - generate a comprehensive troubleshooting bundle for bug reports

## SYNOPSIS

```text
omenmon diag [OPTIONS]
omenmon -Diag [-WithSerial] [-EcDiff] [-DiffMs <MS>] [-Save [PATH]]
```

## DESCRIPTION

Produces a complete, serial-redacted Markdown or JSON diagnostic bundle combining host environment details (OS build, elevation state, PawnIO driver installation, Windows Color System / Task Scheduler status, recent `OmenMon-crash-*.log` excerpts, active `OmenMon.xml` guards/settings, and EC I/O trace ring buffer) together with the full `probe` hardware report.

Attach the saved `.md` bundle when opening an issue on GitHub.

## OPTIONS

- `--with-serial`, `-WithSerial` — Include unredacted baseboard serial number and full user paths (redacted by default).
- `--ec-diff`, `-EcDiff` — Capture two EC snapshots separated by `--diff-ms` and include the register delta table.
- `--diff-ms <ms>`, `-DiffMs <ms>` — Delay between EC diff snapshots (default: `5000` ms).
- `--save [path]`, `-Save [path]` — Save bundle to disk (defaults to `OmenMon-Diag-YYYYMMDD-HHMMSS.md` when omitted).

## LEGACY SYNTAX

Accepts `-Diag`, `-WithSerial`, `-EcDiff`, `-DiffMs`, `-Save`.

## EXAMPLES

**Save a timestamped diagnostic bundle for a bug report:**

```powershell
omenmon diag --save
```

**Generate a JSON diagnostic report including a 3-second EC delta:**

```powershell
omenmon diag --ec-diff --diff-ms 3000 --json
```

## SAFETY

> Read-only. Serial numbers are replaced with `[REDACTED]` and local user-profile path prefixes are stripped unless `--with-serial` is explicitly passed.

## EXIT STATUS

- `0` — Diagnostic bundle built cleanly.
- `3` — Failed to write `--save` output file.

## FILES

- `OmenMon-Diag-YYYYMMDD-HHMMSS.md` — Default diagnostic output filename.
- `OmenMon-crash-*.log` — Summarized in the bundle if recent crash logs exist.

## SEE ALSO

`probe`, `cal`, `troubleshooting`, `files`

<!-- man:topic=cal category=Commands aliases=-cal,autocal,calibrate,calibration -->
# OMENMON-CAL(1) — Freeze-Safe EC Tachometer Auto-Calibration

## NAME

omenmon cal - sweep fans through controlled speeds to auto-detect EC RPM tachometer registers

## SYNOPSIS

```text
omenmon cal [OPTIONS]
omenmon -Cal [-Save [PATH]] [-NoSave] [-SettleMs <MS>]
```

## DESCRIPTION

Runs a 4-step freeze-safe EC differential fan sweep (`0%`, `30%`, `70%`, `100%` — automatically capped at `95%` / Level `54` on all 23 `HasMaxFanFreeze` boards) followed by return-to-idle verification.

By correlating EC byte changes across speed steps, OmenMon discovers which EC registers and encoding (`LittleEndian16`, `DirectMultiplier8`, `PeriodEncoded8`) report true CPU and GPU RPM on your motherboard, rejects BIOS-level mirror collisions, and saves verified overrides to `OmenMon-AutoCal.xml`.

Progress updates stream to stderr so stdout remains clean for the final Markdown or JSON report.

## OPTIONS

- `--save [path]`, `-Save [path]` — Persist `OmenMon-AutoCal.xml` to a custom path instead of the default location next to the executable.
- `--no-save`, `-NoSave` — Run the sweep and print the report without writing `OmenMon-AutoCal.xml`.
- `--settle-ms <ms>`, `-SettleMs <ms>` — Override per-step fan spin-up settle duration in milliseconds (default: `12000` ms).

## LEGACY SYNTAX

Accepts `-Cal`, `-Save`, `-NoSave`, `-SettleMs`.

## EXAMPLES

**Run the standard auto-calibration sweep and save OmenMon-AutoCal.xml:**

```powershell
omenmon cal
```

**Dry-run calibration without saving, printing JSON output:**

```powershell
omenmon cal --no-save --json
```

**Save calibration results to a custom file path:**

```powershell
omenmon cal --save .\OmenMon-AutoCal.xml
```

## SAFETY

> Fans will spin loudly for ~45–60 seconds during calibration. An RAII `FanStateGuard` restores prior fan mode, fan levels, manual register (`OMCC`), and rate registers (`XSS1`/`XSS2`) on completion, error, or `Ctrl+C`. On `HasMaxFanFreeze` boards, the 100% step is automatically capped below the freeze trigger (`95%` / Level `54`).

## EXIT STATUS

- `0` — Calibration sweep finished (check `persist_status` in output for whether plausible candidates were saved).
- `1` — BIOS WMI unavailable.
- `2` — EC unavailable (requires PawnIO + Administrator) or sweep cancelled via `Ctrl+C`.

## FILES

- `OmenMon-AutoCal.xml` — Saved per-board RPM register override sidecar.

## SEE ALSO

`probe`, `diag`, `fan`, `safety`, `files`

<!-- man:topic=batcare category=Commands aliases=-batcare,battery,charge-limit,abe -->
# OMENMON-BATCARE(1) — HP Battery Care & Adaptive Battery Extender

## NAME

omenmon batcare - query or configure HP BIOS battery charge limits (50%, 80%, 100%)

## SYNOPSIS

```text
omenmon batcare [50%|80%|100%|on|off] [OPTIONS]
omenmon -BatCare [50%|80%|100%|on|off] [-Password <PW>] [-Legacy] [-List]
```

## DESCRIPTION

Reads or modifies HP's firmware charge-limit setting via `root\HP\InstrumentedBIOS` (`HP_BIOSSetting` / `HP_BIOSSettingInterface`), automatically supporting both HP BIOS schemas:

- **Battery Care Function** — Supports `50%` (storage), `80%` (daily longevity), and `100%` (full charge).
- **Adaptive Battery Extender (ABE)** — Exposed on newer OMEN/Victus firmwares; maps `80%`/`on` to `Enable` (~80% adaptive cap) and `100%`/`off` to `Disable` (100%). `50%` is unavailable on ABE-only boards.

Omit the positional limit argument to query the current charge limit and list detected battery BIOS settings. Some models require a reboot for a new limit to activate.

## OPTIONS

- `[LIMIT]` — Target charge ceiling: `50%`, `80%`, `100%`, `on` (`80%`), or `off` (`100%`). Omit to query.
- `-p`, `--password <pw>`, `-Password <pw>` — Optional HP BIOS Setup password when BIOS write protection is configured.
- `--password-stdin` — Read the BIOS Setup password securely from stdin (recommended in scripts to avoid shell history/process-list exposure).
- `--legacy`, `-Legacy` — Use legacy `hpqBIntM` BIOS command `0x24` instead of `HP_BIOSSettingInterface` (supports `80%`/`on` and `100%`/`off` only; rejects `50%`).
- `--list`, `-List` — Display the full table of battery-related `HP_BIOSSetting` entries.

## LEGACY SYNTAX

Accepts `-BatCare`, `-Password`, `-Legacy`, `-List`.

## EXAMPLES

**Check current Battery Care / ABE charge limit and list BIOS battery settings:**

```powershell
omenmon batcare --list
```

**Limit charging to 80% for battery longevity:**

```powershell
omenmon batcare 80%
```

**Temporarily restore full 100% charging before travel:**

```powershell
omenmon batcare 100%
```

**Set 80% limit on a password-protected BIOS using stdin:**

```powershell
"MyBiosPassword" | omenmon batcare 80% --password-stdin
```

## SAFETY

> Changing BIOS battery settings requires Administrator privileges. Avoid passing BIOS passwords directly on the command line on shared systems; prefer `--password-stdin` or the masked password box in the GUI `Power & GPU` tab.

## EXIT STATUS

- `0` — Query or BIOS update succeeded.
- `1` — `root\HP\InstrumentedBIOS` unavailable, unsupported setting, or Access Denied (wrong/missing BIOS password or not Administrator).
- `2` — Invalid limit string or `50%` requested under `--legacy` / ABE-only firmware.

## FILES

- `root\HP\InstrumentedBIOS` — Windows WMI namespace storing `HP_BIOSSetting` firmware values.

## SEE ALSO

`bios`, `safety`, `troubleshooting`

<!-- man:topic=task category=Commands aliases=-task,tasks,scheduler,startup,autostart -->
# OMENMON-TASK(1) — Windows Scheduled Tasks & WMI Subscriptions

## NAME

omenmon task - query, register, or remove elevated OmenMon Windows Scheduled Tasks

## SYNOPSIS

```text
omenmon task [list]
omenmon task add|remove <Gui|Key|Mux> [...]
omenmon -Task [<Gui|Key|Mux>[=<bool>] ...]
```

## DESCRIPTION

Manages three elevated (`HighestAvailable`) Windows Task Scheduler entries and associated permanent WMI event subscriptions so OmenMon starts cleanly at logon without UAC prompts and responds to hardware events in the background:

- **Gui** — Registers an elevated UTF-16LE Task Scheduler v1.2 logon task launching sibling `omenmon-gui.exe --minimize` directly when present (preventing console window flashes, falling back to `-Run Gui`).
- **Key** — Registers a permanent WMI event subscription for the dedicated physical OMEN keyboard key (`-Run Key`).
- **Mux** — Registers a permanent WMI event subscription for NVIDIA Advanced Optimus `InternalMuxState` changes (`-Run Mux`).

## OPTIONS

- `list` (or no arguments) — Show existence and enabled status of `Gui`, `Key`, and `Mux`.
- `add` / `enable <Gui|Key|Mux>...` — Register and enable one or more tasks.
- `remove` / `delete` / `disable <Gui|Key|Mux>...` — Unregister and clean up one or more tasks and their WMI subscriptions.

## LEGACY SYNTAX

- `omenmon -Task` — List all 3 tasks.
- `omenmon -Task Gui=true Key=true Mux=false` — Enable/disable tasks via `Kind=bool` assignments.
- `omenmon -Task Gui Key` — Query only specified tasks.

## EXAMPLES

**Check which OmenMon startup/event tasks are installed:**

```powershell
omenmon task list
```

**Enable automatic sign-in startup and OMEN Key listener:**

```powershell
omenmon task add Gui Key
```

**Remove all OmenMon scheduled tasks cleanly:**

```powershell
omenmon task remove Gui Key Mux
```

## SAFETY

> Requires Administrator privileges. If registering a task's WMI subscription fails, OmenMon rolls back the partial task entry automatically.

## EXIT STATUS

- `0` — Task query or registration change succeeded.
- `4` — Unknown task name, invalid boolean, Access Denied, or Task Scheduler / WMI error.

## FILES

- Windows Task Scheduler library (`OmenMon` task entries) and WMI `root\subscription` permanent event consumers.

## SEE ALSO

`run`, `gui`, `exit-status`, `troubleshooting`

<!-- man:topic=run category=Commands aliases=-run,key,omenkey,mux -->
# OMENMON-RUN(1) — Headless Scheduled Task Runner

## NAME

omenmon run - execute a headless OmenMon automation task (`Gui`, `Key`, `Mux`, or `Prog`)

## SYNOPSIS

```text
omenmon run <Gui|Key|Mux|Prog> [ARGS...]
omenmon -Run <Gui|Key|Mux|Prog> [ARGS...]
```

## DESCRIPTION

Entry point invoked by Windows Scheduled Tasks and WMI event consumers (and usable directly from scripts or hotkeys):

- **Gui** — Launches sibling `omenmon-gui.exe --minimize` (or minimizes an already-running GUI via IPC).
- **Key** — Runs the OMEN Key action strictly in `OmenMon.xml` priority order:
  1. `KeyToggleColorPreset` (delegates to running GUI via IPC, or cycles BIOS presets directly)
  2. `KeyToggleFanProgram` (delegates to running GUI via IPC, or activates default program)
  3. `KeyCustomAction` (spawns configured executable with quote-preserved arguments)
  4. Default fallback: toggles GUI window visibility.
- **Mux** — Reads NVIDIA Advanced Optimus `InternalMuxState`, applies `PresetRefreshRateHigh` (Discrete) or `PresetRefreshRateLow` (Optimus), and on Discrete mode runs the once-per-boot display fix (Windows Color System ICC reload, Explorer shell refresh, and `NVDisplay.ContainerLocalSystem` restart) guarded by a volatile boot lock.
- **Prog `[NAME]`** — Applies one immediate tick of `[NAME]` (or `<FanProgramDefault>` if omitted).

## OPTIONS

- `<TASK>` — Required task name: `Gui`, `Key`, `Mux`, or `Prog`.
- `[ARGS...]` — Optional program name when `<TASK>` is `Prog`.

## LEGACY SYNTAX

Matches C# `-Run Gui`, `-Run Key`, `-Run Mux`, and `-Run Prog [ProgramName]`.

## EXAMPLES

**Trigger the configured OMEN Key action manually:**

```powershell
omenmon run Key
```

**Apply the NVIDIA Advanced Optimus display color/refresh fix:**

```powershell
omenmon run Mux
```

**Apply the default fan program once from a script:**

```powershell
omenmon run Prog
```

## SAFETY

> `run Mux` uses a reboot-scoped lock so the Explorer/NVDisplay restart runs at most once per boot. Configure custom OMEN Key executables carefully because scheduled tasks run elevated.

## EXIT STATUS

- `0` — Task completed successfully.
- `1` — BIOS WMI error (when `Key` or `Prog` falls back to direct BIOS writes).
- `3` — Missing fan program or invalid color preset configuration.
- `4` — Unknown task name, missing GUI binary, or OS service/IPC failure.

## FILES

- `OmenMon.xml` — OMEN Key priority flags, `KeyCustomAction`, `FanProgramDefault`, and refresh-rate presets.
- `HKCU\Software\OmenMon\BootLocks` — Volatile registry lock cleared automatically on reboot (`OmenMon-Mux`).

## SEE ALSO

`task`, `gui`, `prog`, `files`

<!-- man:topic=gui category=Commands aliases=-gui,ui,tray,ipc -->
# OMENMON-GUI(1) — Graphical Interface & Named-Pipe IPC Control

## NAME

omenmon gui - launch or remotely control the running OmenMon desktop GUI over local IPC

## SYNOPSIS

```text
omenmon gui [OPTIONS | IPC_COMMAND]
omenmon -Gui [show|hide|minimize|toggle|quit|fanmode=<M>|fanmax=<0|1>]
```

## DESCRIPTION

Sends a command to an already-running `omenmon-gui.exe` instance over the local Win32 duplex named pipe `\\.\pipe\OmenMon_GUI_IPC` (retrying briefly if the pipe is busy). If the GUI is not running and the command is not `hide` or `quit`, OmenMon locates and launches sibling `omenmon-gui.exe` detached.

### GUI Views & Controls (`omenmon-gui.exe`)

- **Slint 1.18 Software Renderer & Tray**: Renders purely on CPU (`renderer-software` + `backend-winit`) with zero OpenGL/Direct3D context so opening the GUI never wakes a sleeping discrete GPU. Hiding to tray destroys the native window (`SLINT_DESTROY_WINDOW_ON_HIDE=1`), trims standby RAM (`EmptyWorkingSet`), and restores window position on show. The system tray includes a capability-aware **Battery Care** submenu (`80%`, `50%`, `100% / Off`), `CheckMenuItem` active Color Presets, `Settings -> Disconnect from Internet (Offline Mode)`, `Check for Updates...` (updating dynamically to `Update Available (<tag>)...` or `Check for Updates (Offline)`), and native reboot-required balloons on GPU MUX changes.
- **Dashboard**: Live `IoMon` telemetry readouts with 60-second 1-Hz sparklines and dynamic fan RPM progress headroom, active cooling summary strip with `XFCD` countdown (`Countdown: <N>s`), BIOS `Adapter` status pill, and `THROTTLING` danger badge, 1-click cooling modes/programs, and **Linked (`CPU+GPU`) / Independent (`CPU / GPU`)** manual fan sliders clamped to the board's safe writable ceiling (`54` or `55`).
- **Power & GPU**: Clickable `Detected:` display refresh-rate quick-pick chips alongside AC/Battery refresh presets, CPU PL1/PL4 sliders, capability-gated Memory XMP, GPU MUX/power controls (with reboot-required notification), and Battery Care / Adaptive Battery Extender.
- **Lighting**: 6-row vector 4-zone keyboard grid (`WASD | Left | Mid | Right` mapped to HP canonical zones `3/2/1/0`), per-zone RGB sliders and presets with two-step `Confirm Delete` / `Cancel` protection, plus a collapsed-by-default **Experimental Firmware Effects (`AnimTable 0x07`)** card gated behind `AdvancedMode` with a firmware readback warning (most HP 4-zone firmwares ignore `AnimTable 0x07`).
- **EC Inspector (`AdvancedMode`)**: 1 Hz throttled live 16×16 EC hex map with **Pause Live Dump** / **Resume Live Dump**, selected-cell highlighting, guarded raw byte read/write, and 24-row recent EC trace log.
- **Settings & Paths**: Live **UI Update Interval** (`<UpdateMonitorIntervalMs>`, `100–5000 ms`, default `250 ms`), **Advanced Mode** (`<AdvancedMode>`), decoupled switch saves (toggling switches persists immediately without overwriting in-progress numeric edits, while numeric inputs validate explicitly on Apply/Save), `°F`-aware Thermal Panic & Fan Curve inputs, absolute app-directory default export/diagnostic paths (`OmenMonFanProfile.xml`, `OmenMon-Diag.md`), and `Reset to Safe Defaults`.
- **Updates & Internet Access & Update Modal**: Strictly opt-in GitHub Releases updater (`<AutoUpdateEnabled>false</AutoUpdateEnabled>` by default — zero silent network calls on fresh install) with configurable cadence (`Every Startup` / `Daily (24h)` / `Weekly (7d)`), optional **Include Pre-Releases (RC / Beta)**, **Check for Updates Now**, and a hard **Disconnect from Internet (Offline Mode)** privacy kill-switch (`<NetworkOfflineMode>`) in both Settings and the System Tray (`Settings -> Disconnect from Internet (Offline Mode)`) that blocks all outbound WinHTTP calls before `WinHttpOpen` is ever called. When an update is found, the **Update Available & SHA-256 Installer** modal displays release notes, **Skip This Version**, and **Download & Install** — fetching over native Windows WinHTTP (OS Schannel TLS 1.2/1.3, strict GitHub HTTPS host/redirect allowlist, zero identifying headers), verifying binaries in constant time against `SHA256SUMS.txt` via Windows CNG (`BCrypt`), and performing a pure-Win32 `MoveFileExW` atomic swap (zero `.bat`/PowerShell scripts) that preserves `OmenMon.xml`, `OmenMon-AutoCal.xml`, and custom fan profiles.

## OPTIONS

- `--show`, `-Show` — Bring the GUI window to the foreground (default when no flags given).
- `--hide`, `-Hide` — Hide the GUI window to the system tray (no-op if not running).
- `--toggle`, `-Toggle` — Toggle GUI visibility between visible and tray-hidden.
- `--minimize`, `-Minimize` — Launch minimized to tray, or hide a running GUI window.
- `--quit`, `-Quit` — Ask the running GUI to restore fans and exit cleanly (no-op if not running).
- `--fanmode <mode>` — Send `fanmode=<mode>` to the running GUI's hardware actor.
- `--fanmax <bool>` — Send `fanmax=<0|1>` to the running GUI's hardware actor.
- `[IPC_COMMAND]` — Positional command (`show`, `hide`, `minimize`, `toggle`, `quit`, `fanmode=<mode>`, `fanmax=<0|1>`).

## LEGACY SYNTAX

Supports `-Gui`, `-Show`, `-Hide`, `-Toggle`, `-Minimize`, `-Quit`, and positional commands. Direct binary flags on `omenmon-gui.exe` include `--minimize` (`-m`, `--hide`) and `--toggle` (`-t`).

## EXAMPLES

**Start OmenMon GUI hidden in the system tray:**

```powershell
omenmon gui --minimize
```

**Toggle the GUI window from a shortcut or Stream Deck:**

```powershell
omenmon gui --toggle
```

**Tell the running GUI to switch to Quiet mode:**

```powershell
omenmon gui --fanmode quiet
```

**Shut down the running GUI cleanly:**

```powershell
omenmon gui --quit
```

## SAFETY

> The GUI IPC pipe (`\\.\pipe\OmenMon_GUI_IPC`) enforces an explicit Win32 SDDL DACL (`SDDL_ADMIN_ONLY_PIPE`: Administrators & SYSTEM only when elevated), rejects remote network clients (`PIPE_REJECT_REMOTE_CLIENTS`), and uses `SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS` on the CLI client. Sending `--quit` triggers graceful fan-program teardown and manual fan release before exiting.

## EXIT STATUS

- `0` — IPC command acknowledged (`OK`), GUI launched, or clean no-op for `hide`/`quit` when not running.
- `2` — Invalid positional IPC command.
- `4` — `omenmon-gui.exe` not found, pipe remained busy, or unexpected IPC reply.

## FILES

- `\\.\pipe\OmenMon_GUI_IPC` — Local duplex command pipe owned by `omenmon-gui.exe`.
- `Global\OmenMonGui` — Single-instance Win32 mutex preventing duplicate GUI windows.

## SEE ALSO

`run`, `task`, `files`, `overview`

<!-- man:topic=man category=Commands aliases=-man,manual,docs,help-page -->
# OMENMON-MAN(1) — Embedded Manual & Reference Viewer

## NAME

omenmon man - read OmenMon's embedded Linux `man`-style documentation in the terminal

## SYNOPSIS

```text
omenmon man [TOPIC]
omenmon man --list
omenmon man --search <QUERY>
omenmon man --all
omenmon -Man [TOPIC]
```

## DESCRIPTION

Displays the canonical `docs/MANUAL.md` documentation embedded directly inside the OmenMon executable — the exact same source rendered in the GUI's **Help & Manual** tab. Runs instantly with zero hardware, WMI, PawnIO, or Administrator requirements.

Omit `TOPIC` to view the `overview` page and topic index, pass any command or reference topic name (or alias such as `battery`, `freeze`, `errors`, `pipes`), or search across all 18 pages.

## OPTIONS

- `[TOPIC]` — Topic ID or alias to display (e.g. `fan`, `bios`, `safety`, `exit-status`, `troubleshooting`).
- `--list`, `-List` — Print a categorized index table of all 18 manual topics and summaries.
- `--search <query>`, `-Search <query>` — Case-insensitive search across titles, options, descriptions, and examples.
- `--all`, `-All` — Output the entire embedded `docs/MANUAL.md` document.
- `--json`, `-j` — Emit structured JSON (`topic`, `title`, `section`, `category`, `summary`, `synopsis`, `examples`, `markdown`, or arrays for `--list`/`--search`).

## LEGACY SYNTAX

Accepts `-Man [topic]`, `-List`, `-Search <query>`, `-All`.

## EXAMPLES

**List all manual topics:**

```powershell
omenmon man --list
```

**Read the fan control manual page:**

```powershell
omenmon man fan
```

**Search the manual for every mention of freeze protection:**

```powershell
omenmon man --search freeze
```

**Export the Battery Care page as structured JSON:**

```powershell
omenmon man batcare --json
```

## SAFETY

> Purely offline and read-only. Touches zero hardware, registry, or filesystem resources.

## EXIT STATUS

- `0` — Manual page, topic list, or search results printed.
- `2` — Requested topic not found (stderr prints closest matching topic suggestions).

## FILES

- `docs/MANUAL.md` — Canonical source file embedded into both `omenmon.exe` and `omenmon-gui.exe` at build time.

## SEE ALSO

`overview`, `safety`, `exit-status`, `files`, `troubleshooting`

<!-- man:topic=safety category=Reference aliases=guards,freeze,panic,transcend,ceiling -->
# OMENMON-SAFETY(7) — Firmware Safety Guards & Board Protections

## NAME

safety - hardware protection rules, firmware freeze ceilings, and runtime safety guards

## SYNOPSIS

```text
omenmon fan --level <0..=54|55>
omenmon bios --fanmax true [--force]
omenmon cal
```

## DESCRIPTION

HP Omen and Victus firmware revisions contain board-specific quirks that can freeze the Embedded Controller, falsely trigger Windows hibernation, or sleep unexpectedly. OmenMon enables protective guardrails automatically.

### 1. HasMaxFanFreeze (23 Protected Boards)

On 23 known HP motherboard IDs (`8C30`, `8D07`, `8BAD`, `8E35`, `8C77`, `88F4`, `8748`, `8A50`, `8A4F`, `8C9C`, `8BAB`, `8BD4`, `8D3F`, `8600`, `8BC2`, `8E41`, `8D24`, `8902`, `88FD`, `878A`, `8A3D`, `8C3F`, `8E5C`), calling BIOS `SetMaxFan(true)` or writing fan level `55` can lock the EC fan controller until a hard power-off reboot.

- **Writable ceiling**: Automatically capped to **Level 54** (5.4 kRPM) instead of standard **Level 55** (5.5 kRPM).
- **GUI**: Prompts a confirmation modal and engages freeze-safe Level 54 (and properly releases manual control when toggled off).
- **CLI**: Refuses `fan --max true` / `bios --fanmax true` unless `--force` is passed.
- **Auto-Calibration**: Caps the top sweep step at `95%` (Level 54) rather than `100%`.

### 2. Omen Transcend 14 (`8E41`) Safe BIOS Startup

On board `8E41`, OmenMon gates 4-zone BIOS RGB color table calls, GPU power overrides, and known SMM-freeze BIOS queries (`GetFanTable`, `SetFanTable`, overclock/undervolt probes) to prevent firmware hangs while still safely reading keyboard backlight, GPU mode, Max Fan state, system data, AC adapter status, throttling flags, and memory overclock capability.

### 3. Runtime Power & Thermal Guards (`OmenMon.xml`)

- **Battery Glitch Protection** (`BatteryGlitchGuard`, default ON): Suppresses false Windows critical-battery hibernation via `ES_SYSTEM_REQUIRED` when battery percentage drops abruptly (default `>= 30%`) while plugged into AC.
- **Power Adapter Debounce** (`AcFlickerGuard`, default ON): Debounces rapid AC/battery flicker transitions (default `10000 ms` hold + multi-sample verification) before switching fan programs.
- **Battery-Safe BIOS Keep-Alive** (`BiosHeartbeatPauseOnBattery`, default ON): Pauses periodic BIOS fan keep-alive pings on battery power to avoid HP forced-hibernation quirks.
- **Keep Awake When Screen Turns Off** (`DisplayOffKeepAwake`, default ON): Prevents Modern Standby (`S0ix`) sleep when using OmenMon's "Turn Display Off" command.
- **Overheat Emergency Cooling** (`ThermalPanicEnabled`, default OFF): Forces maximum safe cooling + alert if active sensors reach `ThermalPanicTemperature` (default `90 °C`), releasing after dropping by `ThermalPanicHysteresis` (default `5 °C`). Enable only after confirming your active temperature sensors read realistically.
- **Post-Resume EC Grace Window (15 s)**: Defers non-critical EC writes right after sleep/hibernation resume while EC firmware re-initializes.
- **Disabled Phantom Sensors (`TNT2`–`TNT5`)**: Auxiliary sensors `TNT2`–`TNT5` are disabled (`Use=false`) by default because many boards expose floating/phantom readings (`85–99 °C`) on those offsets.

## EXAMPLES

**Check whether your board is protected and view active guards:**

```powershell
omenmon probe
```

**Safely set high cooling on a HasMaxFanFreeze board without risking an EC lockup:**

```powershell
omenmon fan --level 54,54
```

## SAFETY

> Never delete or ignore `HasMaxFanFreeze` warnings without testing on your exact BIOS version first. Always leave `BatteryGlitchGuard`, `AcFlickerGuard`, and `BiosHeartbeatPauseOnBattery` enabled unless debugging a specific firmware issue.

## EXIT STATUS

- `0` — Operation completed within board safety bounds.
- `2` — Safety guard blocked an unsafe setpoint or `HasMaxFanFreeze` call.

## FILES

- `OmenMon.xml` — Stores all runtime safety guard flags and thresholds.

## SEE ALSO

`fan`, `bios`, `cal`, `files`, `troubleshooting`

<!-- man:topic=exit-status category=Reference aliases=exit,codes,errors,return -->
# OMENMON-EXIT-STATUS(7) — Process Exit Codes & Error Categories

## NAME

exit-status - exit status codes returned by `omenmon.exe` for scripting and automation

## SYNOPSIS

```text
$LASTEXITCODE   # PowerShell exit status after invoking omenmon
%ERRORLEVEL%    # CMD.EXE exit status after invoking omenmon
```

## DESCRIPTION

`omenmon.exe` preserves exact C# OmenMon v1.6.2 numeric exit codes (`0` through `4`) so existing Windows scripts, Task Scheduler jobs, and CI harnesses continue working seamlessly.

| Exit Code | Category | Typical Causes |
| :---: | :--- | :--- |
| `0` | **Success** | Command completed normally, `--help`/`--version` printed, or clean `Ctrl+C` exit in `ecmon`/`prog`. |
| `1` | **BIOS / WMI Error** | `root\wmi` (`hpqBIntM`) or `root\HP\InstrumentedBIOS` unavailable, Access Denied (not elevated), wrong BIOS password, or unsupported BIOS method. |
| `2` | **EC / Usage Error** | PawnIO driver missing or Access Denied, EC mutex timeout, invalid flag/register/fan-level bounds, unknown `man` topic, `HasMaxFanFreeze` block, or cancelled `cal` sweep. |
| `3` | **Config / I/O Error** | Missing fan program, malformed `OmenMon.xml` or profile XML, JSON serialization failure, or inability to read/write a `--save` file. |
| `4` | **Task / IPC Error** | Unknown `task`/`run` target, Task Scheduler permission error, missing `omenmon-gui.exe`, or GUI named-pipe IPC failure. |

## EXAMPLES

**Check exit status in PowerShell after setting a fan mode:**

```powershell
omenmon fan --mode performance
if ($LASTEXITCODE -ne 0) { Write-Error "OmenMon failed with exit code $LASTEXITCODE" }
```

**Capture JSON output cleanly without mixing error text (errors go to stderr):**

```powershell
$status = omenmon fan --json | ConvertFrom-Json
$status.fans.cpu.rpm
```

## EXIT STATUS

- `0` — OK (`EXIT_OK`).
- `1` — BIOS/WMI (`EXIT_ERROR_BIOS`).
- `2` — EC/Usage (`EXIT_ERROR_EC`).
- `3` — Config/IO (`EXIT_ERROR_CONFIG`).
- `4` — Task/IPC (`EXIT_ERROR_TASK`).

## FILES

- `OmenMon-crash-YYYYMMDD-HHMMSS.log` — Written automatically if an unexpected GUI panic occurs.

## SEE ALSO

`overview`, `troubleshooting`, `diag`

<!-- man:topic=files category=Reference aliases=config,xml,pipes,logs,sidecar -->
# OMENMON-FILES(5) — Configuration Files, Sidecars, Logs & Named Pipes

## NAME

files - configuration XML files, calibration sidecars, crash logs, mutexes, and IPC pipes

## SYNOPSIS

```text
<OmenMonDir>\OmenMon.xml
<OmenMonDir>\OmenMon-AutoCal.xml
\\.\pipe\OmenMon_GUI_IPC
\\.\pipe\OmenMon_FanData
```

## DESCRIPTION

OmenMon is portable by default and keeps its XML configuration and sidecar files alongside the executable, using atomic temporary-file writes (`write -> sync -> rename`) to prevent corruption on power loss.

### Files & Registry Paths

- **`OmenMon.xml`** — Main configuration file storing runtime safety guards, `<FanPrograms>`, `<ColorPresets>`, `<Temperature>` sensors (`Use` toggles), OMEN Key actions, live polling cadence (`<UpdateMonitorIntervalMs>`, `100–5000 ms`, default `250 ms`), `<AdvancedMode>`, opt-in auto-updater & offline kill-switch settings (`<NetworkOfflineMode>` default `false`, `<AutoUpdateEnabled>` default `false`, `<AutoUpdateIntervalHours>` default `24` [`0`=startup / `24`=daily / `168`=weekly, max `720`], `<AutoUpdateIncludePrerelease>` default `false`, `<AutoUpdateSkippedTag>`, `<AutoUpdateLastCheckUnix>`), UI/tray preferences, refresh-rate presets, EC timing settings, and the built-in 69-model HP motherboard `<Models>` database. Atomic binary self-updates (`MoveFileExW` with automatic `.old` backup cleanup on startup) never modify `OmenMon.xml`, `OmenMon-AutoCal.xml`, or custom fan profile XMLs.
- **`OmenMon-AutoCal.xml`** — Per-board fan tachometer register overrides produced by `omenmon cal` or the GUI Auto-Calibration Wizard. Validated on load; corrupt sidecars self-heal gracefully without blocking startup.
- **`<OmenMonFanProfile>` XML files** — Standalone fan curve files imported/exported via `omenmon prog import|export` or the GUI `Fan Curves` tab.
- **`OmenMon-crash-YYYYMMDD-HHMMSS.log`** — PII-safe panic/crash logs created automatically by the GUI panic hook (rotated to keep at most 10 files) and summarized in `omenmon diag`.
- **`OmenMon-Probe-YYYYMMDD.md` / `OmenMon-Diag-YYYYMMDD-HHMMSS.md`** — Default output filenames for `probe --save` and `diag --save`.
- **`HKCU\Software\OmenMon\BootLocks`** — Volatile registry keys (`REG_OPTION_VOLATILE`) automatically cleared by Windows on reboot, used by `run Mux` (`OmenMon-Mux`).

### Win32 Named Pipes & Synchronization Objects (SDDL DACL Permissions)

- **`\\.\pipe\OmenMon_GUI_IPC`** — Local duplex command pipe (`PIPE_REJECT_REMOTE_CLIENTS`) owned by `omenmon-gui.exe` for `show`, `hide`, `minimize`, `toggle`, `quit`, `key`, `fanmode=<M>`, and `fanmax=<0|1>`. Secured by `SDDL_ADMIN_ONLY_PIPE` (`D:(A;;GA;;;BA)(A;;GA;;;SY)` when elevated — strictly **Administrators & SYSTEM only**, blocking non-elevated processes from triggering privileged hardware or custom-action commands).
- **`\\.\pipe\OmenMon_FanData`** — Local outbound fan telemetry pipe (`FanDataPipeServer`, `PIPE_REJECT_REMOTE_CLIENTS`, `MAX_PIPE_CLIENTS = 16`) publishing live CPU/GPU RPM JSON lines for third-party tools (such as DeltaT or overlays) without competing for EC port access. Secured by `SDDL_FAN_DATA_PIPE` (`D:(A;;GA;;;BA)(A;;GA;;;SY)(A;;GR;;;AU)` — **Administrators & SYSTEM full control; Authenticated Users read-only `GENERIC_READ`**).
- **`Global\Access_EC`** — Cross-application Win32 mutex synchronizing direct EC port I/O with other monitoring utilities (HWiNFO, LibreHardwareMonitor, etc.). Secured by `SDDL_EC_MUTEX` (`D:(A;;GA;;;BA)(A;;GA;;;SY)(A;;0x001F0001;;;WD)` — **Administrators & SYSTEM full control; Everyone `MUTEX_ALL_ACCESS`**) with `OpenMutexW(SYNCHRONIZE | MUTEX_MODIFY_STATE)` fallback.
- **`Global\OmenMonGui` / `Global\OmenMonCli`** — Single-instance Win32 mutexes (with `Local\` fallback).

## EXAMPLES

**Inspect the location and active presets detected by OmenMon:**

```powershell
omenmon diag --json
```

**Export a fan curve profile to share or back up:**

```powershell
omenmon prog export Power .\Backup-Power.xml
```

## SAFETY

> Back up `OmenMon.xml` before hand-editing XML tags. In the GUI, **Settings → Reset to Safe Defaults** restores safe guard/UI settings while preserving your motherboard database.

## EXIT STATUS

- `0` — Files loaded or saved cleanly.
- `3` — XML parse error or filesystem write error.

## FILES

- `OmenMon.xml`
- `OmenMon-AutoCal.xml`
- `OmenMon-crash-*.log`

## SEE ALSO

`prog`, `cal`, `diag`, `gui`, `safety`

<!-- man:topic=troubleshooting category=Reference aliases=faq,issues,fix,pawnio-help,debug -->
# OMENMON-TROUBLESHOOTING(7) — Common Issues & Quick Solutions

## NAME

troubleshooting - diagnosing elevation, PawnIO, WMI, sensor, RGB, and fan control issues

## SYNOPSIS

```text
omenmon diag --save
omenmon probe --ec-diff --save
omenmon cal
```

## DESCRIPTION

Quick solutions for the most common setup and hardware issues on HP Omen and HP Victus laptops.

### 1. "EC driver unavailable" or "Running without Administrator privileges"

- **Cause**: Direct Embedded Controller access requires BOTH Windows Administrator elevation and the signed **PawnIO** driver (`PawnIOLib.dll` / `PawnIO.sys`).
- **Fix**: Install PawnIO from `https://pawnio.eu/`, then launch OmenMon elevated (Release builds request Administrator via `OmenMon.manifest`). OmenMon searches trusted `HKLM\SOFTWARE\PawnIO\InstallDir` and `Program Files\PawnIO` first.

### 2. "BIOS WMI interface unavailable" (`exit code 1`)

- **Cause**: Running without Administrator rights, running on a non-HP laptop, or missing HP ACPI WMI driver (`ACPI\PNP0C14` / HP System Event Utility).
- **Fix**: Verify `hpqBIntM` exists in `root\wmi` from an elevated PowerShell prompt and ensure Windows Update / HP Support Assistant installed the HP System Event Utility driver.

### 3. GPU Temperature Reads `N/A` or "Asleep"

- **Cause**: Normal power-saving behavior! In Hybrid / Optimus graphics mode, the discrete NVIDIA/AMD GPU powers down (D3cold) when idle. Both OmenMon's polling and `omenmon-gui.exe` (which uses Slint 1.18's pure CPU software renderer with zero OpenGL/Direct3D context) intentionally avoid waking your dGPU.
- **Fix**: No action needed — GPU temperature appears automatically as soon as a 3D app or game wakes the dGPU.

### 4. Fan RPM Reads `0` or Unrealistic Values on a New/Unknown Model

- **Cause**: HP changes EC tachometer offsets between laptop generations.
- **Fix**: Run `omenmon cal` (or click **Auto-Cal** in the GUI) to automatically discover and save your board's RPM registers to `OmenMon-AutoCal.xml`. If your board isn't in `OmenMon.xml` yet, also run `omenmon probe --save` and share the redacted report on GitHub.

### 5. Auxiliary Sensors `TNT2`–`TNT5` Show `85–99 °C`

- **Cause**: Many HP motherboards leave EC offsets `0x47`–`0x4B` unpopulated or fixed at dummy values.
- **Fix**: Keep `TNT2`–`TNT5` disabled (`Use=false`, the default) so phantom temperatures never trigger fan curves or Thermal Panic.

### 6. 4-Zone Keyboard RGB Controls Are Disabled

- **Cause**: Your laptop has a Per-Key RGB keyboard (controlled via USB HID rather than BIOS WMI), single-color white backlight, or is an Omen Transcend 14 (`8E41`, blocked for firmware safety).
- **Fix**: Backlight ON/OFF still works if supported by BIOS; Per-Key RGB keyboards require a HID-based controller (e.g. OpenRGB). Note also that most HP 4-zone BIOS firmwares ignore `AnimTable (0x07)` brightness/animation writes, so those controls are collapsed under **Experimental Firmware Effects (`AnimTable 0x07`)** behind `AdvancedMode` with readback verification warnings.

### 7. Battery Care `50%` Is Disabled or Update Fails (`Access denied`)

- **Cause**: Newer HP BIOSes expose **Adaptive Battery Extender** (Enable ~80% / Disable 100% only, no 50% option). `Access denied` (code 6) means a BIOS Setup Administrator Password is set in UEFI.
- **Fix**: Use `80%` / `100%` on ABE boards, and provide your BIOS Setup password via `--password-stdin` or the GUI password field if one is configured.

## EXAMPLES

**Generate a serial-redacted diagnostic report to attach to a GitHub issue:**

```powershell
omenmon diag --save
```

**Verify PawnIO EC reads directly:**

```powershell
omenmon ec CPUT RPM1(2)
```

**Re-calibrate fan tachometer registers:**

```powershell
omenmon cal
```

## SAFETY

> Always review `OmenMon-Diag-*.md` before posting publicly; OmenMon redacts baseboard serial numbers to `[REDACTED]` by default, and avoids including user-profile paths unless `--with-serial` was passed.

## EXIT STATUS

- `0` — Diagnostic commands succeeded.
- `1` / `2` — Indicates whether the failure is in BIOS WMI (`1`) or PawnIO/EC (`2`).

## FILES

- `OmenMon-Diag-YYYYMMDD-HHMMSS.md` — Generated issue report.
- `OmenMon-crash-*.log` — Recent GUI crash logs (if any).

## SEE ALSO

`diag`, `probe`, `cal`, `safety`, `exit-status`, `files`
