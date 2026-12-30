pub mod batcare;
pub mod bios;
pub mod cal;
pub mod completions;
pub mod config;
pub mod diag;
pub mod display;
pub mod ec;
pub mod ecmon;
pub mod fan;
pub mod gui;
pub mod man;
pub mod probe;
pub mod prog;
pub mod run;
pub mod task;
pub mod update;

use crate::commands::run::MuxOps;
use crate::ctrlc::CtrlCGuard;
use crate::error::{CliError, CliResult};
use omenmon_core::config::{AppConfig, ConfigPathSource};
use omenmon_core::hw::autocal::AutoCalStore;
use omenmon_core::hw::battery_care::{BatteryCareClient, WmiBatteryCareClient};
use omenmon_core::hw::bios::BiosSession;
use omenmon_core::hw::ec::{EcTimingConfig, EmbeddedController};
use omenmon_core::hw::platform::Platform;
use omenmon_core::hw::traits::{
    BiosClient, Clock, EcIo, SystemClock, TaskSchedulerBackend, WmiSysInfo,
};
use omenmon_core::hw::wmi_info::WmiInfo;
use omenmon_core::os::display::{DisplayController, Win32DisplayController};
use omenmon_core::os::task_scheduler::Win32TaskScheduler;
use omenmon_core::os::updater::{UpdateTransport, WinHttpUpdateTransport};
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

enum LazySlot<T> {
    Resolved(Option<T>),
    Live(fn() -> Option<T>),
}

impl<T: Clone> LazySlot<T> {
    fn get(&mut self) -> Option<T> {
        match self {
            Self::Resolved(v) => v.clone(),
            Self::Live(loader) => {
                let val = loader();
                *self = Self::Resolved(val.clone());
                val
            }
        }
    }
}

/// Injectable HAL & I/O context passed to every CLI command executor.
///
/// In live runs, hardware connections are opened lazily on first use and cached across
/// chained verbs so commands that don't touch hardware (e.g. `-Prog`, `-Run InvalidTask`)
/// never stall on WMI/COM/PawnIO. In tests, all traits and output writers are injected
/// directly without touching live hardware.
pub struct CliContext {
    bios: LazySlot<Arc<dyn BiosClient>>,
    bios_live: bool,
    bios_init_error: Option<String>,
    ec: LazySlot<Arc<dyn EcIo>>,
    ec_live: bool,
    ec_init_error: Option<String>,
    wmi: LazySlot<Arc<dyn WmiSysInfo>>,
    tasks: Option<Arc<dyn TaskSchedulerBackend>>,
    tasks_live: bool,
    battery_care: LazySlot<Arc<dyn BatteryCareClient>>,
    display: Option<Arc<dyn DisplayController>>,
    update_transport: Option<Arc<dyn UpdateTransport>>,
    pub mux_ops: Option<Arc<dyn MuxOps>>,
    pub cancel_flag: Option<Arc<AtomicBool>>,
    pub clock: Arc<dyn Clock>,
    pub config: AppConfig,
    pub config_path: Option<PathBuf>,
    pub config_path_source: Option<ConfigPathSource>,
    pub autocal_path: Option<PathBuf>,
    pub gui_pipe_name: String,
    pub json: bool,
    pub verbose: bool,
    pub color: bool,
    pub live_host_diag: bool,
    pub current_exe_override: Option<PathBuf>,
    pub update_min_pe_bytes: Option<usize>,
    pub stdin: Option<Box<dyn BufRead>>,
    pub bios_password_env: Option<Option<String>>,
    #[cfg(test)]
    pub gui_launcher: Option<Box<dyn FnMut(bool) -> CliResult<PathBuf>>>,
    pub out: Box<dyn Write>,
    pub err: Box<dyn Write>,
}

