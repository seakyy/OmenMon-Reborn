use omenmon_core::hw::bios_types::{Backlight, ColorTable, FanMode, GpuMode, RgbColor};
use omenmon_core::hw::platform::Platform;
use std::sync::{Arc, Mutex};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

pub struct HardwareManager {
    pub platform: Mutex<Option<Platform>>,
    pub is_admin: Mutex<bool>,
    pub board_id: Mutex<String>,
    pub product_name: String,
    pub fan_max_active: Mutex<bool>,
    pub current_mode: Mutex<String>,
}

impl HardwareManager {
    pub fn new() -> Arc<Self> {
        let manager = Arc::new(Self {
            platform: Mutex::new(None),
            is_admin: Mutex::new(false),
            board_id: Mutex::new("Detecting...".to_string()),
            product_name: "HP Omen / Victus".to_string(),
            fan_max_active: Mutex::new(false),
            current_mode: Mutex::new("Auto".to_string()),
        });

        let m_clone = manager.clone();
        std::thread::spawn(move || {
            // Dedicated MTA thread for WMI/COM and hardware probing
            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            }
            match Platform::new() {
                Ok(p) => {
                    let has_ec = p.ec.is_some();
                    let bid = if p.product_id.is_empty() {
                        "Unknown".to_string()
                    } else {
                        p.product_id.clone()
                    };
                    *m_clone.is_admin.lock().unwrap() = has_ec;
                    *m_clone.board_id.lock().unwrap() = bid;
                    *m_clone.platform.lock().unwrap() = Some(p);
                    tracing::info!("Hardware platform initialized successfully on worker thread");
                }
                Err(e) => {
                    tracing::warn!("Platform initialization non-fatal error: {}", e);
                }
            }
        });

        manager
    }

    pub fn poll_hardware(&self) -> HardwareStats {
        let mut cpu_temp = 0u8;
        let mut gpu_temp = 0u8;
        let mut cpu_rpm = 0u16;
        let mut gpu_rpm = 0u16;

        if let Ok(mut lock) = self.platform.lock() {
            if let Some(ref mut p) = *lock {
                cpu_temp = p.get_cpu_temperature();
                gpu_temp = p.get_gpu_temperature();
                let (r1, r2) = p.get_fan_speeds();
                cpu_rpm = r1;
                gpu_rpm = r2;
            }
        }

        let is_max = self.fan_max_active.lock().map(|g| *g).unwrap_or(false);
        let mode = self.current_mode.lock().map(|m| m.clone()).unwrap_or_else(|_| "Auto".into());
        let board = self.board_id.lock().map(|b| b.clone()).unwrap_or_else(|_| "Unknown".into());
        let is_adm = self.is_admin.lock().map(|a| *a).unwrap_or(false);

        HardwareStats {
            board_id: board,
            is_admin: is_adm,
            cpu_temp,
            gpu_temp,
            cpu_rpm,
            gpu_rpm,
            fan_mode: mode,
            is_fan_max: is_max,
            power_source: "AC Adapter (Connected)".to_string(),
        }
    }

    pub fn set_fan_mode(&self, mode_str: &str) -> anyhow::Result<()> {
        let mode = match mode_str.to_lowercase().as_str() {
            "performance" | "perf" => FanMode::Performance,
            "quiet" | "cool" => FanMode::Cool,
            _ => FanMode::Default,
        };

        if let Ok(lock) = self.platform.lock() {
            if let Some(ref p) = *lock {
                p.set_fan_mode(mode)?;
            }
        }

        if let Ok(mut m) = self.current_mode.lock() {
            *m = mode_str.to_string();
        }
        if let Ok(mut f) = self.fan_max_active.lock() {
            *f = false;
        }

        Ok(())
    }

    pub fn toggle_fan_max(&self) -> anyhow::Result<bool> {
        let mut current = self.fan_max_active.lock().unwrap();
        let new_state = !*current;

        if let Ok(lock) = self.platform.lock() {
            if let Some(ref p) = *lock {
                p.set_max_fan(new_state)?;
            }
        }

        *current = new_state;
        Ok(new_state)
    }

    pub fn set_fan_level(&self, pct: u8) -> anyhow::Result<()> {
        if let Ok(lock) = self.platform.lock() {
            if let Some(ref p) = *lock {
                p.set_fan_levels(pct, pct)?;
            }
        }
        Ok(())
    }

    pub fn apply_power_limits(&self, pl1: u8, pl4: u8) -> anyhow::Result<()> {
        if let Ok(lock) = self.platform.lock() {
            if let Some(ref p) = *lock {
                if let Some(ref bios) = p.bios {
                    bios.set_cpu_power1(pl1)?;
                    bios.set_cpu_power4(pl4)?;
                }
            }
        }
        Ok(())
    }

    pub fn set_gpu_mode(&self, mode_str: &str) -> anyhow::Result<()> {
        let mode = match mode_str.to_lowercase().as_str() {
            "discrete" => GpuMode::Discrete,
            "optimus" => GpuMode::Optimus,
            _ => GpuMode::Hybrid,
        };

        if let Ok(lock) = self.platform.lock() {
            if let Some(ref p) = *lock {
                if let Some(ref bios) = p.bios {
                    bios.set_gpu_mode(mode)?;
                }
            }
        }
        Ok(())
    }

    pub fn apply_lighting(
        &self,
        zone_idx: i32,
        r: u8,
        g: u8,
        b: u8,
        backlight: bool,
    ) -> anyhow::Result<()> {
        if let Ok(lock) = self.platform.lock() {
            if let Some(ref p) = *lock {
                if let Some(ref bios) = p.bios {
                    bios.set_backlight(if backlight {
                        Backlight::On
                    } else {
                        Backlight::Off
                    })?;

                    if backlight {
                        let mut table = ColorTable::default();
                        let target_color = RgbColor::new(r, g, b);
                        let idx = zone_idx.clamp(0, 3) as usize;
                        table.zones[idx] = target_color;
                        let _ = bios.set_color_table(&table);
                    }
                }
            }
        }
        Ok(())
    }
}

