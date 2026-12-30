use crate::error::{BiosError, OmenError, Result};
use crate::hw::traits::TaskKind;
use crate::os::com::{
    ComInitGuard, create_bstr_variant, ensure_thread_com_mta, set_wmi_proxy_blanket,
};
use crate::os::task_scheduler::task_name;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_DWORD, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};
use windows::Win32::System::Variant::{VARIANT, VT_BSTR, VT_I4, VT_UI4, VariantClear, VariantInit};
use windows::Win32::System::Wmi::{
    IEnumWbemClassObject, IWbemClassObject, IWbemLocator, IWbemServices, WBEM_E_NOT_FOUND,
    WBEM_FLAG_CREATE_OR_UPDATE, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
    WBEM_GENERIC_FLAG_TYPE, WBEM_S_TIMEDOUT, WbemLocator,
};
use windows::core::{BSTR, PCWSTR};

const WMI_SUBSCRIPTION_ENUM_TIMEOUT_MS: i32 = 5_000;

/// Recommended WMI event `IEnumWbemClassObject::Next` / multiplexer poll interval (500 ms),
/// reducing idle wakeups & cross-process WMI RPCs by >4x compared to 120 ms while keeping
/// shutdown responsiveness sub-second.
pub const DEFAULT_WMI_EVENT_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Minimum non-zero timeout enforced on live `Win32WmiEventWatcher::poll_event` `Next()` calls.
pub const MIN_WIN32_WMI_NEXT_TIMEOUT: Duration = DEFAULT_WMI_EVENT_POLL_INTERVAL;

/// WMI namespace for HP Omen Key (`hpqBEvnt`) events.
pub const WMI_NS_OMEN_KEY: &str = r"root\wmi";

/// WMI `hpqBEvnt` event ID for the Omen Key (matching C# `ConfigData.cs`).
pub const OMEN_KEY_EVENT_ID: u32 = 29;

/// WMI `hpqBEvnt` event data for the Omen Key (matching C# `ConfigData.cs`).
pub const OMEN_KEY_EVENT_DATA: u32 = 8613;

/// WQL query for Omen Key presses (`hpqBEvnt`).
pub const WMI_QUERY_OMEN_KEY: &str =
    "SELECT * FROM hpqBEvnt WHERE eventData = 8613 AND eventId = 29";

/// WMI namespace for Windows Registry value change events.
pub const WMI_NS_REGISTRY: &str = r"root\default";

/// WMI permanent event subscription namespace (matching C# `Library/WmiEvent.cs`).
pub const WMI_NS_SUBSCRIPTION: &str = r"root\subscription";

/// Registry path for NVIDIA Advanced Optimus `InternalMuxState` (matching C# `Config.RegMuxKey`).
pub const REG_MUX_KEY: &str =
    r"SYSTEM\CurrentControlSet\Services\nvlddmkm\Global\NvHybrid\Persistence\ACE";

/// Registry value name for NVIDIA Advanced Optimus `InternalMuxState`.
pub const REG_MUX_VALUE: &str = "InternalMuxState";

/// WQL query for `InternalMuxState` registry changes.
pub const WMI_QUERY_MUX_CHANGE: &str = r#"SELECT * FROM RegistryValueChangeEvent WHERE Hive = 'HKEY_LOCAL_MACHINE' AND KeyPath = 'SYSTEM\\CurrentControlSet\\Services\\nvlddmkm\\Global\\NvHybrid\\Persistence\\ACE' AND ValueName = 'InternalMuxState'"#;

/// NVIDIA Advanced Optimus multiplexer state (matching C# `Hw.NvMuxState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u32)]
pub enum NvMuxState {
    Optimus = 1,
    Discrete = 2,
}

impl NvMuxState {
    pub const fn from_u32(val: u32) -> Option<Self> {
        match val {
            1 => Some(Self::Optimus),
            2 => Some(Self::Discrete),
            _ => None,
        }
    }
}

/// High-level WMI event emitted by `WmiEventSource`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum WmiEventKind {
    /// HP WMI `hpqBEvnt` (Omen Key press).
    OmenKey { event_id: u32, event_data: u32 },
    /// NVIDIA Advanced Optimus `InternalMuxState` registry value change.
    InternalMuxStateChanged { state: Option<NvMuxState> },
}

/// Returns `true` if `(event_id, event_data)` matches the HP Omen Key (`29`, `8613`).
pub const fn is_omen_key_event(event_id: u32, event_data: u32) -> bool {
    event_id == OMEN_KEY_EVENT_ID && event_data == OMEN_KEY_EVENT_DATA
}

/// Mockable source of asynchronous Windows WMI events (`hpqBEvnt`, `InternalMuxState`).
pub trait WmiEventSource: Send + Sync {
    /// Polls for the next event up to `timeout`. Returns `Ok(None)` on timeout or after `close()`.
    fn poll_event(&self, timeout: Duration) -> Result<Option<WmiEventKind>>;

    /// Re-establishes the underlying WMI notification subscription after a transient COM/WMI
    /// error or system sleep/resume cycle.
    fn reconnect(&self) -> Result<()> {
        Ok(())
    }

    /// Signals the source to stop producing events cleanly.
    fn close(&self);
}

/// Permanent WMI subscription specification matching C# `Library/WmiEvent.cs` + `Library/Hw.cs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermanentSubscriptionSpec {
    pub filter_name: String,
    pub consumer_name: String,
    pub event_namespace: String,
    pub query: String,
    pub command_line_template: String,
}

