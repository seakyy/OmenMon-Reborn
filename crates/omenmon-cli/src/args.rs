use clap::{Args, Parser, Subcommand};
use std::path::PathBuf;

/// Parses human-friendly CLI booleans (`true`/`false`, `on`/`off`, `1`/`0`, `yes`/`no`).
pub fn parse_cli_bool(raw: &str) -> Result<bool, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "on" | "yes" | "enable" | "enabled" => Ok(true),
        "false" | "0" | "off" | "no" | "disable" | "disabled" => Ok(false),
        other => Err(format!(
            "invalid boolean value '{}': expected true/false, on/off, or 1/0",
            other
        )),
    }
}

#[derive(Parser, Debug)]
#[command(
    name = "omenmon",
    author = "OmenMon Contributors",
    version,
    about = "OmenMon Reborn: HP Omen & Victus hardware monitoring and control",
    long_about = "OmenMon Reborn: native Rust hardware monitoring, cooling, lighting, and power utility for HP Omen & Victus laptops.\n\nRun with no arguments to wake or launch the desktop GUI. Both modern subcommands and legacy chainable `-Verb` syntax are supported.",
    after_help = "DOCUMENTATION:\n  Run `omenmon man` for the full offline Linux man-style manual,\n  `omenmon man <command>` for detailed command docs and examples,\n  `omenmon man --list` to browse all topics, or `omenmon man --search <query>`."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Commands>,

    /// Run in JSON output mode
    #[arg(short, long, global = true)]
    pub json: bool,

    /// Verbose logging output
    #[arg(short, long, global = true)]
    pub verbose: bool,

    /// Disable ANSI colors in terminal tables and grids (also honors NO_COLOR and non-TTY piping)
    #[arg(long = "no-color", global = true)]
    pub no_color: bool,

    /// Override configuration file path instead of enterprise default resolution
    #[arg(long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,
}

#[derive(Subcommand, Debug, Clone, PartialEq, Eq)]
pub enum Commands {
    /// Inspect or modify BIOS hardware settings (performance, graphics, backlight, limits)
    Bios(BiosArgs),

    /// Read, write, or dump Embedded Controller (EC) registers
    Ec(EcArgs),

    /// Live real-time terminal monitor of EC register changes
    Ecmon(EcmonArgs),

    /// Cooling fan monitoring and manual setpoint controls
    Fan(FanArgs),

    /// Run full hardware probe and generate Markdown or JSON report
    Probe(ProbeArgs),

    /// Generate comprehensive diagnostic bundle for issue reporting
    Diag(DiagArgs),

    /// List, activate, import, or export fan programs (<OmenMonFanProfile>)
    Prog(ProgArgs),

    /// Manage Windows Scheduled Tasks (Gui, Key, Mux)
    Task(TaskArgs),

    /// Run a headless background/scheduled task (Gui, Key, Mux, Prog)
    Run(RunArgs),

    /// Run freeze-safe EC tachometer auto-calibration sweep
    Cal(CalArgs),

    /// Query or configure HP Battery Care charge limit (50%, 80%, 100%)
    Batcare(BatcareArgs),

    /// Launch or control the OmenMon graphical user interface
    Gui(GuiArgs),

    /// Read the embedded Linux man-style reference manual (offline, no Admin required)
    Man(ManArgs),

    /// Check for or install SHA-256 verified OmenMon Reborn updates (honors Offline Mode)
    Update(UpdateArgs),

    /// Inspect or modify OmenMon.xml configuration path and enterprise settings
    Config(ConfigArgs),

    /// Control display refresh rate, standby (Display Off), or Windows Color System reload
    Display(DisplayArgs),

