use crate::error::{BiosError, BiosResult};
use crate::hw::bios_types::*;
use crate::hw::traits::{BiosClient, Clock, SystemClock};
use crate::hw::wmi_info::WmiInfo;
use crate::os::com::{ensure_thread_com_mta, set_wmi_proxy_blanket};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayCreateVector, SafeArrayDestroy, SafeArrayUnaccessData,
};
use windows::Win32::System::Variant::{
    VARENUM, VARIANT, VT_ARRAY, VT_BSTR, VT_BYREF, VT_I4, VT_UI1, VT_UI4, VT_UNKNOWN, VariantClear,
    VariantInit,
};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_GENERIC_FLAG_TYPE, WbemLocator,
};
use windows::core::{BSTR, Interface};

const FALLBACK_HPQBINTM_PATH: &str = r#"hpqBIntM.InstanceName="ACPI\\PNP0C14\\0_0""#;
const WMI_BIOS_ENUM_TIMEOUT_MS: i32 = 5_000;

pub trait BiosTransport: Send + Sync {
    fn send_raw(
        &self,
        cmd: u32,
        cmd_type: u32,
        in_data: Option<&[u8]>,
        out_size: usize,
    ) -> BiosResult<(i32, Vec<u8>)>;
}

struct WmiBiosState {
    services: IWbemServices,
    instance_path: BSTR,
    hpqbintm_class: Option<IWbemClassObject>,
    data_in_class: Option<IWbemClassObject>,
    method_defs: HashMap<usize, (BSTR, IWbemClassObject)>,
}

impl WmiBiosState {
    fn connect() -> BiosResult<Self> {
        ensure_thread_com_mta();
        unsafe {
            let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
                .map_err(BiosError::ComInit)?;

            let namespace = BSTR::from(r"root\wmi");
            let empty = BSTR::new();
            let services = locator
                .ConnectServer(&namespace, &empty, &empty, &empty, 0, &empty, None)
                .map_err(|e| BiosError::WmiConnect("root\\wmi".to_string(), e))?;

            let _ = set_wmi_proxy_blanket(&services);

            let path_str = query_hpqbintm_instance_path(&services)
                .unwrap_or_else(|| FALLBACK_HPQBINTM_PATH.to_string());
            let instance_path = BSTR::from(path_str);

            // Pre-populate class & standard method templates once to avoid 2 of 3 cross-process
            // WMI RPC round-trips on every steady-state `send_raw()` call.
            let hpqbintm_class = get_wmi_class_object(&services, "hpqBIntM").ok();
            let data_in_class = get_wmi_class_object(&services, "hpqBDataIn").ok();
            let mut method_defs = HashMap::new();
            if let Some(ref cls) = hpqbintm_class {
                for out_size in [0usize, 4, 128] {
                    if let Ok(entry) = get_wmi_method_in_param_def(cls, out_size) {
                        method_defs.insert(out_size, entry);
                    }
                }
            }

            Ok(Self {
                services,
                instance_path,
                hpqbintm_class,
                data_in_class,
                method_defs,
            })
        }
    }

    fn invalidate_cache(&mut self) {
        self.hpqbintm_class = None;
        self.data_in_class = None;
        self.method_defs.clear();
    }

    unsafe fn spawn_cached_inputs(
        &mut self,
        out_data_size: usize,
    ) -> BiosResult<(BSTR, IWbemClassObject, IWbemClassObject)> {
        if self.hpqbintm_class.is_none() {
            self.hpqbintm_class =
                Some(unsafe { get_wmi_class_object(&self.services, "hpqBIntM") }?);
        }
        if self.data_in_class.is_none() {
            self.data_in_class =
                Some(unsafe { get_wmi_class_object(&self.services, "hpqBDataIn") }?);
        }
        if !self.method_defs.contains_key(&out_data_size) {
            let cls = self
                .hpqbintm_class
                .as_ref()
                .ok_or_else(|| BiosError::WmiNotFound("hpqBIntM".into()))?;
            let entry = unsafe { get_wmi_method_in_param_def(cls, out_data_size) }?;
            self.method_defs.insert(out_data_size, entry);
        }

        let (method_name, in_param_def) =
            self.method_defs.get(&out_data_size).ok_or_else(|| {
                BiosError::WmiNotFound(format!("hpqBIOSInt{}:InParamDef", out_data_size))
            })?;
        let data_in_class = self
            .data_in_class
            .as_ref()
            .ok_or_else(|| BiosError::WmiNotFound("hpqBDataIn".into()))?;

        let in_params = unsafe { in_param_def.SpawnInstance(0) }.map_err(BiosError::WmiQuery)?;
        let data_in_instance =
            unsafe { data_in_class.SpawnInstance(0) }.map_err(BiosError::WmiQuery)?;

        Ok((method_name.clone(), in_params, data_in_instance))
    }
}

pub(crate) fn is_retryable_wmi_transport_error(err: &BiosError) -> bool {
    matches!(err, BiosError::MethodInvoke(_, _) | BiosError::WmiQuery(_))
}

pub struct WmiBiosTransport {
    state: Mutex<WmiBiosState>,
    prop_sign: BSTR,
    prop_command: BSTR,
    prop_command_type: BSTR,
    prop_size: BSTR,
    prop_hpq_bdata: BSTR,
    prop_in_data: BSTR,
    prop_out_data: BSTR,
    prop_rw_return_code: BSTR,
    prop_data: BSTR,
}

unsafe impl Send for WmiBiosTransport {}
unsafe impl Sync for WmiBiosTransport {}

// Global synchronization lock across threads to prevent ACPI/SMI mailbox collision.
// Acquired exclusively in `BiosSession::transport_send` so that every `BiosTransport`
// (WMI or mock) is mutually excluded.
static BIOS_LOCK: Mutex<()> = Mutex::new(());

impl WmiBiosTransport {
    pub fn connect() -> BiosResult<Self> {
        let state = WmiBiosState::connect()?;
        Ok(Self {
            state: Mutex::new(state),
            prop_sign: BSTR::from("Sign"),
            prop_command: BSTR::from("Command"),
            prop_command_type: BSTR::from("CommandType"),
            prop_size: BSTR::from("Size"),
            prop_hpq_bdata: BSTR::from("hpqBData"),
            prop_in_data: BSTR::from("InData"),
            prop_out_data: BSTR::from("OutData"),
            prop_rw_return_code: BSTR::from("rwReturnCode"),
            prop_data: BSTR::from("Data"),
        })
    }

    fn reconnect_locked(state: &mut WmiBiosState) -> BiosResult<()> {
        state.invalidate_cache();
        let fresh = WmiBiosState::connect()?;
        *state = fresh;
        Ok(())
    }

    unsafe fn send_raw_once(
        &self,
        state: &mut WmiBiosState,
        cmd: u32,
        cmd_type: u32,
        in_data: Option<&[u8]>,
        out_data_size: usize,
    ) -> BiosResult<(i32, Vec<u8>)> {
        unsafe {
            let (method_name, in_params, data_in_instance) =
                state.spawn_cached_inputs(out_data_size)?;

            // Set Sign: 4 bytes SECU [0x53, 0x45, 0x43, 0x55]
            {
                let sign_var =
                    VariantGuard::new(create_byte_array_variant(&[0x53, 0x45, 0x43, 0x55])?);
                data_in_instance
                    .Put(&self.prop_sign, 0, sign_var.as_ref(), 0)
                    .map_err(BiosError::WmiQuery)?;
            }

            // Set Command
            {
                let cmd_var = VariantGuard::new(create_u32_variant(cmd));
                data_in_instance
                    .Put(&self.prop_command, 0, cmd_var.as_ref(), 0)
                    .map_err(BiosError::WmiQuery)?;
            }

            // Set CommandType
            {
                let type_var = VariantGuard::new(create_u32_variant(cmd_type));
                data_in_instance
                    .Put(&self.prop_command_type, 0, type_var.as_ref(), 0)
                    .map_err(BiosError::WmiQuery)?;
            }

            // Set Size and hpqBData
            let size = in_data.map(|d| d.len()).unwrap_or(0) as u32;
            {
                let size_var = VariantGuard::new(create_u32_variant(size));
                data_in_instance
                    .Put(&self.prop_size, 0, size_var.as_ref(), 0)
                    .map_err(BiosError::WmiQuery)?;
            }

            if let Some(data) = in_data {
                let data_var = VariantGuard::new(create_byte_array_variant(data)?);
                data_in_instance
                    .Put(&self.prop_hpq_bdata, 0, data_var.as_ref(), 0)
                    .map_err(BiosError::WmiQuery)?;
            }

            // Put InData into in_params
            {
                let in_data_var = VariantGuard::new(create_object_variant(&data_in_instance)?);
                in_params
                    .Put(&self.prop_in_data, 0, in_data_var.as_ref(), 0)
                    .map_err(BiosError::WmiQuery)?;
            }

            // Invoke Method (the ONLY cross-process WMI RPC needed on steady-state calls)
            let mut out_params: Option<IWbemClassObject> = None;
            state
                .services
                .ExecMethod(
                    &state.instance_path,
                    &method_name,
                    WBEM_GENERIC_FLAG_TYPE(0),
                    None,
                    &in_params,
                    Some(&mut out_params),
                    None,
                )
                .map_err(|e| BiosError::MethodInvoke(method_name.to_string(), e))?;

            let out_params = out_params
                .ok_or_else(|| BiosError::WmiNotFound(format!("{}:OutParams", method_name)))?;

            // Retrieve OutData (RAII VariantGuard guarantees VariantClear on every exit path)
            let mut out_data_var = VariantGuard::init();
            out_params
                .Get(&self.prop_out_data, 0, out_data_var.as_mut(), None, None)
                .map_err(BiosError::WmiQuery)?;

            let out_instance = get_object_from_variant(out_data_var.as_ref())
                .ok_or_else(|| BiosError::WmiNotFound("OutData instance".into()))?;

            // Read return code
            let mut ret_code_var = VariantGuard::init();
            out_instance
                .Get(
                    &self.prop_rw_return_code,
                    0,
                    ret_code_var.as_mut(),
                    None,
                    None,
                )
                .map_err(BiosError::WmiQuery)?;
            let code = get_i32_from_variant(ret_code_var.as_ref());

            // Read output Data buffer if expected
            let mut out_buffer = Vec::new();
            if out_data_size > 0 {
                let mut data_var = VariantGuard::init();
                if out_instance
                    .Get(&self.prop_data, 0, data_var.as_mut(), None, None)
                    .is_ok()
                {
                    out_buffer = get_bytes_from_variant(data_var.as_ref());
                }
            }

            Ok((code, out_buffer))
        }
    }
}

