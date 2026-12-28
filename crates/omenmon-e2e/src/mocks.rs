use omenmon_core::error::{BiosError, BiosResult, EcError, EcResult, OmenError, Result};
use omenmon_core::hw::bios::BiosTransport;
use omenmon_core::hw::bios_types::*;
use omenmon_core::hw::ec::{EcCommand, EcLockBackend, EcLockGuard, EcPort, EcPortIo, EcStatus};
use omenmon_core::hw::ec_trace::{EcTrace, EcTraceEntry};
use omenmon_core::hw::traits::{
    BiosClient, Clock, EcIo, PowerStatus, PowerStatusSource, TaskKind, TaskSchedulerBackend,
    TaskStatus, WmiSysInfo,
};
use omenmon_core::hw::wmi_info::{BaseboardInfo, SystemMetaInfo};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

struct SharedLockState {
    locked: Mutex<bool>,
    cv: Condvar,
}

/// Guard returned by `MockEcLockBackend`.
pub struct MockLockGuard {
    active: Arc<AtomicUsize>,
    state: Arc<SharedLockState>,
}

impl EcLockGuard for MockLockGuard {}

impl Drop for MockLockGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::SeqCst);
        let mut locked = self.state.locked.lock().unwrap();
        *locked = false;
        self.state.cv.notify_one();
    }
}

/// Deterministic mock for `EcLockBackend` providing real mutual exclusion, lock counts, and injected timeouts.
#[derive(Clone)]
pub struct MockEcLockBackend {
    fail_timeout: Arc<AtomicBool>,
    fail_open: Arc<AtomicBool>,
    lock_count: Arc<AtomicU64>,
    active_locks: Arc<AtomicUsize>,
    max_concurrent: Arc<AtomicUsize>,
    state: Arc<SharedLockState>,
}

impl Default for MockEcLockBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MockEcLockBackend {
    pub fn new() -> Self {
        Self {
            fail_timeout: Arc::new(AtomicBool::new(false)),
            fail_open: Arc::new(AtomicBool::new(false)),
            lock_count: Arc::new(AtomicU64::new(0)),
            active_locks: Arc::new(AtomicUsize::new(0)),
            max_concurrent: Arc::new(AtomicUsize::new(0)),
            state: Arc::new(SharedLockState {
                locked: Mutex::new(false),
                cv: Condvar::new(),
            }),
        }
    }

    pub fn with_timeout(self, timeout: bool) -> Self {
        self.fail_timeout.store(timeout, Ordering::SeqCst);
        self
    }

    pub fn with_open_failure(self, fail: bool) -> Self {
        self.fail_open.store(fail, Ordering::SeqCst);
        self
    }

    pub fn set_timeout(&self, timeout: bool) {
        self.fail_timeout.store(timeout, Ordering::SeqCst);
    }

    pub fn lock_count(&self) -> u64 {
        self.lock_count.load(Ordering::SeqCst)
    }

    pub fn max_concurrent_locks(&self) -> usize {
        self.max_concurrent.load(Ordering::SeqCst)
    }
}

impl EcLockBackend for MockEcLockBackend {
    fn lock(&self, timeout_ms: u32) -> EcResult<Box<dyn EcLockGuard>> {
        if self.fail_open.load(Ordering::SeqCst) {
            return Err(EcError::MutexOpenFailed("mock open failure".into()));
        }
        if self.fail_timeout.load(Ordering::SeqCst) {
            return Err(EcError::MutexTimeout(timeout_ms));
        }

        let mut locked = self.state.locked.lock().unwrap();
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.max(500) as u64);
        while *locked {
            let now = Instant::now();
            if now >= deadline {
                return Err(EcError::MutexTimeout(timeout_ms));
            }
            let (guard, wait_res) = self
                .state
                .cv
                .wait_timeout(locked, deadline.saturating_duration_since(now))
                .unwrap();
            locked = guard;
            if *locked && wait_res.timed_out() {
                return Err(EcError::MutexTimeout(timeout_ms));
            }
        }
        *locked = true;
        drop(locked);

        self.lock_count.fetch_add(1, Ordering::SeqCst);
        let cur = self.active_locks.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.max_concurrent.fetch_max(cur, Ordering::SeqCst);
        Ok(Box::new(MockLockGuard {
            active: self.active_locks.clone(),
            state: self.state.clone(),
        }))
    }
}

