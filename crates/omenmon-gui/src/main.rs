#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use omenmon_core::config::{AppConfig, FanProgramConfig, FanProgramLevelConfig};
use omenmon_core::hw::battery_care::BatteryCareLimit;
use omenmon_core::hw::bios_types::{FanMode, GpuPowerLevel, RgbColor};
use omenmon_core::hw::ec_trace::EcTraceOp;
use omenmon_core::hw::traits::TaskKind;
use omenmon_core::os::single_instance::SingleInstanceLock;
use omenmon_gui::actor::{copy_text_to_clipboard, ActorCommand, HardwareActor};
use omenmon_gui::ipc::{send_ipc_command_with_retry, IpcCommand, IpcServer, IPC_PIPE_NAME};
use omenmon_gui::state::{MonitorSnapshot, PowerEvent, SettingsUpdate};
use omenmon_gui::tray::{SystemTray, TrayAction, TraySettingToggle};
use omenmon_gui::tray_icon_gen::celsius_to_fahrenheit;
use slint::{CloseRequestResponse, Color, ComponentHandle, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, FindWindowW, GetMessageW,
    IsWindowVisible, PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow,
    SetWindowPos, ShowWindow, TranslateMessage, HWND_MESSAGE, HWND_NOTOPMOST, HWND_TOPMOST, MSG,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_RESTORE, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_DESTROY, WM_POWERBROADCAST, WM_QUIT, WNDCLASSW,
};

slint::include_modules!();

const WINDOW_TITLE: PCWSTR = w!("OmenMon Reborn v2.0.0");

const PBT_APMSUSPEND: usize = 0x0004;
const PBT_APMRESUMESUSPEND: usize = 0x0007;
const PBT_APMPOWERSTATUSCHANGE: usize = 0x000A;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;

thread_local! {
    static TRAY_HANDLE: RefCell<Option<SystemTray>> = const { RefCell::new(None) };
    static LAST_SNAPSHOT: RefCell<MonitorSnapshot> = RefCell::new(MonitorSnapshot::default());
    static WINDOW_VISIBLE: RefCell<bool> = const { RefCell::new(false) };
    static LAST_STAY_ON_TOP: RefCell<bool> = const { RefCell::new(false) };
    static INITIAL_SETTINGS_SYNCED: RefCell<bool> = const { RefCell::new(false) };
}

static POWER_TX: OnceLock<Sender<ActorCommand>> = OnceLock::new();

#[derive(Default)]
struct CurveEditorState {
    programs: Vec<FanProgramConfig>,
    selected_name: String,
    points: Vec<FanProgramLevelConfig>,
}

impl CurveEditorState {
    fn sync_from_snapshot(&mut self, snap: &MonitorSnapshot, window: &MainWindow) {
        self.programs = snap.fan_programs.clone();
        let needs_select = self.selected_name.is_empty()
            || !self
                .programs
                .iter()
                .any(|p| p.name.eq_ignore_ascii_case(&self.selected_name));
        if needs_select && let Some(first) = self.programs.first() {
            let name = first.name.clone();
            self.select(&name, window);
        }
    }

    fn select(&mut self, name: &str, window: &MainWindow) {
        if let Some(prog) = self
            .programs
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))
            .cloned()
        {
            self.selected_name = prog.name.clone();
            self.points = prog.levels.clone();
            window.set_selected_program_name(prog.name.into());
            window.set_editing_fan_mode(format!("{:?}", prog.fan_mode).into());
            window.set_editing_gpu_power(format!("{:?}", prog.gpu_power).into());
            self.push_points_to_ui(window);
        }
    }

    fn push_points_to_ui(&self, window: &MainWindow) {
        let items: Vec<CurvePointItem> = self
            .points
            .iter()
            .map(|p| CurvePointItem {
                temp: i32::from(p.temperature),
                cpu: i32::from(p.cpu_level),
                gpu: i32::from(p.gpu_level),
            })
            .collect();
        window.set_curve_points(ModelRc::new(VecModel::from(items)));
    }
}

fn find_main_hwnd() -> Option<HWND> {
    unsafe {
        FindWindowW(None, WINDOW_TITLE)
            .ok()
            .filter(|h| !h.0.is_null())
    }
}

