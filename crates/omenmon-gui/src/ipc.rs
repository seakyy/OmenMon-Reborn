use omenmon_core::os::security::{OwnedSecurityAttributes, SDDL_ADMIN_ONLY_PIPE};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{debug, warn};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, ERROR_MORE_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    ReadFile, SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_MESSAGE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PIPE_WAIT, WaitNamedPipeW,
};
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::core::PCWSTR;

/// Default Win32 named pipe path for GUI IPC commands.
pub const IPC_PIPE_NAME: &str = r"\\.\pipe\OmenMon_GUI_IPC";

const PIPE_BUFFER_SIZE: u32 = 1024;
const MAX_IPC_INSTANCES: u32 = 8;
const MAX_IPC_REQUEST_BYTES: usize = 512;
const IO_TIMEOUT_MS: u32 = 1000;
const CLIENT_DRAIN_TIMEOUT_MS: u32 = 150;
const PIPE_CONNECT_WAIT_MS: u32 = 250;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcCommand {
    Show,
    Hide,
    Toggle,
    Minimize,
    Quit,
    OmenKey,
    SetFanMode(String),
    SetFanMax(bool),
    Unknown(String),
}

impl IpcCommand {
    pub fn parse(s: &str) -> Self {
        let trimmed = s.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower == "show" {
            Self::Show
        } else if lower == "hide" {
            Self::Hide
        } else if lower == "toggle" {
            Self::Toggle
        } else if lower == "minimize" {
            Self::Minimize
        } else if lower == "quit" || lower == "exit" {
            Self::Quit
        } else if lower == "key" || lower == "omenkey" {
            Self::OmenKey
        } else if lower.starts_with("fanmode=") || lower.starts_with("fanmode ") {
            let mode = trimmed[8..].trim();
            if mode.is_empty() {
                Self::Unknown(trimmed.to_string())
            } else {
                Self::SetFanMode(mode.to_string())
            }
        } else if let Some(val) = lower.strip_prefix("fanmax=") {
            match val.trim() {
                "on" | "1" | "true" => Self::SetFanMax(true),
                "off" | "0" | "false" => Self::SetFanMax(false),
                _ => Self::Unknown(trimmed.to_string()),
            }
        } else {
            Self::Unknown(trimmed.to_string())
        }
    }
}

/// Sanitizes untrusted client strings echoed in `ERR:` replies to prevent CRLF response splitting
/// or unbounded log/reply expansion.
fn sanitize_ipc_echo(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_control()).take(64).collect()
}

struct OwnedHandle(HANDLE);

// SAFETY: Win32 kernel pipe and event handles are process-wide and safe to move across threads.
unsafe impl Send for OwnedHandle {}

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

struct IpcRuntime {
    stop_event: OwnedHandle,
    worker: Option<JoinHandle<()>>,
}

/// Production Win32 Named Pipe IPC server for controlling the running GUI instance.
///
/// Hardened with `PIPE_REJECT_REMOTE_CLIENTS`, bounded overlapped reads/writes (no blocking
/// `FlushFileBuffers` deadlock against non-reading clients), `ERROR_MORE_DATA` rejection,
/// sanitized `ERR:` replies, and immediate `stop()` cancellation via `CancelIoEx`.
pub struct IpcServer {
    pipe_name: String,
    running: Arc<AtomicBool>,
    runtime: Mutex<Option<IpcRuntime>>,
}

impl IpcServer {
    /// Starts an IPC server on the default `\\.\pipe\OmenMon_GUI_IPC` pipe.
    pub fn start<F>(handler: F) -> Self
    where
        F: Fn(IpcCommand) + Send + Sync + 'static,
    {
        Self::with_pipe_name(IPC_PIPE_NAME, handler)
    }