/// Deterministic mock for low-level 0x62/0x66 EC port I/O.
pub struct MockEcPortIo {
    regs: Arc<Mutex<[u8; 256]>>,
    pending_cmd: Mutex<Option<u8>>,
    pending_reg: Mutex<Option<u8>>,
    read_queue: Mutex<Option<VecDeque<u8>>>,
    fail_reads: AtomicBool,
    fail_writes: AtomicBool,
    forbid_writes: AtomicBool,
    fail_after_writes: Mutex<Option<usize>>,
    obf_never_ready: AtomicBool,
    ibf_always_busy: AtomicBool,
    read_count: AtomicU64,
    write_count: AtomicU64,
    data_write_count: AtomicU64,
}

impl Default for MockEcPortIo {
    fn default() -> Self {
        Self::new([0u8; 256])
    }
}

impl MockEcPortIo {
    pub fn new(initial: [u8; 256]) -> Self {
        Self {
            regs: Arc::new(Mutex::new(initial)),
            pending_cmd: Mutex::new(None),
            pending_reg: Mutex::new(None),
            read_queue: Mutex::new(None),
            fail_reads: AtomicBool::new(false),
            fail_writes: AtomicBool::new(false),
            forbid_writes: AtomicBool::new(false),
            fail_after_writes: Mutex::new(None),
            obf_never_ready: AtomicBool::new(false),
            ibf_always_busy: AtomicBool::new(false),
            read_count: AtomicU64::new(0),
            write_count: AtomicU64::new(0),
            data_write_count: AtomicU64::new(0),
        }
    }

    pub fn with_read_sequence(seq: Vec<u8>) -> Self {
        let s = Self::new([0u8; 256]);
        *s.read_queue.lock().unwrap() = Some(seq.into());
        s
    }

    pub fn forbid_writes(self) -> Self {
        self.forbid_writes.store(true, Ordering::SeqCst);
        self
    }

    pub fn with_fail_reads(self, fail: bool) -> Self {
        self.fail_reads.store(fail, Ordering::SeqCst);
        self
    }

    pub fn with_fail_writes(self, fail: bool) -> Self {
        self.fail_writes.store(fail, Ordering::SeqCst);
        self
    }

    pub fn with_fail_after_writes(self, count: usize) -> Self {
        *self.fail_after_writes.lock().unwrap() = Some(count);
        self
    }

    pub fn with_obf_never_ready(self, stuck: bool) -> Self {
        self.obf_never_ready.store(stuck, Ordering::SeqCst);
        self
    }

    pub fn with_ibf_always_busy(self, busy: bool) -> Self {
        self.ibf_always_busy.store(busy, Ordering::SeqCst);
        self
    }

    pub fn read_count(&self) -> u64 {
        self.read_count.load(Ordering::SeqCst)
    }

    pub fn write_count(&self) -> u64 {
        self.write_count.load(Ordering::SeqCst)
    }

    pub fn data_write_count(&self) -> u64 {
        self.data_write_count.load(Ordering::SeqCst)
    }

    pub fn regs_snapshot(&self) -> [u8; 256] {
        *self.regs.lock().unwrap()
    }
}

impl EcPortIo for MockEcPortIo {
    fn read_io_port(&self, port: u32) -> EcResult<u8> {
        self.read_count.fetch_add(1, Ordering::SeqCst);
        if self.fail_reads.load(Ordering::SeqCst) {
            return Err(EcError::ExecuteFailed(format!(
                "mock read_io_port(0x{:X}) failure",
                port
            )));
        }
        if port == EcPort::Command as u32 {
            if self.ibf_always_busy.load(Ordering::SeqCst) {
                return Ok(EcStatus::InFull as u8);
            }
            if self.obf_never_ready.load(Ordering::SeqCst) {
                return Ok(0);
            }
            return Ok(EcStatus::OutFull as u8);
        }
        if port == EcPort::Data as u32 {
            if let Some(ref mut q) = *self.read_queue.lock().unwrap()
                && let Some(val) = q.pop_front()
            {
                return Ok(val);
            }
            let reg = self.pending_reg.lock().unwrap().unwrap_or(0);
            return Ok(self.regs.lock().unwrap()[reg as usize]);
        }
        Ok(0)
    }

