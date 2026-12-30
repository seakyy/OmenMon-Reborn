pub(crate) mod com;
pub mod display;
pub mod security;
pub mod sha256;
pub mod single_instance;
pub mod task_scheduler;
pub mod updater;
pub mod wmi_event;

pub use display::{
    DisplayController, Win32DisplayController, is_process_elevated, reload_color_settings,
    restart_system,
};
pub use security::{
    AuthenticodeStatus, OwnedSecurityAttributes, SDDL_ADMIN_ONLY_PIPE, SDDL_EC_MUTEX,
    SDDL_FAN_DATA_PIPE, SDDL_PROTECTED_ADMIN_SYSTEM, create_private_directory,
    verify_authenticode_signature,
};
pub use sha256::{constant_time_eq_hex, sha256_bytes, sha256_hex};
pub use single_instance::{
    LOCK_NAME_CLI, LOCK_NAME_GUI, LOCK_NAME_MUX, RebootOnceLock, SingleInstanceLock,
};
pub use task_scheduler::{
    CommandOutput, SchtasksRunner, TaskDefinitionSpec, Win32SchtasksRunner, Win32TaskScheduler,
    build_task_xml, check_task_path_safety, is_path_user_writable, parse_task_enabled_from_xml,
    resolve_task_command, task_args, task_has_logon_trigger, task_name,
};
pub use updater::{
    CHECKSUMS_ASSET_NAME, CLI_BINARY_ASSET_NAME, GITHUB_API_LATEST_URL, GITHUB_API_RELEASES_URL,
    GITHUB_REPO_NAME, GITHUB_REPO_OWNER, GUI_BINARY_ASSET_NAME, MAX_API_RESPONSE_BYTES,
    MAX_BINARY_ASSET_BYTES, MAX_CHECKSUMS_BYTES, MAX_REDIRECTS, MIN_PE_BINARY_BYTES, NetworkPolicy,
    ParsedHttpsUrl, PreReleaseId, ReleaseAsset, SemVer, StagedUpdateResult, UpdateCheckOutcome,
    UpdateError, UpdateProgress, UpdateReleaseInfo, UpdateStage, UpdateTransport, UpdaterService,
    WinHttpUpdateTransport, cleanup_old_update_artifacts, current_unix_timestamp,
    is_cli_binary_path, parse_sha256sums, should_auto_check, validate_update_url,
    verify_authenticode_downgrade_policy,
};
pub use wmi_event::{
    NvMuxState, PermanentSubscriptionSpec, Win32WmiEventWatcher, Win32WmiSubscriptionBackend,
    WmiEventKind, WmiEventMultiplexer, WmiEventSource, WmiSubscriptionBackend,
    escape_wmi_path_string, format_binding_references_query, format_consumer_relpath,
    format_filter_relpath, is_omen_key_event, read_nv_mux_state,
};