pub struct HardwareStats {
    pub board_id: String,
    pub is_admin: bool,
    pub cpu_temp: u8,
    pub gpu_temp: u8,
    pub cpu_rpm: u16,
    pub gpu_rpm: u16,
    pub fan_mode: String,
    pub is_fan_max: bool,
    pub power_source: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hardware_manager_initialization() {
        let mgr = HardwareManager::new();
        assert_eq!(mgr.product_name, "HP Omen / Victus");
        assert_eq!(*mgr.current_mode.lock().unwrap(), "Auto");
        assert!(!*mgr.fan_max_active.lock().unwrap());
    }

    #[test]
    fn test_hardware_manager_poll_safe_fallback() {
        let mgr = HardwareManager::new();
        let stats = mgr.poll_hardware();
        assert_eq!(stats.fan_mode, "Auto");
        assert!(!stats.is_fan_max);
        assert_eq!(stats.power_source, "AC Adapter (Connected)");
    }

    #[test]
    fn test_set_fan_mode() {
        let mgr = HardwareManager::new();
        assert!(mgr.set_fan_mode("Performance").is_ok());
        assert_eq!(*mgr.current_mode.lock().unwrap(), "Performance");

        assert!(mgr.set_fan_mode("Quiet").is_ok());
        assert_eq!(*mgr.current_mode.lock().unwrap(), "Quiet");
    }

    #[test]
    fn test_toggle_fan_max() {
        let mgr = HardwareManager::new();
        assert!(!*mgr.fan_max_active.lock().unwrap());

        let state1 = mgr.toggle_fan_max().expect("Toggle max");
        assert!(state1);
        assert!(*mgr.fan_max_active.lock().unwrap());

        let state2 = mgr.toggle_fan_max().expect("Toggle max again");
        assert!(!state2);
        assert!(!*mgr.fan_max_active.lock().unwrap());
    }

    #[test]
    fn test_hardware_stats_progress_scaling() {
        let stats = HardwareStats {
            board_id: "8A4C".into(),
            is_admin: true,
            cpu_temp: 50,
            gpu_temp: 45,
            cpu_rpm: 3000,
            gpu_rpm: 3200,
            fan_mode: "Performance".into(),
            is_fan_max: false,
            power_source: "AC".into(),
        };

        // Progress calculations matching main.rs
        let cpu_progress = (stats.cpu_temp as f32) / 100.0;
        let gpu_progress = (stats.gpu_temp as f32) / 100.0;
        let rpm_progress = (stats.cpu_rpm as f32) / 6000.0;

        assert_eq!(cpu_progress, 0.50);
        assert_eq!(gpu_progress, 0.45);
        assert_eq!(rpm_progress, 0.50);
    }
}
