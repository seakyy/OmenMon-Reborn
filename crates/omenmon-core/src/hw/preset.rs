use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum RpmEncoding {
    #[default]
    LittleEndian16,
    DirectMultiplier8,
    PeriodEncoded8,
    BiosLevelMirror,
}

impl RpmEncoding {
    pub fn parse_str(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return None;
        }
        // Per C# AutoCal.TryParseEntry: must not start with digit, '-', or '+'
        let first = trimmed.chars().next()?;
        if first.is_ascii_digit() || first == '-' || first == '+' {
            return None;
        }
        match trimmed.to_ascii_lowercase().as_str() {
            "littleendian16" => Some(Self::LittleEndian16),
            "directmultiplier8" => Some(Self::DirectMultiplier8),
            "periodencoded8" => Some(Self::PeriodEncoded8),
            "bioslevelmirror" => Some(Self::BiosLevelMirror),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LittleEndian16 => "LittleEndian16",
            Self::DirectMultiplier8 => "DirectMultiplier8",
            Self::PeriodEncoded8 => "PeriodEncoded8",
            Self::BiosLevelMirror => "BiosLevelMirror",
        }
    }
}

impl fmt::Display for RpmEncoding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanRpmSource {
    pub reg: u8,
    pub encoding: RpmEncoding,
    pub multiplier: u16,
}

impl FanRpmSource {
    pub const fn new(reg: u8, encoding: RpmEncoding, multiplier: u16) -> Self {
        Self {
            reg,
            encoding,
            multiplier,
        }
    }

    pub const fn little_endian_16(reg: u8) -> Self {
        Self::new(reg, RpmEncoding::LittleEndian16, 0)
    }

    pub const fn effective_multiplier(&self) -> u16 {
        if self.multiplier > 0 {
            self.multiplier
        } else {
            100
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum TempPolicy {
    #[default]
    Default,
    MaxOfCputAndWmi,
    EcOnly,
    BiosOnly,
}

impl TempPolicy {
    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "default" => Some(Self::Default),
            "maxofcputandwmi" | "max_of_cput_and_wmi" => Some(Self::MaxOfCputAndWmi),
            "econly" | "ec_only" => Some(Self::EcOnly),
            "biosonly" | "bios_only" => Some(Self::BiosOnly),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::MaxOfCputAndWmi => "MaxOfCputAndWmi",
            Self::EcOnly => "EcOnly",
            Self::BiosOnly => "BiosOnly",
        }
    }
}

impl fmt::Display for TempPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Authoritative 23-board HasMaxFanFreeze list from C# Hardware/FanArray.cs
pub const MAX_FAN_FREEZE_BOARDS: [&str; 23] = [
    "8C30", // Victus 15-fb1000 (#32)
    "8D07", // Victus 15 (#56)
    "8BAD", // Victus 16 (#58)
    "8E35", // Victus 15 (#57)
    "8C77", // Omen 16-wf1012nl (#50)
    "88F4", // Omen (#67)
    "8748", // Omen 17-cb1004ur (#111)
    "8A50", // Victus 15-fa0031dx (#115)
    "8A4F", // Victus 15 (#107)
    "8C9C", // Victus 16-1034NF (#100/#118)
    "8BAB", // Omen/Victus (#128)
    "8BD4", // Victus 16-S0053NT (#132)
    "8D3F", // Omen 16 (#137)
    "8600", // Omen 17 2019 (#149)
    "8BC2", // Victus 16-r0xxx (#175)
    "8E41", // Omen Transcend 14 (#166)
    "8D24", // Omen 16 (#190)
    "8902", // Omen 16 (#190)
    "88FD", // Omen X 16 (#191)
    "878A", // Omen 15 2020
    "8A3D", // Victus 15 (#257)
    "8C3F", // Victus 15 (#256)
    "8E5C", // Victus 15-fa2174ng (#240)
];

pub fn has_max_fan_freeze(product_id: &str) -> bool {
    let pid = product_id.trim();
    if pid.is_empty() {
        return false;
    }
    MAX_FAN_FREEZE_BOARDS
        .iter()
        .any(|b| b.eq_ignore_ascii_case(pid))
}

pub fn is_transcend_14(product_id: &str) -> bool {
    product_id.trim().eq_ignore_ascii_case("8E41")
}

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

