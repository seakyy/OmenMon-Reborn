use crate::error::{BiosError, BiosResult, OmenError, Result};
use crate::hw::bios_types::BiosCmd;
use crate::hw::traits::BiosClient;
use crate::os::com::{create_bstr_variant, ensure_thread_com_mta, set_wmi_proxy_blanket};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::Mutex;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Variant::{VT_BSTR, VT_I4, VT_UI1, VT_UI4, VariantClear, VariantInit};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_GENERIC_FLAG_TYPE, WBEM_S_TIMEDOUT, WbemLocator,
};
use windows::core::BSTR;

const WMI_BATTERY_CARE_TIMEOUT_MS: i32 = 10_000;

/// HP Instrumented BIOS WMI namespace (matching root `BatteryManager.cs`).
pub const HP_INSTRUMENTED_BIOS_NAMESPACE: &str = r"root\HP\InstrumentedBIOS";

/// WMI class exposing readable HP BIOS settings.
pub const HP_BIOS_SETTING_CLASS: &str = "HP_BIOSSetting";

/// WMI interface class exposing `SetBiosSetting`.
pub const HP_BIOS_SETTING_INTERFACE_CLASS: &str = "HP_BIOSSettingInterface";

/// Canonical HP BIOS setting name for Battery Care / charge limit.
pub const BATTERY_CARE_SETTING_NAME: &str = "Battery Care Function";

/// Alternate HP BIOS setting name exposed on modern HP OMEN/Victus firmwares
/// (`Enable` ~80% / `Disable` 100%, matching `OmenForge`).
pub const ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME: &str = "Adaptive Battery Extender";

/// Supported HP Battery Care charge-limit thresholds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BatteryCareLimit {
    Percent50,
    Percent80,
    Percent100,
}

impl BatteryCareLimit {
    /// Returns the exact HP BIOS setting value string (`"50%"`, `"80%"`, `"100%"`).
    pub const fn as_bios_value(self) -> &'static str {
        match self {
            Self::Percent50 => "50%",
            Self::Percent80 => "80%",
            Self::Percent100 => "100%",
        }
    }

    /// Returns the charge ceiling percentage (`50`, `80`, or `100`).
    pub const fn as_percent(self) -> u8 {
        match self {
            Self::Percent50 => 50,
            Self::Percent80 => 80,
            Self::Percent100 => 100,
        }
    }

    /// Parses user CLI/GUI input (`"80%"`, `"80"`, `"on"`, `"100%"`, `"off"`, `"50%"`)
    /// or raw HP `HP_BIOSSetting.Value` strings (including starred lists like `"50%,*80%,100%"`).
    pub fn parse_str(input: &str) -> Option<Self> {
        let active = extract_active_bios_value(input);
        match active.trim().to_ascii_lowercase().as_str() {
            "50%" | "50" => Some(Self::Percent50),
            "80%" | "80" | "on" | "enable" | "enabled" | "true" => Some(Self::Percent80),
            "100%" | "100" | "off" | "disable" | "disabled" | "false" => Some(Self::Percent100),
            _ => None,
        }
    }
}

impl fmt::Display for BatteryCareLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_bios_value())
    }
}

/// Extracts the currently active option from an HP `HP_BIOSSetting.Value` string.
///
/// HP BIOS commonly encodes enum settings as comma-separated lists with a leading `*`
/// marking the active entry (e.g. `"50%,*80%,100%"` -> `"80%"`). Plain values such as
/// `"80%"` are returned trimmed as-is.
pub fn extract_active_bios_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains(',') {
        for part in trimmed.split(',') {
            let p = part.trim();
            if let Some(rest) = p.strip_prefix('*') {
                return rest.trim().to_string();
            }
        }
    }
    trimmed.trim_start_matches('*').trim().to_string()
}

/// Describes a single battery-related entry from `HP_BIOSSetting`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BiosBatterySetting {
    pub name: String,
    pub raw_value: String,
    pub active_value: String,
}

impl BiosBatterySetting {
    pub fn new(name: impl Into<String>, raw_value: impl Into<String>) -> Self {
        let raw_value = raw_value.into();
        let active_value = extract_active_bios_value(&raw_value);
        Self {
            name: name.into(),
            raw_value,
            active_value,
        }
    }
}

/// Combined HP Battery Care / Adaptive Battery Extender state derived from a single
/// `HP_BIOSSetting` WMI enumeration (avoiding 3 separate full-table queries at startup).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatteryCareStatusSnapshot {
    pub limit: Option<BatteryCareLimit>,
    pub detected_setting_name: Option<String>,
    pub adaptive_battery_extender: Option<bool>,
}

/// Extracts `limit`, `detected_setting_name`, and `adaptive_battery_extender` from an already
/// fetched slice of `HP_BIOSSetting` entries without issuing additional WMI queries.
pub fn extract_battery_care_status(settings: &[BiosBatterySetting]) -> BatteryCareStatusSnapshot {
    let battery_care_row = settings
        .iter()
        .find(|s| s.name.eq_ignore_ascii_case(BATTERY_CARE_SETTING_NAME))
        .or_else(|| {
            settings
                .iter()
                .find(|s| s.name.to_ascii_lowercase().contains("battery care"))
        });

    let abe_row = settings.iter().find(|s| {
        s.name
            .eq_ignore_ascii_case(ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME)
    });

    let adaptive_battery_extender = abe_row.and_then(|s| parse_enable_disable(&s.raw_value));

    let detected_setting_name = battery_care_row
        .map(|s| s.name.clone())
        .or_else(|| abe_row.map(|s| s.name.clone()));

    let limit = if let Some(found) = battery_care_row {
        BatteryCareLimit::parse_str(&found.raw_value)
    } else {
        adaptive_battery_extender.map(|enabled| {
            if enabled {
                BatteryCareLimit::Percent80
            } else {
                BatteryCareLimit::Percent100
            }
        })
    };

    BatteryCareStatusSnapshot {
        limit,
        detected_setting_name,
        adaptive_battery_extender,
    }
}

