#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ipc;
mod state;
mod tray;

use ipc::{IpcCommand, IpcServer};
use state::HardwareManager;
use std::sync::Arc;
use tray::{SystemTray, TrayAction};
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, IsWindowVisible, SetForegroundWindow, ShowWindow, SW_HIDE, SW_RESTORE, SW_SHOW,
};

slint::include_modules!();

const WINDOW_TITLE: &windows::core::PCWSTR = &w!("OmenMon Reborn v2.0.0");

fn get_main_hwnd() -> Option<HWND> {
    unsafe {
        if let Ok(hwnd) = FindWindowW(None, *WINDOW_TITLE) {
            if hwnd.0 as usize != 0 {
                return Some(hwnd);
            }
        }
        None
    }
}

fn hide_to_tray() {
    if let Some(hwnd) = get_main_hwnd() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

fn show_from_tray() {
    if let Some(hwnd) = get_main_hwnd() {
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

fn toggle_tray_window() {
    if let Some(hwnd) = get_main_hwnd() {
        unsafe {
            if IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_HIDE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

fn send_ipc_command_and_exit(cmd_str: &str) -> bool {
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(r"\\.\pipe\OmenMon_GUI_IPC")
    {
        let msg = format!("{}\n", cmd_str);
        let _ = file.write_all(msg.as_bytes());
        true
    } else {
        false
    }
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .init();

    let args: Vec<String> = std::env::args().collect();
    let start_minimized = args.iter().any(|a| a == "--minimize" || a == "-m");
    let toggle_flag = args.iter().any(|a| a == "--toggle" || a == "-t");

    // Check single-instance mutex
    let mutex_name = w!(r"Global\OmenMon_GUI_Mutex");
    let mutex = unsafe { CreateMutexW(None, false, mutex_name) }?;
    let already_running = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;

    if already_running {
        let cmd = if toggle_flag {
            "toggle"
        } else if start_minimized {
            "minimize"
        } else {
            "show"
        };

        if send_ipc_command_and_exit(cmd) {
            println!("OmenMon GUI is already running. Dispatched command: {}", cmd);
            return Ok(());
        }
    }

    // Initialize UI Window FIRST so winit initializes STA/OLE on main thread
    let main_window = MainWindow::new()?;

    // Initialize core hardware manager on dedicated MTA background thread
    let hw = HardwareManager::new();

    // Set initial hardware properties
    main_window.set_product_name(hw.product_name.clone().into());
    main_window.set_board_id("Detecting...".into());
    main_window.set_is_admin(false);

    // Initialize System Tray
    let tray = Arc::new(SystemTray::new()?);

    // Bind UI Callbacks
    {
        let hw_clone = hw.clone();
        main_window.on_set_fan_mode(move |mode| {
            let _ = hw_clone.set_fan_mode(mode.as_str());
        });
    }

    {
        let hw_clone = hw.clone();
        let weak = main_window.as_weak();
        main_window.on_toggle_fan_max(move || {
            if let Ok(state) = hw_clone.toggle_fan_max() {
                if let Some(w) = weak.upgrade() {
                    w.set_is_fan_max(state);
                }
            }
        });
    }

    {
        let hw_clone = hw.clone();
        main_window.on_set_fan_level(move |lvl| {
            let _ = hw_clone.set_fan_level(lvl as u8);
        });
    }

    {
        let hw_clone = hw.clone();
        main_window.on_apply_power_limits(move |pl1, pl4| {
            let _ = hw_clone.apply_power_limits(pl1 as u8, pl4 as u8);
        });
    }

    {
        let hw_clone = hw.clone();
        main_window.on_set_gpu_mode(move |mode| {
            let _ = hw_clone.set_gpu_mode(mode.as_str());
        });
    }

    {
        let hw_clone = hw.clone();
        main_window.on_apply_lighting(move |zone, col, enabled, _brightness| {
            let _ = hw_clone.apply_lighting(zone, col.red(), col.green(), col.blue(), enabled);
        });
    }

    main_window.on_minimize_window(move || {
        hide_to_tray();
    });

    {
        let weak = main_window.as_weak();
        main_window.on_close_window(move || {
            if let Some(w) = weak.upgrade() {
                if w.get_minimize_to_tray_on_close() {
                    hide_to_tray();
                } else {
                    let _ = slint::quit_event_loop();
                }
            }
        });
    }

    {
        let hw_clone = hw.clone();
        main_window.on_apply_fan_curve(move |p1, p2, p3, p4, p5| {
            tracing::info!(
                "Applying fan curve setpoints: {}%, {}%, {}%, {}%, {}%",
                p1,
                p2,
                p3,
                p4,
                p5
            );
            let _ = hw_clone.set_fan_level(p3 as u8);
        });
    }

    main_window.on_set_guard_setting(move |guard_name, enabled| {
        tracing::info!("Setting guard {} -> {}", guard_name, enabled);
    });

    // Start IPC Listener Thread
    {
        let weak = main_window.as_weak();
        let hw_clone = hw.clone();

        let _ipc_server = IpcServer::start(move |cmd| {
            let weak_inner = weak.clone();
            let hw_inner = hw_clone.clone();

            let _ = slint::invoke_from_event_loop(move || match cmd {
                IpcCommand::Toggle => {
                    toggle_tray_window();
                }
                IpcCommand::Show => {
                    show_from_tray();
                }
                IpcCommand::Hide | IpcCommand::Minimize => {
                    hide_to_tray();
                }
                IpcCommand::Quit => {
                    let _ = slint::quit_event_loop();
                }
                IpcCommand::SetFanMode(mode) => {
                    let _ = hw_inner.set_fan_mode(&mode);
                    if let Some(w) = weak_inner.upgrade() {
                        w.set_current_fan_mode(mode.into());
                    }
                }
                IpcCommand::SetFanMax(enable) => {
                    if let Ok(mut max_lock) = hw_inner.fan_max_active.lock() {
                        *max_lock = enable;
                    }
                    if let Ok(lock) = hw_inner.platform.lock() {
                        if let Some(ref p) = *lock {
                            let _ = p.set_max_fan(enable);
                        }
                    }
                    if let Some(w) = weak_inner.upgrade() {
                        w.set_is_fan_max(enable);
                    }
                }
                IpcCommand::Unknown(u) => {
                    tracing::warn!("Unknown IPC command received: {}", u);
                }
            });
        });
    }

    // Hardware Sensor Polling & System Tray Event Loop Timer (1000ms)
    let poller_timer = slint::Timer::default();
    {
        let weak = main_window.as_weak();
        let hw_clone = hw.clone();
        let tray_clone = tray.clone();

        poller_timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(1000),
            move || {
                // 1. Poll hardware
                let stats = hw_clone.poll_hardware();

                // 2. Update UI properties
                if let Some(w) = weak.upgrade() {
                    w.set_cpu_temp_str(format!("{}", stats.cpu_temp).into());
                    w.set_cpu_temp_progress((stats.cpu_temp as f32) / 100.0);
                    w.set_gpu_temp_str(format!("{}", stats.gpu_temp).into());
                    w.set_gpu_temp_progress((stats.gpu_temp as f32) / 100.0);
                    w.set_cpu_rpm_str(format!("{}", stats.cpu_rpm).into());
                    w.set_cpu_rpm_progress((stats.cpu_rpm as f32) / 6000.0);
                    w.set_gpu_rpm_str(format!("{}", stats.gpu_rpm).into());
                    w.set_gpu_rpm_progress((stats.gpu_rpm as f32) / 6000.0);
                    w.set_current_fan_mode(stats.fan_mode.into());
                    w.set_is_fan_max(stats.is_fan_max);
                    w.set_power_source(stats.power_source.into());
                    w.set_board_id(stats.board_id.into());
                    w.set_is_admin(stats.is_admin);
                }

                // 3. Update Tray Tooltip
                let tooltip = format!(
                    "OmenMon: CPU {}°C | GPU {}°C | Fan {} RPM",
                    stats.cpu_temp, stats.gpu_temp, stats.cpu_rpm
                );
                tray_clone.set_tooltip(&tooltip);

                // 4. Poll Tray Events
                let weak_for_tray = weak.clone();
                let hw_for_tray = hw_clone.clone();

                tray_clone.poll_events(move |action| match action {
                    TrayAction::ToggleWindow => {
                        toggle_tray_window();
                    }
                    TrayAction::ShowWindow => {
                        show_from_tray();
                    }
                    TrayAction::SetFanMode(mode) => {
                        let _ = hw_for_tray.set_fan_mode(&mode);
                        if let Some(w) = weak_for_tray.upgrade() {
                            w.set_current_fan_mode(mode.into());
                        }
                    }
                    TrayAction::ToggleFanMax => {
                        if let Ok(state) = hw_for_tray.toggle_fan_max() {
                            if let Some(w) = weak_for_tray.upgrade() {
                                w.set_is_fan_max(state);
                            }
                        }
                    }
                    TrayAction::ToggleBacklight => {
                        let _ = hw_for_tray.apply_lighting(0, 255, 42, 95, true);
                    }
                    TrayAction::Exit => {
                        let _ = slint::quit_event_loop();
                    }
                });
            },
        );
    }

    main_window.show()?;

    if start_minimized {
        hide_to_tray();
    }

    slint::run_event_loop()?;

    unsafe { CloseHandle(mutex)? };

    Ok(())
}
