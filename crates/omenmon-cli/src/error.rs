use omenmon_core::error::{BiosError, ConfigError, EcError, OmenError};
use thiserror::Error;

/// Exact C# OmenMon v1.6.2 exit status codes.
pub const EXIT_OK: i32 = 0;
pub const EXIT_ERROR_BIOS: i32 = 1;
pub const EXIT_ERROR_EC: i32 = 2;
pub const EXIT_ERROR_CONFIG: i32 = 3;
pub const EXIT_ERROR_TASK: i32 = 4;

#[derive(Debug, Error)]
pub enum CliError {
    #[error("{0}")]
    Bios(String),

    #[error("{0}")]
    Ec(String),

    #[error("{0}")]
    Config(String),

    #[error("{0}")]
    Task(String),

    #[error("{0}")]
    Usage(String),

    #[error("{0}")]
    Io(#[from] std::io::Error),
}

impl CliError {
    pub const fn exit_code(&self) -> i32 {
        match self {
            Self::Bios(_) => EXIT_ERROR_BIOS,
            Self::Ec(_) => EXIT_ERROR_EC,
            Self::Config(_) | Self::Io(_) => EXIT_ERROR_CONFIG,
            Self::Task(_) => EXIT_ERROR_TASK,
            Self::Usage(_) => EXIT_ERROR_EC,
        }
    }
}

impl From<BiosError> for CliError {
    fn from(err: BiosError) -> Self {
        Self::Bios(err.to_string())
    }
}

impl From<EcError> for CliError {
    fn from(err: EcError) -> Self {
        Self::Ec(err.to_string())
    }
}

impl From<ConfigError> for CliError {
    fn from(err: ConfigError) -> Self {
        Self::Config(err.to_string())
    }
}

impl From<OmenError> for CliError {
    fn from(err: OmenError) -> Self {
        match err {
            OmenError::Bios(e) => Self::Bios(e.to_string()),
            OmenError::Ec(e) => Self::Ec(e.to_string()),
            OmenError::Config(e) => Self::Config(e.to_string()),
            OmenError::Task(msg) => Self::Task(msg),
            OmenError::Calibration(msg) => Self::Ec(msg),
            OmenError::Wmi(msg) => Self::Bios(msg),
            OmenError::Platform(msg) => {
                let lower = msg.to_ascii_lowercase();
                if lower.contains("ec interface") {
                    Self::Ec(msg)
                } else {
                    Self::Bios(msg)
                }
            }
            OmenError::Ipc(msg) => Self::Task(msg),
            OmenError::Update(msg) => Self::Task(msg),
            OmenError::Windows(e) => Self::Bios(e.to_string()),
            OmenError::Io(e) => Self::Io(e),
        }
    }
}

impl From<serde_json::Error> for CliError {
    fn from(err: serde_json::Error) -> Self {
        Self::Config(format!("JSON serialization error: {}", err))
    }
}

pub type CliResult<T> = std::result::Result<T, CliError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_exit_codes_match_csharp_v162() {
        assert_eq!(EXIT_OK, 0);
        assert_eq!(CliError::Bios("bios".into()).exit_code(), 1);
        assert_eq!(CliError::Ec("ec".into()).exit_code(), 2);
        assert_eq!(CliError::Config("cfg".into()).exit_code(), 3);
        assert_eq!(CliError::Task("task".into()).exit_code(), 4);
        assert_eq!(
            CliError::from(OmenError::Bios(BiosError::CommandUnavailable)).exit_code(),
            1
        );
        assert_eq!(
            CliError::from(OmenError::Ec(EcError::NotInitialized)).exit_code(),
            2
        );
        assert_eq!(
            CliError::from(OmenError::Config(ConfigError::NotFound("x".into()))).exit_code(),
            3
        );
        assert_eq!(
            CliError::from(OmenError::Task("bad task".into())).exit_code(),
            4
        );
    }
}
