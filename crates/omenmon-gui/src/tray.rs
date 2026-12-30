use crate::state::{MonitorSnapshot, format_color_table_hex, localized_msg, parse_color_preset};
use crate::tray_icon_gen::{build_tray_icon_with_options, celsius_to_fahrenheit};
use crate::win32_ui::{is_windows_taskbar_light_theme, query_system_tray_icon_size};
use muda::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use omenmon_core::config::AppConfig;
use omenmon_core::hw::battery_care::{ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME, BatteryCareLimit};
use omenmon_core::hw::traits::TaskKind;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

/// High-level actions dispatched immediately by `TrayIconEvent` and `MenuEvent` handlers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    ToggleWindow,
    ShowWindow,
    SetFanMode(String),
    RunFanProgram(String),
    StopFanProgram,
    ImportFanProfile,
    ExportFanProfile,
    ToggleFanMax,
    ToggleFanOff,
    SetGpuMode(String),
    SetGpuPower(String),
    SetRefreshHigh,
    SetRefreshLow,
    ReloadColorSettings,
    SetDisplayOff,
    SetBatteryCare(BatteryCareLimit),
    ToggleBacklight,
    ApplyColorPreset(String),
    ToggleSetting(TraySettingToggle),
    ToggleTask(TaskKind),
    OpenAutoCal,
    CopyDiagnostics,
    OpenContributeHwData,
    OpenHelp,
    CheckForUpdates,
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
    OfflineMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct IconRenderKey {
    temp_c: u8,
    use_fahrenheit: bool,
    dynamic_enabled: bool,
    has_background: bool,
    icon_size: u32,
    light_taskbar: bool,
}

/// Event-driven Windows system tray controller with full C# parity menu, dynamic
/// `Fan Programs` / `Color Presets` submenu rebuilding, `CheckMenuItem` state sync,
/// and dynamic `IoMon.ttf` temperature badge updates.
///
/// Must live on the main STA UI thread (never wrapped in `Arc`).
pub struct SystemTray {
    tray_icon: TrayIcon,
    _menu: Menu,
    action_map: Arc<Mutex<HashMap<MenuId, TrayAction>>>,

    // Dynamic submenus rebuilt when programs or color presets change at runtime
    programs_submenu: Submenu,
    lighting_submenu: Submenu,

    // Synchronized check/menu items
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
    item_refresh_high: MenuItem,
    item_refresh_low: MenuItem,

    chk_battery_care_80: CheckMenuItem,
    chk_battery_care_50: CheckMenuItem,
    chk_battery_care_100: CheckMenuItem,

    chk_backlight: CheckMenuItem,
    chk_presets: Vec<(String, CheckMenuItem)>,

    chk_set_dyn_icon: CheckMenuItem,
    chk_set_dyn_bg: CheckMenuItem,
    chk_set_fahrenheit: CheckMenuItem,
    chk_set_stay_on_top: CheckMenuItem,
    chk_set_auto_config: CheckMenuItem,
    chk_set_thermal_panic: CheckMenuItem,
    chk_set_glitch_guard: CheckMenuItem,
    chk_set_flicker_guard: CheckMenuItem,
    chk_set_offline_mode: CheckMenuItem,
    chk_task_gui: CheckMenuItem,
    chk_task_key: CheckMenuItem,
    chk_task_mux: CheckMenuItem,
    item_check_updates: MenuItem,

    last_program_names: Vec<String>,
    last_preset_names: Vec<String>,
    last_refresh_presets: (u16, u16),
    last_fan_max_freeze: bool,
    last_update_menu_text: String,
    last_update_menu_enabled: bool,
    last_icon_key: Option<IconRenderKey>,
    last_tooltip: String,
    import_label: String,
    export_label: String,
}