/// Decodes the unsigned return code from `HP_BIOSSettingInterface.SetBiosSetting`.
pub fn describe_hp_bios_setting_return_code(code: u32) -> &'static str {
    match code {
        0 => "Success",
        1 => "Not supported",
        2 => "Unknown error",
        3 => "Timeout",
        4 => "Failed",
        5 => "Invalid parameter",
        6 => "Access denied (Administrator privileges or BIOS setup password required)",
        _ => "Unrecognized HP BIOS return code",
    }
}

/// Mockable high-level Battery Care client trait.
pub trait BatteryCareClient: Send + Sync {
    /// Returns all `HP_BIOSSetting` rows whose name contains `"Battery"` (case-insensitive).
    fn list_battery_settings(&self) -> Result<Vec<BiosBatterySetting>>;

    /// Queries the current charge-limit state from `"Battery Care Function"` or
    /// `"Adaptive Battery Extender"`, if exposed by BIOS.
    fn get_battery_care_limit(&self) -> Result<Option<BatteryCareLimit>>;

    /// Sets `"Battery Care Function"` (`"50%"`/`"80%"`/`"100%"`) or `"Adaptive Battery Extender"`
    /// (`"Enable"`/`"Disable"`) with an optional BIOS setup password.
    fn set_battery_care_limit(
        &self,
        limit: BatteryCareLimit,
        bios_password: Option<&str>,
    ) -> Result<()>;

    /// Invokes `HP_BIOSSettingInterface.SetBiosSetting(Name, Value, Password)` for any setting name.
    fn set_bios_setting(
        &self,
        setting_name: &str,
        value: &str,
        bios_password: Option<&str>,
    ) -> Result<()>;

    /// Queries `"Adaptive Battery Extender"` specifically (`Some(true)` = Enabled,
    /// `Some(false)` = Disabled, `None` = not exposed by BIOS).
    fn get_adaptive_battery_extender(&self) -> Result<Option<bool>> {
        let settings = self.list_battery_settings()?;
        let found = settings.iter().find(|s| {
            s.name
                .eq_ignore_ascii_case(ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME)
        });
        Ok(found.and_then(|s| parse_enable_disable(&s.raw_value)))
    }

    /// Sets `"Adaptive Battery Extender"` (`"Enable"` / `"Disable"`).
    fn set_adaptive_battery_extender(
        &self,
        enabled: bool,
        bios_password: Option<&str>,
    ) -> Result<()> {
        self.set_bios_setting(
            ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME,
            if enabled { "Enable" } else { "Disable" },
            bios_password,
        )
    }

    /// Returns whichever HP charge-limit BIOS setting name is present on this platform
    /// (`"Battery Care Function"` or `"Adaptive Battery Extender"`).
    fn detected_setting_name(&self) -> Result<Option<String>> {
        let settings = self.list_battery_settings()?;
        if let Some(s) = settings
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(BATTERY_CARE_SETTING_NAME))
            .or_else(|| {
                settings
                    .iter()
                    .find(|s| s.name.to_ascii_lowercase().contains("battery care"))
            })
        {
            return Ok(Some(s.name.clone()));
        }
        if let Some(s) = settings.iter().find(|s| {
            s.name
                .eq_ignore_ascii_case(ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME)
        }) {
            return Ok(Some(s.name.clone()));
        }
        Ok(None)
    }

    /// Queries `limit`, `detected_setting_name`, and `adaptive_battery_extender` in a single
    /// `HP_BIOSSetting` WMI enumeration instead of 3 separate full-table queries.
    fn get_status_snapshot(&self) -> Result<BatteryCareStatusSnapshot> {
        let settings = self.list_battery_settings()?;
        Ok(extract_battery_care_status(&settings))
    }
}

/// Parses `"Enable"`/`"Enabled"` or `"Disable"`/`"Disabled"` (including starred option lists).
pub fn parse_enable_disable(raw: &str) -> Option<bool> {
    let active = extract_active_bios_value(raw);
    match active.trim().to_ascii_lowercase().as_str() {
        "enable" | "enabled" | "on" | "true" | "1" => Some(true),
        "disable" | "disabled" | "off" | "false" | "0" => Some(false),
        _ => None,
    }
}

/// Selects the most informative value string when an `HP_BIOSSetting` instance exposes
/// both `Value` (often a starred option list like `"50%,*80%,100%"`) and `CurrentValue`
/// (e.g. `"Enable"` on modern HP OMEN/Victus firmwares).
pub fn select_hp_bios_setting_value(
    value_prop: Option<String>,
    current_value_prop: Option<String>,
) -> String {
    let val = value_prop
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let cur = current_value_prop
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    match (val, cur) {
        (Some(v), _) if v.contains('*') => v,
        (_, Some(c)) => c,
        (Some(v), None) => v,
        (None, None) => String::new(),
    }
}

/// Low-level transport abstraction underneath `WmiBatteryCareClient` for deterministic unit testing.
pub trait BatteryCareTransport: Send + Sync {
    fn query_all_bios_settings(&self) -> Result<Vec<(String, String)>>;
    fn invoke_set_bios_setting(
        &self,
        setting_name: &str,
        value: &str,
        password: &str,
    ) -> Result<u32>;
}

struct WmiBatteryCareState {
    services: IWbemServices,
    interface_path: BSTR,
}

impl WmiBatteryCareState {
    fn connect() -> Result<Self> {
        ensure_thread_com_mta();
        unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
                .map_err(BiosError::ComInit)?;

            let namespace = BSTR::from(HP_INSTRUMENTED_BIOS_NAMESPACE);
            let empty = BSTR::new();
            let services = locator
                .ConnectServer(&namespace, &empty, &empty, &empty, 0, &empty, None)
                .map_err(|e| {
                    BiosError::WmiConnect(HP_INSTRUMENTED_BIOS_NAMESPACE.to_string(), e)
                })?;

            let _ = set_wmi_proxy_blanket(&services);

            let path = query_interface_relpath(&services)
                .unwrap_or_else(|| HP_BIOS_SETTING_INTERFACE_CLASS.to_string());

            Ok(Self {
                services,
                interface_path: BSTR::from(path),
            })
        }
    }
}

