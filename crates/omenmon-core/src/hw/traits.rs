use crate::error::{BiosResult, EcResult, Result};
use crate::hw::bios_types::*;
use crate::hw::ec_trace::EcTraceEntry;
use crate::hw::wmi_info::{BaseboardInfo, SystemMetaInfo};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

pub trait EcIo: Send + Sync {
    fn read_byte(&self, reg: u8) -> EcResult<u8>;
    fn read_word(&self, reg: u8) -> EcResult<u16>;
    fn write_byte(&self, reg: u8, val: u8) -> EcResult<()>;
    fn write_word(&self, reg: u8, val: u16) -> EcResult<()>;
    fn dump(&self) -> EcResult<[u8; 256]>;
    fn trace_snapshot(&self) -> Vec<EcTraceEntry>;
    fn is_in_resume_grace(&self) -> bool;
    fn notify_resume(&self, secs: u64);
    fn lock_timeout_count(&self) -> u64;

    /// Total `WaitRead` (OBF) timeout failures observed this session (diagnostic signal;
    /// default `0` for mock implementations).
    fn wait_read_fail_count(&self) -> u64 {
        0
    }

    /// Batched register read. Concrete implementations (`EmbeddedController`) acquire the
    /// `Global\Access_EC` mutex once for the entire batch; mocks fall back to `read_byte`.
    fn read_registers(&self, regs: &[u8], out: &mut [u8]) -> Result<()> {
        if regs.len() != out.len() {
            return Err(crate::error::EcError::InvalidRegister(
                0,
                format!(
                    "read_registers slice length mismatch: regs={} out={}",
                    regs.len(),
                    out.len()
                ),
            )
            .into());
        }
        for (&reg, slot) in regs.iter().zip(out.iter_mut()) {
            *slot = self.read_byte(reg)?;
        }
        Ok(())
    }

    /// Cached PawnIO driver version word queried once when opening the EC handle, if available.
    fn pawnio_version(&self) -> Option<u32> {
        None
    }
}

pub trait BiosClient: Send + Sync {
    fn board_id(&self) -> &str;
    fn send_raw(
        &self,
        cmd: u32,
        cmd_type: u32,
        input: &[u8],
        out_size: usize,
    ) -> BiosResult<Vec<u8>>;
    fn last_warning(&self) -> Option<String> {
        None
    }

    fn get_temperature(&self) -> BiosResult<u8>;
    fn get_fan_count(&self) -> BiosResult<u8>;
    fn get_fan_level(&self) -> BiosResult<(u8, u8)>;
    fn set_fan_level(&self, fan1: u8, fan2: u8) -> BiosResult<()>;
    fn set_fan_mode(&self, mode: FanMode) -> BiosResult<()>;
    fn get_max_fan(&self) -> BiosResult<bool>;
    fn set_max_fan(&self, enable: bool) -> BiosResult<()>;
    fn get_fan_table(&self) -> BiosResult<FanTable>;
    fn set_fan_table(&self, table: &FanTable) -> BiosResult<()>;
    fn get_fan_type(&self) -> BiosResult<u8>;
    fn get_gpu_power(&self) -> BiosResult<GpuPowerData>;
    fn set_gpu_power(&self, power: &GpuPowerData) -> BiosResult<()>;
    fn get_gpu_mode(&self) -> BiosResult<GpuMode>;
    fn set_gpu_mode(&self, mode: GpuMode) -> BiosResult<()>;
    fn get_system_data(&self) -> BiosResult<SystemData>;
    fn get_adapter(&self) -> BiosResult<AdapterStatus>;
    fn get_born_date(&self) -> BiosResult<String>;
    fn get_kbd_type(&self) -> BiosResult<KbdType>;
    fn has_backlight(&self) -> BiosResult<bool>;
    fn get_backlight(&self) -> BiosResult<Backlight>;
    fn set_backlight(&self, val: Backlight) -> BiosResult<()>;
    fn has_kbd_color_support(&self) -> BiosResult<bool>;
    fn get_color_table(&self) -> BiosResult<ColorTable>;
    fn set_color_table(&self, table: &ColorTable) -> BiosResult<()>;
    fn get_anim_table(&self) -> BiosResult<AnimTable>;
    fn set_anim_table(&self, table: &AnimTable) -> BiosResult<()>;
    fn set_cpu_power(&self, power: &CpuPowerData) -> BiosResult<()>;
    fn has_overclock(&self) -> BiosResult<u8>;
    fn has_memory_overclock(&self) -> BiosResult<u8>;
    fn set_memory_xmp(&self, enable: bool) -> BiosResult<()>;
    fn has_undervolt_bios(&self) -> BiosResult<u8>;
    fn get_throttling(&self) -> BiosResult<Throttling>;
    fn set_idle(&self, on: bool) -> BiosResult<()>;

