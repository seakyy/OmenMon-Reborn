#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use omenmon_core::config::{AppConfig, FanProgramConfig, FanProgramLevelConfig};
use omenmon_core::hw::battery_care::{ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME, BatteryCareLimit};
use omenmon_core::hw::bios_types::{AdapterStatus, FanMode, GpuPowerLevel, RgbColor, Throttling};
use omenmon_core::hw::ec_trace::EcTraceOp;
use omenmon_core::hw::pawnio::PAWNIO_DOWNLOAD_URL;
use omenmon_core::hw::traits::TaskKind;
use omenmon_core::os::display::is_process_elevated;
use omenmon_core::os::single_instance::SingleInstanceLock;
use omenmon_core::os::updater::cleanup_old_update_artifacts;
use omenmon_core::write_crash_log;
use omenmon_gui::actor::{ActorCommand, HardwareActor, copy_text_to_clipboard};
use omenmon_gui::help_model;
use omenmon_gui::ipc::{IPC_PIPE_NAME, IpcCommand, IpcServer, send_ipc_command_with_retry};
use omenmon_gui::slint_ui::{CurvePointItem, EcByteCell, EcTraceRow, MainWindow, SensorItem};
use omenmon_gui::state::{
    MonitorSnapshot, PowerEvent, SettingsUpdate, UiAction, format_color_table_hex,
    friendly_sensor_label, localized_msg, parse_color_preset,
};
use omenmon_gui::tray::{SystemTray, TrayAction, TraySettingToggle};
use omenmon_gui::tray_icon_gen::celsius_to_fahrenheit;
#[cfg(not(debug_assertions))]
use omenmon_gui::win32_ui::{RotatingLogWriter, default_gui_log_path};
use omenmon_gui::win32_ui::{
    TrayBalloonNotifier, apply_dark_titlebar, attach_parent_console_if_needed,
    find_current_thread_main_hwnd, get_window_rect, is_valid_hwnd, is_window_minimized,
    open_https_url_in_browser, pick_open_file, pick_save_file, restore_window_rect,
    trim_working_set,
};
use slint::{CloseRequestResponse, Color, ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, HWND_NOTOPMOST,
    HWND_TOPMOST, IsIconic, IsWindowVisible, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    SW_RESTORE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow, SetWindowPos,
    ShowWindow, TranslateMessage, WINDOW_EX_STYLE, WM_CLOSE, WM_DESTROY, WM_ENDSESSION,
    WM_POWERBROADCAST, WM_QUERYENDSESSION, WNDCLASSW, WS_OVERLAPPED,
};
use windows::core::w;

const PBT_APMSUSPEND: usize = 0x0004;
const PBT_APMRESUMESUSPEND: usize = 0x0007;
const PBT_APMPOWERSTATUSCHANGE: usize = 0x000A;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;

thread_local! {
    static TRAY_HANDLE: RefCell<Option<SystemTray>> = const { RefCell::new(None) };
    static BALLOON_NOTIFIER: RefCell<Option<TrayBalloonNotifier>> = const { RefCell::new(None) };
    static LAST_SNAPSHOT: RefCell<MonitorSnapshot> = RefCell::new(MonitorSnapshot::default());
    static WINDOW_VISIBLE: RefCell<bool> = const { RefCell::new(false) };
    static LAST_MINIMIZED_STATE: RefCell<bool> = const { RefCell::new(false) };
    static LAST_WINDOW_RECT: RefCell<Option<(i32, i32, i32, i32)>> = const { RefCell::new(None) };
    static CACHED_HWND: RefCell<Option<HWND>> = const { RefCell::new(None) };
    static DARK_TITLEBAR_APPLIED: RefCell<bool> = const { RefCell::new(false) };
    static LAST_STAY_ON_TOP: RefCell<bool> = const { RefCell::new(false) };
    static LAST_SETTINGS_SYNC_SEQ: RefCell<u64> = const { RefCell::new(0) };
    static LAST_EC_DUMP_SEQ: RefCell<u64> = const { RefCell::new(0) };
    static LAST_HISTORY_SEQ: RefCell<u64> = const { RefCell::new(0) };
    static LAST_RGB_SYNC_SEQ: RefCell<u64> = const { RefCell::new(0) };
    static UNKNOWN_MODEL_PROMPTED: RefCell<bool> = const { RefCell::new(false) };
    static LAST_NOTIFICATION_SEQ: RefCell<u64> = const { RefCell::new(0) };
    static LAST_UI_ACTION_SEQ: RefCell<u64> = const { RefCell::new(0) };
    static LAST_UPDATE_SEQ: RefCell<u64> = const { RefCell::new(0) };
    static PENDING_UPDATE_RELAUNCH: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    static LAST_HEX_SYNCED: RefCell<String> = const { RefCell::new(String::new()) };
    static TOAST_GEN: RefCell<u64> = const { RefCell::new(0) };
    static PENDING_MANUAL_FAN: RefCell<Option<((u8, u8), Instant)>> = const { RefCell::new(None) };
    static PENDING_BRIGHTNESS: RefCell<Option<(u8, Instant)>> = const { RefCell::new(None) };
    static PENDING_ANIM_SPEED: RefCell<Option<(u8, Instant)>> = const { RefCell::new(None) };
    static PENDING_RGB: RefCell<Option<Instant>> = const { RefCell::new(None) };
}

static POWER_TX: OnceLock<Sender<ActorCommand>> = OnceLock::new();
static SHUTDOWN_COMPLETE: AtomicBool = AtomicBool::new(false);
static FILE_DIALOG_OPEN: AtomicBool = AtomicBool::new(false);

struct FileDialogGuard;
impl Drop for FileDialogGuard {
    fn drop(&mut self) {
        FILE_DIALOG_OPEN.store(false, Ordering::Release);
    }
}

/// Drops the Win32 system tray icon and transient balloon helper BEFORE exiting the Slint
/// event loop so `Shell_NotifyIconW(NIM_DELETE)` succeeds cleanly with zero stderr spam.
fn request_clean_quit() {
    BALLOON_NOTIFIER.with(|cell| {
        *cell.borrow_mut() = None;
    });
    TRAY_HANDLE.with(|cell| {
        *cell.borrow_mut() = None;
    });
    let _ = slint::quit_event_loop();
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown".into());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".into()
        };
        let details = format!("Location: {}\nMessage: {}", loc, payload);
        let _ = write_crash_log("omenmon-gui", &details);

        // Best-effort emergency fan restore on panic so fans are never left stuck in manual/off.
        if let Some(tx) = POWER_TX.get() {
            let _ = tx.send(ActorCommand::Shutdown);
        }
    }));
}

fn init_logging() {
    #[cfg(not(debug_assertions))]
    {
        let writer = RotatingLogWriter::new(default_gui_log_path());
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_ansi(false)
            .with_writer(writer)
            .try_init();
    }
    #[cfg(debug_assertions)]
    {
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .try_init();
    }
}

fn has_old_update_artifacts(exe_dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(exe_dir) else {
        return false;
    };
    for entry in entries.flatten() {
        if let Some(name) = entry.file_name().to_str() {
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".exe.old")
                || (lower.starts_with(".omenmon-") && lower.contains(".update."))
            {
                return true;
            }
        }
    }
    false
}

