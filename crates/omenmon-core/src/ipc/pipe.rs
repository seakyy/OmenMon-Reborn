use crate::error::{OmenError, Result};
use crate::os::security::{OwnedSecurityAttributes, SDDL_FAN_DATA_PIPE};
use serde::Serialize;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tracing::{debug, warn};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES,
    PIPE_ACCESS_OUTBOUND, WriteFile,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, ResetEvent, SetEvent, WaitForMultipleObjects, WaitForSingleObject,
};
use windows::core::PCWSTR;

/// Default Win32 named pipe path for fan RPM telemetry (matches C# `FanDataPipeServer.cs` / DeltaT / HWiNFO).
pub const PIPE_NAME: &str = r"\\.\pipe\OmenMon_FanData";

/// Maximum concurrent telemetry pipe clients allowed (caps local client exhaustion).
pub const MAX_PIPE_CLIENTS: usize = 16;

const PIPE_OUT_BUFFER_SIZE: u32 = 4096;
const DEFAULT_WRITE_TIMEOUT_MS: u32 = 50;
const INITIAL_RETRY_BACKOFF_MS: u32 = 50;
const MAX_RETRY_BACKOFF_MS: u32 = 500;

/// Structured telemetry snapshot retained for internal/JSON consumers.
#[derive(Debug, Clone, Serialize)]
pub struct FanTelemetry {
    pub timestamp: u64,
    pub cpu_rpm: u16,
    pub gpu_rpm: u16,
    pub cpu_temp: u8,
    pub gpu_temp: u8,
    pub on_ac: bool,
}

/// Owned Win32 `HANDLE` wrapper that is `Send` and closes cleanly on drop.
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

/// Connected client pipe endpoint + dedicated manual-reset overlapped write event.
struct ClientPipe {
    pipe: OwnedHandle,
    write_event: OwnedHandle,
}

impl Drop for ClientPipe {
    fn drop(&mut self) {
        if !self.pipe.0.is_invalid() && !self.pipe.0.0.is_null() {
            unsafe {
                let _ = DisconnectNamedPipe(self.pipe.0);
            }
        }
    }
}

struct ClientEntry {
    id: u64,
    io: Mutex<ClientPipe>,
}

struct BroadcastState {
    clients: Vec<Arc<ClientEntry>>,
    latest_line: Option<String>,
    latest_snapshot: Option<(u32, u32)>,
}

struct RuntimeHandle {
    stop_event: OwnedHandle,
    accept_thread: Option<JoinHandle<()>>,
}

/// Non-blocking multi-client Win32 Named Pipe telemetry server (`\\.\pipe\OmenMon_FanData`).
///
/// Matches the C# v1.6.2 wire protocol verbatim: line-delimited JSON
/// `{"cpu":<u32>,"gpu":<u32>}\n` over an outbound byte-stream pipe, with:
/// - Immediate delivery of the latest cached `(cpu, gpu)` snapshot to newly connected clients
/// - Multi-client broadcast fanout
/// - Overlapped I/O with bounded write timeout and `CancelIoEx` so slow or disconnected clients
///   are pruned automatically and never block the publisher thread
/// - Instant, deadlock-free `stop()` / `Drop` via a Win32 manual-reset stop event
pub struct FanDataPipeServer {
    pipe_name: String,
    enabled: AtomicBool,
    running: Arc<AtomicBool>,
    write_timeout_ms: u32,
    state: Arc<Mutex<BroadcastState>>,
    runtime: Mutex<Option<RuntimeHandle>>,
}

impl Default for FanDataPipeServer {
    fn default() -> Self {
        Self::new()
    }
}

impl FanDataPipeServer {
    /// Creates a new server targeting the default `\\.\pipe\OmenMon_FanData` pipe (not yet started).
    /// Call [`FanDataPipeServer::start_listening`] or [`FanDataPipeServer::publish`] to start.
    pub fn new() -> Self {
        Self::with_pipe_name(PIPE_NAME)
    }