/// Concrete Win32 WMI transport connecting to `root\HP\InstrumentedBIOS`.
pub struct WmiBatteryCareTransport {
    state: Mutex<WmiBatteryCareState>,
}

unsafe impl Send for WmiBatteryCareTransport {}
unsafe impl Sync for WmiBatteryCareTransport {}

impl WmiBatteryCareTransport {
    pub fn connect() -> Result<Self> {
        let state = WmiBatteryCareState::connect()?;
        Ok(Self {
            state: Mutex::new(state),
        })
    }

    fn reconnect_locked(state: &mut WmiBatteryCareState) -> Result<()> {
        let fresh = WmiBatteryCareState::connect()?;
        *state = fresh;
        Ok(())
    }

    unsafe fn query_all_bios_settings_once(
        state: &WmiBatteryCareState,
    ) -> Result<Vec<(String, String)>> {
        unsafe {
            let lang = BSTR::from("WQL");
            // Use SELECT * so older firmwares lacking CurrentValue and newer firmwares exposing
            // CurrentValue (e.g. Adaptive Battery Extender) both succeed cleanly.
            let query = BSTR::from("SELECT * FROM HP_BIOSSetting");
            let enumerator = state
                .services
                .ExecQuery(
                    &lang,
                    &query,
                    WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                    None,
                )
                .map_err(|e| {
                    OmenError::Wmi(format!(
                        "Failed to query {} in {}: {}",
                        HP_BIOS_SETTING_CLASS, HP_INSTRUMENTED_BIOS_NAMESPACE, e
                    ))
                })?;
            let _ = set_wmi_proxy_blanket(&enumerator);

            let mut out = Vec::new();
            loop {
                let mut objs = [None; 1];
                let mut count = 0u32;
                let hr = enumerator.Next(WMI_BATTERY_CARE_TIMEOUT_MS, &mut objs, &mut count);
                if hr.0 == WBEM_S_TIMEDOUT.0 {
                    return Err(OmenError::Wmi(format!(
                        "Timed out enumerating {} in {} after {} ms",
                        HP_BIOS_SETTING_CLASS,
                        HP_INSTRUMENTED_BIOS_NAMESPACE,
                        WMI_BATTERY_CARE_TIMEOUT_MS
                    )));
                }
                if hr.is_err() {
                    return Err(OmenError::Wmi(format!(
                        "Failed enumerating {} in {}: 0x{:08X}",
                        HP_BIOS_SETTING_CLASS, HP_INSTRUMENTED_BIOS_NAMESPACE, hr.0 as u32
                    )));
                }
                if count == 0 {
                    break;
                }
                if let Some(obj) = objs[0].as_ref()
                    && let Some(name) = get_bstr_property(obj, "Name")
                {
                    let val_prop = get_bstr_property(obj, "Value");
                    let cur_prop = get_bstr_property(obj, "CurrentValue");
                    let value = select_hp_bios_setting_value(val_prop, cur_prop);
                    out.push((name, value));
                }
            }
            Ok(out)
        }
    }

    unsafe fn invoke_set_bios_setting_once(
        state: &WmiBatteryCareState,
        setting_name: &str,
        value: &str,
        password: &str,
    ) -> Result<u32> {
        unsafe {
            let class_name = BSTR::from(HP_BIOS_SETTING_INTERFACE_CLASS);
            let mut class_obj: Option<IWbemClassObject> = None;
            state
                .services
                .GetObject(
                    &class_name,
                    WBEM_GENERIC_FLAG_TYPE(0),
                    None,
                    Some(&mut class_obj),
                    None,
                )
                .map_err(|e| {
                    OmenError::Wmi(format!(
                        "Failed to load {} class: {}",
                        HP_BIOS_SETTING_INTERFACE_CLASS, e
                    ))
                })?;
            let class_obj = class_obj.ok_or_else(|| {
                OmenError::Wmi(format!("{} not found", HP_BIOS_SETTING_INTERFACE_CLASS))
            })?;

            let method_name = BSTR::from("SetBiosSetting");
            let mut in_param_def: Option<IWbemClassObject> = None;
            class_obj
                .GetMethod(&method_name, 0, &mut in_param_def, std::ptr::null_mut())
                .map_err(|e| OmenError::Wmi(format!("GetMethod(SetBiosSetting) failed: {}", e)))?;
            let in_param_def = in_param_def
                .ok_or_else(|| OmenError::Wmi("SetBiosSetting input schema missing".into()))?;

            let in_params = in_param_def
                .SpawnInstance(0)
                .map_err(|e| OmenError::Wmi(format!("SpawnInstance failed: {}", e)))?;

            put_bstr_property(&in_params, "Name", setting_name)?;
            put_bstr_property(&in_params, "Value", value)?;
            put_bstr_property(&in_params, "Password", password)?;

            let mut out_params: Option<IWbemClassObject> = None;
            state
                .services
                .ExecMethod(
                    &state.interface_path,
                    &method_name,
                    WBEM_GENERIC_FLAG_TYPE(0),
                    None,
                    &in_params,
                    Some(&mut out_params),
                    None,
                )
                .map_err(|e| OmenError::Wmi(format!("ExecMethod(SetBiosSetting) failed: {}", e)))?;

            let out_params = out_params
                .ok_or_else(|| OmenError::Wmi("SetBiosSetting returned no output object".into()))?;
            let code = get_u32_property(&out_params, "Return").ok_or_else(|| {
                OmenError::Wmi("SetBiosSetting output missing Return code".into())
            })?;
            Ok(code)
        }
    }
}

