use crate::args::GuiArgs;
use crate::commands::CliContext;
use crate::error::{CliError, CliResult};
use serde_json::{Value, json};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_MORE_DATA,
    ERROR_PIPE_BUSY, ERROR_PIPE_NOT_CONNECTED, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_READ,
    FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING, ReadFile, SECURITY_ANONYMOUS,
    SECURITY_SQOS_PRESENT, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::WaitNamedPipeW;
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
use windows::core::PCWSTR;

pub const DEFAULT_GUI_IPC_PIPE: &str = r"\\.\pipe\OmenMon_GUI_IPC";
const PIPE_WAIT_TIMEOUT_MS: u32 = 300;
const PIPE_BUSY_MAX_RETRIES: usize = 5;
const PIPE_NOT_FOUND_MAX_RETRIES: usize = 5;
const PIPE_NOT_FOUND_RETRY_DELAY: Duration = Duration::from_millis(30);
const IPC_IO_TIMEOUT: Duration = Duration::from_secs(2);
const IPC_MAX_REPLY_BYTES: usize = 512;
const POST_LAUNCH_IPC_WAIT_TOTAL: Duration = Duration::from_secs(3);
const POST_LAUNCH_IPC_POLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcSendStatus {
    AckOk,
    AckOther(String),
    NotRunning,
}

struct OwnedHandle(HANDLE);

