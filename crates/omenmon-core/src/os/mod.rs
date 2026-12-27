pub(crate) mod com;
pub mod display;
pub mod security;
pub mod single_instance;
pub mod task_scheduler;
pub mod wmi_event;

pub use display::{
    DisplayController, Win32DisplayController, is_process_elevated, reload_color_settings,
    restart_system,
};
pub use security::{
    OwnedSecurityAttributes, SDDL_ADMIN_ONLY_PIPE, SDDL_EC_MUTEX, SDDL_FAN_DATA_PIPE,
};
pub use single_instance::{
    LOCK_NAME_CLI, LOCK_NAME_GUI, LOCK_NAME_MUX, RebootOnceLock, SingleInstanceLock,
};
pub use task_scheduler::{
    CommandOutput, SchtasksRunner, TaskDefinitionSpec, Win32SchtasksRunner, Win32TaskScheduler,
    build_task_xml, parse_task_enabled_from_xml, resolve_task_command, task_args,
    task_has_logon_trigger, task_name,
};
pub use wmi_event::{
    NvMuxState, PermanentSubscriptionSpec, Win32WmiEventWatcher, Win32WmiSubscriptionBackend,
    WmiEventKind, WmiEventMultiplexer, WmiEventSource, WmiSubscriptionBackend,
    escape_wmi_path_string, format_binding_references_query, format_consumer_relpath,
    format_filter_relpath, is_omen_key_event, read_nv_mux_state,
};