    /// Starts an IPC server on a configurable pipe name (isolated for E2E / unit tests).
    ///
    /// Creates the first named-pipe instance synchronously before returning so clients
    /// can connect immediately without racing background thread startup.
    pub fn with_pipe_name<F>(pipe_name: impl Into<String>, handler: F) -> Self
    where
        F: Fn(IpcCommand) + Send + Sync + 'static,
    {
        let pipe_name = normalize_pipe_name(pipe_name.into());
        let running = Arc::new(AtomicBool::new(true));

        let first_pipe = match create_duplex_overlapped_pipe(&pipe_name, true) {
            Ok(p) => Some(p),
            Err(e) => {
                warn!(
                    "Initial CreateNamedPipeW({}, FILE_FLAG_FIRST_PIPE_INSTANCE) failed: {}",
                    pipe_name, e
                );
                running.store(false, Ordering::SeqCst);
                return Self {
                    pipe_name,
                    running,
                    runtime: Mutex::new(None),
                };
            }
        };
        let Ok(stop_event) = create_manual_reset_event() else {
            running.store(false, Ordering::SeqCst);
            return Self {
                pipe_name,
                running,
                runtime: Mutex::new(None),
            };
        };
        let Ok(io_event) = create_manual_reset_event() else {
            running.store(false, Ordering::SeqCst);
            return Self {
                pipe_name,
                running,
                runtime: Mutex::new(None),
            };
        };

        let stop_raw = stop_event.raw().0 as usize;
        let running_clone = Arc::clone(&running);
        let pipe_name_clone = pipe_name.clone();

        let worker = thread::Builder::new()
            .name("omenmon-gui-ipc".into())
            .spawn(move || {
                let stop_handle = HANDLE(stop_raw as *mut std::ffi::c_void);
                ipc_accept_loop(
                    &pipe_name_clone,
                    first_pipe,
                    io_event,
                    stop_handle,
                    running_clone,
                    handler,
                );
            })
            .ok();

        if worker.is_none() {
            running.store(false, Ordering::SeqCst);
        }

        Self {
            pipe_name,
            running,
            runtime: Mutex::new(Some(IpcRuntime { stop_event, worker })),
        }
    }

    pub fn pipe_name(&self) -> &str {
        &self.pipe_name
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Signals the overlapped accept loop to exit immediately and joins the worker thread.
    pub fn stop(&self) {
        let mut rt_opt = {
            let mut guard = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            self.running.store(false, Ordering::SeqCst);
            if let Some(ref rt) = *guard {
                unsafe {
                    let _ = SetEvent(rt.stop_event.raw());
                }
            }
            guard.take()
        };

        if let Some(ref mut rt) = rt_opt
            && let Some(handle) = rt.worker.take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Sends a single command line to an `IpcServer` pipe using `SECURITY_SQOS_PRESENT |
/// SECURITY_ANONYMOUS` (preventing pipe-squatter impersonation) and bounded overlapped I/O.
pub fn send_ipc_command(pipe_name: &str, cmd_str: &str) -> std::io::Result<String> {
    let full_name = normalize_pipe_name(pipe_name.to_string());
    let wide = to_wide_null(&full_name);

    let flags = FILE_FLAGS_AND_ATTRIBUTES(
        FILE_FLAG_OVERLAPPED.0 | SECURITY_SQOS_PRESENT.0 | SECURITY_ANONYMOUS.0,
    );
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            flags,
            None,
        )
    }
    .map_err(|_| std::io::Error::last_os_error())?;

    let pipe = OwnedHandle(handle);
    let io_event = create_manual_reset_event()?;
    let stop_event = create_manual_reset_event()?;

    let msg = format!("{}\n", cmd_str.trim());
    if !write_pipe_overlapped(
        pipe.raw(),
        io_event.raw(),
        stop_event.raw(),
        msg.as_bytes(),
        IO_TIMEOUT_MS,
    ) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "IPC write timed out or failed",
        ));
    }

    let mut resp = [0u8; 512];
    match read_pipe_overlapped(
        pipe.raw(),
        io_event.raw(),
        stop_event.raw(),
        &mut resp,
        IO_TIMEOUT_MS,
    ) {
        ReadOutcome::Data(n) => Ok(String::from_utf8_lossy(&resp[..n]).into_owned()),
        ReadOutcome::TooLong => Ok(String::from_utf8_lossy(&resp).into_owned()),
        ReadOutcome::Failed => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "IPC response read timed out or failed",
        )),
    }
}