impl SystemTray {
    /// Creates the system tray icon & full parity menu and registers immediate OS event handlers
    /// via `TrayIconEvent::set_event_handler` and `MenuEvent::set_event_handler` (zero polling).
    pub fn new<F>(config: &AppConfig, on_action: F) -> anyhow::Result<Self>
    where
        F: Fn(TrayAction) + Send + Sync + 'static,
    {
        let menu = Menu::new();
        let action_map = Arc::new(Mutex::new(HashMap::<MenuId, TrayAction>::new()));
        let mut map = action_map.lock().unwrap_or_else(|e| e.into_inner());

        let item_toggle = MenuItem::new(
            localized_msg(config, "GuiTrayShowHide", "Show / Hide OmenMon"),
            true,
            None,
        );
        map.insert(item_toggle.id().clone(), TrayAction::ToggleWindow);

        // --- Fan Modes submenu ---
        let chk_mode_default = CheckMenuItem::new(
            localized_msg(config, "GuiFanModeDefault", "Default / Auto"),
            true,
            true,
            None,
        );
        let chk_mode_perf = CheckMenuItem::new(
            localized_msg(config, "GuiFanModePerformance", "Performance"),
            true,
            false,
            None,
        );
        let chk_mode_cool = CheckMenuItem::new(
            localized_msg(config, "GuiFanModeCool", "Cool"),
            true,
            false,
            None,
        );
        let chk_mode_quiet = CheckMenuItem::new(
            localized_msg(config, "GuiFanModeQuiet", "Quiet / Eco"),
            true,
            false,
            None,
        );
        map.insert(
            chk_mode_default.id().clone(),
            TrayAction::SetFanMode("Default".into()),
        );
        map.insert(
            chk_mode_perf.id().clone(),
            TrayAction::SetFanMode("Performance".into()),
        );
        map.insert(
            chk_mode_cool.id().clone(),
            TrayAction::SetFanMode("Cool".into()),
        );
        map.insert(
            chk_mode_quiet.id().clone(),
            TrayAction::SetFanMode("Quiet".into()),
        );

        let modes_submenu =
            Submenu::new(localized_msg(config, "GuiTrayFanModes", "Fan Modes"), true);
        modes_submenu.append(&chk_mode_default)?;
        modes_submenu.append(&chk_mode_perf)?;
        modes_submenu.append(&chk_mode_cool)?;
        modes_submenu.append(&chk_mode_quiet)?;

        // --- Fan Programs submenu (dynamically rebuilt when programs change) ---
        let programs_submenu = Submenu::new(
            localized_msg(config, "GuiTrayFanPrograms", "Fan Programs"),
            true,
        );
        let import_label = localized_msg(config, "FanImport", "Import Fan Profile...").to_string();
        let export_label = localized_msg(config, "FanExport", "Export Fan Profile...").to_string();
        let initial_program_names: Vec<String> = config.fan_programs.keys().cloned().collect();
        let chk_programs = populate_programs_submenu(
            &programs_submenu,
            &initial_program_names,
            &import_label,
            &export_label,
            &mut map,
        )?;

        let chk_fan_max = CheckMenuItem::new("Fan Max", true, false, None);
        map.insert(chk_fan_max.id().clone(), TrayAction::ToggleFanMax);
        let chk_fan_off = CheckMenuItem::new("Fan Off", true, false, None);
        map.insert(chk_fan_off.id().clone(), TrayAction::ToggleFanOff);

        // --- GPU & Display submenu ---
        let chk_gpu_hybrid = CheckMenuItem::new("Mode: Hybrid", true, true, None);
        let chk_gpu_discrete = CheckMenuItem::new("Mode: Discrete", true, false, None);
        let chk_gpu_optimus = CheckMenuItem::new("Mode: Optimus", true, false, None);
        let chk_gpu_pwr_max = CheckMenuItem::new("Power: Maximum", true, true, None);
        let chk_gpu_pwr_med = CheckMenuItem::new("Power: Balanced", true, false, None);
        let chk_gpu_pwr_min = CheckMenuItem::new("Power: Eco", true, false, None);
        let item_refresh_high = MenuItem::new(
            format!(
                "Refresh Rate: High ({} Hz)",
                config.preset_refresh_rate_high
            ),
            true,
            None,
        );
        let item_refresh_low = MenuItem::new(
            format!("Refresh Rate: Low ({} Hz)", config.preset_refresh_rate_low),
            true,
            None,
        );
        let item_reload_color = MenuItem::new("Fix Display Colors (Reload WCS)", true, None);
        let item_display_off = MenuItem::new("Turn Display Off", true, None);

        map.insert(
            chk_gpu_hybrid.id().clone(),
            TrayAction::SetGpuMode("Hybrid".into()),
        );
        map.insert(
            chk_gpu_discrete.id().clone(),
            TrayAction::SetGpuMode("Discrete".into()),
        );
        map.insert(
            chk_gpu_optimus.id().clone(),
            TrayAction::SetGpuMode("Optimus".into()),
        );
        map.insert(
            chk_gpu_pwr_max.id().clone(),
            TrayAction::SetGpuPower("Maximum".into()),
        );
        map.insert(
            chk_gpu_pwr_med.id().clone(),
            TrayAction::SetGpuPower("Medium".into()),
        );
        map.insert(
            chk_gpu_pwr_min.id().clone(),
            TrayAction::SetGpuPower("Minimum".into()),
        );
        map.insert(item_refresh_high.id().clone(), TrayAction::SetRefreshHigh);
        map.insert(item_refresh_low.id().clone(), TrayAction::SetRefreshLow);
        map.insert(
            item_reload_color.id().clone(),
            TrayAction::ReloadColorSettings,
        );
        map.insert(item_display_off.id().clone(), TrayAction::SetDisplayOff);

        let gpu_submenu = Submenu::new("GPU & Display", true);
        gpu_submenu.append(&chk_gpu_hybrid)?;
        gpu_submenu.append(&chk_gpu_discrete)?;
        gpu_submenu.append(&chk_gpu_optimus)?;
        gpu_submenu.append(&PredefinedMenuItem::separator())?;
        gpu_submenu.append(&chk_gpu_pwr_max)?;
        gpu_submenu.append(&chk_gpu_pwr_med)?;
        gpu_submenu.append(&chk_gpu_pwr_min)?;
        gpu_submenu.append(&PredefinedMenuItem::separator())?;
        gpu_submenu.append(&item_refresh_high)?;
        gpu_submenu.append(&item_refresh_low)?;
        gpu_submenu.append(&item_reload_color)?;
        gpu_submenu.append(&item_display_off)?;

        // --- Battery Care submenu ---
        let chk_battery_care_80 = CheckMenuItem::new("80%", false, false, None);
        let chk_battery_care_50 = CheckMenuItem::new("50%", false, false, None);
        let chk_battery_care_100 = CheckMenuItem::new("100% / Off", false, false, None);
        map.insert(
            chk_battery_care_80.id().clone(),
            TrayAction::SetBatteryCare(BatteryCareLimit::Percent80),
        );
        map.insert(
            chk_battery_care_50.id().clone(),
            TrayAction::SetBatteryCare(BatteryCareLimit::Percent50),
        );
        map.insert(
            chk_battery_care_100.id().clone(),
            TrayAction::SetBatteryCare(BatteryCareLimit::Percent100),
        );
        let battery_care_submenu = Submenu::new("Battery Care", true);
        battery_care_submenu.append(&chk_battery_care_80)?;
        battery_care_submenu.append(&chk_battery_care_50)?;
        battery_care_submenu.append(&chk_battery_care_100)?;

        // --- Lighting & Color Presets submenu (dynamically rebuilt when presets change) ---
        let chk_backlight = CheckMenuItem::new("Keyboard Backlight", true, true, None);
        let lighting_submenu = Submenu::new("Keyboard Lighting", true);
        let initial_preset_names: Vec<String> = config.color_presets.keys().cloned().collect();
        let chk_presets = populate_lighting_submenu(
            &lighting_submenu,
            &chk_backlight,
            &initial_preset_names,
            true,
            &mut map,
        )?;

        // --- Settings & Task Scheduler submenu ---
        let chk_set_dyn_icon =
            CheckMenuItem::new("Tray Temperature Icon", true, config.gui_dynamic_icon, None);
        let chk_set_dyn_bg = CheckMenuItem::new(
            "Solid Badge Background",
            config.gui_dynamic_icon,
            config.gui_dynamic_icon_has_background,
            None,
        );
        let chk_set_fahrenheit = CheckMenuItem::new(
            localized_msg(config, "TempUnit", "Fahrenheit (°F)"),
            true,
            config.temperature_use_fahrenheit,
            None,
        );
        let chk_set_stay_on_top =
            CheckMenuItem::new("Always On Top", true, config.gui_stay_on_top, None);
        let chk_set_auto_config = CheckMenuItem::new(
            "Auto-Switch AC/Battery Profiles",
            true,
            config.auto_config,
            None,
        );
        let chk_set_thermal_panic = CheckMenuItem::new(
            "Overheat Emergency Cooling",
            true,
            config.thermal_panic_enabled,
            None,
        );
        let chk_set_glitch_guard = CheckMenuItem::new(
            "Battery Glitch Protection",
            true,
            config.battery_glitch_guard,
            None,
        );
        let chk_set_flicker_guard = CheckMenuItem::new(
            "Power Adapter Debounce",
            true,
            config.ac_flicker_guard,
            None,
        );
        let chk_set_offline_mode = CheckMenuItem::new(
            "Disconnect from Internet (Offline Mode)",
            true,
            config.network_offline_mode,
            None,
        );

        let chk_task_gui = CheckMenuItem::new("Start at Sign-In (Gui)", true, false, None);
        let chk_task_key = CheckMenuItem::new("OMEN Key Listener (Key)", true, false, None);
        let chk_task_mux = CheckMenuItem::new("GPU Switch Color Fix (Mux)", true, false, None);

        map.insert(
            chk_set_dyn_icon.id().clone(),
            TrayAction::ToggleSetting(TraySettingToggle::DynamicIcon),
        );
        map.insert(
            chk_set_dyn_bg.id().clone(),
            TrayAction::ToggleSetting(TraySettingToggle::DynamicIconBg),
        );
        map.insert(
            chk_set_fahrenheit.id().clone(),
            TrayAction::ToggleSetting(TraySettingToggle::Fahrenheit),
        );
        map.insert(
            chk_set_stay_on_top.id().clone(),
            TrayAction::ToggleSetting(TraySettingToggle::StayOnTop),
        );
        map.insert(
            chk_set_auto_config.id().clone(),
            TrayAction::ToggleSetting(TraySettingToggle::AutoConfig),
        );
        map.insert(
            chk_set_thermal_panic.id().clone(),
            TrayAction::ToggleSetting(TraySettingToggle::ThermalPanic),
        );
        map.insert(
            chk_set_glitch_guard.id().clone(),
            TrayAction::ToggleSetting(TraySettingToggle::BatteryGlitchGuard),
        );
        map.insert(
            chk_set_flicker_guard.id().clone(),
            TrayAction::ToggleSetting(TraySettingToggle::AcFlickerGuard),
        );
        map.insert(
            chk_set_offline_mode.id().clone(),
            TrayAction::ToggleSetting(TraySettingToggle::OfflineMode),
        );
        map.insert(
            chk_task_gui.id().clone(),
            TrayAction::ToggleTask(TaskKind::Gui),
        );
        map.insert(
            chk_task_key.id().clone(),
            TrayAction::ToggleTask(TaskKind::Key),
        );
        map.insert(
            chk_task_mux.id().clone(),
            TrayAction::ToggleTask(TaskKind::Mux),
        );

        let settings_submenu =
            Submenu::new(localized_msg(config, "GuiTraySettings", "Settings"), true);
        settings_submenu.append(&chk_set_dyn_icon)?;
        settings_submenu.append(&chk_set_dyn_bg)?;
        settings_submenu.append(&chk_set_fahrenheit)?;
        settings_submenu.append(&chk_set_stay_on_top)?;
        settings_submenu.append(&PredefinedMenuItem::separator())?;
        settings_submenu.append(&chk_set_auto_config)?;
        settings_submenu.append(&chk_set_thermal_panic)?;
        settings_submenu.append(&chk_set_glitch_guard)?;
        settings_submenu.append(&chk_set_flicker_guard)?;
        settings_submenu.append(&PredefinedMenuItem::separator())?;
        settings_submenu.append(&chk_set_offline_mode)?;
        settings_submenu.append(&PredefinedMenuItem::separator())?;
        settings_submenu.append(&chk_task_gui)?;
        settings_submenu.append(&chk_task_key)?;
        settings_submenu.append(&chk_task_mux)?;

        // --- Diagnostics, Auto-Cal, Help, Updates, About, Exit ---
        let item_autocal = MenuItem::new("Auto-Calibration Wizard...", true, None);
        let item_copy_diag = MenuItem::new("Copy Diagnostics", true, None);
        let item_contribute = MenuItem::new("Contribute Hardware Data...", true, None);
        let item_help = MenuItem::new("Help & Manual (F1)", true, None);
        let initial_update_text = if config.network_offline_mode {
            "Check for Updates (Offline)".to_string()
        } else {
            "Check for Updates...".to_string()
        };
        let initial_update_enabled = !config.network_offline_mode;
        let item_check_updates = MenuItem::new(&initial_update_text, initial_update_enabled, None);
        let item_about = MenuItem::new(
            localized_msg(config, "GuiTrayAbout", "About OmenMon Reborn"),
            true,
            None,
        );
        let item_exit = MenuItem::new(localized_msg(config, "GuiTrayExit", "Exit"), true, None);

        map.insert(item_autocal.id().clone(), TrayAction::OpenAutoCal);
        map.insert(item_copy_diag.id().clone(), TrayAction::CopyDiagnostics);
        map.insert(
            item_contribute.id().clone(),
            TrayAction::OpenContributeHwData,
        );
        map.insert(item_help.id().clone(), TrayAction::OpenHelp);
        map.insert(item_check_updates.id().clone(), TrayAction::CheckForUpdates);
        map.insert(item_about.id().clone(), TrayAction::OpenAbout);
        map.insert(item_exit.id().clone(), TrayAction::Exit);

        drop(map);

        // Assemble root context menu
        menu.append(&item_toggle)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&modes_submenu)?;
        menu.append(&programs_submenu)?;
        menu.append(&chk_fan_max)?;
        menu.append(&chk_fan_off)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&gpu_submenu)?;
        menu.append(&battery_care_submenu)?;
        menu.append(&lighting_submenu)?;
        menu.append(&settings_submenu)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&item_autocal)?;
        menu.append(&item_copy_diag)?;
        menu.append(&item_contribute)?;
        menu.append(&item_help)?;
        menu.append(&item_check_updates)?;
        menu.append(&item_about)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&item_exit)?;

        let initial_icon_size = query_system_tray_icon_size();
        let initial_light_taskbar = is_windows_taskbar_light_theme();
        let initial_icon = build_tray_icon_with_options(
            0,
            config.temperature_use_fahrenheit,
            config.gui_dynamic_icon,
            config.gui_dynamic_icon_has_background,
            initial_icon_size,
            initial_light_taskbar,
        )?;

        let initial_tooltip = format!("OmenMon Reborn v{}", env!("CARGO_PKG_VERSION"));
        let tray_icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_tooltip(&initial_tooltip)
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

        let menu_map = Arc::clone(&action_map);
        let menu_handler = Arc::clone(&handler);
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let action = menu_map
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&event.id)
                .cloned();
            if let Some(action) = action {
                menu_handler(action);
            }
        }));

        Ok(Self {
            tray_icon,
            _menu: menu,
            action_map,
            programs_submenu,
            lighting_submenu,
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
            item_refresh_high,
            item_refresh_low,
            chk_battery_care_80,
            chk_battery_care_50,
            chk_battery_care_100,
            chk_backlight,
            chk_presets,
            chk_set_dyn_icon,
            chk_set_dyn_bg,
            chk_set_fahrenheit,
            chk_set_stay_on_top,
            chk_set_auto_config,
            chk_set_thermal_panic,
            chk_set_glitch_guard,
            chk_set_flicker_guard,
            chk_set_offline_mode,
            chk_task_gui,
            chk_task_key,
            chk_task_mux,
            item_check_updates,
            last_program_names: initial_program_names,
            last_preset_names: initial_preset_names,
            last_refresh_presets: (
                config.preset_refresh_rate_high,
                config.preset_refresh_rate_low,
            ),
            last_fan_max_freeze: false,
            last_update_menu_text: initial_update_text,
            last_update_menu_enabled: initial_update_enabled,
            last_icon_key: None,
            last_tooltip: String::new(),
            import_label,
            export_label,
        })
    }

    fn rebuild_programs_submenu(&mut self, names: &[String]) {
        let existing = self.programs_submenu.items();
        let mut map = self.action_map.lock().unwrap_or_else(|e| e.into_inner());
        for item in &existing {
            map.remove(item.id());
        }
        while self.programs_submenu.remove_at(0).is_some() {}
        if let Ok(new_chk) = populate_programs_submenu(
            &self.programs_submenu,
            names,
            &self.import_label,
            &self.export_label,
            &mut map,
        ) {
            self.chk_programs = new_chk;
            self.last_program_names = names.to_vec();
        }
    }

    fn rebuild_lighting_submenu(&mut self, preset_names: &[String], kbd_color_supported: bool) {
        let existing = self.lighting_submenu.items();
        let mut map = self.action_map.lock().unwrap_or_else(|e| e.into_inner());
        for item in &existing {
            map.remove(item.id());
        }
        while self.lighting_submenu.remove_at(0).is_some() {}
        if let Ok(new_presets) = populate_lighting_submenu(
            &self.lighting_submenu,
            &self.chk_backlight,
            preset_names,
            kbd_color_supported,
            &mut map,
        ) {
            self.chk_presets = new_presets;
            self.last_preset_names = preset_names.to_vec();
        }
    }

    /// Synchronizes dynamic submenus, all `CheckMenuItem` states, dynamic `IoMon.ttf` icon,
    /// and cached tooltip from the latest `MonitorSnapshot`.
    pub fn sync_from_snapshot(&mut self, snap: &MonitorSnapshot) {
        // 0. Rebuild dynamic submenus if Fan Programs or Color Presets changed at runtime
        if snap.fan_program_names != self.last_program_names {
            self.rebuild_programs_submenu(&snap.fan_program_names);
        }
        if snap.color_preset_names != self.last_preset_names {
            self.rebuild_lighting_submenu(&snap.color_preset_names, snap.kbd_color_supported);
        }
        let refresh_pair = (
            snap.config.preset_refresh_rate_high,
            snap.config.preset_refresh_rate_low,
        );
        if refresh_pair != self.last_refresh_presets {
            self.item_refresh_high
                .set_text(format!("Refresh Rate: High ({} Hz)", refresh_pair.0));
            self.item_refresh_low
                .set_text(format!("Refresh Rate: Low ({} Hz)", refresh_pair.1));
            self.last_refresh_presets = refresh_pair;
        }

        // 1. CheckMenuItem state & capability enable sync
        let mode_lower = snap.fan_mode.to_ascii_lowercase();
        let no_override = !snap.is_fan_max
            && !snap.is_fan_off
            && !snap.manual_override_active
            && snap.active_fan_program.is_none();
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

        if snap.has_max_fan_freeze != self.last_fan_max_freeze {
            self.chk_fan_max.set_text(if snap.has_max_fan_freeze {
                "Fan Max (Safe 98%)"
            } else {
                "Fan Max"
            });
            self.last_fan_max_freeze = snap.has_max_fan_freeze;
        }
        self.chk_fan_max.set_checked(snap.is_fan_max);
        self.chk_fan_off.set_checked(snap.is_fan_off);

        let gpu_mode_lower = snap.gpu_mode.to_ascii_lowercase();
        self.chk_gpu_hybrid.set_checked(gpu_mode_lower == "hybrid");
        self.chk_gpu_discrete
            .set_checked(gpu_mode_lower == "discrete");
        self.chk_gpu_optimus
            .set_checked(gpu_mode_lower == "optimus");
        self.chk_gpu_hybrid.set_enabled(snap.gpu_mode_supported);
        self.chk_gpu_discrete.set_enabled(snap.gpu_mode_supported);
        self.chk_gpu_optimus.set_enabled(snap.gpu_mode_supported);

        let gpu_pwr_lower = snap.gpu_power.to_ascii_lowercase();
        self.chk_gpu_pwr_max
            .set_checked(gpu_pwr_lower == "maximum" || gpu_pwr_lower == "max");
        self.chk_gpu_pwr_med
            .set_checked(gpu_pwr_lower == "medium" || gpu_pwr_lower == "med");
        self.chk_gpu_pwr_min
            .set_checked(gpu_pwr_lower == "minimum" || gpu_pwr_lower == "min");

        let bc_states = battery_care_menu_states(snap);
        self.chk_battery_care_80.set_enabled(bc_states.enable_80);
        self.chk_battery_care_50.set_enabled(bc_states.enable_50);
        self.chk_battery_care_100.set_enabled(bc_states.enable_100);
        self.chk_battery_care_80.set_checked(bc_states.check_80);
        self.chk_battery_care_50.set_checked(bc_states.check_50);
        self.chk_battery_care_100.set_checked(bc_states.check_100);

        self.chk_backlight.set_checked(snap.backlight_enabled);
        self.chk_backlight.set_enabled(snap.kbd_backlight_supported);
        let active_hex = format_color_table_hex(&snap.color_table);
        for (preset_name, item) in &self.chk_presets {
            item.set_enabled(snap.kbd_color_supported);
            let is_active = snap.kbd_color_supported
                && snap
                    .config
                    .color_presets
                    .get(preset_name)
                    .is_some_and(|spec| {
                        spec.trim().eq_ignore_ascii_case(&active_hex)
                            || parse_color_preset(spec)
                                .is_some_and(|zones| zones == snap.color_table.zones)
                    });
            item.set_checked(is_active);
        }

        self.chk_set_dyn_icon
            .set_checked(snap.config.gui_dynamic_icon);
        self.chk_set_dyn_bg
            .set_checked(snap.config.gui_dynamic_icon_has_background);
        self.chk_set_dyn_bg
            .set_enabled(snap.config.gui_dynamic_icon);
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
        self.chk_set_offline_mode
            .set_checked(snap.config.network_offline_mode);
        self.chk_task_gui.set_checked(snap.tasks.gui_enabled);
        self.chk_task_key.set_checked(snap.tasks.key_enabled);
        self.chk_task_mux.set_checked(snap.tasks.mux_enabled);

        let (upd_text, upd_enabled) = compute_update_menu_state(snap);
        if upd_text != self.last_update_menu_text {
            self.item_check_updates.set_text(&upd_text);
            self.last_update_menu_text = upd_text;
        }
        if upd_enabled != self.last_update_menu_enabled {
            self.item_check_updates.set_enabled(upd_enabled);
            self.last_update_menu_enabled = upd_enabled;
        }

        // 2. Tooltip sync (UTF-8 safe truncation, cached telemetry only)
        let tooltip = format_tray_tooltip(snap);
        if tooltip != self.last_tooltip {
            let _ = self.tray_icon.set_tooltip(Some(&tooltip));
            self.last_tooltip = tooltip;
        }

        // 3. Dynamic IoMon.ttf icon update (DPI-aware size & Windows Light/Dark taskbar adaptive)
        let badge_temp = snap.max_temp_c.max(snap.cpu_temp_c);
        let icon_size = query_system_tray_icon_size();
        let light_taskbar = is_windows_taskbar_light_theme();
        let key = IconRenderKey {
            temp_c: if snap.config.gui_dynamic_icon {
                badge_temp
            } else {
                0
            },
            use_fahrenheit: snap.config.temperature_use_fahrenheit,
            dynamic_enabled: snap.config.gui_dynamic_icon,
            has_background: snap.config.gui_dynamic_icon_has_background,
            icon_size,
            light_taskbar,
        };
        if self.last_icon_key != Some(key)
            && let Ok(icon) = build_tray_icon_with_options(
                badge_temp,
                key.use_fahrenheit,
                key.dynamic_enabled,
                key.has_background,
                key.icon_size,
                key.light_taskbar,
            )
        {
            let _ = self.tray_icon.set_icon(Some(icon));
            self.last_icon_key = Some(key);
        }
    }
}

