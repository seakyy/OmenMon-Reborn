use thiserror::Error;

#[derive(Error, Debug)]
pub enum OmenError {
    #[error("BIOS error: {0}")]
    Bios(#[from] BiosError),

    #[error("Embedded Controller error: {0}")]
    Ec(#[from] EcError),

    #[error("Configuration error: {0}")]
    Config(#[from] ConfigError),

    #[error("Platform error: {0}")]
    Platform(String),

    #[error("Calibration error: {0}")]
    Calibration(String),

    #[error("IPC error: {0}")]
    Ipc(String),

    #[error("System info / WMI error: {0}")]
    Wmi(String),

    #[error("Task scheduler error: {0}")]
    Task(String),

    #[error("Update error: {0}")]
    Update(String),

    #[error("Windows API error: {0}")]
    Windows(#[from] windows::core::Error),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Error, Debug)]
pub enum BiosError {
    #[error("COM initialization failed: {0}")]
    ComInit(windows::core::Error),

    #[error("Failed to connect to WMI namespace '{0}': {1}")]
    WmiConnect(String, windows::core::Error),

    #[error("WMI query failed: {0}")]
    WmiQuery(windows::core::Error),

    #[error("WMI class or instance not found: {0}")]
    WmiNotFound(String),

    #[error("Failed to invoke BIOS WMI method '{0}': {1}")]
    MethodInvoke(String, windows::core::Error),

    #[error("BIOS command not available / unsupported (code 3)")]
    CommandUnavailable,

    #[error("BIOS buffer size insufficient (code 5)")]
    BufferSizeInsufficient,

    #[error("BIOS returned error code {0}")]
    ErrorCode(i32),

    #[error("Client-side exception during BIOS call")]
    ClientException,

    #[error("BIOS interface is not initialized")]
    NotInitialized,

    #[error("BIOS feature '{0}' blocked on board '{1}' to prevent firmware freeze")]
    FirmwareSafetySkip(&'static str, String),

    #[error("BIOS readback mismatch: {0}")]
    ReadbackMismatch(String),
}

#[derive(Error, Debug)]
pub enum EcError {
    #[error("PawnIO driver library not found: {0}")]
    DriverNotFound(String),

    #[error("PawnIO driver open failed (hr=0x{0:08X})")]
    DriverOpenFailed(i32),

    #[error("Failed to load PawnIO kernel module: {0}")]
    ModuleLoadFailed(String),

    #[error("PawnIO execution failed for function '{0}'")]
    ExecuteFailed(String),

    #[error("Failed to open EC mutex: {0}")]
    MutexOpenFailed(String),

    #[error("Timeout waiting to acquire Embedded Controller mutex ({0} ms)")]
    MutexTimeout(u32),

    #[error("Timeout waiting for EC status ({0:?})")]
    WaitTimeout(String),

    #[error("Torn read detected on register 0x{0:02X} after retry limit")]
    TornRead(u8),

    #[error("EC write failed on register 0x{0:02X}: {1}")]
    WriteFailed(u8, String),

    #[error("Invalid EC register 0x{0:02X}: {1}")]
    InvalidRegister(u8, String),

    #[error("Embedded Controller is not initialized")]
    NotInitialized,
}

#[derive(Error, Debug)]
pub enum ConfigError {
    #[error("Failed to parse configuration: {0}")]
    Parse(String),

    #[error("Config file not found: {0}")]
    NotFound(String),

    #[error("Model preset not found for product '{0}'")]
    ModelNotFound(String),
}

pub type Result<T> = std::result::Result<T, OmenError>;
pub type BiosResult<T> = std::result::Result<T, BiosError>;
pub type EcResult<T> = std::result::Result<T, EcError>;