    /// Creates a new server targeting a custom pipe name (useful for isolated unit/E2E tests).
    /// Accepts either a full `\\.\pipe\...` path or a bare name like `OmenMon_FanData_Test`.
    pub fn with_pipe_name(pipe_name: impl Into<String>) -> Self {
        let pipe_name = normalize_pipe_name(pipe_name.into());
        Self {
            pipe_name,
            enabled: AtomicBool::new(true),
            running: Arc::new(AtomicBool::new(false)),
            write_timeout_ms: DEFAULT_WRITE_TIMEOUT_MS,
            state: Arc::new(Mutex::new(BroadcastState {
                clients: Vec::new(),
                latest_line: None,
                latest_snapshot: None,
            })),
            runtime: Mutex::new(None),
        }
    }

    /// Configures the per-client overlapped write timeout before a stalled client is pruned.
    pub fn with_write_timeout(mut self, timeout: Duration) -> Self {
        self.write_timeout_ms = timeout.as_millis().clamp(1, u32::MAX as u128) as u32;
        self
    }

    /// Convenience constructor that creates the default `\\.\pipe\OmenMon_FanData` server and
    /// starts listening immediately (preserves backwards compatibility with `t1_050`).
    pub fn start() -> Self {
        let srv = Self::new();
        if let Err(e) = srv.start_listening() {
            warn!(
                "FanDataPipeServer::start() failed to bind {}: {}",
                srv.pipe_name, e
            );
        }
        srv
    }

    /// Creates a server with a custom pipe name and starts listening immediately.
    pub fn start_with_pipe_name(pipe_name: impl Into<String>) -> Result<Self> {
        let srv = Self::with_pipe_name(pipe_name);
        srv.start_listening()?;
        Ok(srv)
    }

    /// Formats a line-delimited JSON telemetry frame matching C# `FanDataPipeServer.FormatJson`
    /// verbatim (negative RPM values are clamped to 0).
    pub fn format_json(cpu_rpm: i32, gpu_rpm: i32) -> String {
        let cpu = cpu_rpm.max(0) as u32;
        let gpu = gpu_rpm.max(0) as u32;
        format!("{{\"cpu\":{},\"gpu\":{}}}\n", cpu, gpu)
    }

