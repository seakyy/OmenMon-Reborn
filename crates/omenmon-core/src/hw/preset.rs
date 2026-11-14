use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformPreset {
    pub product_id: String,
    pub display_name: String,

    // Fan level (setpoint) registers [krpm] (SRP1, SRP2)
    pub fan_level_reg0: u8,
    pub fan_level_reg1: u8,

    // Fan rate read registers [%] (XGS1, XGS2)
    pub fan_rate_read_reg0: u8,
    pub fan_rate_read_reg1: u8,

    // Fan rate write registers [%] (XSS1, XSS2)
    pub fan_rate_write_reg0: u8,
    pub fan_rate_write_reg1: u8,

    // Fan speed registers (word, little-endian) [rpm] (RPM1, RPM3)
    pub fan_speed_reg0: u8,
    pub fan_speed_reg1: u8,

    // Control registers
    pub countdown_reg: u8, // XFCD (manual mode countdown in seconds)
    pub manual_reg: u8,    // OMCC (manual fan control enable)
    pub mode_reg: u8,      // HPCM (performance mode preset)
    pub switch_reg: u8,    // SFAN (fan off switch)

    // Per-model manual-mode trigger values
    pub manual_value_on: u8,
    pub manual_value_off: u8,

    // Per-model temperature-sensor overrides (0 = use defaults 0x57/0xB7)
    pub temp_cpu_reg: u8,
    pub temp_gpu_reg: u8,
}

impl PlatformPreset {
    /// Standard 2022 layout (Omen 16 b1xxx/k0xxx)
    pub fn default_2022() -> Self {
        Self {
            product_id: "?".into(),
            display_name: "Default (Omen 16 2022)".into(),
            fan_level_reg0: 0x34,    // SRP1 (52)
            fan_level_reg1: 0x35,    // SRP2 (53)
            fan_rate_read_reg0: 0x2E, // XGS1 (46)
            fan_rate_read_reg1: 0x2F, // XGS2 (47)
            fan_rate_write_reg0: 0x2C,// XSS1 (44)
            fan_rate_write_reg1: 0x2D,// XSS2 (45)
            fan_speed_reg0: 0xB0,    // RPM1 (176)
            fan_speed_reg1: 0xB2,    // RPM3 (178)
            countdown_reg: 0x63,     // XFCD (99)
            manual_reg: 0x62,        // OMCC (98)
            mode_reg: 0x95,          // HPCM (149)
            switch_reg: 0xF4,        // SFAN (244)
            manual_value_on: 0x06,
            manual_value_off: 0x00,
            temp_cpu_reg: 0,
            temp_gpu_reg: 0,
        }
    }

    /// 2023+ layout (Victus 16 R0xxx, Omen 16 2023+)
    pub fn default_2023() -> Self {
        Self {
            product_id: "?".into(),
            display_name: "Default 2023+ (Victus/Omen 2023+)".into(),
            fan_level_reg0: 17,      // 0x11
            fan_level_reg1: 18,      // 0x12
            fan_rate_read_reg0: 0x2E, // XGS1
            fan_rate_read_reg1: 0x2F, // XGS2
            fan_rate_write_reg0: 58,  // 0x3A
            fan_rate_write_reg1: 59,  // 0x3B
            fan_speed_reg0: 0xB0,    // RPM1
            fan_speed_reg1: 0xB2,    // RPM3
            countdown_reg: 0x63,     // XFCD
            manual_reg: 0x62,        // OMCC
            mode_reg: 0x95,          // HPCM
            switch_reg: 0xF4,        // SFAN
            manual_value_on: 0x06,
            manual_value_off: 0x00,
            temp_cpu_reg: 0,
            temp_gpu_reg: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_2022_preset() {
        let preset = PlatformPreset::default_2022();
        assert_eq!(preset.fan_level_reg0, 0x34);
        assert_eq!(preset.fan_level_reg1, 0x35);
        assert_eq!(preset.fan_speed_reg0, 0xB0);
        assert_eq!(preset.fan_speed_reg1, 0xB2);
        assert_eq!(preset.manual_reg, 0x62);
        assert_eq!(preset.manual_value_on, 0x06);
    }

    #[test]
    fn test_default_2023_preset() {
        let preset = PlatformPreset::default_2023();
        assert_eq!(preset.fan_level_reg0, 17);
        assert_eq!(preset.fan_level_reg1, 18);
        assert_eq!(preset.fan_rate_write_reg0, 58);
        assert_eq!(preset.fan_rate_write_reg1, 59);
    }
}
