use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u32)]
pub enum BiosCmd {
    Default = 0x20008,
    Keyboard = 0x20009,
    Legacy = 0x00001,
    GpuMode = 0x00002,
}

impl BiosCmd {
    pub fn from_u32(val: u32) -> Option<Self> {
        match val {
            0x20008 => Some(Self::Default),
            0x20009 => Some(Self::Keyboard),
            0x00001 => Some(Self::Legacy),
            0x00002 => Some(Self::GpuMode),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum Backlight {
    Off = 0x64,
    On = 0xE4,
}

impl Backlight {
    pub fn is_on(self) -> bool {
        matches!(self, Backlight::On)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum FanMode {
    LegacyDefault = 0,
    LegacyPerformance = 1,
    LegacyCool = 2,
    Quiet = 3,
    LegacyExtreme = 4,
    L0 = 16,
    L5 = 17,
    L1 = 32,
    L6 = 33,
    Default = 48,
    Performance = 49,
    L3 = 64,
    Cool = 80,
    Custom = 99,
}

#[allow(non_upper_case_globals)]
impl FanMode {
    pub const Boot: Self = Self::LegacyPerformance;
    pub const Eco: Self = Self::Quiet;
    pub const LegacyQuiet: Self = Self::Quiet;
    pub const L8: Self = Self::LegacyExtreme;
    pub const L2: Self = Self::Default;
    pub const L7: Self = Self::Performance;
    pub const L4: Self = Self::Cool;

    pub fn parse_str(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        match trimmed.to_lowercase().as_str() {
            "default" | "l2" => Some(Self::Default),
            "performance" | "perf" | "l7" => Some(Self::Performance),
            "cool" | "l4" => Some(Self::Cool),
            "quiet" | "eco" | "legacyquiet" => Some(Self::Quiet),
            "boot" | "legacyperformance" => Some(Self::LegacyPerformance),
            "legacydefault" => Some(Self::LegacyDefault),
            "legacycool" => Some(Self::LegacyCool),
            "legacyextreme" | "extreme" | "l8" => Some(Self::LegacyExtreme),
            "l0" => Some(Self::L0),
            "l1" => Some(Self::L1),
            "l3" => Some(Self::L3),
            "l5" => Some(Self::L5),
            "l6" => Some(Self::L6),
            "custom" => Some(Self::Custom),
            other => {
                if let Some(hex) = other.strip_prefix("0x") {
                    u8::from_str_radix(hex, 16).ok().and_then(Self::try_from_u8)
                } else if let Some(bin) = other.strip_prefix("0b") {
                    u8::from_str_radix(bin, 2).ok().and_then(Self::try_from_u8)
                } else if let Ok(v) = other.parse::<u8>() {
                    Self::try_from_u8(v)
                } else {
                    None
                }
            }
        }
    }

    /// Strict byte-to-`FanMode` conversion returning `None` for unrecognized raw mode bytes.
    pub fn try_from_u8(val: u8) -> Option<Self> {
        match val {
            0 => Some(Self::LegacyDefault),
            1 => Some(Self::Boot),
            2 => Some(Self::LegacyCool),
            3 => Some(Self::Quiet),
            4 => Some(Self::LegacyExtreme),
            16 => Some(Self::L0),
            17 => Some(Self::L5),
            32 => Some(Self::L1),
            33 => Some(Self::L6),
            48 => Some(Self::Default),
            49 => Some(Self::Performance),
            64 => Some(Self::L3),
            80 => Some(Self::Cool),
            99 => Some(Self::Custom),
            _ => None,
        }
    }

    pub fn from_u8(val: u8) -> Self {
        Self::try_from_u8(val).unwrap_or(Self::Default)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum FanType {
    Unsupported = 0x00,
    Cpu = 0x01,
    Gpu = 0x02,
    Exhaust = 0x03,
    Pump = 0x04,
    Intake = 0x05,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum GpuMode {
    Hybrid = 0x00,
    Discrete = 0x01,
    Optimus = 0x02,
}

impl GpuMode {
    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "hybrid" => Some(Self::Hybrid),
            "discrete" => Some(Self::Discrete),
            "optimus" => Some(Self::Optimus),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum Idle {
    Off = 0x00,
    On = 0x01,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum KbdType {
    Standard = 0x00,
    WithNumPad = 0x01,
    TenKeyLess = 0x02,
    PerKeyRgb = 0x03,
}

impl KbdType {
    pub fn from_u8(val: u8) -> Self {
        match val {
            0 => Self::Standard,
            1 => Self::WithNumPad,
            2 => Self::TenKeyLess,
            3 => Self::PerKeyRgb,
            _ => Self::Standard,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum KbdZone {
    Right = 0x00,
    Middle = 0x01,
    Left = 0x02,
    Wasd = 0x03,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum AdapterStatus {
    NotSupported = 0x00,
    MeetsRequirement = 0x01,
    BelowRequirement = 0x02,
    BatteryPower = 0x03,
    NotFunctioning = 0x04,
    Error = 0xFF,
}

impl AdapterStatus {
    pub fn from_u8(val: u8) -> Self {
        match val {
            0 => Self::NotSupported,
            1 => Self::MeetsRequirement,
            2 => Self::BelowRequirement,
            3 => Self::BatteryPower,
            4 => Self::NotFunctioning,
            _ => Self::Error,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum Throttling {
    Unknown = 0x00,
    On = 0x01,
    Default = 0x04,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub struct RgbColor {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
}

impl RgbColor {
    pub const fn new(red: u8, green: u8, blue: u8) -> Self {
        Self { red, green, blue }
    }

    pub fn from_hex(hex: &str) -> Option<Self> {
        let hex = hex.trim().trim_start_matches('#');
        if !hex.is_ascii() || hex.len() != 6 {
            return None;
        }
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        Some(Self::new(r, g, b))
    }

    pub fn to_hex(&self) -> String {
        format!("{:02X}{:02X}{:02X}", self.red, self.green, self.blue)
    }

    /// Packs as 0x00RRGGBB.
    pub fn to_u32_rgb(&self) -> u32 {
        ((self.red as u32) << 16) | ((self.green as u32) << 8) | (self.blue as u32)
    }

    /// Packs as 0x00BBGGRR (Win32 COLORREF / GDI BGR order).
    pub fn to_u32_bgr(&self) -> u32 {
        (self.red as u32) | ((self.green as u32) << 8) | ((self.blue as u32) << 16)
    }

    pub fn from_u32_rgb(val: u32) -> Self {
        Self {
            red: ((val >> 16) & 0xFF) as u8,
            green: ((val >> 8) & 0xFF) as u8,
            blue: (val & 0xFF) as u8,
        }
    }

    pub fn from_u32_bgr(val: u32) -> Self {
        Self {
            red: (val & 0xFF) as u8,
            green: ((val >> 8) & 0xFF) as u8,
            blue: ((val >> 16) & 0xFF) as u8,
        }
    }
}

pub const COLOR_TABLE_PAD: usize = 24;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorTable {
    pub zone_count: u8,
    pub zones: [RgbColor; 4],
}

impl Default for ColorTable {
    fn default() -> Self {
        Self {
            zone_count: 3,
            zones: [RgbColor::default(); 4],
        }
    }
}

impl ColorTable {
    pub fn from_bytes(data: &[u8]) -> Self {
        if data.is_empty() {
            return Self {
                zone_count: 0,
                ..Default::default()
            };
        }
        let zone_count = data[0].min(3);
        let mut zones = [RgbColor::default(); 4];
        for (i, zone) in zones.iter_mut().enumerate().take(zone_count as usize + 1) {
            let offset = COLOR_TABLE_PAD + 3 * i + 1;
            if offset + 2 < data.len() {
                *zone = RgbColor::new(data[offset], data[offset + 1], data[offset + 2]);
            }
        }
        Self { zone_count, zones }
    }

    pub fn to_bytes(&self) -> [u8; 128] {
        let mut buf = [0u8; 128];
        buf[0] = self.zone_count;
        for (i, zone) in self
            .zones
            .iter()
            .enumerate()
            .take((self.zone_count as usize).min(3) + 1)
        {
            let offset = COLOR_TABLE_PAD + 3 * i + 1;
            buf[offset] = zone.red;
            buf[offset + 1] = zone.green;
            buf[offset + 2] = zone.blue;
        }
        buf
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnimTable {
    pub raw: Vec<u8>,
}

impl Default for AnimTable {
    fn default() -> Self {
        Self {
            raw: vec![0u8; 128],
        }
    }
}

impl AnimTable {
    pub fn from_bytes(data: &[u8]) -> Self {
        let mut raw = vec![0u8; 128];
        let copy_len = data.len().min(128);
        raw[..copy_len].copy_from_slice(&data[..copy_len]);
        Self { raw }
    }

    pub fn to_bytes(&self) -> [u8; 128] {
        let mut buf = [0u8; 128];
        let copy_len = self.raw.len().min(128);
        buf[..copy_len].copy_from_slice(&self.raw[..copy_len]);
        buf
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuPowerData {
    pub limit1: u8,
    pub limit2: u8,
    pub limit4: u8,
    pub limit_with_gpu: u8,
}

impl Default for CpuPowerData {
    fn default() -> Self {
        Self {
            limit1: 0xFF,
            limit2: 0xFF,
            limit4: 0xFF,
            limit_with_gpu: 0xFF,
        }
    }
}

impl CpuPowerData {
    pub fn from_bytes(data: &[u8]) -> Self {
        if data.len() < 4 {
            return Self::default();
        }
        Self {
            limit1: data[0],
            limit2: data[1],
            limit4: data[2],
            limit_with_gpu: data[3],
        }
    }

    pub fn to_bytes(&self) -> [u8; 4] {
        [self.limit1, self.limit2, self.limit4, self.limit_with_gpu]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum GpuPowerLevel {
    Minimum = 0x00,
    Medium = 0x01,
    Maximum = 0x02,
}

impl GpuPowerLevel {
    pub fn parse_str(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "min" | "minimum" | "default" => Some(Self::Minimum),
            "med" | "medium" | "mid" | "middle" => Some(Self::Medium),
            "max" | "maximum" => Some(Self::Maximum),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuPowerData {
    pub custom_tgp: u8,
    pub ppab: u8,
    pub d_state: u8,
    pub peak_temperature: u8,
}

impl Default for GpuPowerData {
    fn default() -> Self {
        Self {
            custom_tgp: 0,
            ppab: 0,
            d_state: 1,
            peak_temperature: 0,
        }
    }
}

impl GpuPowerData {
    pub fn from_level(level: GpuPowerLevel) -> Self {
        match level {
            GpuPowerLevel::Minimum => Self {
                custom_tgp: 0,
                ppab: 0,
                d_state: 1,
                peak_temperature: 0,
            },
            GpuPowerLevel::Medium => Self {
                custom_tgp: 1,
                ppab: 0,
                d_state: 1,
                peak_temperature: 0,
            },
            GpuPowerLevel::Maximum => Self {
                custom_tgp: 1,
                ppab: 1,
                d_state: 1,
                peak_temperature: 0,
            },
        }
    }

    pub fn from_bytes(data: &[u8]) -> Self {
        if data.len() < 4 {
            return Self::default();
        }
        Self {
            custom_tgp: data[0],
            ppab: data[1],
            d_state: data[2],
            peak_temperature: data[3],
        }
    }

    pub fn to_bytes(&self) -> [u8; 4] {
        [
            self.custom_tgp,
            self.ppab,
            self.d_state,
            self.peak_temperature,
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanLevel {
    pub fan1_level: u8,
    pub fan2_level: u8,
    pub temperature: u8,
}

#[derive(Debug, Clone, Eq, Serialize, Deserialize)]
pub struct FanTable {
    pub fan_count: u8,
    pub level_count: u8,
    pub levels: Vec<FanLevel>,
}

impl PartialEq for FanTable {
    fn eq(&self, other: &Self) -> bool {
        let count_a = (self.level_count as usize).min(self.levels.len()).min(42);
        let count_b = (other.level_count as usize).min(other.levels.len()).min(42);
        self.fan_count == other.fan_count
            && count_a == count_b
            && self.levels[..count_a] == other.levels[..count_b]
    }
}

impl Default for FanTable {
    fn default() -> Self {
        Self {
            fan_count: 2,
            level_count: 0,
            levels: Vec::new(),
        }
    }
}

impl FanTable {
    pub fn from_bytes(data: &[u8]) -> Self {
        if data.len() < 2 {
            return Self::default();
        }
        let fan_count = data[0];
        let level_count = (data[1] as usize).min(42);
        let mut levels = Vec::with_capacity(level_count);

        for i in 0..level_count {
            let offset = 2 + 3 * i;
            if offset + 2 < data.len() {
                levels.push(FanLevel {
                    fan1_level: data[offset],
                    fan2_level: data[offset + 1],
                    temperature: data[offset + 2],
                });
            }
        }

        Self {
            fan_count,
            level_count: levels.len() as u8,
            levels,
        }
    }

    pub fn to_bytes(&self) -> [u8; 128] {
        let mut buf = [0u8; 128];
        let count = (self.level_count as usize).min(self.levels.len()).min(42);
        buf[0] = self.fan_count;
        buf[1] = count as u8;
        for (i, lvl) in self.levels.iter().take(count).enumerate() {
            let offset = 2 + 3 * i;
            buf[offset] = lvl.fan1_level;
            buf[offset + 1] = lvl.fan2_level;
            buf[offset + 2] = lvl.temperature;
        }
        buf
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct SysGpuModeSwitch(pub u8);

impl SysGpuModeSwitch {
    pub const UNSET0: Self = Self(0x01);
    pub const UNSET1: Self = Self(0x02);
    pub const SUPPORTED4: Self = Self(0x04);
    pub const SUPPORTED8: Self = Self(0x08);
    pub const UNSET4: Self = Self(0x10);
    pub const UNSET5: Self = Self(0x20);
    pub const UNSET6: Self = Self(0x40);
    pub const UNSET7: Self = Self(0x80);

    pub const fn is_supported(&self) -> bool {
        (self.0 & (Self::SUPPORTED4.0 | Self::SUPPORTED8.0)) != 0
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemData {
    pub status_flags: u16,
    pub unknown2: u8,
    pub thermal_policy: u8,
    pub support_flags: u8,
    pub default_cpu_power_limit4: u8,
    pub bios_oc: u8,
    pub gpu_mode_switch: u8,
    pub default_cpu_power_limit_with_gpu: u8,
}

impl SystemData {
    pub fn from_bytes(data: &[u8]) -> Self {
        if data.len() < 9 {
            return Self::default();
        }
        Self {
            status_flags: (data[1] as u16) << 8 | (data[0] as u16),
            unknown2: data[2],
            thermal_policy: data[3],
            support_flags: data[4],
            default_cpu_power_limit4: data[5],
            bios_oc: data[6],
            gpu_mode_switch: data[7],
            default_cpu_power_limit_with_gpu: data[8],
        }
    }

    pub fn gpu_mode_switch_flags(&self) -> SysGpuModeSwitch {
        SysGpuModeSwitch(self.gpu_mode_switch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fan_mode_parsing() {
        assert_eq!(FanMode::parse_str("default"), Some(FanMode::Default));
        assert_eq!(FanMode::parse_str("l2"), Some(FanMode::Default));
        assert_eq!(
            FanMode::parse_str("performance"),
            Some(FanMode::Performance)
        );
        assert_eq!(FanMode::parse_str("perf"), Some(FanMode::Performance));
        assert_eq!(FanMode::parse_str("l7"), Some(FanMode::Performance));
        assert_eq!(FanMode::parse_str("cool"), Some(FanMode::Cool));
        assert_eq!(FanMode::parse_str("l4"), Some(FanMode::Cool));
        assert_eq!(FanMode::parse_str("quiet"), Some(FanMode::Quiet));
        assert_eq!(FanMode::parse_str("eco"), Some(FanMode::Quiet));
        assert_eq!(FanMode::parse_str("boot"), Some(FanMode::LegacyPerformance));
        assert_eq!(FanMode::parse_str("l0"), Some(FanMode::L0));
        assert_eq!(FanMode::parse_str("l1"), Some(FanMode::L1));
        assert_eq!(FanMode::parse_str("l3"), Some(FanMode::L3));
        assert_eq!(FanMode::parse_str("l5"), Some(FanMode::L5));
        assert_eq!(FanMode::parse_str("l6"), Some(FanMode::L6));
        assert_eq!(FanMode::parse_str("l8"), Some(FanMode::LegacyExtreme));
        assert_eq!(FanMode::parse_str("extreme"), Some(FanMode::LegacyExtreme));
        assert_eq!(
            FanMode::parse_str("legacydefault"),
            Some(FanMode::LegacyDefault)
        );
        assert_eq!(FanMode::parse_str("0x31"), Some(FanMode::Performance));
        assert_eq!(FanMode::parse_str("48"), Some(FanMode::Default));
        assert_eq!(FanMode::parse_str("invalid_mode"), None);
        // Unknown numeric bytes must be rejected instead of silently falling back to LegacyDefault
        assert_eq!(FanMode::parse_str("255"), None);
        assert_eq!(FanMode::parse_str("0xFF"), None);
        assert_eq!(FanMode::parse_str("0b11111111"), None);
        assert_eq!(FanMode::parse_str("42"), None);
        assert_eq!(FanMode::try_from_u8(0x31), Some(FanMode::Performance));
        assert_eq!(FanMode::try_from_u8(0xFF), None);

        // Constant aliases
        assert_eq!(FanMode::Boot, FanMode::LegacyPerformance);
        assert_eq!(FanMode::Eco, FanMode::Quiet);
        assert_eq!(FanMode::L2, FanMode::Default);
        assert_eq!(FanMode::L7, FanMode::Performance);
        assert_eq!(FanMode::L4, FanMode::Cool);
        assert_eq!(FanMode::L8, FanMode::LegacyExtreme);
    }

    #[test]
    fn test_gpu_mode_parsing() {
        assert_eq!(GpuMode::parse_str("hybrid"), Some(GpuMode::Hybrid));
        assert_eq!(GpuMode::parse_str("discrete"), Some(GpuMode::Discrete));
        assert_eq!(GpuMode::parse_str("optimus"), Some(GpuMode::Optimus));
        assert_eq!(GpuMode::parse_str("other"), None);
    }

    #[test]
    fn test_backlight() {
        assert!(Backlight::On.is_on());
        assert!(!Backlight::Off.is_on());
        assert_eq!(Backlight::On as u8, 0xE4);
        assert_eq!(Backlight::Off as u8, 0x64);
    }

    #[test]
    fn test_rgb_color_packing_rgb_and_bgr() {
        let col = RgbColor::new(0xFF, 0x88, 0x00);
        assert_eq!(col.to_u32_rgb(), 0x00FF8800);
        assert_eq!(col.to_u32_bgr(), 0x000088FF);
        assert_eq!(RgbColor::from_u32_rgb(0x00FF8800), col);
        assert_eq!(RgbColor::from_u32_bgr(0x000088FF), col);
        assert_eq!(RgbColor::from_hex("#FF8800"), Some(col));
        assert_eq!(col.to_hex(), "FF8800");
        // Multi-byte UTF-8 inputs whose byte length happens to be 6 must return None, never panic
        assert_eq!(RgbColor::from_hex("日本"), None);
        assert_eq!(RgbColor::from_hex("ééé"), None);
        assert_eq!(RgbColor::from_hex("#日本"), None);
    }

    #[test]
    fn test_color_table_serialization() {
        let table = ColorTable {
            zone_count: 3,
            zones: [
                RgbColor::new(255, 0, 0),
                RgbColor::new(0, 255, 0),
                RgbColor::new(0, 0, 255),
                RgbColor::new(255, 255, 255),
            ],
        };

        let bytes = table.to_bytes();
        assert_eq!(bytes[0], 3);

        let restored = ColorTable::from_bytes(&bytes);
        assert_eq!(restored.zone_count, 3);
        assert_eq!(restored.zones[0], RgbColor::new(255, 0, 0));
        assert_eq!(restored.zones[1], RgbColor::new(0, 255, 0));
        assert_eq!(restored.zones[2], RgbColor::new(0, 0, 255));
        assert_eq!(restored.zones[3], RgbColor::new(255, 255, 255));

        let empty = ColorTable::from_bytes(&[]);
        assert_eq!(empty.zone_count, 0);
    }

    #[test]
    fn test_anim_table_roundtrip() {
        let mut raw = vec![0u8; 128];
        raw[0] = 0xAA;
        raw[127] = 0x55;
        let anim = AnimTable::from_bytes(&raw);
        let bytes = anim.to_bytes();
        assert_eq!(bytes[0], 0xAA);
        assert_eq!(bytes[127], 0x55);
        assert_eq!(AnimTable::from_bytes(&bytes), anim);
    }

    #[test]
    fn test_cpu_power_data_serialization() {
        let power = CpuPowerData {
            limit1: 65,
            limit2: 85,
            limit4: 115,
            limit_with_gpu: 45,
        };
        let bytes = power.to_bytes();
        assert_eq!(bytes, [65, 85, 115, 45]);

        let restored = CpuPowerData::from_bytes(&bytes);
        assert_eq!(restored, power);

        let default_power = CpuPowerData::from_bytes(&[1, 2]);
        assert_eq!(default_power, CpuPowerData::default());
    }

    #[test]
    fn test_gpu_power_level_and_serialization() {
        assert_eq!(
            GpuPowerLevel::parse_str("min"),
            Some(GpuPowerLevel::Minimum)
        );
        assert_eq!(GpuPowerLevel::parse_str("mid"), Some(GpuPowerLevel::Medium));
        assert_eq!(
            GpuPowerLevel::parse_str("max"),
            Some(GpuPowerLevel::Maximum)
        );
        assert_eq!(GpuPowerLevel::parse_str("bad"), None);

        let max = GpuPowerData::from_level(GpuPowerLevel::Maximum);
        assert_eq!(max.custom_tgp, 1);
        assert_eq!(max.ppab, 1);
        assert_eq!(max.d_state, 1);
        assert_eq!(max.peak_temperature, 0);

        let power = GpuPowerData {
            custom_tgp: 140,
            ppab: 25,
            d_state: 2,
            peak_temperature: 87,
        };
        let bytes = power.to_bytes();
        assert_eq!(bytes, [140, 25, 2, 87]);
        assert_eq!(GpuPowerData::from_bytes(&bytes), power);
        assert_eq!(GpuPowerData::from_bytes(&[]), GpuPowerData::default());
    }

    #[test]
    fn test_system_data_parsing_and_gpu_mode_switch() {
        let data = [
            0x34, 0x12, // status_flags = 0x1234
            0x05, // unknown2
            0x01, // thermal_policy
            0x03, // support_flags
            0x73, // limit4 = 115W
            0x01, // bios_oc
            0x04, // gpu_mode_switch (SUPPORTED4)
            0x2D, // limit_with_gpu = 45W
        ];
        let sys = SystemData::from_bytes(&data);
        assert_eq!(sys.status_flags, 0x1234);
        assert_eq!(sys.unknown2, 5);
        assert_eq!(sys.thermal_policy, 1);
        assert_eq!(sys.support_flags, 3);
        assert_eq!(sys.default_cpu_power_limit4, 115);
        assert_eq!(sys.bios_oc, 1);
        assert_eq!(sys.gpu_mode_switch, 0x04);
        assert!(sys.gpu_mode_switch_flags().is_supported());
        assert!(!SysGpuModeSwitch(0x03).is_supported());
        assert!(SysGpuModeSwitch(0x08).is_supported());
        assert_eq!(sys.default_cpu_power_limit_with_gpu, 45);

        let def = SystemData::from_bytes(&[0x12, 0x34]);
        assert_eq!(def, SystemData::default());
    }

    #[test]
    fn test_fan_table_42_level_roundtrip_and_clamp() {
        let levels: Vec<FanLevel> = (0..50)
            .map(|i| FanLevel {
                fan1_level: i as u8,
                fan2_level: (i * 2) as u8,
                temperature: (30 + i) as u8,
            })
            .collect();
        let oversized = FanTable {
            fan_count: 2,
            level_count: 50,
            levels,
        };
        let bytes = oversized.to_bytes();
        assert_eq!(bytes[0], 2);
        assert_eq!(bytes[1], 42);
        let restored = FanTable::from_bytes(&bytes);
        assert_eq!(restored.fan_count, 2);
        assert_eq!(restored.level_count, 42);
        assert_eq!(restored.levels.len(), 42);
        assert_eq!(restored.levels[41].temperature, 71);
        // Structural equality compares clamped effective entries
        assert_eq!(restored, oversized);
    }
}