impl CliContext {
    /// Creates a production context backed by live Windows HAL implementations
    /// (resolved lazily on demand).
    pub fn live(
        json: bool,
        verbose: bool,
        no_color: bool,
        config_override: Option<PathBuf>,
    ) -> CliResult<Self> {
        let (config, config_path, config_path_source) = if let Some(explicit) = config_override {
            let cfg = if explicit.exists() {
                AppConfig::load_from_path(&explicit)?
            } else {
                AppConfig::default()
            };
            (cfg, Some(explicit), None)
        } else {
            let resolved = omenmon_core::resolve_default_config_path();
            let path = resolved.as_ref().map(|r| r.path.clone());
            let source = resolved.as_ref().map(|r| r.source);
            let cfg = AppConfig::load_from_paths(
                path.as_deref(),
                AppConfig::legacy_toml_path().as_deref(),
            );
            (cfg, path, source)
        };

        Ok(Self {
            bios: LazySlot::Resolved(None),
            bios_live: true,
            bios_init_error: None,
            ec: LazySlot::Resolved(None),
            ec_live: true,
            ec_init_error: None,
            wmi: LazySlot::Live(|| {
                WmiInfo::connect()
                    .ok()
                    .map(|w| Arc::new(w) as Arc<dyn WmiSysInfo>)
            }),
            tasks: None,
            tasks_live: true,
            battery_care: LazySlot::Live(|| {
                WmiBatteryCareClient::connect()
                    .ok()
                    .map(|b| Arc::new(b) as Arc<dyn BatteryCareClient>)
            }),
            display: None,
            update_transport: None,
            mux_ops: None,
            cancel_flag: None,
            clock: Arc::new(SystemClock),
            config,
            config_path,
            config_path_source,
            autocal_path: AutoCalStore::default_sidecar_path(),
            gui_pipe_name: crate::commands::gui::DEFAULT_GUI_IPC_PIPE.to_string(),
            json,
            verbose,
            color: crate::format::should_use_color(no_color),
            live_host_diag: true,
            current_exe_override: None,
            update_min_pe_bytes: None,
            stdin: None,
            bios_password_env: None,
            #[cfg(test)]
            gui_launcher: None,
            out: Box::new(std::io::stdout()),
            err: Box::new(std::io::stderr()),
        })
    }

    /// Creates a completely isolated mock context (no live hardware or host probes).
    #[cfg(test)]
    pub fn mock(
        tasks: Arc<dyn TaskSchedulerBackend>,
        out: Box<dyn Write>,
        err: Box<dyn Write>,
    ) -> Self {
        Self {
            bios: LazySlot::Resolved(None),
            bios_live: false,
            bios_init_error: None,
            ec: LazySlot::Resolved(None),
            ec_live: false,
            ec_init_error: None,
            wmi: LazySlot::Resolved(None),
            tasks: Some(tasks),
            tasks_live: false,
            battery_care: LazySlot::Resolved(None),
            display: None,
            update_transport: None,
            mux_ops: None,
            cancel_flag: Some(Arc::new(AtomicBool::new(false))),
            clock: Arc::new(SystemClock),
            config: AppConfig::default(),
            config_path: None,
            config_path_source: None,
            autocal_path: None,
            gui_pipe_name: crate::commands::gui::DEFAULT_GUI_IPC_PIPE.to_string(),
            json: false,
            verbose: false,
            color: false,
            live_host_diag: false,
            current_exe_override: None,
            update_min_pe_bytes: None,
            stdin: None,
            bios_password_env: Some(None),
            gui_launcher: None,
            out,
            err,
        }
    }

    #[cfg(test)]
    pub fn with_bios(mut self, bios: Option<Arc<dyn BiosClient>>) -> Self {
        self.bios = LazySlot::Resolved(bios);
        self.bios_live = false;
        self
    }

    #[cfg(test)]
    pub fn with_ec(mut self, ec: Option<Arc<dyn EcIo>>) -> Self {
        self.ec = LazySlot::Resolved(ec);
        self.ec_live = false;
        self
    }

    #[cfg(test)]
    pub fn with_init_errors(
        mut self,
        bios_err: Option<impl Into<String>>,
        ec_err: Option<impl Into<String>>,
    ) -> Self {
        self.bios_init_error = bios_err.map(Into::into);
        self.ec_init_error = ec_err.map(Into::into);
        self
    }

    #[cfg(test)]
    pub fn with_cancel_flag(mut self, flag: Arc<AtomicBool>) -> Self {
        self.cancel_flag = Some(flag);
        self
    }