impl PermanentSubscriptionSpec {
    /// Builds the permanent WMI subscription spec for `TaskKind::Key` or `TaskKind::Mux`.
    /// Returns `None` for `TaskKind::Gui` (which uses a logon trigger instead of WMI).
    pub fn for_task(kind: TaskKind, schtasks_path: &str) -> Option<Self> {
        let (suffix, event_namespace, query) = match kind {
            TaskKind::Gui => return None,
            TaskKind::Key => ("Key", WMI_NS_OMEN_KEY, WMI_QUERY_OMEN_KEY),
            TaskKind::Mux => ("Mux", WMI_NS_REGISTRY, WMI_QUERY_MUX_CHANGE),
        };
        let exe_trimmed = schtasks_path.trim().trim_matches('"');

        Some(Self {
            filter_name: format!("OmenMon{}Filter", suffix),
            consumer_name: format!("OmenMon{}Consumer", suffix),
            event_namespace: event_namespace.to_string(),
            query: query.to_string(),
            command_line_template: format!("\"{}\" /run /tn \"{}\"", exe_trimmed, task_name(kind)),
        })
    }

    /// Extracts the executable path from `command_line_template` (the leading path before
    /// `" /run /tn "`), matching `CommandLineEventConsumer.ExecutablePath`.
    pub fn executable_path(&self) -> String {
        if let Some((exe, _)) = self.command_line_template.split_once(" /run /tn ") {
            exe.trim().trim_matches('"').to_string()
        } else {
            self.command_line_template
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches('"')
                .to_string()
        }
    }
}

/// Doubles backslashes inside a WQL literal string (matching C# `Hw.TaskSet`).
pub fn escape_wql_backslashes(raw: &str) -> String {
    raw.replace('\\', "\\\\")
}

/// Escapes backslashes and quotes for embedding inside WMI object path string literals.
pub fn escape_wmi_path_string(raw: &str) -> String {
    raw.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\'', "\\'")
}

/// Formats the canonical `__EventFilter` WMI relative path inside `root\subscription`.
pub fn format_filter_relpath(filter_name: &str) -> String {
    format!(
        r#"__EventFilter.Name="{}""#,
        escape_wmi_path_string(filter_name)
    )
}

/// Formats the canonical `CommandLineEventConsumer` WMI relative path inside `root\subscription`.
pub fn format_consumer_relpath(consumer_name: &str) -> String {
    format!(
        r#"CommandLineEventConsumer.Name="{}""#,
        escape_wmi_path_string(consumer_name)
    )
}

/// Formats the `REFERENCES OF` WQL query used to locate `__FilterToConsumerBinding` instances
/// bound to `filter_name` (matching C# `Library/WmiEvent.cs::DeleteBinding`).
pub fn format_binding_references_query(filter_name: &str) -> String {
    format!(
        "REFERENCES OF {{__EventFilter.Name='{}'}} WHERE ResultClass = __FilterToConsumerBinding",
        escape_wmi_path_string(filter_name)
    )
}

/// Mockable backend for managing permanent WMI event subscriptions in `root\subscription`
/// (`__EventFilter`, `CommandLineEventConsumer`, and `__FilterToConsumerBinding`),
/// matching C# `Library/WmiEvent.cs` and `Library/Hw.cs::TaskSet`.
pub trait WmiSubscriptionBackend: Send + Sync {
    /// Creates or updates the `__EventFilter`, `CommandLineEventConsumer`, and
    /// `__FilterToConsumerBinding` for `spec` inside `root\subscription`.
    fn install_subscription(&self, spec: &PermanentSubscriptionSpec) -> Result<()>;

    /// Deletes the `__FilterToConsumerBinding`, `CommandLineEventConsumer`, and
    /// `__EventFilter` for `spec` inside `root\subscription` (idempotent if absent).
    fn remove_subscription(&self, spec: &PermanentSubscriptionSpec) -> Result<()>;

    /// Returns `true` when filter, consumer, and binding all exist in `root\subscription`.
    fn has_subscription(&self, spec: &PermanentSubscriptionSpec) -> Result<bool>;
}

/// Concrete Win32 WMI permanent subscription backend operating on `root\subscription`.
///
/// Connects on demand during each operation so constructing a `Win32TaskScheduler`
/// does not fail on unprivileged startup when no subscription write is requested.
#[derive(Debug, Default, Clone, Copy)]
pub struct Win32WmiSubscriptionBackend;

impl Win32WmiSubscriptionBackend {
    pub const fn new() -> Self {
        Self
    }