unsafe fn get_wmi_class_object(
    services: &IWbemServices,
    name: &str,
) -> BiosResult<IWbemClassObject> {
    let class_name = BSTR::from(name);
    let mut class_obj: Option<IWbemClassObject> = None;
    unsafe {
        services
            .GetObject(
                &class_name,
                WBEM_GENERIC_FLAG_TYPE(0),
                None,
                Some(&mut class_obj),
                None,
            )
            .map_err(BiosError::WmiQuery)?;
    }
    class_obj.ok_or_else(|| BiosError::WmiNotFound(name.into()))
}

unsafe fn get_wmi_method_in_param_def(
    class_obj: &IWbemClassObject,
    out_data_size: usize,
) -> BiosResult<(BSTR, IWbemClassObject)> {
    let method_name = BSTR::from(format!("hpqBIOSInt{}", out_data_size));
    let mut in_param_def: Option<IWbemClassObject> = None;
    unsafe {
        class_obj
            .GetMethod(&method_name, 0, &mut in_param_def, std::ptr::null_mut())
            .map_err(|e| BiosError::MethodInvoke(method_name.to_string(), e))?;
    }
    let in_param_def = in_param_def
        .ok_or_else(|| BiosError::WmiNotFound(format!("{}:InParamDef", method_name)))?;
    Ok((method_name, in_param_def))
}