enum ReadOutcome {
    Data(usize),
    TooLong,
    Failed,
}

fn ipc_accept_loop<F>(
    pipe_name: &str,
    first_pipe: Option<OwnedHandle>,
    io_event: OwnedHandle,
    stop_event: HANDLE,
    running: Arc<AtomicBool>,
    handler: F,
) where
    F: Fn(IpcCommand) + Send + Sync + 'static,
{
    // Reuse a persistent named-pipe handle across `DisconnectNamedPipe` -> `ConnectNamedPipe`
    // cycles so there is NEVER a zero-instance gap (`ERROR_FILE_NOT_FOUND`) between sequential
    // client requests. Only recreate the handle if an unrecoverable pipe error occurs.
    let mut active_pipe = first_pipe;
    let mut create_backoff_ms: u32 = 50;

    while running.load(Ordering::SeqCst) {
        if active_pipe.is_none() {
            match create_duplex_overlapped_pipe(pipe_name, false) {
                Ok(p) => {
                    create_backoff_ms = 50;
                    active_pipe = Some(p);
                }
                Err(e) => {
                    warn!(
                        "CreateNamedPipeW({}) failed ({}); backing off {}ms",
                        pipe_name, e, create_backoff_ms
                    );
                    let wait = unsafe { WaitForSingleObject(stop_event, create_backoff_ms) };
                    if wait == WAIT_OBJECT_0 {
                        break;
                    }
                    create_backoff_ms = (create_backoff_ms.saturating_mul(2)).min(500);
                    continue;
                }
            }
        }

        if !running.load(Ordering::SeqCst) {
            break;
        }

        let Some(pipe_ref) = active_pipe.as_ref() else {
            continue;
        };
        let pipe_raw = pipe_ref.raw();

        let _ = unsafe { ResetEvent(io_event.raw()) };
        let mut ov = OVERLAPPED {
            hEvent: io_event.raw(),
            ..Default::default()
        };

        let connect_res = unsafe { ConnectNamedPipe(pipe_raw, Some(&mut ov)) };
        let (connected, fatal_pipe_err) = match connect_res {
            Ok(()) => (true, false),
            Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => (true, false),
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                let handles = [io_event.raw(), stop_event];
                let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                if wait == WAIT_OBJECT_0 {
                    let mut transferred = 0u32;
                    match unsafe { GetOverlappedResult(pipe_raw, &ov, &mut transferred, false) } {
                        Ok(()) => (true, false),
                        Err(_) => (false, true),
                    }
                } else {
                    // Stop signaled: cancel pending ConnectNamedPipe before `ov` leaves the stack.
                    let _ = unsafe { CancelIoEx(pipe_raw, Some(&ov)) };
                    let mut transferred = 0u32;
                    let _ = unsafe { GetOverlappedResult(pipe_raw, &ov, &mut transferred, true) };
                    (false, false)
                }
            }
            Err(_) => (false, true),
        };

        if !running.load(Ordering::SeqCst) {
            if connected {
                unsafe {
                    let _ = DisconnectNamedPipe(pipe_raw);
                }
            }
            break;
        }

        if !connected {
            if fatal_pipe_err {
                active_pipe = None;
            }
            continue;
        }

        let mut buffer = [0u8; MAX_IPC_REQUEST_BYTES];
        let response = match read_pipe_overlapped(
            pipe_raw,
            io_event.raw(),
            stop_event,
            &mut buffer,
            IO_TIMEOUT_MS,
        ) {
            ReadOutcome::Data(bytes_read) if bytes_read > 0 => {
                let msg = String::from_utf8_lossy(&buffer[..bytes_read]);
                let cmd = IpcCommand::parse(&msg);
                debug!("Received IPC command on {}: {:?}", pipe_name, cmd);

                match &cmd {
                    IpcCommand::Unknown(u) => {
                        format!("ERR:unknown command: {}\n", sanitize_ipc_echo(u))
                    }
                    _ => {
                        handler(cmd);
                        "OK\n".to_string()
                    }
                }
            }
            ReadOutcome::TooLong => "ERR:command too long\n".to_string(),
            _ => String::new(),
        };

        if !response.is_empty() {
            // Bounded overlapped write only (NEVER call blocking FlushFileBuffers, which hangs
            // indefinitely if a local client writes without reading the response!).
            let wrote = write_pipe_overlapped(
                pipe_raw,
                io_event.raw(),
                stop_event,
                response.as_bytes(),
                IO_TIMEOUT_MS,
            );
            if wrote {
                // Wait briefly for the client to finish reading the reply and close its handle
                // before DisconnectNamedPipe discards unread kernel pipe buffers.
                wait_for_client_disconnect(
                    pipe_raw,
                    io_event.raw(),
                    stop_event,
                    CLIENT_DRAIN_TIMEOUT_MS,
                );
            }
        }

        let disconnect_ok = unsafe { DisconnectNamedPipe(pipe_raw) }.is_ok();
        if !disconnect_ok {
            // Only drop and recreate the pipe handle if DisconnectNamedPipe itself failed.
            active_pipe = None;
        }
    }
}

