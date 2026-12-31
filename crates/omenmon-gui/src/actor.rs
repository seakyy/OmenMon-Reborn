use crate::state::{
    AutoCalProgress, GuardStatus, MonitorSnapshot, PawnIoDriverStatus, PowerEvent, SensorReading,
    SettingsUpdate, TaskStatuses, UiAction, UpdateUiState, fan_level_to_percent,
    fan_mode_display_name, format_color_table_hex, localized_msg, parse_color_preset,
    parse_ui_fan_mode, scale_fan_percent_to_level,
};
use crate::tray_icon_gen::celsius_to_fahrenheit;
use omenmon_core::config::{
    AppConfig, FanProgramConfig, MAX_UPDATE_MONITOR_INTERVAL_MS, MIN_UPDATE_MONITOR_INTERVAL_MS,
    SensorSource, resolve_default_config_path,
};
use omenmon_core::diag::{DiagEnvOptions, DiagReport, ProbeOptions, ProbeReport};
use omenmon_core::guards::{
    AcTransition, DEFAULT_RESUME_GRACE, ExecutionStateBackend, PowerPolicy, ThermalPanicAction,
    Win32ExecutionStateBackend,
};
use omenmon_core::hw::autocal::AutoCalStore;
use omenmon_core::hw::autodetector::AutoDetector;
use omenmon_core::hw::battery_care::{BatteryCareClient, BatteryCareLimit, WmiBatteryCareClient};
use omenmon_core::hw::bios::BiosSession;
use omenmon_core::hw::bios_types::{
    AdapterStatus, Backlight, ColorTable, CpuPowerData, GpuMode, GpuPowerData, GpuPowerLevel,
    RgbColor, Throttling,
};
use omenmon_core::hw::ec::{EcTimingConfig, EmbeddedController};
use omenmon_core::hw::ec_diff_scanner::{
    EcDiffScanner, PersistOutcome, SweepConfig, persist_to_autocal,
};
use omenmon_core::hw::fan_curve::{LEVEL_MAX_DEFAULT, resolve_writable_ceiling};
use omenmon_core::hw::fan_program::FanProgramRunner;
use omenmon_core::hw::pawnio::inspect_pawnio_installation;
use omenmon_core::hw::platform::Platform;
use omenmon_core::hw::preset::TempPolicy;
use omenmon_core::hw::traits::{
    BiosClient, Clock, EcIo, PowerStatus, PowerStatusSource, SystemClock, TaskKind,
    TaskSchedulerBackend, Win32PowerStatusSource, WmiSysInfo,
};
use omenmon_core::hw::wmi_info::WmiInfo;
use omenmon_core::ipc::pipe::FanDataPipeServer;
use omenmon_core::os::display::{DisplayController, Win32DisplayController, is_process_elevated};
use omenmon_core::os::task_scheduler::{
    Win32TaskScheduler, check_task_path_safety, query_single_task_enabled,
};
use omenmon_core::os::updater::{
    NetworkPolicy, StagedUpdateResult, UpdateCheckOutcome, UpdateError, UpdateProgress,
    UpdateReleaseInfo, UpdateTransport, UpdaterService, WinHttpUpdateTransport,
    current_unix_timestamp, should_auto_check,
};
use omenmon_core::os::wmi_event::{
    DEFAULT_WMI_EVENT_POLL_INTERVAL, Win32WmiEventWatcher, WmiEventKind, WmiEventMultiplexer,
    WmiEventSource, is_omen_key_event,
};
use omenmon_core::{atomic_write_file, split_windows_args};
use std::collections::VecDeque;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tracing::{debug, error, info, warn};
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};

const CF_UNICODETEXT: u32 = 13;
const EC_REGISTERS_TAB_INDEX: usize = 4;
const TELEMETRY_HISTORY_LEN: usize = 60;

/// Commands accepted by the dedicated MTA `HardwareActor` over an `mpsc` channel.
#[derive(Debug, Clone)]
pub enum ActorCommand {
    /// Updates UI window visibility and active tab so idle/hidden ticks avoid unnecessary EC reads.
    SetUiVisibility {
        visible: bool,
        active_tab: usize,
    },

    SetFanMode(String),
    SetFanMax(bool),
    ToggleFanMax,
    SetFanOff(bool),
    ToggleFanOff,
    /// Manual fan slider percentage (`0..=100%`), scaled safely to `0..=resolve_writable_ceiling`.
    SetManualFanPercent(u8),
    /// Independent manual CPU & GPU fan percentages (`0..=100%`), each scaled safely to
    /// `0..=resolve_writable_ceiling`.
    SetManualFanPercents {
        cpu: u8,
        gpu: u8,
    },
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
    ApplyHexColors(String),
    SetBacklight(bool),
    ToggleBacklight,
    ApplyColorPreset(String),
    SaveColorPreset {
        name: String,
        spec: String,
    },
    DeleteColorPreset(String),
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
        plgpu: u8,
    },
    SetMemoryXmp(bool),
    SetIdle(bool),
    SetDisplayRefreshRate(u32),
    SetDisplayRefreshRateHigh,
    SetDisplayRefreshRateLow,
    ToggleDisplayRefreshRate,
    ReloadColorSettings,
    RestartSystem,
    SetDisplayOff,
    SetBatteryCare {
        limit: BatteryCareLimit,
        password: Option<String>,
    },
    SetAdaptiveBatteryExtender {
        enabled: bool,
        password: Option<String>,
    },

    UpdateSettings(SettingsUpdate),
    SetUiUpdateInterval(u32),
    SetShowAllSensors(bool),
    SetAdvancedMode(bool),
    ResetSafeDefaults,
    ClearWarning,
    SetSensorUse {
        name: String,
        enabled: bool,
    },
    SetTaskScheduler {
        kind: TaskKind,
        enabled: bool,
    },

    RefreshEcDump,
    SetEcDumpPaused(bool),
    EcReadByte(u8),
    EcWriteByte {
        reg: u8,
        val: u8,
    },

    StartAutoCal,
    CancelAutoCal,
    RunAutoDetectUnknownModel,
    RecheckPawnIo,

    PowerEvent(PowerEvent),
    WmiEvent(WmiEventKind),
    TriggerOmenKey,
    EmitNotification {
        title: String,
        body: String,
        is_warning: bool,
    },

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
    SaveCurrentDiagToPath(PathBuf),

    SetNetworkOfflineMode(bool),
    CheckForUpdates {
        manual: bool,
    },
    DownloadAndInstallUpdate,
    CancelUpdate,
    SkipUpdateVersion(String),
    UpdateCheckCompleted {
        generation: u64,
        manual: bool,
        outcome: std::result::Result<UpdateCheckOutcome, UpdateError>,
    },
    UpdateDownloadProgress {
        generation: u64,
        progress: UpdateProgress,
    },
    UpdateInstallCompleted {
        generation: u64,
        outcome: std::result::Result<StagedUpdateResult, UpdateError>,
    },

    ForcePoll,
    Shutdown,
}

/// Adapter letting `UpdaterService<T>` wrap a dynamically dispatched `Arc<dyn UpdateTransport>`.
struct ArcUpdateTransport(Arc<dyn UpdateTransport>);

impl UpdateTransport for ArcUpdateTransport {
    fn get_bytes(
        &self,
        url: &str,
        accept: &str,
        policy: NetworkPolicy,
        max_bytes: usize,
        cancel: &AtomicBool,
        on_progress: &mut dyn FnMut(u64, Option<u64>),
    ) -> std::result::Result<Vec<u8>, UpdateError> {
        self.0
            .get_bytes(url, accept, policy, max_bytes, cancel, on_progress)
    }
}

/// Formats the Thermal Panic engagement title and body honoring `TemperatureUseFahrenheit`
/// (`°C` vs `°F`) and `<Messages>` overrides from `OmenMon.xml`.
pub fn format_thermal_panic_message(
    hot_c: u8,
    threshold_c: u8,
    use_fahrenheit: bool,
    cfg: &AppConfig,
) -> (String, String) {
    let title = localized_msg(cfg, "ThermalPanicTitle", "OmenMon — Thermal Panic").to_string();
    let body = if use_fahrenheit {
        format!(
            "THERMAL PANIC ACTIVE: {}°F exceeded {}°F threshold — maximum cooling engaged.",
            celsius_to_fahrenheit(hot_c),
            celsius_to_fahrenheit(threshold_c)
        )
    } else {
        format!(
            "THERMAL PANIC ACTIVE: {}°C exceeded {}°C threshold — maximum cooling engaged.",
            hot_c, threshold_c
        )
    };
    (title, body)
}

fn default_update_status_text(cfg: &AppConfig) -> String {
    if cfg.network_offline_mode {
        "Offline Mode active — all outbound internet access is blocked.".into()
    } else if cfg.auto_update_enabled {
        "Automatic update checks are enabled.".into()
    } else {
        "Automatic update checks are off.".into()
    }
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
    pub update_transport: Option<Arc<dyn UpdateTransport>>,
    pub current_exe_override: Option<PathBuf>,
    pub startup_auto_check_delay: Duration,
}

struct LiveCoreInit {
    platform: Platform,
    bios_init_error: Option<String>,
    ec_init_error: Option<String>,
    wmi: Option<Arc<dyn WmiSysInfo>>,
    config: AppConfig,
    config_path: Option<PathBuf>,
    autocal_path: Option<PathBuf>,
}

impl ActorDeps {
    /// Connects fast core platform reusing an already-loaded `AppConfig` and a SINGLE
    /// `WmiInfo::connect()` session (eliminates 3x `OmenMon.xml` parsing & duplicate WMI connects).
    fn connect_live_core(config: AppConfig) -> LiveCoreInit {
        let config_path = resolve_default_config_path().map(|resolved| resolved.path);
        let autocal_path = AutoCalStore::default_sidecar_path();

        let wmi_live = WmiInfo::connect().ok();
        let product_id = wmi_live
            .as_ref()
            .and_then(|w| w.get_baseboard().ok())
            .map(|b| b.product)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "?".into());

        let (bios, bios_init_error) = match BiosSession::connect_with_board_id(&product_id) {
            Ok(b) => (Some(Arc::new(b) as Arc<dyn BiosClient>), None),
            Err(e) => (None, Some(e.to_string())),
        };
        let timing = EcTimingConfig::from_app_config(&config);
        let (ec, ec_init_error) = match EmbeddedController::open_with_timing(timing) {
            Ok(e) => (Some(Arc::new(e) as Arc<dyn EcIo>), None),
            Err(e) => (None, Some(e.to_string())),
        };

        let platform = Platform::from_config_and_interfaces(
            product_id,
            &config,
            bios,
            ec,
            autocal_path.as_deref(),
        );
        let wmi = wmi_live.map(|w| Arc::new(w) as Arc<dyn WmiSysInfo>);

        LiveCoreInit {
            platform,
            bios_init_error,
            ec_init_error,
            wmi,
            config,
            config_path,
            autocal_path,
        }
    }

    /// Completes the slower BatteryCare/TaskScheduler/Display dependencies reusing `wmi`.
    fn finish_live_deps(core: LiveCoreInit) -> (Self, Option<String>, Option<String>) {
        let battery_care: Option<Arc<dyn BatteryCareClient>> = WmiBatteryCareClient::connect()
            .ok()
            .map(|c| Arc::new(c) as Arc<dyn BatteryCareClient>);
        let display: Arc<dyn DisplayController> = Arc::new(Win32DisplayController::new());
        let task_scheduler: Option<Arc<dyn TaskSchedulerBackend>> = Win32TaskScheduler::new()
            .ok()
            .map(|s| Arc::new(s) as Arc<dyn TaskSchedulerBackend>);

        let poll_ms = core.config.update_monitor_interval_ms.clamp(
            MIN_UPDATE_MONITOR_INTERVAL_MS,
            MAX_UPDATE_MONITOR_INTERVAL_MS,
        ) as u64;
        let deps = Self {
            platform: core.platform,
            config: core.config,
            config_path: core.config_path,
            autocal_path: core.autocal_path,
            battery_care,
            display,
            task_scheduler,
            wmi: core.wmi,
            power_source: Arc::new(Win32PowerStatusSource),
            exec_state: Arc::new(Win32ExecutionStateBackend),
            clock: Arc::new(SystemClock),
            fan_data_pipe_name: None,
            poll_interval: Duration::from_millis(poll_ms),
            autocal_sweep_config: None,
            update_transport: Some(Arc::new(WinHttpUpdateTransport::new())),
            current_exe_override: None,
            startup_auto_check_delay: Duration::from_secs(5),
        };
        (deps, core.bios_init_error, core.ec_init_error)
    }
}

