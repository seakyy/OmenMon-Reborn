use crate::state::{
    fan_level_to_percent, fan_mode_display_name, parse_color_preset, parse_ui_fan_mode,
    scale_fan_percent_to_level, AutoCalProgress, GuardStatus, MonitorSnapshot, PowerEvent,
    SensorReading, SettingsUpdate, TaskStatuses,
};
use omenmon_core::config::{AppConfig, FanProgramConfig, SensorSource};
use omenmon_core::diag::{DiagEnvOptions, DiagReport, ProbeOptions, ProbeReport};
use omenmon_core::guards::{
    AcTransition, ExecutionStateBackend, PowerPolicy, ThermalPanicAction,
    Win32ExecutionStateBackend, DEFAULT_RESUME_GRACE,
};
use omenmon_core::hw::autocal::AutoCalStore;
use omenmon_core::hw::battery_care::{BatteryCareClient, BatteryCareLimit, WmiBatteryCareClient};
use omenmon_core::hw::bios_types::{Backlight, ColorTable, GpuMode, GpuPowerLevel, RgbColor};
use omenmon_core::hw::ec_diff_scanner::{
    persist_to_autocal, EcDiffScanner, PersistOutcome, SweepConfig,
};
use omenmon_core::hw::fan_curve::{resolve_writable_ceiling, LEVEL_MAX_DEFAULT};
use omenmon_core::hw::fan_program::FanProgramRunner;
use omenmon_core::hw::platform::Platform;
use omenmon_core::hw::traits::{
    Clock, PowerStatusSource, SystemClock, TaskKind, TaskSchedulerBackend, Win32PowerStatusSource,
    WmiSysInfo,
};
use omenmon_core::hw::wmi_info::WmiInfo;
use omenmon_core::ipc::pipe::FanDataPipeServer;
use omenmon_core::os::display::{is_process_elevated, DisplayController, Win32DisplayController};
use omenmon_core::os::task_scheduler::Win32TaskScheduler;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use tracing::{debug, info, warn};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

const CF_UNICODETEXT: u32 = 13;

/// Commands accepted by the dedicated MTA `HardwareActor` over an `mpsc` channel.
#[derive(Debug, Clone)]
pub enum ActorCommand {
    SetFanMode(String),
    SetFanMax(bool),
    ToggleFanMax,
    SetFanOff(bool),
    ToggleFanOff,
    /// Manual fan slider percentage (`0..=100%`), scaled safely to `0..=resolve_writable_ceiling`.
    SetManualFanPercent(u8),
    /// Direct hardware fan levels (clamped to `0..=resolve_writable_ceiling`).
    SetManualFanLevels {
        cpu: u8,
        gpu: u8,
    },
    RunFanProgram(String),
    StopFanProgram,
    SaveFanProgram(FanProgramConfig),
    DeleteFanProgram(String),
    ImportFanProfilePath(PathBuf),
    ImportFanProfileXml(String),
    ExportFanProfile {
        name: String,
        path: PathBuf,
    },

    /// Updates a single HP RGB zone (`0=Right, 1=Mid, 2=Left, 3=WASD`), preserving the other 3 zones.
    SetZoneColor {
        zone: usize,
        color: RgbColor,
    },
    SetAllZoneColors([RgbColor; 4]),
    SetBacklight(bool),
    ToggleBacklight,
    ApplyColorPreset(String),
    SetKeyboardBrightness(u8),
    SetKeyboardAnimation {
        mode: u8,
        speed: u8,
    },

    SetGpuMode(String),
    SetGpuPower(String),
    SetCpuPowerLimits {
        pl1: u8,
        pl4: u8,
    },
    SetMemoryXmp(bool),
    SetIdle(bool),
    SetDisplayRefreshRateHigh,
    SetDisplayRefreshRateLow,
    ToggleDisplayRefreshRate,
    SetDisplayOff,
    SetBatteryCare {
        limit: BatteryCareLimit,
        password: Option<String>,
    },

    UpdateSettings(SettingsUpdate),
    SetSensorUse {
        name: String,
        enabled: bool,
    },
    SetTaskScheduler {
        kind: TaskKind,
        enabled: bool,
    },

    RefreshEcDump,
    EcReadByte(u8),
    EcWriteByte {
        reg: u8,
        val: u8,
    },

    StartAutoCal,
    CancelAutoCal,

    PowerEvent(PowerEvent),

    GenerateDiagReport {
        include_serial: bool,
        include_ec_diff: bool,
        copy_to_clipboard: bool,
        save_path: Option<PathBuf>,
    },
    GenerateProbeReport {
        include_serial: bool,
        copy_to_clipboard: bool,
        save_path: Option<PathBuf>,
    },

    ForcePoll,
    Shutdown,
}

/// Injectable dependencies for deterministic headless testing of `HardwareActor`.
pub struct ActorDeps {
    pub platform: Platform,
    pub config: AppConfig,
    pub config_path: Option<PathBuf>,
    pub autocal_path: Option<PathBuf>,
    pub battery_care: Option<Arc<dyn BatteryCareClient>>,
    pub display: Arc<dyn DisplayController>,
    pub task_scheduler: Option<Arc<dyn TaskSchedulerBackend>>,
    pub wmi: Option<Arc<dyn WmiSysInfo>>,
    pub power_source: Arc<dyn PowerStatusSource>,
    pub exec_state: Arc<dyn ExecutionStateBackend>,
    pub clock: Arc<dyn Clock>,
    pub fan_data_pipe_name: Option<String>,
    pub poll_interval: Duration,
    pub autocal_sweep_config: Option<SweepConfig>,
}

impl ActorDeps {
    /// Constructs a live production dependency bundle (must be called on the MTA worker thread).
    fn connect_live() -> Self {
        let config = AppConfig::load_or_default();
        let config_path = AppConfig::default_xml_path();
        let autocal_path = AutoCalStore::default_sidecar_path();

        let platform = match Platform::new() {
            Ok(p) => p,
            Err(e) => {
                warn!("Platform::new() returned non-fatal error: {}", e);
                Platform::from_config_and_interfaces("?", &config, None, None, autocal_path.as_deref())
            }
        };

        let battery_care: Option<Arc<dyn BatteryCareClient>> = WmiBatteryCareClient::connect()
            .ok()
            .map(|c| Arc::new(c) as Arc<dyn BatteryCareClient>);
        let display: Arc<dyn DisplayController> = Arc::new(Win32DisplayController::new());
        let task_scheduler: Option<Arc<dyn TaskSchedulerBackend>> = Win32TaskScheduler::new()
            .ok()
            .map(|s| Arc::new(s) as Arc<dyn TaskSchedulerBackend>);
        let wmi: Option<Arc<dyn WmiSysInfo>> = WmiInfo::connect()
            .ok()
            .map(|w| Arc::new(w) as Arc<dyn WmiSysInfo>);

        let poll_secs = config.update_monitor_interval.clamp(1, 30) as u64;
        Self {
            platform,
            config,
            config_path,
            autocal_path,
            battery_care,
            display,
            task_scheduler,
            wmi,
            power_source: Arc::new(Win32PowerStatusSource),
            exec_state: Arc::new(Win32ExecutionStateBackend),
            clock: Arc::new(SystemClock),
            fan_data_pipe_name: None,
            poll_interval: Duration::from_secs(poll_secs),
            autocal_sweep_config: None,
        }
    }
}

/// Callback invoked whenever `HardwareActor` produces a fresh immutable `MonitorSnapshot`.
pub type SnapshotCallback = Arc<dyn Fn(MonitorSnapshot) + Send + Sync>;

