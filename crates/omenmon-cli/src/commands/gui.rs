use crate::args::GuiArgs;
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_PIPE_BUSY;
use windows::Win32::System::Pipes::WaitNamedPipeW;

pub const DEFAULT_GUI_IPC_PIPE: &str = r"\\.\pipe\OmenMon_GUI_IPC";
const PIPE_WAIT_TIMEOUT_MS: u32 = 300;
const PIPE_BUSY_MAX_RETRIES: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcSendStatus {
    AckOk,
    AckOther(String),
    NotRunning,
}

/// Sends a single IPC verb over a Win32 duplex named pipe, handling `ERROR_PIPE_BUSY`
/// via `WaitNamedPipeW` retries and verifying the `"OK\n"` acknowledgement.
pub fn send_ipc_command(pipe_name: &str, cmd: &str) -> CliResult<IpcSendStatus> {
    let pipe_wide: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();

    for attempt in 0..=PIPE_BUSY_MAX_RETRIES {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(pipe_name)
        {
            Ok(mut file) => {
                let payload = format!("{}\n", cmd.trim());
                file.write_all(payload.as_bytes())?;
                file.flush()?;

                let mut reader = BufReader::new(file);
                let mut reply = String::new();
                let bytes = reader.read_line(&mut reply)?;
                if bytes == 0 {
                    return Ok(IpcSendStatus::AckOther(String::new()));
                }
                if reply == "OK\n" || reply.trim().eq_ignore_ascii_case("OK") {
                    return Ok(IpcSendStatus::AckOk);
                }
                return Ok(IpcSendStatus::AckOther(reply.trim().to_string()));
            }
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) => {
                if attempt == PIPE_BUSY_MAX_RETRIES {
                    return Err(CliError::Task(format!(
                        "GUI IPC pipe '{}' remained busy after {} retries",
                        pipe_name, PIPE_BUSY_MAX_RETRIES
                    )));
                }
                let waited = unsafe {
                    WaitNamedPipeW(PCWSTR(pipe_wide.as_ptr()), PIPE_WAIT_TIMEOUT_MS)
                };
                if !waited.as_bool() {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
            Err(_) => {
                return Ok(IpcSendStatus::NotRunning);
            }
        }
    }

    Ok(IpcSendStatus::NotRunning)
}

fn resolve_ipc_verb(args: &GuiArgs) -> CliResult<String> {
    if let Some(ref mode) = args.fanmode {
        return Ok(format!("fanmode={}", mode.trim()));
    }
    if let Some(max) = args.fanmax {
        return Ok(format!("fanmax={}", if max { 1 } else { 0 }));
    }
    if args.quit {
        return Ok("quit".to_string());
    }
    if args.hide {
        return Ok("hide".to_string());
    }
    if args.toggle {
        return Ok("toggle".to_string());
    }
    if args.minimize {
        return Ok("minimize".to_string());
    }
    if args.show {
        return Ok("show".to_string());
    }
    if let Some(ref raw) = args.cmd {
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "show" | "hide" | "minimize" | "toggle" | "quit"
        ) || lower.starts_with("fanmode=")
            || lower.starts_with("fanmax=")
        {
            return Ok(trimmed.to_string());
        }
        return Err(CliError::Usage(format!(
            "Unknown GUI IPC command '{}'. Valid commands: show, hide, minimize, toggle, quit, fanmode=<mode>, fanmax=<0|1>",
            trimmed
        )));
    }
    Ok("show".to_string())
}

