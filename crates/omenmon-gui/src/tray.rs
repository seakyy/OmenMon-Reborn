use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent};

pub enum TrayAction {
    ToggleWindow,
    ShowWindow,
    SetFanMode(String),
    ToggleFanMax,
    ToggleBacklight,
    Exit,
}

pub struct SystemTray {
    _tray_icon: TrayIcon,
    _menu: Menu,
    item_show: MenuItem,
    item_mode_auto: MenuItem,
    item_mode_perf: MenuItem,
    item_mode_quiet: MenuItem,
    item_mode_max: MenuItem,
    item_backlight: MenuItem,
    item_exit: MenuItem,
}

impl SystemTray {
    pub fn new() -> anyhow::Result<Self> {
        let menu = Menu::new();

        let item_show = MenuItem::new("Show OmenMon Dashboard", true, None);
        let item_exit = MenuItem::new("Exit OmenMon", true, None);

        let item_mode_auto = MenuItem::new("Auto / Default", true, None);
        let item_mode_perf = MenuItem::new("Performance", true, None);
        let item_mode_quiet = MenuItem::new("Quiet / Cool", true, None);
        let item_mode_max = MenuItem::new("Max Fans (100%)", true, None);

        let fan_submenu = Submenu::new("Cooling Profiles", true);
        fan_submenu.append(&item_mode_auto)?;
        fan_submenu.append(&item_mode_perf)?;
        fan_submenu.append(&item_mode_quiet)?;
        fan_submenu.append(&PredefinedMenuItem::separator())?;
        fan_submenu.append(&item_mode_max)?;

        let item_backlight = MenuItem::new("Toggle Keyboard Backlight", true, None);

        menu.append(&item_show)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&fan_submenu)?;
        menu.append(&item_backlight)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&item_exit)?;

        // Load icon from embedded bytes
        let icon_bytes = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Resources/IconTray.ico"));
        let image = image::load_from_memory(icon_bytes)?.to_rgba8();
        let (width, height) = image.dimensions();
        let icon = tray_icon::Icon::from_rgba(image.into_raw(), width, height)?;

        let tray_icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu.clone()))
            .with_tooltip("OmenMon Reborn v2.0.0")
            .with_icon(icon)
            .build()?;

        Ok(Self {
            _tray_icon: tray_icon,
            _menu: menu,
            item_show,
            item_mode_auto,
            item_mode_perf,
            item_mode_quiet,
            item_mode_max,
            item_backlight,
            item_exit,
        })
    }

    pub fn set_tooltip(&self, tooltip: &str) {
        let _ = self._tray_icon.set_tooltip(Some(tooltip));
    }

    pub fn poll_events<F>(&self, mut callback: F)
    where
        F: FnMut(TrayAction),
    {
        // Poll TrayIconEvents (e.g. left click)
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                ..
            } = event
            {
                callback(TrayAction::ToggleWindow);
            }
        }

        // Poll MenuEvents
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == self.item_show.id() {
                callback(TrayAction::ShowWindow);
            } else if event.id == self.item_mode_auto.id() {
                callback(TrayAction::SetFanMode("Auto".to_string()));
            } else if event.id == self.item_mode_perf.id() {
                callback(TrayAction::SetFanMode("Performance".to_string()));
            } else if event.id == self.item_mode_quiet.id() {
                callback(TrayAction::SetFanMode("Quiet".to_string()));
            } else if event.id == self.item_mode_max.id() {
                callback(TrayAction::ToggleFanMax);
            } else if event.id == self.item_backlight.id() {
                callback(TrayAction::ToggleBacklight);
            } else if event.id == self.item_exit.id() {
                callback(TrayAction::Exit);
            }
        }
    }
}