    #[cfg(test)]
    pub fn with_mux_ops(mut self, ops: Arc<dyn MuxOps>) -> Self {
        self.mux_ops = Some(ops);
        self
    }

    #[cfg(test)]
    pub fn with_wmi(mut self, wmi: Option<Arc<dyn WmiSysInfo>>) -> Self {
        self.wmi = LazySlot::Resolved(wmi);
        self
    }

    #[cfg(test)]
    pub fn with_battery_care(mut self, bc: Option<Arc<dyn BatteryCareClient>>) -> Self {
        self.battery_care = LazySlot::Resolved(bc);
        self
    }

    #[cfg(test)]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    #[cfg(test)]
    pub fn with_config(mut self, config: AppConfig) -> Self {
        self.config = config;
        self
    }

    #[cfg(test)]
    pub fn with_json(mut self, json: bool) -> Self {
        self.json = json;
        self
    }

    #[cfg(test)]
    pub fn with_config_path(mut self, path: Option<PathBuf>) -> Self {
        self.config_path = path;
        self
    }

    #[cfg(test)]
    pub fn with_config_path_source(mut self, source: Option<ConfigPathSource>) -> Self {
        self.config_path_source = source;
        self
    }

    #[cfg(test)]
    pub fn with_color(mut self, color: bool) -> Self {
        self.color = color;
        self
    }

    #[cfg(test)]
    pub fn with_display(mut self, display: Arc<dyn DisplayController>) -> Self {
        self.display = Some(display);
        self
    }

    #[cfg(test)]
    pub fn with_update_transport(mut self, transport: Arc<dyn UpdateTransport>) -> Self {
        self.update_transport = Some(transport);
        self
    }

    #[cfg(test)]
    pub fn with_current_exe_override(mut self, path: Option<PathBuf>) -> Self {
        self.current_exe_override = path;
        self
    }

    #[cfg(test)]
    pub fn with_update_min_pe_bytes(mut self, min_bytes: Option<usize>) -> Self {
        self.update_min_pe_bytes = min_bytes;
        self
    }

    #[cfg(test)]
    pub fn with_autocal_path(mut self, path: Option<PathBuf>) -> Self {
        self.autocal_path = path;
        self
    }

    #[cfg(test)]
    pub fn with_gui_pipe_name(mut self, pipe: impl Into<String>) -> Self {
        self.gui_pipe_name = pipe.into();
        self
    }

    #[cfg(test)]
    pub fn with_stdin(mut self, reader: Box<dyn BufRead>) -> Self {
        self.stdin = Some(reader);
        self
    }

    #[cfg(test)]
    pub fn with_bios_password_env(mut self, val: Option<impl Into<String>>) -> Self {
        self.bios_password_env = Some(val.map(Into::into));
        self
    }

    #[cfg(test)]
    pub fn with_gui_launcher<F>(mut self, f: F) -> Self
    where
        F: FnMut(bool) -> CliResult<PathBuf> + 'static,
    {
        self.gui_launcher = Some(Box::new(f));
        self
    }

    /// Reads a single password line from injected stdin (in tests) or process stdin,
    /// stripping trailing `\r`/`\n` without echoing.
    pub fn read_stdin_line(&mut self) -> CliResult<String> {
        let mut line = String::new();
        if let Some(ref mut reader) = self.stdin {
            reader.read_line(&mut line)?;
        } else {
            let stdin = std::io::stdin();
            stdin.lock().read_line(&mut line)?;
        }
        Ok(line.trim_end_matches(['\r', '\n']).to_string())
    }

    /// Resolves the `OMENMON_BIOS_PASSWORD` environment variable fallback (injectable in tests).
    pub fn bios_password_from_env(&self) -> Option<String> {
        match &self.bios_password_env {
            Some(injected) => injected.clone().filter(|s| !s.is_empty()),
            None => std::env::var("OMENMON_BIOS_PASSWORD")
                .ok()
                .filter(|s| !s.is_empty()),
        }
    }

    pub fn wmi(&mut self) -> Option<Arc<dyn WmiSysInfo>> {
        self.wmi.get()
    }