fn build_preliminary_snapshot(
    platform: &Platform,
    config: &AppConfig,
    bios_init_error: Option<&str>,
    ec_init_error: Option<&str>,
) -> MonitorSnapshot {
    let board_id = if platform.product_id.trim().is_empty() {
        "?".to_string()
    } else {
        platform.product_id.clone()
    };
    let unknown_model = board_id != "?" && config.find_model(&board_id).is_none();
    let configured_max = config.fan_level_max.min(LEVEL_MAX_DEFAULT as u16) as u8;
    let fan_writable_ceiling = resolve_writable_ceiling(&platform.preset, configured_max);
    let temp_policy_label = match platform
        .preset
        .temp_policy
        .unwrap_or(TempPolicy::MaxOfCputAndWmi)
    {
        TempPolicy::EcOnly => "CPU Package (EC Sensor)".to_string(),
        TempPolicy::BiosOnly => "CPU Package (BIOS Sensor)".to_string(),
        TempPolicy::MaxOfCputAndWmi | TempPolicy::Default => {
            "CPU Package (EC + BIOS Peak)".to_string()
        }
    };
    let color_preset_names = config.color_presets.keys().cloned().collect();
    let fan_program_names = config.fan_programs.keys().cloned().collect();
    let fan_programs = config.fan_programs.values().cloned().collect();
    let mut color_table = ColorTable::default();
    if let Some(default_spec) = config.color_presets.get("DefaultApp")
        && let Some(zones) = parse_color_preset(default_spec)
    {
        color_table.zones = zones;
    }

    MonitorSnapshot {
        board_id,
        preset_display_name: platform.preset.display_name.clone(),
        temp_policy_label,
        unknown_model,
        is_admin: is_process_elevated(),
        ec_available: platform.ec.is_some(),
        bios_available: platform.bios.is_some(),
        ec_init_error: platform
            .ec_init_error()
            .or(ec_init_error)
            .map(str::to_string),
        bios_init_error: platform
            .bios_init_error()
            .or(bios_init_error)
            .map(str::to_string),
        has_max_fan_freeze: platform.has_max_fan_freeze(),
        is_transcend_14: platform.is_transcend_14(),
        fan_writable_ceiling,
        fan_program_names,
        fan_programs,
        color_table,
        color_preset_names,
        config: Arc::new(config.clone()),
        status_message: "Hardware detected; loading WMI & telemetry...".into(),
        update: UpdateUiState {
            status_text: default_update_status_text(config),
            ..UpdateUiState::default()
        },
        update_seq: 1,
        ..MonitorSnapshot::default()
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
    wmi_stop: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
    wmi_bridge: Mutex<Option<JoinHandle<()>>>,
}

impl HardwareActor {
    /// Spawns the production `HardwareActor` on a dedicated MTA thread, wiring live
    /// `Win32WmiEventWatcher` subscriptions (gracefully skipped when WMI is unavailable).
    pub fn spawn<F>(on_snapshot: F) -> Self
    where
        F: Fn(MonitorSnapshot) + Send + Sync + 'static,
    {
        Self::spawn_with_config(AppConfig::load_or_default(), on_snapshot)
    }

    /// Spawns the production `HardwareActor` reusing an already-loaded `AppConfig` so
    /// `OmenMon.xml` is only parsed once on startup.
    pub fn spawn_with_config<F>(initial_config: AppConfig, on_snapshot: F) -> Self
    where
        F: Fn(MonitorSnapshot) + Send + Sync + 'static,
    {
        let (tx, rx) = mpsc::channel();
        let latest = Arc::new(Mutex::new(MonitorSnapshot::default()));
        let latest_worker = Arc::clone(&latest);
        let cb: SnapshotCallback = Arc::new(on_snapshot);
        let wmi_stop = Arc::new(AtomicBool::new(false));
        let wmi_stop_worker = Arc::clone(&wmi_stop);
        let wmi_reconnect_gen = Arc::new(AtomicU64::new(0));
        let wmi_reconnect_bridge = Arc::clone(&wmi_reconnect_gen);
        let tx_for_wmi = tx.clone();
        let wake_tx = tx.clone();

        let wmi_bridge = thread::Builder::new()
            .name("omenmon-wmi-bridge".into())
            .spawn(move || {
                let com_init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                let mut sources: Vec<Arc<dyn WmiEventSource>> = Vec::new();
                match Win32WmiEventWatcher::watch_omen_key() {
                    Ok(w) => sources.push(Arc::new(w)),
                    Err(e) => debug!("OMEN key WMI event watcher unavailable: {}", e),
                }
                match Win32WmiEventWatcher::watch_mux_state() {
                    Ok(w) => sources.push(Arc::new(w)),
                    Err(e) => debug!("InternalMuxState WMI event watcher unavailable: {}", e),
                }
                if !sources.is_empty() {
                    forward_wmi_events(
                        sources,
                        wmi_stop_worker,
                        wmi_reconnect_bridge,
                        tx_for_wmi,
                        DEFAULT_WMI_EVENT_POLL_INTERVAL,
                    );
                }
                if com_init.is_ok() {
                    unsafe {
                        CoUninitialize();
                    }
                }
            })
            .ok();

        let worker = match thread::Builder::new()
            .name("omenmon-hw-actor".into())
            .spawn(move || {
                let com_init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                let core = ActorDeps::connect_live_core(initial_config);
                let prelim = build_preliminary_snapshot(
                    &core.platform,
                    &core.config,
                    core.bios_init_error.as_deref(),
                    core.ec_init_error.as_deref(),
                );
                *latest_worker.lock().unwrap_or_else(|e| e.into_inner()) = prelim.clone();
                cb(prelim);

                let (deps, bios_err, ec_err) = ActorDeps::finish_live_deps(core);
                run_actor_loop_inner(
                    deps,
                    rx,
                    wake_tx,
                    wmi_reconnect_gen,
                    latest_worker,
                    cb,
                    true,
                    bios_err,
                    ec_err,
                );
                if com_init.is_ok() {
                    unsafe {
                        CoUninitialize();
                    }
                }
            }) {
            Ok(h) => Some(h),
            Err(e) => {
                error!("Failed to spawn HardwareActor worker thread: {}", e);
                None
            }
        };

        Self {
            tx,
            latest,
            wmi_stop,
            worker: Mutex::new(worker),
            wmi_bridge: Mutex::new(wmi_bridge),
        }
    }

    /// Spawns `HardwareActor` with explicitly injected mockable dependencies for headless tests.
    pub fn spawn_with_deps<F>(deps: ActorDeps, on_snapshot: F) -> Self
    where
        F: Fn(MonitorSnapshot) + Send + Sync + 'static,
    {
        Self::spawn_with_deps_and_wmi(deps, Vec::new(), on_snapshot)
    }

    /// Spawns `HardwareActor` with injected dependencies and mockable `WmiEventSource`s.
    pub fn spawn_with_deps_and_wmi<F>(
        deps: ActorDeps,
        wmi_sources: Vec<Arc<dyn WmiEventSource>>,
        on_snapshot: F,
    ) -> Self
    where
        F: Fn(MonitorSnapshot) + Send + Sync + 'static,
    {
        let (tx, rx) = mpsc::channel();
        let latest = Arc::new(Mutex::new(MonitorSnapshot::default()));
        let latest_worker = Arc::clone(&latest);
        let cb: SnapshotCallback = Arc::new(on_snapshot);
        let wmi_stop = Arc::new(AtomicBool::new(false));
        let wmi_reconnect_gen = Arc::new(AtomicU64::new(0));
        let wake_tx = tx.clone();

        let wmi_bridge = if wmi_sources.is_empty() {
            None
        } else {
            let stop_flag = Arc::clone(&wmi_stop);
            let reconnect_bridge = Arc::clone(&wmi_reconnect_gen);
            let tx_clone = tx.clone();
            thread::Builder::new()
                .name("omenmon-wmi-bridge-test".into())
                .spawn(move || {
                    forward_wmi_events(
                        wmi_sources,
                        stop_flag,
                        reconnect_bridge,
                        tx_clone,
                        Duration::from_millis(10),
                    );
                })
                .ok()
        };

        let worker = match thread::Builder::new()
            .name("omenmon-hw-actor-test".into())
            .spawn(move || {
                let com_init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                run_actor_loop(deps, rx, wake_tx, wmi_reconnect_gen, latest_worker, cb);
                if com_init.is_ok() {
                    unsafe {
                        CoUninitialize();
                    }
                }
            }) {
            Ok(h) => Some(h),
            Err(e) => {
                error!("Failed to spawn test HardwareActor worker thread: {}", e);
                None
            }
        };

        Self {
            tx,
            latest,
            wmi_stop,
            worker: Mutex::new(worker),
            wmi_bridge: Mutex::new(wmi_bridge),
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

    /// Requests a graceful shutdown and joins the MTA worker and WMI bridge threads.
    pub fn shutdown(&self) {
        self.wmi_stop.store(true, Ordering::SeqCst);
        let _ = self.tx.send(ActorCommand::Shutdown);
        if let Some(handle) = self
            .wmi_bridge
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = handle.join();
        }
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

impl Drop for HardwareActor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn forward_wmi_events(
    sources: Vec<Arc<dyn WmiEventSource>>,
    stop: Arc<AtomicBool>,
    reconnect_gen: Arc<AtomicU64>,
    tx: Sender<ActorCommand>,
    poll_interval: Duration,
) {
    let mux = WmiEventMultiplexer::start(sources, poll_interval);
    let mut seen_gen = 0u64;
    while !stop.load(Ordering::Acquire) {
        let cur_gen = reconnect_gen.load(Ordering::Acquire);
        if cur_gen != seen_gen {
            seen_gen = cur_gen;
            mux.trigger_reconnect();
        }
        if let Some(ev) = mux.recv_timeout(poll_interval)
            && tx.send(ActorCommand::WmiEvent(ev)).is_err()
        {
            break;
        }
    }
    mux.stop();
}

/// Per-tick cached wrapper around `PowerStatusSource` so `AcFlickerGuard`, `BatteryGlitchGuard`,
/// `PowerPolicy`, and `ActorRuntime` share a SINGLE `GetSystemPowerStatus` Win32 call per tick.
struct TickCachedPowerSource {
    inner: Arc<dyn PowerStatusSource>,
    cached: Mutex<Option<PowerStatus>>,
}

impl TickCachedPowerSource {
    fn new(inner: Arc<dyn PowerStatusSource>) -> Arc<Self> {
        let initial = inner.power_status().ok();
        Arc::new(Self {
            inner,
            cached: Mutex::new(initial),
        })
    }

    fn refresh(&self) -> Option<PowerStatus> {
        let live = self.inner.power_status().ok();
        *self.cached.lock().unwrap_or_else(|e| e.into_inner()) = live;
        live
    }
}

impl PowerStatusSource for TickCachedPowerSource {
    fn power_status(&self) -> omenmon_core::error::Result<PowerStatus> {
        if let Some(st) = *self.cached.lock().unwrap_or_else(|e| e.into_inner()) {
            return Ok(st);
        }
        let live = self.inner.power_status()?;
        *self.cached.lock().unwrap_or_else(|e| e.into_inner()) = Some(live);
        Ok(live)
    }
}

/// Completion payloads returned from off-actor background worker threads (`SetTaskScheduler`,
/// `GenerateDiagReport`, `GenerateProbeReport`, `SetBatteryCare`, `SetGpuPower`).
enum BgJobResult {
    AllTasksQueried(TaskStatuses),
    SingleTaskUpdated {
        kind: TaskKind,
        requested_enabled: bool,
        outcome: Result<bool, String>,
    },
    BatteryCareUpdated {
        limit: BatteryCareLimit,
        outcome: Result<Option<bool>, String>,
    },
    AdaptiveExtenderUpdated {
        enabled: bool,
        outcome: Result<(), String>,
    },
    GpuPowerUpdated {
        level_label: String,
        outcome: Result<(), String>,
    },
    DiagGenerated {
        title: String,
        markdown: String,
        is_probe: bool,
        status: String,
        warning: Option<String>,
        notification: Option<(String, String, bool)>,
    },
}

fn make_fan_runner_config(cfg: &AppConfig) -> AppConfig {
    let mut runner_cfg = cfg.clone();
    // Single BIOS heartbeat authority lives in `PowerPolicy::tick()`; disable duplicate
    // heartbeat timer inside `FanProgramRunner` so BIOS isn't pinged twice.
    runner_cfg.bios_heartbeat_interval_ms = 0;
    runner_cfg
}

struct AutoCalFinishNotifier {
    finished: Arc<AtomicBool>,
    wake_tx: Sender<ActorCommand>,
}

impl Drop for AutoCalFinishNotifier {
    fn drop(&mut self) {
        self.finished.store(true, Ordering::SeqCst);
        let _ = self.wake_tx.send(ActorCommand::ForcePoll);
    }
}

fn push_ring_u8(buf: &mut VecDeque<u8>, value: u8) {
    if buf.len() >= TELEMETRY_HISTORY_LEN {
        buf.pop_front();
    }
    buf.push_back(value);
}

fn push_ring_u16(buf: &mut VecDeque<u16>, value: u16) {
    if buf.len() >= TELEMETRY_HISTORY_LEN {
        buf.pop_front();
    }
    buf.push_back(value);
}

fn is_medium_bios_poll_due(
    live_mode: bool,
    last_medium_poll: Option<Instant>,
    now: Instant,
) -> bool {
    !live_mode
        || last_medium_poll
            .is_none_or(|last| now.saturating_duration_since(last) >= Duration::from_millis(1000))
}

struct ActorRuntime {
    platform: Platform,
    bios_init_error: Option<String>,
    ec_init_error: Option<String>,
    config: AppConfig,
    config_arc: Arc<AppConfig>,
    config_path: Option<PathBuf>,
    autocal_path: Option<PathBuf>,
    fan_runner: FanProgramRunner,
    policy: PowerPolicy,
    fan_pipe: FanDataPipeServer,
    battery_care: Option<Arc<dyn BatteryCareClient>>,
    display: Arc<dyn DisplayController>,
    task_scheduler: Option<Arc<dyn TaskSchedulerBackend>>,
    wmi: Option<Arc<dyn WmiSysInfo>>,
    power_cache: Arc<TickCachedPowerSource>,
    clock: Arc<dyn Clock>,
    autocal_sweep_config: Option<SweepConfig>,

    live_mode: bool,
    use_dynamic_poll_interval: bool,
    initial_poll_interval: Duration,
    fast_repoll_at: Option<Instant>,
    last_medium_poll: Option<Instant>,
    last_slow_poll: Option<Instant>,
    last_ec_dump_at: Option<Instant>,
    last_countdown_maint_at: Option<Instant>,
    last_bios_manual_refresh_at: Option<Instant>,
    last_history_sample_at: Option<Instant>,
    last_bios_temp_c: Option<u8>,
    gpu_temp_observed: bool,

    window_visible: bool,
    active_tab: usize,
    show_all_sensors: bool,
    ec_dump_paused: bool,

    bg_tx: Sender<BgJobResult>,
    bg_rx: Receiver<BgJobResult>,
    wake_tx: Sender<ActorCommand>,
    wmi_reconnect_gen: Arc<AtomicU64>,
    bg_threads: Vec<JoinHandle<()>>,

    // Cached telemetry for low-EC-footprint ticks when hidden
    last_cpu_temp_c: u8,
    last_gpu_temp_c: u8,
    last_max_temp_c: u8,
    last_sensors: Vec<SensorReading>,
    last_cpu_rpm: u16,
    last_gpu_rpm: u16,
    last_fan_levels: (u8, u8),
    last_countdown_secs: Option<u8>,
    history_seq: u64,
    cpu_temp_history: VecDeque<u8>,
    gpu_temp_history: VecDeque<u8>,
    cpu_rpm_history: VecDeque<u16>,
    gpu_rpm_history: VecDeque<u16>,

    product_name: String,
    is_admin: bool,
    color_table: ColorTable,
    color_table_loaded: bool,
    backlight_enabled: bool,
    backlight_brightness: u8,
    kbd_anim_mode: u8,
    kbd_anim_speed: u8,
    kbd_color_supported: bool,
    kbd_backlight_supported: bool,
    kbd_unsupported_reason: Option<String>,
    rgb_sync_seq: u64,
    fan_mode_label: String,
    is_fan_max: bool,
    is_fan_off: bool,
    manual_fan_percent: u8,
    manual_cpu_percent: u8,
    manual_gpu_percent: u8,
    manual_target_levels: Option<(u8, u8)>,
    manual_override_active: bool,
    max_fan_suspended_program: bool,
    adapter_status: AdapterStatus,
    throttling: Throttling,
    gpu_mode: String,
    gpu_mode_supported: bool,
    gpu_power: String,
    pl1_limit: u8,
    pl4_limit: u8,
    plgpu_limit: u8,
    pawnio_status: PawnIoDriverStatus,
    memory_xmp_enabled: bool,
    memory_xmp_supported: bool,
    idle_enabled: bool,
    display_refresh_rate_hz: u32,
    available_refresh_rates: Vec<u32>,
    battery_care_limit: Option<BatteryCareLimit>,
    battery_care_setting_name: Option<String>,
    adaptive_battery_extender: Option<bool>,
    tasks: TaskStatuses,
    prev_ec_dump: Option<[u8; 256]>,
    ec_dump: [u8; 256],
    ec_diff: [bool; 256],
    ec_dump_seq: u64,
    ec_last_read: Option<(u8, u8)>,
    settings_sync_seq: u64,
    last_warning: Option<String>,
    status_message: String,
    diag_markdown: String,
    diag_title: String,
    diag_is_probe: bool,

    notification_seq: u64,
    notification_title: String,
    notification_body: String,
    notification_is_warning: bool,

    ui_action_seq: u64,
    pending_ui_action: Option<UiAction>,

    autocal_state: Arc<Mutex<AutoCalProgress>>,
    autocal_cancel: Arc<AtomicBool>,
    autocal_pending_reload: Arc<AtomicBool>,
    autocal_finished: Arc<AtomicBool>,
    autocal_suspended_program: bool,
    autocal_thread: Option<JoinHandle<()>>,

    update_transport: Option<Arc<dyn UpdateTransport>>,
    current_exe_override: Option<PathBuf>,
    startup_auto_check_delay: Duration,
    actor_started_at: Instant,
    last_auto_check_attempt_at: Option<Instant>,
    update_state: UpdateUiState,
    update_seq: u64,
    pending_release: Option<UpdateReleaseInfo>,
    update_cancel: Arc<AtomicBool>,
    update_op_gen: u64,
    update_threads: Vec<JoinHandle<()>>,
}

impl ActorRuntime {
    #[allow(clippy::too_many_arguments)]
    fn new(
        deps: ActorDeps,
        live_mode: bool,
        wake_tx: Sender<ActorCommand>,
        wmi_reconnect_gen: Arc<AtomicU64>,
        bios_init_error: Option<String>,
        ec_init_error: Option<String>,
    ) -> Self {
        let power_cache = TickCachedPowerSource::new(Arc::clone(&deps.power_source));
        let mut policy = PowerPolicy::with_backends(
            &deps.config,
            Arc::clone(&power_cache) as Arc<dyn PowerStatusSource>,
            Arc::clone(&deps.clock),
            Arc::clone(&deps.exec_state),
        );
        if let Some(ref bios) = deps.platform.bios {
            policy = policy.with_bios(Arc::clone(bios));
        }

        let fan_runner = FanProgramRunner::new(
            make_fan_runner_config(&deps.config),
            Arc::clone(&deps.clock),
        );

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

        let is_admin = is_process_elevated();

        let mut color_table = ColorTable::default();
        if let Some(default_spec) = deps.config.color_presets.get("DefaultApp")
            && let Some(zones) = parse_color_preset(default_spec)
        {
            color_table.zones = zones;
        }

        let mut color_table_loaded = false;
        let mut backlight_enabled = true;
        let mut kbd_color_supported = false;
        let mut kbd_backlight_supported = false;
        let mut kbd_unsupported_reason = None;
        let mut gpu_mode = "Hybrid".to_string();
        let mut gpu_power = deps.config.gpu_power_default.clone();
        let mut is_fan_max = false;
        let mut pl4_limit = 115u8;
        let mut plgpu_limit = 45u8;
        let mut adapter_status = AdapterStatus::NotSupported;
        let mut throttling = Throttling::Unknown;
        let mut memory_xmp_supported = false;

        let gpu_mode_supported = deps.platform.is_gpu_mode_supported();

        if let Some(ref bios) = deps.platform.bios {
            kbd_backlight_supported = bios.has_backlight().unwrap_or(false);
            if deps.platform.is_transcend_14() {
                kbd_color_supported = false;
                kbd_unsupported_reason = Some(
                    "4-zone RGB color controls are disabled on Omen Transcend 14 (8E41) for firmware freeze safety."
                        .into(),
                );
            } else {
                kbd_color_supported = bios.has_kbd_color_support().unwrap_or(false);
                if !kbd_color_supported {
                    kbd_unsupported_reason = Some(
                        "4-zone BIOS RGB control is unavailable on this keyboard (Per-Key RGB or single-color backlight)."
                            .into(),
                    );
                }
                if kbd_color_supported
                    && let Ok(table) = bios.get_color_table()
                    && table.zone_count > 0
                {
                    color_table = table;
                    color_table_loaded = true;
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
            }
            if let Ok(bl) = bios.get_backlight() {
                backlight_enabled = bl.is_on();
            }
            if let Ok(gm) = bios.get_gpu_mode() {
                gpu_mode = format!("{:?}", gm);
            }
            if let Ok(mf) = bios.get_max_fan() {
                is_fan_max = mf;
            }
            if let Ok(sys) = bios.get_system_data() {
                if sys.default_cpu_power_limit4 > 0 {
                    pl4_limit = sys.default_cpu_power_limit4;
                }
                if sys.default_cpu_power_limit_with_gpu > 0 {
                    plgpu_limit = sys.default_cpu_power_limit_with_gpu;
                }
            }
            if let Ok(ad) = bios.get_adapter() {
                adapter_status = ad;
            }
            if let Ok(th) = bios.get_throttling() {
                throttling = th;
            }
            memory_xmp_supported = bios.has_memory_overclock().map(|v| v != 0).unwrap_or(false);
        } else {
            kbd_unsupported_reason = Some("BIOS WMI interface unavailable.".into());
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

        // Single-pass WMI query for all 3 Battery Care fields (1 enumeration instead of 3!)
        let bc_snap = deps
            .battery_care
            .as_ref()
            .and_then(|bc| bc.get_status_snapshot().ok())
            .unwrap_or_default();
        let battery_care_limit = bc_snap.limit;
        let battery_care_setting_name = bc_snap.detected_setting_name;
        let adaptive_battery_extender = bc_snap.adaptive_battery_extender;

        let tasks = if live_mode {
            TaskStatuses::default()
        } else {
            query_all_task_statuses(deps.task_scheduler.as_deref())
        };

        let resolved_ec_err = deps
            .platform
            .ec_init_error()
            .map(str::to_string)
            .or(ec_init_error);
        let resolved_bios_err = deps
            .platform
            .bios_init_error()
            .map(str::to_string)
            .or(bios_init_error);

        let pawnio_status = if live_mode {
            PawnIoDriverStatus::from_load_state(&inspect_pawnio_installation())
        } else {
            PawnIoDriverStatus::from_ec_availability(
                deps.platform.ec.is_some(),
                resolved_ec_err.as_deref(),
            )
        };

        let initial_status = if deps.platform.ec.is_some() && deps.platform.bios.is_some() {
            "Hardware operating normally.".to_string()
        } else if let Some(ref ec_err) = resolved_ec_err {
            format!("EC unavailable: {}", ec_err)
        } else if deps.platform.bios.is_some() {
            "BIOS connected; EC direct I/O unavailable (install PawnIO and run as Administrator)."
                .to_string()
        } else if let Some(ref bios_err) = resolved_bios_err {
            format!("BIOS unavailable: {}", bios_err)
        } else {
            "Hardware interfaces limited (running in simulation/non-HP mode).".to_string()
        };

        let (bg_tx, bg_rx) = mpsc::channel();
        let config_arc = Arc::new(deps.config.clone());
        let initial_poll_interval = deps.poll_interval.max(Duration::from_millis(50));
        let gpu_temp_observed = deps.platform.has_observed_gpu_temperature();
        let actor_started_at = deps.clock.now();
        let initial_update_state = UpdateUiState {
            status_text: default_update_status_text(&deps.config),
            ..UpdateUiState::default()
        };

        let mut rt = Self {
            platform: deps.platform,
            bios_init_error: resolved_bios_err,
            ec_init_error: resolved_ec_err,
            config: deps.config,
            config_arc,
            config_path: deps.config_path,
            autocal_path: deps.autocal_path,
            fan_runner,
            policy,
            fan_pipe,
            battery_care: deps.battery_care,
            display: deps.display,
            task_scheduler: deps.task_scheduler,
            wmi: deps.wmi,
            power_cache,
            clock: deps.clock,
            autocal_sweep_config: deps.autocal_sweep_config,

            live_mode,
            use_dynamic_poll_interval: live_mode,
            initial_poll_interval,
            fast_repoll_at: None,
            last_medium_poll: None,
            last_slow_poll: None,
            last_ec_dump_at: None,
            last_countdown_maint_at: None,
            last_bios_manual_refresh_at: None,
            last_history_sample_at: None,
            last_bios_temp_c: None,
            gpu_temp_observed,

            window_visible: true,
            active_tab: 0,
            show_all_sensors: false,
            ec_dump_paused: false,

            bg_tx,
            bg_rx,
            wake_tx,
            wmi_reconnect_gen,
            bg_threads: Vec::new(),

            last_cpu_temp_c: 0,
            last_gpu_temp_c: 0,
            last_max_temp_c: 0,
            last_sensors: Vec::new(),
            last_cpu_rpm: 0,
            last_gpu_rpm: 0,
            last_fan_levels: (0, 0),
            last_countdown_secs: None,
            history_seq: 0,
            cpu_temp_history: VecDeque::with_capacity(TELEMETRY_HISTORY_LEN),
            gpu_temp_history: VecDeque::with_capacity(TELEMETRY_HISTORY_LEN),
            cpu_rpm_history: VecDeque::with_capacity(TELEMETRY_HISTORY_LEN),
            gpu_rpm_history: VecDeque::with_capacity(TELEMETRY_HISTORY_LEN),

            product_name,
            is_admin,
            color_table,
            color_table_loaded,
            backlight_enabled,
            backlight_brightness: 100,
            kbd_anim_mode: 0,
            kbd_anim_speed: 50,
            kbd_color_supported,
            kbd_backlight_supported,
            kbd_unsupported_reason,
            rgb_sync_seq: 0,
            fan_mode_label,
            is_fan_max,
            is_fan_off: false,
            manual_fan_percent: 0,
            manual_cpu_percent: 0,
            manual_gpu_percent: 0,
            manual_target_levels: None,
            manual_override_active: false,
            max_fan_suspended_program: false,
            adapter_status,
            throttling,
            gpu_mode,
            gpu_mode_supported,
            gpu_power,
            pl1_limit: 65,
            pl4_limit,
            plgpu_limit,
            pawnio_status,
            memory_xmp_enabled: false,
            memory_xmp_supported,
            idle_enabled: false,
            display_refresh_rate_hz,
            available_refresh_rates,
            battery_care_limit,
            battery_care_setting_name,
            adaptive_battery_extender,
            tasks,
            prev_ec_dump: None,
            ec_dump: [0u8; 256],
            ec_diff: [false; 256],
            ec_dump_seq: 0,
            ec_last_read: None,
            settings_sync_seq: 1,
            last_warning: None,
            status_message: initial_status,
            diag_markdown: String::new(),
            diag_title: String::new(),
            diag_is_probe: false,

            notification_seq: 0,
            notification_title: String::new(),
            notification_body: String::new(),
            notification_is_warning: false,

            ui_action_seq: 0,
            pending_ui_action: None,

            autocal_state: Arc::new(Mutex::new(AutoCalProgress::default())),
            autocal_cancel: Arc::new(AtomicBool::new(false)),
            autocal_pending_reload: Arc::new(AtomicBool::new(false)),
            autocal_finished: Arc::new(AtomicBool::new(false)),
            autocal_suspended_program: false,
            autocal_thread: None,

            update_transport: deps.update_transport,
            current_exe_override: deps.current_exe_override,
            startup_auto_check_delay: deps.startup_auto_check_delay,
            actor_started_at,
            last_auto_check_attempt_at: None,
            update_state: initial_update_state,
            update_seq: 1,
            pending_release: None,
            update_cancel: Arc::new(AtomicBool::new(false)),
            update_op_gen: 0,
            update_threads: Vec::new(),
        };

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

    fn push_notification(
        &mut self,
        title: impl Into<String>,
        body: impl Into<String>,
        is_warning: bool,
    ) {
        self.notification_seq = self.notification_seq.saturating_add(1);
        self.notification_title = title.into();
        self.notification_body = body.into();
        self.notification_is_warning = is_warning;
    }

    fn push_ui_action(&mut self, action: UiAction) {
        self.ui_action_seq = self.ui_action_seq.saturating_add(1);
        self.pending_ui_action = Some(action);
    }

    fn sync_fan_runner_config(&mut self) {
        *self.fan_runner.config_mut() = make_fan_runner_config(&self.config);
    }

    fn persist_config(&mut self) -> Result<PathBuf, String> {
        self.config_arc = Arc::new(self.config.clone());
        let target_path = self
            .config_path
            .clone()
            .or_else(|| resolve_default_config_path().map(|r| r.path));
        let res = match &target_path {
            Some(path) => self.config.save_to_path(path),
            None => self.config.save(),
        };
        match res {
            Ok(()) => Ok(target_path.unwrap_or_else(|| PathBuf::from("OmenMon.xml"))),
            Err(e) => {
                let path_label = target_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "OmenMon.xml".into());
                let prefix = localized_msg(
                    &self.config,
                    "ErrConfigSave",
                    "Failed to save configuration data",
                );
                let msg = format!("{} ({}): {}", prefix, path_label, e);
                self.set_warning(msg.clone());
                self.status_message = msg.clone();
                Err(msg)
            }
        }
    }

    fn schedule_fast_repoll(&mut self) {
        if self.live_mode {
            self.fast_repoll_at = Some(Instant::now() + Duration::from_millis(75));
        }
    }

    fn current_poll_interval(&self) -> Duration {
        let base = if self.use_dynamic_poll_interval {
            Duration::from_millis(self.config.update_monitor_interval_ms.clamp(
                MIN_UPDATE_MONITOR_INTERVAL_MS,
                MAX_UPDATE_MONITOR_INTERVAL_MS,
            ) as u64)
        } else {
            self.initial_poll_interval
        };

        if !self.window_visible && self.use_dynamic_poll_interval {
            let holding_manual_levels = self.manual_override_active
                || (self.is_fan_max && self.platform.has_max_fan_freeze());
            let needs_fast_background =
                self.fan_runner.is_enabled() || self.fan_pipe.client_count() > 0;
            if !needs_fast_background {
                let mut tray_floor =
                    Duration::from_secs(u64::from(self.config.update_icon_interval).max(1));
                if holding_manual_levels {
                    tray_floor = tray_floor.min(Duration::from_secs(5));
                }
                return base.max(tray_floor);
            }
        }

        base
    }

    fn next_recv_timeout(&mut self) -> Duration {
        let base = self.current_poll_interval();
        if let Some(target) = self.fast_repoll_at {
            let now = Instant::now();
            if now >= target {
                self.fast_repoll_at = None;
                return Duration::from_millis(1);
            }
            let remaining = target.saturating_duration_since(now);
            if remaining < base {
                return remaining;
            }
        }
        base
    }

    fn spawn_bg_job<F>(&mut self, name: &str, job: F)
    where
        F: FnOnce() -> BgJobResult + Send + 'static,
    {
        // Prune completed background handles so the vector stays tiny.
        self.bg_threads.retain(|h| !h.is_finished());

        let bg_tx = self.bg_tx.clone();
        let wake_tx = self.wake_tx.clone();
        if let Ok(handle) = thread::Builder::new().name(name.into()).spawn(move || {
            let com_init = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let res = job();
            let _ = bg_tx.send(res);
            let _ = wake_tx.send(ActorCommand::ForcePoll);
            if com_init.is_ok() {
                unsafe {
                    CoUninitialize();
                }
            }
        }) {
            self.bg_threads.push(handle);
        }
    }

    fn clone_platform_for_diag(&self) -> Platform {
        Platform::with_interfaces(
            self.platform.product_id.clone(),
            self.platform.preset.clone(),
            self.platform.bios.clone(),
            self.platform.ec.clone(),
            self.platform.sensors.clone(),
            self.platform.fan_rpm_sources,
            self.platform.fan_level_use_ec,
            self.platform.fan_level_need_manual,
        )
    }

    fn apply_single_task_status(&mut self, kind: TaskKind, is_enabled: bool) {
        match kind {
            TaskKind::Gui => self.tasks.gui_enabled = is_enabled,
            TaskKind::Key => self.tasks.key_enabled = is_enabled,
            TaskKind::Mux => self.tasks.mux_enabled = is_enabled,
        }
    }

    fn drain_bg_results(&mut self) -> bool {
        let mut any = false;
        while let Ok(res) = self.bg_rx.try_recv() {
            any = true;
            match res {
                BgJobResult::AllTasksQueried(tasks) => {
                    self.tasks = tasks;
                }
                BgJobResult::SingleTaskUpdated {
                    kind,
                    requested_enabled,
                    outcome,
                } => match outcome {
                    Ok(actual_enabled) => {
                        self.apply_single_task_status(kind, actual_enabled);
                        self.status_message = format!(
                            "Task Scheduler {:?} {}",
                            kind,
                            if requested_enabled {
                                "enabled"
                            } else {
                                "disabled"
                            }
                        );
                        if requested_enabled
                            && let Ok(exe) = std::env::current_exe()
                            && let Some(safety_warn) = check_task_path_safety(&exe)
                        {
                            self.set_warning(safety_warn);
                        } else {
                            self.clear_warning();
                        }
                    }
                    Err(e) => {
                        self.set_warning(format!("Task Scheduler {:?} failed: {}", kind, e));
                    }
                },
                BgJobResult::BatteryCareUpdated { limit, outcome } => match outcome {
                    Ok(abe) => {
                        self.battery_care_limit = Some(limit);
                        self.adaptive_battery_extender = abe;
                        self.status_message = format!("Battery Care limit set to {}", limit);
                        self.clear_warning();
                    }
                    Err(e) => self.set_warning(format!("Battery Care update failed: {}", e)),
                },
                BgJobResult::AdaptiveExtenderUpdated { enabled, outcome } => match outcome {
                    Ok(()) => {
                        self.adaptive_battery_extender = Some(enabled);
                        self.battery_care_limit = Some(if enabled {
                            BatteryCareLimit::Percent80
                        } else {
                            BatteryCareLimit::Percent100
                        });
                        self.status_message = format!(
                            "Adaptive Battery Extender {}",
                            if enabled {
                                "Enabled (~80%)"
                            } else {
                                "Disabled (100%)"
                            }
                        );
                        self.clear_warning();
                    }
                    Err(e) => {
                        self.set_warning(format!("Adaptive Battery Extender failed: {}", e));
                    }
                },
                BgJobResult::GpuPowerUpdated {
                    level_label,
                    outcome,
                } => match outcome {
                    Ok(()) => {
                        self.gpu_power = level_label;
                        self.status_message = format!("GPU power set to {}", self.gpu_power);
                        self.clear_warning();
                        self.schedule_fast_repoll();
                    }
                    Err(e) => self.set_warning(format!("SetGpuPower failed: {}", e)),
                },
                BgJobResult::DiagGenerated {
                    title,
                    markdown,
                    is_probe,
                    status,
                    warning,
                    notification,
                } => {
                    self.diag_title = title;
                    self.diag_markdown = markdown;
                    self.diag_is_probe = is_probe;
                    if let Some(w) = warning {
                        self.set_warning(w);
                    } else {
                        self.status_message = status;
                        self.clear_warning();
                    }
                    if let Some((nt, nb, nw)) = notification {
                        self.push_notification(nt, nb, nw);
                    }
                }
            }
        }
        any
    }

    fn ensure_color_table_loaded(&mut self) {
        if !self.color_table_loaded
            && self.kbd_color_supported
            && let Some(ref bios) = self.platform.bios
            && let Ok(table) = bios.get_color_table()
            && table.zone_count > 0
        {
            self.color_table = table;
            self.color_table_loaded = true;
        }
    }

    fn refresh_ec_dump(&mut self) {
        self.last_ec_dump_at = Some(Instant::now());
        if let Some(ref ec) = self.platform.ec {
            match ec.dump() {
                Ok(dump) => {
                    if self.prev_ec_dump.is_none() {
                        self.prev_ec_dump = Some(dump);
                        self.ec_dump = dump;
                        self.ec_diff = [false; 256];
                        self.ec_dump_seq = self.ec_dump_seq.saturating_add(1);
                    } else if dump != self.ec_dump {
                        let mut diff = [false; 256];
                        for i in 0..256 {
                            diff[i] = self.ec_dump[i] != dump[i];
                        }
                        self.prev_ec_dump = Some(dump);
                        self.ec_dump = dump;
                        self.ec_diff = diff;
                        self.ec_dump_seq = self.ec_dump_seq.saturating_add(1);
                    }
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

    fn handle_autocal_completion(&mut self) {
        self.reload_autocal_if_pending();
        if !self.autocal_finished.swap(false, Ordering::SeqCst) {
            return;
        }
        if let Some(handle) = self.autocal_thread.take() {
            let _ = handle.join();
        }
        if std::mem::take(&mut self.autocal_suspended_program)
            && !self.is_fan_max
            && !self.is_fan_off
            && !self.manual_override_active
        {
            if let Err(e) = self.fan_runner.resume(&self.platform) {
                self.set_warning(format!(
                    "Auto-Calibration finished, but failed to resume fan program: {}",
                    e
                ));
            } else {
                self.status_message = format!(
                    "Auto-Calibration finished; resumed fan program '{}'.",
                    self.fan_runner.name()
                );
            }
        }
    }

    fn cycle_color_presets(&mut self) {
        if !self.kbd_color_supported {
            self.set_warning(
                self.kbd_unsupported_reason.clone().unwrap_or_else(|| {
                    "Keyboard color presets unsupported on this hardware.".into()
                }),
            );
            return;
        }
        if self.config.color_presets.is_empty() {
            return;
        }
        let keys: Vec<String> = self.config.color_presets.keys().cloned().collect();
        let current_hex = format_color_table_hex(&self.color_table);
        let cur_idx = keys.iter().position(|k| {
            self.config
                .color_presets
                .get(k)
                .is_some_and(|v| v.trim().eq_ignore_ascii_case(&current_hex))
        });
        let next_name = match cur_idx {
            Some(i) => keys[(i + 1) % keys.len()].clone(),
            None => keys[0].clone(),
        };
        if let Some(spec) = self.config.color_presets.get(&next_name).cloned()
            && let Some(zones) = parse_color_preset(&spec)
        {
            self.color_table.zone_count = 3;
            self.color_table.zones = zones;
            self.color_table_loaded = true;
            self.backlight_enabled = true;
            if let Some(ref bios) = self.platform.bios {
                let _ = bios.set_backlight(Backlight::On);
                if let Err(e) = bios.set_color_table(&self.color_table) {
                    self.set_warning(format!("CycleColorPreset failed: {}", e));
                    return;
                }
            }
            self.status_message = format!("Keyboard preset: {}", next_name);
            self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
            self.clear_warning();
            if !self.config.key_toggle_color_preset_silent {
                self.push_notification(
                    "OmenMon — Keyboard Preset",
                    format!("Switched keyboard colors to '{}'", next_name),
                    false,
                );
            }
        }
    }

    fn trigger_omen_key(&mut self) {
        // Priority matches C# GuiOp.KeyHandler & OmenMon.xml:
        // 1. KeyToggleColorPreset -> 2. KeyToggleFanProgram -> 3. KeyCustomAction -> 4. Toggle GUI
        if self.config.key_toggle_color_preset {
            self.cycle_color_presets();
            return;
        }

        if self.config.key_toggle_fan_program {
            if self.config.key_toggle_fan_program_show_gui_first && !self.window_visible {
                self.push_ui_action(UiAction::ShowWindow);
                return;
            }
            if self.config.key_toggle_fan_program_cycle_all {
                let names: Vec<String> = self.config.fan_programs.keys().cloned().collect();
                if names.is_empty() {
                    return;
                }
                let next = if self.fan_runner.is_enabled() {
                    let cur = self.fan_runner.name();
                    let pos = names.iter().position(|n| n.eq_ignore_ascii_case(cur));
                    match pos {
                        Some(i) => names[(i + 1) % names.len()].clone(),
                        None => names[0].clone(),
                    }
                } else {
                    names[0].clone()
                };
                if let Err(e) = self.fan_runner.run(&self.platform, &next, false) {
                    self.set_warning(format!("OMEN Key fan program switch failed: {}", e));
                } else {
                    self.status_message = format!("Active fan program: {}", next);
                    self.clear_warning();
                    if !self.config.key_toggle_fan_program_silent {
                        self.push_notification(
                            "OmenMon — Fan Program",
                            format!("Active fan program: {}", next),
                            false,
                        );
                    }
                }
            } else if self.fan_runner.is_enabled() {
                let _ = self.fan_runner.terminate(&self.platform);
                self.status_message = "Fan program stopped by OMEN Key.".into();
                if !self.config.key_toggle_fan_program_silent {
                    self.push_notification(
                        "OmenMon — Fan Program",
                        "Fan program stopped; firmware control restored.",
                        false,
                    );
                }
            } else {
                let default_prog = self.config.fan_program_default.clone();
                if !default_prog.is_empty() {
                    let _ = self.fan_runner.run(&self.platform, &default_prog, false);
                    self.status_message = format!("Active fan program: {}", default_prog);
                    if !self.config.key_toggle_fan_program_silent {
                        self.push_notification(
                            "OmenMon — Fan Program",
                            format!("Active fan program: {}", default_prog),
                            false,
                        );
                    }
                }
            }
            return;
        }

        if self.config.key_custom_action.enabled
            && !self.config.key_custom_action.exec_cmd.trim().is_empty()
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let cmd = self.config.key_custom_action.exec_cmd.trim();
            let args = self.config.key_custom_action.exec_args.trim();
            let mut proc = Command::new(cmd);
            if !args.is_empty() {
                proc.args(split_windows_args(args));
            }
            if self.config.key_custom_action.minimized {
                proc.creation_flags(CREATE_NO_WINDOW);
            }
            if let Err(e) = proc.spawn() {
                self.set_warning(format!("OMEN Key custom command failed: {}", e));
            } else {
                self.status_message = format!("Executed OMEN Key command: {}", cmd);
            }
            return;
        }

        self.push_ui_action(UiAction::ToggleWindow);
    }

    fn handle_command(&mut self, cmd: ActorCommand) -> bool {
        match cmd {
            ActorCommand::Shutdown => {
                // 0. Abort any in-flight update check/download immediately before teardown.
                self.update_cancel.store(true, Ordering::Release);
                self.update_op_gen = self.update_op_gen.wrapping_add(1);

                // 1. Cancel any active Auto-Calibration sweep first (settle loop polls cancel
                //    in ~100ms so FanStateGuard::drop finishes before final restoration).
                self.autocal_cancel.store(true, Ordering::SeqCst);
                if let Some(handle) = self.autocal_thread.take() {
                    let _ = handle.join();
                }

                // 2. IMMEDIATELY restore hardware fan state, wake locks, and pipe BEFORE joining
                //    potentially slow read-only bg_threads (e.g. 5s --ec-diff / schtasks) so
                //    WM_ENDSESSION's 2s window never cuts off fan restoration.
                let _ = self.fan_runner.terminate(&self.platform);
                if self.is_fan_max {
                    let _ = self.platform.set_max_fan(false);
                    if self.platform.has_max_fan_freeze() {
                        let _ = self.platform.release_manual_fan_control();
                    }
                    self.is_fan_max = false;
                }
                if self.is_fan_off {
                    let _ = self.platform.set_fan_off(false);
                    self.is_fan_off = false;
                }
                if self.manual_override_active {
                    let _ = self.platform.release_manual_fan_control();
                    self.manual_override_active = false;
                }
                self.manual_target_levels = None;
                self.manual_cpu_percent = 0;
                self.manual_gpu_percent = 0;
                self.manual_fan_percent = 0;
                self.max_fan_suspended_program = false;
                self.autocal_suspended_program = false;
                let _ = self.policy.on_display_wake();
                self.fan_pipe.stop();

                // 3. Reap background jobs after hardware is safely restored: bounded 500ms in
                //    live mode so slow read-only diag jobs don't delay OS shutdown; full join in tests.
                if self.live_mode {
                    let deadline = Instant::now() + Duration::from_millis(500);
                    let mut remaining = std::mem::take(&mut self.bg_threads);
                    remaining.append(&mut self.update_threads);
                    while !remaining.is_empty() && Instant::now() < deadline {
                        let mut next = Vec::new();
                        for handle in remaining {
                            if handle.is_finished() {
                                let _ = handle.join();
                            } else {
                                next.push(handle);
                            }
                        }
                        remaining = next;
                        if !remaining.is_empty() {
                            thread::sleep(Duration::from_millis(10));
                        }
                    }
                    for handle in remaining {
                        if handle.is_finished() {
                            let _ = handle.join();
                        }
                    }
                } else {
                    for handle in self.bg_threads.drain(..) {
                        let _ = handle.join();
                    }
                    for handle in self.update_threads.drain(..) {
                        let _ = handle.join();
                    }
                }
                return false;
            }
            ActorCommand::ForcePoll => {}
            ActorCommand::SetUiVisibility {
                visible,
                active_tab,
            } => {
                let entering_ec_tab = visible
                    && active_tab == EC_REGISTERS_TAB_INDEX
                    && (!self.window_visible || self.active_tab != EC_REGISTERS_TAB_INDEX);
                let became_visible = visible && !self.window_visible;
                self.window_visible = visible;
                self.active_tab = active_tab;
                if became_visible {
                    // Refresh slow-tier display/external state promptly when reopening from tray
                    self.last_slow_poll = None;
                }
                if entering_ec_tab {
                    self.refresh_ec_dump();
                }
            }
            ActorCommand::SetFanMode(mode_str) => {
                let Some(mode) = parse_ui_fan_mode(&mode_str) else {
                    self.set_warning(format!("Unknown fan mode '{}'", mode_str));
                    return true;
                };
                if self.platform.bios.is_none() {
                    self.set_warning(
                        "SetFanMode failed: BIOS WMI interface unavailable (run as Administrator).",
                    );
                    return true;
                }
                // Apply the BIOS fan mode FIRST so a BIOS rejection never tears down an active
                // fan program or cooling override!
                if let Err(e) = self.platform.set_fan_mode(mode) {
                    self.set_warning(format!("SetFanMode failed: {}", e));
                    return true;
                }
                let had_manual_or_max = self.manual_override_active || self.is_fan_max;
                if self.fan_runner.is_enabled() {
                    let _ = self
                        .fan_runner
                        .terminate_with_mode_restore(&self.platform, false);
                }
                if self.is_fan_max {
                    let _ = self.platform.set_max_fan(false);
                    self.is_fan_max = false;
                }
                if self.is_fan_off {
                    let _ = self.platform.set_fan_off(false);
                    self.is_fan_off = false;
                }
                if had_manual_or_max || self.platform.has_max_fan_freeze() {
                    let _ = self.platform.release_manual_fan_control();
                }
                self.max_fan_suspended_program = false;
                self.autocal_suspended_program = false;
                self.manual_override_active = false;
                self.manual_target_levels = None;
                self.manual_cpu_percent = 0;
                self.manual_gpu_percent = 0;
                self.manual_fan_percent = 0;
                self.fan_mode_label = fan_mode_display_name(mode);
                self.status_message = format!("Fan mode set to {}", self.fan_mode_label);
                self.clear_warning();
                self.schedule_fast_repoll();
            }
            ActorCommand::SetFanMax(enable) => {
                self.apply_fan_max(enable, false);
            }
            ActorCommand::ToggleFanMax => {
                let next = !self.is_fan_max;
                self.apply_fan_max(next, false);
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
                self.apply_manual_levels(level, level, Some((pct, pct)));
            }
            ActorCommand::SetManualFanPercents { cpu, gpu } => {
                let cpu_pct = cpu.min(100);
                let gpu_pct = gpu.min(100);
                let ceiling = self.writable_ceiling();
                let c = scale_fan_percent_to_level(cpu_pct, ceiling);
                let g = scale_fan_percent_to_level(gpu_pct, ceiling);
                self.apply_manual_levels(c, g, Some((cpu_pct, gpu_pct)));
            }
            ActorCommand::SetManualFanLevels { cpu, gpu } => {
                let ceiling = self.writable_ceiling();
                let c = cpu.min(ceiling);
                let g = gpu.min(ceiling);
                let cpu_pct = fan_level_to_percent(c, ceiling);
                let gpu_pct = fan_level_to_percent(g, ceiling);
                self.apply_manual_levels(c, g, Some((cpu_pct, gpu_pct)));
            }
            ActorCommand::RunFanProgram(name) => {
                if self.is_fan_max {
                    let _ = self.platform.set_max_fan(false);
                    self.is_fan_max = false;
                }
                if self.is_fan_off {
                    let _ = self.platform.set_fan_off(false);
                    self.is_fan_off = false;
                }
                self.max_fan_suspended_program = false;
                self.autocal_suspended_program = false;
                self.manual_override_active = false;
                self.manual_target_levels = None;
                self.manual_cpu_percent = 0;
                self.manual_gpu_percent = 0;
                self.manual_fan_percent = 0;
                match self.fan_runner.run(&self.platform, &name, false) {
                    Ok(true) => {
                        self.status_message = format!("Active fan program: {}", name);
                        self.clear_warning();
                        self.schedule_fast_repoll();
                    }
                    Ok(false) => {
                        self.set_warning(format!("Fan program '{}' not found or empty", name));
                    }
                    Err(e) => self.set_warning(format!("RunFanProgram failed: {}", e)),
                }
            }
            ActorCommand::StopFanProgram => {
                self.max_fan_suspended_program = false;
                self.autocal_suspended_program = false;
                match self.fan_runner.terminate(&self.platform) {
                    Ok(_) => {
                        self.status_message =
                            "Fan program stopped; firmware control restored.".into();
                        self.clear_warning();
                        self.schedule_fast_repoll();
                    }
                    Err(e) => self.set_warning(format!("StopFanProgram failed: {}", e)),
                }
            }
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
                self.sync_fan_runner_config();
                let saved = self.persist_config();

                if self.fan_runner.is_enabled()
                    && self.fan_runner.name().eq_ignore_ascii_case(&name)
                {
                    let is_alt = self.fan_runner.is_alternate();
                    let _ = self.fan_runner.run(&self.platform, &name, is_alt);
                }
                if saved.is_ok() {
                    self.status_message = format!("Saved fan program '{}'", name);
                    self.clear_warning();
                }
            }
            ActorCommand::DeleteFanProgram(name) => {
                if self.config.fan_programs.len() <= 1 {
                    self.set_warning("Cannot delete the last remaining fan program.");
                    return true;
                }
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
                    self.sync_fan_runner_config();
                    if self.persist_config().is_ok() {
                        self.status_message = format!("Deleted fan program '{}'", k);
                        self.clear_warning();
                    }
                }
            }
            ActorCommand::ImportFanProfilePath(path) => {
                match self.config.import_fan_program(&path) {
                    Ok(imported_name) => {
                        self.sync_fan_runner_config();
                        if self.persist_config().is_ok() {
                            self.status_message =
                                format!("Imported fan profile '{}'", imported_name);
                            self.clear_warning();
                        }
                    }
                    Err(e) => self.set_warning(format!("Import fan profile failed: {}", e)),
                }
            }
            ActorCommand::ImportFanProfileXml(xml) => {
                match self.config.import_fan_program_from_str(&xml) {
                    Ok(imported_name) => {
                        self.sync_fan_runner_config();
                        if self.persist_config().is_ok() {
                            self.status_message =
                                format!("Imported fan profile '{}'", imported_name);
                            self.clear_warning();
                        }
                    }
                    Err(e) => self.set_warning(format!("Import fan profile XML failed: {}", e)),
                }
            }
            ActorCommand::ExportFanProfile { name, path } => {
                match self.config.export_fan_program(&name, &path) {
                    Ok(()) => {
                        self.status_message = format!("Exported '{}' to {}", name, path.display());
                        self.clear_warning();
                    }
                    Err(e) => self.set_warning(format!("Export fan profile failed: {}", e)),
                }
            }
            ActorCommand::SetZoneColor { zone, color } => {
                if !self.kbd_color_supported {
                    self.set_warning(
                        self.kbd_unsupported_reason.clone().unwrap_or_else(|| {
                            "4-zone RGB control unsupported on this board.".into()
                        }),
                    );
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                    return true;
                }
                let Some(bios) = self.platform.bios.clone() else {
                    self.set_warning("SetZoneColor failed: BIOS WMI interface unavailable.");
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                    return true;
                };
                self.ensure_color_table_loaded();
                let idx = zone.min(3);
                let mut next_table = self.color_table.clone();
                next_table.zone_count = 3;
                next_table.zones[idx] = color;
                if let Err(e) = bios.set_color_table(&next_table) {
                    self.set_warning(format!("SetColorTable failed: {}", e));
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                } else {
                    self.color_table = next_table;
                    self.status_message =
                        format!("Updated RGB Zone {} to #{}", idx, color.to_hex());
                    self.clear_warning();
                }
            }
            ActorCommand::SetAllZoneColors(zones) => {
                if !self.kbd_color_supported {
                    self.set_warning(
                        self.kbd_unsupported_reason.clone().unwrap_or_else(|| {
                            "4-zone RGB control unsupported on this board.".into()
                        }),
                    );
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                    return true;
                }
                let Some(ref bios) = self.platform.bios else {
                    self.set_warning("SetAllZoneColors failed: BIOS WMI interface unavailable.");
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                    return true;
                };
                let next_table = ColorTable {
                    zone_count: 3,
                    zones,
                };
                if let Err(e) = bios.set_color_table(&next_table) {
                    self.set_warning(format!("SetColorTable failed: {}", e));
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                } else {
                    self.color_table = next_table;
                    self.color_table_loaded = true;
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                    self.status_message = "Updated all 4 RGB keyboard zones.".into();
                    self.clear_warning();
                }
            }
            ActorCommand::ApplyHexColors(spec) => {
                if !self.kbd_color_supported {
                    self.set_warning(
                        self.kbd_unsupported_reason.clone().unwrap_or_else(|| {
                            "4-zone RGB control unsupported on this board.".into()
                        }),
                    );
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                    return true;
                }
                let Some(zones) = parse_color_preset(&spec) else {
                    self.set_warning(
                        "Invalid hex string — expected RRGGBB:RRGGBB:RRGGBB:RRGGBB (Right:Mid:Left:WASD).",
                    );
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                    return true;
                };
                let Some(ref bios) = self.platform.bios else {
                    self.set_warning("ApplyHexColors failed: BIOS WMI interface unavailable.");
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                    return true;
                };
                let next_table = ColorTable {
                    zone_count: 3,
                    zones,
                };
                if let Err(e) = bios.set_color_table(&next_table) {
                    self.set_warning(format!("ApplyHexColors failed: {}", e));
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                } else {
                    self.color_table = next_table;
                    self.color_table_loaded = true;
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                    self.status_message = format!(
                        "Applied 4-zone hex colors: {}",
                        format_color_table_hex(&self.color_table)
                    );
                    self.clear_warning();
                }
            }
            ActorCommand::SetBacklight(enable) => {
                let Some(ref bios) = self.platform.bios else {
                    self.set_warning("SetBacklight failed: BIOS WMI interface unavailable.");
                    return true;
                };
                let val = if enable {
                    Backlight::On
                } else {
                    Backlight::Off
                };
                if let Err(e) = bios.set_backlight(val) {
                    self.set_warning(format!("SetBacklight failed: {}", e));
                } else {
                    self.backlight_enabled = enable;
                    self.status_message = format!(
                        "Keyboard backlight turned {}",
                        if enable { "ON" } else { "OFF" }
                    );
                    self.clear_warning();
                }
            }
            ActorCommand::ToggleBacklight => {
                let Some(ref bios) = self.platform.bios else {
                    self.set_warning("ToggleBacklight failed: BIOS WMI interface unavailable.");
                    return true;
                };
                let current_on = bios
                    .get_backlight()
                    .ok()
                    .map(Backlight::is_on)
                    .unwrap_or(self.backlight_enabled);
                let next_on = !current_on;
                let val = if next_on {
                    Backlight::On
                } else {
                    Backlight::Off
                };
                if let Err(e) = bios.set_backlight(val) {
                    self.set_warning(format!("ToggleBacklight failed: {}", e));
                } else {
                    self.backlight_enabled = next_on;
                    self.status_message = format!(
                        "Keyboard backlight toggled {}",
                        if next_on { "ON" } else { "OFF" }
                    );
                    self.clear_warning();
                }
            }
            ActorCommand::ApplyColorPreset(preset_name) => {
                if !self.kbd_color_supported {
                    self.set_warning(
                        self.kbd_unsupported_reason.clone().unwrap_or_else(|| {
                            "4-zone RGB control unsupported on this board.".into()
                        }),
                    );
                    return true;
                }
                let Some(ref bios) = self.platform.bios else {
                    self.set_warning("ApplyColorPreset failed: BIOS WMI interface unavailable.");
                    return true;
                };
                let spec = self
                    .config
                    .color_presets
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(&preset_name))
                    .map(|(_, v)| v.clone());
                match spec.as_deref().and_then(parse_color_preset) {
                    Some(zones) => {
                        let next_table = ColorTable {
                            zone_count: 3,
                            zones,
                        };
                        let _ = bios.set_backlight(Backlight::On);
                        if let Err(e) = bios.set_color_table(&next_table) {
                            self.set_warning(format!("ApplyColorPreset failed: {}", e));
                            return true;
                        }
                        self.color_table = next_table;
                        self.color_table_loaded = true;
                        self.backlight_enabled = true;
                        self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                        self.status_message = format!("Applied color preset '{}'", preset_name);
                        self.clear_warning();
                    }
                    None => {
                        self.set_warning(format!(
                            "Color preset '{}' not found or invalid",
                            preset_name
                        ));
                    }
                }
            }
            ActorCommand::SaveColorPreset { name, spec } => {
                let trimmed = name.trim().to_string();
                if trimmed.is_empty() {
                    self.set_warning("Color preset name cannot be empty.");
                    return true;
                }
                let normalized = if spec.trim().is_empty() {
                    format_color_table_hex(&self.color_table)
                } else {
                    let Some(zones) = parse_color_preset(&spec) else {
                        self.set_warning(
                            "Invalid preset color spec — expected RRGGBB:RRGGBB:RRGGBB:RRGGBB.",
                        );
                        return true;
                    };
                    let tbl = ColorTable {
                        zone_count: 3,
                        zones,
                    };
                    format_color_table_hex(&tbl)
                };
                self.config
                    .color_presets
                    .insert(trimmed.clone(), normalized);
                if self.persist_config().is_ok() {
                    self.status_message =
                        format!("Saved color preset '{}' to OmenMon.xml.", trimmed);
                    self.clear_warning();
                }
            }
            ActorCommand::DeleteColorPreset(name) => {
                let key = self
                    .config
                    .color_presets
                    .keys()
                    .find(|k| k.eq_ignore_ascii_case(name.trim()))
                    .cloned();
                if let Some(k) = key {
                    self.config.color_presets.remove(&k);
                    if self.persist_config().is_ok() {
                        self.status_message = format!("Deleted color preset '{}'.", k);
                        self.clear_warning();
                    }
                } else {
                    self.set_warning(format!("Color preset '{}' not found.", name));
                }
            }
            ActorCommand::SetKeyboardBrightness(brightness) => {
                if !self.kbd_color_supported {
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                    return true;
                }
                if !self.config.advanced_mode {
                    self.set_warning(
                        "HP 4-zone BIOS ignores AnimTable (0x07) brightness writes; use Backlight ON/OFF or zone RGB colors (enable Advanced Mode for experimental AnimTable writes).",
                    );
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                    return true;
                }
                let Some(ref bios) = self.platform.bios else {
                    self.set_warning(
                        "SetKeyboardBrightness failed: BIOS WMI interface unavailable.",
                    );
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                    return true;
                };
                let clamped = brightness.min(100);
                let mut anim = bios.get_anim_table().unwrap_or_default();
                if anim.raw.len() < 128 {
                    anim.raw.resize(128, 0);
                }
                anim.raw[0] = clamped;
                if let Err(e) = bios.set_anim_table(&anim) {
                    self.set_warning(format!("SetKeyboardBrightness failed: {}", e));
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                } else {
                    self.backlight_brightness = clamped;
                    let readback_ok = bios
                        .get_anim_table()
                        .ok()
                        .and_then(|rb| rb.raw.first().copied())
                        .is_some_and(|v| v == clamped);
                    if readback_ok {
                        self.status_message =
                            format!("Experimental AnimTable brightness set to {}%", clamped);
                        self.clear_warning();
                    } else {
                        self.set_warning(format!(
                            "AnimTable (0x07) brightness {}% accepted by BIOS, but readback did not match (HP 4-zone firmware typically ignores AnimTable writes).",
                            clamped
                        ));
                    }
                }
            }
            ActorCommand::SetKeyboardAnimation { mode, speed } => {
                if !self.kbd_color_supported {
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                    return true;
                }
                if !self.config.advanced_mode {
                    self.set_warning(
                        "HP 4-zone BIOS ignores AnimTable (0x07) animation writes; enable Advanced Mode for experimental AnimTable writes.",
                    );
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                    return true;
                }
                let Some(ref bios) = self.platform.bios else {
                    self.set_warning(
                        "SetKeyboardAnimation failed: BIOS WMI interface unavailable.",
                    );
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                    return true;
                };
                let clamped_speed = speed.min(100);
                let mut anim = bios.get_anim_table().unwrap_or_default();
                if anim.raw.len() < 128 {
                    anim.raw.resize(128, 0);
                }
                anim.raw[0] = self.backlight_brightness;
                anim.raw[1] = mode;
                anim.raw[2] = clamped_speed;
                if let Err(e) = bios.set_anim_table(&anim) {
                    self.set_warning(format!("SetAnimTable failed: {}", e));
                    self.rgb_sync_seq = self.rgb_sync_seq.saturating_add(1);
                } else {
                    self.kbd_anim_mode = mode;
                    self.kbd_anim_speed = clamped_speed;
                    let readback_ok = bios.get_anim_table().ok().is_some_and(|rb| {
                        rb.raw.get(1).copied() == Some(mode)
                            && rb.raw.get(2).copied() == Some(clamped_speed)
                    });
                    if readback_ok {
                        self.status_message = format!(
                            "Experimental AnimTable animation mode={} speed={}%",
                            mode, self.kbd_anim_speed
                        );
                        self.clear_warning();
                    } else {
                        self.set_warning(format!(
                            "AnimTable (0x07) animation mode={} speed={}% accepted by BIOS, but readback did not match (HP 4-zone firmware typically ignores AnimTable writes).",
                            mode, clamped_speed
                        ));
                    }
                }
            }
            ActorCommand::SetGpuMode(mode_str) => {
                let Some(mode) = GpuMode::parse_str(&mode_str) else {
                    self.set_warning(format!("Invalid GPU mode '{}'", mode_str));
                    return true;
                };
                let Some(ref bios) = self.platform.bios else {
                    self.set_warning("SetGpuMode failed: BIOS WMI interface unavailable.");
                    return true;
                };
                match bios.set_gpu_mode(mode) {
                    Ok(()) => {
                        self.gpu_mode = format!("{:?}", mode);
                        self.status_message = format!(
                            "GPU mode set to {} (reboot required to apply MUX change).",
                            self.gpu_mode
                        );
                        self.clear_warning();
                        self.push_notification(
                            "GPU Mode Updated — Reboot Required",
                            format!(
                                "Graphics mode set to {}. Restart Windows to apply the hardware MUX switch.",
                                self.gpu_mode
                            ),
                            false,
                        );
                    }
                    Err(e) => self.set_warning(format!("SetGpuMode failed: {}", e)),
                }
            }
            ActorCommand::SetGpuPower(level_str) => {
                let Some(level) = GpuPowerLevel::parse_str(&level_str) else {
                    self.set_warning(format!("Invalid GPU power level '{}'", level_str));
                    return true;
                };
                let Some(ref bios) = self.platform.bios else {
                    self.set_warning("SetGpuPower failed: BIOS WMI interface unavailable.");
                    return true;
                };
                let interval = Duration::from_millis(u64::from(self.config.gpu_power_set_interval));
                let data = GpuPowerData::from_level(level);
                let level_label = format!("{:?}", level);
                if self.live_mode {
                    let bios_arc = Arc::clone(bios);
                    self.status_message = format!("Applying GPU power {}...", level_label);
                    self.spawn_bg_job("omenmon-gpu-power", move || {
                        let outcome = bios_arc
                            .set_gpu_power_with_interval(&data, interval)
                            .map_err(|e| e.to_string());
                        BgJobResult::GpuPowerUpdated {
                            level_label,
                            outcome,
                        }
                    });
                } else {
                    match bios.set_gpu_power_with_interval(&data, interval) {
                        Ok(()) => {
                            self.gpu_power = level_label;
                            self.status_message = format!("GPU power set to {}", self.gpu_power);
                            self.clear_warning();
                        }
                        Err(e) => self.set_warning(format!("SetGpuPower failed: {}", e)),
                    }
                }
            }
            ActorCommand::SetCpuPowerLimits { pl1, pl4, plgpu } => {
                if pl1 > pl4 {
                    self.set_warning(format!(
                        "Invalid CPU power limits: Sustained PL1 ({}W) cannot exceed Peak PL4 ({}W).",
                        pl1, pl4
                    ));
                    self.settings_sync_seq = self.settings_sync_seq.saturating_add(1);
                    return true;
                }
                if plgpu > pl4 {
                    self.set_warning(format!(
                        "Invalid CPU power limits: Concurrent GPU PL ({}W) cannot exceed Peak PL4 ({}W).",
                        plgpu, pl4
                    ));
                    self.settings_sync_seq = self.settings_sync_seq.saturating_add(1);
                    return true;
                }
                let Some(ref bios) = self.platform.bios else {
                    self.set_warning("SetCpuPower failed: BIOS WMI interface unavailable.");
                    self.settings_sync_seq = self.settings_sync_seq.saturating_add(1);
                    return true;
                };
                // Single atomic BIOS call setting PL1, PL2=PL1, PL4, and PL-with-GPU together
                let payload = CpuPowerData {
                    limit1: pl1,
                    limit2: pl1,
                    limit4: pl4,
                    limit_with_gpu: plgpu,
                };
                match bios.set_cpu_power(&payload) {
                    Ok(()) => {
                        self.pl1_limit = pl1;
                        self.pl4_limit = pl4;
                        self.plgpu_limit = plgpu;
                        self.status_message = format!(
                            "Applied CPU power limits: PL1={}W, PL4={}W, PL+GPU={}W",
                            pl1, pl4, plgpu
                        );
                        self.clear_warning();
                    }
                    Err(e) => {
                        self.set_warning(format!("SetCpuPower failed: {}", e));
                        self.settings_sync_seq = self.settings_sync_seq.saturating_add(1);
                    }
                }
            }
            ActorCommand::SetMemoryXmp(enable) => {
                let Some(ref bios) = self.platform.bios else {
                    self.set_warning("SetMemoryXmp failed: BIOS WMI interface unavailable.");
                    return true;
                };
                match bios.set_memory_xmp(enable) {
                    Ok(()) => {
                        self.memory_xmp_enabled = enable;
                        self.status_message =
                            format!("Memory XMP {}", if enable { "enabled" } else { "disabled" });
                        self.clear_warning();
                    }
                    Err(e) => self.set_warning(format!("SetMemoryXmp failed: {}", e)),
                }
            }
            ActorCommand::SetIdle(enable) => {
                let Some(ref bios) = self.platform.bios else {
                    self.set_warning("SetIdle failed: BIOS WMI interface unavailable.");
                    return true;
                };
                match bios.set_idle(enable) {
                    Ok(()) => {
                        self.idle_enabled = enable;
                        self.status_message =
                            format!("BIOS Idle mode {}", if enable { "ON" } else { "OFF" });
                        self.clear_warning();
                    }
                    Err(e) => self.set_warning(format!("SetIdle failed: {}", e)),
                }
            }
            ActorCommand::SetDisplayRefreshRate(hz) => {
                if hz == 0 {
                    self.set_warning("Invalid display refresh rate: 0 Hz.");
                    return true;
                }
                match self.display.set_refresh_rate(hz) {
                    Ok(()) => {
                        self.display_refresh_rate_hz = hz;
                        self.status_message = format!("Display refresh rate set to {} Hz", hz);
                        self.clear_warning();
                    }
                    Err(e) => self.set_warning(format!(
                        "Set display refresh rate ({} Hz) failed: {}",
                        hz, e
                    )),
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
            ActorCommand::ReloadColorSettings => match self.display.reload_color_settings() {
                Ok(()) => {
                    self.status_message =
                        "Reloaded Windows Color System (WCS) calibration profile.".into();
                    self.clear_warning();
                }
                Err(e) => self.set_warning(format!("ReloadColorSettings failed: {}", e)),
            },
            ActorCommand::RestartSystem => match self.display.restart_system() {
                Ok(()) => {
                    self.status_message = "System reboot initiated.".into();
                    self.clear_warning();
                }
                Err(e) => self.set_warning(format!("RestartSystem failed: {}", e)),
            },
            ActorCommand::SetDisplayOff => {
                // Delegate Modern Standby keep-awake exclusively to DisplayController::set_display_off,
                // which owns the input-monitored ES_SYSTEM_REQUIRED lifecycle without leaking a
                // permanent wake-lock on the hardware actor thread.
                match self
                    .display
                    .set_display_off(self.config.display_off_keep_awake)
                {
                    Ok(()) => {
                        self.status_message = "Display turned off.".into();
                        self.clear_warning();
                    }
                    Err(e) => self.set_warning(format!("SetDisplayOff failed: {}", e)),
                }
            }
            ActorCommand::SetBatteryCare { limit, password } => {
                if let Some(ref bc) = self.battery_care {
                    if self.live_mode {
                        let bc_arc = Arc::clone(bc);
                        self.status_message = format!("Applying Battery Care {}...", limit);
                        self.spawn_bg_job("omenmon-batcare", move || {
                            let outcome = bc_arc
                                .set_battery_care_limit(limit, password.as_deref())
                                .map(|()| {
                                    bc_arc
                                        .get_status_snapshot()
                                        .ok()
                                        .and_then(|s| s.adaptive_battery_extender)
                                })
                                .map_err(|e| e.to_string());
                            BgJobResult::BatteryCareUpdated { limit, outcome }
                        });
                    } else {
                        match bc.set_battery_care_limit(limit, password.as_deref()) {
                            Ok(()) => {
                                self.battery_care_limit = Some(limit);
                                self.adaptive_battery_extender = bc
                                    .get_status_snapshot()
                                    .ok()
                                    .and_then(|s| s.adaptive_battery_extender);
                                self.status_message =
                                    format!("Battery Care limit set to {}", limit);
                                self.clear_warning();
                            }
                            Err(e) => {
                                self.set_warning(format!("Battery Care update failed: {}", e))
                            }
                        }
                    }
                } else {
                    self.set_warning(
                        "HP InstrumentedBIOS Battery Care WMI interface is unavailable on this host.",
                    );
                }
            }
            ActorCommand::SetAdaptiveBatteryExtender { enabled, password } => {
                if let Some(ref bc) = self.battery_care {
                    if self.live_mode {
                        let bc_arc = Arc::clone(bc);
                        self.status_message = "Updating Adaptive Battery Extender...".into();
                        self.spawn_bg_job("omenmon-abe", move || {
                            let outcome = bc_arc
                                .set_adaptive_battery_extender(enabled, password.as_deref())
                                .map_err(|e| e.to_string());
                            BgJobResult::AdaptiveExtenderUpdated { enabled, outcome }
                        });
                    } else {
                        match bc.set_adaptive_battery_extender(enabled, password.as_deref()) {
                            Ok(()) => {
                                self.adaptive_battery_extender = Some(enabled);
                                self.battery_care_limit = Some(if enabled {
                                    BatteryCareLimit::Percent80
                                } else {
                                    BatteryCareLimit::Percent100
                                });
                                self.status_message = format!(
                                    "Adaptive Battery Extender {}",
                                    if enabled {
                                        "Enabled (~80%)"
                                    } else {
                                        "Disabled (100%)"
                                    }
                                );
                                self.clear_warning();
                            }
                            Err(e) => {
                                self.set_warning(format!("Adaptive Battery Extender failed: {}", e))
                            }
                        }
                    }
                } else {
                    self.set_warning(
                        "HP InstrumentedBIOS Battery Care WMI interface is unavailable on this host.",
                    );
                }
            }
            ActorCommand::UpdateSettings(patch) => {
                let was_auto_config = self.config.auto_config;
                let prev_interval_ms = self.config.update_monitor_interval_ms;
                let was_offline = self.config.network_offline_mode;
                let was_auto_update = self.config.auto_update_enabled;
                patch.apply_to(&mut self.config);
                if self.config.update_monitor_interval_ms != prev_interval_ms {
                    self.use_dynamic_poll_interval = true;
                }
                if !was_offline && self.config.network_offline_mode {
                    self.update_cancel.store(true, Ordering::Release);
                    self.update_op_gen = self.update_op_gen.wrapping_add(1);
                    self.pending_release = None;
                    self.update_state = UpdateUiState {
                        status_text:
                            "Offline Mode active — all outbound internet access is blocked.".into(),
                        ..UpdateUiState::default()
                    };
                    self.update_seq = self.update_seq.saturating_add(1);
                } else if (was_offline != self.config.network_offline_mode
                    || was_auto_update != self.config.auto_update_enabled)
                    && !self.update_state.checking
                    && !self.update_state.downloading
                    && self.update_state.available_tag.is_empty()
                {
                    self.update_state.error = None;
                    self.update_state.status_text = default_update_status_text(&self.config);
                    self.update_seq = self.update_seq.saturating_add(1);
                }
                if !was_auto_update && self.config.auto_update_enabled {
                    self.last_auto_check_attempt_at = None;
                }
                self.platform.sync_config_flags(&self.config);
                let panic_action = self.policy.update_config(&self.config);
                if panic_action == ThermalPanicAction::Release {
                    self.apply_fan_max(false, true);
                }
                self.sync_fan_runner_config();
                self.fan_pipe.set_enabled(self.config.fan_data_pipe_server);
                if self.config.fan_data_pipe_server && !self.fan_pipe.is_running() {
                    let _ = self.fan_pipe.start_listening();
                }
                self.clear_warning();
                let mut auto_cfg_warn: Option<String> = None;
                if !was_auto_config && self.config.auto_config {
                    let ac_online = self.policy.is_on_ac();
                    if let Err(e) = self
                        .fan_runner
                        .apply_power_profile(&self.platform, ac_online)
                    {
                        auto_cfg_warn =
                            Some(format!("AutoConfig failed to apply fan program: {}", e));
                    }
                }
                let persist_res = self.persist_config();
                self.settings_sync_seq = self.settings_sync_seq.saturating_add(1);
                if let Ok(saved_path) = persist_res {
                    if let Some(w) = auto_cfg_warn {
                        self.set_warning(w);
                    } else {
                        self.status_message =
                            format!("Settings saved to {}.", saved_path.display());
                    }
                }
            }
            ActorCommand::SetUiUpdateInterval(ms) => {
                let clamped = ms.clamp(
                    MIN_UPDATE_MONITOR_INTERVAL_MS,
                    MAX_UPDATE_MONITOR_INTERVAL_MS,
                );
                self.config.update_monitor_interval_ms = clamped;
                self.use_dynamic_poll_interval = true;
                self.clear_warning();
                let saved = self.persist_config();
                self.settings_sync_seq = self.settings_sync_seq.saturating_add(1);
                if saved.is_ok() {
                    self.status_message = format!("UI update interval set to {} ms.", clamped);
                }
            }
            ActorCommand::SetShowAllSensors(show_all) => {
                self.show_all_sensors = show_all;
            }
            ActorCommand::SetAdvancedMode(enabled) => {
                self.config.advanced_mode = enabled;
                self.clear_warning();
                let saved = self.persist_config();
                self.settings_sync_seq = self.settings_sync_seq.saturating_add(1);
                if saved.is_ok() {
                    self.status_message = format!(
                        "Advanced Mode {}.",
                        if enabled { "enabled" } else { "disabled" }
                    );
                }
            }
            ActorCommand::ResetSafeDefaults => {
                self.config.reset_safe_defaults();
                self.platform.sync_config_flags(&self.config);
                let panic_action = self.policy.update_config(&self.config);
                if panic_action == ThermalPanicAction::Release {
                    self.apply_fan_max(false, true);
                }
                for s in &mut self.platform.sensors {
                    if let Some(cfg_s) = self
                        .config
                        .temperature_sensors
                        .iter()
                        .find(|cs| cs.name.eq_ignore_ascii_case(&s.name))
                    {
                        s.use_flag = cfg_s.use_flag;
                    }
                }
                self.sync_fan_runner_config();
                self.fan_pipe.set_enabled(self.config.fan_data_pipe_server);
                if self.config.fan_data_pipe_server && !self.fan_pipe.is_running() {
                    let _ = self.fan_pipe.start_listening();
                }
                let saved = self.persist_config();
                self.settings_sync_seq = self.settings_sync_seq.saturating_add(1);
                if !self.update_state.checking
                    && !self.update_state.downloading
                    && self.update_state.available_tag.is_empty()
                {
                    self.update_state.error = None;
                    self.update_state.status_text = default_update_status_text(&self.config);
                    self.update_seq = self.update_seq.saturating_add(1);
                }
                if let Ok(saved_path) = saved {
                    self.clear_warning();
                    self.status_message =
                        "Settings reset to safe defaults (motherboard database preserved).".into();
                    self.push_notification(
                        "Settings Reset",
                        format!(
                            "Safe default settings restored and saved to {}.",
                            saved_path.display()
                        ),
                        false,
                    );
                }
            }
            ActorCommand::ClearWarning => {
                self.clear_warning();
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
                self.sync_fan_runner_config();
                if self.persist_config().is_ok() {
                    self.status_message = format!(
                        "Sensor {} {} for thermal evaluation",
                        name,
                        if enabled { "enabled" } else { "disabled" }
                    );
                    self.clear_warning();
                }
            }
            ActorCommand::SetTaskScheduler { kind, enabled } => {
                if let Some(ref sched) = self.task_scheduler {
                    if self.live_mode {
                        let sched_arc = Arc::clone(sched);
                        self.status_message = format!(
                            "{} Task Scheduler {:?}...",
                            if enabled { "Enabling" } else { "Disabling" },
                            kind
                        );
                        self.spawn_bg_job("omenmon-task-sched", move || {
                            let outcome = sched_arc
                                .set_enabled(kind, enabled)
                                .map(|()| query_single_task_enabled(sched_arc.as_ref(), kind))
                                .map_err(|e| e.to_string());
                            BgJobResult::SingleTaskUpdated {
                                kind,
                                requested_enabled: enabled,
                                outcome,
                            }
                        });
                    } else {
                        match sched.set_enabled(kind, enabled) {
                            Ok(()) => {
                                let actual = query_single_task_enabled(sched.as_ref(), kind);
                                self.apply_single_task_status(kind, actual);
                                self.status_message = format!(
                                    "Task Scheduler {:?} {}",
                                    kind,
                                    if enabled { "enabled" } else { "disabled" }
                                );
                                let exe_check = self
                                    .current_exe_override
                                    .clone()
                                    .or_else(|| std::env::current_exe().ok());
                                if enabled
                                    && let Some(exe) = exe_check
                                    && let Some(safety_warn) = check_task_path_safety(&exe)
                                {
                                    self.set_warning(safety_warn);
                                } else {
                                    self.clear_warning();
                                }
                            }
                            Err(e) => {
                                self.set_warning(format!(
                                    "Task Scheduler {:?} failed: {}",
                                    kind, e
                                ));
                            }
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
            ActorCommand::SetEcDumpPaused(paused) => {
                self.ec_dump_paused = paused;
                if !paused {
                    self.last_ec_dump_at = None;
                }
                self.status_message = if paused {
                    "EC Inspector live dump paused.".into()
                } else {
                    "EC Inspector live dump resumed.".into()
                };
            }
            ActorCommand::EcReadByte(reg) => {
                if let Some(ref ec) = self.platform.ec {
                    match ec.read_byte(reg) {
                        Ok(val) => {
                            self.ec_last_read = Some((reg, val));
                            let changed = self.ec_dump[reg as usize] != val;
                            self.ec_diff = [false; 256];
                            self.ec_diff[reg as usize] = changed;
                            self.ec_dump[reg as usize] = val;
                            if let Some(ref mut prev) = self.prev_ec_dump {
                                prev[reg as usize] = val;
                            }
                            self.ec_dump_seq = self.ec_dump_seq.saturating_add(1);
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
            ActorCommand::RunAutoDetectUnknownModel => {
                let board_id = self.platform.product_id.trim().to_string();
                if board_id.is_empty() || board_id == "?" {
                    self.set_warning("Cannot auto-detect model: BaseBoard ProductId is unknown.");
                    return true;
                }
                let Some(ref ec) = self.platform.ec else {
                    self.set_warning(
                        "Cannot run read-only EC auto-detect: EC interface unavailable (install PawnIO and run as Administrator).",
                    );
                    return true;
                };
                match AutoDetector::detect_from_ec(ec.as_ref(), &board_id) {
                    Ok(Some(preset)) => {
                        self.config.upsert_model(preset.clone());
                        self.platform.apply_preset(
                            preset,
                            &self.config.models,
                            self.autocal_path.as_deref(),
                        );
                        self.sync_fan_runner_config();
                        if self.persist_config().is_ok() {
                            self.schedule_fast_repoll();
                            self.status_message = format!(
                                "Read-only scan confirmed register layout for {} and saved to OmenMon.xml.",
                                board_id
                            );
                            self.clear_warning();
                            self.push_notification(
                                "OmenMon — Model Configured",
                                format!(
                                    "Saved detected EC layout for board {} to OmenMon.xml.",
                                    board_id
                                ),
                                false,
                            );
                        }
                    }
                    Ok(None) => {
                        self.set_warning(format!(
                            "Read-only scan could not match board {} to a standard layout. Use Auto-Calibration Wizard or Contribute Hardware Data.",
                            board_id
                        ));
                    }
                    Err(e) => {
                        self.set_warning(format!("Read-only EC auto-detect failed: {}", e));
                    }
                }
            }
            ActorCommand::RecheckPawnIo => {
                if self.live_mode {
                    let state = inspect_pawnio_installation();
                    self.pawnio_status = PawnIoDriverStatus::from_load_state(&state);
                    if self.platform.ec.is_none() {
                        let timing = EcTimingConfig::from_app_config(&self.config);
                        match EmbeddedController::open_with_timing(timing) {
                            Ok(ec) => {
                                self.platform.ec = Some(Arc::new(ec));
                                self.ec_init_error = None;
                                self.status_message =
                                    "PawnIO EC driver connected — live EC telemetry active.".into();
                                self.clear_warning();
                                self.push_notification(
                                    "PawnIO Connected",
                                    "Embedded Controller driver is now active.",
                                    false,
                                );
                                self.schedule_fast_repoll();
                            }
                            Err(e) => {
                                let msg = e.to_string();
                                self.ec_init_error = Some(msg.clone());
                                self.status_message = format!("EC re-check: {}", msg);
                            }
                        }
                    } else {
                        self.status_message = self.pawnio_status.summary.clone();
                    }
                } else {
                    self.pawnio_status = PawnIoDriverStatus::from_ec_availability(
                        self.platform.ec.is_some(),
                        self.ec_init_error.as_deref(),
                    );
                    self.status_message = self.pawnio_status.summary.clone();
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
                    let _ = self.policy.on_display_wake();
                    self.policy.notify_resume(DEFAULT_RESUME_GRACE);
                    let _ = self.fan_runner.on_system_resume(&self.platform, grace_secs);
                    self.wmi_reconnect_gen.fetch_add(1, Ordering::AcqRel);
                    self.last_slow_poll = None;
                    self.status_message =
                        format!("System resumed — EC grace period active ({}s).", grace_secs);
                }
                PowerEvent::AcChange => {
                    self.policy.notify_power_event();
                    self.last_slow_poll = None;
                    self.status_message = "Power source change detected (debouncing...).".into();
                }
            },
            ActorCommand::WmiEvent(ev) => match ev {
                WmiEventKind::OmenKey {
                    event_id,
                    event_data,
                } => {
                    if is_omen_key_event(event_id, event_data) {
                        self.trigger_omen_key();
                    }
                }
                WmiEventKind::InternalMuxStateChanged { state } => {
                    let _ = self.display.reload_color_settings();
                    if let Ok(hz) = self.display.current_refresh_rate() {
                        self.display_refresh_rate_hz = hz;
                    }
                    if let Ok(rates) = self.display.available_refresh_rates()
                        && !rates.is_empty()
                    {
                        self.available_refresh_rates = rates;
                    }
                    self.status_message = match state {
                        Some(st) => format!(
                            "NVIDIA Advanced Optimus switched to {:?}; reloaded display color profile.",
                            st
                        ),
                        None => {
                            "Display MUX state change detected; reloaded display color profile."
                                .into()
                        }
                    };
                }
            },
            ActorCommand::TriggerOmenKey => {
                self.trigger_omen_key();
            }
            ActorCommand::EmitNotification {
                title,
                body,
                is_warning,
            } => {
                self.push_notification(title, body, is_warning);
            }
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
                let title = if include_serial {
                    "Diagnostic Report (Serial Included)".to_string()
                } else {
                    "Diagnostic Report (Serial Redacted)".to_string()
                };
                if self.live_mode {
                    let plat = self.clone_platform_for_diag();
                    let wmi = self.wmi.clone();
                    let cfg = Arc::clone(&self.config_arc);
                    let clock = Arc::clone(&self.clock);
                    let autocal_path = self.autocal_path.clone();
                    self.status_message = "Generating diagnostic report...".into();
                    self.spawn_bg_job("omenmon-diag", move || {
                        let mut env_opts =
                            DiagEnvOptions::from_live_host_with_ec(plat.ec.as_deref());
                        if autocal_path.is_some() {
                            env_opts.autocal_path = autocal_path;
                        }
                        let report = DiagReport::build_with_env(
                            plat.bios.as_deref(),
                            plat.ec.as_deref(),
                            wmi.as_deref(),
                            Some(&plat),
                            &cfg,
                            opts,
                            env_opts,
                            clock.as_ref(),
                        );
                        let md = report.to_markdown();
                        let mut status = "Diagnostic report generated.".to_string();
                        let mut warning = None;
                        let mut notification = None;
                        if copy_to_clipboard {
                            if let Err(e) = copy_text_to_clipboard(&md) {
                                warning = Some(format!("Clipboard copy failed: {}", e));
                            } else {
                                status = "Diagnostic report copied to clipboard.".into();
                                notification = Some((
                                    "Diagnostics Copied".into(),
                                    "Serial-redacted diagnostic report copied to clipboard.".into(),
                                    false,
                                ));
                            }
                        }
                        if let Some(path) = save_path {
                            if let Err(e) = atomic_write_file(&path, md.as_bytes()) {
                                warning = Some(format!(
                                    "Failed to save report to {}: {}",
                                    path.display(),
                                    e
                                ));
                            } else {
                                status = format!("Saved diagnostic report to {}", path.display());
                                notification = Some((
                                    "Report Saved".into(),
                                    format!("Saved diagnostic report to {}", path.display()),
                                    false,
                                ));
                            }
                        }
                        BgJobResult::DiagGenerated {
                            title,
                            markdown: md,
                            is_probe: false,
                            status,
                            warning,
                            notification,
                        }
                    });
                } else {
                    let mut env_opts =
                        DiagEnvOptions::from_live_host_with_ec(self.platform.ec.as_deref());
                    env_opts.autocal_path = self.autocal_path.clone();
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
                    self.diag_title = title;
                    self.diag_markdown = md.clone();
                    self.diag_is_probe = false;
                    if copy_to_clipboard {
                        if let Err(e) = copy_text_to_clipboard(&md) {
                            self.set_warning(format!("Clipboard copy failed: {}", e));
                        } else {
                            self.status_message = "Diagnostic report copied to clipboard.".into();
                            self.push_notification(
                                "Diagnostics Copied",
                                "Serial-redacted diagnostic report copied to clipboard.",
                                false,
                            );
                        }
                    }
                    if let Some(path) = save_path {
                        if let Err(e) = atomic_write_file(&path, md.as_bytes()) {
                            self.set_warning(format!(
                                "Failed to save report to {}: {}",
                                path.display(),
                                e
                            ));
                        } else {
                            self.status_message =
                                format!("Saved diagnostic report to {}", path.display());
                            self.push_notification(
                                "Report Saved",
                                format!("Saved diagnostic report to {}", path.display()),
                                false,
                            );
                        }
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
                let title = if include_serial {
                    "Contribute Hardware Data (Serial Included)".to_string()
                } else {
                    "Contribute Hardware Data (Serial Redacted)".to_string()
                };
                if self.live_mode {
                    let plat = self.clone_platform_for_diag();
                    let wmi = self.wmi.clone();
                    let cfg = Arc::clone(&self.config_arc);
                    let clock = Arc::clone(&self.clock);
                    let autocal_path = self.autocal_path.clone();
                    self.status_message = "Generating hardware probe report...".into();
                    self.spawn_bg_job("omenmon-probe", move || {
                        let report = ProbeReport::build_with_env(
                            plat.bios.as_deref(),
                            plat.ec.as_deref(),
                            wmi.as_deref(),
                            Some(&plat),
                            &cfg,
                            opts,
                            autocal_path.as_deref(),
                            clock.as_ref(),
                        );
                        let md = report.to_markdown();
                        let mut status = "Hardware probe report generated.".to_string();
                        let mut warning = None;
                        let mut notification = None;
                        if copy_to_clipboard {
                            if let Err(e) = copy_text_to_clipboard(&md) {
                                warning = Some(format!("Clipboard copy failed: {}", e));
                            } else {
                                status = "Hardware probe report copied to clipboard.".into();
                                notification = Some((
                                    "Probe Copied".into(),
                                    "Hardware probe report copied to clipboard.".into(),
                                    false,
                                ));
                            }
                        }
                        if let Some(path) = save_path {
                            if let Err(e) = atomic_write_file(&path, md.as_bytes()) {
                                warning = Some(format!(
                                    "Failed to save probe to {}: {}",
                                    path.display(),
                                    e
                                ));
                            } else {
                                status = format!("Saved hardware probe to {}", path.display());
                                notification = Some((
                                    "Probe Saved".into(),
                                    format!("Saved hardware probe to {}", path.display()),
                                    false,
                                ));
                            }
                        }
                        BgJobResult::DiagGenerated {
                            title,
                            markdown: md,
                            is_probe: true,
                            status,
                            warning,
                            notification,
                        }
                    });
                } else {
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
                    self.diag_title = title;
                    self.diag_markdown = md.clone();
                    self.diag_is_probe = true;
                    if copy_to_clipboard {
                        if let Err(e) = copy_text_to_clipboard(&md) {
                            self.set_warning(format!("Clipboard copy failed: {}", e));
                        } else {
                            self.status_message =
                                "Hardware probe report copied to clipboard.".into();
                            self.push_notification(
                                "Probe Copied",
                                "Hardware probe report copied to clipboard.",
                                false,
                            );
                        }
                    }
                    if let Some(path) = save_path {
                        if let Err(e) = atomic_write_file(&path, md.as_bytes()) {
                            self.set_warning(format!(
                                "Failed to save probe to {}: {}",
                                path.display(),
                                e
                            ));
                        } else {
                            self.status_message =
                                format!("Saved hardware probe to {}", path.display());
                            self.push_notification(
                                "Probe Saved",
                                format!("Saved hardware probe to {}", path.display()),
                                false,
                            );
                        }
                    }
                }
            }
            ActorCommand::SaveCurrentDiagToPath(path) => {
                if self.diag_markdown.trim().is_empty() {
                    self.set_warning("Generate a Diagnostics or Probe report first before saving.");
                    return true;
                }
                match atomic_write_file(&path, self.diag_markdown.as_bytes()) {
                    Ok(()) => {
                        let kind = if self.diag_is_probe {
                            "hardware probe"
                        } else {
                            "diagnostic report"
                        };
                        self.status_message = format!("Saved {} to {}", kind, path.display());
                        self.clear_warning();
                        self.push_notification(
                            "Report Saved",
                            format!("Saved {} to {}", kind, path.display()),
                            false,
                        );
                    }
                    Err(e) => self.set_warning(format!(
                        "Failed to save report to {}: {}",
                        path.display(),
                        e
                    )),
                }
            }
            ActorCommand::SetNetworkOfflineMode(offline) => {
                if offline {
                    self.config.network_offline_mode = true;
                    self.update_cancel.store(true, Ordering::Release);
                    self.update_op_gen = self.update_op_gen.wrapping_add(1);
                    self.pending_release = None;
                    self.update_state = UpdateUiState {
                        status_text:
                            "Offline Mode active — all outbound internet access is blocked.".into(),
                        ..UpdateUiState::default()
                    };
                    self.update_seq = self.update_seq.saturating_add(1);
                    self.settings_sync_seq = self.settings_sync_seq.saturating_add(1);
                    if self.persist_config().is_ok() {
                        self.status_message =
                            "Offline Mode enabled — all outbound internet access blocked.".into();
                        self.clear_warning();
                        self.push_notification(
                            "Offline Mode Enabled",
                            "All outbound internet access is blocked. Manual and automatic update checks are disabled.",
                            false,
                        );
                    }
                } else {
                    self.config.network_offline_mode = false;
                    self.update_state.error = None;
                    if !self.update_state.checking
                        && !self.update_state.downloading
                        && self.update_state.available_tag.is_empty()
                    {
                        self.update_state.status_text = default_update_status_text(&self.config);
                    }
                    self.update_seq = self.update_seq.saturating_add(1);
                    self.settings_sync_seq = self.settings_sync_seq.saturating_add(1);
                    if self.persist_config().is_ok() {
                        self.status_message =
                            "Internet access restored for opt-in update checks.".into();
                        self.clear_warning();
                        self.push_notification(
                            "Internet Access Restored",
                            "Opt-in GitHub Releases update checks are available again.",
                            false,
                        );
                    }
                }
            }
            ActorCommand::CheckForUpdates { manual } => {
                if self.config.network_offline_mode {
                    self.update_state.checking = false;
                    self.update_state.downloading = false;
                    self.update_state.error = Some(
                        "Offline Mode is enabled — disconnect switch blocks all internet access."
                            .into(),
                    );
                    self.update_state.status_text =
                        "Offline Mode active — all outbound internet access is blocked.".into();
                    self.update_seq = self.update_seq.saturating_add(1);
                    if manual {
                        self.push_notification(
                            "Offline Mode Active",
                            "Disable 'Disconnect from Internet (Offline Mode)' in Settings to check for updates.",
                            true,
                        );
                    }
                    return true;
                }
                if self.update_state.checking || self.update_state.downloading {
                    return true;
                }
                let Some(transport) = self.update_transport.clone() else {
                    self.update_state.error =
                        Some("Update transport is unavailable in this environment.".into());
                    self.update_seq = self.update_seq.saturating_add(1);
                    if manual {
                        self.push_notification(
                            "Update Check Unavailable",
                            "No HTTPS update transport is configured.",
                            true,
                        );
                    }
                    return true;
                };

                self.update_threads.retain(|h| !h.is_finished());
                let cancel = Arc::new(AtomicBool::new(false));
                self.update_cancel = Arc::clone(&cancel);
                self.update_op_gen = self.update_op_gen.wrapping_add(1);
                let generation = self.update_op_gen;

                self.update_state.checking = true;
                self.update_state.error = None;
                self.update_state.status_text = "Checking GitHub Releases...".into();
                self.update_seq = self.update_seq.saturating_add(1);

                let include_prerelease = self.config.auto_update_include_prerelease;
                let policy = NetworkPolicy::from_config(&self.config);
                let self_tx = self.wake_tx.clone();

                match thread::Builder::new()
                    .name("omenmon-update-check".into())
                    .spawn(move || {
                        let svc = UpdaterService::new(ArcUpdateTransport(transport));
                        let outcome = svc.check_for_update(
                            env!("CARGO_PKG_VERSION"),
                            include_prerelease,
                            policy,
                            &cancel,
                        );
                        let _ = self_tx.send(ActorCommand::UpdateCheckCompleted {
                            generation,
                            manual,
                            outcome,
                        });
                    }) {
                    Ok(handle) => self.update_threads.push(handle),
                    Err(e) => {
                        let msg = format!("Failed to start update check thread: {}", e);
                        self.update_state.checking = false;
                        self.update_state.error = Some(msg.clone());
                        self.update_state.status_text = "Update check failed.".into();
                        self.update_seq = self.update_seq.saturating_add(1);
                        if manual {
                            self.push_notification("Update Check Failed", msg, true);
                        }
                    }
                }
            }
            ActorCommand::UpdateCheckCompleted {
                generation,
                manual,
                outcome,
            } => {
                if generation != self.update_op_gen || self.config.network_offline_mode {
                    return true;
                }
                self.update_state.checking = false;
                match outcome {
                    Ok(UpdateCheckOutcome::UpToDate { latest_version, .. }) => {
                        self.config.auto_update_last_check_unix = current_unix_timestamp();
                        let _ = self.persist_config();
                        self.pending_release = None;
                        self.clear_available_update_fields();
                        self.update_state.error = None;
                        let latest_str = match latest_version {
                            Some(v) => format!("v{}", v),
                            None => format!("v{}", env!("CARGO_PKG_VERSION")),
                        };
                        self.update_state.status_text = format!(
                            "Up to date (v{}, latest: {}).",
                            env!("CARGO_PKG_VERSION"),
                            latest_str
                        );
                        self.update_seq = self.update_seq.saturating_add(1);
                        if manual {
                            self.push_notification(
                                "OmenMon is Up to Date",
                                format!(
                                    "You are running the latest version (v{}).",
                                    env!("CARGO_PKG_VERSION")
                                ),
                                false,
                            );
                        }
                    }
                    Ok(UpdateCheckOutcome::UpdateAvailable(info)) => {
                        self.config.auto_update_last_check_unix = current_unix_timestamp();
                        let _ = self.persist_config();
                        if !manual
                            && !self.config.auto_update_skipped_tag.is_empty()
                            && self
                                .config
                                .auto_update_skipped_tag
                                .eq_ignore_ascii_case(&info.tag_name)
                        {
                            self.pending_release = None;
                            self.clear_available_update_fields();
                            self.update_state.error = None;
                            self.update_state.status_text = format!(
                                "Skipped update {} (click Check for Updates Now to inspect).",
                                info.tag_name
                            );
                            self.update_seq = self.update_seq.saturating_add(1);
                            return true;
                        }
                        let tag = info.tag_name.clone();
                        let version = format!("v{}", info.version);
                        self.update_state.available_tag = tag.clone();
                        self.update_state.available_version = version;
                        self.update_state.available_prerelease = info.prerelease;
                        self.update_state.release_notes = info.body.clone();
                        self.update_state.release_html_url = info.html_url.clone();
                        self.update_state.error = None;
                        self.update_state.status_text = format!("Update {} available!", tag);
                        self.pending_release = Some(info);
                        self.update_seq = self.update_seq.saturating_add(1);
                        self.push_notification(
                            "Update Available",
                            format!(
                                "OmenMon {} is available. Open Settings or click the Update badge to install.",
                                tag
                            ),
                            false,
                        );
                    }
                    Err(UpdateError::Cancelled) => {
                        self.update_state.error = None;
                        self.update_state.status_text = "Update check cancelled.".into();
                        self.update_seq = self.update_seq.saturating_add(1);
                    }
                    Err(UpdateError::OfflineModeEnabled) => {
                        self.update_state.error = None;
                        self.update_state.status_text =
                            "Offline Mode active — all outbound internet access is blocked.".into();
                        self.update_seq = self.update_seq.saturating_add(1);
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        self.update_state.error = Some(msg.clone());
                        self.update_state.status_text = "Update check failed.".into();
                        self.update_seq = self.update_seq.saturating_add(1);
                        if manual {
                            self.push_notification("Update Check Failed", msg, true);
                        }
                    }
                }
            }
            ActorCommand::DownloadAndInstallUpdate => {
                if self.config.network_offline_mode {
                    self.update_state.error = Some(
                        "Offline Mode is enabled — disconnect switch blocks all internet access."
                            .into(),
                    );
                    self.update_seq = self.update_seq.saturating_add(1);
                    self.push_notification(
                        "Offline Mode Active",
                        "Disable Offline Mode in Settings before downloading updates.",
                        true,
                    );
                    return true;
                }
                if self.update_state.downloading {
                    return true;
                }
                let Some(release) = self.pending_release.clone() else {
                    self.update_state.error = Some(
                        "No update release is staged. Click Check for Updates Now first.".into(),
                    );
                    self.update_seq = self.update_seq.saturating_add(1);
                    return true;
                };
                let Some(transport) = self.update_transport.clone() else {
                    self.update_state.error =
                        Some("Update transport is unavailable in this environment.".into());
                    self.update_seq = self.update_seq.saturating_add(1);
                    return true;
                };
                let current_exe = match self.current_exe_override.clone() {
                    Some(path) => path,
                    None => match std::env::current_exe() {
                        Ok(path) => path,
                        Err(e) => {
                            let msg = format!("Could not determine current executable path: {}", e);
                            self.update_state.error = Some(msg.clone());
                            self.update_seq = self.update_seq.saturating_add(1);
                            self.push_notification("Update Install Failed", msg, true);
                            return true;
                        }
                    },
                };

                self.update_threads.retain(|h| !h.is_finished());
                let cancel = Arc::new(AtomicBool::new(false));
                self.update_cancel = Arc::clone(&cancel);
                self.update_op_gen = self.update_op_gen.wrapping_add(1);
                let generation = self.update_op_gen;

                self.update_state.checking = false;
                self.update_state.downloading = true;
                self.update_state.download_percent = 0;
                self.update_state.error = None;
                self.update_state.ready_to_restart = false;
                self.update_state.relaunch_exe = None;
                self.update_state.status_text = format!("Downloading {}...", release.tag_name);
                self.update_seq = self.update_seq.saturating_add(1);

                let policy = NetworkPolicy::from_config(&self.config);
                let self_tx = self.wake_tx.clone();

                match thread::Builder::new()
                    .name("omenmon-update-install".into())
                    .spawn(move || {
                        let svc = UpdaterService::new(ArcUpdateTransport(transport));
                        let mut last_sent_pct: Option<u8> = None;
                        let mut last_sent_stage = None;
                        let mut last_sent_at = Instant::now()
                            .checked_sub(Duration::from_secs(1))
                            .unwrap_or_else(Instant::now);
                        let progress_tx = self_tx.clone();
                        let outcome = svc.download_verify_and_install(
                            &release,
                            &current_exe,
                            policy,
                            &cancel,
                            |prog| {
                                let now = Instant::now();
                                let stage_changed = last_sent_stage != Some(prog.stage);
                                let pct_changed = last_sent_pct != Some(prog.percent);
                                let interval_ok = now.saturating_duration_since(last_sent_at)
                                    >= Duration::from_millis(80);
                                if stage_changed
                                    || (pct_changed && interval_ok)
                                    || prog.percent == 100
                                {
                                    last_sent_stage = Some(prog.stage);
                                    last_sent_pct = Some(prog.percent);
                                    last_sent_at = now;
                                    let _ =
                                        progress_tx.send(ActorCommand::UpdateDownloadProgress {
                                            generation,
                                            progress: prog,
                                        });
                                }
                            },
                        );
                        let _ = self_tx.send(ActorCommand::UpdateInstallCompleted {
                            generation,
                            outcome,
                        });
                    }) {
                    Ok(handle) => self.update_threads.push(handle),
                    Err(e) => {
                        let msg = format!("Failed to start update installer thread: {}", e);
                        self.update_state.downloading = false;
                        self.update_state.error = Some(msg.clone());
                        self.update_seq = self.update_seq.saturating_add(1);
                        self.push_notification("Update Install Failed", msg, true);
                    }
                }
            }
            ActorCommand::UpdateDownloadProgress {
                generation,
                progress,
            } => {
                if generation != self.update_op_gen
                    || self.config.network_offline_mode
                    || !self.update_state.downloading
                {
                    return true;
                }
                self.update_state.download_percent = progress.percent.min(100);
                self.update_state.status_text = progress.message;
                self.update_seq = self.update_seq.saturating_add(1);
            }
            ActorCommand::UpdateInstallCompleted {
                generation,
                outcome,
            } => {
                if generation != self.update_op_gen || self.config.network_offline_mode {
                    return true;
                }
                self.update_state.downloading = false;
                match outcome {
                    Ok(staged) => {
                        self.update_state.download_percent = 100;
                        self.update_state.error = None;
                        self.update_state.ready_to_restart = true;
                        self.update_state.relaunch_exe = Some(staged.updated_gui_exe);
                        self.update_state.status_text = format!(
                            "Update {} verified & staged — restarting...",
                            staged.release_tag
                        );
                        self.update_seq = self.update_seq.saturating_add(1);
                    }
                    Err(UpdateError::Cancelled) => {
                        self.update_state.download_percent = 0;
                        self.update_state.error = None;
                        self.update_state.status_text = "Update download cancelled.".into();
                        self.update_seq = self.update_seq.saturating_add(1);
                    }
                    Err(UpdateError::OfflineModeEnabled) => {
                        self.update_state.download_percent = 0;
                        self.update_state.error = None;
                        self.update_state.status_text =
                            "Offline Mode active — all outbound internet access is blocked.".into();
                        self.update_seq = self.update_seq.saturating_add(1);
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        self.update_state.download_percent = 0;
                        self.update_state.error = Some(msg.clone());
                        self.update_state.status_text = "Update installation failed.".into();
                        self.update_seq = self.update_seq.saturating_add(1);
                        self.push_notification("Update Install Failed", msg, true);
                    }
                }
            }
            ActorCommand::CancelUpdate => {
                self.update_cancel.store(true, Ordering::Release);
                self.update_op_gen = self.update_op_gen.wrapping_add(1);
                let was_active = self.update_state.checking || self.update_state.downloading;
                self.update_state.checking = false;
                self.update_state.downloading = false;
                self.update_state.download_percent = 0;
                self.update_state.error = None;
                if was_active {
                    self.update_state.status_text = "Update cancelled.".into();
                    self.update_seq = self.update_seq.saturating_add(1);
                }
            }
            ActorCommand::SkipUpdateVersion(tag) => {
                let clean = tag.trim().to_string();
                self.config.auto_update_skipped_tag = clean.clone();
                self.config.sanitize_bounds();
                self.pending_release = None;
                self.clear_available_update_fields();
                self.update_state.error = None;
                self.update_state.status_text = if clean.is_empty() {
                    default_update_status_text(&self.config)
                } else {
                    format!("Skipped update {}.", clean)
                };
                let _ = self.persist_config();
                self.update_seq = self.update_seq.saturating_add(1);
            }
        }
        true
    }

    fn clear_available_update_fields(&mut self) {
        self.update_state.available_tag.clear();
        self.update_state.available_version.clear();
        self.update_state.available_prerelease = false;
        self.update_state.release_notes.clear();
        self.update_state.release_html_url.clear();
    }

    fn maybe_trigger_auto_update_check(&mut self) {
        if self.config.network_offline_mode || !self.config.auto_update_enabled {
            return;
        }
        if self.update_transport.is_none()
            || self.update_state.checking
            || self.update_state.downloading
            || self.update_state.ready_to_restart
        {
            return;
        }
        let now_mono = self.clock.now();
        if now_mono.saturating_duration_since(self.actor_started_at) < self.startup_auto_check_delay
        {
            return;
        }
        if self.config.auto_update_interval_hours == 0 {
            if self.last_auto_check_attempt_at.is_some() {
                return;
            }
        } else if let Some(last_attempt) = self.last_auto_check_attempt_at
            && now_mono.saturating_duration_since(last_attempt) < Duration::from_secs(3600)
        {
            return;
        }
        if !should_auto_check(&self.config, current_unix_timestamp()) {
            return;
        }
        self.last_auto_check_attempt_at = Some(now_mono);
        let _ = self.handle_command(ActorCommand::CheckForUpdates { manual: false });
    }

    fn apply_fan_max(&mut self, enable: bool, preserve_program: bool) {
        if self.platform.has_max_fan_freeze() {
            if enable {
                let can_write_levels = self.platform.bios.is_some()
                    || (self.platform.fan_level_use_ec && self.platform.ec.is_some());
                if !can_write_levels {
                    self.set_warning(format!(
                        "Safe Max Fan failed on board {}: no fan-level hardware interface available.",
                        self.platform.product_id
                    ));
                    return;
                }
                if self.is_fan_off {
                    let _ = self.platform.set_fan_off(false);
                    self.is_fan_off = false;
                }
                let ceiling = self.writable_ceiling();
                // Terminate active curve BEFORE writing (ceiling, ceiling) when not preserving
                // so `release_manual_fan_control()` cannot overwrite (ceiling, ceiling) with 0xFF!
                if !preserve_program && self.fan_runner.is_enabled() {
                    self.max_fan_suspended_program = false;
                    let _ = self
                        .fan_runner
                        .terminate_with_mode_restore(&self.platform, false);
                }
                if let Err(e) = self.platform.set_fan_levels(ceiling, ceiling) {
                    self.set_warning(format!(
                        "Safe Max Fan failed on board {}: {}",
                        self.platform.product_id, e
                    ));
                    return;
                }
                if preserve_program
                    && self.fan_runner.is_enabled()
                    && self.fan_runner.pause_for_override()
                {
                    self.max_fan_suspended_program = true;
                }
                if !preserve_program {
                    self.autocal_suspended_program = false;
                }
                self.is_fan_max = true;
                self.manual_override_active = false;
                self.manual_target_levels = Some((ceiling, ceiling));
                self.manual_cpu_percent = 100;
                self.manual_gpu_percent = 100;
                self.manual_fan_percent = 100;
                let now = self.clock.now();
                self.last_countdown_maint_at = Some(now);
                self.last_bios_manual_refresh_at = Some(now);
                let _ = self
                    .fan_runner
                    .update_countdown(&self.platform, true, false);
                if let Ok(cd) = self.platform.get_countdown() {
                    self.last_countdown_secs = Some(cd);
                }
                self.status_message = format!(
                    "Safe Max Fan engaged (Level {}/55 on board {}).",
                    ceiling, self.platform.product_id
                );
                self.set_warning(format!(
                    "Board {} has known MaxFan firmware-freeze risk; capped safely to level {}/55 instead of BIOS SetMaxFan(true).",
                    self.platform.product_id, ceiling
                ));
            } else {
                // Release BOTH BIOS MaxFan and the freeze-safe manual level override so fans
                // return to automatic firmware control instead of remaining pinned at Level 54!
                let _ = self.platform.set_max_fan(false);
                let _ = self.platform.release_manual_fan_control();
                self.is_fan_max = false;
                self.manual_override_active = false;
                self.manual_target_levels = None;
                self.manual_cpu_percent = 0;
                self.manual_gpu_percent = 0;
                self.manual_fan_percent = 0;
                let resumed =
                    if std::mem::take(&mut self.max_fan_suspended_program) && !self.is_fan_off {
                        matches!(self.fan_runner.resume(&self.platform), Ok(true))
                    } else {
                        false
                    };
                if !resumed && let Some(mode) = parse_ui_fan_mode(&self.fan_mode_label) {
                    let _ = self.platform.set_fan_mode(mode);
                }
                self.clear_warning();
                self.status_message = if resumed {
                    format!(
                        "Safe Max Fan released; resumed fan program '{}'.",
                        self.fan_runner.name()
                    )
                } else {
                    "Safe Max Fan released; automatic fan control restored.".into()
                };
            }
            self.schedule_fast_repoll();
            return;
        }

        if enable && self.is_fan_off {
            let _ = self.platform.set_fan_off(false);
            self.is_fan_off = false;
        }
        // When user explicitly engages Max Fan (`!preserve_program`) with BIOS present, stop any
        // active curve BEFORE calling `set_max_fan(true)` so `release_manual_fan_control()` cannot
        // cancel the BIOS Max Fan latch afterwards.
        if enable
            && !preserve_program
            && self.platform.bios.is_some()
            && self.fan_runner.is_enabled()
        {
            self.max_fan_suspended_program = false;
            let _ = self
                .fan_runner
                .terminate_with_mode_restore(&self.platform, false);
        }

        match self.platform.set_max_fan(enable) {
            Ok(()) => {
                self.is_fan_max = enable;
                if enable {
                    if preserve_program
                        && self.fan_runner.is_enabled()
                        && self.fan_runner.pause_for_override()
                    {
                        self.max_fan_suspended_program = true;
                    }
                    if !preserve_program {
                        self.autocal_suspended_program = false;
                    }
                    self.manual_override_active = false;
                    self.manual_target_levels = None;
                    self.manual_cpu_percent = 100;
                    self.manual_gpu_percent = 100;
                    self.manual_fan_percent = 100;
                } else {
                    self.manual_cpu_percent = 0;
                    self.manual_gpu_percent = 0;
                    self.manual_fan_percent = 0;
                    if std::mem::take(&mut self.max_fan_suspended_program)
                        && !self.is_fan_off
                        && !self.manual_override_active
                    {
                        let _ = self.fan_runner.resume(&self.platform);
                    }
                }
                if let Some(warn_msg) = self.platform.bios.as_ref().and_then(|b| b.last_warning()) {
                    self.set_warning(warn_msg);
                } else {
                    self.clear_warning();
                }
                self.status_message =
                    format!("Max Fan {}", if enable { "engaged" } else { "released" });
                self.schedule_fast_repoll();
            }
            Err(e) => self.set_warning(format!("SetMaxFan({}) failed: {}", enable, e)),
        }
    }

    fn apply_fan_off(&mut self, off: bool) {
        if off && self.fan_runner.is_enabled() {
            let _ = self
                .fan_runner
                .terminate_with_mode_restore(&self.platform, false);
        }
        if off && self.is_fan_max {
            self.apply_fan_max(false, false);
        }
        match self.platform.set_fan_off(off) {
            Ok(()) => {
                self.is_fan_off = off;
                if off {
                    self.max_fan_suspended_program = false;
                    self.autocal_suspended_program = false;
                    self.manual_override_active = false;
                    self.manual_target_levels = None;
                    self.manual_cpu_percent = 0;
                    self.manual_gpu_percent = 0;
                    self.manual_fan_percent = 0;
                }
                self.status_message = format!(
                    "Fan Off switch {}",
                    if off { "engaged" } else { "released" }
                );
                self.clear_warning();
                self.schedule_fast_repoll();
            }
            Err(e) => self.set_warning(format!("SetFanOff({}) failed: {}", off, e)),
        }
    }

    fn apply_manual_levels(&mut self, cpu_level: u8, gpu_level: u8, ui_percents: Option<(u8, u8)>) {
        if self.fan_runner.is_enabled() {
            let _ = self
                .fan_runner
                .terminate_with_mode_restore(&self.platform, false);
        }
        self.max_fan_suspended_program = false;
        self.autocal_suspended_program = false;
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
        let (cpu_pct, gpu_pct) = ui_percents.unwrap_or_else(|| {
            (
                fan_level_to_percent(safe_cpu, ceiling),
                fan_level_to_percent(safe_gpu, ceiling),
            )
        });

        match self.platform.set_fan_levels(safe_cpu, safe_gpu) {
            Ok(()) => {
                self.manual_override_active = true;
                self.manual_target_levels = Some((safe_cpu, safe_gpu));
                self.manual_cpu_percent = cpu_pct;
                self.manual_gpu_percent = gpu_pct;
                self.manual_fan_percent = cpu_pct.max(gpu_pct);
                let now = self.clock.now();
                self.last_countdown_maint_at = Some(now);
                self.last_bios_manual_refresh_at = Some(now);
                let extend_secs = self
                    .config
                    .fan_countdown_extend_interval
                    .min(u8::MAX as u16) as u8;
                if self.platform.ec.is_some()
                    && !self
                        .platform
                        .ec
                        .as_ref()
                        .is_some_and(|e| e.is_in_resume_grace())
                    && self.platform.set_countdown(extend_secs).is_ok()
                {
                    self.last_countdown_secs = Some(extend_secs);
                }
                self.status_message = format!(
                    "Manual fan level applied: CPU={}/{} ({}%) GPU={}/{} ({}%)",
                    safe_cpu, ceiling, cpu_pct, safe_gpu, ceiling, gpu_pct
                );
                self.clear_warning();
                self.schedule_fast_repoll();
            }
            Err(e) => self.set_warning(format!("SetFanLevels failed: {}", e)),
        }
    }

    fn maintain_manual_countdown(&mut self, in_resume_grace: bool, autocal_running: bool) {
        let holding_manual_levels =
            self.manual_override_active || (self.is_fan_max && self.platform.has_max_fan_freeze());
        if !holding_manual_levels || in_resume_grace || autocal_running {
            return;
        }
        let now = self.clock.now();
        if self
            .last_countdown_maint_at
            .is_some_and(|last| now.saturating_duration_since(last) < Duration::from_secs(1))
        {
            return;
        }
        self.last_countdown_maint_at = Some(now);

        let threshold_secs = self
            .config
            .update_program_interval
            .max(15)
            .saturating_add(self.config.fan_countdown_extend_threshold);
        let extend_secs = self
            .config
            .fan_countdown_extend_interval
            .min(u8::MAX as u16) as u8;

        if self.platform.ec.is_some() {
            if let Ok(cd) = self.platform.get_countdown() {
                self.last_countdown_secs = Some(cd);
                if (cd as u16) < threshold_secs {
                    if (cd == 0 || !self.platform.fan_level_use_ec)
                        && let Some((c, g)) = self.manual_target_levels
                    {
                        let _ = self.platform.set_fan_levels(c, g);
                    }
                    if self.platform.set_countdown(extend_secs).is_ok() {
                        self.last_countdown_secs = Some(extend_secs);
                    }
                }
            }
        } else {
            // BIOS-only host without EC countdown register: refresh BIOS fan levels periodically
            let refresh_secs = u64::from((self.config.fan_countdown_extend_interval / 2).max(30));
            let due = self.last_bios_manual_refresh_at.is_none_or(|last| {
                now.saturating_duration_since(last) >= Duration::from_secs(refresh_secs)
            });
            if due && let Some((c, g)) = self.manual_target_levels {
                let _ = self.platform.set_fan_levels(c, g);
                self.last_bios_manual_refresh_at = Some(now);
            }
        }
    }

    fn record_telemetry_history_if_due(&mut self, sampled_any: bool) {
        if !sampled_any {
            return;
        }
        let now = self.clock.now();
        let due = self
            .last_history_sample_at
            .is_none_or(|last| now.saturating_duration_since(last) >= Duration::from_secs(1));
        if !due {
            return;
        }
        self.last_history_sample_at = Some(now);
        push_ring_u8(&mut self.cpu_temp_history, self.last_cpu_temp_c);
        push_ring_u8(&mut self.gpu_temp_history, self.last_gpu_temp_c);
        push_ring_u16(&mut self.cpu_rpm_history, self.last_cpu_rpm);
        push_ring_u16(&mut self.gpu_rpm_history, self.last_gpu_rpm);
        self.history_seq = self.history_seq.saturating_add(1);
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

        self.autocal_finished.store(false, Ordering::SeqCst);
        self.autocal_suspended_program = if self.fan_runner.is_enabled() {
            matches!(self.fan_runner.suspend(&self.platform), Ok(true))
        } else {
            false
        };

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
        let finished_flag = Arc::clone(&self.autocal_finished);
        let wake_tx = self.wake_tx.clone();
        let mut sweep_cfg = self.autocal_sweep_config.clone().unwrap_or_default();
        sweep_cfg.configured_max_level = self.writable_ceiling();
        sweep_cfg.fan_level_use_ec = self.config.fan_level_use_ec;
        sweep_cfg.fan_rpm_sources = Some(self.platform.fan_rpm_sources);

        if let Some(prev) = self.autocal_thread.take() {
            let _ = prev.join();
        }
        match thread::Builder::new()
            .name("omenmon-autocal".into())
            .spawn(move || {
                // Guarantees actor wakeup & fan-program resume on ok, error, cancel, AND panic.
                let _finish_guard = AutoCalFinishNotifier {
                    finished: finished_flag,
                    wake_tx,
                };
                let scanner = EcDiffScanner::new(ec, bios, clock, &preset).with_config(sweep_cfg);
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
            }) {
            Ok(handle) => {
                self.autocal_thread = Some(handle);
            }
            Err(e) => {
                if let Ok(mut st) = self.autocal_state.lock() {
                    st.running = false;
                    st.phase = "error".into();
                    st.detail = format!("Failed to spawn Auto-Calibration thread: {}", e);
                    st.error = Some(e.to_string());
                }
                if std::mem::take(&mut self.autocal_suspended_program) {
                    let _ = self.fan_runner.resume(&self.platform);
                }
                self.set_warning(format!("Failed to start Auto-Calibration thread: {}", e));
            }
        }
    }

    /// 3-Tier Fast-EC + Cached-WMI sensor pass:
    /// - Fast tier (every tick): reads all active EC sensors in a SINGLE `Global\Access_EC`
    ///   lock via `EcIo::read_registers()`, skipping collapsed auxiliary sensors (`TNT2–TNT5`)
    ///   when `use_flag == false && !(window_visible && show_all_sensors)`.
    /// - Medium tier (~1000 ms in live mode, or whenever `CPUT` is invalid/missing): queries
    ///   WMI BIOS `get_temperature()` and caches the result between ticks.
    fn poll_sensors_single_pass(&mut self) -> (u8, u8, u8, Vec<SensorReading>) {
        let max_believable = self.platform.max_believable_temp;
        let policy = self
            .platform
            .preset
            .temp_policy
            .unwrap_or(TempPolicy::MaxOfCputAndWmi);

        // 1. Collect all active EC sensor registers + XFCD countdown for ONE batched EC lock
        let sensor_count = self.platform.sensors.len();
        let mut ec_indices: Vec<usize> = Vec::with_capacity(sensor_count);
        let mut ec_regs: Vec<u8> = Vec::with_capacity(sensor_count + 1);
        for (idx, s) in self.platform.sensors.iter().enumerate() {
            if s.source != SensorSource::Ec {
                continue;
            }
            let is_cput = s.name.eq_ignore_ascii_case("CPUT");
            let is_gptm = s.name.eq_ignore_ascii_case("GPTM");
            let should_read =
                is_cput || is_gptm || s.use_flag || (self.window_visible && self.show_all_sensors);
            if should_read {
                ec_indices.push(idx);
                ec_regs.push(s.reg);
            }
        }
        let countdown_slot = ec_regs.len();
        ec_regs.push(self.platform.preset.countdown_reg);

        let mut ec_readings: Vec<Option<u8>> = vec![None; sensor_count];
        if let Some(ref ec) = self.platform.ec {
            let mut raw_vals = vec![0u8; ec_regs.len()];
            if ec.read_registers(&ec_regs, &mut raw_vals).is_ok() {
                for (&sensor_idx, &raw) in ec_indices.iter().zip(raw_vals.iter()) {
                    if raw > 0 && raw <= max_believable {
                        ec_readings[sensor_idx] = Some(raw);
                    }
                }
                self.last_countdown_secs = Some(raw_vals[countdown_slot]);
            } else {
                // Fallback per-register if one register in the batch timed out transiently
                for (&sensor_idx, &reg) in ec_indices.iter().zip(ec_regs.iter()) {
                    if let Ok(raw) = ec.read_byte(reg)
                        && raw > 0
                        && raw <= max_believable
                    {
                        ec_readings[sensor_idx] = Some(raw);
                    }
                }
                self.last_countdown_secs = ec.read_byte(self.platform.preset.countdown_reg).ok();
            }
        } else {
            self.last_countdown_secs = None;
        }

        // Extract CPUT & GPTM from the single batch (with Issue #66 sticky GPTM latch)
        let mut cput_reading: Option<u8> = None;
        let mut gpu_temp_c: u8 = 0;
        for (idx, s) in self.platform.sensors.iter().enumerate() {
            if s.source == SensorSource::Ec {
                if s.name.eq_ignore_ascii_case("CPUT") {
                    cput_reading = ec_readings[idx];
                } else if s.name.eq_ignore_ascii_case("GPTM")
                    && let Some(val) = ec_readings[idx]
                {
                    gpu_temp_c = val;
                    self.gpu_temp_observed = true;
                }
            }
        }

        // 2. Medium tier (~1000 ms in live mode): WMI BIOS temp (never bypasses 1 Hz cap
        //    when EC CPUT is missing/0xFF on 2023+ boards or EC-less hosts).
        let now = Instant::now();
        let medium_due = is_medium_bios_poll_due(self.live_mode, self.last_medium_poll, now);
        if medium_due {
            self.last_bios_temp_c = self
                .platform
                .bios
                .as_ref()
                .and_then(|b| b.get_temperature().ok())
                .filter(|&v| v > 0 && v <= max_believable);
            self.last_medium_poll = Some(now);
        }
        let bios_reading = self.last_bios_temp_c;

        // 3. Assemble sensor vector & compute max_temp_c across use_flag == true sensors
        let mut max_temp_c: u8 = 0;
        let mut sensors = Vec::with_capacity(sensor_count);
        for (idx, s) in self.platform.sensors.iter().enumerate() {
            let reading = match s.source {
                SensorSource::Ec => ec_readings[idx],
                SensorSource::Bios => bios_reading,
            };
            if s.use_flag
                && let Some(val) = reading
                && val > max_temp_c
            {
                max_temp_c = val;
            }
            sensors.push(SensorReading {
                name: s.name.clone(),
                source: s.source.as_str().to_string(),
                reg: s.reg,
                use_flag: s.use_flag,
                temp_c: reading,
            });
        }

        // Derive CPU temperature according to TempPolicy without issuing extra reads
        let cpu_temp_c = match policy {
            TempPolicy::EcOnly => cput_reading.unwrap_or(0),
            TempPolicy::BiosOnly => bios_reading.unwrap_or(0),
            TempPolicy::MaxOfCputAndWmi | TempPolicy::Default => {
                cput_reading.unwrap_or(0).max(bios_reading.unwrap_or(0))
            }
        };

        (cpu_temp_c, gpu_temp_c, max_temp_c, sensors)
    }

    fn poll_slow_tier_if_due(&mut self, autocal_running: bool, in_resume_grace: bool) {
        if !self.live_mode || !self.window_visible || autocal_running || in_resume_grace {
            return;
        }
        let now = Instant::now();
        let due = self
            .last_slow_poll
            .is_none_or(|last| now.saturating_duration_since(last) >= Duration::from_secs(4));
        if !due {
            return;
        }
        self.last_slow_poll = Some(now);

        if let Ok(hz) = self.display.current_refresh_rate() {
            self.display_refresh_rate_hz = hz;
        }
        if let Ok(rates) = self.display.available_refresh_rates()
            && !rates.is_empty()
        {
            self.available_refresh_rates = rates;
        }
        if !self.manual_override_active
            && !self.is_fan_max
            && !self.is_fan_off
            && let Ok(mode) = self.platform.get_fan_mode()
        {
            self.fan_mode_label = fan_mode_display_name(mode);
        }
        if let Ok(off) = self.platform.get_fan_off() {
            self.is_fan_off = off;
        }
        if let Some(ref bios) = self.platform.bios {
            if !self.platform.has_max_fan_freeze()
                && let Ok(mf) = bios.get_max_fan()
            {
                self.is_fan_max = mf;
            }
            if let Ok(ad) = bios.get_adapter() {
                self.adapter_status = ad;
            }
            if let Ok(th) = bios.get_throttling() {
                self.throttling = th;
            }
        }
    }

    fn poll_and_build_snapshot(&mut self) -> MonitorSnapshot {
        self.handle_autocal_completion();

        // Single GetSystemPowerStatus syscall shared across AcFlickerGuard, BatteryGlitchGuard,
        // PowerPolicy, and this snapshot!
        let pwr_status = self.power_cache.refresh();

        let autocal_running = self
            .autocal_state
            .lock()
            .map(|s| s.running)
            .unwrap_or(false);

        let need_temp_poll = self.window_visible
            || self.config.gui_dynamic_icon
            || self.config.thermal_panic_enabled
            || self.fan_runner.is_enabled();
        let need_fan_poll = self.window_visible
            || (self.config.fan_data_pipe_server && self.fan_pipe.client_count() > 0)
            || self.fan_runner.is_enabled();

        if need_temp_poll {
            let (cpu_c, gpu_c, max_c, sensors) = self.poll_sensors_single_pass();
            self.last_cpu_temp_c = cpu_c;
            self.last_gpu_temp_c = gpu_c;
            self.last_max_temp_c = max_c;
            self.last_sensors = sensors;
        }

        if need_fan_poll {
            let (r0, r1) = self.platform.get_fan_speeds();
            self.last_cpu_rpm = r0;
            self.last_gpu_rpm = r1;
            self.last_fan_levels = self.platform.get_fan_levels();
        }

        let cpu_temp_c = self.last_cpu_temp_c;
        let gpu_temp_c = self.last_gpu_temp_c;
        let max_temp_c = self.last_max_temp_c;
        let gpu_temp_observed =
            self.gpu_temp_observed || self.platform.has_observed_gpu_temperature();
        let gpu_parked = gpu_temp_c == 0;
        let cpu_rpm = self.last_cpu_rpm;
        let gpu_rpm = self.last_gpu_rpm;
        let fan_levels = self.last_fan_levels;

        // Publish fan RPM telemetry over \\.\pipe\OmenMon_FanData only when fresh RPMs were polled
        // (avoids caching/serving stale RPMs when GUI is hidden with 0 connected clients).
        if need_fan_poll && self.config.fan_data_pipe_server {
            self.fan_pipe.publish(cpu_rpm as i32, gpu_rpm as i32);
        }

        // Append 1-Hz telemetry ring-buffer sample for Aurora 60s sparklines.
        self.record_telemetry_history_if_due(need_temp_poll || need_fan_poll);

        // Run unified power & safety policy tick. Only pass a temperature when we did a
        // fresh hardware read (honoring v1.2.1 ThermalPanic + dynamic icon safety).
        let panic_temp_sample = if need_temp_poll {
            Some(if max_temp_c > 0 {
                max_temp_c
            } else {
                cpu_temp_c
            })
        } else {
            None
        };
        let decision = self.policy.tick(panic_temp_sample);

        match decision.thermal_panic {
            ThermalPanicAction::EngageMaxFan => {
                self.apply_fan_max(true, true);
                let hot_c = max_temp_c.max(cpu_temp_c);
                let (title, msg) = format_thermal_panic_message(
                    hot_c,
                    self.config.thermal_panic_temperature,
                    self.config.temperature_use_fahrenheit,
                    &self.config,
                );
                self.set_warning(msg.clone());
                self.push_notification(title, msg, true);
            }
            ThermalPanicAction::Release => {
                self.apply_fan_max(false, true);
                let msg = localized_msg(
                    &self.config,
                    "ThermalPanicCleared",
                    "Temperature normalized — normal fan control restored.",
                )
                .to_string();
                self.status_message = msg.clone();
                self.push_notification("OmenMon — Thermal Panic Cleared", msg, false);
            }
            ThermalPanicAction::None => {}
        }

        // Maintain XFCD countdown for manual constant speeds and freeze-board Safe Max Fan.
        self.maintain_manual_countdown(decision.in_resume_grace, autocal_running);

        // Single BIOS heartbeat authority driven from PowerPolicy::tick() (eliminates duplicate
        // FanProgramRunner heartbeat timer while respecting resume grace & pause-on-battery).
        if !autocal_running
            && decision.bios_heartbeat_due
            && let Some(ref bios) = self.platform.bios
        {
            let _ = bios.get_fan_count();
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

            if let Err(e) = self.fan_runner.tick(&self.platform, decision.is_on_ac) {
                debug!("FanProgramRunner tick error: {}", e);
            }
        }

        // Slow-tier external hardware sync (display Hz, external mode/off/max/adapter/throttling) every ~4 s.
        self.poll_slow_tier_if_due(autocal_running, decision.in_resume_grace);

        // Only refresh full 256-byte EC dump when window is visible, EC tab is active, unpaused,
        // and throttled to <= 1 Hz in live mode.
        if self.window_visible
            && self.active_tab == EC_REGISTERS_TAB_INDEX
            && !decision.in_resume_grace
            && !self.ec_dump_paused
        {
            let now = Instant::now();
            let ec_dump_due = !self.live_mode
                || self.last_ec_dump_at.is_none_or(|t| {
                    now.saturating_duration_since(t) >= Duration::from_millis(1000)
                });
            if ec_dump_due {
                self.refresh_ec_dump();
            }
        }

        let ec_trace = if self.window_visible && self.active_tab == EC_REGISTERS_TAB_INDEX {
            self.platform
                .ec
                .as_ref()
                .map(|e| e.trace_snapshot())
                .unwrap_or_default()
        } else {
            Vec::new()
        };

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
        let unknown_model = board_id != "?" && self.config.find_model(&board_id).is_none();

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

        // Trigger opt-in background/periodic update check only when enabled, online, and due.
        self.maybe_trigger_auto_update_check();

        let color_preset_names = self.config.color_presets.keys().cloned().collect();
        let fan_program_names = self.config.fan_programs.keys().cloned().collect();
        let fan_programs = self.config.fan_programs.values().cloned().collect();
        let temp_policy_label = match self
            .platform
            .preset
            .temp_policy
            .unwrap_or(TempPolicy::MaxOfCputAndWmi)
        {
            TempPolicy::EcOnly => "CPU Package (EC Sensor)".to_string(),
            TempPolicy::BiosOnly => "CPU Package (BIOS Sensor)".to_string(),
            TempPolicy::MaxOfCputAndWmi | TempPolicy::Default => {
                "CPU Package (EC + BIOS Peak)".to_string()
            }
        };

        MonitorSnapshot {
            product_name: self.product_name.clone(),
            board_id,
            preset_display_name: self.platform.preset.display_name.clone(),
            temp_policy_label,
            unknown_model,
            is_admin: self.is_admin,
            ec_available: self.platform.ec.is_some(),
            bios_available: self.platform.bios.is_some(),
            ec_init_error: self.ec_init_error.clone(),
            bios_init_error: self.bios_init_error.clone(),
            pawnio_status: self.pawnio_status.clone(),
            config_path_display: self
                .config_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
            has_max_fan_freeze: self.platform.has_max_fan_freeze(),
            is_transcend_14: self.platform.is_transcend_14(),
            fan_writable_ceiling: ceiling,

            cpu_temp_c,
            gpu_temp_c,
            max_temp_c,
            gpu_temp_observed,
            gpu_parked,
            sensors: self.last_sensors.clone(),
            history_seq: self.history_seq,
            cpu_temp_history: self.cpu_temp_history.iter().copied().collect(),
            gpu_temp_history: self.gpu_temp_history.iter().copied().collect(),
            cpu_rpm_history: self.cpu_rpm_history.iter().copied().collect(),
            gpu_rpm_history: self.gpu_rpm_history.iter().copied().collect(),

            cpu_rpm,
            gpu_rpm,
            fan_levels,
            fan_countdown_secs: self.last_countdown_secs,
            manual_fan_percent: self.manual_fan_percent,
            manual_cpu_percent: self.manual_cpu_percent,
            manual_gpu_percent: self.manual_gpu_percent,
            manual_override_active: self.manual_override_active,
            fan_mode: self.fan_mode_label.clone(),
            is_fan_max: self.is_fan_max,
            is_fan_off: self.is_fan_off,
            active_fan_program,
            fan_program_names,
            fan_programs,

            power_source,
            adapter_status: self.adapter_status,
            throttling: self.throttling,
            gpu_mode: self.gpu_mode.clone(),
            gpu_mode_supported: self.gpu_mode_supported,
            gpu_power: self.gpu_power.clone(),
            pl1_limit: self.pl1_limit,
            pl4_limit: self.pl4_limit,
            plgpu_limit: self.plgpu_limit,
            memory_xmp_enabled: self.memory_xmp_enabled,
            memory_xmp_supported: self.memory_xmp_supported,
            idle_enabled: self.idle_enabled,
            display_refresh_rate_hz: self.display_refresh_rate_hz,
            available_refresh_rates: self.available_refresh_rates.clone(),
            battery_care_limit: self.battery_care_limit,
            battery_care_available: self.battery_care.is_some()
                && (self.battery_care_setting_name.is_some()
                    || self.battery_care_limit.is_some()
                    || self.adaptive_battery_extender.is_some()),
            battery_care_setting_name: self.battery_care_setting_name.clone(),
            adaptive_battery_extender: self.adaptive_battery_extender,

            backlight_enabled: self.backlight_enabled,
            backlight_brightness: self.backlight_brightness,
            kbd_anim_mode: self.kbd_anim_mode,
            kbd_anim_speed: self.kbd_anim_speed,
            kbd_anim_supported: false,
            kbd_color_supported: self.kbd_color_supported,
            kbd_backlight_supported: self.kbd_backlight_supported,
            kbd_unsupported_reason: self.kbd_unsupported_reason.clone(),
            color_table: self.color_table.clone(),
            color_preset_names,
            rgb_sync_seq: self.rgb_sync_seq,

            ec_dump: self.ec_dump,
            ec_diff: self.ec_diff,
            ec_dump_seq: self.ec_dump_seq,
            ec_dump_paused: self.ec_dump_paused,
            ec_trace,
            ec_last_read: self.ec_last_read,

            guards: GuardStatus {
                ac_online: decision.is_on_ac,
                battery_percent,
                battery_glitch_held: decision.battery_guard_held,
                thermal_panic_active: decision.thermal_panic_active,
                display_off_keep_awake_active: decision.display_off_keep_awake_active
                    || self.display.is_display_off_keep_awake_active(),
                in_resume_grace: decision.in_resume_grace,
                bios_heartbeat_allowed: self.policy.should_allow_bios_heartbeat(),
            },
            tasks: self.tasks,
            config: Arc::clone(&self.config_arc),
            settings_sync_seq: self.settings_sync_seq,
            last_warning: self.last_warning.clone(),
            status_message: self.status_message.clone(),
            autocal,
            diag_markdown: self.diag_markdown.clone(),
            diag_title: self.diag_title.clone(),
            diag_is_probe: self.diag_is_probe,

            notification_seq: self.notification_seq,
            notification_title: self.notification_title.clone(),
            notification_body: self.notification_body.clone(),
            notification_is_warning: self.notification_is_warning,

            ui_action_seq: self.ui_action_seq,
            pending_ui_action: self.pending_ui_action,

            update: self.update_state.clone(),
            update_seq: self.update_seq,
        }
    }
}

fn query_all_task_statuses(sched: Option<&dyn TaskSchedulerBackend>) -> TaskStatuses {
    let Some(s) = sched else {
        return TaskStatuses::default();
    };
    TaskStatuses {
        gui_enabled: query_single_task_enabled(s, TaskKind::Gui),
        key_enabled: query_single_task_enabled(s, TaskKind::Key),
        mux_enabled: query_single_task_enabled(s, TaskKind::Mux),
    }
}

fn run_actor_loop(
    deps: ActorDeps,
    rx: Receiver<ActorCommand>,
    wake_tx: Sender<ActorCommand>,
    wmi_reconnect_gen: Arc<AtomicU64>,
    latest: Arc<Mutex<MonitorSnapshot>>,
    on_snapshot: SnapshotCallback,
) {
    run_actor_loop_inner(
        deps,
        rx,
        wake_tx,
        wmi_reconnect_gen,
        latest,
        on_snapshot,
        false,
        None,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
fn run_actor_loop_inner(
    deps: ActorDeps,
    rx: Receiver<ActorCommand>,
    wake_tx: Sender<ActorCommand>,
    wmi_reconnect_gen: Arc<AtomicU64>,
    latest: Arc<Mutex<MonitorSnapshot>>,
    on_snapshot: SnapshotCallback,
    live_mode: bool,
    bios_init_error: Option<String>,
    ec_init_error: Option<String>,
) {
    let mut runtime = ActorRuntime::new(
        deps,
        live_mode,
        wake_tx,
        wmi_reconnect_gen,
        bios_init_error,
        ec_init_error,
    );

    let initial = runtime.poll_and_build_snapshot();
    *latest.lock().unwrap_or_else(|e| e.into_inner()) = initial.clone();
    on_snapshot(initial);

    // Offload initial 3x `schtasks /Query` to a background thread in live mode so hot telemetry
    // starts immediately without blocking on subprocess spawns.
    if live_mode && let Some(sched_arc) = runtime.task_scheduler.clone() {
        runtime.spawn_bg_job("omenmon-init-tasks", move || {
            BgJobResult::AllTasksQueried(query_all_task_statuses(Some(sched_arc.as_ref())))
        });
    }

    loop {
        let timeout = runtime.next_recv_timeout();
        match rx.recv_timeout(timeout) {
            Ok(cmd) => {
                if !runtime.handle_command(cmd) {
                    break;
                }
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
            Err(RecvTimeoutError::Timeout) => {
                // Clear fast re-poll marker once reached
                if runtime.fast_repoll_at.is_some_and(|t| Instant::now() >= t) {
                    runtime.fast_repoll_at = None;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }

        let _ = runtime.drain_bg_results();
        let snap = runtime.poll_and_build_snapshot();
        *latest.lock().unwrap_or_else(|e| e.into_inner()) = snap.clone();
        on_snapshot(snap);
    }
}

/// Copies UTF-8 text to the Windows clipboard as `CF_UNICODETEXT` with a short busy-retry
/// loop (`5 x 10 ms`) to handle transient lock contention with Windows Clipboard History.
pub fn copy_text_to_clipboard(text: &str) -> anyhow::Result<()> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    unsafe {
        let mut opened = false;
        let mut last_err = None;
        for attempt in 0..5 {
            match OpenClipboard(None) {
                Ok(()) => {
                    opened = true;
                    break;
                }
                Err(e) => {
                    last_err = Some(e);
                    if attempt < 4 {
                        thread::sleep(Duration::from_millis(10));
                    }
                }
            }
        }
        if !opened {
            return Err(anyhow::anyhow!(
                "OpenClipboard failed after 5 attempts: {:?}",
                last_err
            ));
        }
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
    use omenmon_core::hw::battery_care::{
        ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME, BiosBatterySetting,
    };
    use omenmon_core::hw::bios_types::*;
    use omenmon_core::hw::ec_trace::EcTraceEntry;
    use omenmon_core::hw::traits::{BiosClient, EcIo, PowerStatus, TaskStatus};
    use omenmon_core::hw::wmi_info::{BaseboardInfo, SystemMetaInfo};
    use omenmon_core::os::wmi_event::{NvMuxState, OMEN_KEY_EVENT_DATA, OMEN_KEY_EVENT_ID};
    use tempfile::TempDir;

    struct FakeClock(Mutex<Instant>);
    impl FakeClock {
        fn new() -> Arc<Self> {
            Arc::new(Self(Mutex::new(Instant::now())))
        }
        fn advance(&self, dur: Duration) {
            *self.0.lock().unwrap() += dur;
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

    struct MockDisplay {
        hz: Mutex<u32>,
        reload_calls: AtomicU64,
        restart_calls: AtomicU64,
    }
    impl MockDisplay {
        fn new(hz: u32) -> Arc<Self> {
            Arc::new(Self {
                hz: Mutex::new(hz),
                reload_calls: AtomicU64::new(0),
                restart_calls: AtomicU64::new(0),
            })
        }
    }
    impl DisplayController for MockDisplay {
        fn available_refresh_rates(&self) -> CoreResult<Vec<u32>> {
            Ok(vec![60, 165])
        }
        fn current_refresh_rate(&self) -> CoreResult<u32> {
            Ok(*self.hz.lock().unwrap())
        }
        fn set_refresh_rate(&self, hz: u32) -> CoreResult<()> {
            *self.hz.lock().unwrap() = hz;
            Ok(())
        }
        fn set_display_off(&self, _keep_awake: bool) -> CoreResult<()> {
            Ok(())
        }
        fn reload_color_settings(&self) -> CoreResult<()> {
            self.reload_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        fn restart_system(&self) -> CoreResult<()> {
            self.restart_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    struct MockEc {
        regs: Mutex<[u8; 256]>,
        resume_grace: AtomicBool,
        resume_calls: Mutex<Vec<u64>>,
        read_byte_calls: AtomicU64,
        dump_calls: AtomicU64,
    }
    impl MockEc {
        fn new(regs: [u8; 256]) -> Arc<Self> {
            Arc::new(Self {
                regs: Mutex::new(regs),
                resume_grace: AtomicBool::new(false),
                resume_calls: Mutex::new(Vec::new()),
                read_byte_calls: AtomicU64::new(0),
                dump_calls: AtomicU64::new(0),
            })
        }
        fn reset_counters(&self) {
            self.read_byte_calls.store(0, Ordering::SeqCst);
            self.dump_calls.store(0, Ordering::SeqCst);
        }
    }
    impl EcIo for MockEc {
        fn read_byte(&self, reg: u8) -> EcResult<u8> {
            self.read_byte_calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.regs.lock().unwrap()[reg as usize])
        }
        fn read_word(&self, reg: u8) -> EcResult<u16> {
            self.read_byte_calls.fetch_add(1, Ordering::SeqCst);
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
            self.dump_calls.fetch_add(1, Ordering::SeqCst);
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
        set_mode_calls: Mutex<Vec<FanMode>>,
        max_fan: Mutex<bool>,
        set_max_calls: Mutex<Vec<bool>>,
        fail_set_levels: AtomicBool,
        color_table: Mutex<ColorTable>,
        backlight: Mutex<Backlight>,
        backlight_writes: Mutex<Vec<Backlight>>,
        kbd_color_supported: bool,
        gpu_mode: Mutex<GpuMode>,
        pl4_limit: Mutex<u8>,
        adapter_status: Mutex<AdapterStatus>,
        throttling: Mutex<Throttling>,
        memory_xmp_supported: AtomicBool,
        anim_table_noop: AtomicBool,
        anim_table: Mutex<AnimTable>,
        set_anim_calls: AtomicU64,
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
                set_mode_calls: Mutex::new(Vec::new()),
                max_fan: Mutex::new(false),
                set_max_calls: Mutex::new(Vec::new()),
                fail_set_levels: AtomicBool::new(false),
                color_table: Mutex::new(table),
                backlight: Mutex::new(Backlight::On),
                backlight_writes: Mutex::new(Vec::new()),
                kbd_color_supported: true,
                gpu_mode: Mutex::new(GpuMode::Hybrid),
                pl4_limit: Mutex::new(0),
                adapter_status: Mutex::new(AdapterStatus::MeetsRequirement),
                throttling: Mutex::new(Throttling::Default),
                memory_xmp_supported: AtomicBool::new(false),
                anim_table_noop: AtomicBool::new(true),
                anim_table: Mutex::new(AnimTable::default()),
                set_anim_calls: AtomicU64::new(0),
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
            if self.fail_set_levels.load(Ordering::SeqCst) {
                return Err(omenmon_core::error::BiosError::CommandUnavailable);
            }
            *self.fan_levels.lock().unwrap() = (f1, f2);
            self.set_level_calls.lock().unwrap().push((f1, f2));
            Ok(())
        }
        fn set_fan_mode(&self, mode: FanMode) -> BiosResult<()> {
            self.set_mode_calls.lock().unwrap().push(mode);
            Ok(())
        }
        fn get_max_fan(&self) -> BiosResult<bool> {
            Ok(*self.max_fan.lock().unwrap())
        }
        fn set_max_fan(&self, enable: bool) -> BiosResult<()> {
            *self.max_fan.lock().unwrap() = enable;
            self.set_max_calls.lock().unwrap().push(enable);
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
            Ok(*self.gpu_mode.lock().unwrap())
        }
        fn set_gpu_mode(&self, mode: GpuMode) -> BiosResult<()> {
            *self.gpu_mode.lock().unwrap() = mode;
            Ok(())
        }
        fn get_system_data(&self) -> BiosResult<SystemData> {
            Ok(SystemData {
                default_cpu_power_limit4: *self.pl4_limit.lock().unwrap(),
                ..SystemData::default()
            })
        }
        fn get_adapter(&self) -> BiosResult<AdapterStatus> {
            Ok(*self.adapter_status.lock().unwrap())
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
            Ok(self.kbd_color_supported)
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
            self.set_anim_calls.fetch_add(1, Ordering::SeqCst);
            if !self.anim_table_noop.load(Ordering::SeqCst) {
                *self.anim_table.lock().unwrap() = table.clone();
            }
            Ok(())
        }
        fn set_cpu_power(&self, _power: &CpuPowerData) -> BiosResult<()> {
            Ok(())
        }
        fn has_overclock(&self) -> BiosResult<u8> {
            Ok(0)
        }
        fn has_memory_overclock(&self) -> BiosResult<u8> {
            Ok(u8::from(self.memory_xmp_supported.load(Ordering::SeqCst)))
        }
        fn set_memory_xmp(&self, _enable: bool) -> BiosResult<()> {
            Ok(())
        }
        fn has_undervolt_bios(&self) -> BiosResult<u8> {
            Ok(0)
        }
        fn get_throttling(&self) -> BiosResult<Throttling> {
            Ok(*self.throttling.lock().unwrap())
        }
        fn set_idle(&self, _on: bool) -> BiosResult<()> {
            Ok(())
        }
    }

    struct MockBatteryCare {
        abe_enabled: Mutex<bool>,
    }
    impl BatteryCareClient for MockBatteryCare {
        fn list_battery_settings(&self) -> CoreResult<Vec<BiosBatterySetting>> {
            let val = if *self.abe_enabled.lock().unwrap() {
                "Enable"
            } else {
                "Disable"
            };
            Ok(vec![BiosBatterySetting::new(
                ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME,
                val,
            )])
        }
        fn get_battery_care_limit(&self) -> CoreResult<Option<BatteryCareLimit>> {
            Ok(Some(if *self.abe_enabled.lock().unwrap() {
                BatteryCareLimit::Percent80
            } else {
                BatteryCareLimit::Percent100
            }))
        }
        fn set_battery_care_limit(
            &self,
            limit: BatteryCareLimit,
            _pw: Option<&str>,
        ) -> CoreResult<()> {
            *self.abe_enabled.lock().unwrap() = matches!(limit, BatteryCareLimit::Percent80);
            Ok(())
        }
        fn set_bios_setting(
            &self,
            _setting_name: &str,
            value: &str,
            _pw: Option<&str>,
        ) -> CoreResult<()> {
            *self.abe_enabled.lock().unwrap() = value.eq_ignore_ascii_case("Enable");
            Ok(())
        }
    }

    struct MockWmiEvents {
        queue: Mutex<VecDeque<WmiEventKind>>,
        poll_calls: AtomicU64,
        reconnect_calls: AtomicU64,
        closed: AtomicBool,
    }
    impl MockWmiEvents {
        fn with_events(events: Vec<WmiEventKind>) -> Arc<Self> {
            Arc::new(Self {
                queue: Mutex::new(events.into()),
                poll_calls: AtomicU64::new(0),
                reconnect_calls: AtomicU64::new(0),
                closed: AtomicBool::new(false),
            })
        }
    }
    impl WmiEventSource for MockWmiEvents {
        fn poll_event(&self, timeout: Duration) -> CoreResult<Option<WmiEventKind>> {
            self.poll_calls.fetch_add(1, Ordering::AcqRel);
            if self.closed.load(Ordering::Acquire) {
                return Ok(None);
            }
            if let Some(ev) = self.queue.lock().unwrap().pop_front() {
                return Ok(Some(ev));
            }
            std::thread::sleep(timeout.min(Duration::from_millis(5)));
            Ok(None)
        }
        fn reconnect(&self) -> CoreResult<()> {
            self.reconnect_calls.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }
        fn close(&self) {
            self.closed.store(true, Ordering::Release);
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
        let platform =
            Platform::from_config_and_interfaces(board_id, &cfg, Some(bios), Some(ec), None);
        let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        ActorDeps {
            platform,
            config: cfg,
            config_path: cfg_path,
            autocal_path: None,
            battery_care: None,
            display: MockDisplay::new(165),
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
            update_transport: None,
            current_exe_override: None,
            startup_auto_check_delay: Duration::ZERO,
        }
    }

    fn wait_snapshot(rx: &Receiver<MonitorSnapshot>) -> MonitorSnapshot {
        rx.recv_timeout(Duration::from_secs(3))
            .expect("Expected MonitorSnapshot from HardwareActor")
    }

    #[test]
    fn test_actor_fan_slider_scales_to_54_on_freeze_board_and_55_on_normal_board() {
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
        assert_eq!(
            bios_freeze.set_level_calls.lock().unwrap().as_slice(),
            &[(54, 54)]
        );
        actor_freeze.shutdown();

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
        assert_eq!(
            bios_norm.set_level_calls.lock().unwrap().as_slice(),
            &[(55, 55)]
        );
        actor_norm.shutdown();
    }

    #[test]
    fn test_actor_quiet_mode_sets_fanmode_quiet_and_low_ec_footprint_when_hidden() {
        let mut regs = [0u8; 256];
        regs[0x57] = 55;
        regs[0xB0] = 0xD0;
        regs[0xB1] = 0x07;
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD");
        let (snap_tx, snap_rx) = mpsc::channel();

        let mut deps = make_test_deps("8BCD", ec.clone(), bios.clone(), None);
        deps.config.gui_dynamic_icon = false;
        deps.config.thermal_panic_enabled = false;
        deps.config.fan_data_pipe_server = false;
        let actor = HardwareActor::spawn_with_deps(deps, move |s| {
            let _ = snap_tx.send(s);
        });
        let _init = wait_snapshot(&snap_rx);
        // Active tab is 0 (Dashboard) -> ec.dump() MUST NOT have been called!
        assert_eq!(ec.dump_calls.load(Ordering::SeqCst), 0);

        // SetFanMode("Quiet") -> FanMode::Quiet (not Cool!)
        actor.send(ActorCommand::SetFanMode("Quiet".into()));
        let after_quiet = wait_snapshot(&snap_rx);
        assert_eq!(after_quiet.fan_mode, "Quiet");
        assert_eq!(
            bios.set_mode_calls.lock().unwrap().as_slice(),
            &[FanMode::Quiet]
        );

        // Hide window (dynamic icon off, fan program off, pipe off) -> 0 EC reads on poll!
        actor.send(ActorCommand::SetUiVisibility {
            visible: false,
            active_tab: 0,
        });
        let _ = wait_snapshot(&snap_rx);
        ec.reset_counters();
        actor.send(ActorCommand::ForcePoll);
        let _ = wait_snapshot(&snap_rx);
        assert_eq!(
            ec.read_byte_calls.load(Ordering::SeqCst),
            0,
            "Hidden window without dynamic icon/program/pipe must do 0 EC reads"
        );
        assert_eq!(ec.dump_calls.load(Ordering::SeqCst), 0);

        // Switch to EC Registers tab (visible, tab 4) -> ec.dump() fires immediately!
        actor.send(ActorCommand::SetUiVisibility {
            visible: true,
            active_tab: EC_REGISTERS_TAB_INDEX,
        });
        let ec_snap = wait_snapshot(&snap_rx);
        assert!(ec.dump_calls.load(Ordering::SeqCst) >= 1);
        assert_eq!(ec_snap.ec_dump[0x57], 55);

        actor.shutdown();
    }

    #[test]
    fn test_actor_4zone_rgb_preserves_untouched_zones_and_preset_crud_and_hex() {
        let dir = TempDir::new().unwrap();
        let xml_path = dir.path().join("OmenMon.xml");
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8BCD");
        let (snap_tx, snap_rx) = mpsc::channel();

        let actor = HardwareActor::spawn_with_deps(
            make_test_deps("8BCD", ec, bios.clone(), Some(xml_path.clone())),
            move |s| {
                let _ = snap_tx.send(s);
            },
        );
        let init = wait_snapshot(&snap_rx);
        assert!(init.kbd_color_supported);
        assert_eq!(init.color_table.zones[0], RgbColor::new(10, 20, 30));

        // Update Zone 3 (WASD) only
        actor.send(ActorCommand::SetZoneColor {
            zone: 3,
            color: RgbColor::new(255, 42, 95),
        });
        let after_rgb = wait_snapshot(&snap_rx);
        assert_eq!(after_rgb.color_table.zones[0], RgbColor::new(10, 20, 30));
        assert_eq!(after_rgb.color_table.zones[3], RgbColor::new(255, 42, 95));

        // Direct hex string apply
        actor.send(ActorCommand::ApplyHexColors(
            "112233:445566:778899:AABBCC".into(),
        ));
        let after_hex = wait_snapshot(&snap_rx);
        assert_eq!(
            format_color_table_hex(&after_hex.color_table),
            "112233:445566:778899:AABBCC"
        );

        // Save color preset -> persisted to OmenMon.xml
        actor.send(ActorCommand::SaveColorPreset {
            name: "AuroraCustom".into(),
            spec: String::new(),
        });
        let after_save = wait_snapshot(&snap_rx);
        assert!(
            after_save
                .color_preset_names
                .iter()
                .any(|n| n == "AuroraCustom")
        );
        let reloaded = AppConfig::load_from_path(&xml_path).unwrap();
        assert_eq!(
            reloaded
                .color_presets
                .get("AuroraCustom")
                .map(String::as_str),
            Some("112233:445566:778899:AABBCC")
        );

        // Delete color preset -> persisted to OmenMon.xml
        actor.send(ActorCommand::DeleteColorPreset("AuroraCustom".into()));
        let after_del = wait_snapshot(&snap_rx);
        assert!(
            !after_del
                .color_preset_names
                .iter()
                .any(|n| n == "AuroraCustom")
        );

        // Read-then-toggle backlight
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
    fn test_actor_wmi_omen_key_and_mux_and_autodetect_and_battery_care_abe() {
        let dir = TempDir::new().unwrap();
        let xml_path = dir.path().join("OmenMon.xml");

        // Unknown board with valid 2022 EC layout so AutoDetector succeeds
        let mut regs = [0u8; 256];
        regs[0x57] = 54;
        regs[0xB0] = 0xB8;
        regs[0xB1] = 0x0B; // 3000 RPM
        let ec = MockEc::new(regs);
        let bios = MockBios::new("9Z99");
        let display = MockDisplay::new(165);
        let mut deps = make_test_deps("9Z99", ec, bios, Some(xml_path.clone()));
        deps.config.key_toggle_color_preset = true;
        deps.display = display.clone();
        deps.battery_care = Some(Arc::new(MockBatteryCare {
            abe_enabled: Mutex::new(true),
        }));

        let wmi_src = MockWmiEvents::with_events(vec![
            WmiEventKind::OmenKey {
                event_id: OMEN_KEY_EVENT_ID,
                event_data: OMEN_KEY_EVENT_DATA,
            },
            WmiEventKind::InternalMuxStateChanged {
                state: Some(NvMuxState::Discrete),
            },
        ]);

        let (snap_tx, snap_rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps_and_wmi(deps, vec![wmi_src], move |s| {
            let _ = snap_tx.send(s);
        });

        let init = wait_snapshot(&snap_rx);
        assert!(init.unknown_model);
        assert_eq!(
            init.battery_care_setting_name.as_deref(),
            Some(ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME)
        );
        assert_eq!(init.adaptive_battery_extender, Some(true));

        // Wait for both WMI events (OMEN Key notification + InternalMuxStateChanged color reload)
        let mut saw_notification = false;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(s) = snap_rx.recv_timeout(Duration::from_millis(100))
                && s.notification_seq > 0
            {
                saw_notification = true;
            }
            if saw_notification && display.reload_calls.load(Ordering::SeqCst) >= 1 {
                break;
            }
        }
        assert!(
            saw_notification,
            "OMEN Key WMI event should emit preset notification"
        );
        assert!(
            display.reload_calls.load(Ordering::SeqCst) >= 1,
            "InternalMuxStateChanged should invoke reload_color_settings()"
        );

        // Run read-only AutoDetector -> saves 9Z99 to OmenMon.xml & clears unknown_model
        actor.send(ActorCommand::RunAutoDetectUnknownModel);
        let after_detect = wait_snapshot(&snap_rx);
        assert!(!after_detect.unknown_model);
        let reloaded = AppConfig::load_from_path(&xml_path).unwrap();
        assert!(reloaded.find_model("9Z99").is_some());

        // Reload color settings & restart system commands forward to DisplayController
        actor.send(ActorCommand::ReloadColorSettings);
        actor.send(ActorCommand::RestartSystem);
        let _ = wait_snapshot(&snap_rx);
        assert!(display.restart_calls.load(Ordering::SeqCst) == 1);

        actor.shutdown();
    }

    #[test]
    fn test_actor_transcend_14_disables_4zone_rgb_cleanly() {
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8E41");
        let (snap_tx, snap_rx) = mpsc::channel();
        let actor =
            HardwareActor::spawn_with_deps(make_test_deps("8E41", ec, bios, None), move |s| {
                let _ = snap_tx.send(s);
            });
        let init = wait_snapshot(&snap_rx);
        assert!(init.is_transcend_14);
        assert!(!init.kbd_color_supported);
        assert!(init.kbd_unsupported_reason.is_some());
        actor.shutdown();
    }

    #[test]
    fn test_actor_resume_ac_power_events_and_settings_persistence() {
        let dir = TempDir::new().unwrap();
        let xml_path = dir.path().join("OmenMon.xml");

        let mut regs = [0u8; 256];
        regs[0x57] = 61;
        regs[0xB7] = 0;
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

        actor.send(ActorCommand::PowerEvent(PowerEvent::Resume));
        let after_resume = wait_snapshot(&snap_rx);
        assert!(after_resume.guards.in_resume_grace);
        assert_eq!(ec.resume_calls.lock().unwrap().as_slice(), &[15]);

        actor.send(ActorCommand::PowerEvent(PowerEvent::AcChange));
        let _after_ac = wait_snapshot(&snap_rx);

        let mut patch = SettingsUpdate::from_config(&init.config);
        patch.thermal_panic_enabled = true;
        patch.thermal_panic_temperature = 93;
        patch.thermal_panic_hysteresis = 4;
        patch.gui_dynamic_icon = true;
        patch.gui_dynamic_icon_has_background = true;
        patch.temperature_use_fahrenheit = true;
        patch.fan_program_default = "Power".into();
        patch.fan_program_default_alt = "Silent".into();
        patch.preset_refresh_rate_high = 240;
        patch.preset_refresh_rate_low = 60;
        patch.key_toggle_color_preset = true;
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
        assert_eq!(reloaded.preset_refresh_rate_high, 240);
        assert!(reloaded.key_toggle_color_preset);

        actor.shutdown();
    }

    #[test]
    fn test_actor_is_admin_uses_token_elevation_not_ec_presence_and_probe_redacts_serial() {
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("9999");
        let (snap_tx, snap_rx) = mpsc::channel();

        let actor =
            HardwareActor::spawn_with_deps(make_test_deps("9999", ec, bios, None), move |s| {
                let _ = snap_tx.send(s);
            });
        let init = wait_snapshot(&snap_rx);
        assert_eq!(init.is_admin, is_process_elevated());
        assert!(init.ec_available);
        assert!(init.unknown_model);

        actor.send(ActorCommand::GenerateProbeReport {
            include_serial: false,
            copy_to_clipboard: false,
            save_path: None,
        });
        let after_probe = wait_snapshot(&snap_rx);
        assert!(after_probe.diag_markdown.contains("[REDACTED]"));
        assert!(!after_probe.diag_markdown.contains("SENSITIVE-SN-12345"));
        assert!(after_probe.diag_is_probe);

        actor.shutdown();
    }

    #[test]
    fn test_actor_freeze_board_fan_max_off_releases_manual_level_54() {
        let mut regs = [0u8; 256];
        regs[0x57] = 55;
        regs[0x62] = 0x06; // OMCC manual bit on
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8C30"); // HasMaxFanFreeze board
        let (snap_tx, snap_rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(
            make_test_deps("8C30", ec.clone(), bios.clone(), None),
            move |s| {
                let _ = snap_tx.send(s);
            },
        );
        let _init = wait_snapshot(&snap_rx);

        // Engage safe Max Fan -> writes (54, 54)
        actor.send(ActorCommand::SetFanMax(true));
        let engaged = wait_snapshot(&snap_rx);
        assert!(engaged.is_fan_max);
        assert_eq!(engaged.fan_levels, (54, 54));

        // Disengage safe Max Fan -> MUST release (0xFF, 0xFF) & clear OMCC manual mode!
        actor.send(ActorCommand::SetFanMax(false));
        let released = wait_snapshot(&snap_rx);
        assert!(!released.is_fan_max);
        assert_eq!(released.manual_fan_percent, 0);
        assert_eq!(
            bios.set_level_calls.lock().unwrap().last().copied(),
            Some((0xFF, 0xFF))
        );
        assert_eq!(ec.regs.lock().unwrap()[0x62], 0x00);

        actor.shutdown();
    }

    #[test]
    fn test_actor_shutdown_restores_manual_override_and_fan_off() {
        let mut regs = [0u8; 256];
        regs[0x57] = 50;
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD");
        let (snap_tx, snap_rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(
            make_test_deps("8BCD", ec.clone(), bios.clone(), None),
            move |s| {
                let _ = snap_tx.send(s);
            },
        );
        let _init = wait_snapshot(&snap_rx);

        // Engage manual slider override (no FanProgram running)
        actor.send(ActorCommand::SetManualFanPercent(80));
        let after_manual = wait_snapshot(&snap_rx);
        assert!(after_manual.manual_override_active);

        // Graceful shutdown MUST restore (0xFF, 0xFF) & clear OMCC manual bit!
        actor.shutdown();
        assert_eq!(
            bios.set_level_calls.lock().unwrap().last().copied(),
            Some((0xFF, 0xFF))
        );
        assert_eq!(ec.regs.lock().unwrap()[0x62], 0x00);

        // Second check: Shutdown while Fan Off is active MUST clear SFAN (0xF4 -> 0x00)
        let ec2 = MockEc::new(regs);
        let bios2 = MockBios::new("8BCD");
        let (snap_tx2, snap_rx2) = mpsc::channel();
        let actor2 = HardwareActor::spawn_with_deps(
            make_test_deps("8BCD", ec2.clone(), bios2, None),
            move |s| {
                let _ = snap_tx2.send(s);
            },
        );
        let _ = wait_snapshot(&snap_rx2);
        actor2.send(ActorCommand::SetFanOff(true));
        let off_snap = wait_snapshot(&snap_rx2);
        assert!(off_snap.is_fan_off);
        actor2.shutdown();
        assert_eq!(ec2.regs.lock().unwrap()[0xF4], 0x00);
    }

    #[test]
    fn test_actor_set_display_off_does_not_leak_policy_wake_lock_and_reset_safe_defaults() {
        let dir = TempDir::new().unwrap();
        let xml_path = dir.path().join("OmenMon.xml");
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8BCD");
        let mut deps = make_test_deps("8BCD", ec, bios, Some(xml_path.clone()));
        deps.config.thermal_panic_enabled = true;
        deps.config.temperature_use_fahrenheit = true;
        deps.config.battery_glitch_guard = false;
        let model_count_before = deps.config.models.len();

        let (snap_tx, snap_rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(deps, move |s| {
            let _ = snap_tx.send(s);
        });
        let init = wait_snapshot(&snap_rx);
        let seq0 = init.settings_sync_seq;

        // SetDisplayOff delegates to DisplayController and must NOT leak PowerPolicy wake-lock
        actor.send(ActorCommand::SetDisplayOff);
        let after_disp = wait_snapshot(&snap_rx);
        assert!(
            !after_disp.guards.display_off_keep_awake_active,
            "Actor thread PowerPolicy must not leak permanent ES_SYSTEM_REQUIRED on SetDisplayOff"
        );

        // PL1 > PL4 must be rejected without mutating stored limits
        actor.send(ActorCommand::SetCpuPowerLimits {
            pl1: 120,
            pl4: 80,
            plgpu: 45,
        });
        let after_bad_pl = wait_snapshot(&snap_rx);
        assert!(after_bad_pl.last_warning.is_some());
        assert_eq!(after_bad_pl.pl1_limit, init.pl1_limit);

        // SaveCurrentDiagToPath saves the currently generated Probe report atomically
        actor.send(ActorCommand::GenerateProbeReport {
            include_serial: false,
            copy_to_clipboard: false,
            save_path: None,
        });
        let _ = wait_snapshot(&snap_rx);
        let probe_file = dir.path().join("saved_probe.md");
        actor.send(ActorCommand::SaveCurrentDiagToPath(probe_file.clone()));
        let _ = wait_snapshot(&snap_rx);
        let saved_md = std::fs::read_to_string(&probe_file).expect("saved probe file");
        assert!(saved_md.contains("Hardware Probe"));

        // ResetSafeDefaults restores defaults, preserves models DB, and increments settings_sync_seq
        actor.send(ActorCommand::ResetSafeDefaults);
        let after_reset = wait_snapshot(&snap_rx);
        assert!(after_reset.settings_sync_seq > seq0);
        assert!(!after_reset.config.thermal_panic_enabled);
        assert!(!after_reset.config.temperature_use_fahrenheit);
        assert!(after_reset.config.battery_glitch_guard);
        assert_eq!(after_reset.config.models.len(), model_count_before);
        assert!(xml_path.exists());

        actor.shutdown();
    }

    #[test]
    fn test_actor_ec_dump_seq_stable_when_unchanged_and_increments_on_change() {
        let mut regs = [0u8; 256];
        regs[0x57] = 55;
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD");
        let (snap_tx, snap_rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(
            make_test_deps("8BCD", ec.clone(), bios, None),
            move |s| {
                let _ = snap_tx.send(s);
            },
        );
        let init = wait_snapshot(&snap_rx);
        assert_eq!(init.ec_dump_seq, 0);

        // Switch to EC tab -> first dump increments seq to 1
        actor.send(ActorCommand::SetUiVisibility {
            visible: true,
            active_tab: EC_REGISTERS_TAB_INDEX,
        });
        let ec1 = wait_snapshot(&snap_rx);
        assert_eq!(ec1.ec_dump_seq, 1);
        assert!(!ec1.ec_diff[0x57]);

        // ForcePoll with identical EC contents -> ec_dump_seq MUST stay 1
        actor.send(ActorCommand::ForcePoll);
        let ec2 = wait_snapshot(&snap_rx);
        assert_eq!(ec2.ec_dump_seq, 1);

        // Change one EC byte -> ec_dump_seq increments to 2 and ec_diff marks changed byte
        ec.regs.lock().unwrap()[0x57] = 63;
        actor.send(ActorCommand::ForcePoll);
        let ec3 = wait_snapshot(&snap_rx);
        assert_eq!(ec3.ec_dump_seq, 2);
        assert!(ec3.ec_diff[0x57]);
        assert_eq!(ec3.ec_dump[0x57], 63);

        actor.shutdown();
    }

    #[test]
    fn test_actor_ui_interval_show_all_sensors_advanced_mode_and_no_bios_warnings() {
        let dir = TempDir::new().unwrap();
        let xml_path = dir.path().join("OmenMon.xml");
        let mut regs = [0u8; 256];
        regs[0x57] = 58; // CPUT
        regs[0x47] = 44; // TNT2 (use_flag == false by default)
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD");
        let (snap_tx, snap_rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(
            make_test_deps("8BCD", ec, bios, Some(xml_path.clone())),
            move |s| {
                let _ = snap_tx.send(s);
            },
        );
        let init = wait_snapshot(&snap_rx);
        // Collapsed TNT2 must be skipped when show_all_sensors == false
        let tnt2_hidden = init.sensors.iter().find(|s| s.name == "TNT2").unwrap();
        assert_eq!(tnt2_hidden.temp_c, None);

        // Expanding show_all_sensors reads TNT2 in the batched EC pass
        actor.send(ActorCommand::SetShowAllSensors(true));
        let expanded = wait_snapshot(&snap_rx);
        let tnt2_shown = expanded.sensors.iter().find(|s| s.name == "TNT2").unwrap();
        assert_eq!(tnt2_shown.temp_c, Some(44));

        // Live UI update interval & Advanced Mode persist cleanly to OmenMon.xml
        actor.send(ActorCommand::SetUiUpdateInterval(100));
        let after_ms = wait_snapshot(&snap_rx);
        assert_eq!(after_ms.config.update_monitor_interval_ms, 100);

        actor.send(ActorCommand::SetAdvancedMode(true));
        let after_adv = wait_snapshot(&snap_rx);
        assert!(after_adv.config.advanced_mode);
        let reloaded = AppConfig::load_from_path(&xml_path).unwrap();
        assert_eq!(reloaded.update_monitor_interval_ms, 100);
        assert!(reloaded.advanced_mode);
        actor.shutdown();

        // Missing BIOS interface MUST warn instead of silently faking success
        let ec_no_bios = MockEc::new(regs);
        let cfg = AppConfig {
            fan_data_pipe_server: false,
            ..Default::default()
        };
        let plat_no_bios =
            Platform::from_config_and_interfaces("8BCD", &cfg, None, Some(ec_no_bios), None);
        let seq = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
        let deps_no_bios = ActorDeps {
            platform: plat_no_bios,
            config: cfg,
            config_path: None,
            autocal_path: None,
            battery_care: None,
            display: MockDisplay::new(165),
            task_scheduler: Some(Arc::new(MockTasks)),
            wmi: None,
            power_source: MockPower::new(true, Some(90)),
            exec_state: Arc::new(MockExec),
            clock: FakeClock::new(),
            fan_data_pipe_name: Some(format!(
                r"\\.\pipe\OmenMon_GuiActorNoBios_{}_{}",
                std::process::id(),
                seq
            )),
            poll_interval: Duration::from_secs(60),
            autocal_sweep_config: None,
            update_transport: None,
            current_exe_override: None,
            startup_auto_check_delay: Duration::ZERO,
        };
        let (tx2, rx2) = mpsc::channel();
        let actor2 = HardwareActor::spawn_with_deps(deps_no_bios, move |s| {
            let _ = tx2.send(s);
        });
        let init2 = wait_snapshot(&rx2);

        actor2.send(ActorCommand::SetGpuMode("Discrete".into()));
        let s_gpu = wait_snapshot(&rx2);
        assert!(s_gpu.last_warning.is_some());
        assert_eq!(s_gpu.gpu_mode, init2.gpu_mode);

        actor2.send(ActorCommand::SetMemoryXmp(true));
        let s_xmp = wait_snapshot(&rx2);
        assert!(s_xmp.last_warning.is_some());
        assert!(!s_xmp.memory_xmp_enabled);

        actor2.send(ActorCommand::SetIdle(true));
        let s_idle = wait_snapshot(&rx2);
        assert!(s_idle.last_warning.is_some());
        assert!(!s_idle.idle_enabled);

        actor2.send(ActorCommand::SetCpuPowerLimits {
            pl1: 50,
            pl4: 90,
            plgpu: 45,
        });
        let s_pl = wait_snapshot(&rx2);
        assert!(s_pl.last_warning.is_some());
        assert_eq!(s_pl.pl1_limit, init2.pl1_limit);

        actor2.send(ActorCommand::ToggleBacklight);
        let s_bl = wait_snapshot(&rx2);
        assert!(s_bl.last_warning.is_some());
        actor2.shutdown();
    }

    #[test]
    fn test_actor_set_fan_mode_while_program_active_does_not_revert_mode() {
        let mut regs = [0u8; 256];
        regs[0x57] = 64;
        regs[0x95] = FanMode::Default as u8;
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD");
        let (snap_tx, snap_rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(
            make_test_deps("8BCD", ec, bios.clone(), None),
            move |s| {
                let _ = snap_tx.send(s);
            },
        );
        let _init = wait_snapshot(&snap_rx);

        actor.send(ActorCommand::RunFanProgram("Power".into()));
        let running = wait_snapshot(&snap_rx);
        assert_eq!(running.active_fan_program.as_deref(), Some("Power"));

        // Switching to Cool while Power program is active MUST NOT revert BIOS back to Default!
        actor.send(ActorCommand::SetFanMode("Cool".into()));
        let after_cool = wait_snapshot(&snap_rx);
        assert_eq!(after_cool.active_fan_program, None);
        assert_eq!(after_cool.fan_mode, "Cool");
        assert_eq!(
            bios.set_mode_calls.lock().unwrap().last(),
            Some(&FanMode::Cool)
        );
        actor.shutdown();
    }

    #[test]
    fn test_actor_autocal_completion_resumes_suspended_fan_program() {
        let mut regs = [0u8; 256];
        regs[0x57] = 60;
        regs[0x95] = FanMode::Default as u8;
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD");
        let mut deps = make_test_deps("8BCD", ec, bios, None);
        deps.autocal_sweep_config = Some(SweepConfig {
            profile: vec![0, 50],
            settle_duration: Duration::from_millis(1),
            ..SweepConfig::default()
        });
        let (snap_tx, snap_rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(deps, move |s| {
            let _ = snap_tx.send(s);
        });
        let _init = wait_snapshot(&snap_rx);

        actor.send(ActorCommand::RunFanProgram("Power".into()));
        let running = wait_snapshot(&snap_rx);
        assert_eq!(running.active_fan_program.as_deref(), Some("Power"));

        // Start AutoCal -> suspends Power, finishes rapidly, and resumes Power automatically!
        actor.send(ActorCommand::StartAutoCal);
        let mut resumed = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(s) = snap_rx.recv_timeout(Duration::from_millis(150))
                && !s.autocal.running
                && (s.autocal.completed || s.autocal.error.is_some())
                && s.active_fan_program.as_deref() == Some("Power")
            {
                resumed = true;
                break;
            }
        }
        assert!(
            resumed,
            "Active FanProgramRunner must resume automatically after Auto-Calibration exits"
        );
        actor.shutdown();
    }

    #[test]
    fn test_actor_thermal_panic_suspends_and_resumes_program_and_handles_freeze_board_errors() {
        // 1. Standard board (8BCD): Thermal Panic suspends Power program (no tick fighting Max Fan)
        //    and resumes Power cleanly on release.
        let mut regs = [0u8; 256];
        regs[0x57] = 60;
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD");
        let clock = FakeClock::new();
        let mut deps = make_test_deps("8BCD", ec.clone(), bios.clone(), None);
        deps.clock = clock.clone();
        deps.config.thermal_panic_enabled = true;
        deps.config.thermal_panic_temperature = 90;
        deps.config.thermal_panic_hysteresis = 5;

        let (snap_tx, snap_rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(deps, move |s| {
            let _ = snap_tx.send(s);
        });
        let _init = wait_snapshot(&snap_rx);

        actor.send(ActorCommand::RunFanProgram("Power".into()));
        let s_prog = wait_snapshot(&snap_rx);
        assert_eq!(s_prog.active_fan_program.as_deref(), Some("Power"));

        // Spike temp to 92 C -> Thermal Panic engages Max Fan & suspends Power
        ec.regs.lock().unwrap()[0x57] = 92;
        *bios.temp.lock().unwrap() = 92;
        actor.send(ActorCommand::ForcePoll);
        let s_panic = wait_snapshot(&snap_rx);
        assert!(s_panic.guards.thermal_panic_active);
        assert!(s_panic.is_fan_max);
        assert_eq!(s_panic.active_fan_program, None);

        // Advance clock past 15s program interval -> fan_runner MUST NOT overwrite Max Fan!
        clock.advance(Duration::from_secs(20));
        let level_calls_before = bios.set_level_calls.lock().unwrap().len();
        actor.send(ActorCommand::ForcePoll);
        let s_still_panic = wait_snapshot(&snap_rx);
        assert!(s_still_panic.is_fan_max);
        assert_eq!(
            bios.set_level_calls.lock().unwrap().len(),
            level_calls_before,
            "Suspended fan program must not overwrite levels during Thermal Panic"
        );

        // Cool below hysteresis (84 C <= 85 C) -> Release restores Power program!
        ec.regs.lock().unwrap()[0x57] = 84;
        *bios.temp.lock().unwrap() = 84;
        actor.send(ActorCommand::ForcePoll);
        let s_released = wait_snapshot(&snap_rx);
        assert!(!s_released.guards.thermal_panic_active);
        assert!(!s_released.is_fan_max);
        assert_eq!(s_released.active_fan_program.as_deref(), Some("Power"));
        assert_eq!(
            bios.set_max_calls.lock().unwrap().as_slice(),
            &[true, false]
        );
        actor.shutdown();

        // 2. Freeze board (8C30): error on set_fan_levels surfaces warning without setting is_fan_max
        let mut regs_f = [0u8; 256];
        regs_f[0x57] = 55;
        regs_f[0x63] = 10; // low XFCD
        let ec_f = MockEc::new(regs_f);
        let bios_f = MockBios::new("8C30");
        bios_f.fail_set_levels.store(true, Ordering::SeqCst);
        let clock_f = FakeClock::new();
        let mut deps_f = make_test_deps("8C30", ec_f.clone(), bios_f.clone(), None);
        deps_f.clock = clock_f.clone();
        let (tx_f, rx_f) = mpsc::channel();
        let actor_f = HardwareActor::spawn_with_deps(deps_f, move |s| {
            let _ = tx_f.send(s);
        });
        let _ = wait_snapshot(&rx_f);

        actor_f.send(ActorCommand::SetFanMax(true));
        let s_err = wait_snapshot(&rx_f);
        assert!(!s_err.is_fan_max);
        assert!(s_err.last_warning.is_some());

        // Clear injected failure -> Safe Max Fan engages (54, 54) and maintains XFCD countdown!
        bios_f.fail_set_levels.store(false, Ordering::SeqCst);
        actor_f.send(ActorCommand::SetFanMax(true));
        let s_ok = wait_snapshot(&rx_f);
        assert!(s_ok.is_fan_max);
        assert_eq!(s_ok.fan_levels, (54, 54));

        // Drop XFCD below threshold and advance clock 2s -> maintain_manual_countdown refreshes XFCD
        ec_f.regs.lock().unwrap()[0x63] = 8;
        clock_f.advance(Duration::from_secs(2));
        actor_f.send(ActorCommand::ForcePoll);
        let s_ext = wait_snapshot(&rx_f);
        assert_eq!(ec_f.regs.lock().unwrap()[0x63], 120);
        assert_eq!(s_ext.fan_countdown_secs, Some(120));
        actor_f.shutdown();
    }

    #[test]
    fn test_actor_independent_manual_percents_and_xfcd_maintenance() {
        let mut regs = [0u8; 256];
        regs[0x57] = 56;
        regs[0x63] = 100;
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD");
        let clock = FakeClock::new();
        let mut deps = make_test_deps("8BCD", ec.clone(), bios.clone(), None);
        deps.clock = clock.clone();

        let (snap_tx, snap_rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(deps, move |s| {
            let _ = snap_tx.send(s);
        });
        let _ = wait_snapshot(&snap_rx);

        // Set independent CPU=40% (22/55) and GPU=80% (44/55)
        actor.send(ActorCommand::SetManualFanPercents { cpu: 40, gpu: 80 });
        let s_man = wait_snapshot(&snap_rx);
        assert!(s_man.manual_override_active);
        assert_eq!(s_man.manual_cpu_percent, 40);
        assert_eq!(s_man.manual_gpu_percent, 80);
        assert_eq!(s_man.manual_fan_percent, 80);
        assert_eq!(s_man.fan_levels, (22, 44));
        assert_eq!(ec.regs.lock().unwrap()[0x63], 120);

        // Simulate XFCD draining to 0 -> maintain_manual_countdown re-applies (22, 44) & sets XFCD=120
        ec.regs.lock().unwrap()[0x63] = 0;
        bios.set_level_calls.lock().unwrap().clear();
        clock.advance(Duration::from_secs(2));
        actor.send(ActorCommand::ForcePoll);
        let s_maint = wait_snapshot(&snap_rx);
        assert_eq!(ec.regs.lock().unwrap()[0x63], 120);
        assert_eq!(s_maint.fan_countdown_secs, Some(120));
        assert_eq!(bios.set_level_calls.lock().unwrap().as_slice(), &[(22, 44)]);
        actor.shutdown();
    }

    #[test]
    fn test_actor_transcend_14_reads_safe_bios_startup_state_and_anim_table_gate() {
        // 1. Transcend 14 (8E41): RGB disabled, yet backlight/gpu_mode/max_fan/pl4/adapter/throttling/XMP read!
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8E41");
        *bios.backlight.lock().unwrap() = Backlight::Off;
        *bios.gpu_mode.lock().unwrap() = GpuMode::Discrete;
        *bios.max_fan.lock().unwrap() = true;
        *bios.pl4_limit.lock().unwrap() = 140;
        *bios.adapter_status.lock().unwrap() = AdapterStatus::BelowRequirement;
        *bios.throttling.lock().unwrap() = Throttling::On;
        bios.memory_xmp_supported.store(true, Ordering::SeqCst);

        let (tx, rx) = mpsc::channel();
        let actor =
            HardwareActor::spawn_with_deps(make_test_deps("8E41", ec, bios, None), move |s| {
                let _ = tx.send(s);
            });
        let init = wait_snapshot(&rx);
        assert!(init.is_transcend_14);
        assert!(!init.kbd_color_supported);
        assert!(!init.backlight_enabled);
        assert_eq!(init.gpu_mode, "Discrete");
        assert!(init.is_fan_max);
        assert_eq!(init.pl4_limit, 140);
        assert_eq!(init.adapter_status, AdapterStatus::BelowRequirement);
        assert_eq!(init.throttling, Throttling::On);
        assert!(init.memory_xmp_supported);
        assert!(!init.kbd_anim_supported);
        actor.shutdown();

        // 2. AnimTable (0x07) gated when advanced_mode == false; warns on readback mismatch when true
        let ec2 = MockEc::new([0u8; 256]);
        let bios2 = MockBios::new("8BCD");
        let (tx2, rx2) = mpsc::channel();
        let actor2 = HardwareActor::spawn_with_deps(
            make_test_deps("8BCD", ec2, bios2.clone(), None),
            move |s| {
                let _ = tx2.send(s);
            },
        );
        let init2 = wait_snapshot(&rx2);
        let rgb_seq0 = init2.rgb_sync_seq;

        actor2.send(ActorCommand::SetKeyboardBrightness(50));
        let s_gated = wait_snapshot(&rx2);
        assert!(s_gated.last_warning.is_some());
        assert!(s_gated.rgb_sync_seq > rgb_seq0);
        assert_eq!(bios2.set_anim_calls.load(Ordering::SeqCst), 0);

        actor2.send(ActorCommand::SetAdvancedMode(true));
        let _ = wait_snapshot(&rx2);
        actor2.send(ActorCommand::SetKeyboardAnimation { mode: 2, speed: 75 });
        let s_noop = wait_snapshot(&rx2);
        assert_eq!(bios2.set_anim_calls.load(Ordering::SeqCst), 1);
        assert!(
            s_noop
                .last_warning
                .as_deref()
                .is_some_and(|w| w.contains("readback did not match"))
        );
        actor2.shutdown();
    }

    #[test]
    fn test_medium_bios_poll_throttle_and_ec_read_pause_battery_care_and_history() {
        // 1. Medium WMI BIOS poll throttle helper holds strictly >= 1000ms in live_mode
        let t0 = Instant::now();
        assert!(is_medium_bios_poll_due(true, None, t0));
        assert!(!is_medium_bios_poll_due(
            true,
            Some(t0),
            t0 + Duration::from_millis(250)
        ));
        assert!(is_medium_bios_poll_due(
            true,
            Some(t0),
            t0 + Duration::from_millis(1000)
        ));
        assert!(is_medium_bios_poll_due(
            false,
            Some(t0),
            t0 + Duration::from_millis(10)
        ));

        // 2. Empty BatteryCare client sets battery_care_available = false
        struct EmptyBatteryCare;
        impl BatteryCareClient for EmptyBatteryCare {
            fn list_battery_settings(&self) -> CoreResult<Vec<BiosBatterySetting>> {
                Ok(Vec::new())
            }
            fn get_battery_care_limit(&self) -> CoreResult<Option<BatteryCareLimit>> {
                Ok(None)
            }
            fn set_battery_care_limit(
                &self,
                _: BatteryCareLimit,
                _: Option<&str>,
            ) -> CoreResult<()> {
                Ok(())
            }
            fn set_bios_setting(&self, _: &str, _: &str, _: Option<&str>) -> CoreResult<()> {
                Ok(())
            }
        }

        let mut regs = [0u8; 256];
        regs[0x57] = 62;
        regs[0xB7] = 48;
        regs[0x63] = 77;
        regs[0xB0] = (2800u16 & 0xFF) as u8;
        regs[0xB1] = (2800u16 >> 8) as u8;
        let ec = MockEc::new(regs);
        let bios = MockBios::new("8BCD");
        let clock = FakeClock::new();
        let mut deps = make_test_deps("8BCD", ec.clone(), bios, None);
        deps.clock = clock.clone();
        deps.battery_care = Some(Arc::new(EmptyBatteryCare));

        let (tx, rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(deps, move |s| {
            let _ = tx.send(s);
        });
        let init = wait_snapshot(&rx);
        assert!(!init.battery_care_available);
        assert_eq!(init.fan_countdown_secs, Some(77));
        assert_eq!(init.history_seq, 1);
        assert_eq!(init.cpu_temp_history, vec![62]);
        assert_eq!(init.gpu_temp_history, vec![48]);
        assert_eq!(init.cpu_rpm_history, vec![2800]);

        // Advance clock by 1s -> 2nd history sample appended
        ec.regs.lock().unwrap()[0x57] = 66;
        clock.advance(Duration::from_secs(1));
        actor.send(ActorCommand::ForcePoll);
        let s2 = wait_snapshot(&rx);
        assert_eq!(s2.history_seq, 2);
        assert_eq!(s2.cpu_temp_history, vec![62, 66]);

        // Switch to EC tab, pause dump -> ForcePoll skips ec.dump(), EcReadByte bumps ec_dump_seq
        actor.send(ActorCommand::SetUiVisibility {
            visible: true,
            active_tab: EC_REGISTERS_TAB_INDEX,
        });
        let s_ec = wait_snapshot(&rx);
        let seq_before_pause = s_ec.ec_dump_seq;

        actor.send(ActorCommand::SetEcDumpPaused(true));
        let s_paused = wait_snapshot(&rx);
        assert!(s_paused.ec_dump_paused);
        let dumps_when_paused = ec.dump_calls.load(Ordering::SeqCst);

        ec.regs.lock().unwrap()[0x40] = 0xAB;
        actor.send(ActorCommand::ForcePoll);
        let s_still_paused = wait_snapshot(&rx);
        assert_eq!(ec.dump_calls.load(Ordering::SeqCst), dumps_when_paused);
        assert_eq!(s_still_paused.ec_dump_seq, seq_before_pause);

        actor.send(ActorCommand::EcReadByte(0x40));
        let s_read = wait_snapshot(&rx);
        assert_eq!(s_read.ec_dump[0x40], 0xAB);
        assert!(s_read.ec_diff[0x40]);
        assert!(s_read.ec_dump_seq > seq_before_pause);
        actor.shutdown();
    }

    #[test]
    fn test_actor_autodetect_reloads_preset_and_power_resume_reconnects_wmi() {
        let dir = TempDir::new().unwrap();
        let xml_path = dir.path().join("OmenMon.xml");
        let autocal_path = dir.path().join("OmenMon-AutoCal.xml");

        // Start with undecidable EC dump so startup falls back to default_2022
        let mut regs = [0xFFu8; 256];
        regs[0x57] = 0xAA;
        regs[0xB0] = 0;
        regs[0xB1] = 0;
        regs[0xB2] = 0;
        regs[0xB3] = 0;
        let ec = MockEc::new(regs);
        let bios = MockBios::new("9Y88");
        let wmi_src = MockWmiEvents::with_events(Vec::new());

        let mut deps = make_test_deps("9Y88", ec.clone(), bios, Some(xml_path));
        deps.autocal_path = Some(autocal_path.clone());
        let (tx, rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps_and_wmi(deps, vec![wmi_src.clone()], move |s| {
            let _ = tx.send(s);
        });
        let init = wait_snapshot(&rx);
        assert!(init.unknown_model);
        assert_eq!(init.cpu_rpm, 0);

        // Populate 2023+ layout + sidecar pointing CPU RPM at 0x70 (3600 RPM)
        {
            let mut g = ec.regs.lock().unwrap();
            g[0x57] = 0xFF;
            g[0x11] = 28; // plausible 2023+ fan level
            g[0x12] = 30;
            g[0x70] = (3600u16 & 0xFF) as u8;
            g[0x71] = (3600u16 >> 8) as u8;
        }
        let mut store = AutoCalStore::new();
        store.cpu = Some(omenmon_core::hw::autocal::FanOverride::new(
            0x70,
            omenmon_core::hw::preset::RpmEncoding::LittleEndian16,
            0,
        ));
        store.save_to_path(&autocal_path, "9Y88").unwrap();

        actor.send(ActorCommand::RunAutoDetectUnknownModel);
        let after_detect = wait_snapshot(&rx);
        assert!(!after_detect.unknown_model);
        assert!(after_detect.preset_display_name.contains("2023+"));
        assert_eq!(after_detect.cpu_rpm, 3600);

        // Ensure the WMI watcher thread has started polling before signaling Resume
        let ready_deadline = Instant::now() + Duration::from_secs(2);
        while wmi_src.poll_calls.load(Ordering::Acquire) == 0 && Instant::now() < ready_deadline {
            thread::sleep(Duration::from_millis(5));
        }

        // PowerEvent::Resume triggers WMI event watcher reconnect via forward_wmi_events
        actor.send(ActorCommand::PowerEvent(PowerEvent::Resume));
        let _resumed = wait_snapshot_until(&rx, Duration::from_secs(5), |s| {
            s.status_message.contains("System resumed")
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while wmi_src.reconnect_calls.load(Ordering::Acquire) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            wmi_src.reconnect_calls.load(Ordering::Acquire) >= 1,
            "PowerEvent::Resume must trigger WMI event multiplexer reconnect"
        );
        actor.shutdown();
    }

    #[test]
    fn test_actor_set_direct_refresh_rate_and_gpu_mode_reboot_notification() {
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8A4C");
        let deps = make_test_deps("8A4C", ec, bios, None);
        let (tx, rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(deps, move |s| {
            let _ = tx.send(s);
        });

        let init = wait_snapshot(&rx);
        assert_eq!(init.notification_seq, 0);
        assert_eq!(init.available_refresh_rates, vec![60, 165]);

        // Direct refresh-rate quick-pick command updates display refresh rate cleanly
        actor.send(ActorCommand::SetDisplayRefreshRate(165));
        let after_hz = wait_snapshot(&rx);
        assert_eq!(after_hz.display_refresh_rate_hz, 165);
        assert!(after_hz.last_warning.is_none());

        // Reject invalid 0 Hz without crashing or changing current rate
        actor.send(ActorCommand::SetDisplayRefreshRate(0));
        let after_zero = wait_snapshot(&rx);
        assert_eq!(after_zero.display_refresh_rate_hz, 165);
        assert!(after_zero.last_warning.is_some());

        // Successful SetGpuMode emits a clear reboot notification for GUI & tray balloon
        actor.send(ActorCommand::SetGpuMode("Discrete".into()));
        let after_gpu = wait_snapshot(&rx);
        assert_eq!(after_gpu.gpu_mode, "Discrete");
        assert!(after_gpu.last_warning.is_none());
        assert!(after_gpu.notification_seq > init.notification_seq);
        assert!(after_gpu.notification_title.contains("Reboot"));
        assert!(after_gpu.notification_body.contains("Discrete"));
        assert!(!after_gpu.notification_is_warning);

        actor.shutdown();
    }

    struct MockUpdateTransport {
        calls: AtomicU64,
        responses: Mutex<std::collections::HashMap<String, Vec<u8>>>,
    }

    impl MockUpdateTransport {
        fn new(responses: std::collections::HashMap<String, Vec<u8>>) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicU64::new(0),
                responses: Mutex::new(responses),
            })
        }

        fn call_count(&self) -> u64 {
            self.calls.load(Ordering::SeqCst)
        }
    }

    impl UpdateTransport for MockUpdateTransport {
        fn get_bytes(
            &self,
            url: &str,
            _accept: &str,
            policy: NetworkPolicy,
            _max_bytes: usize,
            cancel: &AtomicBool,
            on_progress: &mut dyn FnMut(u64, Option<u64>),
        ) -> std::result::Result<Vec<u8>, UpdateError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if policy.offline_mode {
                return Err(UpdateError::OfflineModeEnabled);
            }
            if cancel.load(Ordering::Acquire) {
                return Err(UpdateError::Cancelled);
            }
            let guard = self.responses.lock().unwrap();
            let bytes = guard
                .get(url)
                .cloned()
                .ok_or(UpdateError::HttpStatus(404))?;
            on_progress(bytes.len() as u64, Some(bytes.len() as u64));
            Ok(bytes)
        }
    }

    fn build_mock_release_transport() -> (Arc<MockUpdateTransport>, Vec<u8>) {
        let mut pe_bytes = vec![0x90u8; omenmon_core::os::updater::MIN_PE_BINARY_BYTES];
        pe_bytes[0] = b'M';
        pe_bytes[1] = b'Z';
        let sha = omenmon_core::os::sha256::sha256_hex(&pe_bytes).expect("CNG SHA-256");
        let checksums = format!("{}  omenmon-gui.exe\n", sha);

        let checksums_url =
            "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.1.0/SHA256SUMS.txt";
        let gui_url =
            "https://github.com/seakyy/OmenMon-Reborn/releases/download/v2.1.0/omenmon-gui.exe";
        let release_json = format!(
            r#"{{
              "tag_name": "v2.1.0",
              "name": "OmenMon Reborn v2.1.0",
              "draft": false,
              "prerelease": false,
              "html_url": "https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.1.0",
              "published_at": "2026-12-28T12:00:00Z",
              "body": "Test release notes for v2.1.0",
              "assets": [
                {{ "name": "SHA256SUMS.txt", "browser_download_url": "{}", "size": {} }},
                {{ "name": "omenmon-gui.exe", "browser_download_url": "{}", "size": {} }}
              ]
            }}"#,
            checksums_url,
            checksums.len(),
            gui_url,
            pe_bytes.len()
        );

        let mut map = std::collections::HashMap::new();
        map.insert(
            omenmon_core::os::updater::GITHUB_API_LATEST_URL.to_string(),
            release_json.into_bytes(),
        );
        map.insert(checksums_url.to_string(), checksums.into_bytes());
        map.insert(gui_url.to_string(), pe_bytes.clone());
        (MockUpdateTransport::new(map), pe_bytes)
    }

    fn wait_snapshot_until(
        rx: &Receiver<MonitorSnapshot>,
        timeout: Duration,
        mut pred: impl FnMut(&MonitorSnapshot) -> bool,
    ) -> MonitorSnapshot {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "Timed out waiting for expected MonitorSnapshot condition"
            );
            let snap = rx
                .recv_timeout(remaining)
                .expect("Expected MonitorSnapshot before timeout");
            if pred(&snap) {
                return snap;
            }
        }
    }

    #[test]
    fn test_updater_default_opt_in_disabled_makes_zero_transport_calls() {
        let (transport, _) = build_mock_release_transport();
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8A4C");
        let mut deps = make_test_deps("8A4C", ec, bios, None);
        deps.update_transport = Some(transport.clone());
        deps.startup_auto_check_delay = Duration::ZERO;
        assert!(!deps.config.auto_update_enabled);
        assert!(!deps.config.network_offline_mode);

        let (tx, rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(deps, move |s| {
            let _ = tx.send(s);
        });
        let init = wait_snapshot(&rx);
        assert!(!init.update.checking);
        assert!(init.update.available_tag.is_empty());

        for _ in 0..3 {
            actor.send(ActorCommand::ForcePoll);
            let _ = wait_snapshot(&rx);
        }
        assert_eq!(
            transport.call_count(),
            0,
            "Default auto_update_enabled=false must make 0 network transport calls"
        );
        actor.shutdown();
    }

    #[test]
    fn test_updater_offline_mode_blocks_checks_with_zero_transport_calls_and_persists() {
        let dir = TempDir::new().unwrap();
        let xml_path = dir.path().join("OmenMon.xml");
        let (transport, _) = build_mock_release_transport();
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8A4C");
        let mut deps = make_test_deps("8A4C", ec, bios, Some(xml_path.clone()));
        deps.config.auto_update_enabled = true;
        deps.config.auto_update_interval_hours = 0;
        deps.config.network_offline_mode = true;
        deps.update_transport = Some(transport.clone());
        deps.startup_auto_check_delay = Duration::ZERO;

        let (tx, rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(deps, move |s| {
            let _ = tx.send(s);
        });
        let init = wait_snapshot(&rx);
        assert!(init.config.network_offline_mode);
        assert_eq!(transport.call_count(), 0);

        // Manual check while Offline Mode is enabled must be hard-blocked with 0 transport calls
        actor.send(ActorCommand::CheckForUpdates { manual: true });
        let blocked = wait_snapshot(&rx);
        assert_eq!(transport.call_count(), 0);
        assert!(!blocked.update.checking);
        assert!(
            blocked
                .update
                .error
                .as_deref()
                .is_some_and(|e| e.contains("Offline Mode"))
        );
        assert!(blocked.notification_is_warning);

        // Toggle Offline Mode OFF -> restores clean status & persists OmenMon.xml
        actor.send(ActorCommand::SetNetworkOfflineMode(false));
        let online = wait_snapshot(&rx);
        assert!(!online.config.network_offline_mode);
        assert_eq!(online.notification_title, "Internet Access Restored");

        // Toggle Offline Mode ON again -> clears state, persists, and emits Offline Mode Enabled
        actor.send(ActorCommand::SetNetworkOfflineMode(true));
        let offline = wait_snapshot(&rx);
        assert!(offline.config.network_offline_mode);
        assert_eq!(offline.notification_title, "Offline Mode Enabled");
        assert!(offline.update.available_tag.is_empty());
        assert!(offline.update.status_text.contains("Offline Mode active"));

        let persisted = AppConfig::load_from_path(&xml_path).expect("reload OmenMon.xml");
        assert!(persisted.network_offline_mode);
        actor.shutdown();
    }

    #[test]
    fn test_updater_online_check_skip_and_cng_sha256_download_install() {
        let dir = TempDir::new().unwrap();
        let xml_path = dir.path().join("OmenMon.xml");
        let fake_exe = dir.path().join("omenmon-gui.exe");
        std::fs::write(&fake_exe, b"MZ-OLD-VERSION").unwrap();

        let (transport, expected_pe) = build_mock_release_transport();
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8A4C");
        let mut deps = make_test_deps("8A4C", ec, bios, Some(xml_path.clone()));
        deps.config.auto_update_enabled = false;
        deps.update_transport = Some(transport.clone());
        deps.current_exe_override = Some(fake_exe.clone());
        deps.startup_auto_check_delay = Duration::ZERO;

        let (tx, rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(deps, move |s| {
            let _ = tx.send(s);
        });
        let _ = wait_snapshot(&rx);

        // 1. Manual CheckForUpdates discovers v2.1.0 and emits notification
        actor.send(ActorCommand::CheckForUpdates { manual: true });
        let found = wait_snapshot_until(&rx, Duration::from_secs(5), |s| {
            !s.update.checking && s.update.available_tag == "v2.1.0"
        });
        assert_eq!(found.update.available_version, "v2.1.0");
        assert_eq!(
            found.update.release_html_url,
            "https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.1.0"
        );
        assert!(found.update.release_notes.contains("Test release notes"));
        assert_eq!(found.notification_title, "Update Available");
        assert!(found.config.auto_update_last_check_unix > 0);

        // 2. SkipUpdateVersion persists skipped tag and suppresses auto-check notifications
        let notif_before_skip = found.notification_seq;
        actor.send(ActorCommand::SkipUpdateVersion("v2.1.0".into()));
        let skipped = wait_snapshot(&rx);
        assert!(skipped.update.available_tag.is_empty());
        assert_eq!(skipped.config.auto_update_skipped_tag, "v2.1.0");
        let persisted = AppConfig::load_from_path(&xml_path).expect("reload xml");
        assert_eq!(persisted.auto_update_skipped_tag, "v2.1.0");

        // Auto-check (manual=false) stays quiet for skipped tag
        actor.send(ActorCommand::CheckForUpdates { manual: false });
        let quiet = wait_snapshot_until(&rx, Duration::from_secs(5), |s| {
            !s.update.checking && s.update.status_text.contains("Skipped update v2.1.0")
        });
        assert!(quiet.update.available_tag.is_empty());
        assert_eq!(quiet.notification_seq, notif_before_skip);

        // 3. Manual check surfaces v2.1.0 again, then DownloadAndInstallUpdate verifies CNG SHA-256 & swaps
        actor.send(ActorCommand::CheckForUpdates { manual: true });
        let _ = wait_snapshot_until(&rx, Duration::from_secs(5), |s| {
            !s.update.checking && s.update.available_tag == "v2.1.0"
        });

        actor.send(ActorCommand::DownloadAndInstallUpdate);
        let staged =
            wait_snapshot_until(&rx, Duration::from_secs(5), |s| s.update.ready_to_restart);
        assert!(!staged.update.downloading);
        assert_eq!(staged.update.download_percent, 100);
        assert_eq!(
            staged.update.relaunch_exe.as_deref(),
            Some(fake_exe.as_path())
        );
        assert!(staged.update.error.is_none());

        // Verified binary atomically replaced fake_exe, backup created, and OmenMon.xml untouched
        assert_eq!(std::fs::read(&fake_exe).unwrap(), expected_pe);
        assert_eq!(
            std::fs::read(dir.path().join("omenmon-gui.exe.old")).unwrap(),
            b"MZ-OLD-VERSION"
        );
        assert!(xml_path.exists());
        actor.shutdown();
    }

    #[test]
    fn test_updater_auto_check_honors_startup_delay_and_fires_once() {
        let (transport, _) = build_mock_release_transport();
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8A4C");
        let clock = FakeClock::new();
        let mut deps = make_test_deps("8A4C", ec, bios, None);
        deps.clock = clock.clone();
        deps.config.auto_update_enabled = true;
        deps.config.auto_update_interval_hours = 0; // Every startup
        deps.update_transport = Some(transport.clone());
        deps.startup_auto_check_delay = Duration::from_secs(5);

        let (tx, rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(deps, move |s| {
            let _ = tx.send(s);
        });
        let _ = wait_snapshot(&rx);
        assert_eq!(
            transport.call_count(),
            0,
            "Auto-check must wait for startup_auto_check_delay"
        );

        clock.advance(Duration::from_secs(5));
        actor.send(ActorCommand::ForcePoll);
        let found = wait_snapshot_until(&rx, Duration::from_secs(5), |s| {
            !s.update.checking && s.update.available_tag == "v2.1.0"
        });
        assert_eq!(found.update.available_tag, "v2.1.0");
        assert_eq!(transport.call_count(), 1);

        // Subsequent polls must NOT loop auto-checking on interval_hours == 0
        actor.send(ActorCommand::ForcePoll);
        let _ = wait_snapshot(&rx);
        assert_eq!(transport.call_count(), 1);
        actor.shutdown();
    }

    #[test]
    fn test_format_thermal_panic_message_celsius_fahrenheit_and_locale() {
        let mut cfg = AppConfig::code_defaults();

        let (title_c, body_c) = format_thermal_panic_message(92, 90, false, &cfg);
        assert_eq!(title_c, "OmenMon: Thermal Panic");
        assert!(body_c.contains("92°C"), "expected 92°C in: {}", body_c);
        assert!(body_c.contains("90°C"), "expected 90°C in: {}", body_c);
        assert!(!body_c.contains("°F"));

        let (title_f, body_f) = format_thermal_panic_message(92, 90, true, &cfg);
        assert_eq!(title_f, "OmenMon: Thermal Panic");
        assert!(body_f.contains("198°F"), "expected 198°F in: {}", body_f);
        assert!(body_f.contains("194°F"), "expected 194°F in: {}", body_f);
        assert!(
            !body_f.contains("°C"),
            "Fahrenheit panic message must never hardcode °C: {}",
            body_f
        );

        // Verify <Messages> localization override
        cfg.messages
            .insert("ThermalPanicTitle".into(), "Alerte Thermique".into());
        let (title_loc, _) = format_thermal_panic_message(95, 90, false, &cfg);
        assert_eq!(title_loc, "Alerte Thermique");
    }

    #[test]
    fn test_actor_config_save_failure_shows_honest_error_not_saved() {
        // Point config_path to an existing directory so atomic save_to_path fails deterministically.
        let dir = TempDir::new().unwrap();
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8A4C");
        let deps = make_test_deps("8A4C", ec, bios, Some(dir.path().to_path_buf()));

        let (tx, rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(deps, move |s| {
            let _ = tx.send(s);
        });
        let _ = wait_snapshot(&rx);

        let mut patch = SettingsUpdate::from_config(&AppConfig::code_defaults());
        patch.gui_stay_on_top = true;
        actor.send(ActorCommand::UpdateSettings(patch));
        let snap = wait_snapshot(&rx);

        assert!(
            snap.last_warning.is_some(),
            "Write failure must surface a warning banner"
        );
        assert!(
            !snap
                .status_message
                .contains("Settings saved to OmenMon.xml"),
            "Write failure must NOT falsely claim Settings saved: {}",
            snap.status_message
        );
        assert!(
            snap.status_message
                .to_ascii_lowercase()
                .contains("failed to save"),
            "Status message should honestly report save failure: {}",
            snap.status_message
        );

        // Also test SetAdvancedMode save failure honesty
        actor.send(ActorCommand::SetAdvancedMode(true));
        let adv = wait_snapshot(&rx);
        assert!(adv.last_warning.is_some());
        assert!(
            adv.status_message
                .to_ascii_lowercase()
                .contains("failed to save"),
            "Advanced mode save failure must be reported honestly: {}",
            adv.status_message
        );

        actor.shutdown();
    }

    #[test]
    fn test_actor_set_cpu_power_limits_passes_plgpu_and_validates_bounds() {
        let ec = MockEc::new([0u8; 256]);
        let bios = MockBios::new("8A4C");
        let deps = make_test_deps("8A4C", ec, bios, None);

        let (tx, rx) = mpsc::channel();
        let actor = HardwareActor::spawn_with_deps(deps, move |s| {
            let _ = tx.send(s);
        });
        let _ = wait_snapshot(&rx);

        // plgpu > pl4 must be rejected cleanly
        actor.send(ActorCommand::SetCpuPowerLimits {
            pl1: 45,
            pl4: 65,
            plgpu: 80,
        });
        let rejected = wait_snapshot(&rx);
        assert!(
            rejected
                .last_warning
                .as_deref()
                .is_some_and(|w| w.contains("Concurrent GPU PL")),
            "Expected Concurrent GPU PL validation warning, got: {:?}",
            rejected.last_warning
        );

        // Valid PL1/PL4/PLGPU succeeds and updates snapshot
        actor.send(ActorCommand::SetCpuPowerLimits {
            pl1: 45,
            pl4: 90,
            plgpu: 55,
        });
        let applied = wait_snapshot(&rx);
        assert_eq!(applied.pl1_limit, 45);
        assert_eq!(applied.pl4_limit, 90);
        assert_eq!(applied.plgpu_limit, 55);
        assert!(applied.status_message.contains("PL+GPU=55W"));

        actor.shutdown();
    }
}
