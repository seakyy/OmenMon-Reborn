use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub const PIPE_NAME: &str = "\\\\.\\pipe\\OmenMon_FanData";

#[derive(Debug, Clone, Serialize)]
pub struct FanTelemetry {
    pub timestamp: u64,
    pub cpu_rpm: u16,
    pub gpu_rpm: u16,
    pub cpu_temp: u8,
    pub gpu_temp: u8,
    pub on_ac: bool,
}

pub struct FanDataPipeServer {
    running: Arc<AtomicBool>,
}

impl FanDataPipeServer {
    pub fn start() -> Self {
        let running = Arc::new(AtomicBool::new(true));
        Self { running }
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }
}
