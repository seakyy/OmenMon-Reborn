use crate::Result;
use std::ffi::c_void;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

type Handle = isize;
const INVALID_HANDLE_VALUE: Handle = -1;

const PIPE_ACCESS_OUTBOUND: u32 = 0x00000002;
const PIPE_ACCESS_DUPLEX: u32 = 0x00000003;
const PIPE_TYPE_BYTE: u32 = 0x00000000;
const PIPE_READMODE_BYTE: u32 = 0x00000000;
const PIPE_TYPE_MESSAGE: u32 = 0x00000004;
const PIPE_READMODE_MESSAGE: u32 = 0x00000002;
const PIPE_WAIT: u32 = 0x00000000;
const PIPE_UNLIMITED_INSTANCES: u32 = 255;
const ERROR_PIPE_CONNECTED: i32 = 535;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateNamedPipeW(
        lp_name: *const u16,
        dw_open_mode: u32,
        dw_pipe_mode: u32,
        n_max_instances: u32,
        n_out_buffer_size: u32,
        n_in_buffer_size: u32,
        n_default_time_out: u32,
        lp_security_attributes: *const c_void,
    ) -> Handle;

    fn ConnectNamedPipe(h_named_pipe: Handle, lp_overlapped: *mut c_void) -> i32;
    fn DisconnectNamedPipe(h_named_pipe: Handle) -> i32;
    fn FlushFileBuffers(h_file: Handle) -> i32;
    fn CloseHandle(h_object: Handle) -> i32;
    fn WriteFile(
        h_file: Handle,
        lp_buffer: *const u8,
        n_number_of_bytes_to_write: u32,
        lp_number_of_bytes_written: *mut u32,
        lp_overlapped: *mut c_void,
    ) -> i32;
    fn ReadFile(
        h_file: Handle,
        lp_buffer: *mut u8,
        n_number_of_bytes_to_read: u32,
        lp_number_of_bytes_read: *mut u32,
        lp_overlapped: *mut c_void,
    ) -> i32;
}

fn to_wide_null(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

static PIPE_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn unique_fan_data_pipe_name() -> String {
    let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
    format!(r"\\.\pipe\OmenMon_FanData_E2E_{}_{}", std::process::id(), seq)
}

pub fn unique_gui_ipc_pipe_name() -> String {
    let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
    format!(r"\\.\pipe\OmenMon_GUI_IPC_E2E_{}_{}", std::process::id(), seq)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FanDataFrame {
    pub cpu: u32,
    pub gpu: u32,
}

impl FanDataFrame {
    /// Formats a line-delimited JSON frame clamping negative RPM values to 0.
    pub fn format_line(cpu_rpm: i32, gpu_rpm: i32) -> String {
        let cpu = cpu_rpm.max(0) as u32;
        let gpu = gpu_rpm.max(0) as u32;
        format!("{{\"cpu\":{},\"gpu\":{}}}\n", cpu, gpu)
    }

    pub fn parse_line(line: &str) -> Result<Self> {
        let val: serde_json::Value =
            serde_json::from_str(line.trim()).map_err(|e| format!("JSON parse error: {}", e))?;
        let cpu = val
            .get("cpu")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| "Missing u64 field 'cpu'".to_string())? as u32;
        let gpu = val
            .get("gpu")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| "Missing u64 field 'gpu'".to_string())? as u32;
        Ok(Self { cpu, gpu })
    }
}

struct SendHandle(Handle);

impl Drop for SendHandle {
    fn drop(&mut self) {
        if self.0 != INVALID_HANDLE_VALUE && self.0 != 0 {
            unsafe {
                DisconnectNamedPipe(self.0);
                CloseHandle(self.0);
            }
        }
    }
}

/// Real Win32 outbound byte-stream multi-client named-pipe server matching `OmenMon_FanData` wire format.
pub struct FanDataTestServer {
    pipe_name: String,
    running: Arc<AtomicBool>,
    clients: Arc<Mutex<Vec<SendHandle>>>,
    latest_line: Arc<Mutex<Option<String>>>,
    accept_thread: Option<JoinHandle<()>>,
}