    fn write_io_port(&self, port: u32, value: u8) -> EcResult<()> {
        let idx = self.write_count.fetch_add(1, Ordering::SeqCst) as usize;
        if let Some(limit) = *self.fail_after_writes.lock().unwrap()
            && idx >= limit
        {
            return Err(EcError::ExecuteFailed(format!(
                "mock write_io_port(0x{:X}) injected failure at #{}",
                port, idx
            )));
        }
        if self.fail_writes.load(Ordering::SeqCst) {
            return Err(EcError::ExecuteFailed(format!(
                "mock write_io_port(0x{:X}) failure",
                port
            )));
        }
        if port == EcPort::Command as u32 {
            if self.forbid_writes.load(Ordering::SeqCst) && value == EcCommand::Write as u8 {
                panic!(
                    "Safety violation: EC Write command (0x81) issued on write-forbidden MockEcPortIo"
                );
            }
            *self.pending_cmd.lock().unwrap() = Some(value);
            *self.pending_reg.lock().unwrap() = None;
        } else if port == EcPort::Data as u32 {
            let cmd = *self.pending_cmd.lock().unwrap();
            let mut preg = self.pending_reg.lock().unwrap();
            if preg.is_none() {
                *preg = Some(value);
            } else if cmd == Some(EcCommand::Write as u8) {
                if self.forbid_writes.load(Ordering::SeqCst) {
                    panic!(
                        "Safety violation: EC Data write issued on write-forbidden MockEcPortIo"
                    );
                }
                let r = preg.unwrap();
                self.regs.lock().unwrap()[r as usize] = value;
                self.data_write_count.fetch_add(1, Ordering::SeqCst);
                *preg = None;
            }
        }
        Ok(())
    }
}

/// High-level `EcIo` mock for direct trait tests and write-count assertions.
pub struct MockEcIo {
    regs: Mutex<[u8; 256]>,
    trace: EcTrace,
    forbid_writes: AtomicBool,
    fail_dump: AtomicBool,
    write_count: AtomicU64,
    read_count: AtomicU64,
    dump_count: AtomicU64,
    lock_timeouts: AtomicU64,
    resume_grace_until: Mutex<Option<Instant>>,
}

impl MockEcIo {
    pub fn new(initial: [u8; 256]) -> Self {
        Self {
            regs: Mutex::new(initial),
            trace: EcTrace::new(),
            forbid_writes: AtomicBool::new(false),
            fail_dump: AtomicBool::new(false),
            write_count: AtomicU64::new(0),
            read_count: AtomicU64::new(0),
            dump_count: AtomicU64::new(0),
            lock_timeouts: AtomicU64::new(0),
            resume_grace_until: Mutex::new(None),
        }
    }

    pub fn forbid_writes(self) -> Self {
        self.forbid_writes.store(true, Ordering::SeqCst);
        self
    }

    pub fn with_fail_dump(self, fail: bool) -> Self {
        self.fail_dump.store(fail, Ordering::SeqCst);
        self
    }

    pub fn write_count(&self) -> u64 {
        self.write_count.load(Ordering::SeqCst)
    }

    pub fn read_count(&self) -> u64 {
        self.read_count.load(Ordering::SeqCst)
    }

    pub fn dump_count(&self) -> u64 {
        self.dump_count.load(Ordering::SeqCst)
    }

    pub fn set_reg(&self, reg: u8, val: u8) {
        self.regs.lock().unwrap()[reg as usize] = val;
    }

    pub fn get_reg(&self, reg: u8) -> u8 {
        self.regs.lock().unwrap()[reg as usize]
    }
}

impl EcIo for MockEcIo {
    fn read_byte(&self, reg: u8) -> EcResult<u8> {
        self.read_count.fetch_add(1, Ordering::SeqCst);
        let val = self.regs.lock().unwrap()[reg as usize];
        self.trace.record_read(reg, val);
        Ok(val)
    }

    fn read_word(&self, reg: u8) -> EcResult<u16> {
        self.read_count.fetch_add(1, Ordering::SeqCst);
        let regs = self.regs.lock().unwrap();
        let lo = regs[reg as usize] as u16;
        let hi = regs[reg.wrapping_add(1) as usize] as u16;
        Ok(lo | (hi << 8))
    }

