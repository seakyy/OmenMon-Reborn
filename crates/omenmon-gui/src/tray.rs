use crate::state::MonitorSnapshot;
use crate::tray_icon_gen::{build_tray_icon, celsius_to_fahrenheit};
use muda::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use omenmon_core::config::AppConfig;
use std::collections::HashMap;
use std::sync::Arc;
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// High-level actions dispatched immediately by `TrayIconEvent` and `MenuEvent` handlers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    ToggleWindow,
    ShowWindow,
    SetFanMode(String),
    RunFanProgram(String),
    StopFanProgram,
    ToggleFanMax,
    ToggleFanOff,
    SetGpuMode(String),
    SetGpuPower(String),
    ToggleBacklight,
    ApplyColorPreset(String),
    ToggleSetting(TraySettingToggle),
    OpenAutoCal,
    CopyDiagnostics,
    OpenContributeHwData,
    OpenAbout,
    Exit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraySettingToggle {
    DynamicIcon,
    DynamicIconBg,
    Fahrenheit,
    StayOnTop,
    AutoConfig,
    ThermalPanic,
    BatteryGlitchGuard,
    AcFlickerGuard,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IconRenderKey {
    temp_c: u8,
    use_fahrenheit: bool,
    dynamic_enabled: bool,
    has_background: bool,
}

/// Event-driven Windows system tray controller with full C# parity menu, `CheckMenuItem`
/// state synchronization, and dynamic `IoMon.ttf` temperature badge updates.
///
/// Must live on the main STA UI thread (never wrapped in `Arc`).
pub struct SystemTray {
    tray_icon: TrayIcon,
    _menu: Menu,

    // Synchronized check items
    chk_mode_default: CheckMenuItem,
    chk_mode_perf: CheckMenuItem,
    chk_mode_cool: CheckMenuItem,
    chk_mode_quiet: CheckMenuItem,
    chk_programs: Vec<(String, CheckMenuItem)>,
    chk_fan_max: CheckMenuItem,
    chk_fan_off: CheckMenuItem,

    chk_gpu_hybrid: CheckMenuItem,
    chk_gpu_discrete: CheckMenuItem,
    chk_gpu_optimus: CheckMenuItem,
    chk_gpu_pwr_max: CheckMenuItem,
    chk_gpu_pwr_med: CheckMenuItem,
    chk_gpu_pwr_min: CheckMenuItem,

    chk_backlight: CheckMenuItem,

    chk_set_dyn_icon: CheckMenuItem,
    chk_set_dyn_bg: CheckMenuItem,
    chk_set_fahrenheit: CheckMenuItem,
    chk_set_stay_on_top: CheckMenuItem,
    chk_set_auto_config: CheckMenuItem,
    chk_set_thermal_panic: CheckMenuItem,
    chk_set_glitch_guard: CheckMenuItem,
    chk_set_flicker_guard: CheckMenuItem,

    last_icon_key: Option<IconRenderKey>,
    last_tooltip: String,
}

impl SystemTray {
    /// Creates the system tray icon & full parity menu and registers immediate OS event handlers
    /// via `TrayIconEvent::set_event_handler` and `MenuEvent::set_event_handler` (zero polling).
    pub fn new<F>(config: &AppConfig, on_action: F) -> anyhow::Result<Self>
    where
        F: Fn(TrayAction) + Send + Sync + 'static,
    {
        let menu = Menu::new();
        let mut action_map: HashMap<MenuId, TrayAction> = HashMap::new();

        let item_toggle = MenuItem::new("Show / Hide OmenMon", true, None);
        action_map.insert(item_toggle.id().clone(), TrayAction::ToggleWindow);

        // --- Fan Modes submenu ---
        let chk_mode_default = CheckMenuItem::new("Default / Auto", true, true, None);
        let chk_mode_perf = CheckMenuItem::new("Performance", true, false, None);
        let chk_mode_cool = CheckMenuItem::new("Cool", true, false, None);
        let chk_mode_quiet = CheckMenuItem::new("Quiet / Eco", true, false, None);
        action_map.insert(
            chk_mode_default.id().clone(),
            TrayAction::SetFanMode("Default".into()),
        );
        action_map.insert(
            chk_mode_perf.id().clone(),
            TrayAction::SetFanMode("Performance".into()),
        );
        action_map.insert(
            chk_mode_cool.id().clone(),
            TrayAction::SetFanMode("Cool".into()),
        );
        action_map.insert(
            chk_mode_quiet.id().clone(),
            TrayAction::SetFanMode("Quiet".into()),
        );

        let modes_submenu = Submenu::new("Fan Modes", true);
        modes_submenu.append(&chk_mode_default)?;
        modes_submenu.append(&chk_mode_perf)?;
        modes_submenu.append(&chk_mode_cool)?;
        modes_submenu.append(&chk_mode_quiet)?;

        // --- Fan Programs submenu ---
        let programs_submenu = Submenu::new("Fan Programs", true);
        let mut chk_programs = Vec::new();
        for prog_name in config.fan_programs.keys() {
            let item = CheckMenuItem::new(prog_name, true, false, None);
            action_map.insert(
                item.id().clone(),
                TrayAction::RunFanProgram(prog_name.clone()),
            );
            programs_submenu.append(&item)?;
            chk_programs.push((prog_name.clone(), item));
        }
        if !chk_programs.is_empty() {
            programs_submenu.append(&PredefinedMenuItem::separator())?;
        }
        let item_stop_prog = MenuItem::new("Stop Active Program", true, None);
        action_map.insert(item_stop_prog.id().clone(), TrayAction::StopFanProgram);
        programs_submenu.append(&item_stop_prog)?;

        let chk_fan_max = CheckMenuItem::new("Fan Max", true, false, None);
        action_map.insert(chk_fan_max.id().clone(), TrayAction::ToggleFanMax);
        let chk_fan_off = CheckMenuItem::new("Fan Off", true, false, None);
        action_map.insert(chk_fan_off.id().clone(), TrayAction::ToggleFanOff);

        // --- GPU submenu ---
        let chk_gpu_hybrid = CheckMenuItem::new("Mode: Hybrid", true, true, None);
        let chk_gpu_discrete = CheckMenuItem::new("Mode: Discrete", true, false, None);
        let chk_gpu_optimus = CheckMenuItem::new("Mode: Optimus", true, false, None);
        let chk_gpu_pwr_max = CheckMenuItem::new("Power: Maximum", true, true, None);
        let chk_gpu_pwr_med = CheckMenuItem::new("Power: Medium", true, false, None);
        let chk_gpu_pwr_min = CheckMenuItem::new("Power: Minimum", true, false, None);
        action_map.insert(
            chk_gpu_hybrid.id().clone(),
            TrayAction::SetGpuMode("Hybrid".into()),
        );
        action_map.insert(
            chk_gpu_discrete.id().clone(),
            TrayAction::SetGpuMode("Discrete".into()),
        );
        action_map.insert(
            chk_gpu_optimus.id().clone(),
            TrayAction::SetGpuMode("Optimus".into()),
        );
        action_map.insert(
            chk_gpu_pwr_max.id().clone(),
            TrayAction::SetGpuPower("Maximum".into()),
        );
        action_map.insert(
            chk_gpu_pwr_med.id().clone(),
            TrayAction::SetGpuPower("Medium".into()),
        );
        action_map.insert(
            chk_gpu_pwr_min.id().clone(),
            TrayAction::SetGpuPower("Minimum".into()),
        );

        let gpu_submenu = Submenu::new("GPU", true);
        gpu_submenu.append(&chk_gpu_hybrid)?;
        gpu_submenu.append(&chk_gpu_discrete)?;
        gpu_submenu.append(&chk_gpu_optimus)?;
        gpu_submenu.append(&PredefinedMenuItem::separator())?;
        gpu_submenu.append(&chk_gpu_pwr_max)?;
        gpu_submenu.append(&chk_gpu_pwr_med)?;
        gpu_submenu.append(&chk_gpu_pwr_min)?;

        // --- Lighting & Color Presets submenu ---
        let chk_backlight = CheckMenuItem::new("Keyboard Backlight", true, true, None);
        action_map.insert(chk_backlight.id().clone(), TrayAction::ToggleBacklight);

        let lighting_submenu = Submenu::new("Keyboard Lighting", true);
        lighting_submenu.append(&chk_backlight)?;
        if !config.color_presets.is_empty() {
            lighting_submenu.append(&PredefinedMenuItem::separator())?;
            for preset_name in config.color_presets.keys() {
                let item = MenuItem::new(format!("Preset: {}", preset_name), true, None);
                action_map.insert(
                    item.id().clone(),
                    TrayAction::ApplyColorPreset(preset_name.clone()),
                );
                lighting_submenu.append(&item)?;
            }
        }

        // --- Settings submenu ---
        let chk_set_dyn_icon = CheckMenuItem::new(
            "Dynamic Temperature Icon",
            true,
            config.gui_dynamic_icon,
            None,
        );
        let chk_set_dyn_bg = CheckMenuItem::new(
            "Dynamic Icon Background",
            true,
            config.gui_dynamic_icon_has_background,
            None,
        );
        let chk_set_fahrenheit = CheckMenuItem::new(
            "Fahrenheit (°F)",
            true,
            config.temperature_use_fahrenheit,
            None,
        );
        let chk_set_stay_on_top =
            CheckMenuItem::new("Stay On Top", true, config.gui_stay_on_top, None);
        let chk_set_auto_config = CheckMenuItem::new(
            "Auto-Switch AC/Battery Profiles",
            true,
            config.auto_config,
            None,
        );
        let chk_set_thermal_panic = CheckMenuItem::new(
            "Thermal Panic Guard",
            true,
            config.thermal_panic_enabled,
            None,
        );
        let chk_set_glitch_guard = CheckMenuItem::new(
            "Battery Glitch Guard",
            true,
            config.battery_glitch_guard,
            None,
        );
        let chk_set_flicker_guard =
            CheckMenuItem::new("AC Flicker Guard", true, config.ac_flicker_guard, None);

        action_map.insert(
            chk_set_dyn_icon.id().clone(),
            TrayAction::ToggleSetting(TraySettingToggle::DynamicIcon),
        );
        action_map.insert(
            chk_set_dyn_bg.id().clone(),
            TrayAction::ToggleSetting(TraySettingToggle::DynamicIconBg),
        );
        action_map.insert(
            chk_set_fahrenheit.id().clone(),
            TrayAction::ToggleSetting(TraySettingToggle::Fahrenheit),
        );
        action_map.insert(
            chk_set_stay_on_top.id().clone(),
            TrayAction::ToggleSetting(TraySettingToggle::StayOnTop),
        );
        action_map.insert(
            chk_set_auto_config.id().clone(),
            TrayAction::ToggleSetting(TraySettingToggle::AutoConfig),
        );
        action_map.insert(
            chk_set_thermal_panic.id().clone(),
            TrayAction::ToggleSetting(TraySettingToggle::ThermalPanic),
        );
        action_map.insert(
            chk_set_glitch_guard.id().clone(),
            TrayAction::ToggleSetting(TraySettingToggle::BatteryGlitchGuard),
        );
        action_map.insert(
            chk_set_flicker_guard.id().clone(),
            TrayAction::ToggleSetting(TraySettingToggle::AcFlickerGuard),
        );

        let settings_submenu = Submenu::new("Settings", true);
        settings_submenu.append(&chk_set_dyn_icon)?;
        settings_submenu.append(&chk_set_dyn_bg)?;
        settings_submenu.append(&chk_set_fahrenheit)?;
        settings_submenu.append(&chk_set_stay_on_top)?;
        settings_submenu.append(&PredefinedMenuItem::separator())?;
        settings_submenu.append(&chk_set_auto_config)?;
        settings_submenu.append(&chk_set_thermal_panic)?;
        settings_submenu.append(&chk_set_glitch_guard)?;
        settings_submenu.append(&chk_set_flicker_guard)?;

        // --- Diagnostics, Auto-Cal, About, Exit ---
        let item_autocal = MenuItem::new("Auto-Calibration Wizard...", true, None);
        let item_copy_diag = MenuItem::new("Copy Diagnostics", true, None);
        let item_contribute = MenuItem::new("Contribute Hardware Data...", true, None);
        let item_about = MenuItem::new("About OmenMon Reborn", true, None);
        let item_exit = MenuItem::new("Exit", true, None);

        action_map.insert(item_autocal.id().clone(), TrayAction::OpenAutoCal);
        action_map.insert(item_copy_diag.id().clone(), TrayAction::CopyDiagnostics);
        action_map.insert(
            item_contribute.id().clone(),
            TrayAction::OpenContributeHwData,
        );
        action_map.insert(item_about.id().clone(), TrayAction::OpenAbout);
        action_map.insert(item_exit.id().clone(), TrayAction::Exit);

        // Assemble root context menu
        menu.append(&item_toggle)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&modes_submenu)?;
        menu.append(&programs_submenu)?;
        menu.append(&chk_fan_max)?;
        menu.append(&chk_fan_off)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&gpu_submenu)?;
        menu.append(&lighting_submenu)?;
        menu.append(&settings_submenu)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&item_autocal)?;
        menu.append(&item_copy_diag)?;
        menu.append(&item_contribute)?;
        menu.append(&item_about)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&item_exit)?;

        let initial_icon = build_tray_icon(
            0,
            config.temperature_use_fahrenheit,
            config.gui_dynamic_icon,
            config.gui_dynamic_icon_has_background,
        )?;

        let tray_icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_tooltip("OmenMon Reborn v2.0.0")
            .with_icon(initial_icon)
            .build()?;

        // Register immediate, zero-polling OS event handlers
        let handler: Arc<dyn Fn(TrayAction) + Send + Sync> = Arc::new(on_action);
        let tray_handler = Arc::clone(&handler);
        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                tray_handler(TrayAction::ToggleWindow);
            }
        }));

        let menu_map = Arc::new(action_map);
        let menu_handler = Arc::clone(&handler);
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            if let Some(action) = menu_map.get(&event.id) {
                menu_handler(action.clone());
            }
        }));

        Ok(Self {
            tray_icon,
            _menu: menu,
            chk_mode_default,
            chk_mode_perf,
            chk_mode_cool,
            chk_mode_quiet,
            chk_programs,
            chk_fan_max,
            chk_fan_off,
            chk_gpu_hybrid,
            chk_gpu_discrete,
            chk_gpu_optimus,
            chk_gpu_pwr_max,
            chk_gpu_pwr_med,
            chk_gpu_pwr_min,
            chk_backlight,
            chk_set_dyn_icon,
            chk_set_dyn_bg,
            chk_set_fahrenheit,
            chk_set_stay_on_top,
            chk_set_auto_config,
            chk_set_thermal_panic,
            chk_set_glitch_guard,
            chk_set_flicker_guard,
            last_icon_key: None,
            last_tooltip: String::new(),
        })
    }

    /// Synchronizes all tray `CheckMenuItem` states, dynamic `IoMon.ttf` icon, and tooltip
    /// from the latest `MonitorSnapshot`.
    pub fn sync_from_snapshot(&mut self, snap: &MonitorSnapshot) {
        // 1. CheckMenuItem state sync
        let mode_lower = snap.fan_mode.to_ascii_lowercase();
        let no_override = !snap.is_fan_max && !snap.is_fan_off && snap.active_fan_program.is_none();
        self.chk_mode_default
            .set_checked(no_override && (mode_lower == "default" || mode_lower == "auto"));
        self.chk_mode_perf
            .set_checked(no_override && mode_lower == "performance");
        self.chk_mode_cool
            .set_checked(no_override && mode_lower == "cool");
        self.chk_mode_quiet
            .set_checked(no_override && mode_lower == "quiet");

        for (name, item) in &self.chk_programs {
            let active = snap
                .active_fan_program
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(name));
            item.set_checked(active);
        }

        self.chk_fan_max.set_checked(snap.is_fan_max);
        self.chk_fan_off.set_checked(snap.is_fan_off);

        let gpu_mode_lower = snap.gpu_mode.to_ascii_lowercase();
        self.chk_gpu_hybrid.set_checked(gpu_mode_lower == "hybrid");
        self.chk_gpu_discrete
            .set_checked(gpu_mode_lower == "discrete");
        self.chk_gpu_optimus
            .set_checked(gpu_mode_lower == "optimus");

        let gpu_pwr_lower = snap.gpu_power.to_ascii_lowercase();
        self.chk_gpu_pwr_max
            .set_checked(gpu_pwr_lower == "maximum" || gpu_pwr_lower == "max");
        self.chk_gpu_pwr_med
            .set_checked(gpu_pwr_lower == "medium" || gpu_pwr_lower == "med");
        self.chk_gpu_pwr_min
            .set_checked(gpu_pwr_lower == "minimum" || gpu_pwr_lower == "min");

        self.chk_backlight.set_checked(snap.backlight_enabled);

        self.chk_set_dyn_icon
            .set_checked(snap.config.gui_dynamic_icon);
        self.chk_set_dyn_bg
            .set_checked(snap.config.gui_dynamic_icon_has_background);
        self.chk_set_fahrenheit
            .set_checked(snap.config.temperature_use_fahrenheit);
        self.chk_set_stay_on_top
            .set_checked(snap.config.gui_stay_on_top);
        self.chk_set_auto_config
            .set_checked(snap.config.auto_config);
        self.chk_set_thermal_panic
            .set_checked(snap.config.thermal_panic_enabled);
        self.chk_set_glitch_guard
            .set_checked(snap.config.battery_glitch_guard);
        self.chk_set_flicker_guard
            .set_checked(snap.config.ac_flicker_guard);

        // 2. Tooltip sync (honoring °C/°F and GPU parked N/A)
        let use_f = snap.config.temperature_use_fahrenheit;
        let unit = if use_f { "°F" } else { "°C" };
        let fmt_t = |c: u8| -> String {
            if c == 0 {
                "N/A".into()
            } else if use_f {
                format!("{}{}", celsius_to_fahrenheit(c), unit)
            } else {
                format!("{}{}", c, unit)
            }
        };
        let cpu_str = fmt_t(snap.cpu_temp_c);
        let gpu_str = if snap.gpu_parked {
            "N/A".to_string()
        } else {
            fmt_t(snap.gpu_temp_c)
        };
        let profile = if let Some(ref prog) = snap.active_fan_program {
            format!("Program: {}", prog)
        } else if snap.is_fan_max {
            "Max Fan".to_string()
        } else if snap.is_fan_off {
            "Fan Off".to_string()
        } else {
            snap.fan_mode.clone()
        };
        let tooltip = format!(
            "OmenMon: CPU {} | GPU {} | Fans {}/{} RPM | {}",
            cpu_str, gpu_str, snap.cpu_rpm, snap.gpu_rpm, profile
        );
        if tooltip != self.last_tooltip {
            let _ = self.tray_icon.set_tooltip(Some(&tooltip));
            self.last_tooltip = tooltip;
        }

        // 3. Dynamic IoMon.ttf icon update (only re-rasterize when inputs change)
        let badge_temp = snap.max_temp_c.max(snap.cpu_temp_c);
        let key = IconRenderKey {
            temp_c: if snap.config.gui_dynamic_icon {
                badge_temp
            } else {
                0
            },
            use_fahrenheit: use_f,
            dynamic_enabled: snap.config.gui_dynamic_icon,
            has_background: snap.config.gui_dynamic_icon_has_background,
        };
        if self.last_icon_key != Some(key)
            && let Ok(icon) = build_tray_icon(
                badge_temp,
                key.use_fahrenheit,
                key.dynamic_enabled,
                key.has_background,
            )
        {
            let _ = self.tray_icon.set_icon(Some(icon));
            self.last_icon_key = Some(key);
        }
    }
}
