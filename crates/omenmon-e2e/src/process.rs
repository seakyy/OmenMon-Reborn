use crate::Result;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct ProcessOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Safe subprocess runner for `omenmon.exe` and `omenmon-gui.exe` enforcing strict
/// non-mutating allowlists and profile-consistent binary resolution.
pub struct ProcessRunner {
    bin_path: PathBuf,
    timeout: Duration,
}

impl ProcessRunner {
    pub fn locate_omenmon_cli() -> Result<Self> {
        let bin_path = find_binary_for_active_profile(
            "omenmon.exe",
            &["OMENMON_CLI_BIN", "CARGO_BIN_EXE_omenmon"],
            "cargo build -p omenmon-cli",
        )?;
        Ok(Self {
            bin_path,
            timeout: Duration::from_secs(15),
        })
    }

    pub fn locate_omenmon_gui() -> Result<Self> {
        let bin_path = find_binary_for_active_profile(
            "omenmon-gui.exe",
            &[
                "OMENMON_GUI_BIN",
                "CARGO_BIN_EXE_omenmon-gui",
                "CARGO_BIN_EXE_omenmon_gui",
            ],
            "cargo build -p omenmon-gui",
        )?;
        Ok(Self {
            bin_path,
            timeout: Duration::from_secs(15),
        })
    }

    pub fn from_path(bin_path: PathBuf) -> Self {
        Self {
            bin_path,
            timeout: Duration::from_secs(15),
        }
    }

    pub fn bin_path(&self) -> &PathBuf {
        &self.bin_path
    }

