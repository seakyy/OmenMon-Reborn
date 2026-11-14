use crate::error::{OmenError, Result};
use crate::hw::autodetector::AutoDetector;
use crate::hw::bios::BiosSession;
use crate::hw::bios_types::FanMode;
use crate::hw::ec::EmbeddedController;
use crate::hw::preset::PlatformPreset;
use crate::hw::wmi_info::WmiInfo;

pub struct Platform {
    pub bios: Option<BiosSession>,
    pub ec: Option<EmbeddedController>,
    pub product_id: String,
    pub preset: PlatformPreset,
    last_cpu_temp: u8,
    last_gpu_temp: u8,
    gpu_temp_observed: bool,
}

impl Platform {
    pub fn new() -> Result<Self> {
        let wmi_info = WmiInfo::connect().ok();
        let product_id = wmi_info
            .and_then(|w| w.get_baseboard().ok())
            .map(|b| b.product)
            .unwrap_or_else(|| "?".into());

        let bios = BiosSession::connect().ok();
        let ec = EmbeddedController::open().ok();

        // Resolve platform preset
        let mut preset = PlatformPreset::default_2022();
        if let Some(ref controller) = ec {
            if let Ok(dump) = controller.dump() {
                if let Some(detected) = AutoDetector::detect_heuristic(&dump, &product_id) {
                    preset = detected;
                }
            }
        }

        Ok(Self {
            bios,
            ec,
            product_id,
            preset,
            last_cpu_temp: 0,
            last_gpu_temp: 0,
            gpu_temp_observed: false,
        })
    }

    pub fn get_cpu_temperature(&mut self) -> u8 {
        if let Some(ref ec) = self.ec {
            let reg = if self.preset.temp_cpu_reg != 0 {
                self.preset.temp_cpu_reg
            } else {
                0x57 // CPUT
            };
            if let Ok(val) = ec.read_byte(reg) {
                if val > 0 && val < 120 {
                    self.last_cpu_temp = val;
                    return val;
                }
            }
        }

        // Fallback to BIOS thermal sensor
        if let Some(ref bios) = self.bios {
            if let Ok(val) = bios.get_temperature() {
                if val > 0 {
                    self.last_cpu_temp = val;
                    return val;
                }
            }
        }

        self.last_cpu_temp
    }

    pub fn get_gpu_temperature(&mut self) -> u8 {
        if let Some(ref ec) = self.ec {
            let reg = if self.preset.temp_gpu_reg != 0 {
                self.preset.temp_gpu_reg
            } else {
                0xB7 // GPTM
            };
            if let Ok(val) = ec.read_byte(reg) {
                if val > 0 && val < 120 {
                    self.gpu_temp_observed = true;
                    self.last_gpu_temp = val;
                    return val;
                }
            }
        }

        // Fallback to CPU temp if GPU sensor has never been observed
        if !self.gpu_temp_observed {
            return self.get_cpu_temperature();
        }

        self.last_gpu_temp
    }

    pub fn get_max_temperature(&mut self) -> u8 {
        let cpu = self.get_cpu_temperature();
        let gpu = self.get_gpu_temperature();
        cpu.max(gpu)
    }

    pub fn get_fan_speeds(&self) -> (u16, u16) {
        if let Some(ref ec) = self.ec {
            let fan0 = ec.read_word(self.preset.fan_speed_reg0).unwrap_or(0);
            let fan1 = ec.read_word(self.preset.fan_speed_reg1).unwrap_or(0);
            (fan0, fan1)
        } else {
            (0, 0)
        }
    }

    pub fn get_fan_levels(&self) -> (u8, u8) {
        if let Some(ref ec) = self.ec {
            let l0 = ec.read_byte(self.preset.fan_level_reg0).unwrap_or(0);
            let l1 = ec.read_byte(self.preset.fan_level_reg1).unwrap_or(0);
            (l0, l1)
        } else if let Some(ref bios) = self.bios {
            bios.get_fan_level().unwrap_or((0, 0))
        } else {
            (0, 0)
        }
    }

    pub fn set_fan_levels(&self, fan0: u8, fan1: u8) -> Result<()> {
        if let Some(ref ec) = self.ec {
            // Set manual mode
            let _ = ec.write_byte(self.preset.manual_reg, self.preset.manual_value_on);
            let _ = ec.write_byte(self.preset.fan_level_reg0, fan0);
            let _ = ec.write_byte(self.preset.fan_level_reg1, fan1);
            Ok(())
        } else if let Some(ref bios) = self.bios {
            bios.set_fan_level(fan0, fan1)?;
            Ok(())
        } else {
            Err(OmenError::Platform("No hardware interface available to set fan levels".into()))
        }
    }

    pub fn set_fan_mode(&self, mode: FanMode) -> Result<()> {
        if let Some(ref bios) = self.bios {
            bios.set_fan_mode(mode)?;
            Ok(())
        } else {
            Err(OmenError::Platform("BIOS interface required to set fan mode".into()))
        }
    }

    pub fn set_max_fan(&self, enable: bool) -> Result<()> {
        if let Some(ref bios) = self.bios {
            bios.set_max_fan(enable)?;
            Ok(())
        } else {
            Err(OmenError::Platform("BIOS interface required to toggle max fan".into()))
        }
    }
}