    fn connect_subscription_services() -> Result<IWbemServices> {
        unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
                .map_err(BiosError::ComInit)?;

            let ns = BSTR::from(WMI_NS_SUBSCRIPTION);
            let empty = BSTR::new();
            let services = locator
                .ConnectServer(&ns, &empty, &empty, &empty, 0, &empty, None)
                .map_err(|e| BiosError::WmiConnect(WMI_NS_SUBSCRIPTION.to_string(), e))?;

            let _ = set_wmi_proxy_blanket(&services);

            Ok(services)
        }
    }

    fn remove_with_services(
        services: &IWbemServices,
        spec: &PermanentSubscriptionSpec,
    ) -> Result<()> {
        unsafe {
            // 1. Delete bindings first (WMI requires removing binding before filter/consumer).
            let refs_query = format_binding_references_query(&spec.filter_name);
            let lang = BSTR::from("WQL");
            let wql = BSTR::from(refs_query.as_str());
            if let Ok(enumerator) = services.ExecQuery(
                &lang,
                &wql,
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            ) {
                let _ = set_wmi_proxy_blanket(&enumerator);
                loop {
                    let mut objs = [None; 1];
                    let mut count = 0u32;
                    let hr =
                        enumerator.Next(WMI_SUBSCRIPTION_ENUM_TIMEOUT_MS, &mut objs, &mut count);
                    if hr.is_err() || hr.0 == WBEM_S_TIMEDOUT.0 || count == 0 {
                        break;
                    }
                    if let Some(obj) = objs[0].as_ref()
                        && let Some(relpath) = get_bstr_property(obj, "__RELPATH")
                    {
                        delete_instance_ignore_not_found(services, &relpath)?;
                    }
                }
            }

            // 2. Delete consumer and filter (idempotent if already absent).
            let consumer_path = format_consumer_relpath(&spec.consumer_name);
            delete_instance_ignore_not_found(services, &consumer_path)?;

            let filter_path = format_filter_relpath(&spec.filter_name);
            delete_instance_ignore_not_found(services, &filter_path)?;

            Ok(())
        }
    }
}

/// Checks whether a `__FilterToConsumerBinding.Consumer` WMI object reference matches
/// the expected `CommandLineEventConsumer` name (accepting both relative and full WMI paths).
pub(crate) fn binding_consumer_matches(consumer_ref: &str, expected_consumer_name: &str) -> bool {
    let expected_rel = format_consumer_relpath(expected_consumer_name).to_ascii_lowercase();
    let actual_lower = consumer_ref.trim().to_ascii_lowercase();
    actual_lower == expected_rel || actual_lower.ends_with(&format!(":{}", expected_rel))
}

impl WmiSubscriptionBackend for Win32WmiSubscriptionBackend {
    fn install_subscription(&self, spec: &PermanentSubscriptionSpec) -> Result<()> {
        let _com = ComInitGuard::init_mta();
        let services = Self::connect_subscription_services()?;
        // Remove stale objects first for clean idempotent re-registration.
        let _ = Self::remove_with_services(&services, spec);

        let install_res: Result<()> = unsafe {
            // 1. Create __EventFilter
            let filter_inst = spawn_wmi_instance(&services, "__EventFilter")?;
            put_bstr_property(&filter_inst, "Name", &spec.filter_name)?;
            put_bstr_property(&filter_inst, "EventNamespace", &spec.event_namespace)?;
            put_bstr_property(&filter_inst, "QueryLanguage", "WQL")?;
            put_bstr_property(&filter_inst, "Query", &spec.query)?;
            services
                .PutInstance(
                    &filter_inst,
                    WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_CREATE_OR_UPDATE.0),
                    None,
                    None,
                )
                .map_err(|e| {
                    OmenError::Wmi(format!(
                        "PutInstance(__EventFilter '{}') failed: {}",
                        spec.filter_name, e
                    ))
                })?;

            // 2. Create CommandLineEventConsumer
            let consumer_inst = spawn_wmi_instance(&services, "CommandLineEventConsumer")?;
            put_bstr_property(&consumer_inst, "Name", &spec.consumer_name)?;
            let exe_path = spec.executable_path();
            if !exe_path.is_empty() {
                put_bstr_property(&consumer_inst, "ExecutablePath", &exe_path)?;
            }
            put_bstr_property(
                &consumer_inst,
                "CommandLineTemplate",
                &spec.command_line_template,
            )?;
            services
                .PutInstance(
                    &consumer_inst,
                    WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_CREATE_OR_UPDATE.0),
                    None,
                    None,
                )
                .map_err(|e| {
                    OmenError::Wmi(format!(
                        "PutInstance(CommandLineEventConsumer '{}') failed: {}",
                        spec.consumer_name, e
                    ))
                })?;