    fn write_byte(&self, reg: u8, val: u8) -> EcResult<()> {
        self.write_count.fetch_add(1, Ordering::SeqCst);
        if self.forbid_writes.load(Ordering::SeqCst) {
            return Err(EcError::WriteFailed(reg, "writes forbidden in test".into()));
        }
        self.regs.lock().unwrap()[reg as usize] = val;
        self.trace.record_write(reg, val);
        Ok(())
    }

    fn write_word(&self, reg: u8, val: u16) -> EcResult<()> {
        self.write_count.fetch_add(1, Ordering::SeqCst);
        if self.forbid_writes.load(Ordering::SeqCst) {
            return Err(EcError::WriteFailed(reg, "writes forbidden in test".into()));
        }
        let lo = (val & 0xFF) as u8;
        let hi = ((val >> 8) & 0xFF) as u8;
        let reg_hi = reg.wrapping_add(1);
        {
            let mut regs = self.regs.lock().unwrap();
            regs[reg as usize] = lo;
            regs[reg_hi as usize] = hi;
        }
        self.trace.record_write(reg, lo);
        self.trace.record_write(reg_hi, hi);
        Ok(())
    }

    fn dump(&self) -> EcResult<[u8; 256]> {
        self.dump_count.fetch_add(1, Ordering::SeqCst);
        if self.fail_dump.load(Ordering::SeqCst) {
            return Err(EcError::ExecuteFailed("injected dump failure".into()));
        }
        Ok(*self.regs.lock().unwrap())
    }

    fn trace_snapshot(&self) -> Vec<EcTraceEntry> {
        self.trace.snapshot()
    }

    fn is_in_resume_grace(&self) -> bool {
        self.resume_grace_until
            .lock()
            .unwrap()
            .map(|until| Instant::now() < until)
            .unwrap_or(false)
    }

    fn notify_resume(&self, secs: u64) {
        let mut guard = self.resume_grace_until.lock().unwrap();
        if secs == 0 {
            *guard = None;
        } else {
            *guard = Some(Instant::now() + Duration::from_secs(secs));
        }
    }

    fn lock_timeout_count(&self) -> u64 {
        self.lock_timeouts.load(Ordering::SeqCst)
    }
}

/// Recorded BIOS transport call for assertion and 8E41 safety inspection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BiosCallRecord {
    pub cmd: u32,
    pub cmd_type: u32,
    pub in_data: Option<Vec<u8>>,
    pub out_size: usize,
}

type BiosResponseMap = HashMap<(u32, u32), VecDeque<BiosResult<(i32, Vec<u8>)>>>;
type BiosHandler =
    Box<dyn Fn(u32, u32, Option<&[u8]>, usize) -> BiosResult<(i32, Vec<u8>)> + Send + Sync>;

/// Deterministic mock for `BiosTransport` with call recording, scripted replies, and overlap check.
pub struct MockBiosTransport {
    calls: Mutex<Vec<BiosCallRecord>>,
    responses: Mutex<BiosResponseMap>,
    default_handler: Mutex<Option<BiosHandler>>,
    forbid_calls: AtomicBool,
    active_calls: AtomicUsize,
    overlap_detected: AtomicBool,
    hold_duration: Mutex<Option<Duration>>,
}

impl Default for MockBiosTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl MockBiosTransport {
    pub fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            responses: Mutex::new(HashMap::new()),
            default_handler: Mutex::new(None),
            forbid_calls: AtomicBool::new(false),
            active_calls: AtomicUsize::new(0),
            overlap_detected: AtomicBool::new(false),
            hold_duration: Mutex::new(None),
        }
    }

    pub fn forbid_all(self) -> Self {
        self.forbid_calls.store(true, Ordering::SeqCst);
        self
    }

    pub fn with_hold_duration(self, dur: Duration) -> Self {
        *self.hold_duration.lock().unwrap() = Some(dur);
        self
    }

    pub fn push_response(&self, cmd: BiosCmd, cmd_type: u32, res: BiosResult<(i32, Vec<u8>)>) {
        self.responses
            .lock()
            .unwrap()
            .entry((cmd as u32, cmd_type))
            .or_default()
            .push_back(res);
    }

    pub fn set_handler<F>(&self, f: F)
    where
        F: Fn(u32, u32, Option<&[u8]>, usize) -> BiosResult<(i32, Vec<u8>)> + Send + Sync + 'static,
    {
        *self.default_handler.lock().unwrap() = Some(Box::new(f));
    }

    pub fn calls(&self) -> Vec<BiosCallRecord> {
        self.calls.lock().unwrap().clone()
    }

    pub fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    pub fn clear_calls(&self) {
        self.calls.lock().unwrap().clear();
    }

    pub fn overlap_detected(&self) -> bool {
        self.overlap_detected.load(Ordering::SeqCst)
    }
}