    fn set_cpu_power1(&self, pl1: u8) -> BiosResult<()> {
        self.set_cpu_power(&CpuPowerData {
            limit1: pl1,
            limit2: pl1,
            ..Default::default()
        })
    }

    fn set_cpu_power4(&self, pl4: u8) -> BiosResult<()> {
        self.set_cpu_power(&CpuPowerData {
            limit4: pl4,
            ..Default::default()
        })
    }

    fn set_cpu_power_with_gpu(&self, limit: u8) -> BiosResult<()> {
        self.set_cpu_power(&CpuPowerData {
            limit_with_gpu: limit,
            ..Default::default()
        })
    }

    fn set_gpu_power_level(&self, level: GpuPowerLevel) -> BiosResult<()> {
        self.set_gpu_power(&GpuPowerData::from_level(level))
    }

    fn set_gpu_power_with_interval(
        &self,
        power: &GpuPowerData,
        _interval: Duration,
    ) -> BiosResult<()> {
        self.set_gpu_power(power)
    }
}

pub trait WmiSysInfo: Send + Sync {
    fn get_baseboard(&self) -> Result<BaseboardInfo>;
    fn get_system_info(&self) -> Result<SystemMetaInfo>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerStatus {
    pub ac_online: bool,
    pub battery_percent: Option<u8>,
    pub battery_flag: u8,
}

pub trait PowerStatusSource: Send + Sync {
    fn power_status(&self) -> Result<PowerStatus>;
}

pub struct Win32PowerStatusSource;

impl PowerStatusSource for Win32PowerStatusSource {
    fn power_status(&self) -> Result<PowerStatus> {
        use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        let mut status = SYSTEM_POWER_STATUS::default();
        unsafe {
            GetSystemPowerStatus(&mut status)?;
        }
        Ok(PowerStatus {
            ac_online: status.ACLineStatus == 1,
            battery_percent: if status.BatteryLifePercent == 255 {
                None
            } else {
                Some(status.BatteryLifePercent)
            },
            battery_flag: status.BatteryFlag,
        })
    }
}

pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
    fn sleep(&self, dur: Duration);
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&self, dur: Duration) {
        std::thread::sleep(dur);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TaskKind {
    Gui,
    Key,
    Mux,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStatus {
    pub kind: TaskKind,
    pub exists: bool,
    pub enabled: bool,
}

pub trait TaskSchedulerBackend: Send + Sync {
    fn query_status(&self, kind: TaskKind) -> Result<TaskStatus>;
    fn set_enabled(&self, kind: TaskKind, enabled: bool) -> Result<()>;

    /// Queries the status of a single `TaskKind` (avoiding redundant queries for unrelated tasks).
    fn query_single_status(&self, kind: TaskKind) -> Result<TaskStatus> {
        self.query_status(kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    struct DummyPowerSource(PowerStatus);
    impl PowerStatusSource for DummyPowerSource {
        fn power_status(&self) -> Result<PowerStatus> {
            Ok(self.0)
        }
    }

    struct DummyTaskBackend;
    impl TaskSchedulerBackend for DummyTaskBackend {
        fn query_status(&self, kind: TaskKind) -> Result<TaskStatus> {
            Ok(TaskStatus {
                kind,
                exists: true,
                enabled: false,
            })
        }
        fn set_enabled(&self, _kind: TaskKind, _enabled: bool) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn test_traits_are_object_safe() {
        let _assert_ec: fn(Arc<dyn EcIo>) = |_| {};
        let _assert_bios: fn(Arc<dyn BiosClient>) = |_| {};
        let _assert_wmi: fn(Arc<dyn WmiSysInfo>) = |_| {};
        let _assert_power: fn(Arc<dyn PowerStatusSource>) = |_| {};
        let _assert_clock: fn(Arc<dyn Clock>) = |_| {};
        let _assert_task: fn(Arc<dyn TaskSchedulerBackend>) = |_| {};

        let power: Arc<dyn PowerStatusSource> = Arc::new(DummyPowerSource(PowerStatus {
            ac_online: true,
            battery_percent: Some(95),
            battery_flag: 1,
        }));
        let st = power.power_status().unwrap();
        assert!(st.ac_online);
        assert_eq!(st.battery_percent, Some(95));

        let tasks: Arc<dyn TaskSchedulerBackend> = Arc::new(DummyTaskBackend);
        let ts = tasks.query_status(TaskKind::Gui).unwrap();
        assert_eq!(ts.kind, TaskKind::Gui);
        assert!(ts.exists);
        assert!(!ts.enabled);

        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        let t0 = clock.now();
        clock.sleep(Duration::from_millis(1));
        assert!(clock.now() >= t0);
    }
}