    pub fn pipe_name(&self) -> &str {
        &self.pipe_name
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::SeqCst);
        if !enabled {
            self.stop();
        }
    }

    pub fn client_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clients
            .len()
    }

    pub fn latest_snapshot(&self) -> Option<(u32, u32)> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .latest_snapshot
    }

    /// Starts the background Win32 overlapped accept loop if enabled and not already running.
    ///
    /// Creates the first named-pipe instance synchronously before returning so clients can
    /// connect immediately without racing thread startup.
    pub fn start_listening(&self) -> Result<()> {
        if !self.is_enabled() {
            return Ok(());
        }

        let mut rt_guard = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
        if self.running.load(Ordering::SeqCst) {
            return Ok(());
        }

        let first_pipe = create_outbound_overlapped_pipe(&self.pipe_name, true)?;
        let stop_event = create_manual_reset_event()?;
        let connect_event = create_manual_reset_event()?;

        // Duplicate raw value of stop_event for the accept thread (lifetime is strictly
        // bounded by accept_thread.join() inside stop() before RuntimeHandle drops stop_event).
        let stop_event_raw = stop_event.raw().0 as usize;

        self.running.store(true, Ordering::SeqCst);

        let pipe_name = self.pipe_name.clone();
        let running = Arc::clone(&self.running);
        let state = Arc::clone(&self.state);
        let write_timeout_ms = self.write_timeout_ms;

        let accept_thread = thread::Builder::new()
            .name("omenmon-fandata-pipe".into())
            .spawn(move || {
                let stop_handle = HANDLE(stop_event_raw as *mut std::ffi::c_void);
                accept_loop(
                    &pipe_name,
                    first_pipe,
                    connect_event,
                    stop_handle,
                    running,
                    state,
                    write_timeout_ms,
                );
            })
            .map_err(|e| {
                self.running.store(false, Ordering::SeqCst);
                OmenError::Ipc(format!("Failed to spawn FanDataPipeServer thread: {}", e))
            })?;

        *rt_guard = Some(RuntimeHandle {
            stop_event,
            accept_thread: Some(accept_thread),
        });

        debug!("FanDataPipeServer listening on {}", self.pipe_name);
        Ok(())
    }

    /// Publishes a `(cpu_rpm, gpu_rpm)` telemetry sample to all connected clients.
    ///
    /// - Auto-starts the pipe server if enabled and not yet running (matching C# `Publish`).
    /// - Caches the formatted JSON frame for immediate delivery to future clients.
    /// - Writes non-blockingly with a bounded overlapped timeout, pruning dead/stalled clients.
    pub fn publish(&self, cpu_rpm: i32, gpu_rpm: i32) {
        if !self.is_enabled() {
            return;
        }

        if !self.is_running()
            && let Err(e) = self.start_listening()
        {
            warn!("FanDataPipeServer auto-start failed: {}", e);
            return;
        }

        let cpu = cpu_rpm.max(0) as u32;
        let gpu = gpu_rpm.max(0) as u32;
        let line = Self::format_json(cpu_rpm, gpu_rpm);
        let bytes = line.as_bytes();
        let timeout_ms = self.write_timeout_ms;

        // Snapshot client handles under a brief lock; perform all overlapped I/O outside `state`.
        let clients = {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.latest_snapshot = Some((cpu, gpu));
            state.latest_line = Some(line.clone());
            state.clients.clone()
        };

        let mut dead_ids = Vec::new();
        for entry in clients {
            let client = entry.io.lock().unwrap_or_else(|e| e.into_inner());
            if !write_pipe_overlapped(
                client.pipe.raw(),
                client.write_event.raw(),
                bytes,
                timeout_ms,
            ) {
                dead_ids.push(entry.id);
            }
        }

        if !dead_ids.is_empty() {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.clients.retain(|c| !dead_ids.contains(&c.id));
        }
    }

    /// Convenience wrapper publishing CPU/GPU RPM from a [`FanTelemetry`] struct.
    pub fn publish_telemetry(&self, telemetry: &FanTelemetry) {
        self.publish(telemetry.cpu_rpm as i32, telemetry.gpu_rpm as i32);
    }

    /// Stops the accept loop immediately, joins the worker thread, and disconnects/closes all
    /// connected client pipe handles cleanly. Safe to call repeatedly.
    pub fn stop(&self) {
        let mut runtime_opt = {
            let mut rt_guard = self.runtime.lock().unwrap_or_else(|e| e.into_inner());
            self.running.store(false, Ordering::SeqCst);
            if let Some(ref rt) = *rt_guard {
                unsafe {
                    let _ = SetEvent(rt.stop_event.raw());
                }
            }
            rt_guard.take()
        };

        if let Some(ref mut rt) = runtime_opt
            && let Some(handle) = rt.accept_thread.take()
        {
            let _ = handle.join();
        }

        // Disconnect and close all active client handles cleanly.
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.clients.clear();
    }
}