            // 3. Create __FilterToConsumerBinding
            let binding_inst = spawn_wmi_instance(&services, "__FilterToConsumerBinding")?;
            let filter_ref = format_filter_relpath(&spec.filter_name);
            let consumer_ref = format_consumer_relpath(&spec.consumer_name);
            put_bstr_property(&binding_inst, "Filter", &filter_ref)?;
            put_bstr_property(&binding_inst, "Consumer", &consumer_ref)?;
            services
                .PutInstance(
                    &binding_inst,
                    WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_CREATE_OR_UPDATE.0),
                    None,
                    None,
                )
                .map_err(|e| {
                    OmenError::Wmi(format!(
                        "PutInstance(__FilterToConsumerBinding '{}') failed: {}",
                        spec.filter_name, e
                    ))
                })?;

            Ok(())
        };

        if let Err(err) = install_res {
            // Roll back any partially created filter/consumer so root\subscription stays clean.
            let _ = Self::remove_with_services(&services, spec);
            return Err(err);
        }

        Ok(())
    }

    fn remove_subscription(&self, spec: &PermanentSubscriptionSpec) -> Result<()> {
        let _com = ComInitGuard::init_mta();
        let services = Self::connect_subscription_services()?;
        Self::remove_with_services(&services, spec)
    }

    fn has_subscription(&self, spec: &PermanentSubscriptionSpec) -> Result<bool> {
        let _com = ComInitGuard::init_mta();
        let services = Self::connect_subscription_services()?;
        unsafe {
            let filter_path = format_filter_relpath(&spec.filter_name);
            if !wmi_object_exists(&services, &filter_path) {
                return Ok(false);
            }
            let consumer_path = format_consumer_relpath(&spec.consumer_name);
            if !wmi_object_exists(&services, &consumer_path) {
                return Ok(false);
            }

            let refs_query = format_binding_references_query(&spec.filter_name);
            let lang = BSTR::from("WQL");
            let wql = BSTR::from(refs_query.as_str());
            let Ok(enumerator) = services.ExecQuery(
                &lang,
                &wql,
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            ) else {
                return Ok(false);
            };
            let _ = set_wmi_proxy_blanket(&enumerator);
            loop {
                let mut objs = [None; 1];
                let mut count = 0u32;
                let hr = enumerator.Next(WMI_SUBSCRIPTION_ENUM_TIMEOUT_MS, &mut objs, &mut count);
                if hr.is_err() || hr.0 == WBEM_S_TIMEDOUT.0 || count == 0 {
                    break;
                }
                if let Some(obj) = objs[0].as_ref()
                    && let Some(consumer_prop) = get_bstr_property(obj, "Consumer")
                    && binding_consumer_matches(&consumer_prop, &spec.consumer_name)
                {
                    return Ok(true);
                }
            }
            Ok(false)
        }
    }
}

struct VariantGuard(VARIANT);

impl VariantGuard {
    fn init() -> Self {
        Self(unsafe { VariantInit() })
    }

    fn from_bstr(val: &str) -> Self {
        Self(unsafe { create_bstr_variant(val) })
    }
}

impl Drop for VariantGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = VariantClear(&mut self.0);
        }
    }
}

unsafe fn spawn_wmi_instance(
    services: &IWbemServices,
    class_name: &str,
) -> Result<IWbemClassObject> {
    unsafe {
        let bstr = BSTR::from(class_name);
        let mut class_obj: Option<IWbemClassObject> = None;
        services
            .GetObject(
                &bstr,
                WBEM_GENERIC_FLAG_TYPE(0),
                None,
                Some(&mut class_obj),
                None,
            )
            .map_err(|e| OmenError::Wmi(format!("GetObject({}) failed: {}", class_name, e)))?;
        let class_obj = class_obj
            .ok_or_else(|| OmenError::Wmi(format!("WMI class {} not found", class_name)))?;
        class_obj
            .SpawnInstance(0)
            .map_err(|e| OmenError::Wmi(format!("SpawnInstance({}) failed: {}", class_name, e)))
    }
}

unsafe fn put_bstr_property(obj: &IWbemClassObject, name: &str, value: &str) -> Result<()> {
    unsafe {
        let prop = BSTR::from(name);
        let var = VariantGuard::from_bstr(value);
        obj.Put(&prop, 0, &var.0, 0)
            .map_err(|e| OmenError::Wmi(format!("Failed to set WMI property '{}': {}", name, e)))
    }
}

unsafe fn get_bstr_property(obj: &IWbemClassObject, name: &str) -> Option<String> {
    unsafe {
        let prop = BSTR::from(name);
        let mut var = VariantGuard::init();
        let mut out = None;
        if obj.Get(&prop, 0, &mut var.0, None, None).is_ok() {
            let raw = &*var.0.Anonymous.Anonymous;
            if raw.vt == VT_BSTR {
                out = Some(raw.Anonymous.bstrVal.to_string());
            }
        }
        out
    }
}

unsafe fn wmi_object_exists(services: &IWbemServices, relpath: &str) -> bool {
    unsafe {
        let bstr = BSTR::from(relpath);
        let mut obj: Option<IWbemClassObject> = None;
        services
            .GetObject(&bstr, WBEM_GENERIC_FLAG_TYPE(0), None, Some(&mut obj), None)
            .is_ok()
            && obj.is_some()
    }
}

unsafe fn delete_instance_ignore_not_found(services: &IWbemServices, relpath: &str) -> Result<()> {
    unsafe {
        let bstr = BSTR::from(relpath);
        match services.DeleteInstance(&bstr, WBEM_GENERIC_FLAG_TYPE(0), None, None) {
            Ok(()) => Ok(()),
            Err(err) if err.code().0 == WBEM_E_NOT_FOUND.0 => Ok(()),
            Err(err) => Err(OmenError::Wmi(format!(
                "DeleteInstance('{}') failed: {}",
                relpath, err
            ))),
        }
    }
}