impl BiosTransport for MockBiosTransport {
    fn send_raw(
        &self,
        cmd: u32,
        cmd_type: u32,
        in_data: Option<&[u8]>,
        out_size: usize,
    ) -> BiosResult<(i32, Vec<u8>)> {
        if self.forbid_calls.load(Ordering::SeqCst) {
            return Err(BiosError::FirmwareSafetySkip(
                "forbidden_transport",
                format!("cmd=0x{:X} type=0x{:X}", cmd, cmd_type),
            ));
        }

        let prev = self.active_calls.fetch_add(1, Ordering::SeqCst);
        if prev > 0 {
            self.overlap_detected.store(true, Ordering::SeqCst);
        }

        if let Some(dur) = *self.hold_duration.lock().unwrap() {
            std::thread::sleep(dur);
        }

        self.calls.lock().unwrap().push(BiosCallRecord {
            cmd,
            cmd_type,
            in_data: in_data.map(|d| d.to_vec()),
            out_size,
        });

        let result = if let Some(q) = self.responses.lock().unwrap().get_mut(&(cmd, cmd_type)) {
            q.pop_front()
        } else {
            None
        };

        let out = match result {
            Some(r) => r,
            None => {
                let handler = self.default_handler.lock().unwrap();
                if let Some(ref h) = *handler {
                    h(cmd, cmd_type, in_data, out_size)
                } else {
                    Ok((0, vec![0u8; out_size]))
                }
            }
        };

        self.active_calls.fetch_sub(1, Ordering::SeqCst);
        out
    }
}

/// High-level `BiosClient` mock implementing `omenmon_core::hw::traits::BiosClient`.
pub struct MockBiosClient {
    pub board: String,
    pub temperature: Mutex<u8>,
    pub fan_count: Mutex<u8>,
    pub fan_levels: Mutex<(u8, u8)>,
    pub fan_mode: Mutex<FanMode>,
    pub max_fan: Mutex<bool>,
    pub fan_table: Mutex<FanTable>,
    pub fan_type: Mutex<u8>,
    pub gpu_power: Mutex<GpuPowerData>,
    pub gpu_mode: Mutex<GpuMode>,
    pub system_data: Mutex<SystemData>,
    pub adapter: Mutex<AdapterStatus>,
    pub born_date: Mutex<String>,
    pub kbd_type: Mutex<KbdType>,
    pub backlight_supported: Mutex<bool>,
    pub backlight: Mutex<Backlight>,
    pub color_table: Mutex<ColorTable>,
    pub anim_table: Mutex<AnimTable>,
    pub cpu_power: Mutex<CpuPowerData>,
    pub throttling: Mutex<Throttling>,
    pub idle: Mutex<bool>,
    pub xmp: Mutex<bool>,
    pub warning: Mutex<Option<String>>,
    pub op_log: Mutex<Vec<String>>,
}

impl MockBiosClient {
    pub fn new(board_id: impl Into<String>) -> Self {
        Self {
            board: board_id.into(),
            temperature: Mutex::new(45),
            fan_count: Mutex::new(2),
            fan_levels: Mutex::new((20, 20)),
            fan_mode: Mutex::new(FanMode::Default),
            max_fan: Mutex::new(false),
            fan_table: Mutex::new(FanTable::default()),
            fan_type: Mutex::new(1),
            gpu_power: Mutex::new(GpuPowerData::default()),
            gpu_mode: Mutex::new(GpuMode::Hybrid),
            system_data: Mutex::new(SystemData::default()),
            adapter: Mutex::new(AdapterStatus::MeetsRequirement),
            born_date: Mutex::new("20240101".into()),
            kbd_type: Mutex::new(KbdType::WithNumPad),
            backlight_supported: Mutex::new(true),
            backlight: Mutex::new(Backlight::On),
            color_table: Mutex::new(ColorTable::default()),
            anim_table: Mutex::new(AnimTable::default()),
            cpu_power: Mutex::new(CpuPowerData::default()),
            throttling: Mutex::new(Throttling::Default),
            idle: Mutex::new(false),
            xmp: Mutex::new(false),
            warning: Mutex::new(None),
            op_log: Mutex::new(Vec::new()),
        }
    }