impl Drop for FanDataPipeServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn accept_loop(
    pipe_name: &str,
    first_pipe: OwnedHandle,
    connect_event: OwnedHandle,
    stop_event: HANDLE,
    running: Arc<AtomicBool>,
    state: Arc<Mutex<BroadcastState>>,
    write_timeout_ms: u32,
) {
    let mut pending_pipe = Some(first_pipe);
    let mut next_client_id: u64 = 1;
    let mut backoff_ms: u32 = INITIAL_RETRY_BACKOFF_MS;

    while running.load(Ordering::SeqCst) {
        if pending_pipe.is_none() {
            let current_clients = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clients
                .len();
            if current_clients >= MAX_PIPE_CLIENTS {
                let wait = unsafe { WaitForSingleObject(stop_event, backoff_ms) };
                if wait == WAIT_OBJECT_0 {
                    break;
                }
                backoff_ms = backoff_ms.saturating_mul(2).min(MAX_RETRY_BACKOFF_MS);
                continue;
            }
        }

        let pipe = match pending_pipe.take() {
            Some(p) => p,
            None => match create_outbound_overlapped_pipe(pipe_name, false) {
                Ok(p) => {
                    backoff_ms = INITIAL_RETRY_BACKOFF_MS;
                    p
                }
                Err(e) => {
                    warn!("CreateNamedPipeW({}) failed: {}", pipe_name, e);
                    let wait = unsafe { WaitForSingleObject(stop_event, backoff_ms) };
                    if wait == WAIT_OBJECT_0 {
                        break;
                    }
                    backoff_ms = backoff_ms.saturating_mul(2).min(MAX_RETRY_BACKOFF_MS);
                    continue;
                }
            },
        };

        if !running.load(Ordering::SeqCst) {
            break;
        }

        let _ = unsafe { ResetEvent(connect_event.raw()) };
        let mut ov = OVERLAPPED {
            hEvent: connect_event.raw(),
            ..Default::default()
        };

        let connect_res = unsafe { ConnectNamedPipe(pipe.raw(), Some(&mut ov)) };
        let connected = match connect_res {
            Ok(()) => true,
            Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => true,
            Err(e) if e.code() == ERROR_IO_PENDING.to_hresult() => {
                let wait_handles = [connect_event.raw(), stop_event];
                let wait = unsafe { WaitForMultipleObjects(&wait_handles, false, INFINITE) };
                if wait == WAIT_OBJECT_0 {
                    let mut transferred = 0u32;
                    unsafe { GetOverlappedResult(pipe.raw(), &ov, &mut transferred, false) }.is_ok()
                } else {
                    // Stop signaled (or wait error): MUST cancel pending overlapped I/O and wait
                    // for kernel completion before `ov` leaves the stack.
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

        let Ok(write_event) = create_manual_reset_event() else {
            unsafe {
                let _ = DisconnectNamedPipe(pipe.raw());
            }
            continue;
        };

        let client_id = next_client_id;
        next_client_id = next_client_id.wrapping_add(1).max(1);
        let entry = Arc::new(ClientEntry {
            id: client_id,
            io: Mutex::new(ClientPipe { pipe, write_event }),
        });

        // Lock the brand-new client's I/O mutex BEFORE registering it in `state` so any
        // concurrent `publish()` waits on this client's initial snapshot without ever holding
        // `state` across overlapped I/O. Lock ordering is always `entry.io -> state` here and
        // never `state -> entry.io` anywhere.
        let initial_write_ok = {
            let client_guard = entry.io.lock().unwrap_or_else(|e| e.into_inner());

            let registered_line = {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                if !running.load(Ordering::SeqCst) || guard.clients.len() >= MAX_PIPE_CLIENTS {
                    None
                } else {
                    guard.clients.push(Arc::clone(&entry));
                    Some(guard.latest_line.clone())
                }
            };

            match registered_line {
                None => {
                    // Server stopped or cap reached — dropping `entry` disconnects & closes handle.
                    false
                }
                Some(None) => true,
                Some(Some(line)) => write_pipe_overlapped(
                    client_guard.pipe.raw(),
                    client_guard.write_event.raw(),
                    line.as_bytes(),
                    write_timeout_ms,
                ),
            }
        };

        if !initial_write_ok {
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            guard.clients.retain(|c| c.id != client_id);
        } else {
            backoff_ms = INITIAL_RETRY_BACKOFF_MS;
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

fn create_manual_reset_event() -> Result<OwnedHandle> {
    let handle = unsafe { CreateEventW(None, true, false, None) }
        .map_err(|e| OmenError::Ipc(format!("CreateEventW failed: {}", e)))?;
    Ok(OwnedHandle(handle))
}

fn create_outbound_overlapped_pipe(pipe_name: &str, first_instance: bool) -> Result<OwnedHandle> {
    let wide = to_wide_null(pipe_name);
    let mut flags = PIPE_ACCESS_OUTBOUND.0 | FILE_FLAG_OVERLAPPED.0;
    if first_instance {
        // Prevent local pipe-squatting by requiring the initial bind to be the first instance.
        flags |= FILE_FLAG_FIRST_PIPE_INSTANCE.0;
    }
    let open_mode = FILE_FLAGS_AND_ATTRIBUTES(flags);
    let sec_attrs = OwnedSecurityAttributes::from_sddl_for_current_owner(SDDL_FAN_DATA_PIPE)?;
    let handle = unsafe {
        CreateNamedPipeW(
            PCWSTR(wide.as_ptr()),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            MAX_PIPE_CLIENTS as u32,
            PIPE_OUT_BUFFER_SIZE,
            0,
            0,
            Some(sec_attrs.as_ptr()),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(OmenError::Ipc(format!(
            "CreateNamedPipeW({}) failed: {}",
            pipe_name,
            std::io::Error::last_os_error()
        )));
    }
    Ok(OwnedHandle(handle))
}

/// Writes `data` completely to an overlapped pipe handle within `timeout_ms` per chunk.
/// Returns `false` if the client disconnected or stalled (after safely cancelling pending I/O).
fn write_pipe_overlapped(handle: HANDLE, event: HANDLE, data: &[u8], timeout_ms: u32) -> bool {
    let mut offset = 0usize;
    while offset < data.len() {
        let _ = unsafe { ResetEvent(event) };
        let mut ov = OVERLAPPED {
            hEvent: event,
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
                let wait = unsafe { WaitForSingleObject(event, timeout_ms) };
                if wait == WAIT_OBJECT_0 {
                    let mut written = 0u32;
                    if unsafe { GetOverlappedResult(handle, &ov, &mut written, false) }.is_err() {
                        return false;
                    }
                    written
                } else {
                    // Client stalled (pipe buffer full) — cancel I/O and wait for completion
                    // before stack-allocated `ov` and `data` slice go out of scope.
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::io::Read;
    use std::sync::atomic::AtomicU64;
    use std::time::Instant;

    static TEST_PIPE_SEQ: AtomicU64 = AtomicU64::new(1);

    fn unique_test_pipe() -> String {
        let seq = TEST_PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        format!(
            r"\\.\pipe\OmenMon_FanData_CoreUnit_{}_{}",
            std::process::id(),
            seq
        )
    }

    fn connect_reader(pipe_name: &str) -> std::fs::File {
        let mut last_err = None;
        for _ in 0..80 {
            match OpenOptions::new().read(true).open(pipe_name) {
                Ok(f) => return f,
                Err(e) => {
                    last_err = Some(e);
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
        panic!("Failed to connect to {}: {:?}", pipe_name, last_err);
    }

    fn read_line(file: &mut std::fs::File) -> String {
        let mut buf = Vec::new();
        let mut b = [0u8; 1];
        loop {
            let n = file.read(&mut b).expect("Pipe read");
            if n == 0 {
                break;
            }
            buf.push(b[0]);
            if b[0] == b'\n' {
                break;
            }
        }
        String::from_utf8(buf).expect("UTF-8 line")
    }

    fn wait_for_clients(server: &FanDataPipeServer, expected: usize) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(2) {
            if server.client_count() == expected {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!(
            "Timed out waiting for client_count == {} (got {})",
            expected,
            server.client_count()
        );
    }

    #[test]
    fn test_format_json_matches_csharp_wire_protocol() {
        assert_eq!(
            FanDataPipeServer::format_json(4022, 3623),
            "{\"cpu\":4022,\"gpu\":3623}\n"
        );
        assert_eq!(
            FanDataPipeServer::format_json(-50, 0),
            "{\"cpu\":0,\"gpu\":0}\n"
        );
        assert_eq!(PIPE_NAME, r"\\.\pipe\OmenMon_FanData");
    }

    #[test]
    fn test_pipe_name_normalization() {
        let srv = FanDataPipeServer::with_pipe_name("Custom_Test_Pipe");
        assert_eq!(srv.pipe_name(), r"\\.\pipe\Custom_Test_Pipe");
        let srv2 = FanDataPipeServer::with_pipe_name(r"\\.\pipe\Already_Full");
        assert_eq!(srv2.pipe_name(), r"\\.\pipe\Already_Full");
    }

    #[test]
    fn test_cached_snapshot_delivered_immediately_on_connect() {
        let pipe = unique_test_pipe();
        let server = FanDataPipeServer::with_pipe_name(&pipe);

        // publish() auto-starts server and caches snapshot before any client connects
        server.publish(3150, 2850);
        assert!(server.is_running());
        assert_eq!(server.latest_snapshot(), Some((3150, 2850)));

        let mut client = connect_reader(&pipe);
        let line = read_line(&mut client);
        assert_eq!(line, "{\"cpu\":3150,\"gpu\":2850}\n");

        server.stop();
        assert!(!server.is_running());
        assert_eq!(server.client_count(), 0);
    }

    #[test]
    fn test_multi_client_broadcast_and_disconnect_pruning() {
        let pipe = unique_test_pipe();
        let server = FanDataPipeServer::start_with_pipe_name(&pipe).expect("Start pipe server");

        let mut c1 = connect_reader(&pipe);
        let mut c2 = connect_reader(&pipe);
        let mut c3 = connect_reader(&pipe);
        wait_for_clients(&server, 3);

        server.publish(4100, 3900);
        assert_eq!(read_line(&mut c1), "{\"cpu\":4100,\"gpu\":3900}\n");
        assert_eq!(read_line(&mut c2), "{\"cpu\":4100,\"gpu\":3900}\n");
        assert_eq!(read_line(&mut c3), "{\"cpu\":4100,\"gpu\":3900}\n");

        // Disconnect client 2
        drop(c2);
        thread::sleep(Duration::from_millis(20));

        // Next publish broadcasts to c1 & c3 and automatically prunes c2
        server.publish(2400, 2200);
        assert_eq!(read_line(&mut c1), "{\"cpu\":2400,\"gpu\":2200}\n");
        assert_eq!(read_line(&mut c3), "{\"cpu\":2400,\"gpu\":2200}\n");
        assert_eq!(server.client_count(), 2);

        server.stop();
    }

    #[test]
    fn test_stalled_client_pruned_without_blocking_publisher() {
        let pipe = unique_test_pipe();
        let server =
            FanDataPipeServer::with_pipe_name(&pipe).with_write_timeout(Duration::from_millis(20));
        server.start_listening().expect("Start");

        // Connect a stalled client that never reads, and a healthy reader
        let _stalled = connect_reader(&pipe);
        let mut healthy = connect_reader(&pipe);
        wait_for_clients(&server, 2);

        // Overflow the 4KB pipe buffer on the stalled client; publisher must stay responsive
        // and prune the stalled client while keeping the healthy client alive.
        let start = Instant::now();
        for i in 0..300 {
            server.publish(2000 + i, 1500 + i);
            let _ = read_line(&mut healthy);
            if server.client_count() == 1 {
                break;
            }
        }
        assert_eq!(
            server.client_count(),
            1,
            "Stalled client should be pruned once kernel pipe buffer fills"
        );
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "Publisher must not block indefinitely on stalled client"
        );

        server.stop();
    }

    #[test]
    fn test_clean_stop_and_drop_unblock_accept_loop_promptly() {
        let pipe = unique_test_pipe();
        let server = FanDataPipeServer::start_with_pipe_name(&pipe).expect("Start");
        assert!(server.is_running());

        let start = Instant::now();
        server.stop();
        assert!(!server.is_running());
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "stop() must unblock pending ConnectNamedPipe immediately"
        );

        // Idempotent second stop + restart + Drop
        server.stop();
        server.start_listening().expect("Restart after stop");
        assert!(server.is_running());
        let drop_start = Instant::now();
        drop(server);
        assert!(drop_start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn test_disabled_server_is_noop() {
        let pipe = unique_test_pipe();
        let server = FanDataPipeServer::with_pipe_name(&pipe);
        server.set_enabled(false);
        server.publish(3000, 3000);
        assert!(!server.is_running());
        assert_eq!(server.latest_snapshot(), None);
    }

    #[test]
    fn test_client_cap_enforced_at_max_pipe_clients() {
        let pipe = unique_test_pipe();
        let server = FanDataPipeServer::start_with_pipe_name(&pipe).expect("Start");

        let mut clients = Vec::with_capacity(MAX_PIPE_CLIENTS);
        for _ in 0..MAX_PIPE_CLIENTS {
            clients.push(connect_reader(&pipe));
        }
        wait_for_clients(&server, MAX_PIPE_CLIENTS);

        // Additional client beyond MAX_PIPE_CLIENTS must fail to open (no pipe instance created).
        let extra = OpenOptions::new().read(true).open(&pipe);
        assert!(
            extra.is_err(),
            "Connecting beyond MAX_PIPE_CLIENTS ({MAX_PIPE_CLIENTS}) must be rejected"
        );
        assert_eq!(server.client_count(), MAX_PIPE_CLIENTS);

        // Disconnect one client, publish to prune it, and verify a new client can connect again.
        clients.pop();
        thread::sleep(Duration::from_millis(20));
        server.publish(2500, 2400);
        for c in &mut clients {
            assert_eq!(read_line(c), "{\"cpu\":2500,\"gpu\":2400}\n");
        }
        assert_eq!(server.client_count(), MAX_PIPE_CLIENTS - 1);

        let mut replacement = connect_reader(&pipe);
        assert_eq!(read_line(&mut replacement), "{\"cpu\":2500,\"gpu\":2400}\n");
        wait_for_clients(&server, MAX_PIPE_CLIENTS);

        server.stop();
    }
}