/// Reads the current NVIDIA Advanced Optimus `InternalMuxState` from the Registry.
///
/// Returns `None` gracefully on systems without the NVIDIA mux registry key
/// (matching C# `Hw.NvMuxGetState()`).
pub fn read_nv_mux_state() -> Option<NvMuxState> {
    let subkey: Vec<u16> = REG_MUX_KEY
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let value_name: Vec<u16> = REG_MUX_VALUE
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return None;
        }

        let mut val: u32 = 0;
        let mut val_size = std::mem::size_of::<u32>() as u32;
        let mut val_type = REG_DWORD;
        let res = RegQueryValueExW(
            hkey,
            PCWSTR(value_name.as_ptr()),
            None,
            Some(&mut val_type),
            Some(&mut val as *mut u32 as *mut u8),
            Some(&mut val_size),
        );
        let _ = RegCloseKey(hkey);

        if res.is_ok() && val_type == REG_DWORD && val_size == 4 {
            NvMuxState::from_u32(val)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WatcherMode {
    OmenKey,
    InternalMuxState,
}

struct WmiWatcherConn {
    // Kept alive so the WMI COM proxy backing `enumerator` remains valid.
    _services: IWbemServices,
    enumerator: IEnumWbemClassObject,
}

/// Concrete Win32 WMI notification query watcher using `IWbemServices::ExecNotificationQuery`.
pub struct Win32WmiEventWatcher {
    mode: WatcherMode,
    namespace: String,
    wql: String,
    conn: Mutex<Option<WmiWatcherConn>>,
    closed: AtomicBool,
}

unsafe impl Send for Win32WmiEventWatcher {}
unsafe impl Sync for Win32WmiEventWatcher {}

impl Win32WmiEventWatcher {
    /// Opens a live WMI notification watcher for the HP Omen Key (`root\wmi`, `hpqBEvnt`).
    pub fn watch_omen_key() -> Result<Self> {
        Self::connect(WatcherMode::OmenKey, WMI_NS_OMEN_KEY, WMI_QUERY_OMEN_KEY)
    }

    /// Opens a live WMI notification watcher for NVIDIA `InternalMuxState` changes (`root\default`).
    pub fn watch_mux_state() -> Result<Self> {
        Self::connect(
            WatcherMode::InternalMuxState,
            WMI_NS_REGISTRY,
            WMI_QUERY_MUX_CHANGE,
        )
    }

    fn connect(mode: WatcherMode, namespace: &str, wql: &str) -> Result<Self> {
        let conn = Self::connect_conn(namespace, wql)?;
        Ok(Self {
            mode,
            namespace: namespace.to_string(),
            wql: wql.to_string(),
            conn: Mutex::new(Some(conn)),
            closed: AtomicBool::new(false),
        })
    }

    fn connect_conn(namespace: &str, wql: &str) -> Result<WmiWatcherConn> {
        ensure_thread_com_mta();
        unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
                .map_err(BiosError::ComInit)?;

            let ns = BSTR::from(namespace);
            let empty = BSTR::new();
            let services = locator
                .ConnectServer(&ns, &empty, &empty, &empty, 0, &empty, None)
                .map_err(|e| BiosError::WmiConnect(namespace.to_string(), e))?;

            let _ = set_wmi_proxy_blanket(&services);

            let query_lang = BSTR::from("WQL");
            let query = BSTR::from(wql);
            let enumerator = services
                .ExecNotificationQuery(
                    &query_lang,
                    &query,
                    WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                    None,
                )
                .map_err(|e| {
                    OmenError::Wmi(format!(
                        "ExecNotificationQuery failed on '{}': {}",
                        namespace, e
                    ))
                })?;
            let _ = set_wmi_proxy_blanket(&enumerator);

            Ok(WmiWatcherConn {
                _services: services,
                enumerator,
            })
        }
    }
}

impl WmiEventSource for Win32WmiEventWatcher {
    fn poll_event(&self, timeout: Duration) -> Result<Option<WmiEventKind>> {
        ensure_thread_com_mta();
        if self.closed.load(Ordering::Acquire) {
            return Ok(None);
        }

        let effective_timeout = if timeout.is_zero() {
            Duration::ZERO
        } else {
            timeout.max(MIN_WIN32_WMI_NEXT_TIMEOUT)
        };
        let timeout_ms = effective_timeout.as_millis().min(i32::MAX as u128) as i32;
        let conn_guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let Some(conn) = conn_guard.as_ref() else {
            return Err(OmenError::Wmi(format!(
                "WMI event watcher disconnected on '{}'",
                self.namespace
            )));
        };
        let mut objs = [None; 1];
        let mut count = 0u32;

        let hr = unsafe { conn.enumerator.Next(timeout_ms, &mut objs, &mut count) };
        if hr.0 == WBEM_S_TIMEDOUT.0 || (hr.is_ok() && count == 0) {
            return Ok(None);
        }
        if hr.is_err() {
            return Err(OmenError::Wmi(format!(
                "WMI event Next() failed: 0x{:08X}",
                hr.0 as u32
            )));
        }

        let Some(obj) = objs[0].as_ref() else {
            return Ok(None);
        };

        match self.mode {
            WatcherMode::OmenKey => {
                let event_id =
                    unsafe { get_u32_property(obj, "eventId") }.unwrap_or(OMEN_KEY_EVENT_ID);
                let event_data =
                    unsafe { get_u32_property(obj, "eventData") }.unwrap_or(OMEN_KEY_EVENT_DATA);
                Ok(Some(WmiEventKind::OmenKey {
                    event_id,
                    event_data,
                }))
            }
            WatcherMode::InternalMuxState => {
                let state = read_nv_mux_state();
                Ok(Some(WmiEventKind::InternalMuxStateChanged { state }))
            }
        }
    }

    fn reconnect(&self) -> Result<()> {
        if self.closed.load(Ordering::Acquire) {
            return Ok(());
        }
        // Drop old COM proxies before establishing a fresh WMI session
        {
            let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            *guard = None;
        }
        let fresh = Self::connect_conn(&self.namespace, &self.wql)?;
        if !self.closed.load(Ordering::Acquire) {
            let mut guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(fresh);
        }
        Ok(())
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }
}