unsafe fn query_hpqbintm_instance_path(services: &IWbemServices) -> Option<String> {
    unsafe {
        let query_lang = BSTR::from("WQL");
        let query = BSTR::from("SELECT __RELPATH, InstanceName FROM hpqBIntM");
        let enumerator = services
            .ExecQuery(
                &query_lang,
                &query,
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )
            .ok()?;
        let _ = set_wmi_proxy_blanket(&enumerator);

        let mut objs = [None; 1];
        let mut count = 0;
        if enumerator
            .Next(WMI_BIOS_ENUM_TIMEOUT_MS, &mut objs, &mut count)
            .is_ok()
            && count > 0
            && let Some(obj) = &objs[0]
        {
            if let Some(relpath) = get_bstr_property(obj, "__RELPATH")
                && !relpath.is_empty()
            {
                return Some(relpath);
            }
            if let Some(inst) = get_bstr_property(obj, "InstanceName")
                && !inst.is_empty()
            {
                let escaped = inst.replace('\\', "\\\\");
                return Some(format!(r#"hpqBIntM.InstanceName="{}""#, escaped));
            }
        }
        None
    }
}

unsafe fn get_bstr_property(obj: &IWbemClassObject, name: &str) -> Option<String> {
    unsafe {
        let prop_name = BSTR::from(name);
        let mut var = VariantGuard::init();
        let mut out = None;
        if obj.Get(&prop_name, 0, var.as_mut(), None, None).is_ok() {
            let raw = &*var.as_ref().Anonymous.Anonymous;
            if raw.vt == VT_BSTR {
                out = Some(raw.Anonymous.bstrVal.to_string());
            }
        }
        out
    }
}

impl BiosTransport for WmiBiosTransport {
    fn send_raw(
        &self,
        cmd: u32,
        cmd_type: u32,
        in_data: Option<&[u8]>,
        out_data_size: usize,
    ) -> BiosResult<(i32, Vec<u8>)> {
        // NOTE: BIOS_LOCK is acquired by `BiosSession::transport_send` (std Mutex is
        // non-reentrant, so the transport itself must NOT lock).
        ensure_thread_com_mta();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match unsafe { self.send_raw_once(&mut state, cmd, cmd_type, in_data, out_data_size) } {
            Ok(res) => Ok(res),
            Err(err) if is_retryable_wmi_transport_error(&err) => {
                tracing::warn!(
                    "WMI BIOS transport error ({}); invalidating cache, reconnecting once, and retrying",
                    err
                );
                Self::reconnect_locked(&mut state)?;
                unsafe { self.send_raw_once(&mut state, cmd, cmd_type, in_data, out_data_size) }
            }
            Err(err) => Err(err),
        }
    }
}

pub struct BiosSession {
    transport: Box<dyn BiosTransport>,
    board_id: String,
    last_max_fan_warning: Mutex<Option<String>>,
    last_fan_table_warning: Mutex<Option<String>>,
    clock: Arc<dyn Clock>,
}

impl BiosSession {
    pub fn connect() -> BiosResult<Self> {
        let board_id = match WmiInfo::connect().and_then(|w| w.get_baseboard()) {
            Ok(bb) => {
                if bb.product.trim().is_empty() {
                    tracing::warn!(
                        "WMI Win32_BaseBoard returned empty board_id; Transcend 14 (8E41) firmware-freeze skips cannot be auto-detected"
                    );
                }
                bb.product
            }
            Err(err) => {
                tracing::warn!(
                    "Failed to query Win32_BaseBoard for board_id ({}); Transcend 14 (8E41) firmware-freeze skips cannot be auto-detected",
                    err
                );
                String::new()
            }
        };
        Self::connect_with_board_id(board_id)
    }

    pub fn connect_with_board_id(board_id: impl Into<String>) -> BiosResult<Self> {
        let transport = WmiBiosTransport::connect()?;
        Ok(Self::with_transport(
            Box::new(transport),
            board_id,
            Arc::new(SystemClock),
        ))
    }

    pub fn with_transport(
        transport: Box<dyn BiosTransport>,
        board_id: impl Into<String>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            transport,
            board_id: board_id.into(),
            last_max_fan_warning: Mutex::new(None),
            last_fan_table_warning: Mutex::new(None),
            clock,
        }
    }

    pub fn board_id(&self) -> &str {
        &self.board_id
    }

    pub fn is_transcend_14(&self) -> bool {
        self.board_id.trim().eq_ignore_ascii_case("8E41")
    }

    pub fn max_fan_warning(&self) -> Option<String> {
        self.last_max_fan_warning
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn fan_table_warning(&self) -> Option<String> {
        self.last_fan_table_warning
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn last_warning(&self) -> Option<String> {
        match (self.max_fan_warning(), self.fan_table_warning()) {
            (Some(a), Some(b)) => Some(format!("{}; {}", a, b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        }
    }

    fn set_max_fan_warning(&self, msg: Option<String>) {
        if let Some(ref m) = msg {
            tracing::warn!("{}", m);
        }
        *self
            .last_max_fan_warning
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = msg;
    }

    fn set_fan_table_warning(&self, msg: Option<String>) {
        if let Some(ref m) = msg {
            tracing::warn!("{}", m);
        }
        *self
            .last_fan_table_warning
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = msg;
    }

    /// Low-level BIOS command execution via WMI method `hpqBIOSInt{out_size}`
    pub fn send(
        &self,
        command: BiosCmd,
        command_type: u32,
        in_data: Option<&[u8]>,
        out_data_size: usize,
    ) -> BiosResult<(i32, Vec<u8>)> {
        self.transport_send(command as u32, command_type, in_data, out_data_size)
    }

    /// Single choke point for every transport call: serialises all BIOS mailbox
    /// traffic process-wide via `BIOS_LOCK`.
    fn transport_send(
        &self,
        cmd: u32,
        cmd_type: u32,
        in_data: Option<&[u8]>,
        out_size: usize,
    ) -> BiosResult<(i32, Vec<u8>)> {
        let _guard = BIOS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        self.transport.send_raw(cmd, cmd_type, in_data, out_size)
    }

    /// Validates the BIOS return code.
    ///
    /// Benign unsupported-feature codes (`1, 4, 6, 46`, observed on Transcend 14) soft-fail to
    /// `Ok(())` only on non-forced read probes (`force == false`). Explicit write operations
    /// (`force == true`) surface `Err(BiosError::ErrorCode(code))` so unsupported controls never
    /// report fake success.
    pub fn check(&self, code: i32, force: bool) -> BiosResult<()> {
        match code {
            0 => Ok(()),
            1 | 4 | 6 | 46 => {
                if force {
                    Err(BiosError::ErrorCode(code))
                } else {
                    Ok(())
                }
            }
            3 => {
                if force {
                    Err(BiosError::CommandUnavailable)
                } else {
                    Ok(())
                }
            }
            5 => {
                if force {
                    Err(BiosError::BufferSizeInsufficient)
                } else {
                    Ok(())
                }
            }
            -1 => Err(BiosError::ClientException),
            other => {
                if force {
                    Err(BiosError::ErrorCode(other))
                } else {
                    Ok(())
                }
            }
        }
    }

    // ---------------- High-Level BIOS Operations ----------------

    pub fn has_backlight(&self) -> BiosResult<bool> {
        // Per-key RGB keyboards use USB/HID lighting instead of the ACPI backlight controller
        // (matching C# Hardware/Settings.cs::GetKbdBacklightSupport).
        if self.get_kbd_type()? == KbdType::PerKeyRgb {
            return Ok(false);
        }
        let (rc, data) = self.send(BiosCmd::Keyboard, 0x01, Some(&[0, 0, 0, 0]), 4)?;
        self.check(rc, false)?;
        if rc != 0 {
            return Ok(false);
        }
        Ok(data.first().map(|b| (b & 1) != 0).unwrap_or(false))
    }

    pub fn get_backlight(&self) -> BiosResult<Backlight> {
        let (rc, data) = self.send(BiosCmd::Keyboard, 0x04, Some(&[0, 0, 0, 0]), 4)?;
        self.check(rc, false)?;
        if rc != 0 || data.is_empty() || data[0] == Backlight::Off as u8 || data[0] == 0 {
            Ok(Backlight::Off)
        } else {
            Ok(Backlight::On)
        }
    }

    pub fn set_backlight(&self, val: Backlight) -> BiosResult<()> {
        let (rc, _) = self.send(BiosCmd::Keyboard, 0x05, Some(&[val as u8, 0, 0, 0]), 0)?;
        self.check(rc, true)
    }

    pub fn has_kbd_color_support(&self) -> BiosResult<bool> {
        if self.is_transcend_14() {
            tracing::warn!(
                "{}",
                BiosError::FirmwareSafetySkip("HasKbdColorSupport", self.board_id.clone())
            );
            return Ok(false);
        }
        if !self.has_backlight()? {
            return Ok(false);
        }
        let table = self.get_color_table()?;
        Ok(table.zone_count == 3)
    }

    pub fn get_color_table(&self) -> BiosResult<ColorTable> {
        if self.is_transcend_14() {
            tracing::warn!(
                "{}",
                BiosError::FirmwareSafetySkip("GetColorTable", self.board_id.clone())
            );
            return Ok(ColorTable {
                zone_count: 0,
                ..Default::default()
            });
        }
        let (rc, data) = self.send(BiosCmd::Keyboard, 0x02, Some(&[0, 0, 0, 0]), 128)?;
        self.check(rc, false)?;
        if rc != 0 || data.is_empty() {
            return Ok(ColorTable {
                zone_count: 0,
                ..Default::default()
            });
        }
        Ok(ColorTable::from_bytes(&data))
    }

    pub fn set_color_table(&self, table: &ColorTable) -> BiosResult<()> {
        if self.is_transcend_14() {
            tracing::warn!(
                "{}",
                BiosError::FirmwareSafetySkip("SetColorTable", self.board_id.clone())
            );
            return Ok(());
        }
        let bytes = table.to_bytes();
        let (rc, _) = self.send(BiosCmd::Keyboard, 0x03, Some(&bytes), 0)?;
        self.check(rc, true)
    }

    pub fn get_anim_table(&self) -> BiosResult<AnimTable> {
        if self.is_transcend_14() {
            tracing::warn!(
                "{}",
                BiosError::FirmwareSafetySkip("GetAnimTable", self.board_id.clone())
            );
            return Ok(AnimTable::default());
        }
        let (rc, data) = self.send(BiosCmd::Keyboard, 0x06, Some(&[0, 0, 0, 0]), 128)?;
        self.check(rc, false)?;
        if rc != 0 || data.is_empty() {
            return Ok(AnimTable::default());
        }
        Ok(AnimTable::from_bytes(&data))
    }

    pub fn set_anim_table(&self, table: &AnimTable) -> BiosResult<()> {
        if self.is_transcend_14() {
            tracing::warn!(
                "{}",
                BiosError::FirmwareSafetySkip("SetAnimTable", self.board_id.clone())
            );
            return Ok(());
        }
        let bytes = table.to_bytes();
        let (rc, _) = self.send(BiosCmd::Keyboard, 0x07, Some(&bytes), 0)?;
        self.check(rc, true)
    }

    pub fn get_adapter(&self) -> BiosResult<AdapterStatus> {
        let (rc, data) = self.send(BiosCmd::Legacy, 0x0F, Some(&[0, 0, 0, 0]), 4)?;
        self.check(rc, false)?;
        if rc != 0 || data.is_empty() {
            return Ok(AdapterStatus::NotSupported);
        }
        Ok(AdapterStatus::from_u8(data[0]))
    }

    pub fn get_born_date(&self) -> BiosResult<String> {
        let (rc, data) = self.send(BiosCmd::Legacy, 0x10, None, 128)?;
        self.check(rc, false)?;
        if rc != 0 || data.len() < 8 {
            return Ok(String::new());
        }
        let trimmed = String::from_utf8_lossy(&data[0..8]);
        Ok(trimmed.trim_end_matches('\0').trim().to_string())
    }

    pub fn get_fan_count(&self) -> BiosResult<u8> {
        let (rc, data) = self.send(BiosCmd::Default, 0x10, Some(&[0, 0, 0, 0]), 4)?;
        self.check(rc, false)?;
        if rc != 0 || data.is_empty() {
            return Ok(2);
        }
        Ok(data[0])
    }

    pub fn get_fan_type(&self) -> BiosResult<u8> {
        let (rc, data) = self.send(BiosCmd::Default, 0x2C, Some(&[0, 0, 0, 0]), 128)?;
        self.check(rc, false)?;
        if rc != 0 || data.is_empty() {
            return Ok(0);
        }
        Ok(data[0])
    }

    pub fn get_fan_level(&self) -> BiosResult<(u8, u8)> {
        let (rc, data) = self.send(BiosCmd::Default, 0x2D, Some(&[0, 0, 0, 0]), 128)?;
        self.check(rc, false)?;
        if rc != 0 || data.len() < 2 {
            return Ok((0, 0));
        }
        Ok((data[0], data[1]))
    }

    pub fn set_fan_level(&self, fan1: u8, fan2: u8) -> BiosResult<()> {
        // Ping fan count query first (Linux hp-wmi & 8BAC BIOS requirement)
        let _ = self.send(BiosCmd::Default, 0x10, Some(&[0]), 4);
        let (rc, _) = self.send(BiosCmd::Default, 0x2E, Some(&[fan1, fan2, 0, 0]), 0)?;
        self.check(rc, true)
    }

    pub fn set_fan_mode(&self, mode: FanMode) -> BiosResult<()> {
        let (rc, _) = self.send(BiosCmd::Default, 0x1A, Some(&[0xFF, mode as u8, 0, 0]), 0)?;
        self.check(rc, true)
    }

    pub fn get_max_fan(&self) -> BiosResult<bool> {
        let (rc, data) = self.send(BiosCmd::Default, 0x26, Some(&[0, 0, 0, 0]), 4)?;
        self.check(rc, false)?;
        if rc != 0 {
            return Ok(false);
        }
        Ok(data.first().map(|b| (b & 1) != 0).unwrap_or(false))
    }

    pub fn set_max_fan(&self, enable: bool) -> BiosResult<()> {
        let val = if enable { 1u8 } else { 0u8 };
        let (rc, _) = self.send(BiosCmd::Default, 0x27, Some(&[val, 0, 0, 0]), 0)?;
        self.check(rc, true)?;

        if let Ok(actual) = self.get_max_fan() {
            if actual != enable {
                self.set_max_fan_warning(Some(format!(
                    "SetMaxFan({}) acknowledged by BIOS but readback remained {}. Max fan control may be unsupported or locked on this platform.",
                    enable, actual
                )));
            } else {
                self.set_max_fan_warning(None);
            }
        }
        Ok(())
    }

    pub fn get_fan_table(&self) -> BiosResult<FanTable> {
        if self.is_transcend_14() {
            tracing::warn!(
                "{}",
                BiosError::FirmwareSafetySkip("GetFanTable", self.board_id.clone())
            );
            return Ok(FanTable::default());
        }
        let (rc, data) = self.send(BiosCmd::Default, 0x2F, Some(&[0, 0, 0, 0]), 128)?;
        self.check(rc, false)?;
        if rc != 0 || data.is_empty() {
            return Ok(FanTable::default());
        }
        Ok(FanTable::from_bytes(&data))
    }

    pub fn set_fan_table(&self, table: &FanTable) -> BiosResult<()> {
        if self.is_transcend_14() {
            tracing::warn!(
                "{}",
                BiosError::FirmwareSafetySkip("SetFanTable", self.board_id.clone())
            );
            return Ok(());
        }
        let bytes = table.to_bytes();
        let (rc, _) = self.send(BiosCmd::Default, 0x32, Some(&bytes), 0)?;
        self.check(rc, true)?;

        if let Ok(actual) = self.get_fan_table() {
            if actual != *table {
                self.set_fan_table_warning(Some(
                    "SetFanTable acknowledged by BIOS but readback table is unchanged. BIOS fan table writes are unsupported or ignored on this platform.".to_string(),
                ));
            } else {
                self.set_fan_table_warning(None);
            }
        }
        Ok(())
    }

    pub fn get_gpu_mode(&self) -> BiosResult<GpuMode> {
        let (rc, data) = self.send(BiosCmd::GpuMode, 0x52, None, 4)?;
        self.check(rc, false)?;
        if rc == 0 && !data.is_empty() {
            return Ok(match data[0] {
                1 => GpuMode::Discrete,
                2 => GpuMode::Optimus,
                _ => GpuMode::Hybrid,
            });
        }
        // Fallback to Cmd::Legacy
        let (rc2, fallback) = self.send(BiosCmd::Legacy, 0x52, None, 4)?;
        self.check(rc2, false)?;
        if rc2 != 0 {
            return Ok(GpuMode::Hybrid);
        }
        Ok(match fallback.first().copied().unwrap_or(0) {
            1 => GpuMode::Discrete,
            2 => GpuMode::Optimus,
            _ => GpuMode::Hybrid,
        })
    }

    pub fn set_gpu_mode(&self, mode: GpuMode) -> BiosResult<()> {
        let (rc, _) = self.send(BiosCmd::GpuMode, 0x52, Some(&[mode as u8, 0, 0, 0]), 0)?;
        self.check(rc, true)
    }

    pub fn get_gpu_power(&self) -> BiosResult<GpuPowerData> {
        if self.is_transcend_14() {
            tracing::warn!(
                "{}",
                BiosError::FirmwareSafetySkip("GetGpuPower", self.board_id.clone())
            );
            return Ok(GpuPowerData::default());
        }
        let (rc, data) = self.send(BiosCmd::Default, 0x21, Some(&[0, 0, 0, 0]), 4)?;
        self.check(rc, false)?;
        if rc != 0 || data.is_empty() {
            return Ok(GpuPowerData::default());
        }
        Ok(GpuPowerData::from_bytes(&data))
    }

    pub fn set_gpu_power(&self, power: &GpuPowerData) -> BiosResult<()> {
        self.set_gpu_power_with_interval(power, Duration::from_millis(200))
    }

    pub fn set_gpu_power_with_interval(
        &self,
        power: &GpuPowerData,
        interval: Duration,
    ) -> BiosResult<()> {
        if self.is_transcend_14() {
            tracing::warn!(
                "{}",
                BiosError::FirmwareSafetySkip("SetGpuPower", self.board_id.clone())
            );
            return Ok(());
        }

        let mut effective = *power;
        if effective.peak_temperature == 0 {
            let current_peak = self
                .get_gpu_power()
                .map(|g| g.peak_temperature)
                .unwrap_or(0);
            effective.peak_temperature = if current_peak != 0 {
                current_peak
            } else {
                0x57 // 87°C safe default
            };
        }

        let bytes = effective.to_bytes();
        let (rc, _) = self.send(BiosCmd::Default, 0x22, Some(&bytes), 0)?;
        self.check(rc, true)?;

        // Double-write separated by configured interval (default 200ms) required by HP firmware for PPAB/TGP transitions
        if !interval.is_zero() {
            self.clock.sleep(interval);
        }
        let (rc2, _) = self.send(BiosCmd::Default, 0x22, Some(&bytes), 0)?;
        self.check(rc2, true)
    }

    pub fn set_gpu_power_level(&self, level: GpuPowerLevel) -> BiosResult<()> {
        self.set_gpu_power(&GpuPowerData::from_level(level))
    }

    pub fn set_cpu_power(&self, power: &CpuPowerData) -> BiosResult<()> {
        let bytes = power.to_bytes();
        let (rc, _) = self.send(BiosCmd::Default, 0x29, Some(&bytes), 0)?;
        self.check(rc, true)
    }

    pub fn set_cpu_power1(&self, pl1: u8) -> BiosResult<()> {
        let power = CpuPowerData {
            limit1: pl1,
            limit2: pl1,
            ..Default::default()
        };
        self.set_cpu_power(&power)
    }

    pub fn set_cpu_power4(&self, pl4: u8) -> BiosResult<()> {
        let power = CpuPowerData {
            limit4: pl4,
            ..Default::default()
        };
        self.set_cpu_power(&power)
    }

    pub fn set_cpu_power_with_gpu(&self, limit: u8) -> BiosResult<()> {
        let power = CpuPowerData {
            limit_with_gpu: limit,
            ..Default::default()
        };
        self.set_cpu_power(&power)
    }

    pub fn get_temperature(&self) -> BiosResult<u8> {
        let (rc, data) = self.send(BiosCmd::Default, 0x23, Some(&[1, 0, 0, 0]), 4)?;
        self.check(rc, false)?;
        if rc != 0 {
            return Ok(0);
        }
        Ok(data.first().copied().unwrap_or(0))
    }

    pub fn get_throttling(&self) -> BiosResult<Throttling> {
        if self.is_transcend_14() {
            tracing::warn!(
                "{}",
                BiosError::FirmwareSafetySkip("GetThrottling", self.board_id.clone())
            );
            return Ok(Throttling::Unknown);
        }
        let (rc, data) = self.send(BiosCmd::Default, 0x35, Some(&[0, 4, 0, 0]), 128)?;
        self.check(rc, false)?;
        if rc != 0 || data.len() < 2 {
            return Ok(Throttling::Unknown);
        }
        Ok(match data[1] {
            1 => Throttling::On,
            4 => Throttling::Default,
            _ => Throttling::Unknown,
        })
    }

    pub fn get_kbd_type(&self) -> BiosResult<KbdType> {
        let (rc, data) = self.send(BiosCmd::Default, 0x2B, Some(&[0, 0, 0, 0]), 4)?;
        self.check(rc, false)?;
        if rc != 0 {
            return Ok(KbdType::Standard);
        }
        Ok(KbdType::from_u8(data.first().copied().unwrap_or(0)))
    }

    pub fn get_system_data(&self) -> BiosResult<SystemData> {
        let (rc, data) = self.send(BiosCmd::Default, 0x28, None, 128)?;
        self.check(rc, false)?;
        if rc != 0 || data.len() < 9 {
            return Ok(SystemData::default());
        }
        Ok(SystemData::from_bytes(&data))
    }

    pub fn get_system(&self) -> BiosResult<SystemData> {
        self.get_system_data()
    }

    /// Queries HP BIOS overclock capability flags (`BiosCmd::Default`, `0x35`, byte 2).
    ///
    /// Matches upstream C# `Hardware/BiosCtl.cs::HasOverclock()` (`0x00` = none, `0x01` = BIOS
    /// undervolt/OC capability, `0x03` observed on unlocked OMEN boards).
    pub fn has_overclock(&self) -> BiosResult<u8> {
        if self.is_transcend_14() {
            tracing::warn!(
                "{}",
                BiosError::FirmwareSafetySkip("HasOverclock", self.board_id.clone())
            );
            return Ok(0x00);
        }
        let (rc, data) = self.send(BiosCmd::Default, 0x35, Some(&[0, 0, 0, 0]), 128)?;
        self.check(rc, false)?;
        if rc != 0 {
            return Ok(0x00);
        }
        Ok(data.get(2).copied().unwrap_or(0))
    }

    pub fn has_memory_overclock(&self) -> BiosResult<u8> {
        if self.is_transcend_14() {
            tracing::warn!(
                "{}",
                BiosError::FirmwareSafetySkip("HasMemoryOverclock", self.board_id.clone())
            );
            return Ok(0x00);
        }
        let (rc, data) = self.send(BiosCmd::Default, 0x18, Some(&[0, 0, 0, 0]), 128)?;
        self.check(rc, false)?;
        if rc != 0 {
            return Ok(0x00);
        }
        Ok(data.get(2).copied().unwrap_or(0))
    }

    /// Queries HP BIOS undervolt capability flags (`BiosCmd::Default`, `0x35`, byte 2).
    ///
    /// Intentionally issues the same `(BiosCmd::Default, 0x35, [0,0,0,0], 128)` query and
    /// returns `data[2]` as `has_overclock()`, matching upstream C# `Hardware/BiosCtl.cs`
    /// (`HasUndervoltBios` and `HasOverclock` both read byte 2 of command `0x35`).
    pub fn has_undervolt_bios(&self) -> BiosResult<u8> {
        self.has_overclock()
    }

    pub fn set_idle(&self, on: bool) -> BiosResult<()> {
        let val = if on { 1u8 } else { 0u8 };
        let (rc, _) = self.send(BiosCmd::Default, 0x31, Some(&[val, 0, 0, 0]), 4)?;
        self.check(rc, true)
    }

    pub fn set_memory_xmp(&self, enable: bool) -> BiosResult<()> {
        let val = if enable { 1u8 } else { 0u8 };
        let (rc, _) = self.send(BiosCmd::Default, 0x19, Some(&[val, 0, 0, 0]), 0)?;
        self.check(rc, true)
    }
}

impl BiosClient for BiosSession {
    fn board_id(&self) -> &str {
        BiosSession::board_id(self)
    }

    fn send_raw(
        &self,
        cmd: u32,
        cmd_type: u32,
        input: &[u8],
        out_size: usize,
    ) -> BiosResult<Vec<u8>> {
        let in_opt = if input.is_empty() { None } else { Some(input) };
        let (rc, data) = self.transport_send(cmd, cmd_type, in_opt, out_size)?;
        self.check(rc, true)?;
        Ok(data)
    }

    fn last_warning(&self) -> Option<String> {
        BiosSession::last_warning(self)
    }

    fn get_temperature(&self) -> BiosResult<u8> {
        BiosSession::get_temperature(self)
    }

    fn get_fan_count(&self) -> BiosResult<u8> {
        BiosSession::get_fan_count(self)
    }

    fn get_fan_level(&self) -> BiosResult<(u8, u8)> {
        BiosSession::get_fan_level(self)
    }

    fn set_fan_level(&self, fan1: u8, fan2: u8) -> BiosResult<()> {
        BiosSession::set_fan_level(self, fan1, fan2)
    }

    fn set_fan_mode(&self, mode: FanMode) -> BiosResult<()> {
        BiosSession::set_fan_mode(self, mode)
    }

    fn get_max_fan(&self) -> BiosResult<bool> {
        BiosSession::get_max_fan(self)
    }

    fn set_max_fan(&self, enable: bool) -> BiosResult<()> {
        BiosSession::set_max_fan(self, enable)
    }

    fn get_fan_table(&self) -> BiosResult<FanTable> {
        BiosSession::get_fan_table(self)
    }

    fn set_fan_table(&self, table: &FanTable) -> BiosResult<()> {
        BiosSession::set_fan_table(self, table)
    }

    fn get_fan_type(&self) -> BiosResult<u8> {
        BiosSession::get_fan_type(self)
    }

    fn get_gpu_power(&self) -> BiosResult<GpuPowerData> {
        BiosSession::get_gpu_power(self)
    }

    fn set_gpu_power(&self, power: &GpuPowerData) -> BiosResult<()> {
        BiosSession::set_gpu_power(self, power)
    }

    fn set_gpu_power_with_interval(
        &self,
        power: &GpuPowerData,
        interval: Duration,
    ) -> BiosResult<()> {
        BiosSession::set_gpu_power_with_interval(self, power, interval)
    }

    fn get_gpu_mode(&self) -> BiosResult<GpuMode> {
        BiosSession::get_gpu_mode(self)
    }

    fn set_gpu_mode(&self, mode: GpuMode) -> BiosResult<()> {
        BiosSession::set_gpu_mode(self, mode)
    }

    fn get_system_data(&self) -> BiosResult<SystemData> {
        BiosSession::get_system_data(self)
    }

    fn get_adapter(&self) -> BiosResult<AdapterStatus> {
        BiosSession::get_adapter(self)
    }

    fn get_born_date(&self) -> BiosResult<String> {
        BiosSession::get_born_date(self)
    }

    fn get_kbd_type(&self) -> BiosResult<KbdType> {
        BiosSession::get_kbd_type(self)
    }

    fn has_backlight(&self) -> BiosResult<bool> {
        BiosSession::has_backlight(self)
    }

    fn get_backlight(&self) -> BiosResult<Backlight> {
        BiosSession::get_backlight(self)
    }

    fn set_backlight(&self, val: Backlight) -> BiosResult<()> {
        BiosSession::set_backlight(self, val)
    }

    fn has_kbd_color_support(&self) -> BiosResult<bool> {
        BiosSession::has_kbd_color_support(self)
    }

    fn get_color_table(&self) -> BiosResult<ColorTable> {
        BiosSession::get_color_table(self)
    }

    fn set_color_table(&self, table: &ColorTable) -> BiosResult<()> {
        BiosSession::set_color_table(self, table)
    }

    fn get_anim_table(&self) -> BiosResult<AnimTable> {
        BiosSession::get_anim_table(self)
    }

    fn set_anim_table(&self, table: &AnimTable) -> BiosResult<()> {
        BiosSession::set_anim_table(self, table)
    }

    fn set_cpu_power(&self, power: &CpuPowerData) -> BiosResult<()> {
        BiosSession::set_cpu_power(self, power)
    }

    fn has_overclock(&self) -> BiosResult<u8> {
        BiosSession::has_overclock(self)
    }

    fn has_memory_overclock(&self) -> BiosResult<u8> {
        BiosSession::has_memory_overclock(self)
    }

    fn set_memory_xmp(&self, enable: bool) -> BiosResult<()> {
        BiosSession::set_memory_xmp(self, enable)
    }

    fn has_undervolt_bios(&self) -> BiosResult<u8> {
        BiosSession::has_undervolt_bios(self)
    }

    fn get_throttling(&self) -> BiosResult<Throttling> {
        BiosSession::get_throttling(self)
    }

    fn set_idle(&self, on: bool) -> BiosResult<()> {
        BiosSession::set_idle(self, on)
    }
}

// ---------------- COM Variant / SafeArray Helpers ----------------

struct VariantGuard(VARIANT);

impl VariantGuard {
    fn new(var: VARIANT) -> Self {
        Self(var)
    }

    fn init() -> Self {
        Self(unsafe { VariantInit() })
    }

    fn as_ref(&self) -> &VARIANT {
        &self.0
    }

    fn as_mut(&mut self) -> &mut VARIANT {
        &mut self.0
    }
}

impl Drop for VariantGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = VariantClear(&mut self.0);
        }
    }
}

unsafe fn create_u32_variant(val: u32) -> VARIANT {
    let mut var = unsafe { VariantInit() };
    unsafe {
        let anon = &mut *var.Anonymous.Anonymous;
        anon.vt = VT_I4;
        anon.Anonymous.lVal = val as i32;
    }
    var
}

unsafe fn create_object_variant(obj: &IWbemClassObject) -> BiosResult<VARIANT> {
    let unk: windows::core::IUnknown = obj.cast().map_err(BiosError::WmiQuery)?;
    let mut var = unsafe { VariantInit() };
    unsafe {
        let anon = &mut *var.Anonymous.Anonymous;
        anon.vt = VT_UNKNOWN;
        anon.Anonymous.punkVal = std::mem::ManuallyDrop::new(Some(unk));
    }
    Ok(var)
}

unsafe fn create_byte_array_variant(bytes: &[u8]) -> BiosResult<VARIANT> {
    let len = u32::try_from(bytes.len()).map_err(|_| BiosError::ClientException)?;
    unsafe {
        let psa = SafeArrayCreateVector(VT_UI1, 0, len);
        if psa.is_null() {
            return Err(BiosError::ClientException);
        }

        if !bytes.is_empty() {
            let mut p_data: *mut std::ffi::c_void = std::ptr::null_mut();
            if SafeArrayAccessData(psa, &mut p_data).is_err() || p_data.is_null() {
                if !p_data.is_null() {
                    let _ = SafeArrayUnaccessData(psa);
                }
                let _ = SafeArrayDestroy(psa);
                return Err(BiosError::ClientException);
            }

            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p_data as *mut u8, bytes.len());
            let _ = SafeArrayUnaccessData(psa);
        }

        let mut var = VariantInit();
        let anon = &mut *var.Anonymous.Anonymous;
        anon.vt = VARENUM(VT_ARRAY.0 | VT_UI1.0);
        anon.Anonymous.parray = psa;

        Ok(var)
    }
}

unsafe fn get_i32_from_variant(var: &VARIANT) -> i32 {
    unsafe {
        let raw = &*var.Anonymous.Anonymous;
        match raw.vt {
            VT_I4 => raw.Anonymous.lVal,
            VT_UI4 => raw.Anonymous.ulVal as i32,
            VT_UI1 => raw.Anonymous.bVal as i32,
            // Treat VT_EMPTY / VT_NULL / unexpected types as client exception (-1),
            // never masking a missing/corrupt rwReturnCode as BIOS success (0).
            _ => -1,
        }
    }
}

unsafe fn get_object_from_variant(var: &VARIANT) -> Option<IWbemClassObject> {
    unsafe {
        let raw = &*var.Anonymous.Anonymous;
        if raw.vt == VT_UNKNOWN
            && let Some(ref unk) = *raw.Anonymous.punkVal
        {
            return unk.cast::<IWbemClassObject>().ok();
        }
        None
    }
}

unsafe fn get_bytes_from_variant(var: &VARIANT) -> Vec<u8> {
    unsafe {
        let raw = &*var.Anonymous.Anonymous;
        // Require a non-BYREF 1-D byte SafeArray (`VT_ARRAY | VT_UI1`).
        let expected_vt = VARENUM(VT_ARRAY.0 | VT_UI1.0);
        if (raw.vt.0 & VT_BYREF.0) != 0 || raw.vt != expected_vt {
            return Vec::new();
        }
        let psa = raw.Anonymous.parray;
        if psa.is_null() || (*psa).cDims != 1 || (*psa).cbElements != 1 {
            return Vec::new();
        }
        let mut p_data: *mut std::ffi::c_void = std::ptr::null_mut();
        if SafeArrayAccessData(psa, &mut p_data).is_ok() {
            let bound = (*psa).rgsabound[0];
            let count = bound.cElements as usize;
            let result = if count == 0 || p_data.is_null() {
                Vec::new()
            } else {
                std::slice::from_raw_parts(p_data as *const u8, count).to_vec()
            };
            let _ = SafeArrayUnaccessData(psa);
            return result;
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[derive(Debug, Clone)]
    struct RecordedCall {
        cmd: u32,
        cmd_type: u32,
        in_data: Option<Vec<u8>>,
        out_size: usize,
    }

    type Handler = Box<dyn Fn(&RecordedCall) -> BiosResult<(i32, Vec<u8>)> + Send + Sync>;

    struct MockTransport {
        calls: Arc<Mutex<Vec<RecordedCall>>>,
        handler: Handler,
    }

    impl MockTransport {
        fn new<F>(handler: F) -> (Self, Arc<Mutex<Vec<RecordedCall>>>)
        where
            F: Fn(&RecordedCall) -> BiosResult<(i32, Vec<u8>)> + Send + Sync + 'static,
        {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let calls_clone = calls.clone();
            (
                Self {
                    calls,
                    handler: Box::new(handler),
                },
                calls_clone,
            )
        }
    }

    impl BiosTransport for MockTransport {
        fn send_raw(
            &self,
            cmd: u32,
            cmd_type: u32,
            in_data: Option<&[u8]>,
            out_size: usize,
        ) -> BiosResult<(i32, Vec<u8>)> {
            let call = RecordedCall {
                cmd,
                cmd_type,
                in_data: in_data.map(|d| d.to_vec()),
                out_size,
            };
            self.calls.lock().unwrap().push(call.clone());
            (self.handler)(&call)
        }
    }

    struct MockClock {
        sleeps: Mutex<Vec<Duration>>,
    }

    impl MockClock {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                sleeps: Mutex::new(Vec::new()),
            })
        }
    }

    impl Clock for MockClock {
        fn now(&self) -> Instant {
            Instant::now()
        }
        fn sleep(&self, dur: Duration) {
            self.sleeps.lock().unwrap().push(dur);
        }
    }

    #[test]
    fn test_8e41_transcend_14_skips_make_zero_transport_calls() {
        let (transport, calls) = MockTransport::new(|_| panic!("transport should not be called"));
        let session = BiosSession::with_transport(Box::new(transport), "8E41", MockClock::new());
        assert!(session.is_transcend_14());

        assert_eq!(session.get_gpu_power().unwrap(), GpuPowerData::default());
        session
            .set_gpu_power(&GpuPowerData::from_level(GpuPowerLevel::Maximum))
            .unwrap();
        assert_eq!(session.get_fan_table().unwrap(), FanTable::default());
        session.set_fan_table(&FanTable::default()).unwrap();
        assert_eq!(session.get_throttling().unwrap(), Throttling::Unknown);
        assert_eq!(session.has_overclock().unwrap(), 0);
        assert_eq!(session.has_memory_overclock().unwrap(), 0);
        assert_eq!(session.has_undervolt_bios().unwrap(), 0);
        assert!(!session.has_kbd_color_support().unwrap());
        assert_eq!(session.get_color_table().unwrap().zone_count, 0);
        session.set_color_table(&ColorTable::default()).unwrap();
        assert_eq!(session.get_anim_table().unwrap(), AnimTable::default());
        session.set_anim_table(&AnimTable::default()).unwrap();

        assert!(calls.lock().unwrap().is_empty());
    }

    #[test]
    fn test_set_gpu_power_peak_temp_default_and_double_write() {
        let (transport, calls) = MockTransport::new(|call| match call.cmd_type {
            0x21 => Ok((0, vec![0, 0, 1, 0])), // current peak_temp == 0 -> fallback 0x57
            0x22 => Ok((0, vec![])),
            _ => panic!("unexpected cmd_type {}", call.cmd_type),
        });
        let clock = MockClock::new();
        let session = BiosSession::with_transport(Box::new(transport), "8BA2", clock.clone());

        session.set_gpu_power_level(GpuPowerLevel::Maximum).unwrap();

        let recorded = calls.lock().unwrap();
        assert_eq!(recorded.len(), 3);
        assert_eq!(recorded[0].cmd_type, 0x21);
        assert_eq!(recorded[0].out_size, 4);
        assert_eq!(recorded[1].cmd_type, 0x22);
        assert_eq!(recorded[1].out_size, 0);
        assert_eq!(recorded[1].in_data.as_deref(), Some(&[1, 1, 1, 0x57][..]));
        assert_eq!(recorded[2].cmd_type, 0x22);
        assert_eq!(recorded[2].out_size, 0);
        assert_eq!(recorded[2].in_data.as_deref(), Some(&[1, 1, 1, 0x57][..]));

        let sleeps = clock.sleeps.lock().unwrap();
        assert_eq!(sleeps.as_slice(), &[Duration::from_millis(200)]);
    }

    #[test]
    fn test_set_gpu_power_preserves_current_peak_temperature() {
        let (transport, calls) = MockTransport::new(|call| match call.cmd_type {
            0x21 => Ok((0, vec![1, 0, 1, 82])),
            0x22 => Ok((0, vec![])),
            _ => Ok((0, vec![])),
        });
        let session = BiosSession::with_transport(Box::new(transport), "8BA2", MockClock::new());
        session.set_gpu_power_level(GpuPowerLevel::Medium).unwrap();

        let recorded = calls.lock().unwrap();
        assert_eq!(recorded[1].in_data.as_deref(), Some(&[1, 0, 1, 82][..]));
        assert_eq!(recorded[2].in_data.as_deref(), Some(&[1, 0, 1, 82][..]));
    }

    #[test]
    fn test_set_max_fan_and_fan_table_readback_warnings() {
        let (transport, _) = MockTransport::new(|call| match call.cmd_type {
            0x27 => Ok((0, vec![])),
            0x26 => Ok((0, vec![0])), // readback disagrees with true
            0x32 => Ok((0, vec![])),
            0x2F => Ok((0, vec![2, 0])), // empty table disagrees with written table
            _ => Ok((0, vec![])),
        });
        let session = BiosSession::with_transport(Box::new(transport), "8BA2", MockClock::new());

        session.set_max_fan(true).unwrap();
        let w1 = session
            .last_warning()
            .expect("expected max fan readback warning");
        assert!(w1.contains("SetMaxFan(true)"));

        // Matching readback clears warning
        session.set_max_fan(false).unwrap();
        assert!(session.last_warning().is_none());

        let table = FanTable {
            fan_count: 2,
            level_count: 1,
            levels: vec![FanLevel {
                fan1_level: 30,
                fan2_level: 30,
                temperature: 55,
            }],
        };
        session.set_fan_table(&table).unwrap();
        let w2 = session
            .last_warning()
            .expect("expected fan table readback warning");
        assert!(w2.contains("SetFanTable"));

        // set_max_fan(false) clears only max_fan warning and preserves fan_table warning
        session.set_max_fan(false).unwrap();
        assert!(session.max_fan_warning().is_none());
        let w3 = session
            .fan_table_warning()
            .expect("fan_table warning must remain");
        assert!(w3.contains("SetFanTable"));
        assert!(session.last_warning().unwrap().contains("SetFanTable"));
    }

    #[test]
    fn test_set_fan_level_pings_0x10_first() {
        let (transport, calls) = MockTransport::new(|_| Ok((0, vec![])));
        let session = BiosSession::with_transport(Box::new(transport), "8BAC", MockClock::new());
        session.set_fan_level(35, 40).unwrap();

        let recorded = calls.lock().unwrap();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0].cmd, BiosCmd::Default as u32);
        assert_eq!(recorded[0].cmd_type, 0x10);
        assert_eq!(recorded[0].in_data.as_deref(), Some(&[0u8][..]));
        assert_eq!(recorded[1].cmd_type, 0x2E);
        assert_eq!(recorded[1].in_data.as_deref(), Some(&[35, 40, 0, 0][..]));
    }

    #[test]
    fn test_get_gpu_mode_legacy_fallback_and_soft_fail_codes() {
        let (transport, calls) = MockTransport::new(|call| {
            if call.cmd == BiosCmd::GpuMode as u32 {
                Ok((3, vec![]))
            } else if call.cmd == BiosCmd::Legacy as u32 && call.cmd_type == 0x52 {
                Ok((0, vec![1]))
            } else {
                Ok((46, vec![]))
            }
        });
        let session = BiosSession::with_transport(Box::new(transport), "8901", MockClock::new());

        assert_eq!(session.get_gpu_mode().unwrap(), GpuMode::Discrete);
        assert_eq!(calls.lock().unwrap().len(), 2);

        // Soft-fail codes 1, 4, 6, 46 succeed on read probes (force == false)
        // but return explicit ErrorCode(code) on write operations (force == true).
        for code in [1, 4, 6, 46] {
            assert!(session.check(code, false).is_ok());
            assert!(matches!(session.check(code, true), Err(BiosError::ErrorCode(c)) if c == code));
        }
        assert!(matches!(
            session.check(3, true),
            Err(BiosError::CommandUnavailable)
        ));
        assert!(matches!(
            session.check(5, true),
            Err(BiosError::BufferSizeInsufficient)
        ));
        assert!(matches!(
            session.check(-1, false),
            Err(BiosError::ClientException)
        ));

        // Write method returning rc=46 must return Err(BiosError::ErrorCode(46)) rather than fake Ok(())
        assert!(matches!(
            session.set_memory_xmp(true),
            Err(BiosError::ErrorCode(46))
        ));
    }

    #[test]
    fn test_bios_client_trait_and_additional_biosctl_methods() {
        let (transport, calls) = MockTransport::new(|call| match (call.cmd, call.cmd_type) {
            (0x00001, 0x0F) => Ok((0, vec![1, 0, 0, 0])), // AdapterStatus::MeetsRequirement
            (0x00001, 0x10) => Ok((0, b"20240519".to_vec())), // BornDate
            (0x20008, 0x2B) => Ok((0, vec![2, 0, 0, 0])), // KbdType::TenKeyLess
            (0x20008, 0x2C) => Ok((0, vec![0x21])),       // FanType byte
            (0x20008, 0x28) => Ok((0, vec![0x01, 0x00, 0x35, 0x01, 0x07, 115, 0x01, 0x04, 45])),
            (0x20009, 0x01) => Ok((0, vec![1, 0, 0, 0])), // has_backlight
            (0x20009, 0x02) => {
                let tbl = ColorTable {
                    zone_count: 3,
                    ..Default::default()
                };
                Ok((0, tbl.to_bytes().to_vec()))
            }
            (0x20009, 0x06) => {
                let mut raw = vec![0u8; 128];
                raw[0] = 0x7A;
                Ok((0, raw))
            }
            (0x20009, 0x07) => Ok((0, vec![])),
            _ => Ok((0, vec![])),
        });

        let client: Arc<dyn BiosClient> = Arc::new(BiosSession::with_transport(
            Box::new(transport),
            "8BA2",
            MockClock::new(),
        ));

        assert_eq!(client.board_id(), "8BA2");
        assert_eq!(
            client.get_adapter().unwrap(),
            AdapterStatus::MeetsRequirement
        );
        assert_eq!(client.get_born_date().unwrap(), "20240519");
        assert_eq!(client.get_kbd_type().unwrap(), KbdType::TenKeyLess);
        assert_eq!(client.get_fan_type().unwrap(), 0x21);
        let sys = client.get_system_data().unwrap();
        assert_eq!(sys.thermal_policy, 1);
        assert!(sys.gpu_mode_switch_flags().is_supported());
        assert!(client.has_kbd_color_support().unwrap());
        let anim = client.get_anim_table().unwrap();
        assert_eq!(anim.raw[0], 0x7A);
        client.set_anim_table(&anim).unwrap();

        let recorded = calls.lock().unwrap();
        assert!(
            recorded
                .iter()
                .any(|c| c.cmd_type == 0x07 && c.out_size == 0)
        );
        assert!(
            recorded
                .iter()
                .any(|c| c.cmd_type == 0x06 && c.out_size == 128)
        );
    }

    #[test]
    fn test_has_kbd_color_support_false_on_soft_failed_empty_color_table() {
        let (transport, _) = MockTransport::new(|call| match (call.cmd, call.cmd_type) {
            (0x20009, 0x01) => Ok((0, vec![1, 0, 0, 0])), // has_backlight() == true
            (0x20009, 0x02) => Ok((4, vec![])),           // soft-fail rc=4 with empty data
            _ => Ok((0, vec![])),
        });
        let session = BiosSession::with_transport(Box::new(transport), "8BA2", MockClock::new());
        assert!(session.has_backlight().unwrap());
        assert_eq!(session.get_color_table().unwrap().zone_count, 0);
        assert!(!session.has_kbd_color_support().unwrap());
    }

    #[test]
    fn test_fallback_hpqbintm_path_is_wmi_escaped() {
        assert_eq!(
            FALLBACK_HPQBINTM_PATH,
            r#"hpqBIntM.InstanceName="ACPI\\PNP0C14\\0_0""#
        );
    }

    #[test]
    fn test_get_backlight_rc4_zeros_returns_off_and_on_returns_on() {
        let (t_rc4, _) = MockTransport::new(|_| Ok((4, vec![0, 0, 0, 0])));
        let s_rc4 = BiosSession::with_transport(Box::new(t_rc4), "8BA2", MockClock::new());
        assert_eq!(s_rc4.get_backlight().unwrap(), Backlight::Off);

        let (t_zero, _) = MockTransport::new(|_| Ok((0, vec![0, 0, 0, 0])));
        let s_zero = BiosSession::with_transport(Box::new(t_zero), "8BA2", MockClock::new());
        assert_eq!(s_zero.get_backlight().unwrap(), Backlight::Off);

        let (t_on, _) = MockTransport::new(|_| Ok((0, vec![Backlight::On as u8, 0, 0, 0])));
        let s_on = BiosSession::with_transport(Box::new(t_on), "8BA2", MockClock::new());
        assert_eq!(s_on.get_backlight().unwrap(), Backlight::On);
    }

    #[test]
    fn test_all_nine_query_helpers_surface_client_exception_on_rc_minus_1() {
        let (transport, _) = MockTransport::new(|_| Ok((-1, vec![])));
        let session = BiosSession::with_transport(Box::new(transport), "8BA2", MockClock::new());

        assert!(matches!(
            session.has_backlight(),
            Err(BiosError::ClientException)
        ));
        assert!(matches!(
            session.get_fan_table(),
            Err(BiosError::ClientException)
        ));
        assert!(matches!(
            session.get_gpu_mode(),
            Err(BiosError::ClientException)
        ));
        assert!(matches!(
            session.get_gpu_power(),
            Err(BiosError::ClientException)
        ));
        assert!(matches!(
            session.get_throttling(),
            Err(BiosError::ClientException)
        ));
        assert!(matches!(
            session.get_kbd_type(),
            Err(BiosError::ClientException)
        ));
        assert!(matches!(
            session.has_overclock(),
            Err(BiosError::ClientException)
        ));
        assert!(matches!(
            session.has_memory_overclock(),
            Err(BiosError::ClientException)
        ));
        assert!(matches!(
            session.has_undervolt_bios(),
            Err(BiosError::ClientException)
        ));

        // Also check get_gpu_mode when primary soft-fails (3) and Legacy fallback returns -1
        let (t_legacy, _) = MockTransport::new(|call| {
            if call.cmd == BiosCmd::GpuMode as u32 {
                Ok((3, vec![]))
            } else {
                Ok((-1, vec![]))
            }
        });
        let s_legacy = BiosSession::with_transport(Box::new(t_legacy), "8BA2", MockClock::new());
        assert!(matches!(
            s_legacy.get_gpu_mode(),
            Err(BiosError::ClientException)
        ));
    }

    #[test]
    fn test_per_key_rgb_excluded_from_backlight_and_color_support() {
        let (transport, calls) = MockTransport::new(|call| match (call.cmd, call.cmd_type) {
            (0x20008, 0x2B) => Ok((0, vec![KbdType::PerKeyRgb as u8, 0, 0, 0])),
            (0x20009, 0x01) => Ok((0, vec![1, 0, 0, 0])),
            (0x20009, 0x02) => {
                let tbl = ColorTable {
                    zone_count: 3,
                    ..Default::default()
                };
                Ok((0, tbl.to_bytes().to_vec()))
            }
            _ => Ok((0, vec![])),
        });
        let session = BiosSession::with_transport(Box::new(transport), "8BCD", MockClock::new());
        assert!(!session.has_backlight().unwrap());
        assert!(!session.has_kbd_color_support().unwrap());
        // Must never query ColorTable (0x02) on PerKeyRgb keyboards
        assert!(!calls.lock().unwrap().iter().any(|c| c.cmd_type == 0x02));
    }

    #[test]
    fn test_set_gpu_power_with_custom_interval_and_zero_interval() {
        let (transport, calls) = MockTransport::new(|call| match call.cmd_type {
            0x21 => Ok((0, vec![0, 0, 1, 85])),
            0x22 => Ok((0, vec![])),
            _ => Ok((0, vec![])),
        });
        let clock = MockClock::new();
        let session = BiosSession::with_transport(Box::new(transport), "8BA2", clock.clone());

        let power = GpuPowerData::from_level(GpuPowerLevel::Maximum);
        session
            .set_gpu_power_with_interval(&power, Duration::from_millis(350))
            .unwrap();
        assert_eq!(
            clock.sleeps.lock().unwrap().as_slice(),
            &[Duration::from_millis(350)]
        );

        // Zero interval skips sleep while still issuing the double-write
        let calls_before = calls.lock().unwrap().len();
        session
            .set_gpu_power_with_interval(&power, Duration::ZERO)
            .unwrap();
        assert_eq!(clock.sleeps.lock().unwrap().len(), 1);
        assert_eq!(calls.lock().unwrap().len(), calls_before + 3);
    }

    #[test]
    fn test_soft_fail_rc_nonzero_guards_ignore_garbage_payloads() {
        let (transport, _) = MockTransport::new(|_| Ok((4, vec![0xFF; 128])));
        let session = BiosSession::with_transport(Box::new(transport), "8BCD", MockClock::new());

        assert_eq!(session.get_adapter().unwrap(), AdapterStatus::NotSupported);
        assert_eq!(session.get_born_date().unwrap(), "");
        assert_eq!(session.get_fan_count().unwrap(), 2);
        assert_eq!(session.get_fan_type().unwrap(), 0);
        assert_eq!(session.get_fan_level().unwrap(), (0, 0));
        assert_eq!(session.get_temperature().unwrap(), 0);
        assert_eq!(session.get_kbd_type().unwrap(), KbdType::Standard);
        assert_eq!(session.get_system_data().unwrap(), SystemData::default());
        assert_eq!(session.has_overclock().unwrap(), 0);
        assert_eq!(session.has_memory_overclock().unwrap(), 0);
        assert_eq!(session.has_undervolt_bios().unwrap(), 0);
    }

    #[test]
    fn test_get_bytes_from_variant_validates_vt_ui1_dims_and_rejects_non_byte_arrays() {
        unsafe {
            // Valid VT_ARRAY | VT_UI1 roundtrip
            let valid = VariantGuard::new(
                create_byte_array_variant(&[0x53, 0x45, 0x43, 0x55]).expect("create byte array"),
            );
            assert_eq!(
                get_bytes_from_variant(valid.as_ref()),
                vec![0x53, 0x45, 0x43, 0x55]
            );

            // Empty byte array
            let empty = VariantGuard::new(create_byte_array_variant(&[]).expect("empty array"));
            assert!(get_bytes_from_variant(empty.as_ref()).is_empty());

            // Non-VT_UI1 SafeArray (VT_ARRAY | VT_I4) must be rejected safely
            let psa_i4 = SafeArrayCreateVector(VT_I4, 0, 4);
            assert!(!psa_i4.is_null());
            let mut i4_var = VariantInit();
            {
                let anon = &mut *i4_var.Anonymous.Anonymous;
                anon.vt = VARENUM(VT_ARRAY.0 | VT_I4.0);
                anon.Anonymous.parray = psa_i4;
            }
            let i4_guard = VariantGuard::new(i4_var);
            assert!(get_bytes_from_variant(i4_guard.as_ref()).is_empty());

            // VT_BYREF variant must be rejected safely
            let mut byref_var = VariantInit();
            {
                let anon = &mut *byref_var.Anonymous.Anonymous;
                anon.vt = VARENUM(VT_ARRAY.0 | VT_UI1.0 | VT_BYREF.0);
            }
            assert!(get_bytes_from_variant(&byref_var).is_empty());
        }
    }

    #[test]
    fn test_create_u32_variant_uses_vt_i4_for_wmi_cim_uint32() {
        unsafe {
            for val in [0u32, 1, 0x20008, 0x8000_0001, u32::MAX] {
                let guard = VariantGuard::new(create_u32_variant(val));
                let raw = &*guard.as_ref().Anonymous.Anonymous;
                assert_eq!(raw.vt, VT_I4);
                assert_eq!(raw.Anonymous.lVal, val as i32);
                assert_eq!(get_i32_from_variant(guard.as_ref()), val as i32);
            }
        }
    }

    #[test]
    fn test_is_retryable_wmi_transport_error_classifies_com_failures_only() {
        let fake_win_err =
            windows::core::Error::from_hresult(windows::core::HRESULT(0x8001_0108_u32 as i32));
        assert!(is_retryable_wmi_transport_error(&BiosError::MethodInvoke(
            "hpqBIOSInt4".into(),
            fake_win_err.clone()
        )));
        assert!(is_retryable_wmi_transport_error(&BiosError::WmiQuery(
            fake_win_err
        )));
        assert!(!is_retryable_wmi_transport_error(&BiosError::ErrorCode(3)));
        assert!(!is_retryable_wmi_transport_error(
            &BiosError::CommandUnavailable
        ));
        assert!(!is_retryable_wmi_transport_error(
            &BiosError::BufferSizeInsufficient
        ));
        assert!(!is_retryable_wmi_transport_error(
            &BiosError::ClientException
        ));
        assert!(!is_retryable_wmi_transport_error(&BiosError::WmiNotFound(
            "hpqBIntM".into()
        )));
    }

    #[test]
    fn test_get_i32_from_variant_empty_returns_client_exception() {
        unsafe {
            let empty = VariantGuard::init();
            assert_eq!(
                get_i32_from_variant(empty.as_ref()),
                -1,
                "VT_EMPTY must return -1 (ClientException), never 0 (BIOS success)"
            );
        }
    }

    #[test]
    fn test_get_max_fan_ignores_soft_fail_rc_and_get_born_date_trims_nul() {
        let (transport_fail, _) = MockTransport::new(|_| Ok((4, vec![1, 0, 0, 0])));
        let session_fail =
            BiosSession::with_transport(Box::new(transport_fail), "8BCD", MockClock::new());
        assert!(
            !session_fail.get_max_fan().unwrap(),
            "Non-zero rc on get_max_fan must return Ok(false) even when data[0] == 1"
        );

        let (transport_born, _) = MockTransport::new(|_| Ok((0, b"20250401\0\0\0\0".to_vec())));
        let session_born =
            BiosSession::with_transport(Box::new(transport_born), "8BCD", MockClock::new());
        assert_eq!(session_born.get_born_date().unwrap(), "20250401");
    }
}
