use crate::Result;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct ProcessOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Safe subprocess runner for `omenmon.exe` enforcing a strict non-mutating allowlist.
pub struct ProcessRunner {
    bin_path: PathBuf,
    timeout: Duration,
}

impl ProcessRunner {
    pub fn locate_omenmon_cli() -> Result<Self> {
        let bin_path = find_sibling_binary("omenmon.exe")?;
        Ok(Self {
            bin_path,
            timeout: Duration::from_secs(15),
        })
    }

    pub fn bin_path(&self) -> &PathBuf {
        &self.bin_path
    }

    /// Strict safety gate: blocks any mutating EC/BIOS/Fan/Task/Prog/EcMon/Gui invocation.
    pub fn validate_args_safe(args: &[&str]) -> Result<()> {
        if args.is_empty() {
            return Err(
                "Blocked empty CLI invocation (defaults to live Platform::new() hardware probe)"
                    .into(),
            );
        }

        for arg in args {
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

        let first = args[0].to_ascii_lowercase();

        // 1. Top-level help / version / usage
        if args.len() == 1
            && matches!(
                first.as_str(),
                "--help" | "-h" | "-?" | "-help" | "-usage" | "--usage" | "--version" | "-v"
            )
        {
            if args[0] == "-v" {
                return Err(
                    "Blocked bare `-v` (verbose with no subcommand executes live hardware path)"
                        .into(),
                );
            }
            return Ok(());
        }

        // 2. Any subcommand followed by `--help` or `-h` (optionally preceded by `-v`/`--verbose`)
        let known_subcommands = [
            "bios", "-bios", "ec", "-ec", "ecmon", "-ecmon", "fan", "-fan", "probe", "-probe",
            "diag", "-diag", "gui", "-gui", "prog", "-prog", "task", "-task", "cal", "-cal", "run",
            "-run", "batcare", "-batcare", "man", "-man",
        ];
        if args.len() == 2
            && known_subcommands.contains(&first.as_str())
            && matches!(args[1], "--help" | "-h")
        {
            return Ok(());
        }
        if args.len() == 3
            && matches!(first.as_str(), "-v" | "--verbose")
            && known_subcommands.contains(&args[1].to_ascii_lowercase().as_str())
            && matches!(args[2], "--help" | "-h")
        {
            return Ok(());
        }

        // 3. Read-only `probe` / `diag` (with optional `-j`/`--json`/`-v`/`--verbose`/`-WithSerial`/`--with-serial`)
        if matches!(first.as_str(), "probe" | "-probe" | "diag" | "-diag") {
            let allowed_flags = [
                "-j",
                "--json",
                "-v",
                "--verbose",
                "-withserial",
                "--with-serial",
            ];
            for flag in &args[1..] {
                let fl = flag.to_ascii_lowercase();
                if !allowed_flags.contains(&fl.as_str()) {
                    return Err(format!("Blocked unexpected flag '{}' on {}", flag, args[0]));
                }
            }
            return Ok(());
        }

        // 3b. Read-only embedded reference manual (`man` / `-Man`) — never opens hardware.
        // Reject any unexpected `-Flag` that could chain another legacy verb (e.g. `-Ec`, `-Bios`).
        if matches!(first.as_str(), "man" | "-man") {
            let allowed_man_flags = [
                "-h",
                "--help",
                "-j",
                "--json",
                "-v",
                "--verbose",
                "--list",
                "--search",
                "--all",
            ];
            for arg in &args[1..] {
                let al = arg.to_ascii_lowercase();
                if al.starts_with('-') && !allowed_man_flags.contains(&al.as_str()) {
                    return Err(format!("Blocked unexpected flag '{}' on {}", arg, args[0]));
                }
            }
            return Ok(());
        }

        // 4. Safe read-only list/query or expected-error pre-hardware validation arguments
        if args == ["--bogus-flag"]
            || args == ["-BogusVerb"]
            || args == ["unknown_subcmd"]
            || args == ["bios", "--pl1", "notanumber"]
            || args == ["bios", "--fanlevel", "35,abc"]
            || args == ["bios", "--fanmode", "nonexistent"]
            || args == ["bios", "--color", "FF0000:00FF00"]
            || args == ["bios", "--anim", "日本"]
            || args == ["bios", "--fantable", "日本"]
            || args == ["bios", "--fantable", "256,10,50"]
            || args == ["bios", "--fantable", "60,60,50"]
            || args == ["ec", "0x100"]
            || args == ["ec", "999999"]
            || args == ["ec", "0xFF", "--word"]
            || args == ["ec", "0x57=0x100"]
            || args == ["ec", "0x57=1=2"]
            || args == ["ecmon", "--interval", "notanumber"]
            || args == ["ecmon", "--interval", "0"]
            || args == ["ecmon", "--timeout", "18446744073709551615"]
            || args == ["fan", "--max", "notabool"]
            || args == ["batcare", "80%", "--password", "pw", "--password-stdin"]
            || args == ["batcare", "80%", "--password-stdin"]
            || args == ["batcare", "invalid_limit"]
            || args == ["-Run", "InvalidTask"]
            || args == ["run", "InvalidTask"]
            || args == ["-Prog"]
            || args == ["prog"]
            || args == ["-Task"]
            || args == ["task"]
            || args == ["-Task", "Foo=true"]
            || args == ["-Task", "Gui=notabool"]
        {
            return Ok(());
        }

        Err(format!(
            "Blocked unsafe or non-allowlisted CLI invocation: {:?}",
            args
        ))
    }

    pub fn run(&self, args: &[&str]) -> Result<ProcessOutput> {
        Self::validate_args_safe(args)?;

        let mut child = Command::new(&self.bin_path)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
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

/// Locates sibling `omenmon.exe` relative to `std::env::current_exe()` or workspace target dirs.
pub fn find_sibling_binary(bin_name: &str) -> Result<PathBuf> {
    let mut searched = Vec::new();

    if let Ok(exe) = std::env::current_exe()
        && let Some(deps_dir) = exe.parent()
    {
        let direct = deps_dir.join(bin_name);
        if direct.is_file() {
            return Ok(direct);
        }
        searched.push(direct);

        if let Some(profile_dir) = deps_dir.parent() {
            let sibling = profile_dir.join(bin_name);
            if sibling.is_file() {
                return Ok(sibling);
            }
            searched.push(sibling);
        }
    }

    if let Ok(target_dir) = std::env::var("CARGO_TARGET_DIR") {
        for profile in ["debug", "release"] {
            let candidate = PathBuf::from(&target_dir).join(profile).join(bin_name);
            if candidate.is_file() {
                return Ok(candidate);
            }
            searched.push(candidate);
        }
    }

    let repo_root = crate::fixtures::repo_root();
    for profile in ["debug", "release"] {
        let candidate = repo_root.join("target").join(profile).join(bin_name);
        if candidate.is_file() {
            return Ok(candidate);
        }
        searched.push(candidate);
    }

    Err(format!(
        "Could not locate '{}'. Run `cargo build -p omenmon-cli` first. Searched: {:?}",
        bin_name, searched
    ))
}
