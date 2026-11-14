use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile, FILE_FLAGS_AND_ATTRIBUTES};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_MESSAGE,
    PIPE_TYPE_MESSAGE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};

#[allow(dead_code)]
pub const IPC_PIPE_NAME: &str = r"\\.\pipe\OmenMon_GUI_IPC";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcCommand {
    Show,
    Hide,
    Toggle,
    Minimize,
    Quit,
    SetFanMode(String),
    SetFanMax(bool),
    Unknown(String),
}

impl IpcCommand {
    pub fn parse(s: &str) -> Self {
        let trimmed = s.trim();
        let lower = trimmed.to_lowercase();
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
        } else if lower.starts_with("fanmode=") {
            Self::SetFanMode(trimmed[8..].to_string())
        } else if lower.starts_with("fanmode ") {
            Self::SetFanMode(trimmed[8..].to_string())
        } else if lower.starts_with("fanmax=") {
            let val = lower[7..].trim();
            Self::SetFanMax(val == "on" || val == "1" || val == "true")
        } else {
            Self::Unknown(trimmed.to_string())
        }
    }
}

pub struct IpcServer {
    #[allow(dead_code)]
    running: Arc<AtomicBool>,
}

impl IpcServer {
    pub fn start<F>(handler: F) -> Self
    where
        F: Fn(IpcCommand) + Send + Sync + 'static,
    {
        let running = Arc::new(AtomicBool::new(true));
        let running_clone = running.clone();

        std::thread::spawn(move || {
            let pipe_name = w!(r"\\.\pipe\OmenMon_GUI_IPC");

            while running_clone.load(Ordering::SeqCst) {
                // PIPE_ACCESS_DUPLEX (3) | FILE_FLAG_FIRST_PIPE_INSTANCE (0x00080000)
                let open_mode = FILE_FLAGS_AND_ATTRIBUTES(0x00080003);
                let pipe_handle = unsafe {
                    CreateNamedPipeW(
                        pipe_name,
                        open_mode,
                        PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                        PIPE_UNLIMITED_INSTANCES,
                        1024,
                        1024,
                        0,
                        None,
                    )
                };

                if pipe_handle == INVALID_HANDLE_VALUE {
                    tracing::warn!("Failed to create IPC named pipe or instance already exists");
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    continue;
                }

                // Wait for client connection
                let connected = unsafe { ConnectNamedPipe(pipe_handle, None).is_ok() };
                if connected {
                    let mut buffer = [0u8; 512];
                    let mut bytes_read = 0u32;
                    let read_ok = unsafe {
                        ReadFile(
                            pipe_handle,
                            Some(&mut buffer),
                            Some(&mut bytes_read),
                            None,
                        )
                        .is_ok()
                    };

                    if read_ok && bytes_read > 0 {
                        let msg = String::from_utf8_lossy(&buffer[..bytes_read as usize]);
                        let cmd = IpcCommand::parse(&msg);
                        tracing::info!("Received IPC command: {:?}", cmd);
                        handler(cmd);

                        // Send acknowledgement response back to client
                        let response = b"OK\n";
                        let mut bytes_written = 0u32;
                        let _ = unsafe {
                            WriteFile(
                                pipe_handle,
                                Some(response),
                                Some(&mut bytes_written),
                                None,
                            )
                        };
                    }
                    let _ = unsafe { DisconnectNamedPipe(pipe_handle) };
                }

                let _ = unsafe { CloseHandle(pipe_handle) };
            }
        });

        Self { running }
    }

    #[allow(dead_code)]
    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            IpcCommand::parse("custom_unsupported"),
            IpcCommand::Unknown("custom_unsupported".to_string())
        );
    }
}