    pub fn bios(&mut self) -> Option<Arc<dyn BiosClient>> {
        if self.bios_live {
            self.bios_live = false;
            let board_id = self
                .wmi()
                .and_then(|w| w.get_baseboard().ok())
                .map(|b| b.product)
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "?".to_string());
            let connected = match BiosSession::connect_with_board_id(&board_id) {
                Ok(b) => {
                    self.bios_init_error = None;
                    Some(Arc::new(b) as Arc<dyn BiosClient>)
                }
                Err(e) => {
                    self.bios_init_error = Some(e.to_string());
                    None
                }
            };
            self.bios = LazySlot::Resolved(connected);
        }
        self.bios.get()
    }

    pub fn ec(&mut self) -> Option<Arc<dyn EcIo>> {
        if self.ec_live {
            self.ec_live = false;
            let timing = EcTimingConfig::from_app_config(&self.config);
            let connected = match EmbeddedController::open_with_timing(timing) {
                Ok(e) => {
                    self.ec_init_error = None;
                    Some(Arc::new(e) as Arc<dyn EcIo>)
                }
                Err(e) => {
                    self.ec_init_error = Some(e.to_string());
                    None
                }
            };
            self.ec = LazySlot::Resolved(connected);
        }
        self.ec.get()
    }

    pub fn bios_init_error(&self) -> Option<&str> {
        self.bios_init_error.as_deref()
    }

    pub fn ec_init_error(&self) -> Option<&str> {
        self.ec_init_error.as_deref()
    }

    /// Returns a cancellation flag and optional RAII Win32 Ctrl+C handler guard.
    /// When `self.cancel_flag` is injected (in unit tests), returns it directly without
    /// registering a process-wide console handler.
    pub fn install_cancel_handler(&self) -> (Arc<AtomicBool>, Option<CtrlCGuard>) {
        if let Some(ref flag) = self.cancel_flag {
            (Arc::clone(flag), None)
        } else {
            let flag = Arc::new(AtomicBool::new(false));
            let guard = CtrlCGuard::install(Arc::clone(&flag));
            (flag, Some(guard))
        }
    }

    pub fn battery_care(&mut self) -> Option<Arc<dyn BatteryCareClient>> {
        self.battery_care.get()
    }

    pub fn display(&mut self) -> Arc<dyn DisplayController> {
        if let Some(ref d) = self.display {
            return Arc::clone(d);
        }
        let arc: Arc<dyn DisplayController> = Arc::new(Win32DisplayController::new());
        self.display = Some(Arc::clone(&arc));
        arc
    }

    pub fn update_transport(&mut self) -> Arc<dyn UpdateTransport> {
        if let Some(ref t) = self.update_transport {
            return Arc::clone(t);
        }
        let arc: Arc<dyn UpdateTransport> = Arc::new(WinHttpUpdateTransport::new());
        self.update_transport = Some(Arc::clone(&arc));
        arc
    }

    pub fn tasks(&mut self) -> CliResult<Arc<dyn TaskSchedulerBackend>> {
        if let Some(ref backend) = self.tasks {
            return Ok(Arc::clone(backend));
        }
        if self.tasks_live {
            self.tasks_live = false;
            let sched = Win32TaskScheduler::new().map_err(CliError::from)?;
            let arc: Arc<dyn TaskSchedulerBackend> = Arc::new(sched);
            self.tasks = Some(Arc::clone(&arc));
            return Ok(arc);
        }
        Err(CliError::Task("Task scheduler backend unavailable".into()))
    }

    /// Builds a `Platform` wired exclusively to this context's HAL handles, config, and AutoCal path.
    pub fn build_platform(&mut self) -> Platform {
        let wmi = self.wmi();
        let product_id = wmi
            .as_ref()
            .and_then(|w| w.get_baseboard().ok())
            .map(|b| b.product)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "?".to_string());
        let bios = self.bios();
        let ec = self.ec();
        let product_id = if product_id == "?" {
            bios.as_ref()
                .map(|b| b.board_id().trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or(product_id)
        } else {
            product_id
        };
        Platform::from_config_and_interfaces(
            product_id,
            &self.config,
            bios,
            ec,
            self.autocal_path.as_deref(),
        )
    }

    pub fn save_config(&self) -> CliResult<()> {
        if let Some(ref path) = self.config_path {
            self.config.save_to_path(path)?;
        } else {
            self.config.save()?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub mod mocks {
    use super::*;
    use omenmon_core::error::{BiosResult, EcResult, Result as CoreResult};
    use omenmon_core::hw::battery_care::{
        BATTERY_CARE_SETTING_NAME, BatteryCareLimit, BiosBatterySetting,
    };
    use omenmon_core::hw::bios_types::*;
    use omenmon_core::hw::ec_trace::EcTraceEntry;
    use omenmon_core::hw::traits::{TaskKind, TaskStatus};
    use omenmon_core::hw::wmi_info::{BaseboardInfo, SystemMetaInfo};
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    #[derive(Clone, Default)]
    pub struct SharedBuffer(pub Arc<Mutex<Vec<u8>>>);

    impl SharedBuffer {
        pub fn new() -> Self {
            Self(Arc::new(Mutex::new(Vec::new())))
        }

        pub fn as_string(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    impl Write for SharedBuffer {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    pub struct InstantClock {
        now: Mutex<Instant>,
    }

    impl InstantClock {
        pub fn new() -> Arc<Self> {
            Arc::new(Self {
                now: Mutex::new(Instant::now()),
            })
        }
    }

    impl Clock for InstantClock {
        fn now(&self) -> Instant {
            *self.now.lock().unwrap()
        }

        fn sleep(&self, dur: Duration) {
            let mut guard = self.now.lock().unwrap();
            *guard += dur;
        }
    }

    pub struct MockEc {
        pub regs: Mutex<[u8; 256]>,
        pub writes: Mutex<Vec<(u8, u8)>>,
    }

    impl MockEc {
        pub fn new(regs: [u8; 256]) -> Arc<Self> {
            Arc::new(Self {
                regs: Mutex::new(regs),
                writes: Mutex::new(Vec::new()),
            })
        }
    }

    impl EcIo for MockEc {
        fn read_byte(&self, reg: u8) -> EcResult<u8> {
            Ok(self.regs.lock().unwrap()[reg as usize])
        }

        fn read_word(&self, reg: u8) -> EcResult<u16> {
            let g = self.regs.lock().unwrap();
            let lo = g[reg as usize] as u16;
            let hi = g[reg.wrapping_add(1) as usize] as u16;
            Ok(lo | (hi << 8))
        }

        fn write_byte(&self, reg: u8, val: u8) -> EcResult<()> {
            self.regs.lock().unwrap()[reg as usize] = val;
            self.writes.lock().unwrap().push((reg, val));
            Ok(())
        }

        fn write_word(&self, reg: u8, val: u16) -> EcResult<()> {
            self.write_byte(reg, (val & 0xFF) as u8)?;
            self.write_byte(reg.wrapping_add(1), ((val >> 8) & 0xFF) as u8)
        }

        fn dump(&self) -> EcResult<[u8; 256]> {
            Ok(*self.regs.lock().unwrap())
        }

        fn trace_snapshot(&self) -> Vec<EcTraceEntry> {
            Vec::new()
        }

        fn is_in_resume_grace(&self) -> bool {
            false
        }

        fn notify_resume(&self, _secs: u64) {}

        fn lock_timeout_count(&self) -> u64 {
            0
        }
    }

    pub struct MockBios {
        pub board_id: String,
        pub last_warning: Mutex<Option<String>>,
        pub temp: Mutex<u8>,
        pub fan_levels: Mutex<(u8, u8)>,
        pub fan_mode: Mutex<FanMode>,
        pub max_fan: Mutex<bool>,
        pub gpu_mode: Mutex<GpuMode>,
        pub gpu_power: Mutex<GpuPowerData>,
        pub last_gpu_power_interval: Mutex<Option<Duration>>,
        pub backlight: Mutex<Backlight>,
        pub color_table: Mutex<ColorTable>,
        pub anim_table: Mutex<AnimTable>,
        pub fan_table: Mutex<FanTable>,
        pub cpu_power_calls: Mutex<Vec<CpuPowerData>>,
        pub xmp: Mutex<bool>,
        pub idle: Mutex<bool>,
        pub legacy_batcare: Mutex<u8>,
    }

    impl MockBios {
        pub fn new(board_id: &str) -> Arc<Self> {
            Arc::new(Self {
                board_id: board_id.to_string(),
                last_warning: Mutex::new(None),
                temp: Mutex::new(52),
                fan_levels: Mutex::new((35, 40)),
                fan_mode: Mutex::new(FanMode::Default),
                max_fan: Mutex::new(false),
                gpu_mode: Mutex::new(GpuMode::Hybrid),
                gpu_power: Mutex::new(GpuPowerData::from_level(GpuPowerLevel::Medium)),
                last_gpu_power_interval: Mutex::new(None),
                backlight: Mutex::new(Backlight::On),
                color_table: Mutex::new(ColorTable::default()),
                anim_table: Mutex::new(AnimTable::default()),
                fan_table: Mutex::new(FanTable {
                    fan_count: 2,
                    level_count: 2,
                    levels: vec![
                        FanLevel {
                            fan1_level: 20,
                            fan2_level: 20,
                            temperature: 40,
                        },
                        FanLevel {
                            fan1_level: 45,
                            fan2_level: 45,
                            temperature: 75,
                        },
                    ],
                }),
                cpu_power_calls: Mutex::new(Vec::new()),
                xmp: Mutex::new(false),
                idle: Mutex::new(false),
                legacy_batcare: Mutex::new(0),
            })
        }
    }

    impl BiosClient for MockBios {
        fn board_id(&self) -> &str {
            &self.board_id
        }

        fn last_warning(&self) -> Option<String> {
            self.last_warning.lock().unwrap().clone()
        }

        fn send_raw(
            &self,
            _cmd: u32,
            cmd_type: u32,
            input: &[u8],
            out_size: usize,
        ) -> BiosResult<Vec<u8>> {
            if cmd_type == 0x24 {
                if out_size == 0 && !input.is_empty() {
                    *self.legacy_batcare.lock().unwrap() = input[0];
                    return Ok(Vec::new());
                }
                return Ok(vec![*self.legacy_batcare.lock().unwrap(), 0, 0, 0]);
            }
            Ok(vec![0u8; out_size])
        }

        fn get_temperature(&self) -> BiosResult<u8> {
            Ok(*self.temp.lock().unwrap())
        }

        fn get_fan_count(&self) -> BiosResult<u8> {
            Ok(2)
        }

        fn get_fan_level(&self) -> BiosResult<(u8, u8)> {
            Ok(*self.fan_levels.lock().unwrap())
        }

        fn set_fan_level(&self, fan1: u8, fan2: u8) -> BiosResult<()> {
            *self.fan_levels.lock().unwrap() = (fan1, fan2);
            Ok(())
        }

        fn set_fan_mode(&self, mode: FanMode) -> BiosResult<()> {
            *self.fan_mode.lock().unwrap() = mode;
            Ok(())
        }

        fn get_max_fan(&self) -> BiosResult<bool> {
            Ok(*self.max_fan.lock().unwrap())
        }

        fn set_max_fan(&self, enable: bool) -> BiosResult<()> {
            *self.max_fan.lock().unwrap() = enable;
            Ok(())
        }

        fn get_fan_table(&self) -> BiosResult<FanTable> {
            Ok(self.fan_table.lock().unwrap().clone())
        }

        fn set_fan_table(&self, table: &FanTable) -> BiosResult<()> {
            *self.fan_table.lock().unwrap() = table.clone();
            Ok(())
        }

        fn get_fan_type(&self) -> BiosResult<u8> {
            Ok(0x21) // Fan1=CPU(1), Fan2=GPU(2)
        }

        fn get_gpu_power(&self) -> BiosResult<GpuPowerData> {
            Ok(*self.gpu_power.lock().unwrap())
        }

        fn set_gpu_power(&self, power: &GpuPowerData) -> BiosResult<()> {
            *self.gpu_power.lock().unwrap() = *power;
            Ok(())
        }

        fn set_gpu_power_with_interval(
            &self,
            power: &GpuPowerData,
            interval: Duration,
        ) -> BiosResult<()> {
            *self.last_gpu_power_interval.lock().unwrap() = Some(interval);
            self.set_gpu_power(power)
        }

        fn get_gpu_mode(&self) -> BiosResult<GpuMode> {
            Ok(*self.gpu_mode.lock().unwrap())
        }

        fn set_gpu_mode(&self, mode: GpuMode) -> BiosResult<()> {
            *self.gpu_mode.lock().unwrap() = mode;
            Ok(())
        }

        fn get_system_data(&self) -> BiosResult<SystemData> {
            Ok(SystemData {
                status_flags: 0x0001,
                unknown2: 0,
                thermal_policy: 1,
                support_flags: 0x07,
                default_cpu_power_limit4: 115,
                bios_oc: 1,
                gpu_mode_switch: 0x04,
                default_cpu_power_limit_with_gpu: 45,
            })
        }

        fn get_adapter(&self) -> BiosResult<AdapterStatus> {
            Ok(AdapterStatus::MeetsRequirement)
        }

        fn get_born_date(&self) -> BiosResult<String> {
            Ok("20250115".into())
        }

        fn get_kbd_type(&self) -> BiosResult<KbdType> {
            Ok(KbdType::WithNumPad)
        }

        fn has_backlight(&self) -> BiosResult<bool> {
            Ok(true)
        }

        fn get_backlight(&self) -> BiosResult<Backlight> {
            Ok(*self.backlight.lock().unwrap())
        }

        fn set_backlight(&self, val: Backlight) -> BiosResult<()> {
            *self.backlight.lock().unwrap() = val;
            Ok(())
        }

        fn has_kbd_color_support(&self) -> BiosResult<bool> {
            Ok(true)
        }

        fn get_color_table(&self) -> BiosResult<ColorTable> {
            Ok(self.color_table.lock().unwrap().clone())
        }

        fn set_color_table(&self, table: &ColorTable) -> BiosResult<()> {
            *self.color_table.lock().unwrap() = table.clone();
            Ok(())
        }

        fn get_anim_table(&self) -> BiosResult<AnimTable> {
            Ok(self.anim_table.lock().unwrap().clone())
        }

        fn set_anim_table(&self, table: &AnimTable) -> BiosResult<()> {
            *self.anim_table.lock().unwrap() = table.clone();
            Ok(())
        }

        fn set_cpu_power(&self, power: &CpuPowerData) -> BiosResult<()> {
            self.cpu_power_calls.lock().unwrap().push(*power);
            Ok(())
        }

        fn has_overclock(&self) -> BiosResult<u8> {
            Ok(1)
        }

        fn has_memory_overclock(&self) -> BiosResult<u8> {
            Ok(1)
        }

        fn set_memory_xmp(&self, enable: bool) -> BiosResult<()> {
            *self.xmp.lock().unwrap() = enable;
            Ok(())
        }

        fn has_undervolt_bios(&self) -> BiosResult<u8> {
            Ok(0)
        }

        fn get_throttling(&self) -> BiosResult<Throttling> {
            Ok(Throttling::Default)
        }

        fn set_idle(&self, on: bool) -> BiosResult<()> {
            *self.idle.lock().unwrap() = on;
            Ok(())
        }
    }

    pub struct MockWmi {
        pub baseboard: BaseboardInfo,
        pub sys_info: SystemMetaInfo,
    }

    impl MockWmi {
        pub fn new(product: &str, serial: &str) -> Arc<Self> {
            Arc::new(Self {
                baseboard: BaseboardInfo {
                    manufacturer: "HP".into(),
                    product: product.into(),
                    serial_number: serial.into(),
                    version: "51.23".into(),
                },
                sys_info: SystemMetaInfo {
                    bios_version: "F.24".into(),
                    bios_manufacturer: "AMI".into(),
                    bios_release_date: "20250101".into(),
                    os_caption: "Windows 11 Pro".into(),
                    os_version: "10.0.26100".into(),
                    os_build: "26100".into(),
                    os_architecture: "64-bit".into(),
                    system_manufacturer: "HP".into(),
                    system_model: "OMEN Gaming Laptop 16".into(),
                    system_sku: "8BCD-TEST".into(),
                },
            })
        }
    }

    impl WmiSysInfo for MockWmi {
        fn get_baseboard(&self) -> CoreResult<BaseboardInfo> {
            Ok(self.baseboard.clone())
        }

        fn get_system_info(&self) -> CoreResult<SystemMetaInfo> {
            Ok(self.sys_info.clone())
        }
    }

    pub struct MockTaskBackend {
        pub states: Mutex<HashMap<TaskKind, (bool, bool)>>,
    }

    impl MockTaskBackend {
        pub fn new() -> Arc<Self> {
            Arc::new(Self {
                states: Mutex::new(HashMap::new()),
            })
        }
    }

    impl TaskSchedulerBackend for MockTaskBackend {
        fn query_status(&self, kind: TaskKind) -> CoreResult<TaskStatus> {
            let (exists, enabled) = self
                .states
                .lock()
                .unwrap()
                .get(&kind)
                .copied()
                .unwrap_or((false, false));
            Ok(TaskStatus {
                kind,
                exists,
                enabled,
            })
        }

        fn set_enabled(&self, kind: TaskKind, enabled: bool) -> CoreResult<()> {
            self.states.lock().unwrap().insert(kind, (enabled, enabled));
            Ok(())
        }
    }

    pub struct MockBatteryCare {
        pub limit: Mutex<Option<BatteryCareLimit>>,
        pub last_password: Mutex<Option<String>>,
    }

    impl MockBatteryCare {
        pub fn new(limit: Option<BatteryCareLimit>) -> Arc<Self> {
            Arc::new(Self {
                limit: Mutex::new(limit),
                last_password: Mutex::new(None),
            })
        }
    }

    impl BatteryCareClient for MockBatteryCare {
        fn list_battery_settings(&self) -> CoreResult<Vec<BiosBatterySetting>> {
            let cur = self
                .limit
                .lock()
                .unwrap()
                .map(|l| format!("*{}", l.as_bios_value()))
                .unwrap_or_else(|| "100%".into());
            Ok(vec![
                BiosBatterySetting::new(BATTERY_CARE_SETTING_NAME, cur),
                BiosBatterySetting::new("Adaptive Battery Optimizer", "*Enabled,Disabled"),
            ])
        }

        fn get_battery_care_limit(&self) -> CoreResult<Option<BatteryCareLimit>> {
            Ok(*self.limit.lock().unwrap())
        }

        fn set_battery_care_limit(
            &self,
            limit: BatteryCareLimit,
            bios_password: Option<&str>,
        ) -> CoreResult<()> {
            *self.limit.lock().unwrap() = Some(limit);
            *self.last_password.lock().unwrap() = bios_password.map(ToOwned::to_owned);
            Ok(())
        }

        fn set_bios_setting(
            &self,
            _setting_name: &str,
            value: &str,
            bios_password: Option<&str>,
        ) -> CoreResult<()> {
            *self.limit.lock().unwrap() = BatteryCareLimit::parse_str(value);
            *self.last_password.lock().unwrap() = bios_password.map(ToOwned::to_owned);
            Ok(())
        }
    }

    pub struct MockDisplayController {
        pub available: Vec<u32>,
        pub current: Mutex<u32>,
        pub off_calls: Mutex<Vec<bool>>,
        pub reload_color_calls: std::sync::atomic::AtomicUsize,
    }

    impl MockDisplayController {
        pub fn new(available: Vec<u32>, current: u32) -> Self {
            Self {
                available,
                current: Mutex::new(current),
                off_calls: Mutex::new(Vec::new()),
                reload_color_calls: std::sync::atomic::AtomicUsize::new(0),
            }
        }
    }

    impl DisplayController for MockDisplayController {
        fn available_refresh_rates(&self) -> CoreResult<Vec<u32>> {
            Ok(self.available.clone())
        }

        fn current_refresh_rate(&self) -> CoreResult<u32> {
            Ok(*self.current.lock().unwrap())
        }

        fn set_refresh_rate(&self, hz: u32) -> CoreResult<()> {
            *self.current.lock().unwrap() = hz;
            Ok(())
        }

        fn set_display_off(&self, keep_awake: bool) -> CoreResult<()> {
            self.off_calls.lock().unwrap().push(keep_awake);
            Ok(())
        }

        fn reload_color_settings(&self) -> CoreResult<()> {
            self.reload_color_calls
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }
}