fn normalize_pipe_name(name: String) -> String {
    if name.starts_with(r"\\.\pipe\") {
        name
    } else {
        format!(r"\\.\pipe\{}", name)
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn create_manual_reset_event() -> std::io::Result<OwnedHandle> {
    let h = unsafe { CreateEventW(None, true, false, None) }
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    Ok(OwnedHandle(h))
}

fn create_duplex_overlapped_pipe(
    pipe_name: &str,
    first_instance: bool,
) -> std::io::Result<OwnedHandle> {
    let wide = to_wide_null(pipe_name);
    let mut open_flags = PIPE_ACCESS_DUPLEX.0 | FILE_FLAG_OVERLAPPED.0;
    if first_instance {
        open_flags |= FILE_FLAG_FIRST_PIPE_INSTANCE.0;
    }
    let open_mode = FILE_FLAGS_AND_ATTRIBUTES(open_flags);
    let pipe_mode =
        PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    let sec_attrs = OwnedSecurityAttributes::from_sddl_for_current_owner(SDDL_ADMIN_ONLY_PIPE)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide.as_ptr()),
            open_mode,
            pipe_mode,
            MAX_IPC_INSTANCES,
            PIPE_BUFFER_SIZE,
            PIPE_BUFFER_SIZE,
            0,
            Some(sec_attrs.as_ptr()),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    Ok(OwnedHandle(handle))
}

fn read_pipe_overlapped(
    handle: HANDLE,
    io_event: HANDLE,
    stop_event: HANDLE,
    buf: &mut [u8],
    timeout_ms: u32,
) -> ReadOutcome {
    let _ = unsafe { ResetEvent(io_event) };
    let mut ov = OVERLAPPED {
        hEvent: io_event,
        ..Default::default()
    };

    let res = unsafe { ReadFile(handle, Some(buf), None, Some(&mut ov)) };
    match res {
        Ok(()) => {
            let mut n = 0u32;
            match unsafe { GetOverlappedResult(handle, &ov, &mut n, true) } {
                Ok(()) => ReadOutcome::Data(n as usize),
                Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() => ReadOutcome::TooLong,
                Err(_) => ReadOutcome::Failed,
            }
        }
        Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() => ReadOutcome::TooLong,
        Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
            let handles = [io_event, stop_event];
            let wait = unsafe { WaitForMultipleObjects(&handles, false, timeout_ms) };
            if wait == WAIT_OBJECT_0 {
                let mut n = 0u32;
                match unsafe { GetOverlappedResult(handle, &ov, &mut n, false) } {
                    Ok(()) => ReadOutcome::Data(n as usize),
                    Err(e) if e.code() == ERROR_MORE_DATA.to_hresult() => ReadOutcome::TooLong,
                    Err(_) => ReadOutcome::Failed,
                }
            } else {
                let _ = unsafe { CancelIoEx(handle, Some(&ov)) };
                let mut n = 0u32;
                let _ = unsafe { GetOverlappedResult(handle, &ov, &mut n, true) };
                ReadOutcome::Failed
            }
        }
        Err(_) => ReadOutcome::Failed,
    }
}

