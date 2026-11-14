use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u32)]
pub enum BiosCmd {
    Default = 0x20008,
    Keyboard = 0x20009,
    Legacy = 0x00001,
    GpuMode = 0x00002,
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
        match s.to_lowercase().as_str() {
            "default" | "l2" => Some(Self::Default),
            "performance" | "perf" | "l7" => Some(Self::Performance),
            "cool" | "l4" => Some(Self::Cool),
            "quiet" | "eco" => Some(Self::Quiet),
            "legacydefault" => Some(Self::LegacyDefault),
            "legacyperformance" => Some(Self::LegacyPerformance),
            "legacycool" => Some(Self::LegacyCool),
            "legacyquiet" => Some(Self::Quiet),
            "custom" => Some(Self::Custom),
            _ => {
                if let Ok(v) = s.parse::<u8>() {
                    Some(Self::from_u8(v))
                } else {
                    None
                }
            }
        }
    }

    pub fn from_u8(val: u8) -> Self {
        match val {
            0 => Self::LegacyDefault,
            1 => Self::Boot,
            2 => Self::LegacyCool,
            3 => Self::Quiet,
            4 => Self::LegacyExtreme,
            16 => Self::L0,
            17 => Self::L5,
            32 => Self::L1,
            33 => Self::L6,
            48 => Self::Default,
            49 => Self::Performance,
            64 => Self::L3,
            80 => Self::Cool,
            99 => Self::Custom,
            _other => Self::Default,
        }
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
        match s.to_lowercase().as_str() {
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
        let hex = hex.trim_start_matches('#');
        if hex.len() != 6 {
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

    pub fn to_u32_rgb(&self) -> u32 {
        (self.red as u32) | ((self.green as u32) << 8) | ((self.blue as u32) << 16)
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
            return Self::default();
        }
        let zone_count = data[0].min(3);
        let mut zones = [RgbColor::default(); 4];
        for i in 0..=(zone_count as usize) {
            let offset = COLOR_TABLE_PAD + 3 * i + 1;
            if offset + 2 < data.len() {
                zones[i] = RgbColor::new(data[offset], data[offset + 1], data[offset + 2]);
            }
        }
        Self { zone_count, zones }
    }

    pub fn to_bytes(&self) -> [u8; 128] {
        let mut buf = [0u8; 128];
        buf[0] = self.zone_count;
        for i in 0..=(self.zone_count as usize).min(3) {
            let offset = COLOR_TABLE_PAD + 3 * i + 1;
            buf[offset] = self.zones[i].red;
            buf[offset + 1] = self.zones[i].green;
            buf[offset + 2] = self.zones[i].blue;
        }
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
        [self.custom_tgp, self.ppab, self.d_state, self.peak_temperature]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanLevel {
    pub fan1_level: u8,
    pub fan2_level: u8,
    pub temperature: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FanTable {
    pub fan_count: u8,
    pub level_count: u8,
    pub levels: Vec<FanLevel>,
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

impl Default for SystemData {
    fn default() -> Self {
        Self {
            status_flags: 0,
            unknown2: 0,
            thermal_policy: 0,
            support_flags: 0,
            default_cpu_power_limit4: 0,
            bios_oc: 0,
            gpu_mode_switch: 0,
            default_cpu_power_limit_with_gpu: 0,
        }
    }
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fan_mode_parsing() {
        assert_eq!(FanMode::parse_str("default"), Some(FanMode::Default));
        assert_eq!(FanMode::parse_str("l2"), Some(FanMode::Default));
        assert_eq!(FanMode::parse_str("performance"), Some(FanMode::Performance));
        assert_eq!(FanMode::parse_str("perf"), Some(FanMode::Performance));
        assert_eq!(FanMode::parse_str("l7"), Some(FanMode::Performance));
        assert_eq!(FanMode::parse_str("cool"), Some(FanMode::Cool));
        assert_eq!(FanMode::parse_str("l4"), Some(FanMode::Cool));
        assert_eq!(FanMode::parse_str("quiet"), Some(FanMode::Quiet));
        assert_eq!(FanMode::parse_str("eco"), Some(FanMode::Quiet));
        assert_eq!(FanMode::parse_str("legacydefault"), Some(FanMode::LegacyDefault));
        assert_eq!(FanMode::parse_str("invalid_mode"), None);

        // Constant aliases
        assert_eq!(FanMode::Boot, FanMode::LegacyPerformance);
        assert_eq!(FanMode::Eco, FanMode::Quiet);
        assert_eq!(FanMode::L2, FanMode::Default);
        assert_eq!(FanMode::L7, FanMode::Performance);
        assert_eq!(FanMode::L4, FanMode::Cool);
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
    fn test_rgb_color() {
        let col = RgbColor::new(255, 42, 95);
        assert_eq!(col.red, 255);
        assert_eq!(col.green, 42);
        assert_eq!(col.blue, 95);

        let def = RgbColor::default();
        assert_eq!(def.red, 0);
        assert_eq!(def.green, 0);
        assert_eq!(def.blue, 0);
    }

    #[test]
    fn test_color_table_serialization() {
        let mut table = ColorTable::default();
        table.zone_count = 3;
        table.zones[0] = RgbColor::new(255, 0, 0);
        table.zones[1] = RgbColor::new(0, 255, 0);
        table.zones[2] = RgbColor::new(0, 0, 255);
        table.zones[3] = RgbColor::new(255, 255, 255);

        let bytes = table.to_bytes();
        assert_eq!(bytes[0], 3);

        let restored = ColorTable::from_bytes(&bytes);
        assert_eq!(restored.zone_count, 3);
        assert_eq!(restored.zones[0], RgbColor::new(255, 0, 0));
        assert_eq!(restored.zones[1], RgbColor::new(0, 255, 0));
        assert_eq!(restored.zones[2], RgbColor::new(0, 0, 255));
        assert_eq!(restored.zones[3], RgbColor::new(255, 255, 255));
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

        // Test empty/short slice fallback to default
        let default_power = CpuPowerData::from_bytes(&[1, 2]);
        assert_eq!(default_power, CpuPowerData::default());
    }

    #[test]
    fn test_gpu_power_data_serialization() {
        let power = GpuPowerData {
            custom_tgp: 140,
            ppab: 25,
            d_state: 2,
            peak_temperature: 87,
        };
        let bytes = power.to_bytes();
        assert_eq!(bytes, [140, 25, 2, 87]);

        let restored = GpuPowerData::from_bytes(&bytes);
        assert_eq!(restored, power);

        let default_gpu = GpuPowerData::from_bytes(&[]);
        assert_eq!(default_gpu, GpuPowerData::default());
    }

    #[test]
    fn test_system_data_parsing() {
        let data = [
            0x34, 0x12, // status_flags = 0x1234
            0x05,       // unknown2
            0x01,       // thermal_policy
            0x03,       // support_flags
            0x73,       // limit4 = 115W
            0x01,       // bios_oc
            0x02,       // gpu_mode_switch
            0x2D,       // limit_with_gpu = 45W
        ];
        let sys = SystemData::from_bytes(&data);
        assert_eq!(sys.status_flags, 0x1234);
        assert_eq!(sys.unknown2, 5);
        assert_eq!(sys.thermal_policy, 1);
        assert_eq!(sys.support_flags, 3);
        assert_eq!(sys.default_cpu_power_limit4, 115);
        assert_eq!(sys.bios_oc, 1);
        assert_eq!(sys.gpu_mode_switch, 2);
        assert_eq!(sys.default_cpu_power_limit_with_gpu, 45);

        // Fallback on truncated buffer
        let def = SystemData::from_bytes(&[0x12, 0x34]);
        assert_eq!(def, SystemData::default());
    }

    #[test]
    fn test_fan_table_parsing() {
        let data = [
            2, // fan_count = 2
            3, // level_count = 3
            // Level 0: fan1=20, fan2=20, temp=40
            20, 20, 40,
            // Level 1: fan1=50, fan2=50, temp=65
            50, 50, 65,
            // Level 2: fan1=100, fan2=100, temp=85
            100, 100, 85,
        ];
        let table = FanTable::from_bytes(&data);
        assert_eq!(table.fan_count, 2);
        assert_eq!(table.level_count, 3);
        assert_eq!(table.levels.len(), 3);
        assert_eq!(table.levels[0].temperature, 40);
        assert_eq!(table.levels[0].fan1_level, 20);
        assert_eq!(table.levels[1].temperature, 65);
        assert_eq!(table.levels[1].fan1_level, 50);
        assert_eq!(table.levels[2].temperature, 85);
        assert_eq!(table.levels[2].fan1_level, 100);
    }
}