unsafe fn query_interface_relpath(services: &IWbemServices) -> Option<String> {
    unsafe {
        let lang = BSTR::from("WQL");
        let query = BSTR::from("SELECT __RELPATH, InstanceName FROM HP_BIOSSettingInterface");
        let enumerator = services
            .ExecQuery(
                &lang,
                &query,
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )
            .ok()?;
        let _ = set_wmi_proxy_blanket(&enumerator);

        let mut objs = [None; 1];
        let mut count = 0u32;
        if enumerator
            .Next(WMI_BATTERY_CARE_TIMEOUT_MS, &mut objs, &mut count)
            .is_ok()
            && count > 0
            && let Some(obj) = objs[0].as_ref()
        {
            if let Some(relpath) = get_bstr_property(obj, "__RELPATH").filter(|s| !s.is_empty()) {
                return Some(relpath);
            }
            if let Some(inst) = get_bstr_property(obj, "InstanceName").filter(|s| !s.is_empty()) {
                let escaped = inst.replace('\\', "\\\\");
                return Some(format!(
                    r#"{}.InstanceName="{}""#,
                    HP_BIOS_SETTING_INTERFACE_CLASS, escaped
                ));
            }
        }
        None
    }
}

impl BatteryCareTransport for WmiBatteryCareTransport {
    fn query_all_bios_settings(&self) -> Result<Vec<(String, String)>> {
        ensure_thread_com_mta();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match unsafe { Self::query_all_bios_settings_once(&state) } {
            Ok(rows) => Ok(rows),
            Err(err) => {
                tracing::warn!(
                    "WMI Battery Care query failed ({}); reconnecting once and retrying",
                    err
                );
                Self::reconnect_locked(&mut state)?;
                unsafe { Self::query_all_bios_settings_once(&state) }
            }
        }
    }

    fn invoke_set_bios_setting(
        &self,
        setting_name: &str,
        value: &str,
        password: &str,
    ) -> Result<u32> {
        ensure_thread_com_mta();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match unsafe { Self::invoke_set_bios_setting_once(&state, setting_name, value, password) } {
            Ok(code) => Ok(code),
            Err(err) => {
                tracing::warn!(
                    "WMI Battery Care SetBiosSetting failed ({}); reconnecting once and retrying",
                    err
                );
                Self::reconnect_locked(&mut state)?;
                unsafe { Self::invoke_set_bios_setting_once(&state, setting_name, value, password) }
            }
        }
    }
}

/// Concrete `BatteryCareClient` backed by `root\HP\InstrumentedBIOS` (or an injected mock transport).
pub struct WmiBatteryCareClient {
    transport: Box<dyn BatteryCareTransport>,
}

impl WmiBatteryCareClient {
    /// Connects to live WMI `root\HP\InstrumentedBIOS`.
    pub fn connect() -> Result<Self> {
        let transport = WmiBatteryCareTransport::connect()?;
        Ok(Self::with_transport(Box::new(transport)))
    }

    /// Creates a client with an injected transport (for deterministic tests).
    pub fn with_transport(transport: Box<dyn BatteryCareTransport>) -> Self {
        Self { transport }
    }
}

impl BatteryCareClient for WmiBatteryCareClient {
    fn list_battery_settings(&self) -> Result<Vec<BiosBatterySetting>> {
        let all = self.transport.query_all_bios_settings()?;
        Ok(all
            .into_iter()
            .filter(|(name, _)| name.to_ascii_lowercase().contains("battery"))
            .map(|(name, raw_value)| BiosBatterySetting::new(name, raw_value))
            .collect())
    }

    fn get_battery_care_limit(&self) -> Result<Option<BatteryCareLimit>> {
        let settings = self.list_battery_settings()?;
        if let Some(found) = settings
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(BATTERY_CARE_SETTING_NAME))
            .or_else(|| {
                settings
                    .iter()
                    .find(|s| s.name.to_ascii_lowercase().contains("battery care"))
            })
        {
            return Ok(BatteryCareLimit::parse_str(&found.raw_value));
        }

        if let Some(abe) = settings.iter().find(|s| {
            s.name
                .eq_ignore_ascii_case(ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME)
        }) {
            return Ok(parse_enable_disable(&abe.raw_value).map(|enabled| {
                if enabled {
                    BatteryCareLimit::Percent80
                } else {
                    BatteryCareLimit::Percent100
                }
            }));
        }

        Ok(None)
    }

    fn set_battery_care_limit(
        &self,
        limit: BatteryCareLimit,
        bios_password: Option<&str>,
    ) -> Result<()> {
        if let Ok(settings) = self.list_battery_settings() {
            if let Some(bcf) = settings
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(BATTERY_CARE_SETTING_NAME))
                .or_else(|| {
                    settings
                        .iter()
                        .find(|s| s.name.to_ascii_lowercase().contains("battery care"))
                })
            {
                return self.set_bios_setting(&bcf.name, limit.as_bios_value(), bios_password);
            }

            if settings.iter().any(|s| {
                s.name
                    .eq_ignore_ascii_case(ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME)
            }) {
                return match limit {
                    BatteryCareLimit::Percent80 => {
                        self.set_adaptive_battery_extender(true, bios_password)
                    }
                    BatteryCareLimit::Percent100 => {
                        self.set_adaptive_battery_extender(false, bios_password)
                    }
                    BatteryCareLimit::Percent50 => Err(OmenError::Wmi(
                        "Adaptive Battery Extender only supports Enable (~80%) and Disable (100%), not 50%".into(),
                    )),
                };
            }
        }

        self.set_bios_setting(
            BATTERY_CARE_SETTING_NAME,
            limit.as_bios_value(),
            bios_password,
        )
    }

    fn set_bios_setting(
        &self,
        setting_name: &str,
        value: &str,
        bios_password: Option<&str>,
    ) -> Result<()> {
        let name = setting_name.trim();
        let val = value.trim();
        if name.is_empty() {
            return Err(OmenError::Wmi("BIOS setting name cannot be empty".into()));
        }
        if val.is_empty() {
            return Err(OmenError::Wmi("BIOS setting value cannot be empty".into()));
        }

        let password = bios_password.unwrap_or("");
        let code = self
            .transport
            .invoke_set_bios_setting(name, val, password)?;
        if code == 0 {
            Ok(())
        } else {
            Err(OmenError::Wmi(format!(
                "HP_BIOSSettingInterface.SetBiosSetting('{}', '{}') returned code {} ({})",
                name,
                val,
                code,
                describe_hp_bios_setting_return_code(code)
            )))
        }
    }
}

