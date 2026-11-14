pub mod models;

use crate::error::{ConfigError, Result};
use crate::hw::preset::PlatformPreset;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default = "default_false")]
    pub auto_config: bool,

    #[serde(default = "default_true")]
    pub auto_startup: bool,

    #[serde(default = "default_true")]
    pub bios_error_reporting: bool,

    #[serde(default = "default_heartbeat")]
    pub bios_heartbeat_interval_ms: u32,

    #[serde(default = "default_true")]
    pub bios_heartbeat_pause_on_battery: bool,

    #[serde(default = "default_true")]
    pub ac_flicker_guard: bool,

    #[serde(default = "default_10000")]
    pub ac_flicker_hold_ms: u32,

    #[serde(default = "default_true")]
    pub battery_glitch_guard: bool,

    #[serde(default = "default_30")]
    pub battery_glitch_drop_percent: u8,

    #[serde(default = "default_5000")]
    pub battery_glitch_window_ms: u32,

    #[serde(default = "default_30000")]
    pub battery_glitch_hold_ms: u32,

    #[serde(default = "default_true")]
    pub fan_data_pipe_server: bool,

    #[serde(default)]
    pub color_presets: HashMap<String, String>,

    #[serde(default)]
    pub models: HashMap<String, PlatformPreset>,
}

fn default_false() -> bool { false }
fn default_true() -> bool { true }
fn default_heartbeat() -> u32 { 30000 }
fn default_10000() -> u32 { 10000 }
fn default_5000() -> u32 { 5000 }
fn default_30000() -> u32 { 30000 }
fn default_30() -> u8 { 30 }

impl Default for AppConfig {
    fn default() -> Self {
        let mut color_presets = HashMap::new();
        color_presets.insert("All Amber".into(), "FF8800:FF8800:FF8800:FF8800".into());
        color_presets.insert("All White".into(), "FFFFFF:FFFFFF:FFFFFF:FFFFFF".into());
        color_presets.insert("Cyan Magenta Yellow".into(), "FFFF00:FF0080:3AE5E7:FFFF00".into());
        color_presets.insert("Red Green Blue".into(), "0000FF:00FF00:FF0000:FFFFFF".into());

        Self {
            auto_config: false,
            auto_startup: true,
            bios_error_reporting: true,
            bios_heartbeat_interval_ms: 30000,
            bios_heartbeat_pause_on_battery: true,
            ac_flicker_guard: true,
            ac_flicker_hold_ms: 10000,
            battery_glitch_guard: true,
            battery_glitch_drop_percent: 30,
            battery_glitch_window_ms: 5000,
            battery_glitch_hold_ms: 30000,
            fan_data_pipe_server: true,
            color_presets,
            models: models::load_builtin_models(),
        }
    }
}

impl AppConfig {
    pub fn load_or_default() -> Self {
        if let Some(path) = Self::get_config_path() {
            if path.exists() {
                if let Ok(content) = std::fs::read_to_string(&path) {
                    if let Ok(cfg) = toml::from_str::<AppConfig>(&content) {
                        return cfg;
                    }
                }
            }
        }
        Self::default()
    }

    pub fn save(&self) -> Result<()> {
        if let Some(path) = Self::get_config_path() {
            let toml_str = toml::to_string_pretty(self)
                .map_err(|e| ConfigError::Parse(e.to_string()))?;
            std::fs::write(&path, toml_str)?;
        }
        Ok(())
    }

    pub fn get_preset_for_product(&self, product: &str) -> PlatformPreset {
        if let Some(preset) = self.models.get(product) {
            preset.clone()
        } else {
            PlatformPreset::default_2022()
        }
    }

    fn get_config_path() -> Option<PathBuf> {
        if let Ok(exe_path) = std::env::current_exe() {
            if let Some(parent) = exe_path.parent() {
                return Some(parent.join("omenmon.toml"));
            }
        }
        None
    }
}