fn spawn_startup_update_cleanup() {
    if let Ok(exe_path) = std::env::current_exe()
        && let Some(exe_dir) = exe_path.parent().map(PathBuf::from)
    {
        let _ = std::thread::Builder::new()
            .name("omenmon-update-cleanup".into())
            .spawn(move || {
                for attempt in 0..5 {
                    cleanup_old_update_artifacts(&exe_dir);
                    if !has_old_update_artifacts(&exe_dir) || attempt == 4 {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuiCliAction {
    Version,
    Help,
    Run {
        start_minimized: bool,
        toggle_flag: bool,
    },
}

fn parse_cli_action(args: &[String]) -> GuiCliAction {
    for arg in args.iter().skip(1) {
        let lower = arg.to_ascii_lowercase();
        if matches!(lower.as_str(), "--version" | "-v" | "-version") || arg == "-V" {
            return GuiCliAction::Version;
        }
        if matches!(lower.as_str(), "--help" | "-h" | "-?" | "/?" | "-help") {
            return GuiCliAction::Help;
        }
    }
    let (start_minimized, toggle_flag) = parse_start_flags(args);
    GuiCliAction::Run {
        start_minimized,
        toggle_flag,
    }
}

fn format_gui_version_text() -> String {
    format!("omenmon-gui {}", env!("CARGO_PKG_VERSION"))
}

fn format_gui_help_text() -> String {
    format!(
        "OmenMon Reborn GUI v{} (GPL-3.0-only)\n\
         \n\
         USAGE:\n\
           omenmon-gui.exe [OPTIONS]\n\
         \n\
         OPTIONS:\n\
           -m, --minimize, --hide   Start minimized to the Windows system tray\n\
           -t, --toggle             Toggle visibility of an already-running GUI instance\n\
           -V, --version            Print version information and exit\n\
           -h, --help               Print this help message and exit\n\
           -Run Gui                 Legacy scheduled-task startup alias (starts minimized)\n",
        env!("CARGO_PKG_VERSION")
    )
}

fn parse_start_flags(args: &[String]) -> (bool, bool) {
    let mut start_minimized = false;
    let mut toggle_flag = false;

    for (i, arg) in args.iter().enumerate().skip(1) {
        let lower = arg.to_ascii_lowercase();
        if matches!(lower.as_str(), "--minimize" | "-m" | "--hide" | "-minimize") {
            start_minimized = true;
        } else if matches!(lower.as_str(), "--toggle" | "-t" | "-toggle") {
            toggle_flag = true;
        } else if lower == "-run"
            && args
                .get(i + 1)
                .is_some_and(|next| next.eq_ignore_ascii_case("gui"))
        {
            start_minimized = true;
        }
    }

    (start_minimized, toggle_flag)
}

#[derive(Default)]
struct CurveEditorState {
    programs: Vec<FanProgramConfig>,
    selected_name: String,
    pending_select_name: Option<String>,
    points: Vec<FanProgramLevelConfig>,
    dragging_idx: Option<usize>,
}

impl CurveEditorState {
    fn init_from_config(&mut self, cfg: &AppConfig, window: &MainWindow) {
        self.programs = cfg.fan_programs.values().cloned().collect();
        self.dragging_idx = None;
        if self.programs.is_empty() {
            self.selected_name.clear();
            self.points.clear();
            window.set_selected_program_name("".into());
            window.set_curve_dirty(false);
            self.push_points_to_ui(window);
            return;
        }
        let target = if !cfg.fan_program_default.is_empty()
            && self
                .programs
                .iter()
                .any(|p| p.name.eq_ignore_ascii_case(&cfg.fan_program_default))
        {
            cfg.fan_program_default.clone()
        } else {
            self.programs[0].name.clone()
        };
        self.select(&target, window);
    }

    fn sync_from_snapshot(&mut self, snap: &MonitorSnapshot, window: &MainWindow) {
        self.programs = snap.fan_programs.clone();

        if let Some(pending) = self.pending_select_name.clone()
            && self
                .programs
                .iter()
                .any(|p| p.name.eq_ignore_ascii_case(&pending))
        {
            self.pending_select_name = None;
            self.select(&pending, window);
            return;
        }

        if self.programs.is_empty() {
            self.selected_name.clear();
            self.points.clear();
            self.dragging_idx = None;
            window.set_selected_program_name("".into());
            window.set_curve_dirty(false);
            self.push_points_to_ui(window);
            return;
        }

        let current_prog = self
            .programs
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(&self.selected_name))
            .cloned();

        match current_prog {
            None => {
                if let Some(first) = self.programs.first() {
                    let name = first.name.clone();
                    self.select(&name, window);
                }
            }
            Some(prog) => {
                if !window.get_curve_dirty() {
                    let mut sorted_levels = prog.levels.clone();
                    sorted_levels.sort_by_key(|p| p.temperature);
                    let expected_mode = format!("{:?}", prog.fan_mode);
                    let expected_gpu = format!("{:?}", prog.gpu_power);
                    let changed = sorted_levels != self.points
                        || window.get_editing_fan_mode().as_str() != expected_mode
                        || window.get_editing_gpu_power().as_str() != expected_gpu;
                    if changed {
                        let name = prog.name.clone();
                        self.select(&name, window);
                    }
                }
            }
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
            self.points.sort_by_key(|p| p.temperature);
            self.dragging_idx = None;
            window.set_selected_program_name(prog.name.into());
            window.set_editing_fan_mode(format!("{:?}", prog.fan_mode).into());
            window.set_editing_gpu_power(format!("{:?}", prog.gpu_power).into());
            window.set_curve_dirty(false);
            self.push_points_to_ui(window);
        }
    }

    fn apply_template(&mut self, template: &str, ceiling: u8, window: &MainWindow) {
        if template.eq_ignore_ascii_case("reset") {
            let current = self.selected_name.clone();
            self.select(&current, window);
            return;
        }

        let c = |lvl: u8| lvl.min(ceiling);
        let (mode, gpu_pwr, pts) = match template.to_ascii_lowercase().as_str() {
            "quiet" => (
                "Quiet",
                "Minimum",
                vec![
                    FanProgramLevelConfig {
                        temperature: 0,
                        cpu_level: c(0),
                        gpu_level: c(0),
                    },
                    FanProgramLevelConfig {
                        temperature: 50,
                        cpu_level: c(16),
                        gpu_level: c(14),
                    },
                    FanProgramLevelConfig {
                        temperature: 65,
                        cpu_level: c(24),
                        gpu_level: c(22),
                    },
                    FanProgramLevelConfig {
                        temperature: 78,
                        cpu_level: c(34),
                        gpu_level: c(32),
                    },
                    FanProgramLevelConfig {
                        temperature: 88,
                        cpu_level: c(46),
                        gpu_level: c(44),
                    },
                ],
            ),
            "performance" => (
                "Performance",
                "Maximum",
                vec![
                    FanProgramLevelConfig {
                        temperature: 0,
                        cpu_level: c(18),
                        gpu_level: c(16),
                    },
                    FanProgramLevelConfig {
                        temperature: 45,
                        cpu_level: c(28),
                        gpu_level: c(26),
                    },
                    FanProgramLevelConfig {
                        temperature: 60,
                        cpu_level: c(38),
                        gpu_level: c(36),
                    },
                    FanProgramLevelConfig {
                        temperature: 72,
                        cpu_level: c(48),
                        gpu_level: c(46),
                    },
                    FanProgramLevelConfig {
                        temperature: 82,
                        cpu_level: ceiling,
                        gpu_level: ceiling,
                    },
                ],
            ),
            _ => (
                "Default",
                "Medium",
                vec![
                    FanProgramLevelConfig {
                        temperature: 0,
                        cpu_level: c(12),
                        gpu_level: c(10),
                    },
                    FanProgramLevelConfig {
                        temperature: 50,
                        cpu_level: c(22),
                        gpu_level: c(20),
                    },
                    FanProgramLevelConfig {
                        temperature: 65,
                        cpu_level: c(34),
                        gpu_level: c(32),
                    },
                    FanProgramLevelConfig {
                        temperature: 78,
                        cpu_level: c(44),
                        gpu_level: c(42),
                    },
                    FanProgramLevelConfig {
                        temperature: 88,
                        cpu_level: ceiling,
                        gpu_level: ceiling,
                    },
                ],
            ),
        };

        self.points = pts;
        self.dragging_idx = None;
        window.set_editing_fan_mode(mode.into());
        window.set_editing_gpu_power(gpu_pwr.into());
        window.set_curve_dirty(true);
        self.push_points_to_ui(window);
    }

    fn begin_drag(
        &mut self,
        pen_is_gpu: bool,
        temp_c: u8,
        level: u8,
        ceiling: u8,
        window: &MainWindow,
    ) {
        let clamped_temp = temp_c.min(99);
        if self.points.is_empty() {
            self.points.push(FanProgramLevelConfig {
                temperature: clamped_temp,
                cpu_level: 0,
                gpu_level: 0,
            });
            self.dragging_idx = Some(0);
            self.push_points_to_ui(window);
        } else {
            self.dragging_idx = self
                .points
                .iter()
                .enumerate()
                .min_by_key(|(_, p)| p.temperature.abs_diff(clamped_temp))
                .map(|(i, _)| i);
        }
        self.drag_canvas(pen_is_gpu, temp_c, level, ceiling, window);
    }

    fn drag_canvas(
        &mut self,
        pen_is_gpu: bool,
        temp_c: u8,
        level: u8,
        ceiling: u8,
        window: &MainWindow,
    ) {
        let clamped_temp = temp_c.min(99);
        let clamped_lvl = level.min(ceiling);
        if self.points.is_empty() {
            self.points.push(FanProgramLevelConfig {
                temperature: clamped_temp,
                cpu_level: if pen_is_gpu { 0 } else { clamped_lvl },
                gpu_level: if pen_is_gpu { clamped_lvl } else { 0 },
            });
            self.dragging_idx = Some(0);
            window.set_curve_dirty(true);
            self.push_points_to_ui(window);
            return;
        }

        let target_idx = match self.dragging_idx {
            Some(idx) if idx < self.points.len() => idx,
            _ => {
                let idx = self
                    .points
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, p)| p.temperature.abs_diff(clamped_temp))
                    .map(|(i, _)| i)
                    .unwrap_or(0);
                self.dragging_idx = Some(idx);
                idx
            }
        };

        let pt = &mut self.points[target_idx];
        if pen_is_gpu {
            pt.gpu_level = clamped_lvl;
        } else {
            pt.cpu_level = clamped_lvl;
        }
        window.set_curve_dirty(true);
        self.update_single_point_in_ui(target_idx, window);
    }

    fn end_drag(&mut self) {
        self.dragging_idx = None;
    }

    fn build_curve_item(&self, i: usize) -> CurvePointItem {
        let len = self.points.len();
        let p = &self.points[i];
        let next_temp = if i + 1 < len {
            i32::from(self.points[i + 1].temperature)
        } else {
            100
        };
        CurvePointItem {
            temp: i32::from(p.temperature),
            next_temp: next_temp.max(i32::from(p.temperature) + 1),
            cpu: i32::from(p.cpu_level),
            gpu: i32::from(p.gpu_level),
        }
    }

    fn update_single_point_in_ui(&self, idx: usize, window: &MainWindow) {
        if idx >= self.points.len() {
            return;
        }
        let existing = window.get_curve_points();
        if let Some(vec_model) = existing.as_any().downcast_ref::<VecModel<CurvePointItem>>()
            && vec_model.row_count() == self.points.len()
        {
            vec_model.set_row_data(idx, self.build_curve_item(idx));
            return;
        }
        self.push_points_to_ui(window);
    }

    fn push_points_to_ui(&self, window: &MainWindow) {
        let items: Vec<CurvePointItem> = (0..self.points.len())
            .map(|i| self.build_curve_item(i))
            .collect();
        update_vec_model(&window.get_curve_points(), items, |m| {
            window.set_curve_points(m);
        });
    }
}

fn update_vec_model<T: Clone + PartialEq + 'static>(
    existing: &ModelRc<T>,
    items: Vec<T>,
    set_model: impl FnOnce(ModelRc<T>),
) {
    if let Some(vec_model) = existing.as_any().downcast_ref::<VecModel<T>>()
        && vec_model.row_count() == items.len()
    {
        for (i, item) in items.into_iter().enumerate() {
            if vec_model.row_data(i).as_ref() != Some(&item) {
                vec_model.set_row_data(i, item);
            }
        }
        return;
    }
    set_model(ModelRc::new(VecModel::from(items)));
}

fn sync_string_list_model(
    existing: &ModelRc<SharedString>,
    names: &[String],
    set_model: impl FnOnce(ModelRc<SharedString>),
) {
    if existing.row_count() == names.len()
        && (0..names.len()).all(|i| existing.row_data(i).is_some_and(|s| s.as_str() == names[i]))
    {
        return;
    }
    let items: Vec<SharedString> = names
        .iter()
        .map(|n| SharedString::from(n.as_str()))
        .collect();
    set_model(ModelRc::new(VecModel::from(items)));
}

fn cached_main_hwnd() -> Option<HWND> {
    CACHED_HWND.with(|cell| {
        let mut guard = cell.borrow_mut();
        if let Some(hwnd) = *guard
            && is_valid_hwnd(hwnd)
        {
            return Some(hwnd);
        }
        let discovered = find_current_thread_main_hwnd();
        *guard = discovered;
        discovered
    })
}

fn ensure_dark_titlebar() {
    DARK_TITLEBAR_APPLIED.with(|applied| {
        if !*applied.borrow()
            && let Some(hwnd) = cached_main_hwnd()
        {
            apply_dark_titlebar(hwnd);
            *applied.borrow_mut() = true;
        }
    });
}

fn notify_visibility(tx: &Sender<ActorCommand>, visible: bool, active_tab: i32) {
    let _ = tx.send(ActorCommand::SetUiVisibility {
        visible,
        active_tab: active_tab.max(0) as usize,
    });
}

fn save_current_window_rect() {
    if let Some(hwnd) = cached_main_hwnd()
        && let Some(rect) = get_window_rect(hwnd)
    {
        LAST_WINDOW_RECT.with(|cell| *cell.borrow_mut() = Some(rect));
    }
}

fn clear_pending_manual_fan() {
    PENDING_MANUAL_FAN.with(|p| *p.borrow_mut() = None);
}

fn on_window_hidden(tx: &Sender<ActorCommand>, active_tab: i32) {
    WINDOW_VISIBLE.with(|v| *v.borrow_mut() = false);
    LAST_MINIMIZED_STATE.with(|m| *m.borrow_mut() = false);
    // With SLINT_DESTROY_WINDOW_ON_HIDE=1, hiding destroys the native Win32 HWND and frees
    // the softbuffer DIB framebuffer (~4.7 MB). Invalidate cached HWND & style flags so dark
    // titlebar and stay-on-top reapply cleanly on the freshly created HWND on next show().
    CACHED_HWND.with(|h| *h.borrow_mut() = None);
    DARK_TITLEBAR_APPLIED.with(|d| *d.borrow_mut() = false);
    LAST_STAY_ON_TOP.with(|s| *s.borrow_mut() = false);
    notify_visibility(tx, false, active_tab);
    trim_working_set();
    slint::Timer::single_shot(Duration::from_millis(50), || {
        if !WINDOW_VISIBLE.with(|v| *v.borrow()) {
            trim_working_set();
        }
    });
}

fn show_main_window(window: &MainWindow, tx: &Sender<ActorCommand>) {
    let _ = window.show();
    WINDOW_VISIBLE.with(|v| *v.borrow_mut() = true);
    LAST_MINIMIZED_STATE.with(|m| *m.borrow_mut() = false);
    ensure_dark_titlebar();
    let stay_on_top = LAST_SNAPSHOT.with(|s| s.borrow().config.gui_stay_on_top);
    apply_stay_on_top(stay_on_top);
    if let Some(hwnd) = cached_main_hwnd() {
        if let Some(rect) = LAST_WINDOW_RECT.with(|cell| *cell.borrow()) {
            restore_window_rect(hwnd, rect);
        }
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }
    notify_visibility(tx, true, window.get_active_tab());
}

fn hide_main_window(window: &MainWindow, tx: &Sender<ActorCommand>) {
    save_current_window_rect();
    let _ = window.hide();
    on_window_hidden(tx, window.get_active_tab());
}

fn toggle_main_window(window: &MainWindow, tx: &Sender<ActorCommand>) {
    let hwnd = cached_main_hwnd();
    if hwnd.is_some_and(|h| unsafe { IsIconic(h).as_bool() }) {
        show_main_window(window, tx);
        return;
    }
    let visible = WINDOW_VISIBLE.with(|v| *v.borrow())
        || hwnd.is_some_and(|h| unsafe { IsWindowVisible(h).as_bool() });
    if visible {
        hide_main_window(window, tx);
    } else {
        show_main_window(window, tx);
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
    if changed && let Some(hwnd) = cached_main_hwnd() {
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

fn show_toast_and_balloon(
    window: &MainWindow,
    title: &str,
    body: &str,
    is_warning: bool,
    tip_duration_ms: u32,
) {
    window.set_toast_title(title.into());
    window.set_toast_body(body.into());
    window.set_toast_is_warning(is_warning);
    window.set_toast_visible(true);

    let toast_gen = TOAST_GEN.with(|g| {
        let mut cur = g.borrow_mut();
        *cur = cur.saturating_add(1);
        *cur
    });
    let weak = window.as_weak();
    slint::Timer::single_shot(Duration::from_secs(5), move || {
        let same_gen = TOAST_GEN.with(|g| *g.borrow() == toast_gen);
        if same_gen && let Some(w) = weak.upgrade() {
            w.set_toast_visible(false);
        }
    });

    // Only raise a transient OS tray balloon when the main GUI window is hidden to tray
    // (or minimized to taskbar), and auto-remove the helper icon once the toast duration
    // expires (zero ghost icon leak).
    let visible = WINDOW_VISIBLE.with(|v| *v.borrow());
    let minimized = LAST_MINIMIZED_STATE.with(|m| *m.borrow());
    if (!visible || minimized) && tip_duration_ms > 0 {
        let balloon_gen = BALLOON_NOTIFIER.with(|cell| {
            let mut guard = cell.borrow_mut();
            if guard.is_none() {
                *guard = TrayBalloonNotifier::new();
            }
            guard
                .as_mut()
                .map(|notifier| notifier.notify(title, body, is_warning, tip_duration_ms))
        });

        if let Some(bg) = balloon_gen {
            let cleanup_ms = u64::from(tip_duration_ms.clamp(3000, 10_000)) + 1000;
            slint::Timer::single_shot(Duration::from_millis(cleanup_ms), move || {
                BALLOON_NOTIFIER.with(|cell| {
                    if let Some(ref mut notifier) = *cell.borrow_mut() {
                        notifier.remove_if_generation(bg);
                    }
                });
            });
        }
    }
}

/// Hidden top-level Win32 window receiving OS broadcasts (`WM_POWERBROADCAST`,
/// `WM_QUERYENDSESSION`, `WM_ENDSESSION`).
///
/// Uses a hidden top-level `WS_OVERLAPPED` window (`hwndParent = None`) rather than
/// `HWND_MESSAGE` because Windows does NOT deliver broadcast messages to message-only windows.
struct PowerBroadcastListener {
    hwnd_raw: usize,
    thread: Option<JoinHandle<()>>,
}

impl PowerBroadcastListener {
    fn start(tx: Sender<ActorCommand>) -> Self {
        let _ = POWER_TX.set(tx);
        let (ready_tx, ready_rx) = mpsc::sync_channel::<usize>(1);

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
                    WS_OVERLAPPED,
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    Some(hinst.into()),
                    None,
                ) else {
                    tracing::warn!("Failed to create hidden WM_POWERBROADCAST listener window");
                    let _ = ready_tx.send(0);
                    return;
                };

                let _ = ready_tx.send(hwnd.0 as usize);

                let mut msg = MSG::default();
                while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            })
            .ok();

        let hwnd_raw = if thread.is_some() {
            ready_rx.recv_timeout(Duration::from_secs(2)).unwrap_or(0)
        } else {
            0
        };

        Self { hwnd_raw, thread }
    }

    fn stop(&mut self) {
        if self.hwnd_raw != 0 {
            let hwnd = HWND(self.hwnd_raw as *mut std::ffi::c_void);
            self.hwnd_raw = 0;
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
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
        WM_QUERYENDSESSION => {
            // Allow Windows logoff/reboot promptly; actual fan-restore executes on WM_ENDSESSION.
            LRESULT(1)
        }
        WM_ENDSESSION => {
            if wparam.0 != 0 {
                if let Some(tx) = POWER_TX.get() {
                    let _ = tx.send(ActorCommand::Shutdown);
                }
                let _ = slint::invoke_from_event_loop(request_clean_quit);
                // Give main teardown up to 2s to finish restoring fans cleanly before OS exit.
                let deadline = Instant::now() + Duration::from_secs(2);
                while !SHUTDOWN_COMPLETE.load(Ordering::Acquire) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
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

fn fahrenheit_to_celsius(temp_f: i32) -> u8 {
    (((temp_f as f32) - 32.0) * 5.0 / 9.0)
        .round()
        .clamp(0.0, 255.0) as u8
}

fn celsius_delta_to_fahrenheit(delta_c: u8) -> u8 {
    ((delta_c as f32) * 9.0 / 5.0).round().clamp(1.0, 255.0) as u8
}

fn fahrenheit_delta_to_celsius(delta_f: u16) -> u8 {
    ((delta_f as f32) * 5.0 / 9.0).round().clamp(1.0, 255.0) as u8
}

fn compute_fan_rpm_scale(snap: &MonitorSnapshot) -> u16 {
    // Each HP fan level step corresponds to ~100 RPM (e.g. ceiling 55 -> 5500 RPM,
    // user-configured ceiling 45 -> 4500 RPM). Floor at 3000 RPM so low idle readings
    // never exaggerate bars if a profile configures a very small level ceiling.
    let nominal_rpm = u16::from(snap.fan_writable_ceiling)
        .saturating_mul(100)
        .max(3000);
    let history_peak = snap
        .cpu_rpm_history
        .iter()
        .chain(snap.gpu_rpm_history.iter())
        .copied()
        .max()
        .unwrap_or(0);
    let observed_peak = snap.cpu_rpm.max(snap.gpu_rpm).max(history_peak);
    if observed_peak > nominal_rpm {
        observed_peak
            .saturating_add(499)
            .saturating_div(500)
            .saturating_mul(500)
            .max(observed_peak)
            .max(1)
    } else {
        nominal_rpm.max(1)
    }
}

fn default_app_data_dir() -> PathBuf {
    AppConfig::default_xml_path()
        .and_then(|p| p.parent().map(PathBuf::from))
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(PathBuf::from))
        })
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

fn resolve_relative_ui_path(current: &str, base_dir: &Path, fallback_name: &str) -> PathBuf {
    let trimmed = current.trim();
    if trimmed.is_empty() {
        return base_dir.join(fallback_name);
    }
    let path = PathBuf::from(trimmed);
    if path.is_absolute() {
        path
    } else {
        base_dir.join(path)
    }
}

fn normalize_user_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    let path = PathBuf::from(trimmed);
    if !trimmed.is_empty() && path.is_relative() {
        default_app_data_dir().join(path)
    } else {
        path
    }
}

fn init_default_ui_paths(w: &MainWindow, base_dir: &Path) {
    let profile_path = resolve_relative_ui_path(
        w.get_profile_xml_path().as_str(),
        base_dir,
        "OmenMonFanProfile.xml",
    );
    w.set_profile_xml_path(profile_path.to_string_lossy().into_owned().into());

    let diag_path =
        resolve_relative_ui_path(w.get_diag_save_path().as_str(), base_dir, "OmenMon-Diag.md");
    w.set_diag_save_path(diag_path.to_string_lossy().into_owned().into());
}

fn format_adapter_status(status: AdapterStatus) -> (&'static str, bool) {
    match status {
        AdapterStatus::NotSupported => ("", true),
        AdapterStatus::MeetsRequirement => ("AC OK", true),
        AdapterStatus::BelowRequirement => ("Adapter Low", false),
        AdapterStatus::BatteryPower => ("Battery", true),
        AdapterStatus::NotFunctioning | AdapterStatus::Error => ("Adapter Fault", false),
    }
}

fn build_sparkline_paths(
    samples: &[u16],
    min_val: f32,
    max_val: f32,
    w: f32,
    h: f32,
) -> (String, String) {
    if samples.len() < 2 || w <= 0.0 || h <= 0.0 {
        return (String::new(), String::new());
    }
    let span = (max_val - min_val).max(1.0);
    let pad_y = 2.0f32;
    let usable_h = (h - pad_y * 2.0).max(1.0);
    let denom = (samples.len() - 1) as f32;

    let mut line = String::with_capacity(samples.len() * 14);
    for (i, &raw) in samples.iter().enumerate() {
        let x = (i as f32 / denom) * w;
        let norm = ((raw as f32) - min_val).clamp(0.0, span) / span;
        let y = pad_y + (1.0 - norm) * usable_h;
        if i == 0 {
            let _ = std::fmt::Write::write_fmt(&mut line, format_args!("M {:.1} {:.1}", x, y));
        } else {
            let _ = std::fmt::Write::write_fmt(&mut line, format_args!(" L {:.1} {:.1}", x, y));
        }
    }
    let fill = format!("{} L {:.1} {:.1} L 0.0 {:.1} Z", line, w, h, h);
    (line, fill)
}

fn parse_ui_update_interval_raw(raw: &str) -> Result<u32, String> {
    let trimmed = raw.trim();
    let parsed = trimmed.parse::<u32>().map_err(|_| {
        "UI Update Interval must be a whole number between 100 and 5000 ms.".to_string()
    })?;
    if !(100..=5000).contains(&parsed) {
        return Err("UI Update Interval must be between 100 and 5000 ms.".to_string());
    }
    Ok(parsed)
}

fn parse_hex_u8(input: &str) -> Option<u8> {
    let trimmed = input
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X");
    u8::from_str_radix(trimmed, 16).ok()
}

fn build_active_guards_summary(cfg: &AppConfig) -> String {
    let mut parts = Vec::new();
    if cfg.battery_glitch_guard {
        parts.push("Glitch");
    }
    if cfg.ac_flicker_guard {
        parts.push("AC");
    }
    if cfg.thermal_panic_enabled {
        parts.push("Panic");
    }
    if parts.is_empty() {
        "None".into()
    } else {
        parts.join(" + ")
    }
}

fn sync_rgb_sliders_for_selected_zone(w: &MainWindow, snap: &MonitorSnapshot) {
    let idx = (w.get_selected_rgb_zone().clamp(0, 3)) as usize;
    let c = snap.color_table.zones[idx];
    w.set_rgb_slider_r(i32::from(c.red));
    w.set_rgb_slider_g(i32::from(c.green));
    w.set_rgb_slider_b(i32::from(c.blue));
}

fn prepopulate_window_from_config(
    w: &MainWindow,
    is_admin: bool,
    cfg: &AppConfig,
    curve_state: &RefCell<CurveEditorState>,
) {
    let use_f = cfg.temperature_use_fahrenheit;
    w.set_app_version(env!("CARGO_PKG_VERSION").into());
    w.set_pawnio_download_url(PAWNIO_DOWNLOAD_URL.into());
    w.set_gui_translated_by(
        cfg.messages
            .get("GuiTranslated")
            .cloned()
            .unwrap_or_default()
            .into(),
    );
    w.set_msg_thermal_panic_banner(
        localized_msg(
            cfg,
            "ThermalPanicEngaged",
            "THERMAL PANIC ACTIVE — Emergency maximum safe cooling engaged.",
        )
        .into(),
    );
    w.set_msg_driver_setup_btn(localized_msg(cfg, "GuiDriverSetup", "Driver Setup...").into());
    w.set_is_admin(is_admin);
    w.set_status_message("Connecting hardware...".into());
    w.set_active_guards_summary(build_active_guards_summary(cfg).into());
    init_default_ui_paths(w, &default_app_data_dir());

    let prog_names: Vec<String> = cfg.fan_programs.keys().cloned().collect();
    sync_string_list_model(&w.get_fan_program_names(), &prog_names, |m| {
        w.set_fan_program_names(m);
    });
    let preset_names: Vec<String> = cfg.color_presets.keys().cloned().collect();
    sync_string_list_model(&w.get_color_preset_names(), &preset_names, |m| {
        w.set_color_preset_names(m);
    });
    curve_state.borrow_mut().init_from_config(cfg, w);

    w.set_use_fahrenheit(use_f);
    w.set_temp_unit(if use_f { "°F" } else { "°C" }.into());
    w.set_ui_update_interval_ms(cfg.update_monitor_interval_ms as i32);
    w.set_ui_update_interval_text(format!("{}", cfg.update_monitor_interval_ms).into());
    w.set_advanced_mode(cfg.advanced_mode);
    w.set_show_all_sensors(false);
    w.set_stay_on_top(cfg.gui_stay_on_top);
    w.set_icon_dyn(cfg.gui_dynamic_icon);
    w.set_icon_dyn_bg(cfg.gui_dynamic_icon_has_background);
    w.set_auto_config(cfg.auto_config);
    w.set_close_window_exit(cfg.gui_close_window_exit);
    w.set_battery_glitch_guard(cfg.battery_glitch_guard);
    w.set_battery_glitch_drop_pct(format!("{}", cfg.battery_glitch_drop_percent).into());
    w.set_battery_glitch_hold_ms(format!("{}", cfg.battery_glitch_hold_ms).into());
    w.set_ac_flicker_guard(cfg.ac_flicker_guard);
    w.set_ac_flicker_hold_ms(format!("{}", cfg.ac_flicker_hold_ms).into());
    w.set_thermal_panic_enabled(cfg.thermal_panic_enabled);
    let panic_temp_display = if use_f {
        celsius_to_fahrenheit(cfg.thermal_panic_temperature)
    } else {
        u16::from(cfg.thermal_panic_temperature)
    };
    let panic_hyst_display = if use_f {
        celsius_delta_to_fahrenheit(cfg.thermal_panic_hysteresis)
    } else {
        cfg.thermal_panic_hysteresis
    };
    w.set_thermal_panic_temp(format!("{}", panic_temp_display).into());
    w.set_thermal_panic_hyst(format!("{}", panic_hyst_display).into());
    w.set_bios_heartbeat_pause_on_battery(cfg.bios_heartbeat_pause_on_battery);
    w.set_display_off_keep_awake(cfg.display_off_keep_awake);
    w.set_fan_data_pipe_server(cfg.fan_data_pipe_server);
    w.set_fan_shared_temp(cfg.fan_program_shared_temperature);
    w.set_fan_program_default(cfg.fan_program_default.clone().into());
    w.set_fan_program_default_alt(cfg.fan_program_default_alt.clone().into());
    w.set_preset_refresh_high(i32::from(cfg.preset_refresh_rate_high));
    w.set_preset_refresh_low(i32::from(cfg.preset_refresh_rate_low));
    w.set_preset_refresh_high_str(format!("{}", cfg.preset_refresh_rate_high).into());
    w.set_preset_refresh_low_str(format!("{}", cfg.preset_refresh_rate_low).into());
    w.set_gpu_power(cfg.gpu_power_default.clone().into());
    w.set_key_toggle_color_preset(cfg.key_toggle_color_preset);
    w.set_key_toggle_color_preset_silent(cfg.key_toggle_color_preset_silent);
    w.set_key_toggle_fan_program(cfg.key_toggle_fan_program);
    w.set_key_toggle_fan_program_cycle_all(cfg.key_toggle_fan_program_cycle_all);
    w.set_key_toggle_fan_program_show_gui_first(cfg.key_toggle_fan_program_show_gui_first);
    w.set_key_toggle_fan_program_silent(cfg.key_toggle_fan_program_silent);
    w.set_key_custom_action_enabled(cfg.key_custom_action.enabled);
    w.set_key_custom_action_exec_cmd(cfg.key_custom_action.exec_cmd.clone().into());
    w.set_key_custom_action_exec_args(cfg.key_custom_action.exec_args.clone().into());
    w.set_key_custom_action_minimized(cfg.key_custom_action.minimized);
    w.set_network_offline_mode(cfg.network_offline_mode);
    w.set_auto_update_enabled(cfg.auto_update_enabled);
    w.set_auto_update_interval_hours(cfg.auto_update_interval_hours as i32);
    w.set_auto_update_include_prerelease(cfg.auto_update_include_prerelease);
    w.set_update_checking(false);
    w.set_update_downloading(false);
    w.set_update_download_percent(0);
    w.set_update_status_text(
        if cfg.network_offline_mode {
            "Offline Mode active — all outbound internet access is blocked."
        } else if cfg.auto_update_enabled {
            "Automatic update checks are enabled."
        } else {
            "Automatic update checks are off."
        }
        .into(),
    );
    w.set_update_error_text("".into());
    w.set_update_available(false);
    w.set_update_available_tag("".into());
    w.set_update_available_version("".into());
    w.set_update_available_prerelease(false);
    w.set_update_release_notes("".into());
    w.set_update_release_url("".into());

    if let Some(default_spec) = cfg.color_presets.get("DefaultApp")
        && let Some(zones) = parse_color_preset(default_spec)
    {
        w.set_zone0_color(to_slint_color(zones[0]));
        w.set_zone1_color(to_slint_color(zones[1]));
        w.set_zone2_color(to_slint_color(zones[2]));
        w.set_zone3_color(to_slint_color(zones[3]));
        let idx = (w.get_selected_rgb_zone().clamp(0, 3)) as usize;
        w.set_rgb_slider_r(i32::from(zones[idx].red));
        w.set_rgb_slider_g(i32::from(zones[idx].green));
        w.set_rgb_slider_b(i32::from(zones[idx].blue));
        w.set_hex_input(default_spec.trim().into());
    }
}

fn should_accept_pending<T: PartialEq>(
    pending: &RefCell<Option<(T, Instant)>>,
    incoming: &T,
) -> bool {
    let mut guard = pending.borrow_mut();
    match &*guard {
        None => true,
        Some((expected, at)) => {
            if expected == incoming || at.elapsed() > Duration::from_secs(2) {
                *guard = None;
                true
            } else {
                false
            }
        }
    }
}

fn apply_snapshot_to_ui(
    w: &MainWindow,
    prev: Option<&MonitorSnapshot>,
    snap: &MonitorSnapshot,
    curve_state: &Rc<RefCell<CurveEditorState>>,
    tx: &Sender<ActorCommand>,
) {
    let use_f = snap.config.temperature_use_fahrenheit;
    let unit = if use_f { "°F" } else { "°C" };
    let unit_changed = prev.is_none_or(|p| p.config.temperature_use_fahrenheit != use_f);
    let same_config_ptr = prev.is_some_and(|p| Arc::ptr_eq(&p.config, &snap.config));

    if prev.is_none_or(|p| p.product_name != snap.product_name) {
        w.set_product_name(snap.product_name.clone().into());
    }
    if prev.is_none_or(|p| p.board_id != snap.board_id) {
        w.set_board_id(snap.board_id.clone().into());
    }
    if prev.is_none_or(|p| p.preset_display_name != snap.preset_display_name) {
        w.set_preset_display_name(snap.preset_display_name.clone().into());
    }
    if prev.is_none_or(|p| p.temp_policy_label != snap.temp_policy_label) {
        w.set_temp_policy_label(snap.temp_policy_label.clone().into());
    }
    if !same_config_ptr {
        w.set_active_guards_summary(build_active_guards_summary(&snap.config).into());
    }
    if prev.is_none_or(|p| p.unknown_model != snap.unknown_model) {
        w.set_unknown_model(snap.unknown_model);
    }
    if prev.is_none_or(|p| p.is_admin != snap.is_admin) {
        w.set_is_admin(snap.is_admin);
    }
    if prev.is_none_or(|p| p.ec_available != snap.ec_available) {
        w.set_ec_available(snap.ec_available);
    }
    if prev.is_none_or(|p| p.bios_available != snap.bios_available) {
        w.set_bios_available(snap.bios_available);
    }
    if prev.is_none_or(|p| p.ec_init_error != snap.ec_init_error) {
        w.set_ec_init_error(snap.ec_init_error.clone().unwrap_or_default().into());
    }
    if prev.is_none_or(|p| p.bios_init_error != snap.bios_init_error) {
        w.set_bios_init_error(snap.bios_init_error.clone().unwrap_or_default().into());
    }
    if prev.is_none_or(|p| p.pawnio_status != snap.pawnio_status) {
        w.set_pawnio_state_code(snap.pawnio_status.state_code.clone().into());
        w.set_pawnio_summary(snap.pawnio_status.summary.clone().into());
        w.set_pawnio_detail(snap.pawnio_status.detail.clone().into());
        w.set_pawnio_dll_path(snap.pawnio_status.dll_path.clone().into());
        w.set_pawnio_version_str(snap.pawnio_status.version_str.clone().into());
        w.set_pawnio_can_download(snap.pawnio_status.can_download);
    }
    if prev.is_none_or(|p| p.has_max_fan_freeze != snap.has_max_fan_freeze) {
        w.set_has_max_fan_freeze(snap.has_max_fan_freeze);
    }
    if prev.is_none_or(|p| p.guards.thermal_panic_active != snap.guards.thermal_panic_active) {
        w.set_thermal_panic_active(snap.guards.thermal_panic_active);
    }
    if prev.is_none_or(|p| p.guards.in_resume_grace != snap.guards.in_resume_grace) {
        w.set_in_resume_grace(snap.guards.in_resume_grace);
    }
    if prev.is_none_or(|p| p.power_source != snap.power_source) {
        w.set_power_source(snap.power_source.clone().into());
    }
    if prev.is_none_or(|p| p.last_warning != snap.last_warning) {
        w.set_last_warning(snap.last_warning.clone().unwrap_or_default().into());
    }
    if prev.is_none_or(|p| p.status_message != snap.status_message) {
        w.set_status_message(snap.status_message.clone().into());
    }
    if prev.is_none_or(|p| p.fan_countdown_secs != snap.fan_countdown_secs) {
        w.set_fan_countdown_secs(snap.fan_countdown_secs.map(i32::from).unwrap_or(-1));
    }
    if prev.is_none_or(|p| p.adapter_status != snap.adapter_status) {
        let (label, ok) = format_adapter_status(snap.adapter_status);
        w.set_adapter_status_str(label.into());
        w.set_adapter_ok(ok);
    }
    if prev.is_none_or(|p| p.throttling != snap.throttling) {
        w.set_throttling_active(snap.throttling == Throttling::On);
    }

    // Dynamic fan RPM progress & sparkline headroom scale (>= 1)
    let rpm_scale = compute_fan_rpm_scale(snap);
    let rpm_scale_f = f32::from(rpm_scale);
    let rpm_scale_changed = prev.is_none_or(|p| compute_fan_rpm_scale(p) != rpm_scale);
    if rpm_scale_changed || w.get_fan_rpm_scale() != i32::from(rpm_scale) {
        w.set_fan_rpm_scale(i32::from(rpm_scale));
    }

    // 1-Hz 60s SVG sparklines — recomputed ONLY when snap.history_seq advances or RPM scale changes.
    let history_advanced = LAST_HISTORY_SEQ.with(|seq| {
        let mut prev_seq = seq.borrow_mut();
        if snap.history_seq != *prev_seq {
            *prev_seq = snap.history_seq;
            true
        } else {
            false
        }
    });
    if history_advanced || rpm_scale_changed {
        if history_advanced {
            let cpu_t: Vec<u16> = snap
                .cpu_temp_history
                .iter()
                .map(|&v| u16::from(v))
                .collect();
            let (cl, cf) = build_sparkline_paths(&cpu_t, 20.0, 100.0, 400.0, 30.0);
            w.set_cpu_temp_spark_line(cl.into());
            w.set_cpu_temp_spark_fill(cf.into());

            let gpu_t: Vec<u16> = snap
                .gpu_temp_history
                .iter()
                .map(|&v| u16::from(v))
                .collect();
            let (gl, gf) = build_sparkline_paths(&gpu_t, 20.0, 100.0, 400.0, 30.0);
            w.set_gpu_temp_spark_line(gl.into());
            w.set_gpu_temp_spark_fill(gf.into());
        }

        let (crl, crf) =
            build_sparkline_paths(&snap.cpu_rpm_history, 0.0, rpm_scale_f, 400.0, 30.0);
        w.set_cpu_rpm_spark_line(crl.into());
        w.set_cpu_rpm_spark_fill(crf.into());

        let (grl, grf) =
            build_sparkline_paths(&snap.gpu_rpm_history, 0.0, rpm_scale_f, 400.0, 30.0);
        w.set_gpu_rpm_spark_line(grl.into());
        w.set_gpu_rpm_spark_fill(grf.into());
    }

    if unit_changed {
        w.set_use_fahrenheit(use_f);
        w.set_temp_unit(unit.into());
    }
    if unit_changed || prev.is_none_or(|p| p.cpu_temp_c != snap.cpu_temp_c) {
        w.set_cpu_temp_str(format_temp_value(snap.cpu_temp_c, use_f).into());
        w.set_cpu_temp_progress((snap.cpu_temp_c as f32) / 100.0);
        w.set_cpu_temp_raw(i32::from(snap.cpu_temp_c));
    }
    if prev.is_none_or(|p| p.gpu_parked != snap.gpu_parked) {
        w.set_gpu_parked(snap.gpu_parked);
    }
    if prev.is_none_or(|p| p.gpu_temp_observed != snap.gpu_temp_observed) {
        w.set_gpu_temp_observed(snap.gpu_temp_observed);
    }
    if unit_changed
        || prev.is_none_or(|p| p.gpu_temp_c != snap.gpu_temp_c || p.gpu_parked != snap.gpu_parked)
    {
        w.set_gpu_temp_raw(i32::from(snap.gpu_temp_c));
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
    }
    if rpm_scale_changed || prev.is_none_or(|p| p.cpu_rpm != snap.cpu_rpm) {
        w.set_cpu_rpm_str(format!("{}", snap.cpu_rpm).into());
        w.set_cpu_rpm_progress((f32::from(snap.cpu_rpm) / rpm_scale_f).clamp(0.0, 1.0));
    }
    if rpm_scale_changed || prev.is_none_or(|p| p.gpu_rpm != snap.gpu_rpm) {
        w.set_gpu_rpm_str(format!("{}", snap.gpu_rpm).into());
        w.set_gpu_rpm_progress((f32::from(snap.gpu_rpm) / rpm_scale_f).clamp(0.0, 1.0));
    }

    // 9 temperature sensors — skip Vec rebuild completely when sensors & unit are unchanged!
    if unit_changed || prev.is_none_or(|p| p.sensors != snap.sensors) {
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
                    friendly_name: friendly_sensor_label(&s.name).into(),
                    source: s.source.clone().into(),
                    reg_hex: if s.source == "BIOS" {
                        "WMI".into()
                    } else {
                        format!("0x{:02X}", s.reg).into()
                    },
                    temp_str: temp_str.into(),
                    use_flag: s.use_flag,
                    hot: s.use_flag && s.temp_c.is_some_and(|t| t >= 85),
                }
            })
            .collect();
        update_vec_model(&w.get_sensors(), sensor_items, |m| w.set_sensors(m));
    }

    // Fan status (independent CPU/GPU manual percents + drag/pending guards)
    if prev.is_none_or(|p| p.fan_mode != snap.fan_mode) {
        w.set_current_fan_mode(snap.fan_mode.clone().into());
    }
    if prev.is_none_or(|p| p.is_fan_max != snap.is_fan_max) {
        w.set_is_fan_max(snap.is_fan_max);
    }
    if prev.is_none_or(|p| p.is_fan_off != snap.is_fan_off) {
        w.set_is_fan_off(snap.is_fan_off);
    }
    if prev.is_none_or(|p| p.manual_override_active != snap.manual_override_active) {
        w.set_manual_override_active(snap.manual_override_active);
    }
    let incoming_manual_pair = (snap.manual_cpu_percent, snap.manual_gpu_percent);
    let can_sync_manual_fan = !w.get_manual_fan_dragging()
        && PENDING_MANUAL_FAN.with(|p| should_accept_pending(p, &incoming_manual_pair));
    if can_sync_manual_fan {
        if snap.manual_cpu_percent != snap.manual_gpu_percent && w.get_manual_fan_linked() {
            w.set_manual_fan_linked(false);
        }
        if w.get_manual_fan_cpu_percent() != i32::from(snap.manual_cpu_percent) {
            w.set_manual_fan_cpu_percent(i32::from(snap.manual_cpu_percent));
        }
        if w.get_manual_fan_gpu_percent() != i32::from(snap.manual_gpu_percent) {
            w.set_manual_fan_gpu_percent(i32::from(snap.manual_gpu_percent));
        }
        if w.get_manual_fan_percent() != i32::from(snap.manual_fan_percent) {
            w.set_manual_fan_percent(i32::from(snap.manual_fan_percent));
        }
    }
    if prev.is_none_or(|p| p.active_fan_program != snap.active_fan_program) {
        w.set_active_fan_program(snap.active_fan_program.clone().unwrap_or_default().into());
    }
    if !same_config_ptr || prev.is_none_or(|p| p.fan_program_names != snap.fan_program_names) {
        sync_string_list_model(&w.get_fan_program_names(), &snap.fan_program_names, |m| {
            w.set_fan_program_names(m);
        });
    }
    if prev.is_none_or(|p| p.fan_levels != snap.fan_levels) {
        w.set_fan_level_cpu(i32::from(snap.fan_levels.0));
        w.set_fan_level_gpu(i32::from(snap.fan_levels.1));
    }
    if prev.is_none_or(|p| p.fan_writable_ceiling != snap.fan_writable_ceiling) {
        w.set_fan_writable_ceiling(i32::from(snap.fan_writable_ceiling));
    }
    if !same_config_ptr {
        w.set_fan_shared_temp(snap.config.fan_program_shared_temperature);
    }

    // Power & GPU (compare against current Slint widget state so failed optimistic toggles revert!)
    if prev.is_none_or(|p| p.gpu_mode != snap.gpu_mode) {
        w.set_gpu_mode(snap.gpu_mode.clone().into());
    }
    if prev.is_none_or(|p| p.gpu_mode_supported != snap.gpu_mode_supported) {
        w.set_gpu_mode_supported(snap.gpu_mode_supported);
    }
    if prev.is_none_or(|p| p.gpu_power != snap.gpu_power) {
        w.set_gpu_power(snap.gpu_power.clone().into());
    }
    if prev.is_none_or(|p| p.memory_xmp_supported != snap.memory_xmp_supported) {
        w.set_memory_xmp_supported(snap.memory_xmp_supported);
    }
    if w.get_memory_xmp_enabled() != snap.memory_xmp_enabled {
        w.set_memory_xmp_enabled(snap.memory_xmp_enabled);
    }
    if w.get_idle_enabled() != snap.idle_enabled {
        w.set_idle_enabled(snap.idle_enabled);
    }
    if prev.is_none_or(|p| p.display_refresh_rate_hz != snap.display_refresh_rate_hz) {
        w.set_current_refresh_hz(snap.display_refresh_rate_hz as i32);
    }
    if prev.is_none_or(|p| p.available_refresh_rates != snap.available_refresh_rates) {
        let rates: Vec<i32> = snap
            .available_refresh_rates
            .iter()
            .filter_map(|&hz| i32::try_from(hz).ok())
            .collect();
        update_vec_model(&w.get_available_refresh_rates(), rates, |m| {
            w.set_available_refresh_rates(m);
        });
    }
    if !same_config_ptr {
        w.set_preset_refresh_high(i32::from(snap.config.preset_refresh_rate_high));
        w.set_preset_refresh_low(i32::from(snap.config.preset_refresh_rate_low));
    }
    if prev.is_none_or(|p| {
        p.battery_care_available != snap.battery_care_available
            || p.battery_care_setting_name != snap.battery_care_setting_name
            || p.battery_care_limit != snap.battery_care_limit
    }) {
        w.set_battery_care_available(snap.battery_care_available);
        let setting_label = snap.battery_care_setting_name.clone().unwrap_or_default();
        let is_abe_only =
            setting_label.eq_ignore_ascii_case(ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME);
        w.set_battery_care_setting_name(setting_label.into());
        w.set_is_adaptive_extender_only(is_abe_only);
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
    }

    // Lighting (HP Zone 0=Right, 1=Mid, 2=Left, 3=WASD) + optimistic toggle/RGB failure resync
    if w.get_backlight_enabled() != snap.backlight_enabled {
        w.set_backlight_enabled(snap.backlight_enabled);
    }
    let can_sync_brightness = !w.get_brightness_slider_dragging()
        && PENDING_BRIGHTNESS.with(|p| should_accept_pending(p, &snap.backlight_brightness));
    if can_sync_brightness && w.get_backlight_brightness() != i32::from(snap.backlight_brightness) {
        w.set_backlight_brightness(i32::from(snap.backlight_brightness));
    }
    if w.get_anim_mode() != i32::from(snap.kbd_anim_mode) {
        w.set_anim_mode(i32::from(snap.kbd_anim_mode));
    }
    let can_sync_anim_speed = !w.get_anim_slider_dragging()
        && PENDING_ANIM_SPEED.with(|p| should_accept_pending(p, &snap.kbd_anim_speed));
    if can_sync_anim_speed && w.get_anim_speed() != i32::from(snap.kbd_anim_speed) {
        w.set_anim_speed(i32::from(snap.kbd_anim_speed));
    }
    if prev.is_none_or(|p| p.kbd_anim_supported != snap.kbd_anim_supported) {
        w.set_kbd_anim_supported(snap.kbd_anim_supported);
    }
    if prev.is_none_or(|p| p.kbd_color_supported != snap.kbd_color_supported) {
        w.set_kbd_color_supported(snap.kbd_color_supported);
    }
    if prev.is_none_or(|p| p.kbd_backlight_supported != snap.kbd_backlight_supported) {
        w.set_kbd_backlight_supported(snap.kbd_backlight_supported);
    }
    if prev.is_none_or(|p| p.kbd_unsupported_reason != snap.kbd_unsupported_reason) {
        w.set_kbd_unsupported_reason(
            snap.kbd_unsupported_reason
                .clone()
                .unwrap_or_default()
                .into(),
        );
    }
    let force_rgb_resync = LAST_RGB_SYNC_SEQ.with(|seq| {
        let mut prev_seq = seq.borrow_mut();
        if snap.rgb_sync_seq != *prev_seq {
            *prev_seq = snap.rgb_sync_seq;
            true
        } else {
            false
        }
    });
    if force_rgb_resync || prev.is_none_or(|p| p.color_table != snap.color_table) {
        w.set_zone0_color(to_slint_color(snap.color_table.zones[0]));
        w.set_zone1_color(to_slint_color(snap.color_table.zones[1]));
        w.set_zone2_color(to_slint_color(snap.color_table.zones[2]));
        w.set_zone3_color(to_slint_color(snap.color_table.zones[3]));
        let live_hex = format_color_table_hex(&snap.color_table);
        if force_rgb_resync {
            PENDING_RGB.with(|p| *p.borrow_mut() = None);
            w.set_hex_dirty(false);
            LAST_HEX_SYNCED.with(|cell| *cell.borrow_mut() = live_hex.clone());
            w.set_hex_input(live_hex.into());
            if !w.get_rgb_slider_dragging() {
                sync_rgb_sliders_for_selected_zone(w, snap);
            }
            if !w.get_brightness_slider_dragging() {
                PENDING_BRIGHTNESS.with(|p| *p.borrow_mut() = None);
                w.set_backlight_brightness(i32::from(snap.backlight_brightness));
            }
            if !w.get_anim_slider_dragging() {
                PENDING_ANIM_SPEED.with(|p| *p.borrow_mut() = None);
                w.set_anim_speed(i32::from(snap.kbd_anim_speed));
            }
        } else {
            let rgb_pending = PENDING_RGB.with(|cell| {
                let mut g = cell.borrow_mut();
                if let Some(at) = *g {
                    if at.elapsed() > Duration::from_secs(2) {
                        *g = None;
                        false
                    } else {
                        true
                    }
                } else {
                    false
                }
            });
            LAST_HEX_SYNCED.with(|cell| {
                let mut prev_hex = cell.borrow_mut();
                if *prev_hex != live_hex {
                    if !w.get_hex_dirty() {
                        *prev_hex = live_hex.clone();
                        w.set_hex_input(live_hex.into());
                    }
                    if !w.get_rgb_slider_dragging() {
                        PENDING_RGB.with(|p| *p.borrow_mut() = None);
                        sync_rgb_sliders_for_selected_zone(w, snap);
                    }
                } else if !rgb_pending
                    && !w.get_rgb_slider_dragging()
                    && w.get_hex_input().is_empty()
                    && !w.get_hex_dirty()
                {
                    w.set_hex_input(live_hex.into());
                }
            });
        }
    }
    if !same_config_ptr || prev.is_none_or(|p| p.color_preset_names != snap.color_preset_names) {
        sync_string_list_model(&w.get_color_preset_names(), &snap.color_preset_names, |m| {
            w.set_color_preset_names(m);
        });
    }

    if w.get_ec_dump_paused() != snap.ec_dump_paused {
        w.set_ec_dump_paused(snap.ec_dump_paused);
    }

    // EC 16x16 hex grid — ONLY update in-place when EC tab is active & dump changed!
    let on_ec_tab = WINDOW_VISIBLE.with(|v| *v.borrow()) && w.get_active_tab() == 4;
    if on_ec_tab {
        let should_rebuild_ec = LAST_EC_DUMP_SEQ.with(|seq| {
            let mut prev_seq = seq.borrow_mut();
            if snap.ec_dump_seq != *prev_seq || w.get_ec_bytes().row_count() != 256 {
                *prev_seq = snap.ec_dump_seq;
                true
            } else {
                false
            }
        });
        if should_rebuild_ec && snap.ec_dump_seq > 0 {
            let ec_cells: Vec<EcByteCell> = (0..256)
                .map(|i| EcByteCell {
                    addr: i as i32,
                    hex: format!("{:02X}", snap.ec_dump[i]).into(),
                    changed: snap.ec_diff[i],
                })
                .collect();
            update_vec_model(&w.get_ec_bytes(), ec_cells, |m| w.set_ec_bytes(m));
        }

        if prev.is_none_or(|p| p.ec_trace != snap.ec_trace) {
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
            update_vec_model(&w.get_ec_trace_rows(), trace_rows, |m| {
                w.set_ec_trace_rows(m);
            });
        }
    }
    if prev.is_none_or(|p| p.ec_last_read != snap.ec_last_read)
        && let Some((reg, val)) = snap.ec_last_read
    {
        w.set_ec_last_read_str(format!("0x{:02X} = 0x{:02X} ({})", reg, val, val).into());
    }

    // Re-sync editable settings text fields & PL1/PL4 on initial snapshot AND after every
    // Save / ResetSafeDefaults / PL error so clamped values ALWAYS match what is persisted!
    let should_sync_fields = LAST_SETTINGS_SYNC_SEQ.with(|seq| {
        let mut prev_seq = seq.borrow_mut();
        if snap.settings_sync_seq != *prev_seq {
            *prev_seq = snap.settings_sync_seq;
            true
        } else {
            false
        }
    });
    if should_sync_fields {
        if !w.get_pl_slider_dragging() {
            w.set_pl1_limit(i32::from(snap.pl1_limit));
            w.set_pl4_limit(i32::from(snap.pl4_limit));
            w.set_plgpu_limit(i32::from(snap.plgpu_limit));
        }
        w.set_ui_update_interval_ms(snap.config.update_monitor_interval_ms as i32);
        w.set_ui_update_interval_text(format!("{}", snap.config.update_monitor_interval_ms).into());
        w.set_advanced_mode(snap.config.advanced_mode);
        w.set_battery_glitch_drop_pct(
            format!("{}", snap.config.battery_glitch_drop_percent).into(),
        );
        w.set_battery_glitch_hold_ms(format!("{}", snap.config.battery_glitch_hold_ms).into());
        w.set_ac_flicker_hold_ms(format!("{}", snap.config.ac_flicker_hold_ms).into());
        let panic_temp_display = if use_f {
            celsius_to_fahrenheit(snap.config.thermal_panic_temperature)
        } else {
            u16::from(snap.config.thermal_panic_temperature)
        };
        let panic_hyst_display = if use_f {
            celsius_delta_to_fahrenheit(snap.config.thermal_panic_hysteresis)
        } else {
            snap.config.thermal_panic_hysteresis
        };
        w.set_thermal_panic_temp(format!("{}", panic_temp_display).into());
        w.set_thermal_panic_hyst(format!("{}", panic_hyst_display).into());
        w.set_preset_refresh_high_str(format!("{}", snap.config.preset_refresh_rate_high).into());
        w.set_preset_refresh_low_str(format!("{}", snap.config.preset_refresh_rate_low).into());
        w.set_key_custom_action_exec_cmd(snap.config.key_custom_action.exec_cmd.clone().into());
        w.set_key_custom_action_exec_args(snap.config.key_custom_action.exec_args.clone().into());
        w.set_network_offline_mode(snap.config.network_offline_mode);
        w.set_auto_update_enabled(snap.config.auto_update_enabled);
        w.set_auto_update_interval_hours(snap.config.auto_update_interval_hours as i32);
        w.set_auto_update_include_prerelease(snap.config.auto_update_include_prerelease);
    } else if unit_changed {
        let panic_temp_display = if use_f {
            celsius_to_fahrenheit(snap.config.thermal_panic_temperature)
        } else {
            u16::from(snap.config.thermal_panic_temperature)
        };
        let panic_hyst_display = if use_f {
            celsius_delta_to_fahrenheit(snap.config.thermal_panic_hysteresis)
        } else {
            snap.config.thermal_panic_hysteresis
        };
        w.set_thermal_panic_temp(format!("{}", panic_temp_display).into());
        w.set_thermal_panic_hyst(format!("{}", panic_hyst_display).into());
    }

    if !same_config_ptr {
        w.set_ui_update_interval_ms(snap.config.update_monitor_interval_ms as i32);
        w.set_advanced_mode(snap.config.advanced_mode);
        w.set_battery_glitch_guard(snap.config.battery_glitch_guard);
        w.set_ac_flicker_guard(snap.config.ac_flicker_guard);
        w.set_thermal_panic_enabled(snap.config.thermal_panic_enabled);
        w.set_bios_heartbeat_pause_on_battery(snap.config.bios_heartbeat_pause_on_battery);
        w.set_display_off_keep_awake(snap.config.display_off_keep_awake);
        w.set_fan_data_pipe_server(snap.config.fan_data_pipe_server);
        w.set_fan_program_default(snap.config.fan_program_default.clone().into());
        w.set_fan_program_default_alt(snap.config.fan_program_default_alt.clone().into());
        w.set_key_toggle_color_preset(snap.config.key_toggle_color_preset);
        w.set_key_toggle_color_preset_silent(snap.config.key_toggle_color_preset_silent);
        w.set_key_toggle_fan_program(snap.config.key_toggle_fan_program);
        w.set_key_toggle_fan_program_cycle_all(snap.config.key_toggle_fan_program_cycle_all);
        w.set_key_toggle_fan_program_show_gui_first(
            snap.config.key_toggle_fan_program_show_gui_first,
        );
        w.set_key_toggle_fan_program_silent(snap.config.key_toggle_fan_program_silent);
        w.set_key_custom_action_enabled(snap.config.key_custom_action.enabled);
        w.set_key_custom_action_minimized(snap.config.key_custom_action.minimized);
        w.set_stay_on_top(snap.config.gui_stay_on_top);
        w.set_icon_dyn(snap.config.gui_dynamic_icon);
        w.set_icon_dyn_bg(snap.config.gui_dynamic_icon_has_background);
        w.set_auto_config(snap.config.auto_config);
        w.set_close_window_exit(snap.config.gui_close_window_exit);
        w.set_network_offline_mode(snap.config.network_offline_mode);
        w.set_auto_update_enabled(snap.config.auto_update_enabled);
        w.set_auto_update_interval_hours(snap.config.auto_update_interval_hours as i32);
        w.set_auto_update_include_prerelease(snap.config.auto_update_include_prerelease);
        if snap.config.network_offline_mode && w.get_active_dialog() == 8 {
            w.set_active_dialog(0);
        }
    }
    let update_changed = LAST_UPDATE_SEQ.with(|seq| {
        let mut prev_seq = seq.borrow_mut();
        if snap.update_seq != *prev_seq {
            *prev_seq = snap.update_seq;
            true
        } else {
            false
        }
    }) || prev.is_none_or(|p| p.update != snap.update);
    if update_changed {
        let avail = !snap.update.available_tag.is_empty() && !snap.config.network_offline_mode;
        w.set_update_checking(snap.update.checking);
        w.set_update_downloading(snap.update.downloading);
        w.set_update_download_percent(i32::from(snap.update.download_percent));
        if !snap.update.status_text.is_empty() {
            w.set_update_status_text(snap.update.status_text.clone().into());
        }
        w.set_update_error_text(snap.update.error.clone().unwrap_or_default().into());
        w.set_update_available(avail);
        w.set_update_available_tag(snap.update.available_tag.clone().into());
        w.set_update_available_version(snap.update.available_version.clone().into());
        w.set_update_available_prerelease(snap.update.available_prerelease);
        w.set_update_release_notes(snap.update.release_notes.clone().into());
        w.set_update_release_url(snap.update.release_html_url.clone().into());
    }
    if snap.update.ready_to_restart
        && let Some(ref relaunch_exe) = snap.update.relaunch_exe
    {
        let should_quit = PENDING_UPDATE_RELAUNCH.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.is_none() {
                *slot = Some(relaunch_exe.clone());
                true
            } else {
                false
            }
        });
        if should_quit {
            request_clean_quit();
        }
    }
    if w.get_task_gui_enabled() != snap.tasks.gui_enabled {
        w.set_task_gui_enabled(snap.tasks.gui_enabled);
    }
    if w.get_task_key_enabled() != snap.tasks.key_enabled {
        w.set_task_key_enabled(snap.tasks.key_enabled);
    }
    if w.get_task_mux_enabled() != snap.tasks.mux_enabled {
        w.set_task_mux_enabled(snap.tasks.mux_enabled);
    }

    // AutoCal & Diag overlays
    if prev.is_none_or(|p| p.autocal != snap.autocal) {
        w.set_autocal_running(snap.autocal.running);
        w.set_autocal_phase(snap.autocal.phase.clone().into());
        if !snap.autocal.detail.is_empty() {
            w.set_autocal_detail(snap.autocal.detail.clone().into());
        }
        w.set_autocal_percent(i32::from(snap.autocal.percent));
        if !snap.autocal.report_markdown.is_empty() {
            w.set_autocal_report(snap.autocal.report_markdown.clone().into());
        }
    }
    if prev.is_none_or(|p| p.diag_title != snap.diag_title) && !snap.diag_title.is_empty() {
        w.set_diag_title(snap.diag_title.clone().into());
    }
    if prev.is_none_or(|p| p.diag_markdown != snap.diag_markdown) && !snap.diag_markdown.is_empty()
    {
        w.set_diag_markdown(snap.diag_markdown.clone().into());
    }

    // First-show Unknown Model Auto-Detect prompt
    if snap.unknown_model && WINDOW_VISIBLE.with(|v| *v.borrow()) && w.get_active_dialog() == 0 {
        let should_prompt = UNKNOWN_MODEL_PROMPTED.with(|p| {
            let mut flag = p.borrow_mut();
            if !*flag {
                *flag = true;
                true
            } else {
                false
            }
        });
        if should_prompt {
            w.set_active_dialog(6);
        }
    }

    // Dispatch new OSD toast + optional background tray balloon
    if snap.notification_seq > 0 {
        let is_new = LAST_NOTIFICATION_SEQ.with(|seq| {
            let mut cur = seq.borrow_mut();
            if snap.notification_seq > *cur {
                *cur = snap.notification_seq;
                true
            } else {
                false
            }
        });
        if is_new {
            show_toast_and_balloon(
                w,
                &snap.notification_title,
                &snap.notification_body,
                snap.notification_is_warning,
                u32::from(snap.config.gui_tip_duration),
            );
        }
    }

    // Dispatch pending UI window actions (e.g. OMEN Key toggle/show GUI)
    if snap.ui_action_seq > 0 {
        let is_new = LAST_UI_ACTION_SEQ.with(|seq| {
            let mut cur = seq.borrow_mut();
            if snap.ui_action_seq > *cur {
                *cur = snap.ui_action_seq;
                true
            } else {
                false
            }
        });
        if is_new && let Some(action) = snap.pending_ui_action {
            match action {
                UiAction::ToggleWindow => toggle_main_window(w, tx),
                UiAction::ShowWindow => show_main_window(w, tx),
            }
        }
    }

    if !same_config_ptr || prev.is_none_or(|p| p.fan_programs != snap.fan_programs) {
        curve_state.borrow_mut().sync_from_snapshot(snap, w);
    }
    apply_stay_on_top(snap.config.gui_stay_on_top);
}

