use anyhow::{Context, Result};
use std::io::Write;
use std::path::PathBuf;
use std::process::Command;

fn try_send_ipc_command(cmd: &str) -> bool {
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(r"\\.\pipe\OmenMon_GUI_IPC")
    {
        let msg = format!("{}\n", cmd);
        let _ = file.write_all(msg.as_bytes());
        true
    } else {
        false
    }
}

fn find_gui_binary() -> Result<PathBuf> {
    if let Ok(current_exe) = std::env::current_exe() {
        if let Some(parent) = current_exe.parent() {
            let candidate = parent.join("omenmon-gui.exe");
            if candidate.exists() {
                return Ok(candidate);
            }
            // Check debug or release sibling directory if running during development
            let dev_candidate = parent.join("../omenmon-gui/omenmon-gui.exe");
            if dev_candidate.exists() {
                return Ok(dev_candidate);
            }
        }
    }

    // Try finding via PATH
    if let Ok(path) = which_gui() {
        return Ok(path);
    }

    anyhow::bail!("omenmon-gui.exe binary not found. Please ensure omenmon-gui is installed next to omenmon.")
}

fn which_gui() -> Result<PathBuf> {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("omenmon-gui.exe");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    anyhow::bail!("omenmon-gui.exe not found in PATH")
}

pub fn execute_gui_command(minimize: bool, toggle: bool) -> Result<()> {
    let cmd = if toggle {
        "toggle"
    } else if minimize {
        "minimize"
    } else {
        "show"
    };

    // Try sending command to running GUI instance
    if try_send_ipc_command(cmd) {
        println!("OmenMon GUI is currently active. Dispatched command: '{}'", cmd);
        return Ok(());
    }

    // If not running, spawn GUI process
    println!("OmenMon GUI is not running. Launching new instance...");
    let gui_path = find_gui_binary().context("Locating omenmon-gui.exe")?;

    let mut proc = Command::new(&gui_path);
    if minimize {
        proc.arg("--minimize");
    }

    // Spawn detached process without blocking the CLI
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;
    const DETACHED_PROCESS: u32 = 0x00000008;
    proc.creation_flags(DETACHED_PROCESS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    proc.spawn()
        .with_context(|| format!("Failed to launch {:?}", gui_path))?;

    println!("Successfully launched OmenMon GUI: {}", gui_path.display());
    Ok(())
}