fn compute_update_menu_state(snap: &MonitorSnapshot) -> (String, bool) {
    let enabled =
        !snap.config.network_offline_mode && !snap.update.checking && !snap.update.downloading;
    let label = if snap.config.network_offline_mode {
        "Check for Updates (Offline)".to_string()
    } else if !snap.update.available_tag.is_empty() {
        format!("Update Available ({})...", snap.update.available_tag)
    } else if snap.update.checking {
        "Checking for Updates...".to_string()
    } else {
        "Check for Updates...".to_string()
    };
    (label, enabled)
}

/// Computes `(enabled, checked)` flags for the Battery Care tray submenu items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BatteryCareMenuStates {
    enable_80: bool,
    enable_50: bool,
    enable_100: bool,
    check_80: bool,
    check_50: bool,
    check_100: bool,
}

fn battery_care_menu_states(snap: &MonitorSnapshot) -> BatteryCareMenuStates {
    let available = snap.battery_care_available;
    let is_abe_only = snap
        .battery_care_setting_name
        .as_deref()
        .is_some_and(|n| n.eq_ignore_ascii_case(ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME));
    BatteryCareMenuStates {
        enable_80: available,
        enable_50: available && !is_abe_only,
        enable_100: available,
        check_80: available && snap.battery_care_limit == Some(BatteryCareLimit::Percent80),
        check_50: available
            && !is_abe_only
            && snap.battery_care_limit == Some(BatteryCareLimit::Percent50),
        check_100: available && snap.battery_care_limit == Some(BatteryCareLimit::Percent100),
    }
}