    pub fn ops(&self) -> Vec<String> {
        self.op_log.lock().unwrap().clone()
    }
}

impl BiosClient for MockBiosClient {
    fn board_id(&self) -> &str {
        &self.board
    }

    fn send_raw(
        &self,
        cmd: u32,
        cmd_type: u32,
        _input: &[u8],
        out_size: usize,
    ) -> BiosResult<Vec<u8>> {
        self.op_log
            .lock()
            .unwrap()
            .push(format!("send_raw(0x{:X},0x{:X})", cmd, cmd_type));
        Ok(vec![0u8; out_size])
    }

    fn last_warning(&self) -> Option<String> {
        self.warning.lock().unwrap().clone()
    }

    fn get_temperature(&self) -> BiosResult<u8> {
        self.op_log.lock().unwrap().push("get_temperature".into());
        Ok(*self.temperature.lock().unwrap())
    }

    fn get_fan_count(&self) -> BiosResult<u8> {
        self.op_log.lock().unwrap().push("get_fan_count".into());
        Ok(*self.fan_count.lock().unwrap())
    }

    fn get_fan_level(&self) -> BiosResult<(u8, u8)> {
        self.op_log.lock().unwrap().push("get_fan_level".into());
        Ok(*self.fan_levels.lock().unwrap())
    }

    fn set_fan_level(&self, fan1: u8, fan2: u8) -> BiosResult<()> {
        self.op_log
            .lock()
            .unwrap()
            .push(format!("set_fan_level({},{})", fan1, fan2));
        *self.fan_levels.lock().unwrap() = (fan1, fan2);
        Ok(())
    }

    fn set_fan_mode(&self, mode: FanMode) -> BiosResult<()> {
        self.op_log
            .lock()
            .unwrap()
            .push(format!("set_fan_mode({:?})", mode));
        *self.fan_mode.lock().unwrap() = mode;
        Ok(())
    }

    fn get_max_fan(&self) -> BiosResult<bool> {
        self.op_log.lock().unwrap().push("get_max_fan".into());
        Ok(*self.max_fan.lock().unwrap())
    }

    fn set_max_fan(&self, enable: bool) -> BiosResult<()> {
        self.op_log
            .lock()
            .unwrap()
            .push(format!("set_max_fan({})", enable));
        *self.max_fan.lock().unwrap() = enable;
        Ok(())
    }

    fn get_fan_table(&self) -> BiosResult<FanTable> {
        self.op_log.lock().unwrap().push("get_fan_table".into());
        Ok(self.fan_table.lock().unwrap().clone())
    }

    fn set_fan_table(&self, table: &FanTable) -> BiosResult<()> {
        self.op_log.lock().unwrap().push("set_fan_table".into());
        *self.fan_table.lock().unwrap() = table.clone();
        Ok(())
    }

    fn get_fan_type(&self) -> BiosResult<u8> {
        Ok(*self.fan_type.lock().unwrap())
    }

    fn get_gpu_power(&self) -> BiosResult<GpuPowerData> {
        Ok(*self.gpu_power.lock().unwrap())
    }

    fn set_gpu_power(&self, power: &GpuPowerData) -> BiosResult<()> {
        self.op_log.lock().unwrap().push("set_gpu_power".into());
        *self.gpu_power.lock().unwrap() = *power;
        Ok(())
    }

    fn get_gpu_mode(&self) -> BiosResult<GpuMode> {
        Ok(*self.gpu_mode.lock().unwrap())
    }

    fn set_gpu_mode(&self, mode: GpuMode) -> BiosResult<()> {
        *self.gpu_mode.lock().unwrap() = mode;
        Ok(())
    }

    fn get_system_data(&self) -> BiosResult<SystemData> {
        Ok(self.system_data.lock().unwrap().clone())
    }

    fn get_adapter(&self) -> BiosResult<AdapterStatus> {
        Ok(*self.adapter.lock().unwrap())
    }