/// Waits up to `timeout_ms` for the client to finish reading our reply and close its handle before
/// `DisconnectNamedPipe` tears down the pipe (which would discard unread outbound kernel buffers).
///
/// Legitimate clients close right after reading, completing the overlapped read immediately with
/// `ERROR_BROKEN_PIPE` (`ReadOutcome::Failed`). Leftover inbound tail bytes (e.g., after an
/// `ERROR_MORE_DATA` oversized request) are drained within the same bounded deadline. Stalled
/// non-reading clients time out cleanly (or wake immediately on `stop_event`) via `CancelIoEx`.
fn wait_for_client_disconnect(
    handle: HANDLE,
    io_event: HANDLE,
    stop_event: HANDLE,
    timeout_ms: u32,
) {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms as u64);
    let mut drain_buf = [0u8; MAX_IPC_REQUEST_BYTES];
    for _ in 0..8 {
        let remaining_ms = deadline
            .saturating_duration_since(Instant::now())
            .as_millis()
            .min(u32::MAX as u128) as u32;
        if remaining_ms == 0 {
            break;
        }
        match read_pipe_overlapped(handle, io_event, stop_event, &mut drain_buf, remaining_ms) {
            ReadOutcome::Failed | ReadOutcome::Data(0) => break,
            ReadOutcome::Data(_) | ReadOutcome::TooLong => continue,
        }
    }
}

fn write_pipe_overlapped(
    handle: HANDLE,
    io_event: HANDLE,
    stop_event: HANDLE,
    data: &[u8],
    timeout_ms: u32,
) -> bool {
    let mut offset = 0usize;
    while offset < data.len() {
        let _ = unsafe { ResetEvent(io_event) };
        let mut ov = OVERLAPPED {
            hEvent: io_event,
            ..Default::default()
        };

        let res = unsafe { WriteFile(handle, Some(&data[offset..]), None, Some(&mut ov)) };
        let transferred = match res {
            Ok(()) => {
                let mut written = 0u32;
                if unsafe { GetOverlappedResult(handle, &ov, &mut written, true) }.is_err() {
                    return false;
                }
                written
            }
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                let handles = [io_event, stop_event];
                let wait = unsafe { WaitForMultipleObjects(&handles, false, timeout_ms) };
                if wait == WAIT_OBJECT_0 {
                    let mut written = 0u32;
                    if unsafe { GetOverlappedResult(handle, &ov, &mut written, false) }.is_err() {
                        return false;
                    }
                    written
                } else {
                    let _ = unsafe { CancelIoEx(handle, Some(&ov)) };
                    let mut written = 0u32;
                    let _ = unsafe { GetOverlappedResult(handle, &ov, &mut written, true) };
                    return false;
                }
            }
            Err(_) => return false,
        };

        if transferred == 0 {
            return false;
        }
        offset += transferred as usize;
    }
    true
}