/// Truncates `s` to at most `max_bytes` UTF-8 bytes without ever splitting a multi-byte character.
fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = 0;
    for (idx, ch) in s.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    &s[..end]
}

/// Formats the system tray hover tooltip purely from cached snapshot telemetry.
pub fn format_tray_tooltip(snap: &MonitorSnapshot) -> String {
    let use_f = snap.config.temperature_use_fahrenheit;
    let unit = if use_f { "°F" } else { "°C" };
    let fmt_t = |c: u8| -> String {
        if c == 0 {
            "--".into()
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
    let profile = if snap.guards.thermal_panic_active {
        "THERMAL PANIC (MAX)".to_string()
    } else if let Some(ref prog) = snap.active_fan_program {
        format!("Program: {}", prog)
    } else if snap.is_fan_max {
        if snap.has_max_fan_freeze {
            "Max Fan (Safe 98%)".to_string()
        } else {
            "Max Fan".to_string()
        }
    } else if snap.is_fan_off {
        "Fan Off".to_string()
    } else if snap.manual_override_active {
        format!("Manual ({}%)", snap.manual_fan_percent)
    } else {
        snap.fan_mode.clone()
    };

    let tip = format!("OmenMon: CPU {} | GPU {} | {}", cpu_str, gpu_str, profile);
    if tip.len() > 120 {
        let head = truncate_utf8_bytes(&tip, 117);
        format!("{}...", head)
    } else {
        tip
    }
}

fn populate_programs_submenu(
    submenu: &Submenu,
    names: &[String],
    import_label: &str,
    export_label: &str,
    map: &mut HashMap<MenuId, TrayAction>,
) -> anyhow::Result<Vec<(String, CheckMenuItem)>> {
    let mut chk_programs = Vec::with_capacity(names.len());
    for prog_name in names {
        let item = CheckMenuItem::new(prog_name, true, false, None);
        map.insert(
            item.id().clone(),
            TrayAction::RunFanProgram(prog_name.clone()),
        );
        submenu.append(&item)?;
        chk_programs.push((prog_name.clone(), item));
    }
    if !chk_programs.is_empty() {
        submenu.append(&PredefinedMenuItem::separator())?;
    }
    let item_stop_prog = MenuItem::new("Stop Active Program", true, None);
    map.insert(item_stop_prog.id().clone(), TrayAction::StopFanProgram);
    submenu.append(&item_stop_prog)?;
    submenu.append(&PredefinedMenuItem::separator())?;

    let item_import = MenuItem::new(import_label, true, None);
    map.insert(item_import.id().clone(), TrayAction::ImportFanProfile);
    submenu.append(&item_import)?;

    let item_export = MenuItem::new(export_label, true, None);
    map.insert(item_export.id().clone(), TrayAction::ExportFanProfile);
    submenu.append(&item_export)?;

    Ok(chk_programs)
}

fn populate_lighting_submenu(
    submenu: &Submenu,
    chk_backlight: &CheckMenuItem,
    preset_names: &[String],
    kbd_color_supported: bool,
    map: &mut HashMap<MenuId, TrayAction>,
) -> anyhow::Result<Vec<(String, CheckMenuItem)>> {
    map.insert(chk_backlight.id().clone(), TrayAction::ToggleBacklight);
    submenu.append(chk_backlight)?;
    let mut items = Vec::new();
    if !preset_names.is_empty() {
        submenu.append(&PredefinedMenuItem::separator())?;
        for preset_name in preset_names {
            let item = CheckMenuItem::new(
                format!("Preset: {}", preset_name),
                kbd_color_supported,
                false,
                None,
            );
            map.insert(
                item.id().clone(),
                TrayAction::ApplyColorPreset(preset_name.clone()),
            );
            submenu.append(&item)?;
            items.push((preset_name.clone(), item));
        }
    }
    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_tray_tooltip_honors_units_parked_gpu_and_panic() {
        let mut snap = MonitorSnapshot {
            cpu_temp_c: 65,
            gpu_temp_c: 0,
            gpu_parked: true,
            fan_mode: "Quiet".into(),
            ..Default::default()
        };
        assert_eq!(
            format_tray_tooltip(&snap),
            "OmenMon: CPU 65°C | GPU N/A | Quiet"
        );

        Arc::make_mut(&mut snap.config).temperature_use_fahrenheit = true;
        snap.gpu_parked = false;
        snap.gpu_temp_c = 50;
        snap.guards.thermal_panic_active = true;
        assert_eq!(
            format_tray_tooltip(&snap),
            "OmenMon: CPU 149°F | GPU 122°F | THERMAL PANIC (MAX)"
        );
    }

    #[test]
    fn test_format_tray_tooltip_utf8_safe_truncation_no_panic() {
        // Sweep every alignment around byte 117 with 2-byte (°), 3-byte (日), and 4-byte (🔥) chars
        for pad in 0..8 {
            let suffix = "a".repeat(pad);
            for ch in ["°", "日", "🔥", "é"] {
                let prog = format!("{}{}", suffix, ch.repeat(40));
                let snap = MonitorSnapshot {
                    cpu_temp_c: 72,
                    gpu_temp_c: 64,
                    gpu_parked: false,
                    active_fan_program: Some(prog),
                    ..Default::default()
                };
                let tip = format_tray_tooltip(&snap);
                assert!(
                    tip.len() <= 120,
                    "tooltip exceeded 120 bytes: {}",
                    tip.len()
                );
                assert!(tip.ends_with("..."));
            }
        }
    }

    #[test]
    fn test_battery_care_menu_states_reflect_availability_limit_and_abe_only() {
        // Unavailable -> all disabled & unchecked
        let mut snap = MonitorSnapshot {
            battery_care_available: false,
            battery_care_limit: Some(BatteryCareLimit::Percent80),
            ..Default::default()
        };
        assert_eq!(
            battery_care_menu_states(&snap),
            BatteryCareMenuStates {
                enable_80: false,
                enable_50: false,
                enable_100: false,
                check_80: false,
                check_50: false,
                check_100: false,
            }
        );

        // Full Battery Care Function -> 80/50/100 enabled, active limit checked
        snap.battery_care_available = true;
        snap.battery_care_setting_name = Some("Battery Care Function".into());
        snap.battery_care_limit = Some(BatteryCareLimit::Percent50);
        assert_eq!(
            battery_care_menu_states(&snap),
            BatteryCareMenuStates {
                enable_80: true,
                enable_50: true,
                enable_100: true,
                check_80: false,
                check_50: true,
                check_100: false,
            }
        );

        // Adaptive Battery Extender only -> 50% disabled, 80% & 100% enabled
        snap.battery_care_setting_name = Some(ADAPTIVE_BATTERY_EXTENDER_SETTING_NAME.into());
        snap.battery_care_limit = Some(BatteryCareLimit::Percent80);
        assert_eq!(
            battery_care_menu_states(&snap),
            BatteryCareMenuStates {
                enable_80: true,
                enable_50: false,
                enable_100: true,
                check_80: true,
                check_50: false,
                check_100: false,
            }
        );

        snap.battery_care_limit = Some(BatteryCareLimit::Percent100);
        assert_eq!(
            battery_care_menu_states(&snap),
            BatteryCareMenuStates {
                enable_80: true,
                enable_50: false,
                enable_100: true,
                check_80: false,
                check_50: false,
                check_100: true,
            }
        );
    }

    #[test]
    fn test_update_menu_state_offline_available_checking_and_idle() {
        let mut snap = MonitorSnapshot::default();
        assert_eq!(
            compute_update_menu_state(&snap),
            ("Check for Updates...".to_string(), true)
        );

        snap.update.checking = true;
        assert_eq!(
            compute_update_menu_state(&snap),
            ("Checking for Updates...".to_string(), false)
        );

        snap.update.checking = false;
        snap.update.available_tag = "v2.1.0".into();
        assert_eq!(
            compute_update_menu_state(&snap),
            ("Update Available (v2.1.0)...".to_string(), true)
        );

        snap.update.downloading = true;
        assert_eq!(
            compute_update_menu_state(&snap),
            ("Update Available (v2.1.0)...".to_string(), false)
        );

        snap.update.downloading = false;
        Arc::make_mut(&mut snap.config).network_offline_mode = true;
        assert_eq!(
            compute_update_menu_state(&snap),
            ("Check for Updates (Offline)".to_string(), false)
        );
    }
}
