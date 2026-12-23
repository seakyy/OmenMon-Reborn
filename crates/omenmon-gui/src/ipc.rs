use std::ffi::OsStr;
use std::io::{Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tracing::{debug, warn};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    FlushFileBuffers, ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_OVERLAPPED,
    PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_MESSAGE,
    PIPE_TYPE_MESSAGE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject, INFINITE,
};

/// Default Win32 named pipe path for GUI IPC commands.
pub const IPC_PIPE_NAME: &str = r"\\.\pipe\OmenMon_GUI_IPC";

const PIPE_BUFFER_SIZE: u32 = 1024;
const IO_TIMEOUT_MS: u32 = 1000;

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
/// Uses overlapped Win32 I/O without `FILE_FLAG_FIRST_PIPE_INSTANCE` recreate races,
/// handles `ERROR_PIPE_CONNECTED`, replies `"OK\n"` / `"ERR:...\n"`, and unblocks
/// `ConnectNamedPipe` immediately on `stop()` or `Drop`.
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

        let first_pipe = create_duplex_overlapped_pipe(&pipe_name).ok();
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

/// Sends a single command line to an `IpcServer` pipe and returns its response line.
pub fn send_ipc_command(pipe_name: &str, cmd_str: &str) -> std::io::Result<String> {
    let full_name = normalize_pipe_name(pipe_name.to_string());
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&full_name)?;
    let msg = format!("{}\n", cmd_str.trim());
    file.write_all(msg.as_bytes())?;
    file.flush()?;

    let mut resp = [0u8; 256];
    let n = file.read(&mut resp)?;
    Ok(String::from_utf8_lossy(&resp[..n]).into_owned())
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
    let mut pending_pipe = first_pipe;

    while running.load(Ordering::SeqCst) {
        let pipe = match pending_pipe.take() {
            Some(p) => p,
            None => match create_duplex_overlapped_pipe(pipe_name) {
                Ok(p) => p,
                Err(e) => {
                    warn!("CreateNamedPipeW({}) failed: {}", pipe_name, e);
                    let wait = unsafe { WaitForSingleObject(stop_event, 100) };
                    if wait == WAIT_OBJECT_0 {
                        break;
                    }
                    continue;
                }
            },
        };

        if !running.load(Ordering::SeqCst) {
            break;
        }

        let _ = unsafe { ResetEvent(io_event.raw()) };
        let mut ov = OVERLAPPED {
            hEvent: io_event.raw(),
            ..Default::default()
        };

        let connect_res = unsafe { ConnectNamedPipe(pipe.raw(), Some(&mut ov)) };
        let connected = match connect_res {
            Ok(()) => true,
            Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => true,
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                let handles = [io_event.raw(), stop_event];
                let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
                if wait == WAIT_OBJECT_0 {
                    let mut transferred = 0u32;
                    unsafe { GetOverlappedResult(pipe.raw(), &ov, &mut transferred, false) }.is_ok()
                } else {
                    // Stop signaled: cancel pending ConnectNamedPipe before `ov` leaves the stack.
                    let _ = unsafe { CancelIoEx(pipe.raw(), Some(&ov)) };
                    let mut transferred = 0u32;
                    let _ = unsafe { GetOverlappedResult(pipe.raw(), &ov, &mut transferred, true) };
                    false
                }
            }
            Err(_) => false,
        };

        if !running.load(Ordering::SeqCst) {
            if connected {
                unsafe {
                    let _ = DisconnectNamedPipe(pipe.raw());
                }
            }
            break;
        }

        if !connected {
            continue;
        }

        let mut buffer = [0u8; 512];
        if let Some(bytes_read) = read_pipe_overlapped(
            pipe.raw(),
            io_event.raw(),
            stop_event,
            &mut buffer,
            IO_TIMEOUT_MS,
        ) && bytes_read > 0
        {
            let msg = String::from_utf8_lossy(&buffer[..bytes_read]);
            let cmd = IpcCommand::parse(&msg);
            debug!("Received IPC command on {}: {:?}", pipe_name, cmd);

            let response = match &cmd {
                IpcCommand::Unknown(u) => format!("ERR:unknown command: {}\n", u),
                _ => {
                    handler(cmd);
                    "OK\n".to_string()
                }
            };

            let _ = write_pipe_overlapped(
                pipe.raw(),
                io_event.raw(),
                response.as_bytes(),
                IO_TIMEOUT_MS,
            );
            unsafe {
                let _ = FlushFileBuffers(pipe.raw());
            }
        }

        unsafe {
            let _ = DisconnectNamedPipe(pipe.raw());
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

fn create_duplex_overlapped_pipe(pipe_name: &str) -> std::io::Result<OwnedHandle> {
    let wide = to_wide_null(pipe_name);
    let open_mode = FILE_FLAGS_AND_ATTRIBUTES(PIPE_ACCESS_DUPLEX.0 | FILE_FLAG_OVERLAPPED.0);
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide.as_ptr()),
            open_mode,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            PIPE_BUFFER_SIZE,
            PIPE_BUFFER_SIZE,
            0,
            None,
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
) -> Option<usize> {
    let _ = unsafe { ResetEvent(io_event) };
    let mut ov = OVERLAPPED {
        hEvent: io_event,
        ..Default::default()
    };

    let res = unsafe { ReadFile(handle, Some(buf), None, Some(&mut ov)) };
    match res {
        Ok(()) => {
            let mut n = 0u32;
            unsafe { GetOverlappedResult(handle, &ov, &mut n, true) }
                .ok()
                .map(|()| n as usize)
        }
        Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
            let handles = [io_event, stop_event];
            let wait = unsafe { WaitForMultipleObjects(&handles, false, timeout_ms) };
            if wait == WAIT_OBJECT_0 {
                let mut n = 0u32;
                unsafe { GetOverlappedResult(handle, &ov, &mut n, false) }
                    .ok()
                    .map(|()| n as usize)
            } else {
                let _ = unsafe { CancelIoEx(handle, Some(&ov)) };
                let mut n = 0u32;
                let _ = unsafe { GetOverlappedResult(handle, &ov, &mut n, true) };
                None
            }
        }
        Err(_) => None,
    }
}

fn write_pipe_overlapped(handle: HANDLE, io_event: HANDLE, data: &[u8], timeout_ms: u32) -> bool {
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
                let wait = unsafe { WaitForSingleObject(io_event, timeout_ms) };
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
    let mut last_err = None;
    for _ in 0..retries.max(1) {
        match send_ipc_command(pipe_name, cmd_str) {
            Ok(resp) => return Ok(resp),
            Err(e) => {
                last_err = Some(e);
                thread::sleep(Duration::from_millis(15));
            }
        }
    }
    Err(last_err.unwrap_or_else(|| std::io::Error::other("IPC send failed")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::time::Instant;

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
        assert_eq!(IpcCommand::parse("fanmax=true"), IpcCommand::SetFanMax(true));

        assert_eq!(IpcCommand::parse("fanmax=off"), IpcCommand::SetFanMax(false));
        assert_eq!(IpcCommand::parse("fanmax=0"), IpcCommand::SetFanMax(false));
        assert_eq!(IpcCommand::parse("fanmax=false"), IpcCommand::SetFanMax(false));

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

        let err_resp = send_ipc_command_with_retry(&pipe, "bogus_cmd", 10).unwrap();
        assert!(
            err_resp.starts_with("ERR:"),
            "Expected ERR response for unknown command, got {:?}",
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
}