    /// Generate shell completion scripts (powershell, bash, zsh)
    Completions(CompletionsArgs),
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct BiosArgs {
    /// Fan performance mode (default, performance, cool, quiet, boot, eco, l0..l8)
    #[arg(long)]
    pub fanmode: Option<String>,

    /// Toggle 100% maximum fan speed override (true/false, on/off)
    #[arg(long, value_parser = parse_cli_bool)]
    pub fanmax: Option<bool>,

    /// Bypass HasMaxFanFreeze safety guard when enabling max fan on affected boards
    #[arg(long)]
    pub force: bool,

    /// Set fan speed level as 'cpu,gpu' (e.g. '35,40')
    #[arg(long)]
    pub fanlevel: Option<String>,

    /// Set BIOS fan table ('f1,f2,temp:...' or 'fanCount:f1,f2,temp;...' or hex bytes)
    #[arg(long)]
    pub fantable: Option<String>,

    /// Switch graphics mode (hybrid, discrete, optimus) - requires reboot
    #[arg(long)]
    pub gpumode: Option<String>,

    /// Set GPU power level (min, med, max)
    #[arg(long)]
    pub gpupower: Option<String>,

    /// Toggle keyboard backlight (true/false, on/off)
    #[arg(long, value_parser = parse_cli_bool)]
    pub backlight: Option<bool>,

    /// Set keyboard RGB color (preset name, 'RRGGBB', or 'Z1:Z2:Z3:Z4')
    #[arg(long)]
    pub color: Option<String>,

    /// Set keyboard animation table as hex bytes (up to 128 bytes)
    #[arg(long)]
    pub anim: Option<String>,

    /// Set CPU PL1 power limit [W]
    #[arg(long)]
    pub pl1: Option<u8>,

    /// Set CPU PL4 power limit [W]
    #[arg(long)]
    pub pl4: Option<u8>,

    /// Set CPU power limit with active GPU [W]
    #[arg(long)]
    pub plgpu: Option<u8>,

    /// Switch memory XMP profile
    #[arg(long, value_parser = parse_cli_bool)]
    pub xmp: Option<bool>,

    /// Toggle idle mode
    #[arg(long, value_parser = parse_cli_bool)]
    pub idle: Option<bool>,

    /// Include unredacted baseboard serial number when querying `board` / `baseboard`
    #[arg(long = "with-serial")]
    pub with_serial: bool,

    /// Optional positional key=value assignments or single-field queries
    pub ops: Vec<String>,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct EcArgs {
    /// Register addresses/names (e.g. '0x57', 'CPUT', 'RPM1(2)') or assignments ('0x62=0x06', 'OMCC=0b110')
    pub ops: Vec<String>,

    /// Treat register read/write as 16-bit word (two consecutive registers)
    #[arg(short, long)]
    pub word: bool,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct EcmonArgs {
    /// Polling interval in milliseconds (defaults to <EcMonInterval> in OmenMon.xml)
    #[arg(short, long)]
    pub interval: Option<u64>,

    /// Optional number of polling iterations before exiting
    #[arg(short, long)]
    pub count: Option<u64>,

    /// Optional timeout in seconds before exiting cleanly
    #[arg(short, long)]
    pub timeout: Option<u64>,

    /// Save changed-register report to file upon exit or Ctrl+C
    #[arg(short, long)]
    pub save: Option<String>,

    /// Optional positional report output filename (C# `-EcMon [FileName]` syntax)
    pub file: Option<String>,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct FanArgs {
    /// Set fan performance mode (default, performance, cool, quiet, boot, eco, l0..l8)
    #[arg(short, long)]
    pub mode: Option<String>,

    /// Toggle maximum fan speed (on/off, true/false)
    #[arg(long, value_parser = parse_cli_bool)]
    pub max: Option<bool>,

    /// Bypass HasMaxFanFreeze safety guard when enabling max fan on affected boards
    #[arg(long)]
    pub force: bool,

    /// Switch fans off/on (SFAN)
    #[arg(long = "off", alias = "fanoff", value_parser = parse_cli_bool)]
    pub off: Option<bool>,

    /// Toggle manual fan control (OMCC)
    #[arg(long, value_parser = parse_cli_bool)]
    pub manual: Option<bool>,

    /// Set manual fan countdown timer in seconds (XFCD, 0..=255)
    #[arg(long)]
    pub countdown: Option<u8>,

    /// Set manual fan level (cpu,gpu e.g. '35,40')
    #[arg(short, long)]
    pub level: Option<String>,
}

#[derive(Args, Debug, Clone, PartialEq, Eq)]
pub struct ProbeArgs {
    /// Include unredacted baseboard serial number (redacted to [REDACTED] by default)
    #[arg(long = "with-serial")]
    pub with_serial: bool,

    /// Capture two EC snapshots and include register delta table
    #[arg(long = "ec-diff")]
    pub ec_diff: bool,

    /// Delay in milliseconds between EC diff snapshots
    #[arg(long = "diff-ms", default_value = "5000")]
    pub diff_ms: u64,

    /// Save report to file (defaults to OmenMon-Probe-YYYYMMDD.md when flag passed with no value)
    #[arg(long, num_args = 0..=1, default_missing_value = "")]
    pub save: Option<String>,
}

impl Default for ProbeArgs {
    fn default() -> Self {
        Self {
            with_serial: false,
            ec_diff: false,
            diff_ms: 5000,
            save: None,
        }
    }
}

#[derive(Args, Debug, Clone, PartialEq, Eq)]
pub struct DiagArgs {
    /// Include unredacted baseboard serial number (redacted to [REDACTED] by default)
    #[arg(long = "with-serial")]
    pub with_serial: bool,

    /// Capture two EC snapshots and include register delta table
    #[arg(long = "ec-diff")]
    pub ec_diff: bool,

    /// Delay in milliseconds between EC diff snapshots
    #[arg(long = "diff-ms", default_value = "5000")]
    pub diff_ms: u64,

    /// Save diagnostic bundle to file (defaults to OmenMon-Diag-YYYYMMDD-HHMMSS.md)
    #[arg(long, num_args = 0..=1, default_missing_value = "")]
    pub save: Option<String>,
}

impl Default for DiagArgs {
    fn default() -> Self {
        Self {
            with_serial: false,
            ec_diff: false,
            diff_ms: 5000,
            save: None,
        }
    }
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct ProgArgs {
    /// Action or program name: 'list', 'activate <NAME>', 'import <PATH>', 'export <NAME> <PATH>', or '<NAME>'
    pub args: Vec<String>,

    /// Apply a single fan-program update tick and exit immediately instead of running continuously
    #[arg(long)]
    pub once: bool,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskArgs {
    /// Operations: 'list', 'add <Gui|Key|Mux>', 'remove <Gui|Key|Mux>', or '<Gui|Key|Mux>=<bool>'
    pub ops: Vec<String>,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct RunArgs {
    /// Task name to run: Gui, Key, Mux, or Prog
    pub task: String,

    /// Optional extra arguments for the task (e.g. fan program name for '-Run Prog <Name>')
    pub args: Vec<String>,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct CalArgs {
    /// Save OmenMon-AutoCal.xml to a custom path
    #[arg(long, num_args = 0..=1, default_missing_value = "")]
    pub save: Option<String>,

    /// Do not write OmenMon-AutoCal.xml even if plausible candidates are found
    #[arg(long = "no-save")]
    pub no_save: bool,

    /// Override per-step settle duration in milliseconds (default: 12000)
    #[arg(long = "settle-ms")]
    pub settle_ms: Option<u64>,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct BatcareArgs {
    /// Charge limit to apply ('50%', '80%', '100%', 'on', 'off'); omit to query
    pub limit: Option<String>,

    /// Optional BIOS setup password for HP_BIOSSettingInterface (prefer --password-stdin or OMENMON_BIOS_PASSWORD)
    #[arg(short, long)]
    pub password: Option<String>,

    /// Read the BIOS setup password securely from stdin (avoids process command-line exposure)
    #[arg(long = "password-stdin")]
    pub password_stdin: bool,

    /// Use legacy hpqBIntM BIOS command 0x24 instead of HP_BIOSSettingInterface
    #[arg(long)]
    pub legacy: bool,

    /// List all battery-related HP BIOS settings
    #[arg(long)]
    pub list: bool,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct GuiArgs {
    /// Show the GUI window
    #[arg(long)]
    pub show: bool,

    /// Hide the GUI window to tray
    #[arg(long)]
    pub hide: bool,

    /// Toggle GUI window visibility
    #[arg(long)]
    pub toggle: bool,

    /// Start minimized to system tray or minimize running GUI
    #[arg(long)]
    pub minimize: bool,

    /// Ask the running GUI instance to exit cleanly
    #[arg(long)]
    pub quit: bool,

    /// Trigger the configured OMEN Key action on the running GUI instance
    #[arg(long)]
    pub key: bool,

    /// Send fanmode=<mode> IPC command to running GUI
    #[arg(long)]
    pub fanmode: Option<String>,

    /// Send fanmax=<0|1> IPC command to running GUI
    #[arg(long, value_parser = parse_cli_bool)]
    pub fanmax: Option<bool>,

    /// Optional positional IPC command (show, hide, minimize, toggle, quit, key, fanmode=..., fanmax=...)
    pub cmd: Option<String>,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct ManArgs {
    /// Manual topic or alias (e.g. 'fan', 'bios', 'safety', 'exit-status'); omit for overview + index
    pub topic: Option<String>,

    /// List all embedded manual topics grouped by category
    #[arg(long)]
    pub list: bool,

    /// Search across all manual pages for a keyword or phrase
    #[arg(long)]
    pub search: Option<String>,

    /// Print the complete embedded docs/MANUAL.md document
    #[arg(long)]
    pub all: bool,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateArgs {
    /// Action to perform: 'check' (default) or 'install'
    pub action: Option<String>,

    /// Include pre-release builds (RC / beta) when checking for updates
    #[arg(long)]
    pub prerelease: bool,

    /// Confirm download & installation non-interactively
    #[arg(short = 'y', long)]
    pub yes: bool,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigArgs {
    /// Operation: 'path', 'get [KEY]', 'set <KEY> <VALUE>', or 'reset'
    pub args: Vec<String>,

    /// Confirm reset non-interactively
    #[arg(short = 'y', long)]
    pub yes: bool,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct DisplayArgs {
    /// Action: 'status', 'refresh <high|low|toggle|HZ>', 'off', or 'reload-color'
    pub args: Vec<String>,

    /// Override DisplayOffKeepAwake behavior when running 'display off' (true/false)
    #[arg(long = "keep-awake", value_parser = parse_cli_bool)]
    pub keep_awake: Option<bool>,
}

#[derive(Args, Debug, Clone, Default, PartialEq, Eq)]
pub struct CompletionsArgs {
    /// Target shell: powershell (pwsh), bash, or zsh
    pub shell: String,
}

/// Fully parsed CLI invocation supporting both modern single subcommands and
/// C# v1.6.2 chainable `-Verb` syntax.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedInvocation {
    pub json: bool,
    pub verbose: bool,
    pub no_color: bool,
    pub config: Option<PathBuf>,
    pub commands: Vec<Commands>,
}

/// Result of parsing command-line arguments: either a ready invocation or a clap
/// help/version/error outcome.
#[derive(Debug)]
pub enum ParseOutcome {
    Run(ParsedInvocation),
    ClapExit(clap::Error),
}

/// Known C# v1.6.2 single-dash verb tokens (matched case-insensitively without leading `-`).
fn classify_legacy_verb(token: &str) -> Option<(&'static str, Option<String>)> {
    if !token.starts_with('-') || token.starts_with("--") || token.len() < 2 {
        return None;
    }
    let body = &token[1..];
    let (verb_raw, inline_val) = match body.split_once('=') {
        Some((k, v)) => (k, Some(v.to_string())),
        None => (body, None),
    };
    let canonical = match verb_raw.to_ascii_lowercase().as_str() {
        "bios" => "bios",
        "ec" => "ec",
        "ecmon" => "ecmon",
        "fan" => "fan",
        "probe" => "probe",
        "diag" => "diag",
        "prog" => "prog",
        "task" => "task",
        "run" => "run",
        "cal" => "cal",
        "batcare" => "batcare",
        "gui" => "gui",
        "man" => "man",
        "update" => "update",
        "config" => "config",
        "display" => "display",
        "completions" => "completions",
        "fanmode" => "fanmode",
        "fanmax" => "fanmax",
        "fanoff" => "fanoff",
        "fanlevel" => "fanlevel",
        "gpupower" => "gpupower",
        _ => return None,
    };
    Some((canonical, inline_val))
}

fn is_legacy_standalone_alias(verb: &str) -> bool {
    matches!(
        verb,
        "fanmode" | "fanmax" | "fanoff" | "fanlevel" | "gpupower"
    )
}

fn is_help_token(token: &str) -> bool {
    matches!(
        token.to_ascii_lowercase().as_str(),
        "--help" | "-h" | "-?" | "-help" | "-usage" | "--usage"
    )
}

fn is_global_json_flag(token: &str) -> bool {
    token == "-j" || token == "--json" || token.eq_ignore_ascii_case("-json")
}

fn is_global_verbose_flag(token: &str) -> bool {
    token == "-v" || token == "--verbose" || token.eq_ignore_ascii_case("-verbose")
}

fn is_global_no_color_flag(token: &str) -> bool {
    token == "--no-color" || token.eq_ignore_ascii_case("-nocolor")
}

fn parse_inline_config_flag(token: &str) -> Option<String> {
    if let Some(val) = token.strip_prefix("--config=") {
        return Some(val.to_string());
    }
    if token.len() > 8 && token[..8].eq_ignore_ascii_case("-config=") {
        return Some(token[8..].to_string());
    }
    None
}

fn is_standalone_config_flag(token: &str) -> bool {
    token == "--config" || token.eq_ignore_ascii_case("-config")
}

/// Returns `true` if `token` is a flag that consumes the immediately following argv token
/// as its value (so a value such as `-V` or `-h` passed to `--search` is never hijacked
/// as top-level `--version` / `--help`).
fn flag_consumes_next_value(token: &str) -> bool {
    if token.contains('=') {
        return false;
    }
    matches!(
        token.to_ascii_lowercase().as_str(),
        "--config"
            | "-config"
            | "--search"
            | "-search"
            | "--save"
            | "-save"
            | "--password"
            | "-p"
            | "-password"
            | "--interval"
            | "-i"
            | "-interval"
            | "--count"
            | "-c"
            | "-count"
            | "--timeout"
            | "-t"
            | "-timeout"
            | "--mode"
            | "-m"
            | "--level"
            | "-l"
            | "--countdown"
            | "--max"
            | "--off"
            | "--fanoff"
            | "--manual"
            | "--diff-ms"
            | "-diffms"
            | "--settle-ms"
            | "-settlems"
            | "--fanmode"
            | "--fanmax"
            | "--fanlevel"
            | "--fantable"
            | "--gpumode"
            | "--gpupower"
            | "--backlight"
            | "--color"
            | "--anim"
            | "--pl1"
            | "--pl4"
            | "--plgpu"
            | "--xmp"
            | "--idle"
            | "--keep-awake"
            | "-keepawake"
    )
}

/// Scans `tail` for genuine top-level/subcommand help or version flags while skipping
/// flag values (e.g. `omenmon man --search -V`) and anything after `--`.
fn detect_help_or_version_positions(tail: &[String]) -> Vec<usize> {
    let mut positions = Vec::new();
    let mut skip_next = false;
    for (idx, tok) in tail.iter().enumerate() {
        if skip_next {
            skip_next = false;
            continue;
        }
        if tok == "--" {
            break;
        }
        if flag_consumes_next_value(tok) {
            skip_next = true;
            continue;
        }
        if is_help_token(tok) || matches!(tok.as_str(), "--version" | "-V") {
            positions.push(idx);
        }
    }
    positions
}

/// Normalizes known C# single-dash subcommand flags (e.g. `-WithSerial`) to their
/// clap long-flag equivalents (`--with-serial`), leaving unknown flags untouched so
/// clap still rejects bogus flags cleanly.
fn normalize_subcommand_flag(verb: &str, token: &str) -> Option<String> {
    if !token.starts_with('-') || token.starts_with("--") || token.len() < 2 {
        return None;
    }
    let body = &token[1..];
    let (name, suffix) = match body.split_once('=') {
        Some((k, v)) => (k, Some(v)),
        None => (body, None),
    };
    let mapped = match (verb, name.to_ascii_lowercase().as_str()) {
        ("probe" | "diag", "withserial") => "--with-serial",
        ("probe" | "diag", "ecdiff") => "--ec-diff",
        ("probe" | "diag", "diffms") => "--diff-ms",
        ("probe" | "diag" | "cal" | "ecmon", "save") => "--save",
        ("cal", "nosave") => "--no-save",
        ("cal", "settlems") => "--settle-ms",
        ("ec", "word") => "--word",
        ("ecmon", "interval") => "--interval",
        ("ecmon", "count") => "--count",
        ("ecmon", "timeout") => "--timeout",
        ("prog", "once") => "--once",
        ("bios" | "fan", "force") => "--force",
        ("bios", "withserial") => "--with-serial",
        ("batcare", "password") => "--password",
        ("batcare", "passwordstdin") => "--password-stdin",
        ("batcare", "legacy") => "--legacy",
        ("batcare", "list") => "--list",
        ("gui", "show") => "--show",
        ("gui", "hide") => "--hide",
        ("gui", "toggle") => "--toggle",
        ("gui", "minimize") => "--minimize",
        ("gui", "quit") => "--quit",
        ("gui", "key") => "--key",
        ("man", "list") => "--list",
        ("man", "search") => "--search",
        ("man", "all") => "--all",
        ("update", "prerelease") => "--prerelease",
        ("update" | "config", "yes") => "--yes",
        ("display", "keepawake") => "--keep-awake",
        _ => return None,
    };
    Some(match suffix {
        Some(v) => format!("{}={}", mapped, v),
        None => mapped.to_string(),
    })
}

fn make_clap_usage_error(msg: impl Into<String>) -> clap::Error {
    clap::Error::raw(
        clap::error::ErrorKind::InvalidValue,
        format!("{}\n", msg.into()),
    )
}

fn parse_standalone_alias(
    verb: &str,
    inline_val: Option<String>,
    rest: &[String],
) -> Result<Commands, clap::Error> {
    let mut values: Vec<String> = Vec::new();
    if let Some(v) = inline_val {
        values.push(v);
    }
    values.extend(rest.iter().cloned());

    if values.len() != 1 {
        return Err(make_clap_usage_error(format!(
            "-{} expects exactly 1 argument, got {}",
            verb,
            values.len()
        )));
    }
    let val = values.remove(0);

    match verb {
        "fanmode" => Ok(Commands::Bios(BiosArgs {
            fanmode: Some(val),
            ..Default::default()
        })),
        "fanmax" => {
            let b = parse_cli_bool(&val).map_err(make_clap_usage_error)?;
            Ok(Commands::Bios(BiosArgs {
                fanmax: Some(b),
                ..Default::default()
            }))
        }
        "fanoff" => {
            let b = parse_cli_bool(&val).map_err(make_clap_usage_error)?;
            Ok(Commands::Fan(FanArgs {
                off: Some(b),
                ..Default::default()
            }))
        }
        "fanlevel" => Ok(Commands::Fan(FanArgs {
            level: Some(val),
            ..Default::default()
        })),
        "gpupower" => Ok(Commands::Bios(BiosArgs {
            gpupower: Some(val),
            ..Default::default()
        })),
        other => Err(make_clap_usage_error(format!(
            "Unrecognized standalone alias '-{}'",
            other
        ))),
    }
}

/// Parses raw process argv into either a `ParsedInvocation` (0, 1, or N chained commands)
/// or a `clap::Error` (which handles `--help`, `--version`, and invalid syntax cleanly).
pub fn parse_invocation<I, T>(args: I) -> ParseOutcome
where
    I: IntoIterator<Item = T>,
    T: Into<String>,
{
    let raw: Vec<String> = args.into_iter().map(Into::into).collect();
    let bin = raw
        .first()
        .cloned()
        .unwrap_or_else(|| "omenmon".to_string());

    if raw.len() <= 1 {
        return ParseOutcome::Run(ParsedInvocation {
            json: false,
            verbose: false,
            no_color: false,
            config: None,
            commands: Vec::new(),
        });
    }

    let tail = &raw[1..];

    // If asking for top-level or single-verb help/version (including C# -?, -Help, -Usage, --usage),
    // normalize legacy verb + help aliases and let clap render help cleanly with exit 0.
    // Flag values (e.g. `omenmon man --search -V`) and tokens after `--` are NOT intercepted.
    let help_positions = detect_help_or_version_positions(tail);
    if !help_positions.is_empty() {
        let mut norm = Vec::with_capacity(raw.len());
        norm.push(bin);
        let mut normalized_verb = false;
        for (idx, tok) in tail.iter().enumerate() {
            if help_positions.contains(&idx) && is_help_token(tok) {
                norm.push("--help".to_string());
            } else if !normalized_verb
                && let Some((verb, None)) = classify_legacy_verb(tok)
                && !is_legacy_standalone_alias(verb)
            {
                normalized_verb = true;
                norm.push(verb.to_string());
            } else {
                norm.push(tok.clone());
            }
        }
        return match Cli::try_parse_from(norm) {
            Ok(cli) => ParseOutcome::Run(ParsedInvocation {
                json: cli.json,
                verbose: cli.verbose,
                no_color: cli.no_color,
                config: cli.config,
                commands: cli.command.into_iter().collect(),
            }),
            Err(e) => ParseOutcome::ClapExit(e),
        };
    }

    // Extract global -j/--json, -v/--verbose, --no-color, and --config <PATH> flags while
    // respecting value-taking flags (so `--search -j` stays a search query) and `--`.
    let mut json = false;
    let mut verbose = false;
    let mut no_color = false;
    let mut config: Option<PathBuf> = None;
    let mut filtered: Vec<String> = Vec::with_capacity(tail.len());
    let mut iter = tail.iter().peekable();
    let mut after_double_dash = false;
    let mut expecting_sub_flag_val = false;
    while let Some(tok) = iter.next() {
        if after_double_dash {
            filtered.push(tok.clone());
            continue;
        }
        if expecting_sub_flag_val {
            expecting_sub_flag_val = false;
            filtered.push(tok.clone());
            continue;
        }
        if tok == "--" {
            after_double_dash = true;
            filtered.push(tok.clone());
            continue;
        }
        if is_global_json_flag(tok) {
            json = true;
        } else if is_global_verbose_flag(tok) {
            verbose = true;
        } else if is_global_no_color_flag(tok) {
            no_color = true;
        } else if let Some(val) = parse_inline_config_flag(tok) {
            if val.trim().is_empty() {
                return ParseOutcome::ClapExit(make_clap_usage_error(
                    "--config requires a non-empty file path",
                ));
            }
            config = Some(PathBuf::from(val));
        } else if is_standalone_config_flag(tok) {
            match iter.next() {
                Some(val) if !val.trim().is_empty() => config = Some(PathBuf::from(val)),
                _ => {
                    return ParseOutcome::ClapExit(make_clap_usage_error(
                        "--config requires a file path argument",
                    ));
                }
            }
        } else {
            if flag_consumes_next_value(tok) {
                expecting_sub_flag_val = true;
            }
            filtered.push(tok.clone());
        }
    }

    if filtered.is_empty() {
        return ParseOutcome::Run(ParsedInvocation {
            json,
            verbose,
            no_color,
            config,
            commands: Vec::new(),
        });
    }

    // Check whether the first remaining token is a known legacy single-dash verb
    // OR whether any legacy single-dash verb appears later (chaining), ignoring flag values.
    let first_is_legacy = classify_legacy_verb(&filtered[0]).is_some();
    let has_any_legacy_verb = {
        let mut found = false;
        let mut skip_val = false;
        for tok in &filtered {
            if tok == "--" {
                break;
            }
            if skip_val {
                skip_val = false;
                continue;
            }
            if flag_consumes_next_value(tok) {
                skip_val = true;
                continue;
            }
            if classify_legacy_verb(tok).is_some() {
                found = true;
                break;
            }
        }
        found
    };

    if !has_any_legacy_verb {
        // Pure modern clap invocation: normalize known C# single-dash flags for the chosen subcommand.
        let sub = filtered[0].to_ascii_lowercase();
        let mut argv = Vec::with_capacity(filtered.len() + 1);
        argv.push(bin);
        argv.push(filtered[0].clone());
        let mut skip_val = false;
        let mut past_dd = false;
        for tok in &filtered[1..] {
            if past_dd {
                argv.push(tok.clone());
                continue;
            }
            if skip_val {
                skip_val = false;
                // Clap rejects leading-dash values unless passed as `--flag=val` or allow_hyphen_values.
                // If previous flag was `--search` and value starts with `-`, fold into `--search=<val>`.
                if tok.starts_with('-')
                    && let Some(prev) = argv.last_mut()
                    && prev.starts_with("--")
                    && !prev.contains('=')
                {
                    prev.push('=');
                    prev.push_str(tok);
                    continue;
                }
                argv.push(tok.clone());
                continue;
            }
            if tok == "--" {
                past_dd = true;
                argv.push(tok.clone());
                continue;
            }
            if let Some(mapped) = normalize_subcommand_flag(&sub, tok) {
                if flag_consumes_next_value(&mapped) {
                    skip_val = true;
                }
                argv.push(mapped);
            } else {
                if flag_consumes_next_value(tok) {
                    skip_val = true;
                }
                argv.push(tok.clone());
            }
        }
        return match Cli::try_parse_from(argv) {
            Ok(cli) => ParseOutcome::Run(ParsedInvocation {
                json: json || cli.json,
                verbose: verbose || cli.verbose,
                no_color: no_color || cli.no_color,
                config: config.or(cli.config),
                commands: cli.command.into_iter().collect(),
            }),
            Err(e) => ParseOutcome::ClapExit(e),
        };
    }

    // Chainable / legacy verb mode: split tokens at every recognized legacy verb.
    let mut segments: Vec<(&'static str, Option<String>, Vec<String>)> = Vec::new();
    let mut current: Option<(&'static str, Option<String>, Vec<String>)> = None;
    let mut skip_val = false;

    for (idx, tok) in filtered.iter().enumerate() {
        if skip_val {
            skip_val = false;
            if let Some((_, _, ref mut seg_args)) = current {
                seg_args.push(tok.clone());
            }
            continue;
        }
        if let Some((verb, inline_val)) = classify_legacy_verb(tok) {
            if let Some(seg) = current.take() {
                segments.push(seg);
            }
            current = Some((verb, inline_val, Vec::new()));
        } else if idx == 0 && !first_is_legacy {
            // Modern subcommand followed by a chained `-Verb`!
            let sub = match tok.to_ascii_lowercase().as_str() {
                "bios" => "bios",
                "ec" => "ec",
                "ecmon" => "ecmon",
                "fan" => "fan",
                "probe" => "probe",
                "diag" => "diag",
                "prog" => "prog",
                "task" => "task",
                "run" => "run",
                "cal" => "cal",
                "batcare" => "batcare",
                "gui" => "gui",
                "man" => "man",
                "update" => "update",
                "config" => "config",
                "display" => "display",
                "completions" => "completions",
                _ => {
                    // Let clap report the unknown subcommand nicely
                    let mut argv = vec![bin];
                    argv.extend(filtered);
                    return match Cli::try_parse_from(argv) {
                        Ok(cli) => ParseOutcome::Run(ParsedInvocation {
                            json: json || cli.json,
                            verbose: verbose || cli.verbose,
                            no_color: no_color || cli.no_color,
                            config: config.or(cli.config),
                            commands: cli.command.into_iter().collect(),
                        }),
                        Err(e) => ParseOutcome::ClapExit(e),
                    };
                }
            };
            current = Some((sub, None, Vec::new()));
        } else if let Some((_, _, ref mut seg_args)) = current {
            if flag_consumes_next_value(tok) {
                skip_val = true;
            }
            seg_args.push(tok.clone());
        }
    }
    if let Some(seg) = current.take() {
        segments.push(seg);
    }

    let mut commands = Vec::with_capacity(segments.len());
    for (verb, inline_val, seg_args) in segments {
        if is_legacy_standalone_alias(verb) {
            match parse_standalone_alias(verb, inline_val, &seg_args) {
                Ok(cmd) => commands.push(cmd),
                Err(e) => return ParseOutcome::ClapExit(e),
            }
            continue;
        }

        let mut argv = Vec::with_capacity(seg_args.len() + 3);
        argv.push(bin.clone());
        argv.push(verb.to_string());
        if let Some(val) = inline_val {
            argv.push(val);
        }
        // Special-case `-EcMon 500` purely numeric positional interval shorthand,
        // while keeping C# `-EcMon report.txt` filenames routed to positional `file`.
        if verb == "ecmon"
            && seg_args.len() == 1
            && !seg_args[0].starts_with('-')
            && !seg_args[0].is_empty()
            && seg_args[0].chars().all(|c| c.is_ascii_digit())
        {
            argv.push("--interval".to_string());
            argv.push(seg_args[0].clone());
        } else {
            let mut seg_skip_val = false;
            for tok in &seg_args {
                if seg_skip_val {
                    seg_skip_val = false;
                    if tok.starts_with('-')
                        && let Some(prev) = argv.last_mut()
                        && prev.starts_with("--")
                        && !prev.contains('=')
                    {
                        prev.push('=');
                        prev.push_str(tok);
                        continue;
                    }
                    argv.push(tok.clone());
                    continue;
                }
                if let Some(mapped) = normalize_subcommand_flag(verb, tok) {
                    if flag_consumes_next_value(&mapped) {
                        seg_skip_val = true;
                    }
                    argv.push(mapped);
                } else {
                    if flag_consumes_next_value(tok) {
                        seg_skip_val = true;
                    }
                    argv.push(tok.clone());
                }
            }
        }

        match Cli::try_parse_from(argv) {
            Ok(cli) => {
                if let Some(cmd) = cli.command {
                    commands.push(cmd);
                }
            }
            Err(e) => return ParseOutcome::ClapExit(e),
        }
    }

    ParseOutcome::Run(ParsedInvocation {
        json,
        verbose,
        no_color,
        config,
        commands,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expect_run(args: &[&str]) -> ParsedInvocation {
        match parse_invocation(args.iter().copied()) {
            ParseOutcome::Run(inv) => inv,
            ParseOutcome::ClapExit(e) => panic!("Expected Run, got ClapExit: {}", e),
        }
    }

    #[test]
    fn test_parse_default_no_args() {
        let inv = expect_run(&["omenmon"]);
        assert!(inv.commands.is_empty());
        assert!(!inv.json);
        assert!(!inv.verbose);
    }

    #[test]
    fn test_parse_global_flags_and_probe() {
        let inv = expect_run(&["omenmon", "-j", "-v", "probe", "-WithSerial"]);
        assert!(inv.json);
        assert!(inv.verbose);
        assert_eq!(inv.commands.len(), 1);
        match &inv.commands[0] {
            Commands::Probe(p) => assert!(p.with_serial),
            other => panic!("Expected Probe, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_chainable_verbs() {
        let inv = expect_run(&[
            "omenmon",
            "-Bios",
            "FanMode=Performance",
            "Backlight=Off",
            "-Ec",
            "0x57",
            "0xB7",
            "-Prog",
            "-j",
        ]);
        assert!(inv.json);
        assert_eq!(inv.commands.len(), 3);
        match &inv.commands[0] {
            Commands::Bios(b) => {
                assert_eq!(b.ops, vec!["FanMode=Performance", "Backlight=Off"]);
            }
            other => panic!("Expected Bios, got {:?}", other),
        }
        match &inv.commands[1] {
            Commands::Ec(e) => {
                assert_eq!(e.ops, vec!["0x57", "0xB7"]);
            }
            other => panic!("Expected Ec, got {:?}", other),
        }
        assert!(matches!(inv.commands[2], Commands::Prog(_)));
    }

    #[test]
    fn test_parse_legacy_standalone_aliases_chained() {
        let inv = expect_run(&[
            "omenmon",
            "-FanMode",
            "Performance",
            "-FanMax",
            "on",
            "-FanOff",
            "false",
            "-FanLevel",
            "35,40",
            "-GpuPower",
            "max",
        ]);
        assert_eq!(inv.commands.len(), 5);
        assert!(
            matches!(&inv.commands[0], Commands::Bios(b) if b.fanmode.as_deref() == Some("Performance"))
        );
        assert!(matches!(&inv.commands[1], Commands::Bios(b) if b.fanmax == Some(true)));
        assert!(matches!(&inv.commands[2], Commands::Fan(f) if f.off == Some(false)));
        assert!(
            matches!(&inv.commands[3], Commands::Fan(f) if f.level.as_deref() == Some("35,40"))
        );
        assert!(
            matches!(&inv.commands[4], Commands::Bios(b) if b.gpupower.as_deref() == Some("max"))
        );
    }

    #[test]
    fn test_parse_run_invalid_task_passes_to_executor() {
        let inv = expect_run(&["omenmon", "-Run", "InvalidTask"]);
        assert_eq!(inv.commands.len(), 1);
        match &inv.commands[0] {
            Commands::Run(r) => assert_eq!(r.task, "InvalidTask"),
            other => panic!("Expected Run, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_rejects_bogus_verbs_and_flags() {
        for bad in [
            &["omenmon", "--bogus-flag"][..],
            &["omenmon", "-BogusVerb"][..],
            &["omenmon", "unknown_subcmd"][..],
            &["omenmon", "bios", "--pl1", "notanumber"][..],
            &["omenmon", "ecmon", "--interval", "notanumber"][..],
            &["omenmon", "fan", "--max", "notabool"][..],
        ] {
            match parse_invocation(bad.iter().copied()) {
                ParseOutcome::ClapExit(e) => {
                    assert_ne!(e.exit_code(), 0, "Expected non-zero for {:?}", bad)
                }
                ParseOutcome::Run(inv) => panic!("Expected error for {:?}, got {:?}", bad, inv),
            }
        }
    }

    #[test]
    fn test_parse_subcommand_help_legacy_dash() {
        for arg in [
            "bios", "-bios", "ec", "-ec", "fan", "-fan", "probe", "-probe", "diag", "-diag", "gui",
            "-gui", "prog", "-prog", "task", "-task", "run", "-run", "cal", "-cal", "batcare",
            "-batcare",
        ] {
            match parse_invocation(["omenmon", arg, "--help"]) {
                ParseOutcome::ClapExit(e) => {
                    assert_eq!(e.exit_code(), 0, "Expected exit 0 help for '{}'", arg);
                }
                ParseOutcome::Run(_) => panic!("Expected help exit for '{}'", arg),
            }
        }
    }

    #[test]
    fn test_parse_ecmon_shorthand_interval_and_filename() {
        let inv = expect_run(&["omenmon", "-EcMon", "500"]);
        assert_eq!(inv.commands.len(), 1);
        match &inv.commands[0] {
            Commands::Ecmon(e) => {
                assert_eq!(e.interval, Some(500));
                assert_eq!(e.file, None);
            }
            other => panic!("Expected Ecmon, got {:?}", other),
        }

        let inv_file = expect_run(&["omenmon", "-EcMon", "ec_report.txt"]);
        assert_eq!(inv_file.commands.len(), 1);
        match &inv_file.commands[0] {
            Commands::Ecmon(e) => {
                assert_eq!(e.interval, None);
                assert_eq!(e.file.as_deref(), Some("ec_report.txt"));
            }
            other => panic!("Expected Ecmon, got {:?}", other),
        }

        let inv_flags = expect_run(&["omenmon", "-EcMon", "-Timeout", "10", "-Save", "out.log"]);
        match &inv_flags.commands[0] {
            Commands::Ecmon(e) => {
                assert_eq!(e.timeout, Some(10));
                assert_eq!(e.save.as_deref(), Some("out.log"));
            }
            other => panic!("Expected Ecmon, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_legacy_help_and_usage_tokens() {
        for tok in [
            "-?", "-h", "-H", "-Help", "-help", "-Usage", "-usage", "--usage",
        ] {
            match parse_invocation(["omenmon", tok]) {
                ParseOutcome::ClapExit(e) => {
                    assert_eq!(e.exit_code(), 0, "Expected exit 0 help for '{}'", tok);
                }
                ParseOutcome::Run(inv) => panic!("Expected help exit for '{}', got {:?}", tok, inv),
            }
        }

        for pair in [
            &["omenmon", "-Bios", "-?"][..],
            &["omenmon", "-Ec", "-Help"][..],
            &["omenmon", "prog", "--usage"][..],
            &["omenmon", "-v", "-Fan", "-Usage"][..],
        ] {
            match parse_invocation(pair.iter().copied()) {
                ParseOutcome::ClapExit(e) => {
                    assert_eq!(e.exit_code(), 0, "Expected exit 0 help for {:?}", pair);
                }
                ParseOutcome::Run(inv) => {
                    panic!("Expected help exit for {:?}, got {:?}", pair, inv)
                }
            }
        }
    }

    #[test]
    fn test_parse_prog_once_and_force_flags() {
        let inv = expect_run(&["omenmon", "-Prog", "Power", "-Once"]);
        match &inv.commands[0] {
            Commands::Prog(p) => {
                assert_eq!(p.args, vec!["Power"]);
                assert!(p.once);
            }
            other => panic!("Expected Prog, got {:?}", other),
        }

        let inv_force = expect_run(&["omenmon", "bios", "--fanmax", "true", "--force"]);
        match &inv_force.commands[0] {
            Commands::Bios(b) => {
                assert_eq!(b.fanmax, Some(true));
                assert!(b.force);
            }
            other => panic!("Expected Bios, got {:?}", other),
        }
    }

    #[test]
    fn test_parse_man_command_modern_and_legacy_variants() {
        let inv = expect_run(&["omenmon", "man", "fan"]);
        assert_eq!(
            inv.commands,
            vec![Commands::Man(ManArgs {
                topic: Some("fan".into()),
                ..Default::default()
            })]
        );

        let inv_legacy = expect_run(&["omenmon", "-Man", "-List"]);
        assert_eq!(
            inv_legacy.commands,
            vec![Commands::Man(ManArgs {
                list: true,
                ..Default::default()
            })]
        );

        let inv_search = expect_run(&["omenmon", "-Man", "-Search", "freeze", "--json"]);
        assert!(inv_search.json);
        assert_eq!(
            inv_search.commands,
            vec![Commands::Man(ManArgs {
                search: Some("freeze".into()),
                ..Default::default()
            })]
        );

        let inv_all = expect_run(&["omenmon", "-Man", "-All"]);
        assert_eq!(
            inv_all.commands,
            vec![Commands::Man(ManArgs {
                all: true,
                ..Default::default()
            })]
        );

        match parse_invocation(["omenmon", "-man", "--help"]) {
            ParseOutcome::ClapExit(e) => assert_eq!(e.exit_code(), 0),
            ParseOutcome::Run(_) => panic!("Expected help exit for '-man --help'"),
        }
    }

    #[test]
    fn test_parse_batcare_password_stdin_and_bios_with_serial_and_help_mentions_man() {
        let inv = expect_run(&["omenmon", "batcare", "80%", "--password-stdin"]);
        match &inv.commands[0] {
            Commands::Batcare(b) => {
                assert_eq!(b.limit.as_deref(), Some("80%"));
                assert!(b.password_stdin);
            }
            other => panic!("Expected Batcare, got {:?}", other),
        }

        let inv_legacy = expect_run(&["omenmon", "-BatCare", "80%", "-PasswordStdin"]);
        match &inv_legacy.commands[0] {
            Commands::Batcare(b) => assert!(b.password_stdin),
            other => panic!("Expected Batcare, got {:?}", other),
        }

        let inv_bios = expect_run(&["omenmon", "-Bios", "baseboard", "-WithSerial"]);
        match &inv_bios.commands[0] {
            Commands::Bios(b) => {
                assert!(b.with_serial);
                assert_eq!(b.ops, vec!["baseboard"]);
            }
            other => panic!("Expected Bios, got {:?}", other),
        }

        match parse_invocation(["omenmon", "--help"]) {
            ParseOutcome::ClapExit(e) => {
                assert_eq!(e.exit_code(), 0);
                let rendered = e.to_string();
                assert!(
                    rendered.contains("omenmon man <command>"),
                    "help={}",
                    rendered
                );
            }
            ParseOutcome::Run(_) => panic!("Expected --help exit"),
        }
    }

    #[test]
    fn test_parse_standalone_alias_unknown_returns_error_without_panic() {
        let err = parse_standalone_alias("unknown_alias", Some("1".into()), &[]).unwrap_err();
        assert_ne!(err.exit_code(), 0);
    }

    #[test]
    fn test_parse_flag_values_not_hijacked_by_help_or_version_tokens() {
        // `omenmon man --search -V` must NOT trigger --version!
        let inv_v = expect_run(&["omenmon", "man", "--search", "-V"]);
        assert_eq!(
            inv_v.commands,
            vec![Commands::Man(ManArgs {
                search: Some("-V".into()),
                ..Default::default()
            })]
        );

        // `omenmon man --search -h` and `-Man -Search --help` must NOT trigger --help!
        let inv_h = expect_run(&["omenmon", "man", "--search", "-h"]);
        assert_eq!(
            inv_h.commands,
            vec![Commands::Man(ManArgs {
                search: Some("-h".into()),
                ..Default::default()
            })]
        );

        let inv_legacy = expect_run(&["omenmon", "-Man", "-Search", "-V"]);
        assert_eq!(
            inv_legacy.commands,
            vec![Commands::Man(ManArgs {
                search: Some("-V".into()),
                ..Default::default()
            })]
        );

        // Real top-level `-V` / `--version` still exits cleanly with 0.
        match parse_invocation(["omenmon", "-V"]) {
            ParseOutcome::ClapExit(e) => assert_eq!(e.exit_code(), 0),
            ParseOutcome::Run(_) => panic!("Expected version exit for '-V'"),
        }
    }

    #[test]
    fn test_parse_global_no_color_config_gui_key_and_enterprise_subcommands() {
        let inv_cfg = expect_run(&[
            "omenmon",
            "--no-color",
            "--config",
            r"C:\Temp\custom.xml",
            "config",
            "set",
            "offline-mode",
            "true",
        ]);
        assert!(inv_cfg.no_color);
        assert_eq!(inv_cfg.config, Some(PathBuf::from(r"C:\Temp\custom.xml")));
        assert_eq!(
            inv_cfg.commands,
            vec![Commands::Config(ConfigArgs {
                args: vec!["set".into(), "offline-mode".into(), "true".into()],
                yes: false,
            })]
        );

        let inv_upd = expect_run(&["omenmon", "-Update", "install", "-Yes", "--json"]);
        assert!(inv_upd.json);
        assert_eq!(
            inv_upd.commands,
            vec![Commands::Update(UpdateArgs {
                action: Some("install".into()),
                yes: true,
                prerelease: false,
            })]
        );

        let inv_disp = expect_run(&["omenmon", "display", "refresh", "high"]);
        assert_eq!(
            inv_disp.commands,
            vec![Commands::Display(DisplayArgs {
                args: vec!["refresh".into(), "high".into()],
                keep_awake: None,
            })]
        );

        let inv_comp = expect_run(&["omenmon", "completions", "powershell"]);
        assert_eq!(
            inv_comp.commands,
            vec![Commands::Completions(CompletionsArgs {
                shell: "powershell".into(),
            })]
        );

        let inv_gui_key = expect_run(&["omenmon", "-Gui", "-Key"]);
        assert_eq!(
            inv_gui_key.commands,
            vec![Commands::Gui(GuiArgs {
                key: true,
                ..Default::default()
            })]
        );
    }
}