unsafe fn get_u32_property(obj: &IWbemClassObject, name: &str) -> Option<u32> {
    unsafe {
        let prop = BSTR::from(name);
        let mut var: VARIANT = VariantInit();
        let mut out = None;
        if obj.Get(&prop, 0, &mut var, None, None).is_ok() {
            let raw = &*var.Anonymous.Anonymous;
            if raw.vt == VT_UI4 {
                out = Some(raw.Anonymous.ulVal);
            } else if raw.vt == VT_I4 {
                out = Some(raw.Anonymous.lVal as u32);
            }
        }
        let _ = VariantClear(&mut var);
        out
    }
}

const WMI_RECONNECT_INITIAL_BACKOFF: Duration = Duration::from_secs(1);
const WMI_RECONNECT_MAX_BACKOFF: Duration = Duration::from_secs(30);
const WMI_RECONNECT_SLICE: Duration = Duration::from_millis(100);

fn sleep_interruptible(
    dur: Duration,
    stop: &AtomicBool,
    reconnect_gen: &AtomicU64,
    seen_gen: u64,
) -> bool {
    let deadline = Instant::now() + dur;
    while !stop.load(Ordering::Acquire) {
        if reconnect_gen.load(Ordering::Acquire) != seen_gen {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let step = deadline
            .saturating_duration_since(now)
            .min(WMI_RECONNECT_SLICE);
        std::thread::sleep(step);
    }
    true
}

/// Spawns one polling worker per `WmiEventSource` and merges events onto a single channel.
pub struct WmiEventMultiplexer {
    stop: Arc<AtomicBool>,
    reconnect_gen: Arc<AtomicU64>,
    sources: Vec<Arc<dyn WmiEventSource>>,
    rx: mpsc::Receiver<WmiEventKind>,
    handles: Vec<JoinHandle<()>>,
}

impl WmiEventMultiplexer {
    /// Starts background polling threads for each supplied `WmiEventSource` with automatic
    /// exponential-backoff reconnect (`1s..=30s`) on WMI errors.
    pub fn start(sources: Vec<Arc<dyn WmiEventSource>>, poll_interval: Duration) -> Self {
        Self::start_with_backoff(
            sources,
            poll_interval,
            WMI_RECONNECT_INITIAL_BACKOFF,
            WMI_RECONNECT_MAX_BACKOFF,
        )
    }

    /// Starts background polling threads with configurable reconnect backoff bounds.
    pub fn start_with_backoff(
        sources: Vec<Arc<dyn WmiEventSource>>,
        poll_interval: Duration,
        initial_backoff: Duration,
        max_backoff: Duration,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let reconnect_gen = Arc::new(AtomicU64::new(0));
        let (tx, rx) = mpsc::channel();
        let mut handles = Vec::with_capacity(sources.len());
        let initial_backoff = initial_backoff.max(Duration::from_millis(1));
        let max_backoff = max_backoff.max(initial_backoff);

        for (idx, source) in sources.iter().enumerate() {
            let stop_flag = stop.clone();
            let reconnect_counter = reconnect_gen.clone();
            let src = source.clone();
            let sender = tx.clone();
            match std::thread::Builder::new()
                .name(format!("omenmon-wmi-event-{}", idx))
                .spawn(move || {
                    ensure_thread_com_mta();
                    let mut seen_gen = reconnect_counter.load(Ordering::Acquire);
                    let mut backoff = initial_backoff;
                    let mut needs_reconnect = false;

                    while !stop_flag.load(Ordering::Acquire) {
                        let cur_gen = reconnect_counter.load(Ordering::Acquire);
                        if cur_gen != seen_gen {
                            seen_gen = cur_gen;
                            backoff = initial_backoff;
                            needs_reconnect = true;
                        }

                        if needs_reconnect {
                            match src.reconnect() {
                                Ok(()) => {
                                    needs_reconnect = false;
                                    backoff = initial_backoff;
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        "WMI event watcher {} reconnect failed ({}); retrying in {:?}",
                                        idx,
                                        err,
                                        backoff
                                    );
                                    if sleep_interruptible(
                                        backoff,
                                        &stop_flag,
                                        &reconnect_counter,
                                        seen_gen,
                                    ) {
                                        break;
                                    }
                                    backoff = backoff.saturating_mul(2).min(max_backoff);
                                    continue;
                                }
                            }
                        }

                        match src.poll_event(poll_interval) {
                            Ok(Some(ev)) => {
                                backoff = initial_backoff;
                                if sender.send(ev).is_err() {
                                    break;
                                }
                            }
                            Ok(None) => {
                                backoff = initial_backoff;
                            }
                            Err(err) => {
                                tracing::warn!(
                                    "WMI event watcher {} error ({}); scheduling reconnect in {:?}",
                                    idx,
                                    err,
                                    backoff
                                );
                                if sleep_interruptible(
                                    backoff,
                                    &stop_flag,
                                    &reconnect_counter,
                                    seen_gen,
                                ) {
                                    break;
                                }
                                backoff = backoff.saturating_mul(2).min(max_backoff);
                                needs_reconnect = true;
                            }
                        }
                    }
                }) {
                Ok(handle) => handles.push(handle),
                Err(err) => {
                    tracing::error!(
                        "Failed to spawn WMI event watcher thread {}: {}",
                        idx,
                        err
                    );
                }
            }
        }

        Self {
            stop,
            reconnect_gen,
            sources,
            rx,
            handles,
        }
    }

    /// Signals all watcher threads to interrupt any backoff wait and re-establish their WMI
    /// subscriptions immediately (e.g. after `PowerEvent::Resume`).
    pub fn trigger_reconnect(&self) {
        self.reconnect_gen.fetch_add(1, Ordering::AcqRel);
    }

    /// Waits up to `timeout` for the next event from any registered source.
    pub fn recv_timeout(&self, timeout: Duration) -> Option<WmiEventKind> {
        self.rx.recv_timeout(timeout).ok()
    }

    /// Non-blocking poll for any queued event.
    pub fn try_recv(&self) -> Option<WmiEventKind> {
        self.rx.try_recv().ok()
    }

    /// Stops all watcher threads and waits for them to exit.
    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::Release);
        for src in &self.sources {
            src.close();
        }
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