fn collect_toggle_settings_from_ui(w: &MainWindow, base: &AppConfig) -> SettingsUpdate {
    let mut patch = SettingsUpdate::from_config(base);
    patch.battery_glitch_guard = w.get_battery_glitch_guard();
    patch.ac_flicker_guard = w.get_ac_flicker_guard();
    patch.thermal_panic_enabled = w.get_thermal_panic_enabled();
    patch.bios_heartbeat_pause_on_battery = w.get_bios_heartbeat_pause_on_battery();
    patch.display_off_keep_awake = w.get_display_off_keep_awake();
    patch.fan_data_pipe_server = w.get_fan_data_pipe_server();
    patch.fan_program_default = w.get_fan_program_default().to_string();
    patch.fan_program_default_alt = w.get_fan_program_default_alt().to_string();
    patch.key_toggle_color_preset = w.get_key_toggle_color_preset();
    patch.key_toggle_color_preset_silent = w.get_key_toggle_color_preset_silent();
    patch.key_toggle_fan_program = w.get_key_toggle_fan_program();
    patch.key_toggle_fan_program_cycle_all = w.get_key_toggle_fan_program_cycle_all();
    patch.key_toggle_fan_program_show_gui_first = w.get_key_toggle_fan_program_show_gui_first();
    patch.key_toggle_fan_program_silent = w.get_key_toggle_fan_program_silent();
    patch.key_custom_action_enabled = w.get_key_custom_action_enabled();
    patch.key_custom_action_minimized = w.get_key_custom_action_minimized();
    patch.gui_stay_on_top = w.get_stay_on_top();
    patch.gui_dynamic_icon = w.get_icon_dyn();
    patch.gui_dynamic_icon_has_background = w.get_icon_dyn_bg();
    patch.temperature_use_fahrenheit = w.get_use_fahrenheit();
    patch.auto_config = w.get_auto_config();
    patch.gui_close_window_exit = w.get_close_window_exit();
    patch.fan_program_shared_temperature = w.get_fan_shared_temp();
    patch.advanced_mode = w.get_advanced_mode();
    patch.network_offline_mode = w.get_network_offline_mode();
    patch.auto_update_enabled = w.get_auto_update_enabled();
    patch.auto_update_interval_hours = w.get_auto_update_interval_hours().max(0) as u32;
    patch.auto_update_include_prerelease = w.get_auto_update_include_prerelease();
    patch
}