/// Optional legacy `hpqBIntM` BIOS command `0x24` helper for older HP platforms that
/// expose charge-care control via the WMI thermal/legacy BIOS mailbox (`BiosCmd::Default`, `0x24`).
///
/// Tries three firmware payload variants matching `OmenForge/BiosBattery.cs`:
/// 1. `out_size = 0`, `[flag, 0, 0, 0]`
/// 2. `out_size = 4`, `[flag, 0, 0, 0]`
/// 3. `out_size = 0`, `[flag, 1, 0, 0]`
pub fn legacy_set_battery_care(bios: &dyn BiosClient, enable_80_percent: bool) -> BiosResult<()> {
    let flag = if enable_80_percent { 1u8 } else { 0u8 };
    let first_err = match bios.send_raw(BiosCmd::Default as u32, 0x24, &[flag, 0, 0, 0], 0) {
        Ok(_) => return Ok(()),
        Err(e) => e,
    };
    if bios
        .send_raw(BiosCmd::Default as u32, 0x24, &[flag, 0, 0, 0], 4)
        .is_ok()
    {
        return Ok(());
    }
    if bios
        .send_raw(BiosCmd::Default as u32, 0x24, &[flag, 0x01, 0, 0], 0)
        .is_ok()
    {
        return Ok(());
    }
    Err(first_err)
}

/// Optional legacy `hpqBIntM` BIOS command `0x24` query helper.
pub fn legacy_get_battery_care(bios: &dyn BiosClient) -> BiosResult<bool> {
    let data = bios.send_raw(BiosCmd::Default as u32, 0x24, &[0, 0, 0, 0], 4)?;
    Ok(data.first().map(|&b| b != 0).unwrap_or(false))
}

unsafe fn put_bstr_property(obj: &IWbemClassObject, name: &str, value: &str) -> Result<()> {
    unsafe {
        let prop = BSTR::from(name);
        let mut var = create_bstr_variant(value);
        let res = obj.Put(&prop, 0, &var, 0);
        let _ = VariantClear(&mut var);
        res.map_err(|e| OmenError::Wmi(format!("Failed to set WMI property '{}': {}", name, e)))
    }
}

unsafe fn get_bstr_property(obj: &IWbemClassObject, name: &str) -> Option<String> {
    unsafe {
        let prop = BSTR::from(name);
        let mut var = VariantInit();
        let mut out = None;
        if obj.Get(&prop, 0, &mut var, None, None).is_ok() {
            let raw = &*var.Anonymous.Anonymous;
            if raw.vt == VT_BSTR {
                out = Some(raw.Anonymous.bstrVal.to_string());
            }
        }
        let _ = VariantClear(&mut var);
        out
    }
}