pub fn find_gui_binary() -> Option<PathBuf> {
    if let Ok(current_exe) = std::env::current_exe()
        && let Some(parent) = current_exe.parent()
    {
        let sibling = parent.join("omenmon-gui.exe");
        if sibling.is_file() {
            return Some(sibling);
        }
        let dev_candidate = parent.join("../omenmon-gui/omenmon-gui.exe");
        if dev_candidate.is_file() {
            return Some(dev_candidate);
        }
    }

    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("omenmon-gui.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    None
}

fn spawn_gui_detached(gui_path: &PathBuf, minimize: bool) -> CliResult<()> {
    const DETACHED_PROCESS: u32 = 0x00000008;
    let mut proc = Command::new(gui_path);
    if minimize {
        proc.arg("--minimize");
    }
    proc.creation_flags(DETACHED_PROCESS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    proc.spawn().map_err(|e| {
        CliError::Task(format!(
            "Failed to launch OmenMon GUI at {}: {}",
            gui_path.display(),
            e
        ))
    })?;
    Ok(())
}

/// C# no-args parity helper: tries to wake an already-running GUI via `OmenMon_GUI_IPC`,
/// otherwise launches sibling `omenmon-gui.exe`. Returns `false` if GUI is absent/headless.
pub fn try_launch_or_wake_gui(ctx: &mut CliContext) -> bool {
    if matches!(
        send_ipc_command(&ctx.gui_pipe_name, "show"),
        Ok(IpcSendStatus::AckOk)
    ) {
        return true;
    }

    if let Some(gui_path) = find_gui_binary()
        && spawn_gui_detached(&gui_path, false).is_ok()
    {
        return true;
    }

    false
}

pub fn execute_gui_command(ctx: &mut CliContext, args: &GuiArgs) -> CliResult<Value> {
    let cmd = resolve_ipc_verb(args)?;

    match send_ipc_command(&ctx.gui_pipe_name, &cmd)? {
        IpcSendStatus::AckOk => {
            if !ctx.json {
                writeln!(
                    ctx.out,
                    "OmenMon GUI acknowledged IPC command '{}' (OK).",
                    cmd
                )?;
            }
            return Ok(json!({
                "action": "ipc",
                "command": cmd,
                "ack": "OK",
            }));
        }
        IpcSendStatus::AckOther(reply) => {
            return Err(CliError::Task(format!(
                "OmenMon GUI returned unexpected IPC acknowledgement '{}' for '{}'",
                reply, cmd
            )));
        }
        IpcSendStatus::NotRunning => {}
    }

    // Commands that only make sense for a running instance
    if cmd == "quit" || cmd == "hide" {
        if !ctx.json {
            writeln!(ctx.out, "OmenMon GUI is not currently running.")?;
        }
        return Ok(json!({
            "action": "noop",
            "command": cmd,
            "running": false,
        }));
    }

    let gui_path = find_gui_binary().ok_or_else(|| {
        CliError::Task(
            "omenmon-gui.exe binary not found next to omenmon.exe or on PATH.".into(),
        )
    })?;

    spawn_gui_detached(&gui_path, args.minimize || cmd == "minimize")?;

    if !ctx.json {
        writeln!(ctx.out, "Launched OmenMon GUI: {}", gui_path.display())?;
    }

    Ok(json!({
        "action": "launched",
        "command": cmd,
        "path": gui_path.display().to_string(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{MockTaskBackend, SharedBuffer};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows::Win32::Storage::FileSystem::{
        FlushFileBuffers, ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES,
    };
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_MESSAGE,
        PIPE_TYPE_MESSAGE, PIPE_WAIT,
    };

    static PIPE_SEQ: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn test_gui_ipc_all_seven_verbs_and_ok_ack() {
        let id = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pipe_name = format!(
            r"\\.\pipe\OmenMon_CLI_Test_{}_{}",
            std::process::id(),
            id
        );
        let received = Arc::new(Mutex::new(Vec::<String>::new()));
        let rx_clone = received.clone();
        let srv_pipe = pipe_name.clone();

        let verbs = [
            "show",
            "hide",
            "minimize",
            "toggle",
            "fanmode=performance",
            "fanmax=1",
            "quit",
        ];
        let expected_count = verbs.len();

        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let wide: Vec<u16> = srv_pipe.encode_utf16().chain(std::iter::once(0)).collect();
            let handle = unsafe {
                CreateNamedPipeW(
                    PCWSTR(wide.as_ptr()),
                    FILE_FLAGS_AND_ATTRIBUTES(0x00000003), // PIPE_ACCESS_DUPLEX
                    PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                    1,
                    512,
                    512,
                    0,
                    None,
                )
            };
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            let _ = ready_tx.send(());

            for _ in 0..expected_count {
                let _ = unsafe { ConnectNamedPipe(handle, None) };
                let mut buf = [0u8; 256];
                let mut read = 0u32;
                let ok = unsafe { ReadFile(handle, Some(&mut buf), Some(&mut read), None).is_ok() };
                if ok && read > 0 {
                    let s = String::from_utf8_lossy(&buf[..read as usize])
                        .trim()
                        .to_string();
                    rx_clone.lock().unwrap().push(s);
                    let mut written = 0u32;
                    let _ = unsafe { WriteFile(handle, Some(b"OK\n"), Some(&mut written), None) };
                    let _ = unsafe { FlushFileBuffers(handle) };
                }
                let _ = unsafe { DisconnectNamedPipe(handle) };
            }
            let _ = unsafe { CloseHandle(handle) };
        });

        ready_rx.recv().unwrap();

        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_gui_pipe_name(&pipe_name)
        .with_json(true);

        for verb in verbs {
            let val = execute_gui_command(
                &mut ctx,
                &GuiArgs {
                    cmd: Some(verb.to_string()),
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(val["ack"], "OK");
            assert_eq!(val["command"], verb);
        }

        server.join().unwrap();
        let got = received.lock().unwrap().clone();
        assert_eq!(
            got,
            verbs.iter().map(|s| s.to_string()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_gui_ipc_handles_pipe_busy_with_wait_retry() {
        let id = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pipe_name = format!(
            r"\\.\pipe\OmenMon_CLI_Busy_{}_{}",
            std::process::id(),
            id
        );
        let srv_pipe = pipe_name.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();

        // Single-instance pipe server serving 2 clients sequentially; holds first connection briefly
        // so the 2nd concurrent client hits ERROR_PIPE_BUSY and must retry via WaitNamedPipeW.
        let server = std::thread::spawn(move || {
            let wide: Vec<u16> = srv_pipe.encode_utf16().chain(std::iter::once(0)).collect();
            let handle = unsafe {
                CreateNamedPipeW(
                    PCWSTR(wide.as_ptr()),
                    FILE_FLAGS_AND_ATTRIBUTES(0x00000003),
                    PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                    1,
                    512,
                    512,
                    0,
                    None,
                )
            };
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            let _ = ready_tx.send(());

            for i in 0..2 {
                let _ = unsafe { ConnectNamedPipe(handle, None) };
                if i == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(80));
                }
                let mut buf = [0u8; 64];
                let mut read = 0u32;
                let _ = unsafe { ReadFile(handle, Some(&mut buf), Some(&mut read), None) };
                let mut written = 0u32;
                let _ = unsafe { WriteFile(handle, Some(b"OK\n"), Some(&mut written), None) };
                let _ = unsafe { FlushFileBuffers(handle) };
                let _ = unsafe { DisconnectNamedPipe(handle) };
            }
            let _ = unsafe { CloseHandle(handle) };
        });

        ready_rx.recv().unwrap();

        let p1 = pipe_name.clone();
        let t1 = std::thread::spawn(move || send_ipc_command(&p1, "show").unwrap());
        std::thread::sleep(std::time::Duration::from_millis(15));
        let r2 = send_ipc_command(&pipe_name, "toggle").unwrap();
        let r1 = t1.join().unwrap();
        server.join().unwrap();

        assert_eq!(r1, IpcSendStatus::AckOk);
        assert_eq!(r2, IpcSendStatus::AckOk);
    }
}