fn collect_settings_from_ui(w: &MainWindow, base: &AppConfig) -> Result<SettingsUpdate, String> {
    let mut patch = collect_toggle_settings_from_ui(w, base);

    let drop_pct = w
        .get_battery_glitch_drop_pct()
        .as_str()
        .trim()
        .parse::<u8>()
        .map_err(|_| "Battery Glitch drop threshold must be a whole number (1–99%).".to_string())?;
    if !(1..=99).contains(&drop_pct) {
        return Err("Battery Glitch drop threshold must be between 1 and 99%.".to_string());
    }
    patch.battery_glitch_drop_percent = drop_pct;

    let glitch_hold = w
        .get_battery_glitch_hold_ms()
        .as_str()
        .trim()
        .parse::<u32>()
        .map_err(|_| {
            "Battery Glitch hold duration must be a whole number (1000–300000 ms).".to_string()
        })?;
    if !(1000..=300_000).contains(&glitch_hold) {
        return Err("Battery Glitch hold duration must be between 1000 and 300000 ms.".to_string());
    }
    patch.battery_glitch_hold_ms = glitch_hold;

    let ac_hold = w
        .get_ac_flicker_hold_ms()
        .as_str()
        .trim()
        .parse::<u32>()
        .map_err(|_| {
            "AC Flicker debounce hold must be a whole number (500–120000 ms).".to_string()
        })?;
    if !(500..=120_000).contains(&ac_hold) {
        return Err("AC Flicker debounce hold must be between 500 and 120000 ms.".to_string());
    }
    patch.ac_flicker_hold_ms = ac_hold;

    let use_f = w.get_use_fahrenheit();
    if use_f {
        let panic_f = w
            .get_thermal_panic_temp()
            .as_str()
            .trim()
            .parse::<i32>()
            .map_err(|_| {
                "Thermal Panic trigger must be a whole number (140–221 °F).".to_string()
            })?;
        if !(140..=221).contains(&panic_f) {
            return Err("Thermal Panic trigger must be between 140 and 221 °F.".to_string());
        }
        patch.thermal_panic_temperature = fahrenheit_to_celsius(panic_f).clamp(60, 105);

        let hyst_f = w
            .get_thermal_panic_hyst()
            .as_str()
            .trim()
            .parse::<u16>()
            .map_err(|_| {
                "Thermal Panic recovery drop must be a whole number (2–45 °F).".to_string()
            })?;
        if !(2..=45).contains(&hyst_f) {
            return Err("Thermal Panic recovery drop must be between 2 and 45 °F.".to_string());
        }
        patch.thermal_panic_hysteresis = fahrenheit_delta_to_celsius(hyst_f).clamp(1, 25);
    } else {
        let panic_c = w
            .get_thermal_panic_temp()
            .as_str()
            .trim()
            .parse::<u8>()
            .map_err(|_| "Thermal Panic trigger must be a whole number (60–105 °C).".to_string())?;
        if !(60..=105).contains(&panic_c) {
            return Err("Thermal Panic trigger must be between 60 and 105 °C.".to_string());
        }
        patch.thermal_panic_temperature = panic_c;

        let hyst_c = w
            .get_thermal_panic_hyst()
            .as_str()
            .trim()
            .parse::<u8>()
            .map_err(|_| {
                "Thermal Panic recovery drop must be a whole number (1–25 °C).".to_string()
            })?;
        if !(1..=25).contains(&hyst_c) {
            return Err("Thermal Panic recovery drop must be between 1 and 25 °C.".to_string());
        }
        patch.thermal_panic_hysteresis = hyst_c;
    }

    let refresh_high = w
        .get_preset_refresh_high_str()
        .as_str()
        .trim()
        .parse::<u16>()
        .map_err(|_| "Refresh High (Hz) must be a whole number (30–500 Hz).".to_string())?;
    if !(30..=500).contains(&refresh_high) {
        return Err("Refresh High (Hz) must be between 30 and 500 Hz.".to_string());
    }
    patch.preset_refresh_rate_high = refresh_high;

    let refresh_low = w
        .get_preset_refresh_low_str()
        .as_str()
        .trim()
        .parse::<u16>()
        .map_err(|_| "Refresh Low (Hz) must be a whole number (24–500 Hz).".to_string())?;
    if !(24..=500).contains(&refresh_low) {
        return Err("Refresh Low (Hz) must be between 24 and 500 Hz.".to_string());
    }
    if refresh_high < refresh_low {
        return Err(format!(
            "Refresh High ({} Hz) must be greater than or equal to Refresh Low ({} Hz).",
            refresh_high, refresh_low
        ));
    }
    patch.preset_refresh_rate_low = refresh_low;

    patch.key_custom_action_exec_cmd = w.get_key_custom_action_exec_cmd().to_string();
    patch.key_custom_action_exec_args = w.get_key_custom_action_exec_args().to_string();
    if patch.key_custom_action_enabled && patch.key_custom_action_exec_cmd.trim().is_empty() {
        return Err(
            "OMEN Key Custom App requires a non-empty executable path when enabled.".to_string(),
        );
    }
    patch.update_monitor_interval_ms =
        parse_ui_update_interval_raw(w.get_ui_update_interval_text().as_str())?;

    Ok(patch)
}