impl FanDataTestServer {
    pub fn start(pipe_name: impl Into<String>) -> Result<Self> {
        let pipe_name = pipe_name.into();
        let running = Arc::new(AtomicBool::new(true));
        let clients: Arc<Mutex<Vec<SendHandle>>> = Arc::new(Mutex::new(Vec::new()));
        let latest_line: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

        let r_clone = running.clone();
        let c_clone = clients.clone();
        let l_clone = latest_line.clone();
        let p_clone = pipe_name.clone();

        let first_handle = create_outbound_pipe_instance(&p_clone)?;

        let accept_thread = thread::spawn(move || {
            let mut next_handle = Some(first_handle);
            while r_clone.load(Ordering::SeqCst) {
                let handle = match next_handle.take() {
                    Some(h) => h,
                    None => match create_outbound_pipe_instance(&p_clone) {
                        Ok(h) => h,
                        Err(_) => {
                            thread::sleep(Duration::from_millis(5));
                            continue;
                        }
                    },
                };

                if !r_clone.load(Ordering::SeqCst) {
                    unsafe {
                        CloseHandle(handle);
                    }
                    break;
                }

                let res = unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) };
                if !r_clone.load(Ordering::SeqCst) {
                    unsafe {
                        DisconnectNamedPipe(handle);
                        CloseHandle(handle);
                    }
                    break;
                }

                let is_connected = res != 0
                    || std::io::Error::last_os_error().raw_os_error() == Some(ERROR_PIPE_CONNECTED);

                if is_connected {
                    if let Some(ref line) = *l_clone.lock().unwrap() {
                        let _ = write_all_pipe(handle, line.as_bytes());
                    }
                    c_clone.lock().unwrap().push(SendHandle(handle));
                } else {
                    unsafe {
                        CloseHandle(handle);
                    }
                }
            }
        });

        Ok(Self {
            pipe_name,
            running,
            clients,
            latest_line,
            accept_thread: Some(accept_thread),
        })
    }

    pub fn pipe_name(&self) -> &str {
        &self.pipe_name
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn client_count(&self) -> usize {
        self.clients.lock().unwrap().len()
    }

    pub fn wait_for_clients(&self, expected: usize, timeout: Duration) -> bool {
        let start = std::time::Instant::now();
        while start.elapsed() < timeout {
            if self.client_count() >= expected {
                return true;
            }
            thread::sleep(Duration::from_millis(5));
        }
        self.client_count() >= expected
    }

    pub fn publish(&self, cpu_rpm: i32, gpu_rpm: i32) {
        if !self.is_running() {
            return;
        }
        let line = FanDataFrame::format_line(cpu_rpm, gpu_rpm);
        *self.latest_line.lock().unwrap() = Some(line.clone());

        let mut clients = self.clients.lock().unwrap();
        clients.retain(|ch| write_all_pipe(ch.0, line.as_bytes()));
    }

    pub fn stop(&mut self) {
        if self.running.swap(false, Ordering::SeqCst) {
            if let Some(handle) = self.accept_thread.take() {
                for _ in 0..100 {
                    if handle.is_finished() {
                        break;
                    }
                    let _ = OpenOptions::new().read(true).open(&self.pipe_name);
                    thread::sleep(Duration::from_millis(5));
                }
                let _ = handle.join();
            }
            self.clients.lock().unwrap().clear();
        }
    }
}

impl Drop for FanDataTestServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn create_outbound_pipe_instance(pipe_name: &str) -> Result<Handle> {
    let wide = to_wide_null(pipe_name);
    let handle = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_OUTBOUND,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            4096,
            0,
            0,
            std::ptr::null(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(format!(
            "CreateNamedPipeW({}) failed: {}",
            pipe_name,
            std::io::Error::last_os_error()
        ));
    }
    Ok(handle)
}

fn write_all_pipe(handle: Handle, data: &[u8]) -> bool {
    let mut offset = 0;
    while offset < data.len() {
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                handle,
                data[offset..].as_ptr(),
                (data.len() - offset) as u32,
                &mut written,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || written == 0 {
            return false;
        }
        offset += written as usize;
    }
    true
}

/// Real Win32 named-pipe reader client for `OmenMon_FanData` tests.
pub struct FanDataTestClient {
    file: std::fs::File,
}