unsafe fn get_u32_property(obj: &IWbemClassObject, name: &str) -> Option<u32> {
    unsafe {
        let prop = BSTR::from(name);
        let mut var = VariantInit();
        let mut out = None;
        if obj.Get(&prop, 0, &mut var, None, None).is_ok() {
            let raw = &*var.Anonymous.Anonymous;
            out = match raw.vt {
                VT_UI4 => Some(raw.Anonymous.ulVal),
                VT_I4 => Some(raw.Anonymous.lVal as u32),
                VT_UI1 => Some(raw.Anonymous.bVal as u32),
                _ => None,
            };
        }
        let _ = VariantClear(&mut var);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::bios_types::*;
    use std::sync::{Arc, Mutex};

    struct MockBatteryTransport {
        settings: Mutex<Vec<(String, String)>>,
        calls: Mutex<Vec<(String, String, String)>>,
        next_return_code: Mutex<u32>,
    }

    impl MockBatteryTransport {
        fn new(settings: Vec<(&str, &str)>) -> Arc<Self> {
            Arc::new(Self {
                settings: Mutex::new(
                    settings
                        .into_iter()
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect(),
                ),
                calls: Mutex::new(Vec::new()),
                next_return_code: Mutex::new(0),
            })
        }
    }

    struct SharedTransport(Arc<MockBatteryTransport>);

    impl BatteryCareTransport for SharedTransport {
        fn query_all_bios_settings(&self) -> Result<Vec<(String, String)>> {
            Ok(self.0.settings.lock().unwrap().clone())
        }

        fn invoke_set_bios_setting(
            &self,
            setting_name: &str,
            value: &str,
            password: &str,
        ) -> Result<u32> {
            self.0.calls.lock().unwrap().push((
                setting_name.to_string(),
                value.to_string(),
                password.to_string(),
            ));
            let code = *self.0.next_return_code.lock().unwrap();
            if code == 0 {
                let mut guard = self.0.settings.lock().unwrap();
                if let Some(entry) = guard
                    .iter_mut()
                    .find(|(k, _)| k.eq_ignore_ascii_case(setting_name))
                {
                    entry.1 = format!("*{}", value);
                }
            }
            Ok(code)
        }
    }

    #[test]
    fn test_battery_care_parsing_and_active_value_extraction() {
        assert_eq!(extract_active_bios_value("50%,*80%,100%"), "80%");
        assert_eq!(extract_active_bios_value("*100%"), "100%");
        assert_eq!(extract_active_bios_value("80%"), "80%");

        assert_eq!(
            BatteryCareLimit::parse_str("50%,*80%,100%"),
            Some(BatteryCareLimit::Percent80)
        );
        assert_eq!(
            BatteryCareLimit::parse_str("on"),
            Some(BatteryCareLimit::Percent80)
        );
        assert_eq!(
            BatteryCareLimit::parse_str("off"),
            Some(BatteryCareLimit::Percent100)
        );
        assert_eq!(
            BatteryCareLimit::parse_str("50"),
            Some(BatteryCareLimit::Percent50)
        );
        assert_eq!(BatteryCareLimit::parse_str("75%"), None);
    }

    #[test]
    fn test_wmi_battery_care_client_list_get_set_password_and_error_codes() {
        let transport = MockBatteryTransport::new(vec![
            ("Fan Always on while on AC Power", "*Disable,Enable"),
            ("Battery Care Function", "50%,*80%,100%"),
            ("Adaptive Battery Optimizer", "*Enabled,Disabled"),
        ]);
        let client: Arc<dyn BatteryCareClient> = Arc::new(WmiBatteryCareClient::with_transport(
            Box::new(SharedTransport(transport.clone())),
        ));

        // Only battery-related entries are returned
        let list = client.list_battery_settings().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "Battery Care Function");
        assert_eq!(list[0].active_value, "80%");
        assert_eq!(list[1].name, "Adaptive Battery Optimizer");
        assert_eq!(list[1].active_value, "Enabled");

        // Current limit parses 80%
        assert_eq!(
            client.get_battery_care_limit().unwrap(),
            Some(BatteryCareLimit::Percent80)
        );

        // Set to 100% without password
        client
            .set_battery_care_limit(BatteryCareLimit::Percent100, None)
            .unwrap();
        assert_eq!(
            client.get_battery_care_limit().unwrap(),
            Some(BatteryCareLimit::Percent100)
        );

        // Set to 80% with BIOS setup password
        client
            .set_battery_care_limit(BatteryCareLimit::Percent80, Some("secret123"))
            .unwrap();

        let calls = transport.calls.lock().unwrap().clone();
        assert_eq!(
            calls,
            vec![
                (
                    "Battery Care Function".to_string(),
                    "100%".to_string(),
                    "".to_string()
                ),
                (
                    "Battery Care Function".to_string(),
                    "80%".to_string(),
                    "secret123".to_string()
                ),
            ]
        );

        // Non-zero return code (6 = Access Denied) surfaces descriptive error
        *transport.next_return_code.lock().unwrap() = 6;
        let err = client
            .set_battery_care_limit(BatteryCareLimit::Percent80, None)
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("code 6"));
        assert!(msg.contains("Access denied"));
    }

    type RawBiosCall = (u32, u32, Vec<u8>, usize);

    struct StubLegacyBios {
        state: Mutex<u8>,
        raw_calls: Mutex<Vec<RawBiosCall>>,
    }

    impl StubLegacyBios {
        fn new() -> Self {
            Self {
                state: Mutex::new(0),
                raw_calls: Mutex::new(Vec::new()),
            }
        }
    }

    impl BiosClient for StubLegacyBios {
        fn board_id(&self) -> &str {
            "8BCD"
        }
        fn send_raw(
            &self,
            cmd: u32,
            cmd_type: u32,
            input: &[u8],
            out_size: usize,
        ) -> BiosResult<Vec<u8>> {
            self.raw_calls
                .lock()
                .unwrap()
                .push((cmd, cmd_type, input.to_vec(), out_size));
            if out_size == 0 && !input.is_empty() {
                *self.state.lock().unwrap() = input[0];
                Ok(Vec::new())
            } else {
                Ok(vec![*self.state.lock().unwrap(), 0, 0, 0])
            }
        }
        fn get_temperature(&self) -> BiosResult<u8> {
            Ok(50)
        }
        fn get_fan_count(&self) -> BiosResult<u8> {
            Ok(2)
        }
        fn get_fan_level(&self) -> BiosResult<(u8, u8)> {
            Ok((20, 20))
        }
        fn set_fan_level(&self, _fan1: u8, _fan2: u8) -> BiosResult<()> {
            Ok(())
        }
        fn set_fan_mode(&self, _mode: FanMode) -> BiosResult<()> {
            Ok(())
        }
        fn get_max_fan(&self) -> BiosResult<bool> {
            Ok(false)
        }
        fn set_max_fan(&self, _enable: bool) -> BiosResult<()> {
            Ok(())
        }
        fn get_fan_table(&self) -> BiosResult<FanTable> {
            Ok(FanTable::default())
        }
        fn set_fan_table(&self, _table: &FanTable) -> BiosResult<()> {
            Ok(())
        }
        fn get_fan_type(&self) -> BiosResult<u8> {
            Ok(0)
        }
        fn get_gpu_power(&self) -> BiosResult<GpuPowerData> {
            Ok(GpuPowerData::default())
        }
        fn set_gpu_power(&self, _power: &GpuPowerData) -> BiosResult<()> {
            Ok(())
        }
        fn get_gpu_mode(&self) -> BiosResult<GpuMode> {
            Ok(GpuMode::Hybrid)
        }
        fn set_gpu_mode(&self, _mode: GpuMode) -> BiosResult<()> {
            Ok(())
        }
        fn get_system_data(&self) -> BiosResult<SystemData> {
            Ok(SystemData::default())
        }
        fn get_adapter(&self) -> BiosResult<AdapterStatus> {
            Ok(AdapterStatus::MeetsRequirement)
        }
        fn get_born_date(&self) -> BiosResult<String> {
            Ok("20250101".into())
        }
        fn get_kbd_type(&self) -> BiosResult<KbdType> {
            Ok(KbdType::Standard)
        }
        fn has_backlight(&self) -> BiosResult<bool> {
            Ok(true)
        }
        fn get_backlight(&self) -> BiosResult<Backlight> {
            Ok(Backlight::On)
        }
        fn set_backlight(&self, _val: Backlight) -> BiosResult<()> {
            Ok(())
        }
        fn has_kbd_color_support(&self) -> BiosResult<bool> {
            Ok(true)
        }
        fn get_color_table(&self) -> BiosResult<ColorTable> {
            Ok(ColorTable::default())
        }
        fn set_color_table(&self, _table: &ColorTable) -> BiosResult<()> {
            Ok(())
        }
        fn get_anim_table(&self) -> BiosResult<AnimTable> {
            Ok(AnimTable::default())
        }
        fn set_anim_table(&self, _table: &AnimTable) -> BiosResult<()> {
            Ok(())
        }
        fn set_cpu_power(&self, _power: &CpuPowerData) -> BiosResult<()> {
            Ok(())
        }
        fn has_overclock(&self) -> BiosResult<u8> {
            Ok(0)
        }
        fn has_memory_overclock(&self) -> BiosResult<u8> {
            Ok(0)
        }
        fn set_memory_xmp(&self, _enable: bool) -> BiosResult<()> {
            Ok(())
        }
        fn has_undervolt_bios(&self) -> BiosResult<u8> {
            Ok(0)
        }
        fn get_throttling(&self) -> BiosResult<Throttling> {
            Ok(Throttling::Default)
        }
        fn set_idle(&self, _on: bool) -> BiosResult<()> {
            Ok(())
        }
    }

    #[test]
    fn test_legacy_cmd_0x24_helpers() {
        let bios = StubLegacyBios::new();
        assert!(!legacy_get_battery_care(&bios).unwrap());
        legacy_set_battery_care(&bios, true).unwrap();
        assert!(legacy_get_battery_care(&bios).unwrap());
        legacy_set_battery_care(&bios, false).unwrap();
        assert!(!legacy_get_battery_care(&bios).unwrap());

        let calls = bios.raw_calls.lock().unwrap();
        assert_eq!(
            calls[1],
            (BiosCmd::Default as u32, 0x24, vec![1, 0, 0, 0], 0)
        );
        assert_eq!(
            calls[3],
            (BiosCmd::Default as u32, 0x24, vec![0, 0, 0, 0], 0)
        );
    }

    #[test]
    fn test_adaptive_battery_extender_dual_path_and_current_value_selection() {
        assert_eq!(
            select_hp_bios_setting_value(Some("50%,*80%,100%".into()), Some("80%".into())),
            "50%,*80%,100%"
        );
        assert_eq!(
            select_hp_bios_setting_value(Some("Disable,Enable".into()), Some("Enable".into())),
            "Enable"
        );
        assert_eq!(
            select_hp_bios_setting_value(None, Some("Disable".into())),
            "Disable"
        );
        assert_eq!(parse_enable_disable("Enable"), Some(true));
        assert_eq!(parse_enable_disable("Disable,*Enable"), Some(true));
        assert_eq!(parse_enable_disable("Disable"), Some(false));
        assert_eq!(parse_enable_disable("unknown"), None);

        let transport = MockBatteryTransport::new(vec![
            ("Adaptive Battery Extender", "Disable"),
            ("Fan Always on while on AC Power", "*Disable,Enable"),
        ]);
        let client: Arc<dyn BatteryCareClient> = Arc::new(WmiBatteryCareClient::with_transport(
            Box::new(SharedTransport(transport.clone())),
        ));

        assert_eq!(
            client.detected_setting_name().unwrap().as_deref(),
            Some("Adaptive Battery Extender")
        );
        assert_eq!(client.get_adaptive_battery_extender().unwrap(), Some(false));
        assert_eq!(
            client.get_battery_care_limit().unwrap(),
            Some(BatteryCareLimit::Percent100)
        );

        // Enabling 80% routes to Adaptive Battery Extender = "Enable"
        client
            .set_battery_care_limit(BatteryCareLimit::Percent80, None)
            .unwrap();
        assert_eq!(client.get_adaptive_battery_extender().unwrap(), Some(true));
        assert_eq!(
            client.get_battery_care_limit().unwrap(),
            Some(BatteryCareLimit::Percent80)
        );

        // Disabling (100%) routes to Adaptive Battery Extender = "Disable"
        client
            .set_battery_care_limit(BatteryCareLimit::Percent100, Some("pw"))
            .unwrap();
        assert_eq!(client.get_adaptive_battery_extender().unwrap(), Some(false));

        // 50% is rejected cleanly on ABE-only hardware
        let err = client
            .set_battery_care_limit(BatteryCareLimit::Percent50, None)
            .unwrap_err();
        assert!(err.to_string().contains("Adaptive Battery Extender"));

        let calls = transport.calls.lock().unwrap().clone();
        assert_eq!(
            calls,
            vec![
                (
                    "Adaptive Battery Extender".to_string(),
                    "Enable".to_string(),
                    "".to_string()
                ),
                (
                    "Adaptive Battery Extender".to_string(),
                    "Disable".to_string(),
                    "pw".to_string()
                ),
            ]
        );
    }

    #[test]
    fn test_legacy_cmd_0x24_variant_fallback() {
        struct VariantFallbackBios {
            calls: Mutex<Vec<RawBiosCall>>,
            accept_call_idx: usize,
        }
        impl BiosClient for VariantFallbackBios {
            fn board_id(&self) -> &str {
                "8BCD"
            }
            fn send_raw(
                &self,
                cmd: u32,
                cmd_type: u32,
                input: &[u8],
                out_size: usize,
            ) -> BiosResult<Vec<u8>> {
                let mut calls = self.calls.lock().unwrap();
                let idx = calls.len();
                calls.push((cmd, cmd_type, input.to_vec(), out_size));
                if idx == self.accept_call_idx {
                    Ok(vec![0; out_size])
                } else {
                    Err(BiosError::CommandUnavailable)
                }
            }
            fn get_temperature(&self) -> BiosResult<u8> {
                Ok(50)
            }
            fn get_fan_count(&self) -> BiosResult<u8> {
                Ok(2)
            }
            fn get_fan_level(&self) -> BiosResult<(u8, u8)> {
                Ok((20, 20))
            }
            fn set_fan_level(&self, _fan1: u8, _fan2: u8) -> BiosResult<()> {
                Ok(())
            }
            fn set_fan_mode(&self, _mode: FanMode) -> BiosResult<()> {
                Ok(())
            }
            fn get_max_fan(&self) -> BiosResult<bool> {
                Ok(false)
            }
            fn set_max_fan(&self, _enable: bool) -> BiosResult<()> {
                Ok(())
            }
            fn get_fan_table(&self) -> BiosResult<FanTable> {
                Ok(FanTable::default())
            }
            fn set_fan_table(&self, _table: &FanTable) -> BiosResult<()> {
                Ok(())
            }
            fn get_fan_type(&self) -> BiosResult<u8> {
                Ok(0)
            }
            fn get_gpu_power(&self) -> BiosResult<GpuPowerData> {
                Ok(GpuPowerData::default())
            }
            fn set_gpu_power(&self, _power: &GpuPowerData) -> BiosResult<()> {
                Ok(())
            }
            fn get_gpu_mode(&self) -> BiosResult<GpuMode> {
                Ok(GpuMode::Hybrid)
            }
            fn set_gpu_mode(&self, _mode: GpuMode) -> BiosResult<()> {
                Ok(())
            }
            fn get_system_data(&self) -> BiosResult<SystemData> {
                Ok(SystemData::default())
            }
            fn get_adapter(&self) -> BiosResult<AdapterStatus> {
                Ok(AdapterStatus::MeetsRequirement)
            }
            fn get_born_date(&self) -> BiosResult<String> {
                Ok("20250101".into())
            }
            fn get_kbd_type(&self) -> BiosResult<KbdType> {
                Ok(KbdType::Standard)
            }
            fn has_backlight(&self) -> BiosResult<bool> {
                Ok(true)
            }
            fn get_backlight(&self) -> BiosResult<Backlight> {
                Ok(Backlight::On)
            }
            fn set_backlight(&self, _val: Backlight) -> BiosResult<()> {
                Ok(())
            }
            fn has_kbd_color_support(&self) -> BiosResult<bool> {
                Ok(true)
            }
            fn get_color_table(&self) -> BiosResult<ColorTable> {
                Ok(ColorTable::default())
            }
            fn set_color_table(&self, _table: &ColorTable) -> BiosResult<()> {
                Ok(())
            }
            fn get_anim_table(&self) -> BiosResult<AnimTable> {
                Ok(AnimTable::default())
            }
            fn set_anim_table(&self, _table: &AnimTable) -> BiosResult<()> {
                Ok(())
            }
            fn set_cpu_power(&self, _power: &CpuPowerData) -> BiosResult<()> {
                Ok(())
            }
            fn has_overclock(&self) -> BiosResult<u8> {
                Ok(0)
            }
            fn has_memory_overclock(&self) -> BiosResult<u8> {
                Ok(0)
            }
            fn set_memory_xmp(&self, _enable: bool) -> BiosResult<()> {
                Ok(())
            }
            fn has_undervolt_bios(&self) -> BiosResult<u8> {
                Ok(0)
            }
            fn get_throttling(&self) -> BiosResult<Throttling> {
                Ok(Throttling::Default)
            }
            fn set_idle(&self, _on: bool) -> BiosResult<()> {
                Ok(())
            }
        }

        // Succeeds on Variant C (index 2: [1, 1, 0, 0], out_size=0)
        let bios = VariantFallbackBios {
            calls: Mutex::new(Vec::new()),
            accept_call_idx: 2,
        };
        legacy_set_battery_care(&bios, true).unwrap();
        let calls = bios.calls.lock().unwrap();
        assert_eq!(calls.len(), 3);
        assert_eq!(
            calls[0],
            (BiosCmd::Default as u32, 0x24, vec![1, 0, 0, 0], 0)
        );
        assert_eq!(
            calls[1],
            (BiosCmd::Default as u32, 0x24, vec![1, 0, 0, 0], 4)
        );
        assert_eq!(
            calls[2],
            (BiosCmd::Default as u32, 0x24, vec![1, 1, 0, 0], 0)
        );
    }

    #[test]
    fn test_battery_care_bstr_variant_empty_password_is_non_null() {
        use windows::Win32::Foundation::SysStringLen;

        unsafe {
            let mut empty_pw = create_bstr_variant("");
            {
                let raw = &*empty_pw.Anonymous.Anonymous;
                assert_eq!(raw.vt, VT_BSTR);
                let raw_ptr: *const u16 = std::mem::transmute_copy(&raw.Anonymous.bstrVal);
                assert!(!raw_ptr.is_null(), "empty BSTR pointer must be non-null");
                assert_eq!(SysStringLen(&raw.Anonymous.bstrVal), 0);
            }
            VariantClear(&mut empty_pw).expect("VariantClear empty password BSTR");

            let mut non_empty = create_bstr_variant("test123");
            {
                let raw = &*non_empty.Anonymous.Anonymous;
                assert_eq!(raw.vt, VT_BSTR);
                let raw_ptr: *const u16 = std::mem::transmute_copy(&raw.Anonymous.bstrVal);
                assert!(
                    !raw_ptr.is_null(),
                    "non-empty BSTR pointer must be non-null"
                );
                assert_eq!(SysStringLen(&raw.Anonymous.bstrVal), 7);
                assert_eq!(raw.Anonymous.bstrVal.to_string(), "test123");
            }
            VariantClear(&mut non_empty).expect("VariantClear non-empty BSTR");
        }
    }

    #[test]
    fn test_get_status_snapshot_executes_single_wmi_enumeration() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingTransport {
            rows: Vec<(String, String)>,
            queries: AtomicUsize,
        }
        impl BatteryCareTransport for CountingTransport {
            fn query_all_bios_settings(&self) -> Result<Vec<(String, String)>> {
                self.queries.fetch_add(1, Ordering::SeqCst);
                Ok(self.rows.clone())
            }
            fn invoke_set_bios_setting(&self, _: &str, _: &str, _: &str) -> Result<u32> {
                Ok(0)
            }
        }

        let transport = Arc::new(CountingTransport {
            rows: vec![
                ("Battery Care Function".into(), "50%,*80%,100%".into()),
                ("Adaptive Battery Extender".into(), "Enable".into()),
            ],
            queries: AtomicUsize::new(0),
        });
        struct ArcWrap(Arc<CountingTransport>);
        impl BatteryCareTransport for ArcWrap {
            fn query_all_bios_settings(&self) -> Result<Vec<(String, String)>> {
                self.0.query_all_bios_settings()
            }
            fn invoke_set_bios_setting(&self, n: &str, v: &str, p: &str) -> Result<u32> {
                self.0.invoke_set_bios_setting(n, v, p)
            }
        }

        let client = WmiBatteryCareClient::with_transport(Box::new(ArcWrap(transport.clone())));
        let snap = client.get_status_snapshot().unwrap();
        assert_eq!(transport.queries.load(Ordering::SeqCst), 1);
        assert_eq!(snap.limit, Some(BatteryCareLimit::Percent80));
        assert_eq!(
            snap.detected_setting_name.as_deref(),
            Some("Battery Care Function")
        );
        assert_eq!(snap.adaptive_battery_extender, Some(true));
    }
}
