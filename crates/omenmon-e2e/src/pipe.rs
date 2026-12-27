use crate::Result;
use omenmon_core::ipc::pipe::FanDataPipeServer;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// Re-exported canonical GUI IPC pipe name from `omenmon-gui`.
pub const DEFAULT_GUI_IPC_PIPE: &str = omenmon_gui::ipc::IPC_PIPE_NAME;

static PIPE_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn unique_fan_data_pipe_name() -> String {
    let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
    format!(
        r"\\.\pipe\OmenMon_FanData_E2E_{}_{}",
        std::process::id(),
        seq
    )
}

pub fn unique_gui_ipc_pipe_name() -> String {
    let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
    format!(
        r"\\.\pipe\OmenMon_GUI_IPC_E2E_{}_{}",
        std::process::id(),
        seq
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FanDataFrame {
    pub cpu: u32,
    pub gpu: u32,
}

impl FanDataFrame {
    /// Formats a line-delimited JSON frame using the production `FanDataPipeServer::format_json`.
    pub fn format_line(cpu_rpm: i32, gpu_rpm: i32) -> String {
        FanDataPipeServer::format_json(cpu_rpm, gpu_rpm)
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

/// Polls `server.client_count()` until at least `expected` clients are registered or `timeout` elapses.
pub fn wait_for_fandata_clients(
    server: &FanDataPipeServer,
    expected: usize,
    timeout: Duration,
) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if server.client_count() >= expected {
            return true;
        }
        thread::sleep(Duration::from_millis(5));
    }
    server.client_count() >= expected
}

/// Real Win32 named-pipe reader client for production `FanDataPipeServer` tests.
pub struct FanDataTestClient {
    file: std::fs::File,
}

impl FanDataTestClient {
    pub fn connect(pipe_name: &str) -> Result<Self> {
        let mut last_err = None;
        for _ in 0..80 {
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

/// Sends a raw payload over a Win32 duplex named pipe (such as production `omenmon_gui::ipc::IpcServer`)
/// and returns the server's reply (`"OK\n"` or `"ERR:...\n"`).
pub fn send_gui_ipc_message(pipe_name: &str, payload: &str) -> Result<String> {
    let mut last_err = None;
    for _ in 0..80 {
        match OpenOptions::new().read(true).write(true).open(pipe_name) {
            Ok(mut file) => {
                file.write_all(payload.as_bytes())
                    .map_err(|e| format!("IPC write error: {}", e))?;
                file.flush()
                    .map_err(|e| format!("IPC flush error: {}", e))?;
                let mut buf = [0u8; 512];
                let n = file.read(&mut buf).unwrap_or(0);
                return Ok(String::from_utf8_lossy(&buf[..n]).into_owned());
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
