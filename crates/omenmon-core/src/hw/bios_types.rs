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