impl FanDataTestClient {
    pub fn connect(pipe_name: &str) -> Result<Self> {
        let mut last_err = None;
        for _ in 0..60 {
            match OpenOptions::new().read(true).open(pipe_name) {
                Ok(file) => return Ok(Self { file }),
                Err(e) => {
                    last_err = Some(e);
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
        Err(format!(
            "Timed out connecting FanDataTestClient to {}: {:?}",
            pipe_name, last_err
        ))
    }

    pub fn read_line_json(&mut self) -> Result<FanDataFrame> {
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            let n = self
                .file
                .read(&mut byte)
                .map_err(|e| format!("Pipe read error: {}", e))?;
            if n == 0 {
                break;
            }
            buf.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
            if buf.len() > 4096 {
                return Err("Line exceeded 4096 bytes".into());
            }
        }
        let line = std::str::from_utf8(&buf).map_err(|e| format!("UTF-8 error: {}", e))?;
        FanDataFrame::parse_line(line)
    }
}

/// Real Win32 duplex message-mode named-pipe server for `OmenMon_GUI_IPC` wire protocol tests.
pub struct GuiIpcTestServer {
    pipe_name: String,
    running: Arc<AtomicBool>,
    received: Arc<Mutex<Vec<String>>>,
    thread: Option<JoinHandle<()>>,
}

impl GuiIpcTestServer {
    pub fn start(pipe_name: impl Into<String>) -> Result<Self> {
        let pipe_name = pipe_name.into();
        let running = Arc::new(AtomicBool::new(true));
        let received: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

        let first = create_duplex_ipc_pipe(&pipe_name)?;
        let r_clone = running.clone();
        let rx_clone = received.clone();
        let p_clone = pipe_name.clone();

        let thread = thread::spawn(move || {
            let mut next = Some(first);
            while r_clone.load(Ordering::SeqCst) {
                let handle = match next.take() {
                    Some(h) => h,
                    None => match create_duplex_ipc_pipe(&p_clone) {
                        Ok(h) => h,
                        Err(_) => {
                            thread::sleep(Duration::from_millis(5));
                            continue;
                        }
                    },
                };

                if !r_clone.load(Ordering::SeqCst) {
                    unsafe {
                        CloseHandle(handle);
                    }
                    break;
                }

                let res = unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) };
                if !r_clone.load(Ordering::SeqCst) {
                    unsafe {
                        DisconnectNamedPipe(handle);
                        CloseHandle(handle);
                    }
                    break;
                }
                let ok_conn = res != 0
                    || std::io::Error::last_os_error().raw_os_error() == Some(ERROR_PIPE_CONNECTED);
                if ok_conn {
                    let mut buf = [0u8; 1024];
                    let mut bytes_read = 0u32;
                    let read_ok = unsafe {
                        ReadFile(
                            handle,
                            buf.as_mut_ptr(),
                            buf.len() as u32,
                            &mut bytes_read,
                            std::ptr::null_mut(),
                        )
                    };
                    if read_ok != 0 && bytes_read > 0 {
                        let msg = String::from_utf8_lossy(&buf[..bytes_read as usize]).to_string();
                        rx_clone.lock().unwrap().push(msg);

                        let ack = b"OK\n";
                        let mut written = 0u32;
                        unsafe {
                            WriteFile(
                                handle,
                                ack.as_ptr(),
                                ack.len() as u32,
                                &mut written,
                                std::ptr::null_mut(),
                            );
                            FlushFileBuffers(handle);
                        }
                    }
                    unsafe {
                        DisconnectNamedPipe(handle);
                    }
                }
                unsafe {
                    CloseHandle(handle);
                }
            }
        });

        Ok(Self {
            pipe_name,
            running,
            received,
            thread: Some(thread),
        })
    }

    pub fn received(&self) -> Vec<String> {
        self.received.lock().unwrap().clone()
    }

    pub fn stop(&mut self) {
        if self.running.swap(false, Ordering::SeqCst) {
            if let Some(t) = self.thread.take() {
                for _ in 0..100 {
                    if t.is_finished() {
                        break;
                    }
                    let _ = OpenOptions::new().read(true).write(true).open(&self.pipe_name);
                    thread::sleep(Duration::from_millis(5));
                }
                let _ = t.join();
            }
        }
    }
}

impl Drop for GuiIpcTestServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn create_duplex_ipc_pipe(pipe_name: &str) -> Result<Handle> {
    let wide = to_wide_null(pipe_name);
    let handle = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
            PIPE_UNLIMITED_INSTANCES,
            1024,
            1024,
            0,
            std::ptr::null(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(format!(
            "CreateNamedPipeW({}) duplex failed: {}",
            pipe_name,
            std::io::Error::last_os_error()
        ));
    }
    Ok(handle)
}

/// Sends a message over a Win32 duplex named pipe and returns the server's reply (e.g. `OK\n`).
pub fn send_gui_ipc_message(pipe_name: &str, payload: &str) -> Result<String> {
    let mut last_err = None;
    for _ in 0..60 {
        match OpenOptions::new().read(true).write(true).open(pipe_name) {
            Ok(mut file) => {
                file.write_all(payload.as_bytes())
                    .map_err(|e| format!("IPC write error: {}", e))?;
                file.flush()
                    .map_err(|e| format!("IPC flush error: {}", e))?;
                let mut reply = String::new();
                let _ = file.read_to_string(&mut reply);
                return Ok(reply);
            }
            Err(e) => {
                last_err = Some(e);
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
    Err(format!(
        "Failed to open GUI IPC pipe {}: {:?}",
        pipe_name, last_err
    ))
}