impl OwnedHandle {
    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn create_manual_reset_event() -> CliResult<OwnedHandle> {
    let h = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
        .map_err(|e| CliError::Task(format!("Failed to create IPC overlapped event: {}", e)))?;
    if h.is_invalid() || h.0.is_null() {
        return Err(CliError::Task(
            "CreateEventW returned invalid handle".into(),
        ));
    }
    Ok(OwnedHandle(h))
}

fn remaining_timeout_ms(deadline: Instant) -> u32 {
    let rem = deadline.saturating_duration_since(Instant::now());
    rem.as_millis().min(u128::from(u32::MAX - 1)) as u32
}

fn write_all_overlapped(
    pipe: HANDLE,
    event: HANDLE,
    mut buf: &[u8],
    deadline: Instant,
) -> CliResult<()> {
    while !buf.is_empty() {
        let timeout_ms = remaining_timeout_ms(deadline);
        if timeout_ms == 0 {
            return Err(CliError::Task("Timed out writing to GUI IPC pipe".into()));
        }

        unsafe {
            let _ = ResetEvent(event);
        }
        let mut overlapped = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let mut written: u32 = 0;

        let res = unsafe { WriteFile(pipe, Some(buf), Some(&mut written), Some(&mut overlapped)) };
        let n = match res {
            Ok(()) => written as usize,
            Err(e) if WIN32_ERROR::from_error(&e) == Some(ERROR_IO_PENDING) => {
                let wait = unsafe { WaitForSingleObject(event, timeout_ms) };
                if wait != WAIT_OBJECT_0 {
                    unsafe {
                        let _ = CancelIoEx(pipe, Some(&overlapped));
                        let mut dummy: u32 = 0;
                        let _ = GetOverlappedResult(pipe, &overlapped, &mut dummy, true);
                    }
                    return Err(CliError::Task("Timed out writing to GUI IPC pipe".into()));
                }
                let mut completed: u32 = 0;
                unsafe { GetOverlappedResult(pipe, &overlapped, &mut completed, false) }.map_err(
                    |err| CliError::Task(format!("GUI IPC write completion failed: {}", err)),
                )?;
                completed as usize
            }
            Err(e) => {
                return Err(CliError::Task(format!("GUI IPC write failed: {}", e)));
            }
        };

        if n == 0 {
            return Err(CliError::Task(
                "GUI IPC pipe closed unexpectedly during write".into(),
            ));
        }
        buf = &buf[n.min(buf.len())..];
    }
    Ok(())
}

fn read_reply_overlapped(
    pipe: HANDLE,
    event: HANDLE,
    max_bytes: usize,
    deadline: Instant,
) -> CliResult<Vec<u8>> {
    let mut reply = Vec::new();
    let mut chunk = [0u8; IPC_MAX_REPLY_BYTES + 1];

    loop {
        let timeout_ms = remaining_timeout_ms(deadline);
        if timeout_ms == 0 {
            return Err(CliError::Task(
                "Timed out waiting for GUI IPC acknowledgement".into(),
            ));
        }

        // Read up to 1 byte past max_bytes so oversized streams without a newline are detected.
        let allowed = max_bytes.saturating_add(1).saturating_sub(reply.len());
        if allowed == 0 {
            return Err(CliError::Task(format!(
                "GUI IPC reply exceeded maximum length ({} bytes)",
                max_bytes
            )));
        }
        let read_len = allowed.min(chunk.len());

        unsafe {
            let _ = ResetEvent(event);
        }
        let mut overlapped = OVERLAPPED {
            hEvent: event,
            ..Default::default()
        };
        let mut bytes_read: u32 = 0;

        let res = unsafe {
            ReadFile(
                pipe,
                Some(&mut chunk[..read_len]),
                Some(&mut bytes_read),
                Some(&mut overlapped),
            )
        };

        let (n, more_data) = match res {
            Ok(()) => (bytes_read as usize, false),
            Err(e) if WIN32_ERROR::from_error(&e) == Some(ERROR_MORE_DATA) => {
                (bytes_read as usize, true)
            }
            Err(e)
                if matches!(
                    WIN32_ERROR::from_error(&e),
                    Some(ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED)
                ) =>
            {
                break;
            }
            Err(e) if WIN32_ERROR::from_error(&e) == Some(ERROR_IO_PENDING) => {
                let wait = unsafe { WaitForSingleObject(event, timeout_ms) };
                if wait != WAIT_OBJECT_0 {
                    unsafe {
                        let _ = CancelIoEx(pipe, Some(&overlapped));
                        let mut dummy: u32 = 0;
                        let _ = GetOverlappedResult(pipe, &overlapped, &mut dummy, true);
                    }
                    return Err(CliError::Task(
                        "Timed out waiting for GUI IPC acknowledgement".into(),
                    ));
                }
                let mut completed: u32 = 0;
                match unsafe { GetOverlappedResult(pipe, &overlapped, &mut completed, false) } {
                    Ok(()) => (completed as usize, false),
                    Err(err) if WIN32_ERROR::from_error(&err) == Some(ERROR_MORE_DATA) => {
                        (completed as usize, true)
                    }
                    Err(err)
                        if matches!(
                            WIN32_ERROR::from_error(&err),
                            Some(ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED)
                        ) =>
                    {
                        break;
                    }
                    Err(err) => {
                        return Err(CliError::Task(format!(
                            "GUI IPC read completion failed: {}",
                            err
                        )));
                    }
                }
            }
            Err(e) => {
                return Err(CliError::Task(format!("GUI IPC read failed: {}", e)));
            }
        };

        if n == 0 && !more_data {
            break;
        }

        let slice = &chunk[..n.min(read_len)];
        if let Some(nl_pos) = slice.iter().position(|&b| b == b'\n') {
            let upto = &slice[..=nl_pos];
            if reply.len().saturating_add(upto.len()) > max_bytes {
                return Err(CliError::Task(format!(
                    "GUI IPC reply exceeded maximum length ({} bytes)",
                    max_bytes
                )));
            }
            reply.extend_from_slice(upto);
            break;
        }

        reply.extend_from_slice(slice);
        if reply.len() > max_bytes || (more_data && reply.len() >= max_bytes) {
            return Err(CliError::Task(format!(
                "GUI IPC reply exceeded maximum length ({} bytes)",
                max_bytes
            )));
        }
    }

    Ok(reply)
}

/// Sends a single IPC verb over a Win32 duplex named pipe opened via `CreateFileW`
/// with `SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS` (preventing elevated token
/// impersonation by a squatted pipe), bounded overlapped read/write timeouts, and
/// a strict maximum reply length.
pub fn send_ipc_command(pipe_name: &str, cmd: &str) -> CliResult<IpcSendStatus> {
    send_ipc_command_with_options(pipe_name, cmd, IPC_IO_TIMEOUT, IPC_MAX_REPLY_BYTES, true)
}

#[cfg(test)]
fn send_ipc_command_with_limits(
    pipe_name: &str,
    cmd: &str,
    io_timeout: Duration,
    max_reply_bytes: usize,
) -> CliResult<IpcSendStatus> {
    send_ipc_command_with_options(pipe_name, cmd, io_timeout, max_reply_bytes, true)
}

fn send_ipc_command_with_options(
    pipe_name: &str,
    cmd: &str,
    io_timeout: Duration,
    max_reply_bytes: usize,
    retry_not_found: bool,
) -> CliResult<IpcSendStatus> {
    let pipe_wide: Vec<u16> = pipe_name.encode_utf16().chain(std::iter::once(0)).collect();
    let open_flags = FILE_FLAGS_AND_ATTRIBUTES(
        FILE_FLAG_OVERLAPPED.0 | SECURITY_SQOS_PRESENT.0 | SECURITY_ANONYMOUS.0,
    );

    let mut busy_retries = 0usize;
    let mut not_found_retries = 0usize;

    loop {
        let open_res = unsafe {
            CreateFileW(
                PCWSTR(pipe_wide.as_ptr()),
                FILE_GENERIC_READ.0 | FILE_GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                open_flags,
                None,
            )
        };

        match open_res {
            Ok(handle) if !handle.is_invalid() && handle != INVALID_HANDLE_VALUE => {
                let pipe = OwnedHandle(handle);
                let event = create_manual_reset_event()?;
                let deadline = Instant::now() + io_timeout;

                let payload = format!("{}\n", cmd.trim());
                write_all_overlapped(pipe.raw(), event.raw(), payload.as_bytes(), deadline)?;
                let raw_reply =
                    read_reply_overlapped(pipe.raw(), event.raw(), max_reply_bytes, deadline)?;

                if raw_reply.is_empty() {
                    return Ok(IpcSendStatus::AckOther(String::new()));
                }
                let reply = String::from_utf8_lossy(&raw_reply);
                if reply == "OK\n" || reply.trim().eq_ignore_ascii_case("OK") {
                    return Ok(IpcSendStatus::AckOk);
                }
                return Ok(IpcSendStatus::AckOther(reply.trim().to_string()));
            }
            Ok(_) => return Ok(IpcSendStatus::NotRunning),
            Err(e) if WIN32_ERROR::from_error(&e) == Some(ERROR_PIPE_BUSY) => {
                if busy_retries >= PIPE_BUSY_MAX_RETRIES {
                    return Err(CliError::Task(format!(
                        "GUI IPC pipe '{}' remained busy after {} retries",
                        pipe_name, PIPE_BUSY_MAX_RETRIES
                    )));
                }
                busy_retries += 1;
                let waited =
                    unsafe { WaitNamedPipeW(PCWSTR(pipe_wide.as_ptr()), PIPE_WAIT_TIMEOUT_MS) };
                if !waited.as_bool() {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            Err(e) if WIN32_ERROR::from_error(&e) == Some(ERROR_FILE_NOT_FOUND) => {
                // Retry brief ERROR_FILE_NOT_FOUND windows (~150 ms) that can occur between
                // sequential multi-verb IPC calls while the GUI server re-arms the pipe instance.
                if retry_not_found && not_found_retries < PIPE_NOT_FOUND_MAX_RETRIES {
                    not_found_retries += 1;
                    std::thread::sleep(PIPE_NOT_FOUND_RETRY_DELAY);
                    continue;
                }
                return Ok(IpcSendStatus::NotRunning);
            }
            Err(e) => {
                return Err(CliError::Task(format!(
                    "Failed to connect to GUI IPC pipe '{}': {}",
                    pipe_name, e
                )));
            }
        }
    }
}

fn is_post_launch_ipc_verb(cmd: &str) -> bool {
    let lower = cmd.trim().to_ascii_lowercase();
    lower == "key" || lower.starts_with("fanmode=") || lower.starts_with("fanmax=")
}

fn resolve_ipc_verbs(args: &GuiArgs) -> CliResult<Vec<String>> {
    let mut cmds = Vec::new();
    if let Some(ref mode) = args.fanmode {
        let trimmed = mode.trim();
        if trimmed.is_empty() {
            return Err(CliError::Usage(
                "GUI --fanmode value must not be empty".into(),
            ));
        }
        cmds.push(format!("fanmode={}", trimmed));
    }
    if let Some(max) = args.fanmax {
        cmds.push(format!("fanmax={}", if max { 1 } else { 0 }));
    }
    if args.key {
        cmds.push("key".to_string());
    }
    if args.quit {
        cmds.push("quit".to_string());
    } else if args.hide {
        cmds.push("hide".to_string());
    } else if args.toggle {
        cmds.push("toggle".to_string());
    } else if args.minimize {
        cmds.push("minimize".to_string());
    } else if args.show {
        cmds.push("show".to_string());
    }
    if let Some(ref raw) = args.cmd {
        let trimmed = raw.trim();
        let lower = trimmed.to_ascii_lowercase();
        let normalized = if lower == "omenkey" { "key" } else { trimmed };
        if matches!(
            lower.as_str(),
            "show" | "hide" | "minimize" | "toggle" | "quit" | "key" | "omenkey"
        ) || lower.starts_with("fanmode=")
            || lower.starts_with("fanmax=")
        {
            if !cmds.iter().any(|c| c.eq_ignore_ascii_case(normalized)) {
                cmds.push(normalized.to_string());
            }
        } else {
            return Err(CliError::Usage(format!(
                "Unknown GUI IPC command '{}'. Valid commands: show, hide, minimize, toggle, quit, key, fanmode=<mode>, fanmax=<0|1>",
                trimmed
            )));
        }
    }
    if cmds.is_empty() {
        cmds.push("show".to_string());
    }
    Ok(cmds)
}

/// Resolves ONLY the trusted sibling `omenmon-gui.exe` beside `exe_path`.
/// Never searches `PATH` or parent directories so an elevated CLI cannot be hijacked.
pub(crate) fn find_gui_binary_beside(exe_path: &Path) -> Option<PathBuf> {
    let parent = exe_path.parent()?;
    let sibling = parent.join("omenmon-gui.exe");
    if sibling.is_file() {
        Some(sibling)
    } else {
        None
    }
}

pub fn find_gui_binary() -> Option<PathBuf> {
    let current_exe = std::env::current_exe().ok()?;
    find_gui_binary_beside(&current_exe)
}

fn spawn_gui_detached(gui_path: &Path, minimize: bool) -> CliResult<()> {
    const DETACHED_PROCESS: u32 = 0x0000_0008;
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
/// otherwise launches trusted sibling `omenmon-gui.exe`. Returns `false` if GUI is absent/headless.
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

fn launch_gui(_ctx: &mut CliContext, minimize: bool) -> CliResult<PathBuf> {
    #[cfg(test)]
    if let Some(ref mut launcher) = _ctx.gui_launcher {
        return launcher(minimize);
    }

    let gui_path = find_gui_binary().ok_or_else(|| {
        CliError::Task("Trusted sibling omenmon-gui.exe not found next to omenmon.exe.".into())
    })?;
    spawn_gui_detached(&gui_path, minimize)?;
    Ok(gui_path)
}

fn wait_and_apply_post_launch_ipc(
    ctx: &mut CliContext,
    pending_cmds: &[String],
    max_wait: Duration,
    poll_interval: Duration,
) -> CliResult<bool> {
    let start = ctx.clock.now();
    let deadline = start.checked_add(max_wait);

    let mut applied_idx = 0usize;
    loop {
        while applied_idx < pending_cmds.len() {
            let cmd = &pending_cmds[applied_idx];
            // Only retry transient ERROR_FILE_NOT_FOUND once we know the server is alive
            // (applied_idx > 0); while waiting for initial startup, the outer poll loop handles retries.
            let retry_nf = applied_idx > 0;
            match send_ipc_command_with_options(
                &ctx.gui_pipe_name,
                cmd,
                IPC_IO_TIMEOUT,
                IPC_MAX_REPLY_BYTES,
                retry_nf,
            )? {
                IpcSendStatus::AckOk => {
                    applied_idx += 1;
                }
                IpcSendStatus::AckOther(reply) => {
                    return Err(CliError::Task(format!(
                        "OmenMon GUI returned unexpected IPC acknowledgement '{}' for '{}'",
                        reply, cmd
                    )));
                }
                IpcSendStatus::NotRunning => break,
            }
        }

        if applied_idx == pending_cmds.len() {
            return Ok(true);
        }

        if let Some(end) = deadline {
            let now = ctx.clock.now();
            if now >= end {
                return Ok(false);
            }
            let step = poll_interval.min(end.saturating_duration_since(now));
            ctx.clock.sleep(step);
        } else {
            return Ok(false);
        }
    }
}

pub fn execute_gui_command(ctx: &mut CliContext, args: &GuiArgs) -> CliResult<Value> {
    let cmds = resolve_ipc_verbs(args)?;
    let primary_cmd = cmds[0].clone();

    match send_ipc_command(&ctx.gui_pipe_name, &primary_cmd)? {
        IpcSendStatus::AckOk => {
            for extra in &cmds[1..] {
                match send_ipc_command(&ctx.gui_pipe_name, extra)? {
                    IpcSendStatus::AckOk => {}
                    IpcSendStatus::AckOther(reply) => {
                        return Err(CliError::Task(format!(
                            "OmenMon GUI returned unexpected IPC acknowledgement '{}' for '{}'",
                            reply, extra
                        )));
                    }
                    IpcSendStatus::NotRunning => {
                        return Err(CliError::Task(format!(
                            "OmenMon GUI IPC disconnected before applying '{}'",
                            extra
                        )));
                    }
                }
            }
            if !ctx.json {
                writeln!(
                    ctx.out,
                    "OmenMon GUI acknowledged IPC command{} (OK).",
                    if cmds.len() == 1 {
                        format!(" '{}'", primary_cmd)
                    } else {
                        format!("s '{}'", cmds.join("', '"))
                    }
                )?;
            }
            return Ok(json!({
                "action": "ipc",
                "command": primary_cmd,
                "commands": cmds,
                "ack": "OK",
            }));
        }
        IpcSendStatus::AckOther(reply) => {
            return Err(CliError::Task(format!(
                "OmenMon GUI returned unexpected IPC acknowledgement '{}' for '{}'",
                reply, primary_cmd
            )));
        }
        IpcSendStatus::NotRunning => {}
    }

    // Commands that only make sense for a running instance
    if cmds.iter().all(|c| c == "quit" || c == "hide") {
        if !ctx.json {
            writeln!(ctx.out, "OmenMon GUI is not currently running.")?;
        }
        return Ok(json!({
            "action": "noop",
            "command": primary_cmd,
            "running": false,
        }));
    }

    let minimize = args.minimize || cmds.iter().any(|c| c == "minimize");
    let gui_path = launch_gui(ctx, minimize)?;

    let pending_ipc: Vec<String> = cmds
        .iter()
        .filter(|c| is_post_launch_ipc_verb(c))
        .cloned()
        .collect();

    if !pending_ipc.is_empty() {
        let applied = wait_and_apply_post_launch_ipc(
            ctx,
            &pending_ipc,
            POST_LAUNCH_IPC_WAIT_TOTAL,
            POST_LAUNCH_IPC_POLL_INTERVAL,
        )?;
        if applied {
            if !ctx.json {
                writeln!(
                    ctx.out,
                    "Launched OmenMon GUI ({}) and applied IPC command(s): {}.",
                    gui_path.display(),
                    pending_ipc.join(", ")
                )?;
            }
            return Ok(json!({
                "action": "launched_and_applied",
                "command": primary_cmd,
                "commands": cmds,
                "applied_commands": pending_ipc,
                "ipc_applied": true,
                "path": gui_path.display().to_string(),
            }));
        }

        let warning = format!(
            "Launched OmenMon GUI, but IPC did not become ready within {} ms to apply: {}",
            POST_LAUNCH_IPC_WAIT_TOTAL.as_millis(),
            pending_ipc.join(", ")
        );
        writeln!(ctx.err, "Warning: {}", warning)?;
        if !ctx.json {
            writeln!(ctx.out, "Launched OmenMon GUI: {}", gui_path.display())?;
        }
        return Ok(json!({
            "action": "launched",
            "command": primary_cmd,
            "commands": cmds,
            "pending_commands": pending_ipc,
            "ipc_applied": false,
            "warning": warning,
            "path": gui_path.display().to_string(),
        }));
    }

    if !ctx.json {
        writeln!(ctx.out, "Launched OmenMon GUI: {}", gui_path.display())?;
    }

    Ok(json!({
        "action": "launched",
        "command": primary_cmd,
        "path": gui_path.display().to_string(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::mocks::{InstantClock, MockTaskBackend, SharedBuffer};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;
    use windows::Win32::Storage::FileSystem::FlushFileBuffers;
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_MESSAGE,
        PIPE_TYPE_MESSAGE, PIPE_WAIT,
    };

    static PIPE_SEQ: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn test_gui_ipc_all_seven_verbs_and_ok_ack() {
        let id = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pipe_name = format!(r"\\.\pipe\OmenMon_CLI_Test_{}_{}", std::process::id(), id);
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
                    FILE_FLAGS_AND_ATTRIBUTES(0x0000_0003), // PIPE_ACCESS_DUPLEX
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
        assert_eq!(got, verbs.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    }

    #[test]
    fn test_gui_ipc_handles_pipe_busy_with_wait_retry() {
        let id = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pipe_name = format!(r"\\.\pipe\OmenMon_CLI_Busy_{}_{}", std::process::id(), id);
        let srv_pipe = pipe_name.clone();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();

        let server = std::thread::spawn(move || {
            let wide: Vec<u16> = srv_pipe.encode_utf16().chain(std::iter::once(0)).collect();
            let handle = unsafe {
                CreateNamedPipeW(
                    PCWSTR(wide.as_ptr()),
                    FILE_FLAGS_AND_ATTRIBUTES(0x0000_0003),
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
                    std::thread::sleep(Duration::from_millis(80));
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
        std::thread::sleep(Duration::from_millis(15));
        let r2 = send_ipc_command(&pipe_name, "toggle").unwrap();
        let r1 = t1.join().unwrap();
        server.join().unwrap();

        assert_eq!(r1, IpcSendStatus::AckOk);
        assert_eq!(r2, IpcSendStatus::AckOk);
    }

    #[test]
    fn test_gui_ipc_times_out_on_stalled_server_and_rejects_oversized_reply() {
        // 1. Stalled server never replies -> client times out cleanly without hanging
        let id1 = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pipe1 = format!(r"\\.\pipe\OmenMon_CLI_Stall_{}_{}", std::process::id(), id1);
        let srv1_pipe = pipe1.clone();
        let (ready1_tx, ready1_rx) = std::sync::mpsc::channel();
        let (stop1_tx, stop1_rx) = std::sync::mpsc::channel();

        let srv1 = std::thread::spawn(move || {
            let wide: Vec<u16> = srv1_pipe.encode_utf16().chain(std::iter::once(0)).collect();
            let handle = unsafe {
                CreateNamedPipeW(
                    PCWSTR(wide.as_ptr()),
                    FILE_FLAGS_AND_ATTRIBUTES(0x0000_0003),
                    PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                    1,
                    512,
                    512,
                    0,
                    None,
                )
            };
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            let _ = ready1_tx.send(());
            let _ = unsafe { ConnectNamedPipe(handle, None) };
            let mut buf = [0u8; 64];
            let mut read = 0u32;
            let _ = unsafe { ReadFile(handle, Some(&mut buf), Some(&mut read), None) };
            let _ = stop1_rx.recv_timeout(Duration::from_secs(2));
            let _ = unsafe { DisconnectNamedPipe(handle) };
            let _ = unsafe { CloseHandle(handle) };
        });

        ready1_rx.recv().unwrap();
        let t0 = Instant::now();
        let err = send_ipc_command_with_limits(&pipe1, "show", Duration::from_millis(150), 512)
            .unwrap_err();
        assert!(t0.elapsed() < Duration::from_secs(2));
        assert!(err.to_string().contains("Timed out"), "err={}", err);
        let _ = stop1_tx.send(());
        srv1.join().unwrap();

        // 2. Oversized reply (> max_reply_bytes) rejected cleanly
        let id2 = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pipe2 = format!(r"\\.\pipe\OmenMon_CLI_Big_{}_{}", std::process::id(), id2);
        let srv2_pipe = pipe2.clone();
        let (ready2_tx, ready2_rx) = std::sync::mpsc::channel();
        let (stop2_tx, stop2_rx) = std::sync::mpsc::channel();

        let srv2 = std::thread::spawn(move || {
            let wide: Vec<u16> = srv2_pipe.encode_utf16().chain(std::iter::once(0)).collect();
            let handle = unsafe {
                CreateNamedPipeW(
                    PCWSTR(wide.as_ptr()),
                    FILE_FLAGS_AND_ATTRIBUTES(0x0000_0003),
                    PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                    1,
                    2048,
                    2048,
                    0,
                    None,
                )
            };
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            let _ = ready2_tx.send(());
            let _ = unsafe { ConnectNamedPipe(handle, None) };
            let mut buf = [0u8; 64];
            let mut read = 0u32;
            let _ = unsafe { ReadFile(handle, Some(&mut buf), Some(&mut read), None) };
            let big_reply = vec![b'A'; 1024];
            let mut written = 0u32;
            let _ = unsafe { WriteFile(handle, Some(&big_reply), Some(&mut written), None) };
            let _ = stop2_rx.recv_timeout(Duration::from_secs(2));
            let _ = unsafe { DisconnectNamedPipe(handle) };
            let _ = unsafe { CloseHandle(handle) };
        });

        ready2_rx.recv().unwrap();
        let err_big =
            send_ipc_command_with_limits(&pipe2, "show", Duration::from_secs(1), 512).unwrap_err();
        assert!(
            err_big.to_string().contains("maximum length"),
            "err={}",
            err_big
        );
        let _ = stop2_tx.send(());
        srv2.join().unwrap();
    }

    #[test]
    fn test_find_gui_binary_beside_only_uses_trusted_sibling() {
        let dir = TempDir::new().unwrap();
        let fake_cli = dir.path().join("omenmon.exe");
        std::fs::write(&fake_cli, b"cli").unwrap();

        // No sibling omenmon-gui.exe -> None (never falls back to PATH or ../omenmon-gui)
        assert!(find_gui_binary_beside(&fake_cli).is_none());

        // Sibling present -> resolved
        let sibling_gui = dir.path().join("omenmon-gui.exe");
        std::fs::write(&sibling_gui, b"gui").unwrap();
        assert_eq!(find_gui_binary_beside(&fake_cli), Some(sibling_gui));
    }

    #[test]
    fn test_gui_fresh_launch_forwards_fanmode_and_fanmax_and_reports_timeout() {
        // Case 1: Fresh launch brings up IPC server shortly after launch -> commands forwarded!
        let id = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pipe_name = format!(r"\\.\pipe\OmenMon_CLI_Fwd_{}_{}", std::process::id(), id);
        let received = Arc::new(Mutex::new(Vec::<String>::new()));
        let rx_clone = Arc::clone(&received);
        let srv_pipe = pipe_name.clone();
        let server_slot: Arc<Mutex<Option<std::thread::JoinHandle<()>>>> =
            Arc::new(Mutex::new(None));
        let server_slot_clone = Arc::clone(&server_slot);

        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_gui_pipe_name(&pipe_name)
        .with_json(true)
        .with_gui_launcher(move |_minimize| {
            let p = srv_pipe.clone();
            let rx = Arc::clone(&rx_clone);
            let h = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(60));
                let wide: Vec<u16> = p.encode_utf16().chain(std::iter::once(0)).collect();
                let handle = unsafe {
                    CreateNamedPipeW(
                        PCWSTR(wide.as_ptr()),
                        FILE_FLAGS_AND_ATTRIBUTES(0x0000_0003),
                        PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                        1,
                        512,
                        512,
                        0,
                        None,
                    )
                };
                assert_ne!(handle, INVALID_HANDLE_VALUE);
                for _ in 0..2 {
                    let _ = unsafe { ConnectNamedPipe(handle, None) };
                    let mut buf = [0u8; 128];
                    let mut read = 0u32;
                    if unsafe { ReadFile(handle, Some(&mut buf), Some(&mut read), None).is_ok() }
                        && read > 0
                    {
                        rx.lock().unwrap().push(
                            String::from_utf8_lossy(&buf[..read as usize])
                                .trim()
                                .to_string(),
                        );
                        let mut written = 0u32;
                        let _ =
                            unsafe { WriteFile(handle, Some(b"OK\n"), Some(&mut written), None) };
                        let _ = unsafe { FlushFileBuffers(handle) };
                    }
                    let _ = unsafe { DisconnectNamedPipe(handle) };
                }
                let _ = unsafe { CloseHandle(handle) };
            });
            *server_slot_clone.lock().unwrap() = Some(h);
            Ok(PathBuf::from(r"C:\OmenMon\omenmon-gui.exe"))
        });

        let val = execute_gui_command(
            &mut ctx,
            &GuiArgs {
                fanmode: Some("performance".into()),
                fanmax: Some(true),
                ..Default::default()
            },
        )
        .unwrap();

        if let Some(h) = server_slot.lock().unwrap().take() {
            h.join().unwrap();
        }

        assert_eq!(val["action"], "launched_and_applied");
        assert_eq!(val["ipc_applied"], true);
        assert_eq!(
            *received.lock().unwrap(),
            vec!["fanmode=performance", "fanmax=1"]
        );

        // Case 2: Fresh launch where IPC never binds -> clear warning & ipc_applied = false
        let err_buf = SharedBuffer::new();
        let mut ctx2 = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(err_buf.clone()),
        )
        .with_gui_pipe_name(r"\\.\pipe\OmenMon_CLI_NeverReady_XYZ")
        .with_clock(InstantClock::new())
        .with_json(true)
        .with_gui_launcher(|_| Ok(PathBuf::from(r"C:\OmenMon\omenmon-gui.exe")));

        let val2 = execute_gui_command(
            &mut ctx2,
            &GuiArgs {
                fanmode: Some("quiet".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(val2["ipc_applied"], false);
        assert!(err_buf.as_string().contains("Warning:"));
        assert!(err_buf.as_string().contains("fanmode=quiet"));
    }

    #[test]
    fn test_gui_ipc_key_verb_and_flag_and_transient_not_found_retry() {
        // 1. Verb resolution accepts both `key`, `omenkey`, and `--key`
        assert_eq!(
            resolve_ipc_verbs(&GuiArgs {
                cmd: Some("key".into()),
                ..Default::default()
            })
            .unwrap(),
            vec!["key"]
        );
        assert_eq!(
            resolve_ipc_verbs(&GuiArgs {
                cmd: Some("OmenKey".into()),
                ..Default::default()
            })
            .unwrap(),
            vec!["key"]
        );
        assert_eq!(
            resolve_ipc_verbs(&GuiArgs {
                key: true,
                ..Default::default()
            })
            .unwrap(),
            vec!["key"]
        );

        // 2. Transient ERROR_FILE_NOT_FOUND (~60 ms window before server re-creates pipe) succeeds!
        let id = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pipe_name = format!(
            r"\\.\pipe\OmenMon_CLI_RetryNF_{}_{}",
            std::process::id(),
            id
        );
        let srv_pipe = pipe_name.clone();
        let received = Arc::new(Mutex::new(Vec::<String>::new()));
        let rx_clone = Arc::clone(&received);

        let server = std::thread::spawn(move || {
            // Simulate brief pipe re-arm window where client sees ERROR_FILE_NOT_FOUND first
            std::thread::sleep(Duration::from_millis(60));
            let wide: Vec<u16> = srv_pipe.encode_utf16().chain(std::iter::once(0)).collect();
            let handle = unsafe {
                CreateNamedPipeW(
                    PCWSTR(wide.as_ptr()),
                    FILE_FLAGS_AND_ATTRIBUTES(0x0000_0003),
                    PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                    1,
                    512,
                    512,
                    0,
                    None,
                )
            };
            assert_ne!(handle, INVALID_HANDLE_VALUE);
            let _ = unsafe { ConnectNamedPipe(handle, None) };
            let mut buf = [0u8; 128];
            let mut read = 0u32;
            if unsafe { ReadFile(handle, Some(&mut buf), Some(&mut read), None).is_ok() }
                && read > 0
            {
                rx_clone.lock().unwrap().push(
                    String::from_utf8_lossy(&buf[..read as usize])
                        .trim()
                        .to_string(),
                );
                let mut written = 0u32;
                let _ = unsafe { WriteFile(handle, Some(b"OK\n"), Some(&mut written), None) };
                let _ = unsafe { FlushFileBuffers(handle) };
            }
            let _ = unsafe { DisconnectNamedPipe(handle) };
            let _ = unsafe { CloseHandle(handle) };
        });

        let mut ctx = CliContext::mock(
            MockTaskBackend::new(),
            Box::new(SharedBuffer::new()),
            Box::new(SharedBuffer::new()),
        )
        .with_gui_pipe_name(&pipe_name)
        .with_json(true);

        let val = execute_gui_command(
            &mut ctx,
            &GuiArgs {
                key: true,
                ..Default::default()
            },
        )
        .unwrap();
        server.join().unwrap();

        assert_eq!(val["action"], "ipc");
        assert_eq!(val["command"], "key");
        assert_eq!(val["ack"], "OK");
        assert_eq!(*received.lock().unwrap(), vec!["key"]);
    }
}