/// Retries opening and sending a command briefly in case the server is transitioning pipe instances.
pub fn send_ipc_command_with_retry(
    pipe_name: &str,
    cmd_str: &str,
    retries: usize,
) -> std::io::Result<String> {
    let full_name = normalize_pipe_name(pipe_name.to_string());
    let wide = to_wide_null(&full_name);
    let mut last_err = None;
    for _ in 0..retries.max(1) {
        match send_ipc_command(&full_name, cmd_str) {
            Ok(resp) => return Ok(resp),
            Err(e) => {
                if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) {
                    let waited =
                        unsafe { WaitNamedPipeW(PCWSTR(wide.as_ptr()), PIPE_CONNECT_WAIT_MS) };
                    if !waited.as_bool() {
                        thread::sleep(Duration::from_millis(15));
                    }
                } else {
                    thread::sleep(Duration::from_millis(15));
                }
                last_err = Some(e);
            }
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("IPC send failed")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::AtomicU64;

    static IPC_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    fn unique_pipe() -> String {
        let seq = IPC_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        format!(
            r"\\.\pipe\OmenMon_GUI_IPC_Test_{}_{}",
            std::process::id(),
            seq
        )
    }

    #[test]
    fn test_ipc_command_parsing() {
        assert_eq!(IpcCommand::parse("show"), IpcCommand::Show);
        assert_eq!(IpcCommand::parse("SHOW"), IpcCommand::Show);
        assert_eq!(IpcCommand::parse("  show  \n"), IpcCommand::Show);

        assert_eq!(IpcCommand::parse("hide"), IpcCommand::Hide);
        assert_eq!(IpcCommand::parse("toggle"), IpcCommand::Toggle);
        assert_eq!(IpcCommand::parse("minimize"), IpcCommand::Minimize);
        assert_eq!(IpcCommand::parse("quit"), IpcCommand::Quit);
        assert_eq!(IpcCommand::parse("exit"), IpcCommand::Quit);
        assert_eq!(IpcCommand::parse("key"), IpcCommand::OmenKey);
        assert_eq!(IpcCommand::parse("KEY"), IpcCommand::OmenKey);

        assert_eq!(
            IpcCommand::parse("fanmode=performance"),
            IpcCommand::SetFanMode("performance".to_string())
        );
        assert_eq!(
            IpcCommand::parse("fanmode quiet"),
            IpcCommand::SetFanMode("quiet".to_string())
        );

        assert_eq!(IpcCommand::parse("fanmax=on"), IpcCommand::SetFanMax(true));
        assert_eq!(IpcCommand::parse("fanmax=1"), IpcCommand::SetFanMax(true));
        assert_eq!(
            IpcCommand::parse("fanmax=true"),
            IpcCommand::SetFanMax(true)
        );

        assert_eq!(
            IpcCommand::parse("fanmax=off"),
            IpcCommand::SetFanMax(false)
        );
        assert_eq!(IpcCommand::parse("fanmax=0"), IpcCommand::SetFanMax(false));
        assert_eq!(
            IpcCommand::parse("fanmax=false"),
            IpcCommand::SetFanMax(false)
        );

        assert_eq!(
            IpcCommand::parse("fanmax=maybe"),
            IpcCommand::Unknown("fanmax=maybe".to_string())
        );
        assert_eq!(
            IpcCommand::parse("custom_unsupported"),
            IpcCommand::Unknown("custom_unsupported".to_string())
        );
    }

    #[test]
    fn test_ipc_server_real_named_pipe_roundtrip_and_clean_stop() {
        let pipe = unique_pipe();
        let received = Arc::new(Mutex::new(Vec::<IpcCommand>::new()));
        let rec_clone = Arc::clone(&received);

        let server = IpcServer::with_pipe_name(&pipe, move |cmd| {
            rec_clone.lock().unwrap().push(cmd);
        });
        assert!(server.is_running());
        assert_eq!(server.pipe_name(), pipe);

        assert_eq!(
            send_ipc_command_with_retry(&pipe, "show", 10).unwrap(),
            "OK\n"
        );
        assert_eq!(
            send_ipc_command_with_retry(&pipe, "hide", 10).unwrap(),
            "OK\n"
        );
        assert_eq!(
            send_ipc_command_with_retry(&pipe, "fanmode=performance", 10).unwrap(),
            "OK\n"
        );
        assert_eq!(
            send_ipc_command_with_retry(&pipe, "fanmax=true", 10).unwrap(),
            "OK\n"
        );
        assert_eq!(
            send_ipc_command_with_retry(&pipe, "quit", 10).unwrap(),
            "OK\n"
        );

        let err_resp = send_ipc_command_with_retry(&pipe, "bogus\r\nOK", 10).unwrap();
        assert!(
            err_resp.starts_with("ERR:unknown command: ")
                && !err_resp[..err_resp.len() - 1].contains('\n'),
            "Expected sanitized single-line ERR response, got {:?}",
            err_resp
        );

        let cmds = received.lock().unwrap().clone();
        assert_eq!(
            cmds,
            vec![
                IpcCommand::Show,
                IpcCommand::Hide,
                IpcCommand::SetFanMode("performance".into()),
                IpcCommand::SetFanMax(true),
                IpcCommand::Quit,
            ]
        );

        let t0 = Instant::now();
        server.stop();
        assert!(!server.is_running());
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "IpcServer::stop() must unblock ConnectNamedPipe promptly"
        );
    }

    #[test]
    fn test_ipc_non_reading_client_never_deadlocks_server_or_stop() {
        let pipe = unique_pipe();
        let received = Arc::new(Mutex::new(Vec::<IpcCommand>::new()));
        let rec_clone = Arc::clone(&received);

        let server = IpcServer::with_pipe_name(&pipe, move |cmd| {
            rec_clone.lock().unwrap().push(cmd);
        });

        // Adversarial client: writes "show\n" and keeps the handle open WITHOUT reading "OK\n".
        let mut stalled_client = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&pipe)
            .expect("connect stalled client");
        stalled_client.write_all(b"show\n").expect("write show");

        // Next legitimate client must still be served promptly (no FlushFileBuffers deadlock!).
        let t_next = Instant::now();
        let resp = send_ipc_command_with_retry(&pipe, "toggle", 25).expect("second client served");
        assert_eq!(resp, "OK\n");
        assert!(
            t_next.elapsed() < Duration::from_secs(3),
            "Server stalled behind non-reading client ({:?})",
            t_next.elapsed()
        );

        // Oversized (>512 byte) payload gets clean ERR:command too long reply.
        let huge = "A".repeat(600);
        let too_long = send_ipc_command_with_retry(&pipe, &huge, 10).expect("oversized reply");
        assert_eq!(too_long, "ERR:command too long\n");

        // Server stop must finish promptly even while stalled_client stays open.
        let t_stop = Instant::now();
        server.stop();
        assert!(
            t_stop.elapsed() < Duration::from_secs(2),
            "IpcServer::stop() deadlocked on stalled client"
        );
        drop(stalled_client);

        let cmds = received.lock().unwrap().clone();
        assert_eq!(cmds, vec![IpcCommand::Show, IpcCommand::Toggle]);
    }

    #[test]
    fn test_ipc_persistent_pipe_reuse_zero_file_not_found_and_first_instance_guard() {
        let pipe = unique_pipe();
        let received = Arc::new(Mutex::new(Vec::<IpcCommand>::new()));
        let rec_clone = Arc::clone(&received);

        let server = IpcServer::with_pipe_name(&pipe, move |cmd| {
            rec_clone.lock().unwrap().push(cmd);
        });
        assert!(server.is_running());

        // Second server on the exact same pipe name MUST fail immediately due to
        // `FILE_FLAG_FIRST_PIPE_INSTANCE` (blocks pipe squatting / duplicate instances).
        let duplicate = IpcServer::with_pipe_name(&pipe, |_| {});
        assert!(
            !duplicate.is_running(),
            "Duplicate IpcServer on existing pipe must fail via FILE_FLAG_FIRST_PIPE_INSTANCE"
        );

        // Rapid sequential requests must never observe ERROR_FILE_NOT_FOUND (2) because the
        // server reuses the persistent pipe handle across DisconnectNamedPipe -> ConnectNamedPipe.
        for i in 0..20 {
            let cmd = if i % 2 == 0 {
                "fanmode=performance"
            } else {
                "show"
            };
            let mut last_resp = None;
            for _ in 0..20 {
                match send_ipc_command(&pipe, cmd) {
                    Ok(resp) => {
                        last_resp = Some(resp);
                        break;
                    }
                    Err(e) => {
                        assert_ne!(
                            e.raw_os_error(),
                            Some(2), // ERROR_FILE_NOT_FOUND
                            "Observed pipe-recreation gap (ERROR_FILE_NOT_FOUND) on iteration {}",
                            i
                        );
                        thread::sleep(Duration::from_millis(5));
                    }
                }
            }
            assert_eq!(last_resp.as_deref(), Some("OK\n"));
        }

        assert_eq!(received.lock().unwrap().len(), 20);
        server.stop();
    }
}