impl Drop for WmiEventMultiplexer {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct MockWmiEventSource {
        queue: Mutex<VecDeque<WmiEventKind>>,
        closed: AtomicBool,
    }

    impl MockWmiEventSource {
        fn with_events(events: Vec<WmiEventKind>) -> Arc<Self> {
            Arc::new(Self {
                queue: Mutex::new(events.into()),
                closed: AtomicBool::new(false),
            })
        }
    }

    impl WmiEventSource for MockWmiEventSource {
        fn poll_event(&self, timeout: Duration) -> Result<Option<WmiEventKind>> {
            if self.closed.load(Ordering::Acquire) {
                return Ok(None);
            }
            if let Some(ev) = self.queue.lock().unwrap().pop_front() {
                return Ok(Some(ev));
            }
            std::thread::sleep(timeout.min(Duration::from_millis(5)));
            Ok(None)
        }

        fn close(&self) {
            self.closed.store(true, Ordering::Release);
        }
    }

    #[test]
    fn test_wmi_event_multiplexer_receives_omen_key_and_mux_events() {
        let key_src: Arc<dyn WmiEventSource> =
            MockWmiEventSource::with_events(vec![WmiEventKind::OmenKey {
                event_id: OMEN_KEY_EVENT_ID,
                event_data: OMEN_KEY_EVENT_DATA,
            }]);
        let mux_src: Arc<dyn WmiEventSource> =
            MockWmiEventSource::with_events(vec![WmiEventKind::InternalMuxStateChanged {
                state: Some(NvMuxState::Discrete),
            }]);

        let mux = WmiEventMultiplexer::start(vec![key_src, mux_src], Duration::from_millis(5));
        let mut received = Vec::new();
        for _ in 0..2 {
            if let Some(ev) = mux.recv_timeout(Duration::from_secs(2)) {
                received.push(ev);
            }
        }
        mux.stop();

        assert_eq!(received.len(), 2);
        assert!(received.contains(&WmiEventKind::OmenKey {
            event_id: 29,
            event_data: 8613,
        }));
        assert!(received.contains(&WmiEventKind::InternalMuxStateChanged {
            state: Some(NvMuxState::Discrete),
        }));
    }