/// Dedicated Multi-Threaded Apartment (MTA) hardware actor owning all WMI/EC/BIOS/Pipe I/O.
///
/// The Slint STA UI thread communicates exclusively through non-blocking `send(ActorCommand)`
/// calls and receives immutable `MonitorSnapshot` updates via the registered callback.
pub struct HardwareActor {
    tx: Sender<ActorCommand>,
    latest: Arc<Mutex<MonitorSnapshot>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl HardwareActor {
    /// Spawns the production `HardwareActor` on a dedicated MTA thread.
    pub fn spawn<F>(on_snapshot: F) -> Self
    where
        F: Fn(MonitorSnapshot) + Send + Sync + 'static,
    {
        let (tx, rx) = mpsc::channel();
        let latest = Arc::new(Mutex::new(MonitorSnapshot::default()));
        let latest_worker = Arc::clone(&latest);
        let cb: SnapshotCallback = Arc::new(on_snapshot);

        let worker = thread::Builder::new()
            .name("omenmon-hw-actor".into())
            .spawn(move || {
                let com_init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                let deps = ActorDeps::connect_live();
                run_actor_loop(deps, rx, latest_worker, cb);
                if com_init.is_ok() {
                    unsafe {
                        CoUninitialize();
                    }
                }
            })
            .expect("Failed to spawn HardwareActor worker thread");

        Self {
            tx,
            latest,
            worker: Mutex::new(Some(worker)),
        }
    }

    /// Spawns `HardwareActor` with explicitly injected mockable dependencies for headless tests.
    pub fn spawn_with_deps<F>(deps: ActorDeps, on_snapshot: F) -> Self
    where
        F: Fn(MonitorSnapshot) + Send + Sync + 'static,
    {
        let (tx, rx) = mpsc::channel();
        let latest = Arc::new(Mutex::new(MonitorSnapshot::default()));
        let latest_worker = Arc::clone(&latest);
        let cb: SnapshotCallback = Arc::new(on_snapshot);

        let worker = thread::Builder::new()
            .name("omenmon-hw-actor-test".into())
            .spawn(move || {
                let com_init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                run_actor_loop(deps, rx, latest_worker, cb);
                if com_init.is_ok() {
                    unsafe {
                        CoUninitialize();
                    }
                }
            })
            .expect("Failed to spawn test HardwareActor worker thread");

        Self {
            tx,
            latest,
            worker: Mutex::new(Some(worker)),
        }
    }

    /// Returns a cloneable command sender for tray, IPC, power-event, and Slint UI handlers.
    pub fn sender(&self) -> Sender<ActorCommand> {
        self.tx.clone()
    }

    /// Enqueues an `ActorCommand` onto the MTA worker thread without blocking the UI thread.
    pub fn send(&self, cmd: ActorCommand) -> bool {
        self.tx.send(cmd).is_ok()
    }

    /// Returns the most recently published `MonitorSnapshot`.
    pub fn latest_snapshot(&self) -> MonitorSnapshot {
        self.latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Requests a graceful shutdown and joins the MTA worker thread.
    pub fn shutdown(&self) {
        let _ = self.tx.send(ActorCommand::Shutdown);
        if let Some(handle) = self
            .worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for HardwareActor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct ActorRuntime {
    platform: Platform,
    config: AppConfig,
    config_path: Option<PathBuf>,
    autocal_path: Option<PathBuf>,
    fan_runner: FanProgramRunner,
    policy: PowerPolicy,
    fan_pipe: FanDataPipeServer,
    battery_care: Option<Arc<dyn BatteryCareClient>>,
    display: Arc<dyn DisplayController>,
    task_scheduler: Option<Arc<dyn TaskSchedulerBackend>>,
    wmi: Option<Arc<dyn WmiSysInfo>>,
    power_source: Arc<dyn PowerStatusSource>,
    clock: Arc<dyn Clock>,
    autocal_sweep_config: Option<SweepConfig>,

    product_name: String,
    is_admin: bool,
    color_table: ColorTable,
    color_table_loaded: bool,
    backlight_enabled: bool,
    backlight_brightness: u8,
    kbd_anim_mode: u8,
    kbd_anim_speed: u8,
    fan_mode_label: String,
    is_fan_max: bool,
    is_fan_off: bool,
    manual_fan_percent: u8,
    gpu_mode: String,
    gpu_power: String,
    pl1_limit: u8,
    pl4_limit: u8,
    memory_xmp_enabled: bool,
    idle_enabled: bool,
    display_refresh_rate_hz: u32,
    available_refresh_rates: Vec<u32>,
    battery_care_limit: Option<BatteryCareLimit>,
    tasks: TaskStatuses,
    prev_ec_dump: Option<[u8; 256]>,
    ec_dump: [u8; 256],
    ec_diff: [bool; 256],
    ec_last_read: Option<(u8, u8)>,
    last_warning: Option<String>,
    status_message: String,
    diag_markdown: String,
    diag_title: String,

    autocal_state: Arc<Mutex<AutoCalProgress>>,
    autocal_cancel: Arc<AtomicBool>,
    autocal_pending_reload: Arc<AtomicBool>,
}

impl ActorRuntime {
    fn new(deps: ActorDeps) -> Self {
        let mut policy = PowerPolicy::with_backends(
            &deps.config,
            Arc::clone(&deps.power_source),
            Arc::clone(&deps.clock),
            Arc::clone(&deps.exec_state),
        );
        if let Some(ref bios) = deps.platform.bios {
            policy = policy.with_bios(Arc::clone(bios));
        }

        let fan_runner = FanProgramRunner::new(deps.config.clone(), Arc::clone(&deps.clock));

        let fan_pipe = match deps.fan_data_pipe_name {
            Some(ref custom) => FanDataPipeServer::with_pipe_name(custom.clone()),
            None => FanDataPipeServer::new(),
        };
        fan_pipe.set_enabled(deps.config.fan_data_pipe_server);
        if deps.config.fan_data_pipe_server
            && let Err(e) = fan_pipe.start_listening()
        {
            warn!("FanDataPipeServer failed to start: {}", e);
        }

        let product_name = deps
            .wmi
            .as_ref()
            .and_then(|w| w.get_system_info().ok())
            .map(|s| {
                let model = s.system_model.trim();
                if model.is_empty() {
                    "HP Omen / Victus".to_string()
                } else {
                    model.to_string()
                }
            })
            .unwrap_or_else(|| "HP Omen / Victus".to_string());

        // CRITICAL STATE FIX: elevation MUST use Win32 TokenElevation, NEVER ec.is_some()!
        let is_admin = is_process_elevated();

        let mut color_table = ColorTable::default();
        if let Some(default_spec) = deps.config.color_presets.get("DefaultApp")
            && let Some(zones) = parse_color_preset(default_spec)
        {
            color_table.zones = zones;
        }

        let mut color_table_loaded = false;
        let mut backlight_enabled = true;
        let mut gpu_mode = "Hybrid".to_string();
        let mut gpu_power = deps.config.gpu_power_default.clone();
        let mut is_fan_max = false;
        let mut pl4_limit = 115u8;

        if let Some(ref bios) = deps.platform.bios {
            if let Ok(table) = bios.get_color_table() {
                color_table = table;
                color_table_loaded = true;
            }
            if let Ok(bl) = bios.get_backlight() {
                backlight_enabled = bl.is_on();
            }
            if let Ok(gm) = bios.get_gpu_mode() {
                gpu_mode = format!("{:?}", gm);
            }
            if let Ok(gp) = bios.get_gpu_power() {
                gpu_power = if gp.custom_tgp > 0 && gp.ppab > 0 {
                    "Maximum".into()
                } else if gp.custom_tgp > 0 {
                    "Medium".into()
                } else {
                    "Minimum".into()
                };
            }
            if let Ok(mf) = bios.get_max_fan() {
                is_fan_max = mf;
            }
            if let Ok(sys) = bios.get_system_data()
                && sys.default_cpu_power_limit4 > 0
            {
                pl4_limit = sys.default_cpu_power_limit4;
            }
        }

        let fan_mode_label = deps
            .platform
            .get_fan_mode()
            .map(fan_mode_display_name)
            .unwrap_or_else(|_| "Default".into());

        let available_refresh_rates = deps
            .display
            .available_refresh_rates()
            .unwrap_or_else(|_| vec![60]);
        let display_refresh_rate_hz = deps
            .display
            .current_refresh_rate()
            .unwrap_or_else(|_| *available_refresh_rates.first().unwrap_or(&60));

        let battery_care_limit = deps
            .battery_care
            .as_ref()
            .and_then(|bc| bc.get_battery_care_limit().ok())
            .flatten();

        let tasks = query_all_task_statuses(deps.task_scheduler.as_deref());

        let initial_status = if deps.platform.ec.is_some() && deps.platform.bios.is_some() {
            "Hardware operating normally.".to_string()
        } else if deps.platform.bios.is_some() {
            "BIOS connected; EC direct I/O unavailable (install PawnIO and run as Administrator)."
                .to_string()
        } else {
            "Hardware interfaces limited (running in simulation/non-HP mode).".to_string()
        };

        let mut rt = Self {
            platform: deps.platform,
            config: deps.config,
            config_path: deps.config_path,
            autocal_path: deps.autocal_path,
            fan_runner,
            policy,
            fan_pipe,
            battery_care: deps.battery_care,
            display: deps.display,
            task_scheduler: deps.task_scheduler,
            wmi: deps.wmi,
            power_source: deps.power_source,
            clock: deps.clock,
            autocal_sweep_config: deps.autocal_sweep_config,

            product_name,
            is_admin,
            color_table,
            color_table_loaded,
            backlight_enabled,
            backlight_brightness: 100,
            kbd_anim_mode: 0,
            kbd_anim_speed: 50,
            fan_mode_label,
            is_fan_max,
            is_fan_off: false,
            manual_fan_percent: 0,
            gpu_mode,
            gpu_power,
            pl1_limit: 65,
            pl4_limit,
            memory_xmp_enabled: false,
            idle_enabled: false,
            display_refresh_rate_hz,
            available_refresh_rates,
            battery_care_limit,
            tasks,
            prev_ec_dump: None,
            ec_dump: [0u8; 256],
            ec_diff: [false; 256],
            ec_last_read: None,
            last_warning: None,
            status_message: initial_status,
            diag_markdown: String::new(),
            diag_title: String::new(),

            autocal_state: Arc::new(Mutex::new(AutoCalProgress::default())),
            autocal_cancel: Arc::new(AtomicBool::new(false)),
            autocal_pending_reload: Arc::new(AtomicBool::new(false)),
        };

        // Honor AutoConfig on startup when configured.
        if rt.config.auto_config {
            let ac_online = rt.policy.is_on_ac();
            if let Err(e) = rt.fan_runner.apply_power_profile(&rt.platform, ac_online) {
                rt.set_warning(format!("AutoConfig failed to apply fan program: {}", e));
            }
        }

        rt
    }

    fn writable_ceiling(&self) -> u8 {
        let configured_max = self.config.fan_level_max.min(LEVEL_MAX_DEFAULT as u16) as u8;
        resolve_writable_ceiling(&self.platform.preset, configured_max)
    }

    fn set_warning(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        warn!("HardwareActor warning: {}", msg);
        self.last_warning = Some(msg);
    }

    fn clear_warning(&mut self) {
        self.last_warning = None;
    }

    fn persist_config(&mut self) {
        let res = if let Some(ref path) = self.config_path {
            self.config.save_to_path(path)
        } else {
            self.config.save()
        };
        if let Err(e) = res {
            self.set_warning(format!("Failed to persist OmenMon.xml: {}", e));
        }
    }

    fn ensure_color_table_loaded(&mut self) {
        if !self.color_table_loaded
            && let Some(ref bios) = self.platform.bios
            && let Ok(table) = bios.get_color_table()
        {
            self.color_table = table;
            self.color_table_loaded = true;
        }
    }

    fn refresh_ec_dump(&mut self) {
        if let Some(ref ec) = self.platform.ec {
            match ec.dump() {
                Ok(dump) => {
                    let mut diff = [false; 256];
                    if let Some(prev) = self.prev_ec_dump {
                        for i in 0..256 {
                            diff[i] = prev[i] != dump[i];
                        }
                    }
                    self.prev_ec_dump = Some(dump);
                    self.ec_dump = dump;
                    self.ec_diff = diff;
                }
                Err(e) => {
                    debug!("EC dump skipped/failed: {}", e);
                }
            }
        }
    }

    fn reload_autocal_if_pending(&mut self) {
        if !self.autocal_pending_reload.swap(false, Ordering::SeqCst) {
            return;
        }
        let mut store = AutoCalStore::new();
        if let Some(ref path) = self.autocal_path {
            let _ = store.load_from_path(path, &self.platform.product_id, &self.config.models);
        }
        store.prime(&self.platform.product_id);
        self.platform.fan_rpm_sources = store.resolve_rpm_sources(&self.platform.preset);
        info!("Reloaded fan RPM sources after Auto-Calibration");
    }

    fn handle_command(&mut self, cmd: ActorCommand) -> bool {
        match cmd {
            ActorCommand::Shutdown => {
                self.autocal_cancel.store(true, Ordering::SeqCst);
                let _ = self.fan_runner.terminate(&self.platform);
                self.fan_pipe.stop();
                return false;
            }
            ActorCommand::ForcePoll => {
                // Handled by poll_and_snapshot immediately after handle_command.
            }
            ActorCommand::SetFanMode(mode_str) => {
                let Some(mode) = parse_ui_fan_mode(&mode_str) else {
                    self.set_warning(format!("Unknown fan mode '{}'", mode_str));
                    return true;
                };
                if self.fan_runner.is_enabled() {
                    let _ = self.fan_runner.terminate(&self.platform);
                }
                if self.is_fan_max {
                    let _ = self.platform.set_max_fan(false);
                    self.is_fan_max = false;
                }
                if self.is_fan_off {
                    let _ = self.platform.set_fan_off(false);
                    self.is_fan_off = false;
                }
                match self.platform.set_fan_mode(mode) {
                    Ok(()) => {
                        self.fan_mode_label = fan_mode_display_name(mode);
                        self.status_message = format!("Fan mode set to {}", self.fan_mode_label);
                        self.clear_warning();
                    }
                    Err(e) => self.set_warning(format!("SetFanMode failed: {}", e)),
                }
            }
            ActorCommand::SetFanMax(enable) => {
                self.apply_fan_max(enable);
            }
            ActorCommand::ToggleFanMax => {
                let next = !self.is_fan_max;
                self.apply_fan_max(next);
            }
            ActorCommand::SetFanOff(off) => {
                self.apply_fan_off(off);
            }
            ActorCommand::ToggleFanOff => {
                let next = !self.is_fan_off;
                self.apply_fan_off(next);
            }
            ActorCommand::SetManualFanPercent(pct) => {
                let pct = pct.min(100);
                let ceiling = self.writable_ceiling();
                let level = scale_fan_percent_to_level(pct, ceiling);
                self.apply_manual_levels(level, level, Some(pct));
            }
            ActorCommand::SetManualFanLevels { cpu, gpu } => {
                let ceiling = self.writable_ceiling();
                let c = cpu.min(ceiling);
                let g = gpu.min(ceiling);
                let pct = fan_level_to_percent(c.max(g), ceiling);
                self.apply_manual_levels(c, g, Some(pct));
            }
            ActorCommand::RunFanProgram(name) => {
                if self.is_fan_max {
                    let _ = self.platform.set_max_fan(false);
                    self.is_fan_max = false;
                }
                match self.fan_runner.run(&self.platform, &name, false) {
                    Ok(true) => {
                        self.status_message = format!("Active fan program: {}", name);
                        self.clear_warning();
                    }
                    Ok(false) => {
                        self.set_warning(format!("Fan program '{}' not found or empty", name));
                    }
                    Err(e) => self.set_warning(format!("RunFanProgram failed: {}", e)),
                }
            }
            ActorCommand::StopFanProgram => match self.fan_runner.terminate(&self.platform) {
                Ok(_) => {
                    self.status_message = "Fan program stopped; firmware control restored.".into();
                    self.clear_warning();
                }
                Err(e) => self.set_warning(format!("StopFanProgram failed: {}", e)),
            },
            ActorCommand::SaveFanProgram(mut prog) => {
                let name = prog.name.trim().to_string();
                if name.is_empty() {
                    self.set_warning("Fan program name cannot be empty");
                    return true;
                }
                let ceiling = self.writable_ceiling();
                for row in &mut prog.levels {
                    row.temperature = row.temperature.min(99);
                    row.cpu_level = row.cpu_level.min(ceiling);
                    row.gpu_level = row.gpu_level.min(ceiling);
                }
                prog.levels.sort_by_key(|r| r.temperature);
                prog.name = name.clone();
                self.config.fan_programs.insert(name.clone(), prog);
                *self.fan_runner.config_mut() = self.config.clone();
                self.persist_config();

                if self.fan_runner.is_enabled()
                    && self.fan_runner.name().eq_ignore_ascii_case(&name)
                {
                    let is_alt = self.fan_runner.is_alternate();
                    let _ = self.fan_runner.run(&self.platform, &name, is_alt);
                }
                self.status_message = format!("Saved fan program '{}'", name);
                self.clear_warning();
            }
            ActorCommand::DeleteFanProgram(name) => {
                if self.fan_runner.is_enabled()
                    && self.fan_runner.name().eq_ignore_ascii_case(&name)
                {
                    let _ = self.fan_runner.terminate(&self.platform);
                }
                let key = self
                    .config
                    .fan_programs
                    .keys()
                    .find(|k| k.eq_ignore_ascii_case(&name))
                    .cloned();
                if let Some(k) = key {
                    self.config.fan_programs.remove(&k);
                    *self.fan_runner.config_mut() = self.config.clone();
                    self.persist_config();
                    self.status_message = format!("Deleted fan program '{}'", k);
                }
            }
            ActorCommand::ImportFanProfilePath(path) => {
                match self.config.import_fan_program(&path) {
                    Ok(imported_name) => {
                        *self.fan_runner.config_mut() = self.config.clone();
                        self.persist_config();
                        self.status_message = format!("Imported fan profile '{}'", imported_name);
                        self.clear_warning();
                    }
                    Err(e) => self.set_warning(format!("Import fan profile failed: {}", e)),
                }
            }
            ActorCommand::ImportFanProfileXml(xml) => {
                match self.config.import_fan_program_from_str(&xml) {
                    Ok(imported_name) => {
                        *self.fan_runner.config_mut() = self.config.clone();
                        self.persist_config();
                        self.status_message = format!("Imported fan profile '{}'", imported_name);
                        self.clear_warning();
                    }
                    Err(e) => self.set_warning(format!("Import fan profile XML failed: {}", e)),
                }
            }
            ActorCommand::ExportFanProfile { name, path } => {
                match self.config.export_fan_program(&name, &path) {
                    Ok(()) => {
                        self.status_message =
                            format!("Exported '{}' to {}", name, path.display());
                        self.clear_warning();
                    }
                    Err(e) => self.set_warning(format!("Export fan profile failed: {}", e)),
                }
            }
            ActorCommand::SetZoneColor { zone, color } => {
                // CRITICAL STATE FIX: preserve untouched zones in cached ColorTable!
                self.ensure_color_table_loaded();
                let idx = zone.min(3);
                self.color_table.zone_count = 3;
                self.color_table.zones[idx] = color;
                if let Some(ref bios) = self.platform.bios {
                    if let Err(e) = bios.set_color_table(&self.color_table) {
                        self.set_warning(format!("SetColorTable failed: {}", e));
                    } else {
                        self.status_message =
                            format!("Updated RGB Zone {} to #{}", idx, color.to_hex());
                        self.clear_warning();
                    }
                }
            }
            ActorCommand::SetAllZoneColors(zones) => {
                self.color_table.zone_count = 3;
                self.color_table.zones = zones;
                self.color_table_loaded = true;
                if let Some(ref bios) = self.platform.bios {
                    if let Err(e) = bios.set_color_table(&self.color_table) {
                        self.set_warning(format!("SetColorTable failed: {}", e));
                    } else {
                        self.status_message = "Updated all 4 RGB keyboard zones.".into();
                        self.clear_warning();
                    }
                }
            }
            ActorCommand::SetBacklight(enable) => {
                self.backlight_enabled = enable;
                if let Some(ref bios) = self.platform.bios {
                    let val = if enable {
                        Backlight::On
                    } else {
                        Backlight::Off
                    };
                    if let Err(e) = bios.set_backlight(val) {
                        self.set_warning(format!("SetBacklight failed: {}", e));
                    } else {
                        self.status_message = format!(
                            "Keyboard backlight turned {}",
                            if enable { "ON" } else { "OFF" }
                        );
                        self.clear_warning();
                    }
                }
            }
            ActorCommand::ToggleBacklight => {
                // CRITICAL STATE FIX: read current backlight from BIOS before toggling!
                let current_on = self
                    .platform
                    .bios
                    .as_ref()
                    .and_then(|b| b.get_backlight().ok())
                    .map(Backlight::is_on)
                    .unwrap_or(self.backlight_enabled);
                let next_on = !current_on;
                self.backlight_enabled = next_on;
                if let Some(ref bios) = self.platform.bios {
                    let val = if next_on {
                        Backlight::On
                    } else {
                        Backlight::Off
                    };
                    if let Err(e) = bios.set_backlight(val) {
                        self.set_warning(format!("ToggleBacklight failed: {}", e));
                    } else {
                        self.status_message = format!(
                            "Keyboard backlight toggled {}",
                            if next_on { "ON" } else { "OFF" }
                        );
                        self.clear_warning();
                    }
                }
            }
            ActorCommand::ApplyColorPreset(preset_name) => {
                let spec = self
                    .config
                    .color_presets
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(&preset_name))
                    .map(|(_, v)| v.clone());
                match spec.as_deref().and_then(parse_color_preset) {
                    Some(zones) => {
                        self.color_table.zone_count = 3;
                        self.color_table.zones = zones;
                        self.color_table_loaded = true;
                        self.backlight_enabled = true;
                        if let Some(ref bios) = self.platform.bios {
                            let _ = bios.set_backlight(Backlight::On);
                            if let Err(e) = bios.set_color_table(&self.color_table) {
                                self.set_warning(format!("ApplyColorPreset failed: {}", e));
                                return true;
                            }
                        }
                        self.status_message = format!("Applied color preset '{}'", preset_name);
                        self.clear_warning();
                    }
                    None => {
                        self.set_warning(format!("Color preset '{}' not found or invalid", preset_name));
                    }
                }
            }
            ActorCommand::SetKeyboardBrightness(brightness) => {
                let clamped = brightness.min(100);
                self.backlight_brightness = clamped;
                if let Some(ref bios) = self.platform.bios {
                    let mut anim = bios.get_anim_table().unwrap_or_default();
                    if anim.raw.len() < 128 {
                        anim.raw.resize(128, 0);
                    }
                    anim.raw[0] = clamped;
                    let _ = bios.set_anim_table(&anim);
                }
                self.status_message = format!("Keyboard brightness set to {}%", clamped);
            }
            ActorCommand::SetKeyboardAnimation { mode, speed } => {
                self.kbd_anim_mode = mode;
                self.kbd_anim_speed = speed.min(100);
                if let Some(ref bios) = self.platform.bios {
                    let mut anim = bios.get_anim_table().unwrap_or_default();
                    if anim.raw.len() < 128 {
                        anim.raw.resize(128, 0);
                    }
                    anim.raw[0] = self.backlight_brightness;
                    anim.raw[1] = mode;
                    anim.raw[2] = self.kbd_anim_speed;
                    if let Err(e) = bios.set_anim_table(&anim) {
                        self.set_warning(format!("SetAnimTable failed: {}", e));
                    } else {
                        self.status_message =
                            format!("Keyboard animation mode={} speed={}%", mode, self.kbd_anim_speed);
                        self.clear_warning();
                    }
                }
            }
            ActorCommand::SetGpuMode(mode_str) => {
                let Some(mode) = GpuMode::parse_str(&mode_str) else {
                    self.set_warning(format!("Invalid GPU mode '{}'", mode_str));
                    return true;
                };
                if let Some(ref bios) = self.platform.bios {
                    match bios.set_gpu_mode(mode) {
                        Ok(()) => {
                            self.gpu_mode = format!("{:?}", mode);
                            self.status_message = format!(
                                "GPU mode set to {} (reboot required to apply MUX change).",
                                self.gpu_mode
                            );
                            self.clear_warning();
                        }
                        Err(e) => self.set_warning(format!("SetGpuMode failed: {}", e)),
                    }
                } else {
                    self.gpu_mode = format!("{:?}", mode);
                }
            }
            ActorCommand::SetGpuPower(level_str) => {
                let Some(level) = GpuPowerLevel::parse_str(&level_str) else {
                    self.set_warning(format!("Invalid GPU power level '{}'", level_str));
                    return true;
                };
                if let Some(ref bios) = self.platform.bios {
                    match bios.set_gpu_power_level(level) {
                        Ok(()) => {
                            self.gpu_power = format!("{:?}", level);
                            self.status_message = format!("GPU power set to {}", self.gpu_power);
                            self.clear_warning();
                        }
                        Err(e) => self.set_warning(format!("SetGpuPower failed: {}", e)),
                    }
                } else {
                    self.gpu_power = format!("{:?}", level);
                }
            }
            ActorCommand::SetCpuPowerLimits { pl1, pl4 } => {
                self.pl1_limit = pl1;
                self.pl4_limit = pl4;
                if let Some(ref bios) = self.platform.bios {
                    let r1 = bios.set_cpu_power1(pl1);
                    let r4 = bios.set_cpu_power4(pl4);
                    match (r1, r4) {
                        (Ok(()), Ok(())) => {
                            self.status_message =
                                format!("Applied CPU power limits: PL1={}W, PL4={}W", pl1, pl4);
                            self.clear_warning();
                        }
                        (Err(e), _) | (_, Err(e)) => {
                            self.set_warning(format!("SetCpuPower failed: {}", e));
                        }
                    }
                }
            }
            ActorCommand::SetMemoryXmp(enable) => {
                if let Some(ref bios) = self.platform.bios {
                    match bios.set_memory_xmp(enable) {
                        Ok(()) => {
                            self.memory_xmp_enabled = enable;
                            self.status_message =
                                format!("Memory XMP {}", if enable { "enabled" } else { "disabled" });
                            self.clear_warning();
                        }
                        Err(e) => self.set_warning(format!("SetMemoryXmp failed: {}", e)),
                    }
                } else {
                    self.memory_xmp_enabled = enable;
                }
            }
            ActorCommand::SetIdle(enable) => {
                if let Some(ref bios) = self.platform.bios {
                    match bios.set_idle(enable) {
                        Ok(()) => {
                            self.idle_enabled = enable;
                            self.status_message =
                                format!("BIOS Idle mode {}", if enable { "ON" } else { "OFF" });
                            self.clear_warning();
                        }
                        Err(e) => self.set_warning(format!("SetIdle failed: {}", e)),
                    }
                } else {
                    self.idle_enabled = enable;
                }
            }
            ActorCommand::SetDisplayRefreshRateHigh => {
                match self.display.set_refresh_rate_high(&self.config) {
                    Ok(hz) => {
                        self.display_refresh_rate_hz = hz;
                        self.status_message = format!("Display refresh rate set to {} Hz", hz);
                        self.clear_warning();
                    }
                    Err(e) => self.set_warning(format!("Set refresh rate high failed: {}", e)),
                }
            }
            ActorCommand::SetDisplayRefreshRateLow => {
                match self.display.set_refresh_rate_low(&self.config) {
                    Ok(hz) => {
                        self.display_refresh_rate_hz = hz;
                        self.status_message = format!("Display refresh rate set to {} Hz", hz);
                        self.clear_warning();
                    }
                    Err(e) => self.set_warning(format!("Set refresh rate low failed: {}", e)),
                }
            }
            ActorCommand::ToggleDisplayRefreshRate => {
                match self.display.toggle_refresh_rate(
                    u32::from(self.config.preset_refresh_rate_low),
                    u32::from(self.config.preset_refresh_rate_high),
                ) {
                    Ok(hz) => {
                        self.display_refresh_rate_hz = hz;
                        self.status_message = format!("Display refresh rate toggled to {} Hz", hz);
                        self.clear_warning();
                    }
                    Err(e) => self.set_warning(format!("Toggle refresh rate failed: {}", e)),
                }
            }
            ActorCommand::SetDisplayOff => {
                if self.config.display_off_keep_awake {
                    let _ = self.policy.on_display_off();
                }
                if let Err(e) = self.display.set_display_off(self.config.display_off_keep_awake) {
                    self.set_warning(format!("SetDisplayOff failed: {}", e));
                }
            }
            ActorCommand::SetBatteryCare { limit, password } => {
                if let Some(ref bc) = self.battery_care {
                    match bc.set_battery_care_limit(limit, password.as_deref()) {
                        Ok(()) => {
                            self.battery_care_limit = Some(limit);
                            self.status_message = format!("Battery Care limit set to {}", limit);
                            self.clear_warning();
                        }
                        Err(e) => self.set_warning(format!("Battery Care update failed: {}", e)),
                    }
                } else {
                    self.set_warning(
                        "HP InstrumentedBIOS Battery Care WMI interface is unavailable on this host.",
                    );
                }
            }
            ActorCommand::UpdateSettings(patch) => {
                patch.apply_to(&mut self.config);
                let panic_action = self.policy.update_config(&self.config);
                if panic_action == ThermalPanicAction::Release {
                    let _ = self.platform.set_max_fan(false);
                    self.is_fan_max = false;
                }
                *self.fan_runner.config_mut() = self.config.clone();
                self.fan_pipe.set_enabled(self.config.fan_data_pipe_server);
                if self.config.fan_data_pipe_server && !self.fan_pipe.is_running() {
                    let _ = self.fan_pipe.start_listening();
                }
                self.persist_config();
                self.status_message = "Settings saved to OmenMon.xml.".into();
            }
            ActorCommand::SetSensorUse { name, enabled } => {
                for s in &mut self.config.temperature_sensors {
                    if s.name.eq_ignore_ascii_case(&name) {
                        s.use_flag = enabled;
                    }
                }
                for s in &mut self.platform.sensors {
                    if s.name.eq_ignore_ascii_case(&name) {
                        s.use_flag = enabled;
                    }
                }
                *self.fan_runner.config_mut() = self.config.clone();
                self.persist_config();
                self.status_message = format!(
                    "Sensor {} {} for thermal evaluation",
                    name,
                    if enabled { "enabled" } else { "disabled" }
                );
            }
            ActorCommand::SetTaskScheduler { kind, enabled } => {
                if let Some(ref sched) = self.task_scheduler {
                    match sched.set_enabled(kind, enabled) {
                        Ok(()) => {
                            self.tasks = query_all_task_statuses(Some(sched.as_ref()));
                            self.status_message = format!(
                                "Task Scheduler {:?} {}",
                                kind,
                                if enabled { "enabled" } else { "disabled" }
                            );
                            self.clear_warning();
                        }
                        Err(e) => {
                            self.set_warning(format!("Task Scheduler {:?} failed: {}", kind, e));
                        }
                    }
                } else {
                    self.set_warning("Windows Task Scheduler backend unavailable.");
                }
            }
            ActorCommand::RefreshEcDump => {
                self.refresh_ec_dump();
                self.status_message = "Refreshed 256-byte EC register snapshot.".into();
            }
            ActorCommand::EcReadByte(reg) => {
                if let Some(ref ec) = self.platform.ec {
                    match ec.read_byte(reg) {
                        Ok(val) => {
                            self.ec_last_read = Some((reg, val));
                            self.ec_dump[reg as usize] = val;
                            self.status_message =
                                format!("EC[0x{:02X}] = 0x{:02X} ({})", reg, val, val);
                            self.clear_warning();
                        }
                        Err(e) => self.set_warning(format!("EC read 0x{:02X} failed: {}", reg, e)),
                    }
                } else {
                    self.set_warning("EC interface unavailable (requires PawnIO + Admin).");
                }
            }
            ActorCommand::EcWriteByte { reg, val } => {
                if let Some(ref ec) = self.platform.ec {
                    if ec.is_in_resume_grace() {
                        self.set_warning(
                            "EC write deferred: system is currently inside post-resume grace window.",
                        );
                        return true;
                    }
                    match ec.write_byte(reg, val) {
                        Ok(()) => {
                            self.ec_last_read = Some((reg, val));
                            self.refresh_ec_dump();
                            self.status_message =
                                format!("Wrote EC[0x{:02X}] = 0x{:02X}", reg, val);
                            self.clear_warning();
                        }
                        Err(e) => self.set_warning(format!(
                            "EC write 0x{:02X}=0x{:02X} failed: {}",
                            reg, val, e
                        )),
                    }
                } else {
                    self.set_warning("EC interface unavailable (requires PawnIO + Admin).");
                }
            }
            ActorCommand::StartAutoCal => {
                self.start_autocal();
            }
            ActorCommand::CancelAutoCal => {
                self.autocal_cancel.store(true, Ordering::SeqCst);
                if let Ok(mut st) = self.autocal_state.lock() {
                    st.detail = "Cancelling Auto-Calibration and restoring fan state...".into();
                }
            }
            ActorCommand::PowerEvent(ev) => match ev {
                PowerEvent::Suspend => {
                    let grace_secs = DEFAULT_RESUME_GRACE.as_secs();
                    let _ = self
                        .fan_runner
                        .on_system_suspend(&self.platform, grace_secs);
                    self.policy.notify_resume(DEFAULT_RESUME_GRACE);
                    self.status_message = "System suspending — fan program paused.".into();
                }
                PowerEvent::Resume => {
                    let grace_secs = DEFAULT_RESUME_GRACE.as_secs();
                    self.policy.notify_resume(DEFAULT_RESUME_GRACE);
                    let _ = self.fan_runner.on_system_resume(&self.platform, grace_secs);
                    self.status_message = format!(
                        "System resumed — EC grace period active ({}s).",
                        grace_secs
                    );
                }
                PowerEvent::AcChange => {
                    self.policy.notify_power_event();
                    self.status_message = "Power source change detected (debouncing...).".into();
                }
            },
            ActorCommand::GenerateDiagReport {
                include_serial,
                include_ec_diff,
                copy_to_clipboard,
                save_path,
            } => {
                let opts = ProbeOptions {
                    include_serial,
                    include_ec_diff,
                    ..ProbeOptions::default()
                };
                let env_opts = DiagEnvOptions {
                    autocal_path: self.autocal_path.clone(),
                    ..DiagEnvOptions::from_live_host()
                };
                let report = DiagReport::build_with_env(
                    self.platform.bios.as_deref(),
                    self.platform.ec.as_deref(),
                    self.wmi.as_deref(),
                    Some(&self.platform),
                    &self.config,
                    opts,
                    env_opts,
                    self.clock.as_ref(),
                );
                let md = report.to_markdown();
                self.diag_title = "Diagnostic Report (Serial Redacted)".into();
                if include_serial {
                    self.diag_title = "Diagnostic Report (Serial Included)".into();
                }
                self.diag_markdown = md.clone();
                if copy_to_clipboard {
                    if let Err(e) = copy_text_to_clipboard(&md) {
                        self.set_warning(format!("Clipboard copy failed: {}", e));
                    } else {
                        self.status_message = "Diagnostic report copied to clipboard.".into();
                    }
                }
                if let Some(path) = save_path {
                    if let Err(e) = std::fs::write(&path, &md) {
                        self.set_warning(format!("Failed to save report to {}: {}", path.display(), e));
                    } else {
                        self.status_message = format!("Saved diagnostic report to {}", path.display());
                    }
                }
            }
            ActorCommand::GenerateProbeReport {
                include_serial,
                copy_to_clipboard,
                save_path,
            } => {
                let opts = ProbeOptions {
                    include_serial,
                    include_ec_diff: false,
                    ..ProbeOptions::default()
                };
                let report = ProbeReport::build_with_env(
                    self.platform.bios.as_deref(),
                    self.platform.ec.as_deref(),
                    self.wmi.as_deref(),
                    Some(&self.platform),
                    &self.config,
                    opts,
                    self.autocal_path.as_deref(),
                    self.clock.as_ref(),
                );
                let md = report.to_markdown();
                self.diag_title = "Contribute Hardware Data (Serial Redacted)".into();
                self.diag_markdown = md.clone();
                if copy_to_clipboard {
                    if let Err(e) = copy_text_to_clipboard(&md) {
                        self.set_warning(format!("Clipboard copy failed: {}", e));
                    } else {
                        self.status_message = "Hardware probe report copied to clipboard.".into();
                    }
                }
                if let Some(path) = save_path {
                    if let Err(e) = std::fs::write(&path, &md) {
                        self.set_warning(format!("Failed to save probe to {}: {}", path.display(), e));
                    } else {
                        self.status_message = format!("Saved hardware probe to {}", path.display());
                    }
                }
            }
        }
        true
    }

    fn apply_fan_max(&mut self, enable: bool) {
        if enable && self.platform.has_max_fan_freeze() {
            let ceiling = self.writable_ceiling();
            let _ = self.platform.set_fan_levels(ceiling, ceiling);
            self.is_fan_max = true;
            self.is_fan_off = false;
            self.manual_fan_percent = 100;
            self.set_warning(format!(
                "Board {} has known MaxFan firmware-freeze risk; capped safely to level {}/55 instead of BIOS SetMaxFan(true).",
                self.platform.product_id, ceiling
            ));
            return;
        }

        match self.platform.set_max_fan(enable) {
            Ok(()) => {
                self.is_fan_max = enable;
                if enable {
                    self.is_fan_off = false;
                }
                if let Some(warn_msg) = self
                    .platform
                    .bios
                    .as_ref()
                    .and_then(|b| b.last_warning())
                {
                    self.set_warning(warn_msg);
                } else {
                    self.clear_warning();
                }
                self.status_message = format!(
                    "Max Fan {}",
                    if enable { "engaged" } else { "released" }
                );
            }
            Err(e) => self.set_warning(format!("SetMaxFan({}) failed: {}", enable, e)),
        }
    }

    fn apply_fan_off(&mut self, off: bool) {
        if off && self.fan_runner.is_enabled() {
            let _ = self.fan_runner.terminate(&self.platform);
        }
        if off && self.is_fan_max {
            let _ = self.platform.set_max_fan(false);
            self.is_fan_max = false;
        }
        match self.platform.set_fan_off(off) {
            Ok(()) => {
                self.is_fan_off = off;
                self.status_message = format!(
                    "Fan Off switch {}",
                    if off { "engaged" } else { "released" }
                );
                self.clear_warning();
            }
            Err(e) => self.set_warning(format!("SetFanOff({}) failed: {}", off, e)),
        }
    }

    fn apply_manual_levels(&mut self, cpu_level: u8, gpu_level: u8, ui_percent: Option<u8>) {
        if self.fan_runner.is_enabled() {
            let _ = self.fan_runner.terminate(&self.platform);
        }
        if self.is_fan_max {
            let _ = self.platform.set_max_fan(false);
            self.is_fan_max = false;
        }
        if self.is_fan_off && (cpu_level > 0 || gpu_level > 0) {
            let _ = self.platform.set_fan_off(false);
            self.is_fan_off = false;
        }

        let ceiling = self.writable_ceiling();
        let safe_cpu = cpu_level.min(ceiling);
        let safe_gpu = gpu_level.min(ceiling);
        self.manual_fan_percent = ui_percent.unwrap_or_else(|| fan_level_to_percent(safe_cpu, ceiling));

        match self.platform.set_fan_levels(safe_cpu, safe_gpu) {
            Ok(()) => {
                self.status_message = format!(
                    "Manual fan level applied: CPU={}/{} GPU={}/{} ({}%)",
                    safe_cpu, ceiling, safe_gpu, ceiling, self.manual_fan_percent
                );
                self.clear_warning();
            }
            Err(e) => self.set_warning(format!("SetFanLevels failed: {}", e)),
        }
    }

    fn start_autocal(&mut self) {
        if let Ok(st) = self.autocal_state.lock()
            && st.running
        {
            return;
        }

        let (Some(ec), Some(bios)) = (self.platform.ec.clone(), self.platform.bios.clone()) else {
            if let Ok(mut st) = self.autocal_state.lock() {
                *st = AutoCalProgress {
                    running: false,
                    phase: "error".into(),
                    detail: "Auto-Calibration requires both EC (PawnIO + Admin) and BIOS WMI."
                        .into(),
                    percent: 0,
                    completed: false,
                    report_markdown: String::new(),
                    error: Some(
                        "EC and BIOS interfaces are both required to run Auto-Calibration.".into(),
                    ),
                };
            }
            self.set_warning("Auto-Calibration requires EC (PawnIO + Admin) and BIOS WMI.");
            return;
        };

        if self.fan_runner.is_enabled() {
            let _ = self.fan_runner.suspend(&self.platform);
        }

        self.autocal_cancel.store(false, Ordering::SeqCst);
        if let Ok(mut st) = self.autocal_state.lock() {
            *st = AutoCalProgress {
                running: true,
                phase: "init".into(),
                detail: "Starting 4-step Auto-Calibration fan sweep...".into(),
                percent: 1,
                completed: false,
                report_markdown: String::new(),
                error: None,
            };
        }

        let preset = self.platform.preset.clone();
        let models = self.config.models.clone();
        let product_id = self.platform.product_id.clone();
        let autocal_path = self.autocal_path.clone();
        let clock = Arc::clone(&self.clock);
        let cancel = Arc::clone(&self.autocal_cancel);
        let state_arc = Arc::clone(&self.autocal_state);
        let pending_reload = Arc::clone(&self.autocal_pending_reload);
        let mut sweep_cfg = self.autocal_sweep_config.clone().unwrap_or_default();
        sweep_cfg.configured_max_level = self.writable_ceiling();
        sweep_cfg.fan_level_use_ec = self.config.fan_level_use_ec;
        sweep_cfg.fan_rpm_sources = Some(self.platform.fan_rpm_sources);

        let _ = thread::Builder::new()
            .name("omenmon-autocal".into())
            .spawn(move || {
                let scanner =
                    EcDiffScanner::new(ec, bios, clock, &preset).with_config(sweep_cfg);
                let state_cb = Arc::clone(&state_arc);
                let mut cb = move |phase: &str, detail: &str, pct: u8| {
                    if let Ok(mut st) = state_cb.lock() {
                        st.phase = phase.to_string();
                        st.detail = detail.to_string();
                        st.percent = pct;
                    }
                };
                match scanner.run_sweep(Some(cancel.as_ref()), Some(&mut cb)) {
                    Ok(mut outcome) => {
                        if let Some(ref path) = autocal_path {
                            match persist_to_autocal(&outcome.scan, &product_id, &models, path) {
                                Ok(PersistOutcome::Saved(_)) => {
                                    pending_reload.store(true, Ordering::SeqCst);
                                }
                                Ok(PersistOutcome::RejectedMirrorCollision(note)) => {
                                    outcome.override_rejected_note = Some(note);
                                }
                                Ok(PersistOutcome::NoPlausibleCandidates) => {}
                                Err(e) => {
                                    outcome.sidecar_error = Some(e.to_string());
                                }
                            }
                        }
                        if let Ok(mut st) = state_arc.lock() {
                            st.running = false;
                            st.completed = true;
                            st.percent = 100;
                            st.phase = "done".into();
                            st.detail = if outcome.scan.is_plausible() {
                                "Calibration complete and verified.".into()
                            } else {
                                "Calibration finished — review report for raw EC diffs.".into()
                            };
                            st.report_markdown = outcome.markdown;
                            st.error = None;
                        }
                    }
                    Err(e) => {
                        if let Ok(mut st) = state_arc.lock() {
                            st.running = false;
                            st.completed = false;
                            st.phase = "cancelled".into();
                            st.detail = e.to_string();
                            st.error = Some(e.to_string());
                        }
                    }
                }
            });
    }

    fn poll_and_build_snapshot(&mut self) -> MonitorSnapshot {
        self.reload_autocal_if_pending();

        let autocal_running = self
            .autocal_state
            .lock()
            .map(|s| s.running)
            .unwrap_or(false);

        let cpu_temp_c = self.platform.get_cpu_temperature();
        let gpu_temp_c = self.platform.get_gpu_temperature();
        let max_temp_c = self.platform.get_max_temperature();
        let gpu_temp_observed = self.platform.has_observed_gpu_temperature();
        let gpu_parked = gpu_temp_c == 0;

        // Read all 9 configured temperature sensors for the Dashboard & Settings views.
        let mut sensors = Vec::with_capacity(self.platform.sensors.len());
        for s in &self.platform.sensors {
            let reading = match s.source {
                SensorSource::Ec => self
                    .platform
                    .ec
                    .as_ref()
                    .and_then(|ec| ec.read_byte(s.reg).ok())
                    .filter(|&v| v > 0 && v <= self.platform.max_believable_temp),
                SensorSource::Bios => self
                    .platform
                    .bios
                    .as_ref()
                    .and_then(|b| b.get_temperature().ok())
                    .filter(|&v| v > 0 && v <= self.platform.max_believable_temp),
            };
            sensors.push(SensorReading {
                name: s.name.clone(),
                source: s.source.as_str().to_string(),
                reg: s.reg,
                use_flag: s.use_flag,
                temp_c: reading,
            });
        }

        let (cpu_rpm, gpu_rpm) = self.platform.get_fan_speeds();
        let fan_levels = self.platform.get_fan_levels();

        // Publish fan RPM telemetry over \\.\pipe\OmenMon_FanData when enabled.
        if self.config.fan_data_pipe_server {
            self.fan_pipe.publish(cpu_rpm as i32, gpu_rpm as i32);
        }

        // Run unified power & safety policy tick (AC flicker, battery glitch, thermal panic, resume grace).
        let decision = self.policy.tick(if max_temp_c > 0 {
            Some(max_temp_c)
        } else {
            Some(cpu_temp_c)
        });

        match decision.thermal_panic {
            ThermalPanicAction::EngageMaxFan => {
                self.apply_fan_max(true);
                self.set_warning(format!(
                    "THERMAL PANIC ACTIVE: {}°C exceeded {}°C threshold — max cooling engaged!",
                    max_temp_c.max(cpu_temp_c),
                    self.config.thermal_panic_temperature
                ));
            }
            ThermalPanicAction::Release => {
                self.apply_fan_max(false);
                self.status_message = "Thermal panic cleared; normal cooling restored.".into();
            }
            ThermalPanicAction::None => {}
        }

        // Handle confirmed AC <-> Battery transition for AutoConfig fan program switching.
        if !autocal_running {
            match decision.ac_transition {
                AcTransition::ToAc => {
                    let _ = self.fan_runner.on_power_state_change(&self.platform, true);
                }
                AcTransition::ToBattery => {
                    let _ = self.fan_runner.on_power_state_change(&self.platform, false);
                }
                AcTransition::Unchanged => {}
            }

            // Drive active FanProgramRunner tick (XFCD countdown + BIOS heartbeat).
            if let Err(e) = self.fan_runner.tick(&self.platform, decision.is_on_ac) {
                debug!("FanProgramRunner tick error: {}", e);
            }
        }

        // Refresh 256-byte EC snapshot + diff flags for live EC Registers view.
        if !decision.in_resume_grace {
            self.refresh_ec_dump();
        }

        let ec_trace = self
            .platform
            .ec
            .as_ref()
            .map(|e| e.trace_snapshot())
            .unwrap_or_default();

        let pwr_status = self.power_source.power_status().ok();
        let battery_percent = pwr_status.and_then(|p| p.battery_percent);
        let power_source = match (decision.is_on_ac, battery_percent) {
            (true, Some(pct)) => format!("AC Adapter ({}%)", pct),
            (true, None) => "AC Adapter (Connected)".into(),
            (false, Some(pct)) => format!("Battery ({}%)", pct),
            (false, None) => "Battery Power".into(),
        };

        let board_id = if self.platform.product_id.trim().is_empty() {
            "?".to_string()
        } else {
            self.platform.product_id.clone()
        };
        let unknown_model =
            board_id != "?" && self.config.find_model(&board_id).is_none();

        let ceiling = self.writable_ceiling();
        let active_fan_program = if self.fan_runner.is_enabled() && !self.fan_runner.is_suspended()
        {
            Some(self.fan_runner.name().to_string())
        } else {
            None
        };

        let autocal = self
            .autocal_state
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();

        let color_preset_names = self.config.color_presets.keys().cloned().collect();
        let fan_program_names = self.config.fan_programs.keys().cloned().collect();
        let fan_programs = self.config.fan_programs.values().cloned().collect();

        MonitorSnapshot {
            product_name: self.product_name.clone(),
            board_id,
            preset_display_name: self.platform.preset.display_name.clone(),
            unknown_model,
            is_admin: self.is_admin,
            ec_available: self.platform.ec.is_some(),
            bios_available: self.platform.bios.is_some(),
            has_max_fan_freeze: self.platform.has_max_fan_freeze(),
            is_transcend_14: self.platform.is_transcend_14(),
            fan_writable_ceiling: ceiling,

            cpu_temp_c,
            gpu_temp_c,
            max_temp_c,
            gpu_temp_observed,
            gpu_parked,
            sensors,

            cpu_rpm,
            gpu_rpm,
            fan_levels,
            manual_fan_percent: self.manual_fan_percent,
            fan_mode: self.fan_mode_label.clone(),
            is_fan_max: self.is_fan_max,
            is_fan_off: self.is_fan_off,
            active_fan_program,
            fan_program_names,
            fan_programs,

            power_source,
            gpu_mode: self.gpu_mode.clone(),
            gpu_power: self.gpu_power.clone(),
            pl1_limit: self.pl1_limit,
            pl4_limit: self.pl4_limit,
            memory_xmp_enabled: self.memory_xmp_enabled,
            idle_enabled: self.idle_enabled,
            display_refresh_rate_hz: self.display_refresh_rate_hz,
            available_refresh_rates: self.available_refresh_rates.clone(),
            battery_care_limit: self.battery_care_limit,
            battery_care_available: self.battery_care.is_some(),

            backlight_enabled: self.backlight_enabled,
            backlight_brightness: self.backlight_brightness,
            kbd_anim_mode: self.kbd_anim_mode,
            kbd_anim_speed: self.kbd_anim_speed,
            color_table: self.color_table.clone(),
            color_preset_names,

            ec_dump: self.ec_dump,
            ec_diff: self.ec_diff,
            ec_trace,
            ec_last_read: self.ec_last_read,

            guards: GuardStatus {
                ac_online: decision.is_on_ac,
                battery_percent,
                battery_glitch_held: decision.battery_guard_held,
                thermal_panic_active: decision.thermal_panic_active,
                display_off_keep_awake_active: decision.display_off_keep_awake_active,
                in_resume_grace: decision.in_resume_grace,
                bios_heartbeat_allowed: self.policy.should_allow_bios_heartbeat(),
            },
            tasks: self.tasks,
            config: self.config.clone(),
            last_warning: self.last_warning.clone(),
            status_message: self.status_message.clone(),
            autocal,
            diag_markdown: self.diag_markdown.clone(),
            diag_title: self.diag_title.clone(),
        }
    }
}

fn query_all_task_statuses(sched: Option<&dyn TaskSchedulerBackend>) -> TaskStatuses {
    let Some(s) = sched else {
        return TaskStatuses::default();
    };
    let check = |kind: TaskKind| {
        s.query_status(kind)
            .map(|st| st.exists && st.enabled)
            .unwrap_or(false)
    };
    TaskStatuses {
        gui_enabled: check(TaskKind::Gui),
        key_enabled: check(TaskKind::Key),
        mux_enabled: check(TaskKind::Mux),
    }
}

fn run_actor_loop(
    deps: ActorDeps,
    rx: Receiver<ActorCommand>,
    latest: Arc<Mutex<MonitorSnapshot>>,
    on_snapshot: SnapshotCallback,
) {
    let poll_interval = deps.poll_interval.max(Duration::from_millis(50));
    let mut runtime = ActorRuntime::new(deps);

    // Emit initial snapshot immediately upon actor startup.
    let initial = runtime.poll_and_build_snapshot();
    *latest.lock().unwrap_or_else(|e| e.into_inner()) = initial.clone();
    on_snapshot(initial);

    loop {
        match rx.recv_timeout(poll_interval) {
            Ok(cmd) => {
                if !runtime.handle_command(cmd) {
                    break;
                }
                // Drain any additional queued commands before polling once.
                let mut keep_running = true;
                while let Ok(next_cmd) = rx.try_recv() {
                    if !runtime.handle_command(next_cmd) {
                        keep_running = false;
                        break;
                    }
                }
                if !keep_running {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        let snap = runtime.poll_and_build_snapshot();
        *latest.lock().unwrap_or_else(|e| e.into_inner()) = snap.clone();
        on_snapshot(snap);
    }
}

/// Copies UTF-8 text to the Windows clipboard as `CF_UNICODETEXT`.
pub fn copy_text_to_clipboard(text: &str) -> anyhow::Result<()> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    unsafe {
        OpenClipboard(None).map_err(|e| anyhow::anyhow!("OpenClipboard failed: {}", e))?;
        if let Err(e) = EmptyClipboard() {
            let _ = CloseClipboard();
            return Err(anyhow::anyhow!("EmptyClipboard failed: {}", e));
        }

        let hmem: HGLOBAL = match GlobalAlloc(GMEM_MOVEABLE, byte_len) {
            Ok(h) => h,
            Err(e) => {
                let _ = CloseClipboard();
                return Err(anyhow::anyhow!("GlobalAlloc failed: {}", e));
            }
        };

        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            let _ = GlobalFree(Some(hmem));
            let _ = CloseClipboard();
            return Err(anyhow::anyhow!("GlobalLock returned null"));
        }

        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr as *mut u8, byte_len);
        let _ = GlobalUnlock(hmem);

        if let Err(e) = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0))) {
            let _ = GlobalFree(Some(hmem));
            let _ = CloseClipboard();
            return Err(anyhow::anyhow!("SetClipboardData failed: {}", e));
        }
        let _ = CloseClipboard();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use omenmon_core::error::{BiosResult, EcResult, Result as CoreResult};
    use omenmon_core::hw::bios_types::*;
    use omenmon_core::hw::ec_trace::EcTraceEntry;
    use omenmon_core::hw::traits::{BiosClient, EcIo, PowerStatus, TaskStatus};
    use omenmon_core::hw::wmi_info::{BaseboardInfo, SystemMetaInfo};
    use std::sync::atomic::AtomicU64;
    use std::time::Instant;
    use tempfile::TempDir;

    struct FakeClock(Mutex<Instant>);
    impl FakeClock {
        fn new() -> Arc<Self> {
            Arc::new(Self(Mutex::new(Instant::now())))
        }
    }
    impl Clock for FakeClock {
        fn now(&self) -> Instant {
            *self.0.lock().unwrap()
        }
        fn sleep(&self, dur: Duration) {
            *self.0.lock().unwrap() += dur;
        }
    }

    struct MockExec;
    impl ExecutionStateBackend for MockExec {
        fn set_thread_execution_state(&self, _flags: u32) -> bool {
            true
        }
    }

    struct MockPower(Mutex<PowerStatus>);
    impl MockPower {
        fn new(ac_online: bool, battery_percent: Option<u8>) -> Arc<Self> {
            Arc::new(Self(Mutex::new(PowerStatus {
                ac_online,
                battery_percent,
                battery_flag: 0,
            })))
        }
    }
    impl PowerStatusSource for MockPower {
        fn power_status(&self) -> CoreResult<PowerStatus> {
            Ok(*self.0.lock().unwrap())
        }
    }

    struct MockDisplay(Mutex<u32>);
    impl DisplayController for MockDisplay {
        fn available_refresh_rates(&self) -> CoreResult<Vec<u32>> {
            Ok(vec![60, 165])
        }
        fn current_refresh_rate(&self) -> CoreResult<u32> {
            Ok(*self.0.lock().unwrap())
        }
        fn set_refresh_rate(&self, hz: u32) -> CoreResult<()> {
            *self.0.lock().unwrap() = hz;
            Ok(())
        }
        fn set_display_off(&self, _keep_awake: bool) -> CoreResult<()> {
            Ok(())
        }
    }

    struct MockEc {
        regs: Mutex<[u8; 256]>,
        resume_grace: AtomicBool,
        resume_calls: Mutex<Vec<u64>>,
    }
    impl MockEc {
        fn new(regs: [u8; 256]) -> Arc<Self> {
            Arc::new(Self {
                regs: Mutex::new(regs),
                resume_grace: AtomicBool::new(false),
                resume_calls: Mutex::new(Vec::new()),
            })
        }
    }
    impl EcIo for MockEc {
        fn read_byte(&self, reg: u8) -> EcResult<u8> {
            Ok(self.regs.lock().unwrap()[reg as usize])
        }
        fn read_word(&self, reg: u8) -> EcResult<u16> {
            let g = self.regs.lock().unwrap();
            Ok((g[reg as usize] as u16) | ((g[reg.wrapping_add(1) as usize] as u16) << 8))
        }
        fn write_byte(&self, reg: u8, val: u8) -> EcResult<()> {
            self.regs.lock().unwrap()[reg as usize] = val;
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
            self.resume_grace.load(Ordering::SeqCst)
        }
        fn notify_resume(&self, secs: u64) {
            self.resume_calls.lock().unwrap().push(secs);
            self.resume_grace.store(secs > 0, Ordering::SeqCst);
        }
        fn lock_timeout_count(&self) -> u64 {
            0
        }
    }

    struct MockBios {
        board_id: String,
        temp: Mutex<u8>,
        fan_levels: Mutex<(u8, u8)>,
        set_level_calls: Mutex<Vec<(u8, u8)>>,
        color_table: Mutex<ColorTable>,
        backlight: Mutex<Backlight>,
        backlight_writes: Mutex<Vec<Backlight>>,
    }
    impl MockBios {
        fn new(board_id: &str) -> Arc<Self> {
            let table = ColorTable {
                zone_count: 3,
                zones: [
                    RgbColor::new(10, 20, 30),    // Zone 0 = Right
                    RgbColor::new(40, 50, 60),    // Zone 1 = Mid
                    RgbColor::new(70, 80, 90),    // Zone 2 = Left
                    RgbColor::new(100, 110, 120), // Zone 3 = WASD
                ],
            };
            Arc::new(Self {
                board_id: board_id.to_string(),
                temp: Mutex::new(58),
                fan_levels: Mutex::new((20, 20)),
                set_level_calls: Mutex::new(Vec::new()),
                color_table: Mutex::new(table),
                backlight: Mutex::new(Backlight::On),
                backlight_writes: Mutex::new(Vec::new()),
            })
        }
    }
    impl BiosClient for MockBios {
        fn board_id(&self) -> &str {
            &self.board_id
        }
        fn send_raw(&self, _c: u32, _t: u32, _i: &[u8], _o: usize) -> BiosResult<Vec<u8>> {
            Ok(vec![])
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
        fn set_fan_level(&self, f1: u8, f2: u8) -> BiosResult<()> {
            *self.fan_levels.lock().unwrap() = (f1, f2);
            self.set_level_calls.lock().unwrap().push((f1, f2));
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
            Ok(*self.backlight.lock().unwrap())
        }
        fn set_backlight(&self, val: Backlight) -> BiosResult<()> {
            *self.backlight.lock().unwrap() = val;
            self.backlight_writes.lock().unwrap().push(val);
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

    struct MockTasks;
    impl TaskSchedulerBackend for MockTasks {
        fn query_status(&self, kind: TaskKind) -> CoreResult<TaskStatus> {
            Ok(TaskStatus {
                kind,
                exists: false,
                enabled: false,
            })
        }
        fn set_enabled(&self, _kind: TaskKind, _enabled: bool) -> CoreResult<()> {
            Ok(())
        }
    }

    struct MockWmi(String);
    impl WmiSysInfo for MockWmi {
        fn get_baseboard(&self) -> CoreResult<BaseboardInfo> {
            Ok(BaseboardInfo {
                manufacturer: "HP".into(),
                product: self.0.clone(),
                serial_number: "SENSITIVE-SN-12345".into(),
                version: "1.0".into(),
            })
        }
        fn get_system_info(&self) -> CoreResult<SystemMetaInfo> {
            Ok(SystemMetaInfo {
                system_model: "OMEN 16 Test".into(),
                ..Default::default()
            })
        }
    }

    static PIPE_SEQ: AtomicU64 = AtomicU64::new(1);

    fn make_test_deps(
        board_id: &str,
        ec: Arc<MockEc>,
        bios: Arc<MockBios>,
        cfg_path: Option<PathBuf>,
    ) -> ActorDeps {
        let cfg = AppConfig {
            fan_data_pipe_server: false,
            ..Default::default()
        };
        let platform = Platform::from_config_and_interfaces(
            board_id,
            &cfg,
            Some(bios),
            Some(ec),
            None,
        );
        let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        ActorDeps {
            platform,
            config: cfg,
            config_path: cfg_path,
            autocal_path: None,
            battery_care: None,
            display: Arc::new(MockDisplay(Mutex::new(165))),
            task_scheduler: Some(Arc::new(MockTasks)),
            wmi: Some(Arc::new(MockWmi(board_id.to_string()))),
            power_source: MockPower::new(true, Some(95)),
            exec_state: Arc::new(MockExec),
            clock: FakeClock::new(),
            fan_data_pipe_name: Some(format!(
                r"\\.\pipe\OmenMon_GuiActorTest_{}_{}",
                std::process::id(),
                seq
            )),
            poll_interval: Duration::from_secs(60),
            autocal_sweep_config: None,
        }
    }

    fn wait_snapshot(rx: &Receiver<MonitorSnapshot>) -> MonitorSnapshot {
        rx.recv_timeout(Duration::from_secs(3))
            .expect("Expected MonitorSnapshot from HardwareActor")
    }

    #[test]
    fn test_actor_fan_slider_scales_to_54_on_freeze_board_and_55_on_normal_board() {
        // 1. Freeze board (8C30) -> 100% MUST scale to 54, NEVER 100 or 55!
        let mut regs = [0u8; 256];
        regs[0x57] = 52;
        let ec_freeze = MockEc::new(regs);
        let bios_freeze = MockBios::new("8C30");
        let (snap_tx, snap_rx) = mpsc::channel();
        let actor_freeze = HardwareActor::spawn_with_deps(
            make_test_deps("8C30", ec_freeze, bios_freeze.clone(), None),
            move |s| {
                let _ = snap_tx.send(s);
            },
        );
        let init = wait_snapshot(&snap_rx);
        assert!(init.has_max_fan_freeze);
        assert_eq!(init.fan_writable_ceiling, 54);

        actor_freeze.send(ActorCommand::SetManualFanPercent(100));
        let after = wait_snapshot(&snap_rx);
        assert_eq!(after.fan_levels, (54, 54));
        assert_eq!(bios_freeze.set_level_calls.lock().unwrap().as_slice(), &[(54, 54)]);
        actor_freeze.shutdown();

        // 2. Normal board (8BCD) -> 100% scales to 55, NEVER 100!
        let ec_norm = MockEc::new(regs);
        let bios_norm = MockBios::new("8BCD");
        let (snap_tx2, snap_rx2) = mpsc::channel();
        let actor_norm = HardwareActor::spawn_with_deps(
            make_test_deps("8BCD", ec_norm, bios_norm.clone(), None),
            move |s| {
                let _ = snap_tx2.send(s);
            },
        );
        let init2 = wait_snapshot(&snap_rx2);
        assert!(!init2.has_max_fan_freeze);
        assert_eq!(init2.fan_writable_ceiling, 55);

        actor_norm.send(ActorCommand::SetManualFanPercent(100));
        let after2 = wait_snapshot(&snap_rx2);
        assert_eq!(after2.fan_levels, (55, 55));
        assert_eq!(bios_norm.set_level_calls.lock().unwrap().as_slice(), &[(55, 55)]);
        actor_norm.shutdown();
    }

    #[test]
    fn test_actor_4zone_rgb_preserves_untouched_zones_and_backlight_read_then_toggle() {
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8BCD");
        let (snap_tx, snap_rx) = mpsc::channel();

        let actor = HardwareActor::spawn_with_deps(
            make_test_deps("8BCD", ec, bios.clone(), None),
            move |s| {
                let _ = snap_tx.send(s);
            },
        );
        let init = wait_snapshot(&snap_rx);
        assert_eq!(init.color_table.zones[0], RgbColor::new(10, 20, 30));
        assert_eq!(init.color_table.zones[3], RgbColor::new(100, 110, 120));

        // Modify ONLY Zone 3 (WASD) -> Zones 0, 1, 2 MUST remain untouched!
        actor.send(ActorCommand::SetZoneColor {
            zone: 3,
            color: RgbColor::new(255, 42, 95),
        });
        let after_rgb = wait_snapshot(&snap_rx);
        assert_eq!(after_rgb.color_table.zones[0], RgbColor::new(10, 20, 30));
        assert_eq!(after_rgb.color_table.zones[1], RgbColor::new(40, 50, 60));
        assert_eq!(after_rgb.color_table.zones[2], RgbColor::new(70, 80, 90));
        assert_eq!(after_rgb.color_table.zones[3], RgbColor::new(255, 42, 95));

        // Read-then-toggle backlight: BIOS starts On -> Off -> On
        actor.send(ActorCommand::ToggleBacklight);
        let after_off = wait_snapshot(&snap_rx);
        assert!(!after_off.backlight_enabled);

        actor.send(ActorCommand::ToggleBacklight);
        let after_on = wait_snapshot(&snap_rx);
        assert!(after_on.backlight_enabled);
        assert_eq!(
            bios.backlight_writes.lock().unwrap().as_slice(),
            &[Backlight::Off, Backlight::On]
        );

        actor.shutdown();
    }

    #[test]
    fn test_actor_resume_ac_power_events_and_settings_persistence() {
        let dir = TempDir::new().unwrap();
        let xml_path = dir.path().join("OmenMon.xml");

        let mut regs = [0u8; 256];
        regs[0x57] = 61; // CPUT
        regs[0xB7] = 0;  // Parked dGPU -> gpu_parked == true, gpu_temp_observed == false
        regs[0xB0] = (2400u16 & 0xFF) as u8;
        regs[0xB1] = (2400u16 >> 8) as u8;
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD");
        let (snap_tx, snap_rx) = mpsc::channel();

        let actor = HardwareActor::spawn_with_deps(
            make_test_deps("8BCD", ec.clone(), bios, Some(xml_path.clone())),
            move |s| {
                let _ = snap_tx.send(s);
            },
        );
        let init = wait_snapshot(&snap_rx);
        assert_eq!(init.cpu_temp_c, 61);
        assert_eq!(init.gpu_temp_c, 0);
        assert!(init.gpu_parked);
        assert!(!init.gpu_temp_observed);
        assert_eq!(init.cpu_rpm, 2400);
        assert_eq!(init.sensors.len(), 9);

        // Resume power event MUST arm 15s EC resume grace!
        actor.send(ActorCommand::PowerEvent(PowerEvent::Resume));
        let after_resume = wait_snapshot(&snap_rx);
        assert!(after_resume.guards.in_resume_grace);
        assert_eq!(ec.resume_calls.lock().unwrap().as_slice(), &[15]);

        // AC change event must be accepted cleanly
        actor.send(ActorCommand::PowerEvent(PowerEvent::AcChange));
        let _after_ac = wait_snapshot(&snap_rx);

        // Settings update MUST persist to OmenMon.xml
        let mut patch = SettingsUpdate::from_config(&init.config);
        patch.thermal_panic_enabled = true;
        patch.thermal_panic_temperature = 93;
        patch.thermal_panic_hysteresis = 4;
        patch.gui_dynamic_icon = true;
        patch.gui_dynamic_icon_has_background = true;
        patch.temperature_use_fahrenheit = true;
        actor.send(ActorCommand::UpdateSettings(patch));
        let after_settings = wait_snapshot(&snap_rx);
        assert!(after_settings.config.thermal_panic_enabled);
        assert!(after_settings.config.gui_dynamic_icon);
        assert!(xml_path.exists());

        let reloaded = AppConfig::load_from_path(&xml_path).expect("Reload persisted OmenMon.xml");
        assert!(reloaded.thermal_panic_enabled);
        assert_eq!(reloaded.thermal_panic_temperature, 93);
        assert_eq!(reloaded.thermal_panic_hysteresis, 4);
        assert!(reloaded.gui_dynamic_icon);
        assert!(reloaded.gui_dynamic_icon_has_background);
        assert!(reloaded.temperature_use_fahrenheit);

        actor.shutdown();
    }

    #[test]
    fn test_actor_is_admin_uses_token_elevation_not_ec_presence_and_probe_redacts_serial() {
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("9999"); // Unknown board ID -> unknown_model == true
        let (snap_tx, snap_rx) = mpsc::channel();

        let actor = HardwareActor::spawn_with_deps(
            make_test_deps("9999", ec, bios, None),
            move |s| {
                let _ = snap_tx.send(s);
            },
        );
        let init = wait_snapshot(&snap_rx);
        // MUST match Win32 TokenElevation, NEVER ec.is_some()
        assert_eq!(init.is_admin, is_process_elevated());
        assert!(init.ec_available);
        assert!(init.unknown_model);

        // GenerateProbeReport redacts serial by default
        actor.send(ActorCommand::GenerateProbeReport {
            include_serial: false,
            copy_to_clipboard: false,
            save_path: None,
        });
        let after_probe = wait_snapshot(&snap_rx);
        assert!(after_probe.diag_markdown.contains("[REDACTED]"));
        assert!(!after_probe.diag_markdown.contains("SENSITIVE-SN-12345"));

        actor.shutdown();
    }
}