    fn get_born_date(&self) -> BiosResult<String> {
        Ok(self.born_date.lock().unwrap().clone())
    }

    fn get_kbd_type(&self) -> BiosResult<KbdType> {
        Ok(*self.kbd_type.lock().unwrap())
    }

    fn has_backlight(&self) -> BiosResult<bool> {
        Ok(*self.backlight_supported.lock().unwrap())
    }

    fn get_backlight(&self) -> BiosResult<Backlight> {
        Ok(*self.backlight.lock().unwrap())
    }

    fn set_backlight(&self, val: Backlight) -> BiosResult<()> {
        *self.backlight.lock().unwrap() = val;
        Ok(())
    }

    fn has_kbd_color_support(&self) -> BiosResult<bool> {
        Ok(self.color_table.lock().unwrap().zone_count == 3)
    }

    fn get_color_table(&self) -> BiosResult<ColorTable> {
        Ok(self.color_table.lock().unwrap().clone())
    }

    fn set_color_table(&self, table: &ColorTable) -> BiosResult<()> {
        self.op_log.lock().unwrap().push("set_color_table".into());
        *self.color_table.lock().unwrap() = table.clone();
        Ok(())
    }

    fn get_anim_table(&self) -> BiosResult<AnimTable> {
        Ok(self.anim_table.lock().unwrap().clone())
    }

    fn set_anim_table(&self, table: &AnimTable) -> BiosResult<()> {
        *self.anim_table.lock().unwrap() = table.clone();
        Ok(())
    }

    fn set_cpu_power(&self, power: &CpuPowerData) -> BiosResult<()> {
        *self.cpu_power.lock().unwrap() = *power;
        Ok(())
    }

    fn has_overclock(&self) -> BiosResult<u8> {
        Ok(0)
    }

    fn has_memory_overclock(&self) -> BiosResult<u8> {
        Ok(0)
    }

    fn set_memory_xmp(&self, enable: bool) -> BiosResult<()> {
        *self.xmp.lock().unwrap() = enable;
        Ok(())
    }

    fn has_undervolt_bios(&self) -> BiosResult<u8> {
        Ok(0)
    }

    fn get_throttling(&self) -> BiosResult<Throttling> {
        Ok(*self.throttling.lock().unwrap())
    }

    fn set_idle(&self, on: bool) -> BiosResult<()> {
        *self.idle.lock().unwrap() = on;
        Ok(())
    }
}

/// Deterministic mock for `WmiSysInfo`.
pub struct MockWmiSysInfo {
    pub baseboard: BaseboardInfo,
    pub system_info: SystemMetaInfo,
    pub fail_baseboard: bool,
}

impl MockWmiSysInfo {
    pub fn with_product(product_id: &str, serial: &str) -> Self {
        Self {
            baseboard: BaseboardInfo {
                manufacturer: "HP".into(),
                product: product_id.into(),
                serial_number: serial.into(),
                version: "1.0".into(),
            },
            system_info: SystemMetaInfo {
                bios_version: "F.15".into(),
                bios_manufacturer: "AMI".into(),
                bios_release_date: "20250101".into(),
                os_caption: "Windows 11 Pro".into(),
                os_version: "10.0.26100".into(),
                os_build: "26100".into(),
                os_architecture: "64-bit".into(),
                system_manufacturer: "HP".into(),
                system_model: "OMEN Laptop".into(),
                system_sku: "9X000EA".into(),
            },
            fail_baseboard: false,
        }
    }
}

impl WmiSysInfo for MockWmiSysInfo {
    fn get_baseboard(&self) -> Result<BaseboardInfo> {
        if self.fail_baseboard {
            return Err(OmenError::Wmi("mock baseboard failure".into()));
        }
        Ok(self.baseboard.clone())
    }

    fn get_system_info(&self) -> Result<SystemMetaInfo> {
        Ok(self.system_info.clone())
    }
}

/// Deterministic mock for `PowerStatusSource`.
pub struct MockPowerStatusSource {
    status: Mutex<PowerStatus>,
    fail: AtomicBool,
}