fn show_main_window(window: &MainWindow) {
    let _ = window.show();
    WINDOW_VISIBLE.with(|v| *v.borrow_mut() = true);
    if let Some(hwnd) = find_main_hwnd() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

fn hide_main_window(window: &MainWindow) {
    let _ = window.hide();
    WINDOW_VISIBLE.with(|v| *v.borrow_mut() = false);
}

fn toggle_main_window(window: &MainWindow) {
    let visible = WINDOW_VISIBLE.with(|v| *v.borrow())
        || find_main_hwnd().is_some_and(|h| unsafe { IsWindowVisible(h).as_bool() });
    if visible {
        hide_main_window(window);
    } else {
        show_main_window(window);
    }
}

fn apply_stay_on_top(stay_on_top: bool) {
    let changed = LAST_STAY_ON_TOP.with(|cell| {
        let mut guard = cell.borrow_mut();
        if *guard != stay_on_top {
            *guard = stay_on_top;
            true
        } else {
            false
        }
    });
    if changed && let Some(hwnd) = find_main_hwnd() {
        let insert_after = if stay_on_top {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        unsafe {
            let _ = SetWindowPos(
                hwnd,
                Some(insert_after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

/// Hidden message-only Win32 window receiving `WM_POWERBROADCAST` events.
struct PowerBroadcastListener {
    hwnd_raw: Arc<std::sync::atomic::AtomicUsize>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl PowerBroadcastListener {
    fn start(tx: Sender<ActorCommand>) -> Self {
        let _ = POWER_TX.set(tx);
        let hwnd_raw = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let hwnd_clone = Arc::clone(&hwnd_raw);
        let stop_clone = Arc::clone(&stop);

        let thread = std::thread::Builder::new()
            .name("omenmon-power-listener".into())
            .spawn(move || unsafe {
                let hinst = GetModuleHandleW(None).unwrap_or_default();
                let class_name = w!("OmenMonPowerBroadcastListener");
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(power_wnd_proc),
                    hInstance: hinst.into(),
                    lpszClassName: class_name,
                    ..Default::default()
                };
                let _ = RegisterClassW(&wc);

                let Ok(hwnd) = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class_name,
                    w!("OmenMonPowerHidden"),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    Some(hinst.into()),
                    None,
                ) else {
                    tracing::warn!("Failed to create hidden WM_POWERBROADCAST listener window");
                    return;
                };

                hwnd_clone.store(hwnd.0 as usize, Ordering::SeqCst);

                let mut msg = MSG::default();
                while !stop_clone.load(Ordering::SeqCst)
                    && GetMessageW(&mut msg, None, 0, 0).as_bool()
                {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                let _ = DestroyWindow(hwnd);
            })
            .ok();

        Self {
            hwnd_raw,
            stop,
            thread,
        }
    }

    fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let raw = self.hwnd_raw.load(Ordering::SeqCst);
        if raw != 0 {
            let hwnd = HWND(raw as *mut std::ffi::c_void);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for PowerBroadcastListener {
    fn drop(&mut self) {
        self.stop();
    }
}

unsafe extern "system" fn power_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_POWERBROADCAST => {
            if let Some(tx) = POWER_TX.get() {
                match wparam.0 {
                    PBT_APMSUSPEND => {
                        let _ = tx.send(ActorCommand::PowerEvent(PowerEvent::Suspend));
                    }
                    PBT_APMRESUMESUSPEND | PBT_APMRESUMEAUTOMATIC => {
                        let _ = tx.send(ActorCommand::PowerEvent(PowerEvent::Resume));
                    }
                    PBT_APMPOWERSTATUSCHANGE => {
                        let _ = tx.send(ActorCommand::PowerEvent(PowerEvent::AcChange));
                    }
                    _ => {}
                }
            }
            LRESULT(1)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn to_slint_color(c: RgbColor) -> Color {
    Color::from_rgb_u8(c.red, c.green, c.blue)
}

fn format_temp_value(temp_c: u8, use_f: bool) -> String {
    if temp_c == 0 {
        "--".into()
    } else if use_f {
        format!("{}", celsius_to_fahrenheit(temp_c))
    } else {
        format!("{}", temp_c)
    }
}

fn parse_hex_u8(input: &str) -> Option<u8> {
    let trimmed = input
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X");
    u8::from_str_radix(trimmed, 16).ok()
}

fn apply_snapshot_to_ui(
    w: &MainWindow,
    snap: &MonitorSnapshot,
    curve_state: &Rc<RefCell<CurveEditorState>>,
) {
    let use_f = snap.config.temperature_use_fahrenheit;
    let unit = if use_f { "°F" } else { "°C" };

    w.set_product_name(snap.product_name.clone().into());
    w.set_board_id(snap.board_id.clone().into());
    w.set_preset_display_name(snap.preset_display_name.clone().into());
    w.set_unknown_model(snap.unknown_model);
    w.set_is_admin(snap.is_admin);
    w.set_ec_available(snap.ec_available);
    w.set_bios_available(snap.bios_available);
    w.set_has_max_fan_freeze(snap.has_max_fan_freeze);
    w.set_thermal_panic_active(snap.guards.thermal_panic_active);
    w.set_in_resume_grace(snap.guards.in_resume_grace);
    w.set_power_source(snap.power_source.clone().into());
    w.set_last_warning(snap.last_warning.clone().unwrap_or_default().into());
    w.set_status_message(snap.status_message.clone().into());

    w.set_use_fahrenheit(use_f);
    w.set_temp_unit(unit.into());
    w.set_cpu_temp_str(format_temp_value(snap.cpu_temp_c, use_f).into());
    w.set_cpu_temp_progress((snap.cpu_temp_c as f32) / 100.0);
    w.set_gpu_parked(snap.gpu_parked);
    w.set_gpu_temp_observed(snap.gpu_temp_observed);
    w.set_gpu_temp_str(
        if snap.gpu_parked {
            "N/A".into()
        } else {
            format_temp_value(snap.gpu_temp_c, use_f)
        }
        .into(),
    );
    w.set_gpu_temp_progress(if snap.gpu_parked {
        0.0
    } else {
        (snap.gpu_temp_c as f32) / 100.0
    });
    w.set_cpu_rpm_str(format!("{}", snap.cpu_rpm).into());
    w.set_cpu_rpm_progress((snap.cpu_rpm as f32) / 6000.0);
    w.set_gpu_rpm_str(format!("{}", snap.gpu_rpm).into());
    w.set_gpu_rpm_progress((snap.gpu_rpm as f32) / 6000.0);

    // 9 temperature sensors
    let sensor_items: Vec<SensorItem> = snap
        .sensors
        .iter()
        .map(|s| {
            let temp_str = match s.temp_c {
                Some(t) => format!("{}{}", format_temp_value(t, use_f), unit),
                None => "N/A".into(),
            };
            SensorItem {
                name: s.name.clone().into(),
                source: s.source.clone().into(),
                reg_hex: if s.source == "BIOS" {
                    "WMI".into()
                } else {
                    format!("0x{:02X}", s.reg).into()
                },
                temp_str: temp_str.into(),
                use_flag: s.use_flag,
                hot: s.temp_c.is_some_and(|t| t >= 85),
            }
        })
        .collect();
    w.set_sensors(ModelRc::new(VecModel::from(sensor_items)));

    // Fan status
    w.set_current_fan_mode(snap.fan_mode.clone().into());
    w.set_is_fan_max(snap.is_fan_max);
    w.set_is_fan_off(snap.is_fan_off);
    w.set_active_fan_program(snap.active_fan_program.clone().unwrap_or_default().into());
    let prog_names: Vec<SharedString> = snap
        .fan_program_names
        .iter()
        .map(|n| SharedString::from(n.as_str()))
        .collect();
    w.set_fan_program_names(ModelRc::new(VecModel::from(prog_names)));
    w.set_fan_level_cpu(i32::from(snap.fan_levels.0));
    w.set_fan_level_gpu(i32::from(snap.fan_levels.1));
    w.set_fan_writable_ceiling(i32::from(snap.fan_writable_ceiling));
    w.set_fan_shared_temp(snap.config.fan_program_shared_temperature);

    // Power & GPU
    w.set_gpu_mode(snap.gpu_mode.clone().into());
    w.set_gpu_power(snap.gpu_power.clone().into());
    w.set_memory_xmp_enabled(snap.memory_xmp_enabled);
    w.set_idle_enabled(snap.idle_enabled);
    w.set_current_refresh_hz(snap.display_refresh_rate_hz as i32);
    w.set_preset_refresh_high(i32::from(snap.config.preset_refresh_rate_high));
    w.set_preset_refresh_low(i32::from(snap.config.preset_refresh_rate_low));
    w.set_battery_care_available(snap.battery_care_available);
    w.set_battery_care_str(
        snap.battery_care_limit
            .map(|l| l.as_bios_value().to_string())
            .unwrap_or_else(|| {
                if snap.battery_care_available {
                    "Unknown".into()
                } else {
                    "Unavailable".into()
                }
            })
            .into(),
    );

    // Lighting (HP Zone 0=Right, 1=Mid, 2=Left, 3=WASD)
    w.set_backlight_enabled(snap.backlight_enabled);
    w.set_zone0_color(to_slint_color(snap.color_table.zones[0]));
    w.set_zone1_color(to_slint_color(snap.color_table.zones[1]));
    w.set_zone2_color(to_slint_color(snap.color_table.zones[2]));
    w.set_zone3_color(to_slint_color(snap.color_table.zones[3]));
    let presets: Vec<SharedString> = snap
        .color_preset_names
        .iter()
        .map(|n| SharedString::from(n.as_str()))
        .collect();
    w.set_color_preset_names(ModelRc::new(VecModel::from(presets)));

    // EC 16x16 hex grid
    let ec_cells: Vec<EcByteCell> = (0..256)
        .map(|i| EcByteCell {
            addr: i as i32,
            hex: format!("{:02X}", snap.ec_dump[i]).into(),
            changed: snap.ec_diff[i],
        })
        .collect();
    w.set_ec_bytes(ModelRc::new(VecModel::from(ec_cells)));
    if let Some((reg, val)) = snap.ec_last_read {
        w.set_ec_last_read_str(format!("0x{:02X} = 0x{:02X} ({})", reg, val, val).into());
    }

    // Recent EcTrace entries (newest 24 rows)
    let newest_ts = snap.ec_trace.last().map(|e| e.timestamp_ms).unwrap_or(0) as i64;
    let start = snap.ec_trace.len().saturating_sub(24);
    let trace_rows: Vec<EcTraceRow> = snap.ec_trace[start..]
        .iter()
        .rev()
        .map(|e| EcTraceRow {
            delta: format!("{} ms", (e.timestamp_ms as i64) - newest_ts).into(),
            op: match e.op {
                EcTraceOp::Read => "READ".into(),
                EcTraceOp::Write => "WRITE".into(),
            },
            reg: format!("0x{:02X}", e.register).into(),
            val: format!("0x{:02X}", e.value).into(),
        })
        .collect();
    w.set_ec_trace_rows(ModelRc::new(VecModel::from(trace_rows)));

    // Sync editable settings fields once on initial snapshot + boolean switches always
    let first_sync = INITIAL_SETTINGS_SYNCED.with(|f| {
        let mut b = f.borrow_mut();
        if !*b {
            *b = true;
            true
        } else {
            false
        }
    });
    if first_sync {
        w.set_pl1_limit(i32::from(snap.pl1_limit));
        w.set_pl4_limit(i32::from(snap.pl4_limit));
        w.set_battery_glitch_drop_pct(format!("{}", snap.config.battery_glitch_drop_percent).into());
        w.set_battery_glitch_hold_ms(format!("{}", snap.config.battery_glitch_hold_ms).into());
        w.set_ac_flicker_hold_ms(format!("{}", snap.config.ac_flicker_hold_ms).into());
        w.set_thermal_panic_temp(format!("{}", snap.config.thermal_panic_temperature).into());
        w.set_thermal_panic_hyst(format!("{}", snap.config.thermal_panic_hysteresis).into());
    }

    w.set_battery_glitch_guard(snap.config.battery_glitch_guard);
    w.set_ac_flicker_guard(snap.config.ac_flicker_guard);
    w.set_thermal_panic_enabled(snap.config.thermal_panic_enabled);
    w.set_bios_heartbeat_pause_on_battery(snap.config.bios_heartbeat_pause_on_battery);
    w.set_display_off_keep_awake(snap.config.display_off_keep_awake);
    w.set_fan_data_pipe_server(snap.config.fan_data_pipe_server);
    w.set_stay_on_top(snap.config.gui_stay_on_top);
    w.set_icon_dyn(snap.config.gui_dynamic_icon);
    w.set_icon_dyn_bg(snap.config.gui_dynamic_icon_has_background);
    w.set_auto_config(snap.config.auto_config);
    w.set_close_window_exit(snap.config.gui_close_window_exit);
    w.set_task_gui_enabled(snap.tasks.gui_enabled);
    w.set_task_key_enabled(snap.tasks.key_enabled);
    w.set_task_mux_enabled(snap.tasks.mux_enabled);

    // AutoCal & Diag overlays
    w.set_autocal_running(snap.autocal.running);
    w.set_autocal_phase(snap.autocal.phase.clone().into());
    if !snap.autocal.detail.is_empty() {
        w.set_autocal_detail(snap.autocal.detail.clone().into());
    }
    w.set_autocal_percent(i32::from(snap.autocal.percent));
    if !snap.autocal.report_markdown.is_empty() {
        w.set_autocal_report(snap.autocal.report_markdown.clone().into());
    }
    if !snap.diag_title.is_empty() {
        w.set_diag_title(snap.diag_title.clone().into());
    }
    if !snap.diag_markdown.is_empty() {
        w.set_diag_markdown(snap.diag_markdown.clone().into());
    }

    curve_state.borrow_mut().sync_from_snapshot(snap, w);
    apply_stay_on_top(snap.config.gui_stay_on_top);
}

fn collect_settings_from_ui(w: &MainWindow, base: &AppConfig) -> SettingsUpdate {
    let mut patch = SettingsUpdate::from_config(base);
    patch.battery_glitch_guard = w.get_battery_glitch_guard();
    if let Ok(v) = w.get_battery_glitch_drop_pct().as_str().trim().parse::<u8>() {
        patch.battery_glitch_drop_percent = v;
    }
    if let Ok(v) = w.get_battery_glitch_hold_ms().as_str().trim().parse::<u32>() {
        patch.battery_glitch_hold_ms = v;
    }
    patch.ac_flicker_guard = w.get_ac_flicker_guard();
    if let Ok(v) = w.get_ac_flicker_hold_ms().as_str().trim().parse::<u32>() {
        patch.ac_flicker_hold_ms = v;
    }
    patch.thermal_panic_enabled = w.get_thermal_panic_enabled();
    if let Ok(v) = w.get_thermal_panic_temp().as_str().trim().parse::<u8>() {
        patch.thermal_panic_temperature = v;
    }
    if let Ok(v) = w.get_thermal_panic_hyst().as_str().trim().parse::<u8>() {
        patch.thermal_panic_hysteresis = v;
    }
    patch.bios_heartbeat_pause_on_battery = w.get_bios_heartbeat_pause_on_battery();
    patch.display_off_keep_awake = w.get_display_off_keep_awake();
    patch.fan_data_pipe_server = w.get_fan_data_pipe_server();
    patch.gui_stay_on_top = w.get_stay_on_top();
    patch.gui_dynamic_icon = w.get_icon_dyn();
    patch.gui_dynamic_icon_has_background = w.get_icon_dyn_bg();
    patch.temperature_use_fahrenheit = w.get_use_fahrenheit();
    patch.auto_config = w.get_auto_config();
    patch.gui_close_window_exit = w.get_close_window_exit();
    patch.fan_program_shared_temperature = w.get_fan_shared_temp();
    patch
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .init();

    let args: Vec<String> = std::env::args().collect();
    let start_minimized = args.iter().any(|a| a == "--minimize" || a == "-m" || a == "--hide");
    let toggle_flag = args.iter().any(|a| a == "--toggle" || a == "-t");

    // Single-instance check using omenmon-core RAII Win32 mutex
    let _instance_lock = match SingleInstanceLock::try_acquire_gui()? {
        Some(lock) => lock,
        None => {
            let cmd = if toggle_flag {
                "toggle"
            } else if start_minimized {
                "minimize"
            } else {
                "show"
            };
            let _ = send_ipc_command_with_retry(IPC_PIPE_NAME, cmd, 5);
            return Ok(());
        }
    };

    // Initialize Slint MainWindow FIRST on main STA thread (before spawning MTA worker)
    let main_window = MainWindow::new()?;
    let initial_cfg = AppConfig::load_or_default();

    thread_local! {
        static CURVE_STATE: Rc<RefCell<CurveEditorState>> = Rc::new(RefCell::new(CurveEditorState::default()));
    }

    // Spawn dedicated MTA HardwareActor pushing snapshots back onto the Slint UI thread
    let weak_for_actor = main_window.as_weak();
    let actor = HardwareActor::spawn(move |snapshot| {
        let weak = weak_for_actor.clone();
        let _ = slint::invoke_from_event_loop(move || {
            LAST_SNAPSHOT.with(|slot| *slot.borrow_mut() = snapshot.clone());
            TRAY_HANDLE.with(|tray_cell| {
                if let Some(ref mut tray) = *tray_cell.borrow_mut() {
                    tray.sync_from_snapshot(&snapshot);
                }
            });
            if let Some(w) = weak.upgrade() {
                CURVE_STATE.with(|cs| {
                    apply_snapshot_to_ui(&w, &snapshot, cs);
                });
            }
        });
    });

    let actor_tx = actor.sender();

    // Start hidden Win32 WM_POWERBROADCAST listener
    let mut power_listener = PowerBroadcastListener::start(actor_tx.clone());

    // Initialize zero-polling event-driven SystemTray on main STA thread
    {
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        let tray = SystemTray::new(&initial_cfg, move |action| {
            let weak_inner = weak.clone();
            let tx_inner = tx.clone();
            match action {
                TrayAction::ToggleWindow => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_inner.upgrade() {
                            toggle_main_window(&w);
                        }
                    });
                }
                TrayAction::ShowWindow => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_inner.upgrade() {
                            show_main_window(&w);
                        }
                    });
                }
                TrayAction::SetFanMode(mode) => {
                    let _ = tx_inner.send(ActorCommand::SetFanMode(mode));
                }
                TrayAction::RunFanProgram(name) => {
                    let _ = tx_inner.send(ActorCommand::RunFanProgram(name));
                }
                TrayAction::StopFanProgram => {
                    let _ = tx_inner.send(ActorCommand::StopFanProgram);
                }
                TrayAction::ToggleFanMax => {
                    let _ = tx_inner.send(ActorCommand::ToggleFanMax);
                }
                TrayAction::ToggleFanOff => {
                    let _ = tx_inner.send(ActorCommand::ToggleFanOff);
                }
                TrayAction::SetGpuMode(mode) => {
                    let _ = tx_inner.send(ActorCommand::SetGpuMode(mode));
                }
                TrayAction::SetGpuPower(pwr) => {
                    let _ = tx_inner.send(ActorCommand::SetGpuPower(pwr));
                }
                TrayAction::ToggleBacklight => {
                    let _ = tx_inner.send(ActorCommand::ToggleBacklight);
                }
                TrayAction::ApplyColorPreset(name) => {
                    let _ = tx_inner.send(ActorCommand::ApplyColorPreset(name));
                }
                TrayAction::ToggleSetting(toggle) => {
                    let _ = slint::invoke_from_event_loop(move || {
                        let cfg = LAST_SNAPSHOT.with(|s| s.borrow().config.clone());
                        let mut patch = SettingsUpdate::from_config(&cfg);
                        match toggle {
                            TraySettingToggle::DynamicIcon => {
                                patch.gui_dynamic_icon = !patch.gui_dynamic_icon;
                            }
                            TraySettingToggle::DynamicIconBg => {
                                patch.gui_dynamic_icon_has_background =
                                    !patch.gui_dynamic_icon_has_background;
                            }
                            TraySettingToggle::Fahrenheit => {
                                patch.temperature_use_fahrenheit =
                                    !patch.temperature_use_fahrenheit;
                            }
                            TraySettingToggle::StayOnTop => {
                                patch.gui_stay_on_top = !patch.gui_stay_on_top;
                            }
                            TraySettingToggle::AutoConfig => {
                                patch.auto_config = !patch.auto_config;
                            }
                            TraySettingToggle::ThermalPanic => {
                                patch.thermal_panic_enabled = !patch.thermal_panic_enabled;
                            }
                            TraySettingToggle::BatteryGlitchGuard => {
                                patch.battery_glitch_guard = !patch.battery_glitch_guard;
                            }
                            TraySettingToggle::AcFlickerGuard => {
                                patch.ac_flicker_guard = !patch.ac_flicker_guard;
                            }
                        }
                        let _ = tx_inner.send(ActorCommand::UpdateSettings(patch));
                    });
                }
                TrayAction::OpenAutoCal => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_inner.upgrade() {
                            w.set_active_dialog(1);
                            show_main_window(&w);
                        }
                    });
                }
                TrayAction::CopyDiagnostics => {
                    let _ = tx_inner.send(ActorCommand::GenerateDiagReport {
                        include_serial: false,
                        include_ec_diff: false,
                        copy_to_clipboard: true,
                        save_path: None,
                    });
                }
                TrayAction::OpenContributeHwData => {
                    let _ = tx_inner.send(ActorCommand::GenerateProbeReport {
                        include_serial: false,
                        copy_to_clipboard: false,
                        save_path: None,
                    });
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_inner.upgrade() {
                            w.set_active_dialog(2);
                            show_main_window(&w);
                        }
                    });
                }
                TrayAction::OpenAbout => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_inner.upgrade() {
                            w.set_active_dialog(3);
                            show_main_window(&w);
                        }
                    });
                }
                TrayAction::Exit => {
                    let _ = slint::invoke_from_event_loop(|| {
                        let _ = slint::quit_event_loop();
                    });
                }
            }
        })?;
        TRAY_HANDLE.with(|cell| *cell.borrow_mut() = Some(tray));
    }

    // Native OS close button -> minimize to tray unless `gui_close_window_exit` is enabled
    {
        let weak = main_window.as_weak();
        main_window.window().on_close_requested(move || {
            if let Some(w) = weak.upgrade() {
                if w.get_close_window_exit() {
                    let _ = slint::quit_event_loop();
                } else {
                    WINDOW_VISIBLE.with(|v| *v.borrow_mut() = false);
                }
            }
            CloseRequestResponse::HideWindow
        });
    }

    // Bind Slint UI Callbacks -> ActorCommand (non-blocking)
    {
        let tx = actor_tx.clone();
        main_window.on_set_fan_mode(move |mode| {
            let _ = tx.send(ActorCommand::SetFanMode(mode.to_string()));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_toggle_fan_max(move || {
            let _ = tx.send(ActorCommand::ToggleFanMax);
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_toggle_fan_off(move || {
            let _ = tx.send(ActorCommand::ToggleFanOff);
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_manual_fan_percent(move |pct| {
            let _ = tx.send(ActorCommand::SetManualFanPercent(pct.clamp(0, 100) as u8));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_run_fan_program(move |name| {
            let _ = tx.send(ActorCommand::RunFanProgram(name.to_string()));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_stop_fan_program(move || {
            let _ = tx.send(ActorCommand::StopFanProgram);
        });
    }

    // Fan Curve Editor callbacks
    {
        let weak = main_window.as_weak();
        main_window.on_select_program(move |name| {
            if let Some(w) = weak.upgrade() {
                CURVE_STATE.with(|cs| cs.borrow_mut().select(name.as_str(), &w));
            }
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_create_program(move |name| {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return;
            }
            let prog = FanProgramConfig {
                name: trimmed.to_string(),
                fan_mode: FanMode::Default,
                gpu_power: GpuPowerLevel::Medium,
                levels: vec![
                    FanProgramLevelConfig { temperature: 0, cpu_level: 15, gpu_level: 15 },
                    FanProgramLevelConfig { temperature: 55, cpu_level: 28, gpu_level: 28 },
                    FanProgramLevelConfig { temperature: 70, cpu_level: 40, gpu_level: 40 },
                    FanProgramLevelConfig { temperature: 85, cpu_level: 54, gpu_level: 54 },
                ],
            };
            let _ = tx.send(ActorCommand::SaveFanProgram(prog));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_delete_program(move |name| {
            let _ = tx.send(ActorCommand::DeleteFanProgram(name.to_string()));
        });
    }
    {
        let weak = main_window.as_weak();
        main_window.on_update_curve_point(move |idx, temp, cpu, gpu| {
            if let Some(w) = weak.upgrade() {
                CURVE_STATE.with(|cs| {
                    let mut st = cs.borrow_mut();
                    if let Some(pt) = st.points.get_mut(idx as usize) {
                        pt.temperature = temp.clamp(0, 99) as u8;
                        pt.cpu_level = cpu.clamp(0, 55) as u8;
                        pt.gpu_level = gpu.clamp(0, 55) as u8;
                    }
                    st.push_points_to_ui(&w);
                });
            }
        });
    }
    {
        let weak = main_window.as_weak();
        main_window.on_add_curve_point(move |temp, cpu, gpu| {
            if let Some(w) = weak.upgrade() {
                CURVE_STATE.with(|cs| {
                    let mut st = cs.borrow_mut();
                    let t = temp.clamp(0, 99) as u8;
                    let c = cpu.clamp(0, 55) as u8;
                    let g = gpu.clamp(0, 55) as u8;
                    if let Some(existing) = st.points.iter_mut().find(|p| p.temperature == t) {
                        existing.cpu_level = c;
                        existing.gpu_level = g;
                    } else {
                        st.points.push(FanProgramLevelConfig {
                            temperature: t,
                            cpu_level: c,
                            gpu_level: g,
                        });
                        st.points.sort_by_key(|p| p.temperature);
                    }
                    st.push_points_to_ui(&w);
                });
            }
        });
    }
    {
        let weak = main_window.as_weak();
        main_window.on_remove_curve_point(move |idx| {
            if let Some(w) = weak.upgrade() {
                CURVE_STATE.with(|cs| {
                    let mut st = cs.borrow_mut();
                    if (idx as usize) < st.points.len() && st.points.len() > 1 {
                        st.points.remove(idx as usize);
                    }
                    st.push_points_to_ui(&w);
                });
            }
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_save_selected_program(move |name, mode_str, gpu_pwr_str| {
            let levels = CURVE_STATE.with(|cs| cs.borrow().points.clone());
            let prog = FanProgramConfig {
                name: name.to_string(),
                fan_mode: FanMode::parse_str(mode_str.as_str()).unwrap_or(FanMode::Default),
                gpu_power: GpuPowerLevel::parse_str(gpu_pwr_str.as_str())
                    .unwrap_or(GpuPowerLevel::Medium),
                levels,
            };
            let _ = tx.send(ActorCommand::SaveFanProgram(prog));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_toggle_shared_temperature(move |shared| {
            let cfg = LAST_SNAPSHOT.with(|s| s.borrow().config.clone());
            let mut patch = SettingsUpdate::from_config(&cfg);
            patch.fan_program_shared_temperature = shared;
            let _ = tx.send(ActorCommand::UpdateSettings(patch));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_import_profile_path(move |path| {
            let _ = tx.send(ActorCommand::ImportFanProfilePath(PathBuf::from(
                path.as_str(),
            )));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_export_profile_path(move |name, path| {
            let _ = tx.send(ActorCommand::ExportFanProfile {
                name: name.to_string(),
                path: PathBuf::from(path.as_str()),
            });
        });
    }

    // Power & GPU callbacks
    {
        let tx = actor_tx.clone();
        main_window.on_set_gpu_mode(move |mode| {
            let _ = tx.send(ActorCommand::SetGpuMode(mode.to_string()));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_gpu_power(move |pwr| {
            let _ = tx.send(ActorCommand::SetGpuPower(pwr.to_string()));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_apply_power_limits(move |pl1, pl4| {
            let _ = tx.send(ActorCommand::SetCpuPowerLimits {
                pl1: pl1.clamp(0, 255) as u8,
                pl4: pl4.clamp(0, 255) as u8,
            });
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_memory_xmp(move |en| {
            let _ = tx.send(ActorCommand::SetMemoryXmp(en));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_idle(move |en| {
            let _ = tx.send(ActorCommand::SetIdle(en));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_refresh_high(move || {
            let _ = tx.send(ActorCommand::SetDisplayRefreshRateHigh);
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_refresh_low(move || {
            let _ = tx.send(ActorCommand::SetDisplayRefreshRateLow);
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_display_off(move || {
            let _ = tx.send(ActorCommand::SetDisplayOff);
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_battery_care(move |limit_str, password| {
            if let Some(limit) = BatteryCareLimit::parse_str(limit_str.as_str()) {
                let pw = if password.trim().is_empty() {
                    None
                } else {
                    Some(password.to_string())
                };
                let _ = tx.send(ActorCommand::SetBatteryCare { limit, password: pw });
            }
        });
    }

    // Lighting callbacks
    {
        let tx = actor_tx.clone();
        main_window.on_toggle_backlight(move || {
            let _ = tx.send(ActorCommand::ToggleBacklight);
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_zone_rgb(move |zone, r, g, b| {
            let _ = tx.send(ActorCommand::SetZoneColor {
                zone: zone.clamp(0, 3) as usize,
                color: RgbColor::new(
                    r.clamp(0, 255) as u8,
                    g.clamp(0, 255) as u8,
                    b.clamp(0, 255) as u8,
                ),
            });
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_apply_color_preset(move |name| {
            let _ = tx.send(ActorCommand::ApplyColorPreset(name.to_string()));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_brightness(move |b| {
            let _ = tx.send(ActorCommand::SetKeyboardBrightness(b.clamp(0, 100) as u8));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_animation(move |mode, speed| {
            let _ = tx.send(ActorCommand::SetKeyboardAnimation {
                mode: mode.clamp(0, 255) as u8,
                speed: speed.clamp(0, 100) as u8,
            });
        });
    }

    // EC Registers callbacks
    {
        let tx = actor_tx.clone();
        main_window.on_refresh_ec_dump(move || {
            let _ = tx.send(ActorCommand::RefreshEcDump);
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_ec_read_hex(move |reg_hex| {
            if let Some(reg) = parse_hex_u8(reg_hex.as_str()) {
                let _ = tx.send(ActorCommand::EcReadByte(reg));
            }
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_ec_write_hex(move |reg_hex, val_hex| {
            if let (Some(reg), Some(val)) = (parse_hex_u8(reg_hex.as_str()), parse_hex_u8(val_hex.as_str())) {
                let _ = tx.send(ActorCommand::EcWriteByte { reg, val });
            }
        });
    }

    // Settings, Sensors & Task Scheduler callbacks
    {
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        main_window.on_save_settings(move || {
            if let Some(w) = weak.upgrade() {
                let base = LAST_SNAPSHOT.with(|s| s.borrow().config.clone());
                let patch = collect_settings_from_ui(&w, &base);
                let _ = tx.send(ActorCommand::UpdateSettings(patch));
            }
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_toggle_fahrenheit(move || {
            let cfg = LAST_SNAPSHOT.with(|s| s.borrow().config.clone());
            let mut patch = SettingsUpdate::from_config(&cfg);
            patch.temperature_use_fahrenheit = !patch.temperature_use_fahrenheit;
            let _ = tx.send(ActorCommand::UpdateSettings(patch));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_toggle_sensor_use(move |name, enabled| {
            let _ = tx.send(ActorCommand::SetSensorUse {
                name: name.to_string(),
                enabled,
            });
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_task_enabled(move |kind_str, enabled| {
            let kind = match kind_str.as_str() {
                "gui" => TaskKind::Gui,
                "key" => TaskKind::Key,
                "mux" => TaskKind::Mux,
                _ => return,
            };
            let _ = tx.send(ActorCommand::SetTaskScheduler { kind, enabled });
        });
    }

    // AutoCal & Diagnostics callbacks
    {
        let tx = actor_tx.clone();
        main_window.on_start_autocal(move || {
            let _ = tx.send(ActorCommand::StartAutoCal);
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_cancel_autocal(move || {
            let _ = tx.send(ActorCommand::CancelAutoCal);
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_generate_diag(move |include_serial| {
            let _ = tx.send(ActorCommand::GenerateDiagReport {
                include_serial,
                include_ec_diff: false,
                copy_to_clipboard: false,
                save_path: None,
            });
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_generate_probe(move |include_serial| {
            let _ = tx.send(ActorCommand::GenerateProbeReport {
                include_serial,
                copy_to_clipboard: false,
                save_path: None,
            });
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_save_diag_file(move |path| {
            let _ = tx.send(ActorCommand::GenerateDiagReport {
                include_serial: false,
                include_ec_diff: false,
                copy_to_clipboard: false,
                save_path: Some(PathBuf::from(path.as_str())),
            });
        });
    }
    {
        main_window.on_copy_text(move |txt| {
            let _ = copy_text_to_clipboard(txt.as_str());
        });
    }

    // Start production Win32 Named Pipe IPC Server
    let ipc_server = {
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        IpcServer::start(move |cmd| {
            let weak_inner = weak.clone();
            let tx_inner = tx.clone();
            match cmd {
                IpcCommand::Toggle => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_inner.upgrade() {
                            toggle_main_window(&w);
                        }
                    });
                }
                IpcCommand::Show => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_inner.upgrade() {
                            show_main_window(&w);
                        }
                    });
                }
                IpcCommand::Hide | IpcCommand::Minimize => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_inner.upgrade() {
                            hide_main_window(&w);
                        }
                    });
                }
                IpcCommand::Quit => {
                    let _ = slint::invoke_from_event_loop(|| {
                        let _ = slint::quit_event_loop();
                    });
                }
                IpcCommand::SetFanMode(mode) => {
                    let _ = tx_inner.send(ActorCommand::SetFanMode(mode));
                }
                IpcCommand::SetFanMax(enable) => {
                    let _ = tx_inner.send(ActorCommand::SetFanMax(enable));
                }
                IpcCommand::Unknown(_) => {}
            }
        })
    };

    // Hidden startup: when `start_minimized` is set, DO NOT show the window (zero flash!)
    if !start_minimized {
        show_main_window(&main_window);
    }

    // Keep Slint event loop alive even while hidden to tray
    slint::run_event_loop_until_quit()?;

    // Clean teardown in deterministic order
    ipc_server.stop();
    power_listener.stop();
    actor.shutdown();
    TRAY_HANDLE.with(|cell| {
        *cell.borrow_mut() = None;
    });

    Ok(())
}