    // Optional unified v2.0.0 DeviceProfile attributes on <Model>
    #[serde(default)]
    pub rpm_encoding: Option<RpmEncoding>,
    #[serde(default)]
    pub max_fan_level_safe: Option<u8>,
    #[serde(default)]
    pub single_fan: Option<bool>,
    #[serde(default)]
    pub temp_policy: Option<TempPolicy>,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

impl PlatformPreset {
    /// Standard 2022 layout (Omen 16 b1xxx/k0xxx)
    pub fn default_2022() -> Self {
        Self {
            product_id: "?".into(),
            display_name: "Default (Omen 16 2022)".into(),
            fan_level_reg0: 0x34,      // SRP1 (52)
            fan_level_reg1: 0x35,      // SRP2 (53)
            fan_rate_read_reg0: 0x2E,  // XGS1 (46)
            fan_rate_read_reg1: 0x2F,  // XGS2 (47)
            fan_rate_write_reg0: 0x2C, // XSS1 (44)
            fan_rate_write_reg1: 0x2D, // XSS2 (45)
            fan_speed_reg0: 0xB0,      // RPM1 (176)
            fan_speed_reg1: 0xB2,      // RPM3 (178)
            countdown_reg: 0x63,       // XFCD (99)
            manual_reg: 0x62,          // OMCC (98)
            mode_reg: 0x95,            // HPCM (149)
            switch_reg: 0xF4,          // SFAN (244)
            manual_value_on: 0x06,
            manual_value_off: 0x00,
            temp_cpu_reg: 0,
            temp_gpu_reg: 0,
            rpm_encoding: None,
            max_fan_level_safe: None,
            single_fan: None,
            temp_policy: None,
            capabilities: Vec::new(),
        }
    }

    /// 2023+ layout (Victus 16 R0xxx, Omen 16 2023+)
    pub fn default_2023() -> Self {
        Self {
            product_id: "?".into(),
            display_name: "Default 2023+ (Victus/Omen 2023+)".into(),
            fan_level_reg0: 17,       // 0x11
            fan_level_reg1: 18,       // 0x12
            fan_rate_read_reg0: 0x2E, // XGS1
            fan_rate_read_reg1: 0x2F, // XGS2
            fan_rate_write_reg0: 58,  // 0x3A
            fan_rate_write_reg1: 59,  // 0x3B
            fan_speed_reg0: 0xB0,     // RPM1
            fan_speed_reg1: 0xB2,     // RPM3
            countdown_reg: 0x63,      // XFCD
            manual_reg: 0x62,         // OMCC
            mode_reg: 0x95,           // HPCM
            switch_reg: 0xF4,         // SFAN
            manual_value_on: 0x06,
            manual_value_off: 0x00,
            temp_cpu_reg: 0,
            temp_gpu_reg: 0,
            rpm_encoding: None,
            max_fan_level_safe: None,
            single_fan: None,
            temp_policy: None,
            capabilities: Vec::new(),
        }
    }

    pub fn has_max_fan_freeze(&self) -> bool {
        self.capabilities
            .iter()
            .any(|c| c.eq_ignore_ascii_case("HasMaxFanFreeze"))
            || has_max_fan_freeze(&self.product_id)
    }

    pub fn is_transcend_14(&self) -> bool {
        self.capabilities
            .iter()
            .any(|c| c.eq_ignore_ascii_case("8E41Quirk"))
            || is_transcend_14(&self.product_id)
    }

    pub fn effective_max_fan_level_safe(&self, default_max: u8) -> u8 {
        if let Some(safe) = self.max_fan_level_safe {
            safe.min(default_max)
        } else if self.has_max_fan_freeze() {
            default_max.min(54)
        } else {
            default_max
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

    #[test]
    fn test_all_23_has_max_fan_freeze_boards() {
        assert_eq!(MAX_FAN_FREEZE_BOARDS.len(), 23);
        let expected = [
            "8C30", "8D07", "8BAD", "8E35", "8C77", "88F4", "8748", "8A50", "8A4F", "8C9C", "8BAB",
            "8BD4", "8D3F", "8600", "8BC2", "8E41", "8D24", "8902", "88FD", "878A", "8A3D", "8C3F",
            "8E5C",
        ];
        for board in expected {
            assert!(has_max_fan_freeze(board), "Missing freeze board {}", board);
            assert!(has_max_fan_freeze(&board.to_ascii_lowercase()));
        }
        assert!(!has_max_fan_freeze("8BCD"));
        assert!(!has_max_fan_freeze(""));
        assert!(is_transcend_14("8e41"));
        assert!(!is_transcend_14("8BCD"));
    }

    #[test]
    fn test_rpm_encoding_parsing() {
        assert_eq!(
            RpmEncoding::parse_str("LittleEndian16"),
            Some(RpmEncoding::LittleEndian16)
        );
        assert_eq!(
            RpmEncoding::parse_str("directmultiplier8"),
            Some(RpmEncoding::DirectMultiplier8)
        );
        assert_eq!(
            RpmEncoding::parse_str("PeriodEncoded8"),
            Some(RpmEncoding::PeriodEncoded8)
        );
        assert_eq!(
            RpmEncoding::parse_str("BiosLevelMirror"),
            Some(RpmEncoding::BiosLevelMirror)
        );
        assert_eq!(RpmEncoding::parse_str("0"), None);
        assert_eq!(RpmEncoding::parse_str("-1"), None);
        assert_eq!(RpmEncoding::parse_str("unknown"), None);
    }
}