fn spawn_file_dialog_worker<F>(task: F)
where
    F: FnOnce() + Send + 'static,
{
    if FILE_DIALOG_OPEN
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("omenmon-file-dialog".into())
        .spawn(move || {
            let _guard = FileDialogGuard;
            task();
        });
    if spawned.is_err() {
        FILE_DIALOG_OPEN.store(false, Ordering::Release);
    }
}

fn trigger_browse_import_profile(tx: &Sender<ActorCommand>) {
    let tx = tx.clone();
    spawn_file_dialog_worker(move || {
        if let Some(path) = pick_open_file(
            None,
            "Import OmenMon Fan Profile",
            "OmenMon Fan Profile (*.xml)",
            "*.xml",
            "xml",
        ) {
            let _ = tx.send(ActorCommand::ImportFanProfilePath(path));
        }
    });
}

fn trigger_browse_export_profile(name: &str, tx: &Sender<ActorCommand>) {
    let clean = name.trim().to_string();
    if clean.is_empty() {
        return;
    }
    let tx = tx.clone();
    spawn_file_dialog_worker(move || {
        let default_file = format!("{}_FanProfile.xml", clean.replace(' ', "_"));
        if let Some(path) = pick_save_file(
            None,
            &format!("Export Fan Profile — {}", clean),
            &default_file,
            "OmenMon Fan Profile (*.xml)",
            "*.xml",
            "xml",
        ) {
            let _ = tx.send(ActorCommand::ExportFanProfile { name: clean, path });
        }
    });
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let (start_minimized, toggle_flag) = match parse_cli_action(&args) {
        GuiCliAction::Version => {
            attach_parent_console_if_needed();
            println!("{}", format_gui_version_text());
            return Ok(());
        }
        GuiCliAction::Help => {
            attach_parent_console_if_needed();
            print!("{}", format_gui_help_text());
            return Ok(());
        }
        GuiCliAction::Run {
            start_minimized,
            toggle_flag,
        } => (start_minimized, toggle_flag),
    };

    install_panic_hook();
    init_logging();
    spawn_startup_update_cleanup();

    // Free Slint's WinitSoftwareRenderer DIB framebuffer (~4.7 MB) whenever the main window is
    // hidden to tray so background memory stays ~1-2 MB Private WS.
    if std::env::var_os("SLINT_DESTROY_WINDOW_ON_HIDE").is_none() {
        // SAFETY: Called on the main thread before spawning any worker threads.
        unsafe {
            std::env::set_var("SLINT_DESTROY_WINDOW_ON_HIDE", "1");
        }
    }

    // Single-instance check using omenmon-core RAII Win32 mutex
    let mut instance_lock = Some(match SingleInstanceLock::try_acquire_gui()? {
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
    });

    // Initialize Slint MainWindow FIRST on main STA thread (before spawning MTA worker)
    let main_window = MainWindow::new()?;
    help_model::init_help_view(&main_window);
    let initial_cfg = AppConfig::load_or_default();
    let initial_is_admin = is_process_elevated();

    thread_local! {
        static CURVE_STATE: Rc<RefCell<CurveEditorState>> = Rc::new(RefCell::new(CurveEditorState::default()));
        static HAS_APPLIED_FIRST_SNAPSHOT: RefCell<bool> = const { RefCell::new(false) };
    }

    CURVE_STATE.with(|cs| {
        prepopulate_window_from_config(&main_window, initial_is_admin, &initial_cfg, cs);
    });

    let actor_tx_holder: Arc<OnceLock<Sender<ActorCommand>>> = Arc::new(OnceLock::new());

    // Latest-slot coalesced snapshot bridge: actor overwrites the single slot and schedules
    // at most ONE pending UI drain closure so 100 ms polling never builds a backlog.
    let latest_slot: Arc<Mutex<Option<MonitorSnapshot>>> = Arc::new(Mutex::new(None));
    let ui_drain_scheduled = Arc::new(AtomicBool::new(false));
    let weak_for_actor = main_window.as_weak();
    let tx_holder_for_actor = Arc::clone(&actor_tx_holder);
    let actor = HardwareActor::spawn_with_config(initial_cfg.clone(), move |snapshot| {
        *latest_slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(snapshot);
        if !ui_drain_scheduled.swap(true, Ordering::AcqRel) {
            let slot = Arc::clone(&latest_slot);
            let scheduled = Arc::clone(&ui_drain_scheduled);
            let weak = weak_for_actor.clone();
            let tx_holder = Arc::clone(&tx_holder_for_actor);
            if slint::invoke_from_event_loop(move || {
                // Clear scheduled flag BEFORE draining so any snapshot published right after
                // `take()` schedules a fresh UI wakeup (race-free, zero lost updates).
                scheduled.store(false, Ordering::Release);
                while let Some(snapshot) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let prev_snap = HAS_APPLIED_FIRST_SNAPSHOT.with(|applied| {
                        let mut flag = applied.borrow_mut();
                        if *flag {
                            Some(LAST_SNAPSHOT.with(|s| s.borrow().clone()))
                        } else {
                            *flag = true;
                            None
                        }
                    });
                    LAST_SNAPSHOT.with(|slot_tl| *slot_tl.borrow_mut() = snapshot.clone());
                    TRAY_HANDLE.with(|tray_cell| {
                        if let Some(ref mut tray) = *tray_cell.borrow_mut() {
                            tray.sync_from_snapshot(&snapshot);
                        }
                    });
                    if let Some(w) = weak.upgrade()
                        && let Some(tx) = tx_holder.get()
                    {
                        CURVE_STATE.with(|cs| {
                            apply_snapshot_to_ui(&w, prev_snap.as_ref(), &snapshot, cs, tx);
                        });
                    }
                }
            })
            .is_err()
            {
                ui_drain_scheduled.store(false, Ordering::Release);
            }
        }
    });

    let actor_tx = actor.sender();
    let _ = actor_tx_holder.set(actor_tx.clone());

    notify_visibility(&actor_tx, !start_minimized, 0);

    // Start hidden top-level Win32 WM_POWERBROADCAST / WM_ENDSESSION listener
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
                            toggle_main_window(&w, &tx_inner);
                        }
                    });
                }
                TrayAction::ShowWindow => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_inner.upgrade() {
                            show_main_window(&w, &tx_inner);
                        }
                    });
                }
                TrayAction::SetFanMode(mode) => {
                    let _ = slint::invoke_from_event_loop(clear_pending_manual_fan);
                    let _ = tx_inner.send(ActorCommand::SetFanMode(mode));
                }
                TrayAction::RunFanProgram(name) => {
                    let _ = slint::invoke_from_event_loop(clear_pending_manual_fan);
                    let _ = tx_inner.send(ActorCommand::RunFanProgram(name));
                }
                TrayAction::StopFanProgram => {
                    let _ = slint::invoke_from_event_loop(clear_pending_manual_fan);
                    let _ = tx_inner.send(ActorCommand::StopFanProgram);
                }
                TrayAction::ImportFanProfile => {
                    let _ = slint::invoke_from_event_loop(move || {
                        trigger_browse_import_profile(&tx_inner);
                    });
                }
                TrayAction::ExportFanProfile => {
                    let _ = slint::invoke_from_event_loop(move || {
                        let name = LAST_SNAPSHOT.with(|s| {
                            let snap = s.borrow();
                            snap.active_fan_program
                                .clone()
                                .or_else(|| snap.fan_program_names.first().cloned())
                                .unwrap_or_default()
                        });
                        trigger_browse_export_profile(&name, &tx_inner);
                    });
                }
                TrayAction::ToggleFanMax => {
                    let _ = slint::invoke_from_event_loop(move || {
                        clear_pending_manual_fan();
                        let (freeze_risk, currently_max) = LAST_SNAPSHOT.with(|s| {
                            let snap = s.borrow();
                            (snap.has_max_fan_freeze, snap.is_fan_max)
                        });
                        if freeze_risk && !currently_max {
                            if let Some(w) = weak_inner.upgrade() {
                                w.set_active_dialog(4);
                                show_main_window(&w, &tx_inner);
                            }
                        } else {
                            let _ = tx_inner.send(ActorCommand::ToggleFanMax);
                        }
                    });
                }
                TrayAction::ToggleFanOff => {
                    let _ = slint::invoke_from_event_loop(clear_pending_manual_fan);
                    let _ = tx_inner.send(ActorCommand::ToggleFanOff);
                }
                TrayAction::SetGpuMode(mode) => {
                    let _ = tx_inner.send(ActorCommand::SetGpuMode(mode));
                }
                TrayAction::SetGpuPower(pwr) => {
                    let _ = tx_inner.send(ActorCommand::SetGpuPower(pwr));
                }
                TrayAction::SetRefreshHigh => {
                    let _ = tx_inner.send(ActorCommand::SetDisplayRefreshRateHigh);
                }
                TrayAction::SetRefreshLow => {
                    let _ = tx_inner.send(ActorCommand::SetDisplayRefreshRateLow);
                }
                TrayAction::ReloadColorSettings => {
                    let _ = tx_inner.send(ActorCommand::ReloadColorSettings);
                }
                TrayAction::SetDisplayOff => {
                    let _ = tx_inner.send(ActorCommand::SetDisplayOff);
                }
                TrayAction::SetBatteryCare(limit) => {
                    let _ = tx_inner.send(ActorCommand::SetBatteryCare {
                        limit,
                        password: None,
                    });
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
                        if matches!(toggle, TraySettingToggle::OfflineMode) {
                            let _ = tx_inner.send(ActorCommand::SetNetworkOfflineMode(
                                !cfg.network_offline_mode,
                            ));
                            return;
                        }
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
                            TraySettingToggle::OfflineMode => {
                                return;
                            }
                        }
                        let _ = tx_inner.send(ActorCommand::UpdateSettings(patch));
                    });
                }
                TrayAction::ToggleTask(kind) => {
                    let _ = slint::invoke_from_event_loop(move || {
                        let current = LAST_SNAPSHOT.with(|s| {
                            let t = s.borrow().tasks;
                            match kind {
                                TaskKind::Gui => t.gui_enabled,
                                TaskKind::Key => t.key_enabled,
                                TaskKind::Mux => t.mux_enabled,
                            }
                        });
                        let _ = tx_inner.send(ActorCommand::SetTaskScheduler {
                            kind,
                            enabled: !current,
                        });
                    });
                }
                TrayAction::OpenAutoCal => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_inner.upgrade() {
                            w.set_active_dialog(1);
                            show_main_window(&w, &tx_inner);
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
                            w.set_diag_include_serial(false);
                            w.set_diag_is_probe(true);
                            w.set_active_dialog(2);
                            show_main_window(&w, &tx_inner);
                        }
                    });
                }
                TrayAction::OpenHelp => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_inner.upgrade() {
                            w.set_active_dialog(0);
                            w.set_active_tab(6);
                            show_main_window(&w, &tx_inner);
                        }
                    });
                }
                TrayAction::CheckForUpdates => {
                    let _ = slint::invoke_from_event_loop(move || {
                        let (offline, has_avail) = LAST_SNAPSHOT.with(|s| {
                            let snap = s.borrow();
                            (
                                snap.config.network_offline_mode,
                                !snap.update.available_tag.is_empty(),
                            )
                        });
                        if !offline && has_avail {
                            if let Some(w) = weak_inner.upgrade() {
                                w.set_active_dialog(8);
                                show_main_window(&w, &tx_inner);
                            }
                        } else {
                            let _ = tx_inner.send(ActorCommand::CheckForUpdates { manual: true });
                        }
                    });
                }
                TrayAction::OpenAbout => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_inner.upgrade() {
                            w.set_active_dialog(3);
                            show_main_window(&w, &tx_inner);
                        }
                    });
                }
                TrayAction::Exit => {
                    let _ = slint::invoke_from_event_loop(request_clean_quit);
                }
            }
        })?;
        TRAY_HANDLE.with(|cell| *cell.borrow_mut() = Some(tray));
    }

    // Native OS close button -> minimize to tray unless `gui_close_window_exit` is enabled
    {
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        main_window.window().on_close_requested(move || {
            if let Some(w) = weak.upgrade() {
                save_current_window_rect();
                if w.get_close_window_exit() {
                    request_clean_quit();
                } else {
                    on_window_hidden(&tx, w.get_active_tab());
                }
            }
            CloseRequestResponse::HideWindow
        });
    }

    // 1 Hz taskbar-minimize monitor so minimizing via Windows taskbar reduces background polling
    let _minimize_poll_timer = slint::Timer::default();
    {
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        _minimize_poll_timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(1000),
            move || {
                if !WINDOW_VISIBLE.with(|v| *v.borrow()) {
                    return;
                }
                let is_iconic = cached_main_hwnd().is_some_and(is_window_minimized);
                let changed = LAST_MINIMIZED_STATE.with(|cell| {
                    let mut prev = cell.borrow_mut();
                    if *prev != is_iconic {
                        *prev = is_iconic;
                        true
                    } else {
                        false
                    }
                });
                if changed && let Some(w) = weak.upgrade() {
                    notify_visibility(&tx, !is_iconic, w.get_active_tab());
                }
            },
        );
    }

    // Tab navigation, Esc hide-to-tray, global warning dismiss
    {
        let tx = actor_tx.clone();
        main_window.on_active_tab_changed(move |tab| {
            let visible = WINDOW_VISIBLE.with(|v| *v.borrow());
            notify_visibility(&tx, visible, tab);
        });
    }
    {
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        main_window.on_hide_window_requested(move || {
            if let Some(w) = weak.upgrade() {
                hide_main_window(&w, &tx);
            }
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_clear_warning(move || {
            let _ = tx.send(ActorCommand::ClearWarning);
        });
    }

    // Dashboard cooling callbacks
    {
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        main_window.on_set_fan_mode(move |mode| {
            PENDING_MANUAL_FAN.with(|p| *p.borrow_mut() = None);
            if let Some(w) = weak.upgrade() {
                w.set_manual_fan_dragging(false);
            }
            let _ = tx.send(ActorCommand::SetFanMode(mode.to_string()));
        });
    }
    {
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        main_window.on_toggle_fan_max(move || {
            PENDING_MANUAL_FAN.with(|p| *p.borrow_mut() = None);
            if let Some(w) = weak.upgrade() {
                w.set_manual_fan_dragging(false);
            }
            let _ = tx.send(ActorCommand::ToggleFanMax);
        });
    }
    {
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        main_window.on_toggle_fan_off(move || {
            PENDING_MANUAL_FAN.with(|p| *p.borrow_mut() = None);
            if let Some(w) = weak.upgrade() {
                w.set_manual_fan_dragging(false);
            }
            let _ = tx.send(ActorCommand::ToggleFanOff);
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_manual_fan_percent(move |pct| {
            let clamped = pct.clamp(0, 100) as u8;
            PENDING_MANUAL_FAN
                .with(|p| *p.borrow_mut() = Some(((clamped, clamped), Instant::now())));
            let _ = tx.send(ActorCommand::SetManualFanPercent(clamped));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_manual_fan_percents(move |cpu, gpu| {
            let c = cpu.clamp(0, 100) as u8;
            let g = gpu.clamp(0, 100) as u8;
            PENDING_MANUAL_FAN.with(|p| *p.borrow_mut() = Some(((c, g), Instant::now())));
            let _ = tx.send(ActorCommand::SetManualFanPercents { cpu: c, gpu: g });
        });
    }
    {
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        main_window.on_run_fan_program(move |name| {
            PENDING_MANUAL_FAN.with(|p| *p.borrow_mut() = None);
            if let Some(w) = weak.upgrade() {
                w.set_manual_fan_dragging(false);
            }
            let _ = tx.send(ActorCommand::RunFanProgram(name.to_string()));
        });
    }
    {
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        main_window.on_stop_fan_program(move || {
            PENDING_MANUAL_FAN.with(|p| *p.borrow_mut() = None);
            if let Some(w) = weak.upgrade() {
                w.set_manual_fan_dragging(false);
            }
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
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        main_window.on_create_program(move |name| {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                return;
            }
            let duplicate = CURVE_STATE.with(|cs| {
                cs.borrow()
                    .programs
                    .iter()
                    .any(|p| p.name.eq_ignore_ascii_case(trimmed))
            }) || LAST_SNAPSHOT.with(|s| {
                s.borrow()
                    .fan_program_names
                    .iter()
                    .any(|n| n.eq_ignore_ascii_case(trimmed))
            });
            if duplicate {
                if let Some(w) = weak.upgrade() {
                    show_toast_and_balloon(
                        &w,
                        "Profile Already Exists",
                        &format!(
                            "A fan profile named '{}' already exists. Choose a different name.",
                            trimmed
                        ),
                        true,
                        0,
                    );
                }
                return;
            }
            let ceiling = weak
                .upgrade()
                .map(|w| w.get_fan_writable_ceiling().clamp(0, 55) as u8)
                .unwrap_or(54);
            let prog = FanProgramConfig {
                name: trimmed.to_string(),
                fan_mode: FanMode::Default,
                gpu_power: GpuPowerLevel::Medium,
                levels: vec![
                    FanProgramLevelConfig {
                        temperature: 0,
                        cpu_level: 15.min(ceiling),
                        gpu_level: 15.min(ceiling),
                    },
                    FanProgramLevelConfig {
                        temperature: 55,
                        cpu_level: 28.min(ceiling),
                        gpu_level: 28.min(ceiling),
                    },
                    FanProgramLevelConfig {
                        temperature: 70,
                        cpu_level: 40.min(ceiling),
                        gpu_level: 40.min(ceiling),
                    },
                    FanProgramLevelConfig {
                        temperature: 85,
                        cpu_level: ceiling,
                        gpu_level: ceiling,
                    },
                ],
            };
            CURVE_STATE.with(|cs| cs.borrow_mut().pending_select_name = Some(trimmed.to_string()));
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
        main_window.on_apply_curve_template(move |tpl| {
            if let Some(w) = weak.upgrade() {
                let ceiling = w.get_fan_writable_ceiling().clamp(0, 55) as u8;
                CURVE_STATE.with(|cs| cs.borrow_mut().apply_template(tpl.as_str(), ceiling, &w));
            }
        });
    }
    {
        let weak = main_window.as_weak();
        main_window.on_update_curve_point(move |idx, temp, cpu, gpu| {
            if let Some(w) = weak.upgrade() {
                let ceiling = w.get_fan_writable_ceiling().clamp(0, 55);
                CURVE_STATE.with(|cs| {
                    let mut st = cs.borrow_mut();
                    let target_idx = idx as usize;
                    if target_idx < st.points.len() {
                        let desired_temp = temp.clamp(0, 99) as u8;
                        let current_temp = st.points[target_idx].temperature;
                        let new_temp = if desired_temp != current_temp
                            && st
                                .points
                                .iter()
                                .enumerate()
                                .any(|(i, p)| i != target_idx && p.temperature == desired_temp)
                        {
                            current_temp
                        } else {
                            desired_temp
                        };
                        let pt = &mut st.points[target_idx];
                        pt.temperature = new_temp;
                        pt.cpu_level = cpu.clamp(0, ceiling) as u8;
                        pt.gpu_level = gpu.clamp(0, ceiling) as u8;
                        st.points.sort_by_key(|p| p.temperature);
                        w.set_curve_dirty(true);
                        st.push_points_to_ui(&w);
                    }
                });
            }
        });
    }
    {
        let weak = main_window.as_weak();
        main_window.on_begin_curve_drag(move |pen_is_gpu, temp, level| {
            if let Some(w) = weak.upgrade() {
                let ceiling = w.get_fan_writable_ceiling().clamp(0, 55) as u8;
                CURVE_STATE.with(|cs| {
                    cs.borrow_mut().begin_drag(
                        pen_is_gpu,
                        temp.clamp(0, 99) as u8,
                        level.clamp(0, i32::from(ceiling)) as u8,
                        ceiling,
                        &w,
                    );
                });
            }
        });
    }
    {
        let weak = main_window.as_weak();
        main_window.on_drag_curve_canvas(move |pen_is_gpu, temp, level| {
            if let Some(w) = weak.upgrade() {
                let ceiling = w.get_fan_writable_ceiling().clamp(0, 55) as u8;
                CURVE_STATE.with(|cs| {
                    cs.borrow_mut().drag_canvas(
                        pen_is_gpu,
                        temp.clamp(0, 99) as u8,
                        level.clamp(0, i32::from(ceiling)) as u8,
                        ceiling,
                        &w,
                    );
                });
            }
        });
    }
    {
        main_window.on_end_curve_drag(move || {
            CURVE_STATE.with(|cs| cs.borrow_mut().end_drag());
        });
    }
    {
        let weak = main_window.as_weak();
        main_window.on_add_curve_point_raw(move |temp_s, cpu_s, gpu_s| {
            if let Some(w) = weak.upgrade() {
                let ceiling = w.get_fan_writable_ceiling().clamp(0, 55) as u8;
                let use_f = w.get_use_fahrenheit();
                let parsed_t_c = if use_f {
                    temp_s
                        .as_str()
                        .trim()
                        .parse::<i32>()
                        .ok()
                        .filter(|&tf| (32..=210).contains(&tf))
                        .map(|tf| fahrenheit_to_celsius(tf).min(99))
                } else {
                    temp_s
                        .as_str()
                        .trim()
                        .parse::<u8>()
                        .ok()
                        .filter(|&tc| tc <= 99)
                };
                let parsed_c = cpu_s.as_str().trim().parse::<u8>();
                let parsed_g = gpu_s.as_str().trim().parse::<u8>();
                match (parsed_t_c, parsed_c, parsed_g) {
                    (Some(t), Ok(c), Ok(g)) if c <= ceiling && g <= ceiling => {
                        CURVE_STATE.with(|cs| {
                            let mut st = cs.borrow_mut();
                            if let Some(existing) =
                                st.points.iter_mut().find(|p| p.temperature == t)
                            {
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
                            w.set_curve_dirty(true);
                            st.push_points_to_ui(&w);
                        });
                    }
                    _ => {
                        let range_msg = if use_f {
                            format!(
                                "Enter valid whole numbers: Temp 32..210 °F, CPU & GPU levels 0..{}.",
                                ceiling
                            )
                        } else {
                            format!(
                                "Enter valid whole numbers: Temp 0..99 °C, CPU & GPU levels 0..{}.",
                                ceiling
                            )
                        };
                        show_toast_and_balloon(
                            &w,
                            "Invalid Curve Stop Point",
                            &range_msg,
                            true,
                            0,
                        );
                    }
                }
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
                        w.set_curve_dirty(true);
                    }
                    st.push_points_to_ui(&w);
                });
            }
        });
    }
    {
        let weak = main_window.as_weak();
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
            if let Some(w) = weak.upgrade() {
                w.set_curve_dirty(false);
            }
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
        main_window.on_browse_import_profile(move || {
            trigger_browse_import_profile(&tx);
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_browse_export_profile(move |name| {
            trigger_browse_export_profile(name.as_str(), &tx);
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_import_profile_path(move |path| {
            let _ = tx.send(ActorCommand::ImportFanProfilePath(normalize_user_path(
                path.as_str(),
            )));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_export_profile_path(move |name, path| {
            let _ = tx.send(ActorCommand::ExportFanProfile {
                name: name.to_string(),
                path: normalize_user_path(path.as_str()),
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
        main_window.on_apply_power_limits(move |pl1, pl4, plgpu| {
            let _ = tx.send(ActorCommand::SetCpuPowerLimits {
                pl1: pl1.clamp(0, 255) as u8,
                pl4: pl4.clamp(0, 255) as u8,
                plgpu: plgpu.clamp(0, 255) as u8,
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
        main_window.on_set_refresh_rate(move |hz| {
            if hz > 0 {
                let _ = tx.send(ActorCommand::SetDisplayRefreshRate(hz as u32));
            }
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
        main_window.on_reload_color_settings(move || {
            let _ = tx.send(ActorCommand::ReloadColorSettings);
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_restart_system(move || {
            let _ = tx.send(ActorCommand::RestartSystem);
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
                let _ = tx.send(ActorCommand::SetBatteryCare {
                    limit,
                    password: pw,
                });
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
            PENDING_RGB.with(|p| *p.borrow_mut() = Some(Instant::now()));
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
        main_window.on_set_all_zones_rgb(move |r, g, b| {
            PENDING_RGB.with(|p| *p.borrow_mut() = Some(Instant::now()));
            let c = RgbColor::new(
                r.clamp(0, 255) as u8,
                g.clamp(0, 255) as u8,
                b.clamp(0, 255) as u8,
            );
            let _ = tx.send(ActorCommand::SetAllZoneColors([c; 4]));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_apply_hex_colors(move |hex| {
            PENDING_RGB.with(|p| *p.borrow_mut() = Some(Instant::now()));
            let _ = tx.send(ActorCommand::ApplyHexColors(hex.to_string()));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_apply_color_preset(move |name| {
            PENDING_RGB.with(|p| *p.borrow_mut() = Some(Instant::now()));
            let _ = tx.send(ActorCommand::ApplyColorPreset(name.to_string()));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_save_color_preset(move |name, spec| {
            let _ = tx.send(ActorCommand::SaveColorPreset {
                name: name.to_string(),
                spec: spec.to_string(),
            });
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_delete_color_preset(move |name| {
            let _ = tx.send(ActorCommand::DeleteColorPreset(name.to_string()));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_brightness(move |b| {
            let val = b.clamp(0, 100) as u8;
            PENDING_BRIGHTNESS.with(|p| *p.borrow_mut() = Some((val, Instant::now())));
            let _ = tx.send(ActorCommand::SetKeyboardBrightness(val));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_animation(move |mode, speed| {
            let spd = speed.clamp(0, 100) as u8;
            PENDING_ANIM_SPEED.with(|p| *p.borrow_mut() = Some((spd, Instant::now())));
            let _ = tx.send(ActorCommand::SetKeyboardAnimation {
                mode: mode.clamp(0, 255) as u8,
                speed: spd,
            });
        });
    }

    // EC Registers callbacks (with clear inline validation toast on invalid hex!)
    {
        let tx = actor_tx.clone();
        main_window.on_refresh_ec_dump(move || {
            let _ = tx.send(ActorCommand::RefreshEcDump);
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_ec_dump_paused(move |paused| {
            let _ = tx.send(ActorCommand::SetEcDumpPaused(paused));
        });
    }
    {
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        main_window.on_ec_read_hex(move |reg_hex| {
            if let Some(reg) = parse_hex_u8(reg_hex.as_str()) {
                let _ = tx.send(ActorCommand::EcReadByte(reg));
            } else if let Some(w) = weak.upgrade() {
                show_toast_and_balloon(
                    &w,
                    "Invalid EC Address",
                    "Enter a 1-byte hexadecimal register address (00 to FF).",
                    true,
                    0,
                );
            }
        });
    }
    {
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        main_window.on_ec_write_hex(move |reg_hex, val_hex| {
            if let (Some(reg), Some(val)) = (
                parse_hex_u8(reg_hex.as_str()),
                parse_hex_u8(val_hex.as_str()),
            ) {
                let _ = tx.send(ActorCommand::EcWriteByte { reg, val });
            } else if let Some(w) = weak.upgrade() {
                show_toast_and_balloon(
                    &w,
                    "Invalid EC Hex Input",
                    "Both Register and Value must be valid 1-byte hex values (00 to FF).",
                    true,
                    0,
                );
            }
        });
    }
    {
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        main_window.on_select_ec_register(move |addr| {
            let reg = addr.clamp(0, 255) as u8;
            if let Some(w) = weak.upgrade() {
                w.set_ec_input_reg_hex(format!("{:02X}", reg).into());
            }
            let _ = tx.send(ActorCommand::EcReadByte(reg));
        });
    }

    // Settings, Safe Defaults Reset, Sensors & Task Scheduler callbacks
    {
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        main_window.on_save_settings(move || {
            if let Some(w) = weak.upgrade() {
                let base = LAST_SNAPSHOT.with(|s| s.borrow().config.clone());
                match collect_settings_from_ui(&w, &base) {
                    Ok(patch) => {
                        let _ = tx.send(ActorCommand::UpdateSettings(patch));
                    }
                    Err(msg) => {
                        show_toast_and_balloon(&w, "Invalid Settings Value", &msg, true, 0);
                    }
                }
            }
        });
    }
    {
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        main_window.on_save_toggle_settings(move || {
            if let Some(w) = weak.upgrade() {
                let base = LAST_SNAPSHOT.with(|s| s.borrow().config.clone());
                let patch = collect_toggle_settings_from_ui(&w, &base);
                let _ = tx.send(ActorCommand::UpdateSettings(patch));
            }
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_reset_safe_defaults(move || {
            let _ = tx.send(ActorCommand::ResetSafeDefaults);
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
        main_window.on_set_ui_update_interval(move |ms| {
            let clamped = ms.clamp(100, 5000) as u32;
            let _ = tx.send(ActorCommand::SetUiUpdateInterval(clamped));
        });
    }
    {
        let weak = main_window.as_weak();
        let tx = actor_tx.clone();
        main_window.on_set_ui_update_interval_raw(move |raw| {
            if let Some(w) = weak.upgrade() {
                match parse_ui_update_interval_raw(raw.as_str()) {
                    Ok(ms) => {
                        w.set_ui_update_interval_ms(ms as i32);
                        w.set_ui_update_interval_text(format!("{}", ms).into());
                        let _ = tx.send(ActorCommand::SetUiUpdateInterval(ms));
                    }
                    Err(msg) => {
                        show_toast_and_balloon(&w, "Invalid Update Interval", &msg, true, 0);
                    }
                }
            }
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_toggle_show_all_sensors(move |show_all| {
            let _ = tx.send(ActorCommand::SetShowAllSensors(show_all));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_toggle_advanced_mode(move |enabled| {
            let _ = tx.send(ActorCommand::SetAdvancedMode(enabled));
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

    // Opt-in Auto-Updater & Offline Mode callbacks
    {
        let tx = actor_tx.clone();
        main_window.on_set_network_offline_mode(move |offline| {
            let _ = tx.send(ActorCommand::SetNetworkOfflineMode(offline));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_set_auto_update_interval(move |hours| {
            let cfg = LAST_SNAPSHOT.with(|s| s.borrow().config.clone());
            let mut patch = SettingsUpdate::from_config(&cfg);
            patch.auto_update_interval_hours = hours.max(0) as u32;
            let _ = tx.send(ActorCommand::UpdateSettings(patch));
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_check_for_updates(move || {
            let _ = tx.send(ActorCommand::CheckForUpdates { manual: true });
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_download_and_install_update(move || {
            let _ = tx.send(ActorCommand::DownloadAndInstallUpdate);
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_cancel_update(move || {
            let _ = tx.send(ActorCommand::CancelUpdate);
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_skip_update_version(move |tag| {
            let _ = tx.send(ActorCommand::SkipUpdateVersion(tag.to_string()));
        });
    }
    {
        let weak = main_window.as_weak();
        main_window.on_open_release_notes_url(move |url| {
            if let Some(w) = weak.upgrade() {
                let offline = w.get_network_offline_mode()
                    || LAST_SNAPSHOT.with(|s| s.borrow().config.network_offline_mode);
                if offline {
                    show_toast_and_balloon(
                        &w,
                        "Offline Mode Active",
                        "Opening external links is blocked while Offline Mode is enabled.",
                        true,
                        0,
                    );
                    return;
                }
                if let Err(err) = open_https_url_in_browser(url.as_str()) {
                    show_toast_and_balloon(&w, "Could Not Open Link", &err, true, 0);
                }
            }
        });
    }

    // Help & Manual callbacks (purely in-memory via omenmon_core::manual — zero hardware calls!)
    {
        let weak = main_window.as_weak();
        main_window.on_help_search_changed(move |query| {
            if let Some(w) = weak.upgrade() {
                help_model::update_help_search(&w, query.as_str());
            }
        });
    }
    {
        let weak = main_window.as_weak();
        main_window.on_help_select_topic(move |topic| {
            if let Some(w) = weak.upgrade() {
                help_model::load_help_topic(&w, topic.as_str());
            }
        });
    }
    {
        let weak = main_window.as_weak();
        main_window.on_help_copy_full_manual(move || {
            if let Some(w) = weak.upgrade() {
                match copy_text_to_clipboard(help_model::full_manual_markdown()) {
                    Ok(()) => show_toast_and_balloon(
                        &w,
                        "Manual Copied",
                        "Full OmenMon Markdown manual (18 topics) copied to clipboard.",
                        false,
                        0,
                    ),
                    Err(e) => show_toast_and_balloon(
                        &w,
                        "Clipboard Error",
                        &format!("Could not copy manual: {}", e),
                        true,
                        0,
                    ),
                }
            }
        });
    }

    // AutoCal, AutoDetect, Diagnostics & Clipboard callbacks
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
        main_window.on_run_autodetect(move || {
            let _ = tx.send(ActorCommand::RunAutoDetectUnknownModel);
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_recheck_pawnio(move || {
            let _ = tx.send(ActorCommand::RecheckPawnIo);
        });
    }
    {
        let weak = main_window.as_weak();
        main_window.on_open_pawnio_download(move || {
            if let Some(w) = weak.upgrade() {
                let offline = w.get_network_offline_mode()
                    || LAST_SNAPSHOT.with(|s| s.borrow().config.network_offline_mode);
                if offline {
                    show_toast_and_balloon(
                        &w,
                        "Offline Mode Active",
                        "Opening external links is blocked while Offline Mode is enabled.",
                        true,
                        0,
                    );
                    return;
                }
                if let Err(err) = open_https_url_in_browser(PAWNIO_DOWNLOAD_URL) {
                    show_toast_and_balloon(&w, "Could Not Open Link", &err, true, 0);
                }
            }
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
        main_window.on_browse_save_diag(move || {
            let is_probe = LAST_SNAPSHOT.with(|s| s.borrow().diag_is_probe);
            let default_name = if is_probe {
                "OmenMon-Probe.md"
            } else {
                "OmenMon-Diag.md"
            };
            let dialog_title = if is_probe {
                "Save Hardware Probe Report"
            } else {
                "Save Diagnostic Report"
            };
            let tx_worker = tx.clone();
            spawn_file_dialog_worker(move || {
                if let Some(path) = pick_save_file(
                    None,
                    dialog_title,
                    default_name,
                    "Markdown Report (*.md)",
                    "*.md",
                    "md",
                ) {
                    let _ = tx_worker.send(ActorCommand::SaveCurrentDiagToPath(path));
                }
            });
        });
    }
    {
        let tx = actor_tx.clone();
        main_window.on_save_diag_file(move |path| {
            let _ = tx.send(ActorCommand::SaveCurrentDiagToPath(normalize_user_path(
                path.as_str(),
            )));
        });
    }
    {
        let weak = main_window.as_weak();
        main_window.on_copy_text(move |txt| {
            if let Some(w) = weak.upgrade() {
                if txt.trim().is_empty() {
                    show_toast_and_balloon(
                        &w,
                        "Nothing to Copy",
                        "Generate a report or select content first.",
                        true,
                        0,
                    );
                    return;
                }
                match copy_text_to_clipboard(txt.as_str()) {
                    Ok(()) => show_toast_and_balloon(
                        &w,
                        "Copied to Clipboard",
                        "Content copied cleanly to your clipboard.",
                        false,
                        0,
                    ),
                    Err(e) => show_toast_and_balloon(
                        &w,
                        "Clipboard Error",
                        &format!("Clipboard copy failed: {}", e),
                        true,
                        0,
                    ),
                }
            }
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
                            toggle_main_window(&w, &tx_inner);
                        }
                    });
                }
                IpcCommand::Show => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_inner.upgrade() {
                            let already_visible = WINDOW_VISIBLE.with(|v| *v.borrow());
                            show_main_window(&w, &tx_inner);
                            if already_visible {
                                let _ = tx_inner.send(ActorCommand::EmitNotification {
                                    title: "OmenMon Reborn".into(),
                                    body: "OmenMon GUI is already running.".into(),
                                    is_warning: false,
                                });
                            }
                        }
                    });
                }
                IpcCommand::Hide | IpcCommand::Minimize => {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(w) = weak_inner.upgrade() {
                            hide_main_window(&w, &tx_inner);
                        }
                    });
                }
                IpcCommand::Quit => {
                    let _ = slint::invoke_from_event_loop(request_clean_quit);
                }
                IpcCommand::OmenKey => {
                    let _ = tx_inner.send(ActorCommand::TriggerOmenKey);
                }
                IpcCommand::SetFanMode(mode) => {
                    let _ = slint::invoke_from_event_loop(clear_pending_manual_fan);
                    let _ = tx_inner.send(ActorCommand::SetFanMode(mode));
                }
                IpcCommand::SetFanMax(enable) => {
                    let _ = slint::invoke_from_event_loop(clear_pending_manual_fan);
                    let _ = tx_inner.send(ActorCommand::SetFanMax(enable));
                }
                IpcCommand::Unknown(_) => {}
            }
        })
    };

    if !start_minimized {
        show_main_window(&main_window, &actor_tx);
    } else {
        trim_working_set();
    }

    slint::run_event_loop_until_quit()?;

    // Clean deterministic teardown (restores fans via actor.shutdown()!)
    ipc_server.stop();
    actor.shutdown();
    SHUTDOWN_COMPLETE.store(true, Ordering::Release);
    power_listener.stop();
    BALLOON_NOTIFIER.with(|cell| {
        *cell.borrow_mut() = None;
    });
    TRAY_HANDLE.with(|cell| {
        *cell.borrow_mut() = None;
    });

    // Clean self-update restart: release single-instance mutex BEFORE spawning updated binary.
    if let Some(relaunch_exe) = PENDING_UPDATE_RELAUNCH.with(|cell| cell.borrow_mut().take()) {
        drop(instance_lock.take());
        let mut cmd = std::process::Command::new(&relaunch_exe);
        if start_minimized {
            cmd.arg("--minimize");
        }
        if let Err(e) = cmd.spawn() {
            tracing::error!(
                "Failed to relaunch updated executable '{}': {}",
                relaunch_exe.display(),
                e
            );
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use slint::PhysicalSize;
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Platform, PlatformError, WindowAdapter};

    struct BinTestPlatform;
    impl Platform for BinTestPlatform {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            let sw = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
            sw.set_size(PhysicalSize::new(1100, 720));
            Ok(sw)
        }
    }

    fn create_test_window() -> MainWindow {
        let _ = slint::platform::set_platform(Box::new(BinTestPlatform));
        MainWindow::new().expect("Create headless MainWindow")
    }

    #[test]
    fn test_parse_start_flags_supports_minimize_toggle_and_run_gui() {
        assert_eq!(
            parse_start_flags(&["omenmon-gui.exe".into()]),
            (false, false)
        );
        assert_eq!(
            parse_start_flags(&["omenmon-gui.exe".into(), "--minimize".into()]),
            (true, false)
        );
        assert_eq!(
            parse_start_flags(&["omenmon-gui.exe".into(), "-Run".into(), "Gui".into()]),
            (true, false)
        );
        assert_eq!(
            parse_start_flags(&["omenmon-gui.exe".into(), "--toggle".into()]),
            (false, true)
        );
    }

    #[test]
    fn test_curve_drag_index_locking_and_in_place_vec_model_mutation() {
        let w = create_test_window();
        let mut st = CurveEditorState {
            programs: vec![FanProgramConfig {
                name: "Power".into(),
                fan_mode: FanMode::Performance,
                gpu_power: GpuPowerLevel::Maximum,
                levels: vec![
                    FanProgramLevelConfig {
                        temperature: 0,
                        cpu_level: 10,
                        gpu_level: 10,
                    },
                    FanProgramLevelConfig {
                        temperature: 45,
                        cpu_level: 20,
                        gpu_level: 20,
                    },
                    FanProgramLevelConfig {
                        temperature: 75,
                        cpu_level: 40,
                        gpu_level: 40,
                    },
                    FanProgramLevelConfig {
                        temperature: 85,
                        cpu_level: 50,
                        gpu_level: 50,
                    },
                ],
            }],
            ..Default::default()
        };
        st.select("Power", &w);

        // Capture pointer to underlying VecModel<CurvePointItem>
        let model_before = w.get_curve_points();
        let ptr_before = model_before
            .as_any()
            .downcast_ref::<VecModel<CurvePointItem>>()
            .expect("VecModel") as *const VecModel<CurvePointItem>;

        // Down near 45°C (index 1) -> locks dragging_idx = Some(1)
        st.begin_drag(false, 46, 33, 55, &w);
        assert_eq!(st.dragging_idx, Some(1));
        assert_eq!(st.points[1].cpu_level, 33);

        // Move far right to 78°C (closer to index 2) -> MUST still update index 1, NOT jump to index 2!
        st.drag_canvas(false, 78, 42, 55, &w);
        assert_eq!(st.dragging_idx, Some(1));
        assert_eq!(st.points[1].cpu_level, 42);
        assert_eq!(st.points[2].cpu_level, 40);

        // Underlying VecModel instance was mutated in place (same pointer!)
        let model_after = w.get_curve_points();
        let ptr_after = model_after
            .as_any()
            .downcast_ref::<VecModel<CurvePointItem>>()
            .expect("VecModel") as *const VecModel<CurvePointItem>;
        assert_eq!(ptr_before, ptr_after);
        assert_eq!(model_after.row_data(1).unwrap().cpu, 42);

        st.end_drag();
        assert_eq!(st.dragging_idx, None);
    }

    #[test]
    fn test_curve_sync_from_snapshot_refreshes_same_name_import_when_clean() {
        let w = create_test_window();
        let mut st = CurveEditorState::default();
        let mut snap = MonitorSnapshot {
            fan_programs: vec![FanProgramConfig {
                name: "Power".into(),
                fan_mode: FanMode::Performance,
                gpu_power: GpuPowerLevel::Maximum,
                levels: vec![
                    FanProgramLevelConfig {
                        temperature: 0,
                        cpu_level: 12,
                        gpu_level: 12,
                    },
                    FanProgramLevelConfig {
                        temperature: 70,
                        cpu_level: 40,
                        gpu_level: 40,
                    },
                ],
            }],
            ..Default::default()
        };
        st.sync_from_snapshot(&snap, &w);
        assert_eq!(st.points.len(), 2);
        assert_eq!(st.points[1].cpu_level, 40);

        // Simulate importing a profile with the SAME name ("Power") and new levels/mode while clean
        snap.fan_programs = vec![FanProgramConfig {
            name: "Power".into(),
            fan_mode: FanMode::Cool,
            gpu_power: GpuPowerLevel::Minimum,
            levels: vec![
                FanProgramLevelConfig {
                    temperature: 0,
                    cpu_level: 5,
                    gpu_level: 5,
                },
                FanProgramLevelConfig {
                    temperature: 60,
                    cpu_level: 25,
                    gpu_level: 25,
                },
                FanProgramLevelConfig {
                    temperature: 80,
                    cpu_level: 50,
                    gpu_level: 50,
                },
            ],
        }];
        w.set_curve_dirty(false);
        st.sync_from_snapshot(&snap, &w);
        assert_eq!(st.points.len(), 3);
        assert_eq!(st.points[1].cpu_level, 25);
        assert_eq!(w.get_editing_fan_mode().as_str(), "Cool");
        assert_eq!(w.get_editing_gpu_power().as_str(), "Minimum");

        // When curve_dirty == true, snapshot sync must NOT clobber unsaved user edits
        w.set_curve_dirty(true);
        snap.fan_programs[0].levels[1].cpu_level = 99;
        st.sync_from_snapshot(&snap, &w);
        assert_eq!(st.points[1].cpu_level, 25);
    }

    #[test]
    fn test_in_place_vec_model_and_string_list_stability_and_prepopulate() {
        let w = create_test_window();
        let cfg = AppConfig {
            temperature_use_fahrenheit: true,
            gui_stay_on_top: true,
            thermal_panic_enabled: true,
            auto_config: true,
            ..Default::default()
        };

        let cs = RefCell::new(CurveEditorState::default());
        prepopulate_window_from_config(&w, true, &cfg, &cs);
        assert!(w.get_is_admin());
        assert_eq!(w.get_status_message().as_str(), "Connecting hardware...");
        assert!(w.get_use_fahrenheit());
        assert_eq!(w.get_temp_unit().as_str(), "°F");
        assert!(w.get_stay_on_top());
        assert!(w.get_thermal_panic_enabled());
        assert!(w.get_auto_config());
        assert!(w.get_fan_program_names().row_count() > 0);
        assert!(w.get_color_preset_names().row_count() > 0);
        assert!(w.get_curve_points().row_count() > 0);

        // sync_string_list_model keeps identical model instance when strings unchanged
        let prog_names: Vec<String> = cfg.fan_programs.keys().cloned().collect();
        let prog_rc_before = w.get_fan_program_names();
        let prog_ptr_before = prog_rc_before
            .as_any()
            .downcast_ref::<VecModel<SharedString>>()
            .unwrap() as *const VecModel<SharedString>;
        sync_string_list_model(&w.get_fan_program_names(), &prog_names, |m| {
            w.set_fan_program_names(m);
        });
        let prog_rc_after = w.get_fan_program_names();
        let prog_ptr_after = prog_rc_after
            .as_any()
            .downcast_ref::<VecModel<SharedString>>()
            .unwrap() as *const VecModel<SharedString>;
        assert_eq!(prog_ptr_before, prog_ptr_after);

        // update_vec_model mutates SensorItem in place without rebuilding VecModel
        let s1 = vec![SensorItem {
            name: "CPUT".into(),
            friendly_name: "CPU".into(),
            source: "EC".into(),
            reg_hex: "0x57".into(),
            temp_str: "50°C".into(),
            use_flag: true,
            hot: false,
        }];
        update_vec_model(&w.get_sensors(), s1, |m| w.set_sensors(m));
        let sensor_rc_before = w.get_sensors();
        let sensor_ptr_before = sensor_rc_before
            .as_any()
            .downcast_ref::<VecModel<SensorItem>>()
            .unwrap() as *const VecModel<SensorItem>;

        let s2 = vec![SensorItem {
            name: "CPUT".into(),
            friendly_name: "CPU".into(),
            source: "EC".into(),
            reg_hex: "0x57".into(),
            temp_str: "64°C".into(),
            use_flag: true,
            hot: false,
        }];
        update_vec_model(&w.get_sensors(), s2, |m| w.set_sensors(m));
        let sensor_rc_after = w.get_sensors();
        let sensor_ptr_after = sensor_rc_after
            .as_any()
            .downcast_ref::<VecModel<SensorItem>>()
            .unwrap() as *const VecModel<SensorItem>;
        assert_eq!(sensor_ptr_before, sensor_ptr_after);
        assert_eq!(
            sensor_rc_after.row_data(0).unwrap().temp_str.as_str(),
            "64°C"
        );
    }

    #[test]
    fn test_build_sparkline_paths_bounds_and_short_input() {
        assert_eq!(
            build_sparkline_paths(&[], 20.0, 100.0, 200.0, 30.0),
            (String::new(), String::new())
        );
        assert_eq!(
            build_sparkline_paths(&[55], 20.0, 100.0, 200.0, 30.0),
            (String::new(), String::new())
        );

        let (line, fill) = build_sparkline_paths(&[20, 60, 100], 20.0, 100.0, 400.0, 30.0);
        assert!(line.starts_with("M 0.0 28.0"));
        assert!(line.contains("L 200.0 15.0"));
        assert!(line.ends_with("L 400.0 2.0"));
        assert!(fill.starts_with(&line));
        assert!(fill.ends_with("L 400.0 30.0 L 0.0 30.0 Z"));
    }

    #[test]
    fn test_settings_validation_toggle_isolation_and_fahrenheit_conversion() {
        let w = create_test_window();
        let base = AppConfig::code_defaults();
        let cs = RefCell::new(CurveEditorState::default());
        prepopulate_window_from_config(&w, true, &base, &cs);

        // Invalid numeric field fails explicit validation without silently accepting
        w.set_battery_glitch_drop_pct("abc".into());
        assert!(collect_settings_from_ui(&w, &base).is_err());

        // Toggle-only save preserves base numeric fields even while numeric text input is half-typed
        w.set_stay_on_top(true);
        let toggle_patch = collect_toggle_settings_from_ui(&w, &base);
        assert!(toggle_patch.gui_stay_on_top);
        assert_eq!(
            toggle_patch.battery_glitch_drop_percent,
            base.battery_glitch_drop_percent
        );

        // Restore valid inputs & test Fahrenheit conversion of Thermal Panic trigger & hysteresis
        w.set_battery_glitch_drop_pct("30".into());
        w.set_use_fahrenheit(true);
        w.set_thermal_panic_temp("194".into()); // 90 °C
        w.set_thermal_panic_hyst("9".into()); // 5 °C delta
        let patch = collect_settings_from_ui(&w, &base).expect("valid Fahrenheit settings");
        assert_eq!(patch.thermal_panic_temperature, 90);
        assert_eq!(patch.thermal_panic_hysteresis, 5);

        // Explicit UI update interval parser
        assert_eq!(parse_ui_update_interval_raw("250"), Ok(250));
        assert!(parse_ui_update_interval_raw("50").is_err());
        assert!(parse_ui_update_interval_raw("9999").is_err());
        assert!(parse_ui_update_interval_raw("fast").is_err());
    }

    #[test]
    fn test_apply_snapshot_resyncs_optimistic_toggles_rgb_and_history_sparklines() {
        let w = create_test_window();
        let cs = Rc::new(RefCell::new(CurveEditorState::default()));
        let (tx, _rx) = mpsc::channel();

        let mut snap = MonitorSnapshot {
            memory_xmp_enabled: false,
            memory_xmp_supported: true,
            backlight_enabled: true,
            fan_countdown_secs: Some(180),
            adapter_status: AdapterStatus::MeetsRequirement,
            throttling: Throttling::On,
            history_seq: 1,
            cpu_temp_history: vec![50, 55, 62, 68],
            gpu_temp_history: vec![44, 48, 52, 56],
            cpu_rpm_history: vec![2000, 2600, 3100, 3400],
            gpu_rpm_history: vec![2100, 2700, 3200, 3600],
            rgb_sync_seq: 1,
            ..Default::default()
        };
        snap.tasks.gui_enabled = false;

        apply_snapshot_to_ui(&w, None, &snap, &cs, &tx);
        assert_eq!(w.get_fan_countdown_secs(), 180);
        assert_eq!(w.get_adapter_status_str().as_str(), "AC OK");
        assert!(w.get_adapter_ok());
        assert!(w.get_throttling_active());
        assert!(w.get_memory_xmp_supported());
        assert!(w.get_cpu_temp_spark_line().starts_with("M "));
        assert!(w.get_cpu_rpm_spark_fill().ends_with(" Z"));

        // Simulate optimistic UI toggles that failed in backend (snapshot stays unchanged)
        w.set_memory_xmp_enabled(true);
        w.set_backlight_enabled(false);
        w.set_task_gui_enabled(true);
        w.set_hex_dirty(true);
        w.set_hex_input("BADHEX".into());

        let prev = snap.clone();
        snap.rgb_sync_seq = 2; // Actor bumped rgb_sync_seq on RGB error
        apply_snapshot_to_ui(&w, Some(&prev), &snap, &cs, &tx);

        assert!(!w.get_memory_xmp_enabled(), "Failed XMP toggle must revert");
        assert!(
            w.get_backlight_enabled(),
            "Failed backlight toggle must revert"
        );
        assert!(!w.get_task_gui_enabled(), "Failed task toggle must revert");
        assert!(!w.get_hex_dirty(), "rgb_sync_seq bump must clear hex_dirty");
        assert_eq!(
            w.get_hex_input().as_str(),
            format_color_table_hex(&snap.color_table)
        );
    }

    #[test]
    fn test_default_export_and_diag_paths_resolve_to_absolute_app_dir() {
        let w = create_test_window();
        // Raw Slint defaults start relative
        assert!(Path::new(w.get_profile_xml_path().as_str()).is_relative());
        assert!(Path::new(w.get_diag_save_path().as_str()).is_relative());

        let cfg = AppConfig::code_defaults();
        let cs = RefCell::new(CurveEditorState::default());
        prepopulate_window_from_config(&w, true, &cfg, &cs);

        let app_dir = default_app_data_dir();
        let profile_path = PathBuf::from(w.get_profile_xml_path().as_str());
        let diag_path = PathBuf::from(w.get_diag_save_path().as_str());
        assert!(
            profile_path.is_absolute(),
            "profile-xml-path must be initialized as absolute: {:?}",
            profile_path
        );
        assert!(
            diag_path.is_absolute(),
            "diag-save-path must be initialized as absolute: {:?}",
            diag_path
        );
        assert_eq!(profile_path.parent(), Some(app_dir.as_path()));
        assert_eq!(diag_path.parent(), Some(app_dir.as_path()));
        assert_eq!(
            profile_path.file_name().and_then(|s| s.to_str()),
            Some("OmenMonFanProfile.xml")
        );
        assert_eq!(
            diag_path.file_name().and_then(|s| s.to_str()),
            Some("OmenMon-Diag.md")
        );

        // Already-absolute custom paths are preserved untouched
        let custom_dir = app_dir.join("custom_sub");
        let custom_profile = custom_dir.join("MyCurve.xml");
        w.set_profile_xml_path(custom_profile.to_string_lossy().into_owned().into());
        init_default_ui_paths(&w, &app_dir);
        assert_eq!(
            PathBuf::from(w.get_profile_xml_path().as_str()),
            custom_profile
        );
    }

    #[test]
    fn test_dynamic_fan_rpm_scale_headroom_and_refresh_rate_model_sync() {
        // Default 55-level ceiling -> 5500 RPM nominal scale
        let mut snap = MonitorSnapshot {
            fan_writable_ceiling: 55,
            cpu_rpm: 3300,
            gpu_rpm: 3850,
            available_refresh_rates: vec![60, 144, 165, 240],
            ..Default::default()
        };
        assert_eq!(compute_fan_rpm_scale(&snap), 5500);

        // 45-level laptop ceiling -> 4500 RPM scale so 4500 RPM fans read 100% rather than 75%
        snap.fan_writable_ceiling = 45;
        snap.cpu_rpm = 4400;
        snap.gpu_rpm = 4200;
        assert_eq!(compute_fan_rpm_scale(&snap), 4500);

        // High-RPM fan (>6000 RPM) expands headroom cleanly in 500 RPM steps (zero clipping!)
        snap.fan_writable_ceiling = 55;
        snap.cpu_rpm = 6800;
        snap.gpu_rpm = 6100;
        assert_eq!(compute_fan_rpm_scale(&snap), 7000);

        // Zero-ceiling safety floor (>= 1, zero div-by-zero)
        let zero_snap = MonitorSnapshot {
            fan_writable_ceiling: 0,
            cpu_rpm: 0,
            gpu_rpm: 0,
            ..Default::default()
        };
        assert!(compute_fan_rpm_scale(&zero_snap) >= 1);

        // Verify UI synchronization pushes dynamic progress, scale, and available refresh rates
        let w = create_test_window();
        let cs = Rc::new(RefCell::new(CurveEditorState::default()));
        let (tx, _rx) = mpsc::channel();
        apply_snapshot_to_ui(&w, None, &snap, &cs, &tx);

        assert_eq!(w.get_fan_rpm_scale(), 7000);
        assert!((w.get_cpu_rpm_progress() - (6800.0 / 7000.0)).abs() < 0.001);
        assert!((w.get_gpu_rpm_progress() - (6100.0 / 7000.0)).abs() < 0.001);
        assert!(w.get_cpu_rpm_progress() < 1.0);
        assert_eq!(w.get_available_refresh_rates().row_count(), 4);
        assert_eq!(w.get_available_refresh_rates().row_data(0), Some(60));
        assert_eq!(w.get_available_refresh_rates().row_data(3), Some(240));
    }

    #[test]
    fn test_update_properties_offline_sync_and_relaunch_handoff() {
        let w = create_test_window();
        let cs = Rc::new(RefCell::new(CurveEditorState::default()));
        let (tx, _rx) = mpsc::channel();

        let cfg = AppConfig {
            network_offline_mode: false,
            auto_update_enabled: true,
            auto_update_interval_hours: 168,
            auto_update_include_prerelease: true,
            ..AppConfig::code_defaults()
        };
        prepopulate_window_from_config(&w, true, &cfg, &cs);
        assert!(!w.get_network_offline_mode());
        assert!(w.get_auto_update_enabled());
        assert_eq!(w.get_auto_update_interval_hours(), 168);
        assert!(w.get_auto_update_include_prerelease());

        // Toggle collection preserves all 4 updater/offline fields
        w.set_network_offline_mode(true);
        w.set_auto_update_interval_hours(0);
        let patch = collect_toggle_settings_from_ui(&w, &cfg);
        assert!(patch.network_offline_mode);
        assert!(patch.auto_update_enabled);
        assert_eq!(patch.auto_update_interval_hours, 0);
        assert!(patch.auto_update_include_prerelease);

        // Snapshot update sync populates all 15 properties & stages relaunch_exe on ready_to_restart
        PENDING_UPDATE_RELAUNCH.with(|c| *c.borrow_mut() = None);
        LAST_UPDATE_SEQ.with(|c| *c.borrow_mut() = 0);
        let mut snap = MonitorSnapshot {
            update_seq: 10,
            update: omenmon_gui::state::UpdateUiState {
                available_tag: "v2.1.0".into(),
                available_version: "v2.1.0".into(),
                available_prerelease: true,
                release_notes: "Release notes body".into(),
                release_html_url: "https://github.com/seakyy/OmenMon-Reborn/releases/tag/v2.1.0"
                    .into(),
                status_text: "Update v2.1.0 available!".into(),
                download_percent: 55,
                downloading: true,
                ..Default::default()
            },
            ..Default::default()
        };
        apply_snapshot_to_ui(&w, None, &snap, &cs, &tx);

        assert!(w.get_update_available());
        assert_eq!(w.get_update_available_tag().as_str(), "v2.1.0");
        assert_eq!(w.get_update_available_version().as_str(), "v2.1.0");
        assert!(w.get_update_available_prerelease());
        assert_eq!(w.get_update_release_notes().as_str(), "Release notes body");
        assert_eq!(w.get_update_download_percent(), 55);
        assert!(w.get_update_downloading());

        // Ready-to-restart snapshot populates PENDING_UPDATE_RELAUNCH
        let prev = snap.clone();
        snap.update_seq = 11;
        snap.update.downloading = false;
        snap.update.download_percent = 100;
        snap.update.ready_to_restart = true;
        snap.update.relaunch_exe = Some(PathBuf::from(r"C:\Temp\omenmon-gui.exe"));
        apply_snapshot_to_ui(&w, Some(&prev), &snap, &cs, &tx);

        let relaunch = PENDING_UPDATE_RELAUNCH.with(|c| c.borrow_mut().take());
        assert_eq!(relaunch, Some(PathBuf::from(r"C:\Temp\omenmon-gui.exe")));
    }

    #[test]
    fn test_parse_cli_action_version_help_and_run_flags() {
        let to_args =
            |slice: &[&str]| -> Vec<String> { slice.iter().map(|s| (*s).to_string()).collect() };
        assert_eq!(
            parse_cli_action(&to_args(&["omenmon-gui.exe", "--version"])),
            GuiCliAction::Version
        );
        assert_eq!(
            parse_cli_action(&to_args(&["omenmon-gui.exe", "-V"])),
            GuiCliAction::Version
        );
        assert_eq!(
            parse_cli_action(&to_args(&["omenmon-gui.exe", "--help"])),
            GuiCliAction::Help
        );
        assert_eq!(
            parse_cli_action(&to_args(&["omenmon-gui.exe", "-h"])),
            GuiCliAction::Help
        );
        assert_eq!(
            parse_cli_action(&to_args(&["omenmon-gui.exe", "/?"])),
            GuiCliAction::Help
        );
        assert_eq!(
            parse_cli_action(&to_args(&["omenmon-gui.exe", "--minimize", "--toggle"])),
            GuiCliAction::Run {
                start_minimized: true,
                toggle_flag: true,
            }
        );
        assert_eq!(
            parse_cli_action(&to_args(&["omenmon-gui.exe", "-Run", "Gui"])),
            GuiCliAction::Run {
                start_minimized: true,
                toggle_flag: false,
            }
        );
        let ver = format_gui_version_text();
        assert!(
            ver.contains(env!("CARGO_PKG_VERSION")),
            "version text must contain CARGO_PKG_VERSION: {}",
            ver
        );
        let help = format_gui_help_text();
        assert!(help.contains("--version"));
        assert!(help.contains("--minimize"));
        assert!(help.contains("GPL-3.0-only"));
    }

    #[test]
    fn test_settings_validation_rejects_inverted_refresh_rates_and_empty_custom_cmd() {
        let w = create_test_window();
        let base = AppConfig::code_defaults();
        let cs = RefCell::new(CurveEditorState::default());
        prepopulate_window_from_config(&w, true, &base, &cs);

        // Inverted refresh rate presets (High < Low) must be rejected
        w.set_preset_refresh_high_str("60".into());
        w.set_preset_refresh_low_str("144".into());
        let err = collect_settings_from_ui(&w, &base)
            .expect_err("High Hz < Low Hz must fail settings validation");
        assert!(
            err.contains("High"),
            "error should describe refresh rate ordering: {}",
            err
        );

        // Restoring valid ordering succeeds
        w.set_preset_refresh_high_str("144".into());
        w.set_preset_refresh_low_str("60".into());
        assert!(collect_settings_from_ui(&w, &base).is_ok());

        // Custom OMEN Key App enabled with blank command must be rejected
        w.set_key_custom_action_enabled(true);
        w.set_key_custom_action_exec_cmd("   ".into());
        let cmd_err = collect_settings_from_ui(&w, &base)
            .expect_err("Custom App enabled with empty command must fail validation");
        assert!(
            cmd_err.contains("executable"),
            "error should describe missing custom executable: {}",
            cmd_err
        );

        // Providing a non-empty command succeeds
        w.set_key_custom_action_exec_cmd("notepad.exe".into());
        let ok = collect_settings_from_ui(&w, &base).expect("valid custom app command");
        assert_eq!(ok.key_custom_action_exec_cmd, "notepad.exe");
    }
}