    /// Strict safety gate for `omenmon-gui.exe`: permits ONLY non-window-opening
    /// `--version` / `--help` smoke invocations.
    pub fn validate_gui_smoke_args_safe(args: &[&str]) -> Result<()> {
        if args.len() == 1 {
            let lower = args[0].to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "--version" | "-version" | "--help" | "-h" | "-?" | "/?" | "-help"
            ) || args[0] == "-V"
            {
                return Ok(());
            }
        }
        Err(format!(
            "Blocked unsafe GUI invocation (only --version/--help smoke flags allowed): {:?}",
            args
        ))
    }

    /// Strict safety gate: blocks any mutating EC/BIOS/Fan/Task/Prog/EcMon/Gui/Update/Display/Config invocation.
    pub fn validate_args_safe(args: &[&str]) -> Result<()> {
        if args.is_empty() {
            return Err(
                "Blocked empty CLI invocation (defaults to live Platform::new() hardware probe)"
                    .into(),
            );
        }

        // Strip leading global read-only formatting/config flags (`--no-color`, `--config <path>`)
        // before evaluating the subcommand allowlist.
        let mut idx = 0usize;
        while idx < args.len() {
            let lower = args[idx].to_ascii_lowercase();
            if lower == "--no-color" {
                idx += 1;
                continue;
            }
            if lower == "--config" {
                if idx + 1 >= args.len() {
                    return Err("Missing path after --config".into());
                }
                idx += 2;
                continue;
            }
            break;
        }
        let rest = &args[idx..];
        if rest.is_empty() {
            return Err(
                "Blocked CLI invocation with only global flags (defaults to live hardware probe)"
                    .into(),
            );
        }

        for arg in rest {
            let lower = arg.trim().to_ascii_lowercase();
            if lower.contains('=')
                && !lower.starts_with("-task")
                && !lower.starts_with("--bogus")
                && lower != "foo=true"
                && lower != "gui=notabool"
                && lower != "0x57=0x100"
                && lower != "0x57=1=2"
            {
                return Err(format!(
                    "Blocked potential mutating CLI argument containing '=': {}",
                    arg
                ));
            }
        }

        let first = rest[0].to_ascii_lowercase();

        // 1. Top-level help / version / usage
        if rest.len() == 1
            && matches!(
                first.as_str(),
                "--help" | "-h" | "-?" | "-help" | "-usage" | "--usage" | "--version" | "-v"
            )
        {
            if rest[0] == "-v" {
                return Err(
                    "Blocked bare `-v` (verbose with no subcommand executes live hardware path)"
                        .into(),
                );
            }
            return Ok(());
        }

        // 2. Any subcommand followed by `--help` or `-h` (optionally preceded by `-v`/`--verbose`)
        let known_subcommands = [
            "bios",
            "-bios",
            "ec",
            "-ec",
            "ecmon",
            "-ecmon",
            "fan",
            "-fan",
            "probe",
            "-probe",
            "diag",
            "-diag",
            "gui",
            "-gui",
            "prog",
            "-prog",
            "task",
            "-task",
            "cal",
            "-cal",
            "run",
            "-run",
            "batcare",
            "-batcare",
            "man",
            "-man",
            "config",
            "completions",
            "update",
            "display",
        ];
        if rest.len() == 2
            && known_subcommands.contains(&first.as_str())
            && matches!(rest[1], "--help" | "-h")
        {
            return Ok(());
        }
        if rest.len() == 3
            && matches!(first.as_str(), "-v" | "--verbose")
            && known_subcommands.contains(&rest[1].to_ascii_lowercase().as_str())
            && matches!(rest[2], "--help" | "-h")
        {
            return Ok(());
        }

        // 3. Read-only `probe` / `diag` (with optional `-j`/`--json`/`-v`/`--verbose`/`--no-color`/`-WithSerial`/`--with-serial`)
        if matches!(first.as_str(), "probe" | "-probe" | "diag" | "-diag") {
            let allowed_flags = [
                "-j",
                "--json",
                "-v",
                "--verbose",
                "--no-color",
                "-withserial",
                "--with-serial",
            ];
            for flag in &rest[1..] {
                let fl = flag.to_ascii_lowercase();
                if !allowed_flags.contains(&fl.as_str()) {
                    return Err(format!("Blocked unexpected flag '{}' on {}", flag, rest[0]));
                }
            }
            return Ok(());
        }

        // 3b. Read-only embedded reference manual (`man` / `-Man`) — never opens hardware.
        // Reject any unexpected `-Flag` that could chain another legacy verb (e.g. `-Ec`, `-Bios`),
        // while permitting a search query value immediately following `--search` (such as `-V`).
        if matches!(first.as_str(), "man" | "-man") {
            let allowed_man_flags = [
                "-h",
                "--help",
                "-j",
                "--json",
                "-v",
                "--verbose",
                "--no-color",
                "--list",
                "--search",
                "--all",
            ];
            let mut expect_search_term = false;
            for arg in &rest[1..] {
                if expect_search_term {
                    expect_search_term = false;
                    continue;
                }
                let al = arg.to_ascii_lowercase();
                if al == "--search" {
                    expect_search_term = true;
                    continue;
                }
                if al.starts_with('-') && !allowed_man_flags.contains(&al.as_str()) {
                    return Err(format!("Blocked unexpected flag '{}' on {}", arg, rest[0]));
                }
            }
            return Ok(());
        }

        // 3c. Read-only `config path` / `config get` (strictly blocks `config set` / `config reset`).
        if first == "config" && rest.len() >= 2 {
            let action = rest[1].to_ascii_lowercase();
            if matches!(action.as_str(), "path" | "get") {
                let allowed_flags = ["-j", "--json", "--no-color", "-v", "--verbose"];
                for arg in &rest[2..] {
                    let al = arg.to_ascii_lowercase();
                    if al.starts_with('-') && !allowed_flags.contains(&al.as_str()) {
                        return Err(format!(
                            "Blocked unexpected flag '{}' on config {}",
                            arg, action
                        ));
                    }
                }
                return Ok(());
            }
        }

        // 3d. Pure stdout shell completion generation (`completions powershell|bash|zsh`).
        if first == "completions" && rest.len() >= 2 {
            let shell = rest[1].to_ascii_lowercase();
            if matches!(shell.as_str(), "powershell" | "bash" | "zsh") {
                for arg in &rest[2..] {
                    let al = arg.to_ascii_lowercase();
                    if !matches!(al.as_str(), "--no-color" | "-v" | "--verbose") {
                        return Err(format!("Blocked unexpected flag '{}' on completions", arg));
                    }
                }
                return Ok(());
            }
        }

        // 4. Safe read-only list/query or expected-error pre-hardware validation arguments
        if rest == ["--bogus-flag"]
            || rest == ["-BogusVerb"]
            || rest == ["unknown_subcmd"]
            || rest == ["bios", "--pl1", "notanumber"]
            || rest == ["bios", "--fanlevel", "35,abc"]
            || rest == ["bios", "--fanmode", "nonexistent"]
            || rest == ["bios", "--color", "FF0000:00FF00"]
            || rest == ["bios", "--anim", "日本"]
            || rest == ["bios", "--fantable", "日本"]
            || rest == ["bios", "--fantable", "256,10,50"]
            || rest == ["bios", "--fantable", "60,60,50"]
            || rest == ["ec", "0x100"]
            || rest == ["ec", "999999"]
            || rest == ["ec", "0xFF", "--word"]
            || rest == ["ec", "0x57=0x100"]
            || rest == ["ec", "0x57=1=2"]
            || rest == ["ecmon", "--interval", "notanumber"]
            || rest == ["ecmon", "--interval", "0"]
            || rest == ["ecmon", "--timeout", "18446744073709551615"]
            || rest == ["fan", "--max", "notabool"]
            || rest == ["batcare", "80%", "--password", "pw", "--password-stdin"]
            || rest == ["batcare", "80%", "--password-stdin"]
            || rest == ["batcare", "invalid_limit"]
            || rest == ["-Run", "InvalidTask"]
            || rest == ["run", "InvalidTask"]
            || rest == ["-Prog"]
            || rest == ["prog"]
            || rest == ["-Task"]
            || rest == ["task"]
            || rest == ["-Task", "Foo=true"]
            || rest == ["-Task", "Gui=notabool"]
        {
            return Ok(());
        }

        Err(format!(
            "Blocked unsafe or non-allowlisted CLI invocation: {:?}",
            args
        ))
    }

    pub fn run(&self, args: &[&str]) -> Result<ProcessOutput> {
        self.run_with_env(args, &[])
    }

    pub fn run_with_env(&self, args: &[&str], envs: &[(&str, &str)]) -> Result<ProcessOutput> {
        Self::validate_args_safe(args)?;
        self.spawn_and_wait(args, envs)
    }

    /// Runs a strictly allowlisted `--version` / `--help` smoke invocation against `omenmon-gui.exe`.
    /// Sets `__COMPAT_LAYER=RunAsInvoker` so non-elevated test runners never block on a UAC prompt
    /// for `--version` / `--help` (which never touch hardware or open a window).
    pub fn run_gui_smoke(&self, args: &[&str]) -> Result<ProcessOutput> {
        Self::validate_gui_smoke_args_safe(args)?;
        self.spawn_and_wait(args, &[("__COMPAT_LAYER", "RunAsInvoker")])
    }

    fn spawn_and_wait(&self, args: &[&str], envs: &[(&str, &str)]) -> Result<ProcessOutput> {
        let mut cmd = Command::new(&self.bin_path);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in envs {
            cmd.env(k, v);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Spawning {} {:?}: {}", self.bin_path.display(), args, e))?;

        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => {
                    let output = child
                        .wait_with_output()
                        .map_err(|e| format!("Waiting for child output: {}", e))?;
                    return Ok(ProcessOutput {
                        exit_code: output.status.code().unwrap_or(-1),
                        stdout: String::from_utf8_lossy(&output.stdout).to_string(),
                        stderr: String::from_utf8_lossy(&output.stderr).to_string(),
                    });
                }
                Ok(None) => {
                    if start.elapsed() >= self.timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(format!(
                            "Process {} {:?} timed out after {:?}",
                            self.bin_path.display(),
                            args,
                            self.timeout
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => return Err(format!("Polling child status: {}", e)),
            }
        }
    }
}

/// Detects the active Cargo profile directory (`.../target/<profile>`, supporting both
/// `target/<profile>/deps/<test>.exe` and Cargo's `target/<profile>/build/<pkg>/<hash>/out/<test>.exe`
/// layouts) from the running test binary path.
fn infer_active_profile_dir() -> Option<(PathBuf, String)> {
    let exe = std::env::current_exe().ok()?;
    let mut cur = exe.parent()?;
    loop {
        if let Some(name) = cur.file_name().and_then(|n| n.to_str())
            && matches!(name, "deps" | "build")
            && let Some(profile_dir) = cur.parent()
            && let Some(profile_name) = profile_dir.file_name().and_then(|n| n.to_str())
        {
            return Some((profile_dir.to_path_buf(), profile_name.to_string()));
        }
        match cur.parent() {
            Some(parent) => cur = parent,
            None => break,
        }
    }
    None
}

/// Explicitly resolves a workspace binary for the active Cargo build profile without ever
/// silently falling back across `debug` <-> `release` profiles (preventing stale-binary tests).
pub fn find_binary_for_active_profile(
    bin_name: &str,
    env_vars: &[&str],
    build_hint: &str,
) -> Result<PathBuf> {
    let mut searched = Vec::new();

    // 1. Highest priority: explicit Cargo / harness binary path environment variables.
    for var in env_vars {
        if let Ok(raw) = std::env::var(var) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                let candidate = PathBuf::from(trimmed);
                if candidate.is_file() {
                    return Ok(candidate);
                }
                return Err(format!(
                    "Environment variable {} points to missing binary '{}'",
                    var,
                    candidate.display()
                ));
            }
        }
    }

    // 2. Active Cargo profile sibling directory inferred from current_exe().
    let active_profile = infer_active_profile_dir();
    if let Some((ref profile_dir, ref profile_name)) = active_profile {
        let direct = profile_dir.join(bin_name);
        if direct.is_file() {
            return Ok(direct);
        }
        searched.push(direct);

        if let Some(deps_dir) = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
        {
            let in_deps = deps_dir.join(bin_name);
            if in_deps.is_file() {
                return Ok(in_deps);
            }
            searched.push(in_deps);
        }

        if let Ok(target_dir) = std::env::var("CARGO_TARGET_DIR") {
            let candidate = PathBuf::from(&target_dir).join(profile_name).join(bin_name);
            if candidate.is_file() {
                return Ok(candidate);
            }
            searched.push(candidate);
        }

        let repo_candidate = crate::fixtures::repo_root()
            .join("target")
            .join(profile_name)
            .join(bin_name);
        if repo_candidate.is_file() {
            return Ok(repo_candidate);
        }
        searched.push(repo_candidate);

        let profile_flag = if profile_name == "release" {
            " --release"
        } else {
            ""
        };
        return Err(format!(
            "Could not locate '{}' for active '{}' profile (refusing stale cross-profile fallback). Run `{}{}` first. Searched: {:?}",
            bin_name, profile_name, build_hint, profile_flag, searched
        ));
    }

    // 3. Fallback when profile cannot be inferred from current_exe().
    let default_profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    let candidate = crate::fixtures::repo_root()
        .join("target")
        .join(default_profile)
        .join(bin_name);
    if candidate.is_file() {
        return Ok(candidate);
    }
    searched.push(candidate);

    Err(format!(
        "Could not locate '{}'. Run `{}` first. Searched: {:?}",
        bin_name, build_hint, searched
    ))
}

/// Locates sibling binary for the active build profile (backwards-compatible helper).
pub fn find_sibling_binary(bin_name: &str) -> Result<PathBuf> {
    let env_vars: &[&str] = if bin_name.eq_ignore_ascii_case("omenmon.exe") {
        &["OMENMON_CLI_BIN", "CARGO_BIN_EXE_omenmon"]
    } else if bin_name.eq_ignore_ascii_case("omenmon-gui.exe") {
        &[
            "OMENMON_GUI_BIN",
            "CARGO_BIN_EXE_omenmon-gui",
            "CARGO_BIN_EXE_omenmon_gui",
        ]
    } else {
        &[]
    };
    let hint = if bin_name.eq_ignore_ascii_case("omenmon-gui.exe") {
        "cargo build -p omenmon-gui"
    } else {
        "cargo build -p omenmon-cli"
    };
    find_binary_for_active_profile(bin_name, env_vars, hint)
}