    #[test]
    fn test_omen_key_and_mux_helpers_and_subscription_specs() {
        assert!(is_omen_key_event(29, 8613));
        assert!(!is_omen_key_event(29, 0));
        assert!(!is_omen_key_event(1, 8613));

        assert_eq!(NvMuxState::from_u32(1), Some(NvMuxState::Optimus));
        assert_eq!(NvMuxState::from_u32(2), Some(NvMuxState::Discrete));
        assert_eq!(NvMuxState::from_u32(0), None);
        assert_eq!(NvMuxState::from_u32(99), None);

        assert!(PermanentSubscriptionSpec::for_task(TaskKind::Gui, "schtasks.exe").is_none());

        let key_spec =
            PermanentSubscriptionSpec::for_task(TaskKind::Key, r"C:\Windows\System32\schtasks.exe")
                .expect("Key spec");
        assert_eq!(key_spec.filter_name, "OmenMonKeyFilter");
        assert_eq!(key_spec.consumer_name, "OmenMonKeyConsumer");
        assert_eq!(key_spec.event_namespace, r"root\wmi");
        assert!(key_spec.query.contains("hpqBEvnt"));
        assert!(key_spec.command_line_template.contains("\"OmenMon Key\""));

        let mux_spec =
            PermanentSubscriptionSpec::for_task(TaskKind::Mux, r"C:\Windows\System32\schtasks.exe")
                .expect("Mux spec");
        assert_eq!(mux_spec.filter_name, "OmenMonMuxFilter");
        assert_eq!(mux_spec.consumer_name, "OmenMonMuxConsumer");
        assert_eq!(mux_spec.event_namespace, r"root\default");
        assert!(mux_spec.query.contains("InternalMuxState"));
        assert!(mux_spec.command_line_template.contains("\"OmenMon Mux\""));

        assert_eq!(
            escape_wql_backslashes(r"SYSTEM\CurrentControlSet"),
            r"SYSTEM\\CurrentControlSet"
        );
        assert_eq!(
            key_spec.executable_path(),
            r"C:\Windows\System32\schtasks.exe"
        );
        assert_eq!(
            format_filter_relpath("OmenMonKeyFilter"),
            r#"__EventFilter.Name="OmenMonKeyFilter""#
        );
        assert_eq!(
            format_consumer_relpath("OmenMonKeyConsumer"),
            r#"CommandLineEventConsumer.Name="OmenMonKeyConsumer""#
        );
        assert_eq!(
            format_binding_references_query("OmenMonKeyFilter"),
            "REFERENCES OF {__EventFilter.Name='OmenMonKeyFilter'} WHERE ResultClass = __FilterToConsumerBinding"
        );
        assert!(
            key_spec
                .command_line_template
                .starts_with(r#""C:\Windows\System32\schtasks.exe" /run /tn "#)
        );
        assert!(binding_consumer_matches(
            r#"CommandLineEventConsumer.Name="OmenMonKeyConsumer""#,
            "OmenMonKeyConsumer"
        ));
        assert!(binding_consumer_matches(
            r#"\\.\root\subscription:CommandLineEventConsumer.Name="OmenMonKeyConsumer""#,
            "OmenMonKeyConsumer"
        ));
        assert!(!binding_consumer_matches(
            r#"CommandLineEventConsumer.Name="SomeOtherConsumer""#,
            "OmenMonKeyConsumer"
        ));
    }

    #[test]
    fn test_wmi_event_multiplexer_reconnects_after_error_and_on_trigger() {
        struct FlakyEventSource {
            fail_polls_remaining: std::sync::atomic::AtomicUsize,
            fail_reconnects_remaining: std::sync::atomic::AtomicUsize,
            reconnect_calls: AtomicU64,
            emitted: AtomicBool,
            closed: AtomicBool,
        }

        impl WmiEventSource for FlakyEventSource {
            fn poll_event(&self, timeout: Duration) -> Result<Option<WmiEventKind>> {
                if self.closed.load(Ordering::Acquire) {
                    return Ok(None);
                }
                if self
                    .fail_polls_remaining
                    .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
                    .is_ok()
                {
                    return Err(OmenError::Wmi("simulated post-sleep WMI disconnect".into()));
                }
                if !self.emitted.swap(true, Ordering::AcqRel) {
                    return Ok(Some(WmiEventKind::OmenKey {
                        event_id: OMEN_KEY_EVENT_ID,
                        event_data: OMEN_KEY_EVENT_DATA,
                    }));
                }
                std::thread::sleep(timeout.min(Duration::from_millis(5)));
                Ok(None)
            }

            fn reconnect(&self) -> Result<()> {
                self.reconnect_calls.fetch_add(1, Ordering::AcqRel);
                if self
                    .fail_reconnects_remaining
                    .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1))
                    .is_ok()
                {
                    return Err(OmenError::Wmi("simulated winmgmt still starting".into()));
                }
                Ok(())
            }

            fn close(&self) {
                self.closed.store(true, Ordering::Release);
            }
        }

        let flaky = Arc::new(FlakyEventSource {
            fail_polls_remaining: std::sync::atomic::AtomicUsize::new(1),
            fail_reconnects_remaining: std::sync::atomic::AtomicUsize::new(1),
            reconnect_calls: AtomicU64::new(0),
            emitted: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        });

        let mux = WmiEventMultiplexer::start_with_backoff(
            vec![flaky.clone()],
            Duration::from_millis(5),
            Duration::from_millis(5),
            Duration::from_millis(20),
        );

        let ev = mux
            .recv_timeout(Duration::from_secs(2))
            .expect("watcher must recover after error + failed reconnect and deliver event");
        assert_eq!(
            ev,
            WmiEventKind::OmenKey {
                event_id: OMEN_KEY_EVENT_ID,
                event_data: OMEN_KEY_EVENT_DATA,
            }
        );
        let calls_after_recovery = flaky.reconnect_calls.load(Ordering::Acquire);
        assert!(
            calls_after_recovery >= 2,
            "expected at least 2 reconnect attempts (1 failed + 1 succeeded), got {}",
            calls_after_recovery
        );

        // Proactive trigger_reconnect (e.g. PowerEvent::Resume) invokes reconnect()
        mux.trigger_reconnect();
        let deadline = Instant::now() + Duration::from_secs(1);
        while flaky.reconnect_calls.load(Ordering::Acquire) <= calls_after_recovery
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(flaky.reconnect_calls.load(Ordering::Acquire) > calls_after_recovery);
        mux.stop();
    }

    #[test]
    fn test_wmi_event_multiplexer_stop_interrupts_long_backoff() {
        struct AlwaysFailingSource {
            closed: AtomicBool,
        }

        impl WmiEventSource for AlwaysFailingSource {
            fn poll_event(&self, _timeout: Duration) -> Result<Option<WmiEventKind>> {
                if self.closed.load(Ordering::Acquire) {
                    return Ok(None);
                }
                Err(OmenError::Wmi("always fails".into()))
            }
            fn reconnect(&self) -> Result<()> {
                Err(OmenError::Wmi("reconnect fails".into()))
            }
            fn close(&self) {
                self.closed.store(true, Ordering::Release);
            }
        }

        let src = Arc::new(AlwaysFailingSource {
            closed: AtomicBool::new(false),
        });
        let mux = WmiEventMultiplexer::start_with_backoff(
            vec![src],
            Duration::from_millis(5),
            Duration::from_secs(30),
            Duration::from_secs(30),
        );
        std::thread::sleep(Duration::from_millis(25));
        let start = Instant::now();
        mux.stop();
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "stop() must interrupt 30s backoff promptly (took {:?})",
            start.elapsed()
        );
    }
}