impl MockPowerStatusSource {
    pub fn new(ac_online: bool, battery_percent: Option<u8>) -> Self {
        Self {
            status: Mutex::new(PowerStatus {
                ac_online,
                battery_percent,
                battery_flag: if ac_online { 8 } else { 1 },
            }),
            fail: AtomicBool::new(false),
        }
    }

    pub fn set_status(&self, ac_online: bool, battery_percent: Option<u8>, battery_flag: u8) {
        *self.status.lock().unwrap() = PowerStatus {
            ac_online,
            battery_percent,
            battery_flag,
        };
    }

    pub fn set_fail(&self, fail: bool) {
        self.fail.store(fail, Ordering::SeqCst);
    }
}

impl PowerStatusSource for MockPowerStatusSource {
    fn power_status(&self) -> Result<PowerStatus> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(OmenError::Platform("mock power status error".into()));
        }
        Ok(*self.status.lock().unwrap())
    }
}

/// Deterministic virtual `Clock` advancing `now()` on `sleep()` without real wall-clock delay.
pub struct MockClock {
    base: Instant,
    elapsed_nanos: AtomicU64,
    sleeps: Mutex<Vec<Duration>>,
}

impl Default for MockClock {
    fn default() -> Self {
        Self::new()
    }
}

impl MockClock {
    pub fn new() -> Self {
        Self {
            base: Instant::now(),
            elapsed_nanos: AtomicU64::new(0),
            sleeps: Mutex::new(Vec::new()),
        }
    }

    pub fn advance(&self, dur: Duration) {
        self.elapsed_nanos
            .fetch_add(dur.as_nanos() as u64, Ordering::SeqCst);
    }

    pub fn sleep_log(&self) -> Vec<Duration> {
        self.sleeps.lock().unwrap().clone()
    }
}

impl Clock for MockClock {
    fn now(&self) -> Instant {
        self.base + Duration::from_nanos(self.elapsed_nanos.load(Ordering::SeqCst))
    }

    fn sleep(&self, dur: Duration) {
        self.sleeps.lock().unwrap().push(dur);
        self.advance(dur);
    }
}

/// Deterministic mock for `TaskSchedulerBackend`.
pub struct MockTaskSchedulerBackend {
    states: Mutex<HashMap<TaskKind, TaskStatus>>,
    history: Mutex<Vec<(TaskKind, bool)>>,
    fail_on_missing: AtomicBool,
}

impl Default for MockTaskSchedulerBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MockTaskSchedulerBackend {
    pub fn new() -> Self {
        let mut map = HashMap::new();
        for kind in [TaskKind::Gui, TaskKind::Key, TaskKind::Mux] {
            map.insert(
                kind,
                TaskStatus {
                    kind,
                    exists: false,
                    enabled: false,
                },
            );
        }
        Self {
            states: Mutex::new(map),
            history: Mutex::new(Vec::new()),
            fail_on_missing: AtomicBool::new(false),
        }
    }

    pub fn set_state(&self, kind: TaskKind, exists: bool, enabled: bool) {
        self.states.lock().unwrap().insert(
            kind,
            TaskStatus {
                kind,
                exists,
                enabled,
            },
        );
    }

    pub fn set_fail_on_missing(&self, fail: bool) {
        self.fail_on_missing.store(fail, Ordering::SeqCst);
    }

    pub fn history(&self) -> Vec<(TaskKind, bool)> {
        self.history.lock().unwrap().clone()
    }
}

impl TaskSchedulerBackend for MockTaskSchedulerBackend {
    fn query_status(&self, kind: TaskKind) -> Result<TaskStatus> {
        Ok(self
            .states
            .lock()
            .unwrap()
            .get(&kind)
            .cloned()
            .unwrap_or(TaskStatus {
                kind,
                exists: false,
                enabled: false,
            }))
    }

    fn set_enabled(&self, kind: TaskKind, enabled: bool) -> Result<()> {
        let mut states = self.states.lock().unwrap();
        let entry = states.entry(kind).or_insert(TaskStatus {
            kind,
            exists: false,
            enabled: false,
        });
        if !enabled && !entry.exists && self.fail_on_missing.load(Ordering::SeqCst) {
            return Err(OmenError::Task("task does not exist".into()));
        }
        if enabled {
            entry.exists = true;
            entry.enabled = true;
        } else {
            entry.enabled = false;
        }
        self.history.lock().unwrap().push((kind, enabled));
        Ok(())
    }
}
