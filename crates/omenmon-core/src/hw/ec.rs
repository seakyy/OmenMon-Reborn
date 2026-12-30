use crate::error::{EcError, EcResult, Result};
use crate::hw::ec_mutex::{EcMutex, EcMutexGuard, OwnedEcMutexGuard, is_ec_lock_quiet};
use crate::hw::ec_trace::{EcTrace, EcTraceEntry};
use crate::hw::pawnio::PawnIoDriver;
use crate::hw::traits::EcIo;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Maximum time `EmbeddedController::dump()` holds `Global\Access_EC` in a single continuous
/// slice before releasing and re-acquiring so sibling tools (HWiNFO/OGH) are never starved.
pub const DEFAULT_DUMP_LOCK_SLICE: Duration = Duration::from_millis(100);

/// Maximum wall-clock budget for a single `EmbeddedController::dump()` call on a wedged EC.
pub const DEFAULT_DUMP_TOTAL_BUDGET: Duration = Duration::from_secs(5);

#[repr(u32)]
#[derive(Debug, Clone, Copy)]
pub enum EcPort {
    Data = 0x62,
    Command = 0x66,
}

#[repr(u8)]
#[derive(Debug, Clone, Copy)]
pub enum EcStatus {
    OutFull = 0x01, // OBF: output buffer full, readable
    InFull = 0x02,  // IBF: input buffer full, busy
}

#[repr(u8)]
#[derive(Debug, Clone, Copy)]
pub enum EcCommand {
    Read = 0x80,
    Write = 0x81,
}

pub trait EcPortIo: Send + Sync {
    fn read_io_port(&self, port: u32) -> EcResult<u8>;
    fn write_io_port(&self, port: u32, value: u8) -> EcResult<()>;
}

impl EcPortIo for PawnIoDriver {
    fn read_io_port(&self, port: u32) -> EcResult<u8> {
        PawnIoDriver::read_io_port(self, port)
    }

    fn write_io_port(&self, port: u32, value: u8) -> EcResult<()> {
        PawnIoDriver::write_io_port(self, port, value)
    }
}

pub trait EcLockGuard {}
impl EcLockGuard for EcMutexGuard<'_> {}
impl EcLockGuard for OwnedEcMutexGuard {}

pub trait EcLockBackend: Send + Sync {
    fn lock(&self, timeout_ms: u32) -> EcResult<Box<dyn EcLockGuard>>;
}

impl EcLockBackend for EcMutex {
    fn lock(&self, timeout_ms: u32) -> EcResult<Box<dyn EcLockGuard>> {
        let guard = EcMutex::lock_owned(self, timeout_ms)?;
        Ok(Box::new(guard))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EcTimingConfig {
    pub retry_limit: u32,
    pub wait_limit: u32,
    pub wait_spin_count: u32,
    pub wait_yield_count: u32,
    pub mutex_timeout_ms: u32,
}

impl Default for EcTimingConfig {
    fn default() -> Self {
        Self {
            retry_limit: 3,
            wait_limit: 30,
            wait_spin_count: 5,
            wait_yield_count: 10,
            mutex_timeout_ms: 200,
        }
    }
}

impl EcTimingConfig {
    pub fn from_app_config(cfg: &crate::config::AppConfig) -> Self {
        Self {
            retry_limit: u32::from(cfg.ec_retry_limit).max(1),
            wait_limit: u32::from(cfg.ec_wait_limit).max(1),
            wait_spin_count: u32::from(cfg.ec_wait_spin_count),
            wait_yield_count: u32::from(cfg.ec_wait_yield_count),
            mutex_timeout_ms: u32::from(cfg.ec_mutex_timeout),
        }
    }

    fn sanitized(self) -> Self {
        Self {
            retry_limit: self.retry_limit.max(1),
            wait_limit: self.wait_limit.max(1),
            wait_spin_count: self.wait_spin_count,
            wait_yield_count: self.wait_yield_count,
            mutex_timeout_ms: self.mutex_timeout_ms,
        }
    }
}

pub struct EmbeddedController {
    driver: Box<dyn EcPortIo>,
    mutex: Box<dyn EcLockBackend>,
    trace: EcTrace,
    pawnio_version: Option<u32>,
    resume_grace_until: Mutex<Option<Instant>>,
    lock_timeout_count: AtomicU64,
    wait_read_fail_count: AtomicU64,
    retry_limit: u32,
    wait_limit: u32,
    wait_spin_count: u32,
    wait_yield_count: u32,
    mutex_timeout_ms: u32,
}

// In-process lock to prevent multiple threads from calling EC concurrently
static EC_LOCAL_LOCK: Mutex<()> = Mutex::new(());

impl EmbeddedController {
    pub fn open() -> EcResult<Self> {
        Self::open_with_timing(EcTimingConfig::default())
    }

    pub fn open_with_timing(timing: EcTimingConfig) -> EcResult<Self> {
        let driver = PawnIoDriver::open()?;
        let pawnio_version = driver.pawnio_version().ok();
        let mutex = EcMutex::open()?;

        Ok(
            Self::with_backends_and_timing(Box::new(driver), Box::new(mutex), timing)
                .with_pawnio_version(pawnio_version),
        )
    }

    pub fn with_backends(driver: Box<dyn EcPortIo>, mutex: Box<dyn EcLockBackend>) -> Self {
        Self::with_backends_and_timing(driver, mutex, EcTimingConfig::default())
    }

    pub fn with_backends_and_timing(
        driver: Box<dyn EcPortIo>,
        mutex: Box<dyn EcLockBackend>,
        timing: EcTimingConfig,
    ) -> Self {
        let timing = timing.sanitized();
        Self {
            driver,
            mutex,
            trace: EcTrace::new(),
            pawnio_version: None,
            resume_grace_until: Mutex::new(None),
            lock_timeout_count: AtomicU64::new(0),
            wait_read_fail_count: AtomicU64::new(0),
            retry_limit: timing.retry_limit,
            wait_limit: timing.wait_limit,
            wait_spin_count: timing.wait_spin_count,
            wait_yield_count: timing.wait_yield_count,
            mutex_timeout_ms: timing.mutex_timeout_ms,
        }
    }

    pub fn with_pawnio_version(mut self, version: Option<u32>) -> Self {
        self.pawnio_version = version;
        self
    }

    /// Returns the cached PawnIO version word queried when opening the EC handle.
    pub fn pawnio_version(&self) -> Option<u32> {
        self.pawnio_version
    }

    pub fn set_timing_config(&mut self, timing: EcTimingConfig) {
        let timing = timing.sanitized();
        self.retry_limit = timing.retry_limit;
        self.wait_limit = timing.wait_limit;
        self.wait_spin_count = timing.wait_spin_count;
        self.wait_yield_count = timing.wait_yield_count;
        self.mutex_timeout_ms = timing.mutex_timeout_ms;
    }

    pub fn timing_config(&self) -> EcTimingConfig {
        EcTimingConfig {
            retry_limit: self.retry_limit,
            wait_limit: self.wait_limit,
            wait_spin_count: self.wait_spin_count,
            wait_yield_count: self.wait_yield_count,
            mutex_timeout_ms: self.mutex_timeout_ms,
        }
    }

    fn acquire_lock(&self, timeout_ms: u32) -> EcResult<Box<dyn EcLockGuard>> {
        match self.mutex.lock(timeout_ms) {
            Ok(guard) => Ok(guard),
            Err(EcError::MutexTimeout(ms)) => {
                self.lock_timeout_count.fetch_add(1, Ordering::Relaxed);
                Err(EcError::MutexTimeout(ms))
            }
            Err(e) => Err(e),
        }
    }

    pub fn trace(&self) -> &EcTrace {
        &self.trace
    }

    pub fn trace_snapshot(&self) -> Vec<EcTraceEntry> {
        self.trace.snapshot()
    }

    pub fn notify_resume(&self, secs: u64) {
        let mut guard = self
            .resume_grace_until
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if secs == 0 {
            *guard = None;
        } else {
            let now = Instant::now();
            let dur = Duration::from_secs(secs);
            let target = now
                .checked_add(dur)
                .or_else(|| now.checked_add(Duration::from_secs(86_400 * 365 * 100)))
                .or_else(|| now.checked_add(Duration::from_secs(86_400 * 365)))
                .unwrap_or(now);
            *guard = Some(target);
        }
    }

    pub fn is_in_resume_grace(&self) -> bool {
        let guard = self
            .resume_grace_until
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.map(|until| Instant::now() < until).unwrap_or(false)
    }

    pub fn lock_timeout_count(&self) -> u64 {
        self.lock_timeout_count.load(Ordering::Relaxed)
    }

    pub fn wait_read_fail_count(&self) -> u64 {
        self.wait_read_fail_count.load(Ordering::Relaxed)
    }

    pub fn should_suppress_lock_alert(&self) -> bool {
        self.is_in_resume_grace() || is_ec_lock_quiet()
    }

    /// Read a single byte from an EC register with retry budget
    pub fn read_byte(&self, register: u8) -> EcResult<u8> {
        let _local_guard = EC_LOCAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _mutex_guard = self.acquire_lock(self.mutex_timeout_ms)?;

        let val = self.read_byte_internal(register)?;
        self.trace.record_read(register, val);
        Ok(val)
    }

    /// Reads multiple EC registers under a SINGLE `Global\Access_EC` mutex acquisition.
    ///
    /// Bypasses the trace ring buffer (like `dump()`) so high-frequency telemetry polling
    /// never floods out explicit EC Inspector reads/writes.
    pub fn read_registers(&self, regs: &[u8], out: &mut [u8]) -> Result<()> {
        if regs.len() != out.len() {
            return Err(EcError::InvalidRegister(
                0,
                format!(
                    "read_registers slice length mismatch: regs={} out={}",
                    regs.len(),
                    out.len()
                ),
            )
            .into());
        }
        if regs.is_empty() {
            return Ok(());
        }

        let _local_guard = EC_LOCAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _mutex_guard = self.acquire_lock(self.mutex_timeout_ms)?;

        for (&reg, slot) in regs.iter().zip(out.iter_mut()) {
            *slot = self.read_byte_internal(reg)?;
        }
        Ok(())
    }

    /// Read a 16-bit little-endian word from two consecutive registers (reg and reg+1)
    /// Features torn-read protection: requires two consecutive identical word reads before trusting the value.
    pub fn read_word(&self, register: u8) -> EcResult<u16> {
        if register == u8::MAX {
            return Err(EcError::InvalidRegister(
                register,
                "16-bit word read at 0xFF exceeds 256-byte EC address space".into(),
            ));
        }

        let _local_guard = EC_LOCAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _mutex_guard = self.acquire_lock(self.mutex_timeout_ms)?;

        let mut previous: u16 = 0;
        let mut have_previous = false;
        let mut seen_ok = false;
        let mut last_err: Option<EcError> = None;

        let attempts = self.retry_limit.max(2);
        for _ in 0..attempts {
            match self.read_word_internal(register) {
                Ok(value) => {
                    seen_ok = true;
                    if have_previous && value == previous {
                        return Ok(value);
                    }
                    previous = value;
                    have_previous = true;
                }
                Err(e) => {
                    have_previous = false;
                    last_err = Some(e);
                }
            }
        }

        if !seen_ok && let Some(err) = last_err {
            return Err(err);
        }

        Err(EcError::TornRead(register))
    }

    /// Write a single byte to an EC register with retry budget
    pub fn write_byte(&self, register: u8, value: u8) -> EcResult<()> {
        let _local_guard = EC_LOCAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _mutex_guard = self.acquire_lock(self.mutex_timeout_ms)?;

        self.write_byte_with_retry(register, value)?;
        self.trace.record_write(register, value);
        Ok(())
    }

    /// Write a 16-bit word to two consecutive registers (little-endian) under a single lock acquisition
    pub fn write_word(&self, register: u8, value: u16) -> EcResult<()> {
        if register == u8::MAX {
            return Err(EcError::InvalidRegister(
                register,
                "16-bit word write at 0xFF exceeds 256-byte EC address space".into(),
            ));
        }

        let _local_guard = EC_LOCAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _mutex_guard = self.acquire_lock(self.mutex_timeout_ms)?;

        let low = (value & 0xFF) as u8;
        let high = ((value >> 8) & 0xFF) as u8;
        let reg_high = register + 1;

        self.write_byte_with_retry(register, low)?;
        self.trace.record_write(register, low);
        self.write_byte_with_retry(reg_high, high)?;
        self.trace.record_write(reg_high, high);
        Ok(())
    }

    fn write_byte_with_retry(&self, register: u8, value: u8) -> EcResult<()> {
        let attempts = self.retry_limit.max(1);
        for _ in 0..attempts {
            match self.write_byte_internal(register, value) {
                Ok(()) => return Ok(()),
                Err(EcError::WaitTimeout(_)) => {}
                Err(e) => return Err(e),
            }
        }
        Err(EcError::WriteFailed(
            register,
            format!("0x{:02X} after {} retries", value, self.retry_limit),
        ))
    }

    /// 256-byte EC dump bypassing the trace ring buffer to avoid flooding.
    ///
    /// On healthy ECs all 256 bytes complete under a single `Global\Access_EC` lock acquisition.
    /// If the EC stalls past [`DEFAULT_DUMP_LOCK_SLICE`] (100 ms), the lock is released and
    /// re-acquired between registers so sibling ACPI/EC tools are never starved, and the dump
    /// aborts cleanly if [`DEFAULT_DUMP_TOTAL_BUDGET`] (5 s) is exceeded.
    pub fn dump(&self) -> EcResult<[u8; 256]> {
        self.dump_with_budget(DEFAULT_DUMP_LOCK_SLICE, DEFAULT_DUMP_TOTAL_BUDGET)
    }

    /// Budgeted 256-byte EC dump allowing deterministic slice/budget verification in tests.
    pub fn dump_with_budget(
        &self,
        lock_slice: Duration,
        total_budget: Duration,
    ) -> EcResult<[u8; 256]> {
        let lock_timeout = self.mutex_timeout_ms.max(1000);
        let dump_started = Instant::now();
        let mut local_guard = Some(EC_LOCAL_LOCK.lock().unwrap_or_else(|e| e.into_inner()));
        let mut mutex_guard = Some(self.acquire_lock(lock_timeout)?);
        let mut slice_started = dump_started;

        let mut buffer = [0u8; 256];
        let mut any_ok = false;
        let mut budget_exceeded = false;
        let mut first_err: Option<EcError> = None;
        for (reg, byte) in buffer.iter_mut().enumerate() {
            if reg > 0 {
                let now = Instant::now();
                if now.saturating_duration_since(dump_started) >= total_budget {
                    tracing::warn!(
                        "EmbeddedController::dump() reached {:?} budget at register 0x{:02X}; aborting remaining reads",
                        total_budget,
                        reg
                    );
                    budget_exceeded = true;
                    if first_err.is_none() {
                        first_err = Some(EcError::WaitTimeout(format!(
                            "dump() budget exceeded at 0x{:02X}",
                            reg
                        )));
                    }
                    break;
                }
                if !lock_slice.is_zero()
                    && now.saturating_duration_since(slice_started) >= lock_slice
                {
                    // Release Global\Access_EC + local lock briefly so other EC consumers can run.
                    drop(mutex_guard.take());
                    drop(local_guard.take());
                    std::thread::yield_now();
                    local_guard = Some(EC_LOCAL_LOCK.lock().unwrap_or_else(|e| e.into_inner()));
                    mutex_guard = Some(self.acquire_lock(lock_timeout)?);
                    slice_started = Instant::now();
                }
            }
            match self.read_byte_internal(reg as u8) {
                Ok(val) => {
                    *byte = val;
                    any_ok = true;
                }
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
            }
        }
        drop(mutex_guard);
        drop(local_guard);
        if budget_exceeded || !any_ok {
            return Err(first_err.unwrap_or_else(|| EcError::WaitTimeout("dump()".into())));
        }
        Ok(buffer)
    }

    // ---------------- Low-Level Port Waiting & I/O ----------------

    fn wait_for_status(&self, status: EcStatus, is_set: bool) -> EcResult<bool> {
        for i in 0..self.wait_limit {
            let val = self.driver.read_io_port(EcPort::Command as u32)?;
            let check_val = if is_set { !val } else { val };

            if ((status as u8) & check_val) == 0 {
                return Ok(true);
            }

            // Graduated backoff to relieve ACPI busy-loop shutdowns (Issue #88):
            // 1. Fast spin (first N iterations)
            // 2. Yield timeslice (next M iterations)
            // 3. Sleep 1 ms (remaining iterations)
            if i >= self.wait_spin_count {
                if i < self.wait_spin_count.saturating_add(self.wait_yield_count) {
                    std::thread::yield_now();
                } else {
                    std::thread::sleep(Duration::from_millis(1));
                }
            } else {
                std::hint::spin_loop();
            }
        }
        Ok(false)
    }

    fn wait_write(&self) -> EcResult<bool> {
        self.wait_for_status(EcStatus::InFull, false)
    }

    fn wait_read(&self) -> EcResult<bool> {
        let ok = self.wait_for_status(EcStatus::OutFull, true)?;
        if ok {
            self.wait_read_fail_count.store(0, Ordering::Relaxed);
        } else {
            self.wait_read_fail_count.fetch_add(1, Ordering::Relaxed);
        }
        Ok(ok)
    }

    fn read_byte_internal(&self, register: u8) -> EcResult<u8> {
        let attempts = self.retry_limit.max(1);
        for _ in 0..attempts {
            if self.wait_write()? {
                self.driver
                    .write_io_port(EcPort::Command as u32, EcCommand::Read as u8)?;
                if self.wait_write()? {
                    self.driver.write_io_port(EcPort::Data as u32, register)?;
                    if self.wait_write()? && self.wait_read()? {
                        return self.driver.read_io_port(EcPort::Data as u32);
                    }
                }
            }
        }
        Err(EcError::WaitTimeout(format!(
            "read_byte_internal(0x{:02X})",
            register
        )))
    }

    fn read_word_internal(&self, register: u8) -> EcResult<u16> {
        let reg_high = register.checked_add(1).ok_or_else(|| {
            EcError::InvalidRegister(
                register,
                "16-bit word read at 0xFF exceeds 256-byte EC address space".into(),
            )
        })?;
        let low = self.read_byte_internal(register)?;
        let high = self.read_byte_internal(reg_high)?;
        Ok((low as u16) | ((high as u16) << 8))
    }

    fn write_byte_internal(&self, register: u8, value: u8) -> EcResult<()> {
        if self.wait_write()? {
            self.driver
                .write_io_port(EcPort::Command as u32, EcCommand::Write as u8)?;
            if self.wait_write()? {
                self.driver.write_io_port(EcPort::Data as u32, register)?;
                if self.wait_write()? {
                    self.driver.write_io_port(EcPort::Data as u32, value)?;
                    return Ok(());
                }
            }
        }
        Err(EcError::WaitTimeout(format!(
            "write_byte_internal(0x{:02X})",
            register
        )))
    }
}

impl EcIo for EmbeddedController {
    fn read_byte(&self, reg: u8) -> EcResult<u8> {
        EmbeddedController::read_byte(self, reg)
    }

    fn read_word(&self, reg: u8) -> EcResult<u16> {
        EmbeddedController::read_word(self, reg)
    }

    fn write_byte(&self, reg: u8, val: u8) -> EcResult<()> {
        EmbeddedController::write_byte(self, reg, val)
    }

    fn write_word(&self, reg: u8, val: u16) -> EcResult<()> {
        EmbeddedController::write_word(self, reg, val)
    }

    fn dump(&self) -> EcResult<[u8; 256]> {
        EmbeddedController::dump(self)
    }

    fn trace_snapshot(&self) -> Vec<EcTraceEntry> {
        EmbeddedController::trace_snapshot(self)
    }

    fn is_in_resume_grace(&self) -> bool {
        EmbeddedController::is_in_resume_grace(self)
    }

    fn notify_resume(&self, secs: u64) {
        EmbeddedController::notify_resume(self, secs)
    }

    fn lock_timeout_count(&self) -> u64 {
        EmbeddedController::lock_timeout_count(self)
    }

    fn wait_read_fail_count(&self) -> u64 {
        EmbeddedController::wait_read_fail_count(self)
    }

    fn read_registers(&self, regs: &[u8], out: &mut [u8]) -> Result<()> {
        EmbeddedController::read_registers(self, regs, out)
    }

    fn pawnio_version(&self) -> Option<u32> {
        EmbeddedController::pawnio_version(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::ec_mutex::EcQuietGuard;
    use crate::hw::ec_trace::EcTraceOp;
    use std::collections::VecDeque;

    struct DummyGuard;
    impl EcLockGuard for DummyGuard {}

    struct MockLock {
        fail_timeout: bool,
    }

    impl EcLockBackend for MockLock {
        fn lock(&self, timeout_ms: u32) -> EcResult<Box<dyn EcLockGuard>> {
            if self.fail_timeout {
                Err(EcError::MutexTimeout(timeout_ms))
            } else {
                Ok(Box::new(DummyGuard))
            }
        }
    }

    struct MockEcPortIo {
        regs: Mutex<[u8; 256]>,
        pending_cmd: Mutex<Option<u8>>,
        pending_reg: Mutex<Option<u8>>,
        read_queue: Mutex<Option<VecDeque<u8>>>,
    }

    impl MockEcPortIo {
        fn new(initial: [u8; 256]) -> Self {
            Self {
                regs: Mutex::new(initial),
                pending_cmd: Mutex::new(None),
                pending_reg: Mutex::new(None),
                read_queue: Mutex::new(None),
            }
        }

        fn with_read_sequence(seq: Vec<u8>) -> Self {
            Self {
                regs: Mutex::new([0u8; 256]),
                pending_cmd: Mutex::new(None),
                pending_reg: Mutex::new(None),
                read_queue: Mutex::new(Some(seq.into())),
            }
        }
    }

    impl EcPortIo for MockEcPortIo {
        fn read_io_port(&self, port: u32) -> EcResult<u8> {
            if port == EcPort::Command as u32 {
                // OBF = 1 (readable), IBF = 0 (not busy)
                return Ok(EcStatus::OutFull as u8);
            }
            if port == EcPort::Data as u32 {
                if let Some(ref mut queue) = *self.read_queue.lock().unwrap()
                    && let Some(val) = queue.pop_front()
                {
                    return Ok(val);
                }
                let reg = self.pending_reg.lock().unwrap().unwrap_or(0);
                return Ok(self.regs.lock().unwrap()[reg as usize]);
            }
            Ok(0)
        }

        fn write_io_port(&self, port: u32, value: u8) -> EcResult<()> {
            if port == EcPort::Command as u32 {
                *self.pending_cmd.lock().unwrap() = Some(value);
                *self.pending_reg.lock().unwrap() = None;
            } else if port == EcPort::Data as u32 {
                let cmd = *self.pending_cmd.lock().unwrap();
                let mut preg = self.pending_reg.lock().unwrap();
                if preg.is_none() {
                    *preg = Some(value);
                } else if cmd == Some(EcCommand::Write as u8) {
                    let r = preg.unwrap();
                    self.regs.lock().unwrap()[r as usize] = value;
                    *preg = None;
                }
            }
            Ok(())
        }
    }

    #[test]
    fn test_read_word_torn_read_returns_err() {
        // 3 consecutive reads: (0x01, 0x02) -> 0x0201; (0x03, 0x04) -> 0x0403; (0x05, 0x06) -> 0x0605
        // None match consecutively -> Err(EcError::TornRead(0xB0))
        let port = MockEcPortIo::with_read_sequence(vec![0x01, 0x02, 0x03, 0x04, 0x05, 0x06]);
        let ec = EmbeddedController::with_backends(
            Box::new(port),
            Box::new(MockLock {
                fail_timeout: false,
            }),
        );
        let res = ec.read_word(0xB0);
        assert!(matches!(res, Err(EcError::TornRead(0xB0))));
    }

    #[test]
    fn test_read_word_matching_reads_succeeds() {
        // First read: 0x0100, second and third reads: 0x1234 -> Ok(0x1234)
        let port = MockEcPortIo::with_read_sequence(vec![0x00, 0x01, 0x34, 0x12, 0x34, 0x12]);
        let ec = EmbeddedController::with_backends(
            Box::new(port),
            Box::new(MockLock {
                fail_timeout: false,
            }),
        );
        let val = ec.read_word(0xB0).unwrap();
        assert_eq!(val, 0x1234);
    }

    #[test]
    fn test_read_write_trace_and_dump_no_flood() {
        let mut init = [0u8; 256];
        init[0x57] = 52;
        init[0xB7] = 61;
        let port = MockEcPortIo::new(init);
        let ec = EmbeddedController::with_backends(
            Box::new(port),
            Box::new(MockLock {
                fail_timeout: false,
            }),
        );

        assert_eq!(ec.read_byte(0x57).unwrap(), 52);
        ec.write_byte(0x2E, 0x19).unwrap();
        assert_eq!(ec.read_byte(0x2E).unwrap(), 0x19);

        let dump = ec.dump().unwrap();
        assert_eq!(dump[0x57], 52);
        assert_eq!(dump[0xB7], 61);
        assert_eq!(dump[0x2E], 0x19);

        // dump() must not flood the trace buffer
        let snap = ec.trace_snapshot();
        assert_eq!(snap.len(), 3);
        assert_eq!(snap[0].op, EcTraceOp::Read);
        assert_eq!(snap[0].register, 0x57);
        assert_eq!(snap[0].value, 52);
        assert_eq!(snap[1].op, EcTraceOp::Write);
        assert_eq!(snap[1].register, 0x2E);
        assert_eq!(snap[1].value, 0x19);
        assert_eq!(snap[2].op, EcTraceOp::Read);
        assert_eq!(snap[2].register, 0x2E);
        assert_eq!(snap[2].value, 0x19);
    }

    #[test]
    fn test_resume_grace_quiet_and_timeout_counter() {
        let ec = EmbeddedController::with_backends(
            Box::new(MockEcPortIo::new([0u8; 256])),
            Box::new(MockLock { fail_timeout: true }),
        );

        assert!(!ec.is_in_resume_grace());
        assert!(!ec.should_suppress_lock_alert());

        let err = ec.read_byte(0x57);
        assert!(matches!(err, Err(EcError::MutexTimeout(200))));
        assert_eq!(ec.lock_timeout_count(), 1);

        ec.notify_resume(15);
        assert!(ec.is_in_resume_grace());
        assert!(ec.should_suppress_lock_alert());

        ec.notify_resume(0);
        assert!(!ec.is_in_resume_grace());
        assert!(!ec.should_suppress_lock_alert());

        {
            let _quiet = EcQuietGuard::new(true);
            assert!(ec.should_suppress_lock_alert());
        }
        assert!(!ec.should_suppress_lock_alert());
    }

    struct ObNeverReadyPort;
    impl EcPortIo for ObNeverReadyPort {
        fn read_io_port(&self, port: u32) -> EcResult<u8> {
            if port == EcPort::Command as u32 {
                // IBF = 0 (write ok), OBF = 0 (never readable!)
                return Ok(0);
            }
            Ok(0)
        }
        fn write_io_port(&self, _port: u32, _value: u8) -> EcResult<()> {
            Ok(())
        }
    }

    #[test]
    fn test_ec_io_trait_object_and_wait_read_fail_counter() {
        let ec = EmbeddedController::with_backends(
            Box::new(ObNeverReadyPort),
            Box::new(MockLock {
                fail_timeout: false,
            }),
        );
        // Use smaller wait limits? Default wait_limit=30 takes ~15ms per retry (3*15ms = 45ms) - fast!
        let err = ec.read_byte(0x57);
        assert!(matches!(err, Err(EcError::WaitTimeout(_))));
        // WaitRead failed 3 times (retry_limit = 3), counter > 0
        assert_eq!(ec.wait_read_fail_count(), 3);

        let ec_dyn: std::sync::Arc<dyn EcIo> =
            std::sync::Arc::new(EmbeddedController::with_backends(
                Box::new(MockEcPortIo::new([0x42; 256])),
                Box::new(MockLock {
                    fail_timeout: false,
                }),
            ));
        assert_eq!(ec_dyn.read_byte(0x10).unwrap(), 0x42);
        ec_dyn.notify_resume(10);
        assert!(ec_dyn.is_in_resume_grace());
    }

    struct FailingPortIo {
        fail_reads: bool,
        fail_writes: bool,
    }

    impl EcPortIo for FailingPortIo {
        fn read_io_port(&self, port: u32) -> EcResult<u8> {
            if self.fail_reads {
                return Err(EcError::ExecuteFailed(format!(
                    "read_io_port(0x{:X}) failed",
                    port
                )));
            }
            if port == EcPort::Command as u32 {
                return Ok(EcStatus::OutFull as u8);
            }
            Ok(0)
        }

        fn write_io_port(&self, port: u32, _value: u8) -> EcResult<()> {
            if self.fail_writes {
                return Err(EcError::ExecuteFailed(format!(
                    "write_io_port(0x{:X}) failed",
                    port
                )));
            }
            Ok(())
        }
    }

    struct CountingLock {
        locks: std::sync::Arc<AtomicU64>,
    }

    impl EcLockBackend for CountingLock {
        fn lock(&self, _timeout_ms: u32) -> EcResult<Box<dyn EcLockGuard>> {
            self.locks.fetch_add(1, Ordering::SeqCst);
            Ok(Box::new(DummyGuard))
        }
    }

    struct FailAfterWritesPortIo {
        writes_before_fail: usize,
        write_count: std::sync::atomic::AtomicUsize,
    }

    impl EcPortIo for FailAfterWritesPortIo {
        fn read_io_port(&self, port: u32) -> EcResult<u8> {
            if port == EcPort::Command as u32 {
                return Ok(EcStatus::OutFull as u8);
            }
            Ok(0)
        }

        fn write_io_port(&self, port: u32, _value: u8) -> EcResult<()> {
            let idx = self.write_count.fetch_add(1, Ordering::SeqCst);
            if idx >= self.writes_before_fail {
                return Err(EcError::ExecuteFailed(format!(
                    "write_io_port(0x{:X}) injected failure at write #{}",
                    port, idx
                )));
            }
            Ok(())
        }
    }

    #[test]
    fn test_driver_io_failures_return_err_and_record_no_trace() {
        // 1. Failing reads (wait_for_status fails immediately instead of .unwrap_or(0))
        let ec_read_fail = EmbeddedController::with_backends(
            Box::new(FailingPortIo {
                fail_reads: true,
                fail_writes: true,
            }),
            Box::new(MockLock {
                fail_timeout: false,
            }),
        );
        assert!(matches!(
            ec_read_fail.write_byte(0x2E, 0x55),
            Err(EcError::ExecuteFailed(_))
        ));
        assert!(matches!(
            ec_read_fail.write_word(0x2E, 0x1234),
            Err(EcError::ExecuteFailed(_))
        ));
        assert!(matches!(
            ec_read_fail.read_byte(0x2E),
            Err(EcError::ExecuteFailed(_))
        ));
        assert!(matches!(
            ec_read_fail.read_word(0x2E),
            Err(EcError::ExecuteFailed(_))
        ));
        assert!(ec_read_fail.trace_snapshot().is_empty());

        // 2. Command status reads succeed, write_io_port fails
        let ec_write_fail = EmbeddedController::with_backends(
            Box::new(FailingPortIo {
                fail_reads: false,
                fail_writes: true,
            }),
            Box::new(MockLock {
                fail_timeout: false,
            }),
        );
        assert!(matches!(
            ec_write_fail.write_byte(0x2E, 0x55),
            Err(EcError::ExecuteFailed(_))
        ));
        assert!(matches!(
            ec_write_fail.write_word(0x2E, 0x1234),
            Err(EcError::ExecuteFailed(_))
        ));
        assert!(matches!(
            ec_write_fail.read_byte(0x2E),
            Err(EcError::ExecuteFailed(_))
        ));
        assert!(ec_write_fail.trace_snapshot().is_empty());

        // 3. write_word succeeds on low byte (3 port writes) then fails on high byte ->
        //    low byte WAS physically written to EC hardware and must appear in trace.
        let locks = std::sync::Arc::new(AtomicU64::new(0));
        let ec_partial_word_fail = EmbeddedController::with_backends(
            Box::new(FailAfterWritesPortIo {
                writes_before_fail: 3,
                write_count: std::sync::atomic::AtomicUsize::new(0),
            }),
            Box::new(CountingLock {
                locks: locks.clone(),
            }),
        );
        assert!(matches!(
            ec_partial_word_fail.write_word(0x2E, 0x1234),
            Err(EcError::ExecuteFailed(_))
        ));
        assert_eq!(locks.load(Ordering::SeqCst), 1);
        let partial_trace = ec_partial_word_fail.trace_snapshot();
        assert_eq!(partial_trace.len(), 1);
        assert_eq!(partial_trace[0].op, EcTraceOp::Write);
        assert_eq!(partial_trace[0].register, 0x2E);
        assert_eq!(partial_trace[0].value, 0x34);
    }

    #[test]
    fn test_write_word_uses_single_lock_and_records_both_bytes_on_success() {
        let locks = std::sync::Arc::new(AtomicU64::new(0));
        let ec = EmbeddedController::with_backends(
            Box::new(MockEcPortIo::new([0u8; 256])),
            Box::new(CountingLock {
                locks: locks.clone(),
            }),
        );
        ec.write_word(0x30, 0xABCD).unwrap();
        assert_eq!(locks.load(Ordering::SeqCst), 1);
        assert_eq!(ec.read_byte(0x30).unwrap(), 0xCD);
        assert_eq!(ec.read_byte(0x31).unwrap(), 0xAB);

        let snap = ec.trace_snapshot();
        assert_eq!(snap[0].op, EcTraceOp::Write);
        assert_eq!(snap[0].register, 0x30);
        assert_eq!(snap[0].value, 0xCD);
        assert_eq!(snap[1].op, EcTraceOp::Write);
        assert_eq!(snap[1].register, 0x31);
        assert_eq!(snap[1].value, 0xAB);
    }

    #[test]
    fn test_read_word_consecutive_and_wait_timeout_vs_torn_read() {
        // All attempts time out -> WaitTimeout (NOT TornRead)
        let ec_timeout = EmbeddedController::with_backends(
            Box::new(ObNeverReadyPort),
            Box::new(MockLock {
                fail_timeout: false,
            }),
        );
        assert!(matches!(
            ec_timeout.read_word(0xB0),
            Err(EcError::WaitTimeout(_))
        ));

        // Attempt 1 = Ok(0x1234), Attempt 2 = Err(WaitTimeout), Attempt 3 = Ok(0x1234)
        // Non-consecutive matching reads must NOT pass -> Err(EcError::TornRead(0xB0))
        struct WordAttemptTimeoutPort {
            reads_seen: std::sync::atomic::AtomicUsize,
            cmd_writes: std::sync::atomic::AtomicUsize,
        }
        impl EcPortIo for WordAttemptTimeoutPort {
            fn read_io_port(&self, port: u32) -> EcResult<u8> {
                if port == EcPort::Command as u32 {
                    // Attempt 1 does 2 cmd_writes (0, 1). Attempt 2's first byte retries 3 times (cmd_writes 2, 3, 4 -> w in 3..=5).
                    let w = self.cmd_writes.load(Ordering::SeqCst);
                    if (3..=5).contains(&w) {
                        // IBF=0, OBF=0 -> WaitRead fails!
                        return Ok(0);
                    }
                    return Ok(EcStatus::OutFull as u8);
                }
                if port == EcPort::Data as u32 {
                    let idx = self.reads_seen.fetch_add(1, Ordering::SeqCst);
                    return Ok(if idx.is_multiple_of(2) { 0x34 } else { 0x12 });
                }
                Ok(0)
            }
            fn write_io_port(&self, port: u32, _value: u8) -> EcResult<()> {
                if port == EcPort::Command as u32 {
                    self.cmd_writes.fetch_add(1, Ordering::SeqCst);
                }
                Ok(())
            }
        }

        let mut ec_gap = EmbeddedController::with_backends(
            Box::new(WordAttemptTimeoutPort {
                reads_seen: std::sync::atomic::AtomicUsize::new(0),
                cmd_writes: std::sync::atomic::AtomicUsize::new(0),
            }),
            Box::new(MockLock {
                fail_timeout: false,
            }),
        );
        ec_gap.wait_limit = 2;
        ec_gap.wait_spin_count = 1;
        ec_gap.wait_yield_count = 1;
        let res = ec_gap.read_word(0xB0);
        assert!(matches!(res, Err(EcError::TornRead(0xB0))));
    }

    #[test]
    fn test_dump_returns_err_when_all_reads_fail() {
        let ec_exec_fail = EmbeddedController::with_backends(
            Box::new(FailingPortIo {
                fail_reads: true,
                fail_writes: true,
            }),
            Box::new(MockLock {
                fail_timeout: false,
            }),
        );
        assert!(matches!(
            ec_exec_fail.dump(),
            Err(EcError::ExecuteFailed(_))
        ));

        let mut ec_timeout = EmbeddedController::with_backends(
            Box::new(ObNeverReadyPort),
            Box::new(MockLock {
                fail_timeout: false,
            }),
        );
        ec_timeout.wait_limit = 2;
        ec_timeout.wait_spin_count = 1;
        ec_timeout.wait_yield_count = 1;
        assert!(matches!(ec_timeout.dump(), Err(EcError::WaitTimeout(_))));
    }

    #[test]
    fn test_notify_resume_u64_max_does_not_panic_and_keeps_grace_active() {
        let ec = EmbeddedController::with_backends(
            Box::new(MockEcPortIo::new([0u8; 256])),
            Box::new(MockLock {
                fail_timeout: false,
            }),
        );
        ec.notify_resume(u64::MAX);
        assert!(ec.is_in_resume_grace());
        ec.notify_resume(0);
        assert!(!ec.is_in_resume_grace());
    }

    #[test]
    fn test_custom_timing_config_from_app_config_and_injection() {
        let mut cfg = crate::config::AppConfig::code_defaults();
        cfg.ec_retry_limit = 5;
        cfg.ec_wait_limit = 4;
        cfg.ec_wait_spin_count = 1;
        cfg.ec_wait_yield_count = 1;
        cfg.ec_mutex_timeout = 75;

        let timing = EcTimingConfig::from_app_config(&cfg);
        assert_eq!(
            timing,
            EcTimingConfig {
                retry_limit: 5,
                wait_limit: 4,
                wait_spin_count: 1,
                wait_yield_count: 1,
                mutex_timeout_ms: 75,
            }
        );

        let ec_retry = EmbeddedController::with_backends_and_timing(
            Box::new(ObNeverReadyPort),
            Box::new(MockLock {
                fail_timeout: false,
            }),
            timing,
        );
        assert_eq!(ec_retry.timing_config(), timing);
        assert!(matches!(
            ec_retry.read_byte(0x57),
            Err(EcError::WaitTimeout(_))
        ));
        assert_eq!(ec_retry.wait_read_fail_count(), 5);

        let mut ec_timeout = EmbeddedController::with_backends_and_timing(
            Box::new(MockEcPortIo::new([0u8; 256])),
            Box::new(MockLock { fail_timeout: true }),
            timing,
        );
        assert!(matches!(
            ec_timeout.read_byte(0x57),
            Err(EcError::MutexTimeout(75))
        ));

        let updated = EcTimingConfig {
            retry_limit: 0,
            wait_limit: 0,
            wait_spin_count: 2,
            wait_yield_count: 3,
            mutex_timeout_ms: 123,
        };
        ec_timeout.set_timing_config(updated);
        assert_eq!(ec_timeout.timing_config().retry_limit, 1);
        assert_eq!(ec_timeout.timing_config().wait_limit, 1);
        assert_eq!(ec_timeout.timing_config().mutex_timeout_ms, 123);
        assert!(matches!(
            ec_timeout.write_byte(0x2E, 0x10),
            Err(EcError::MutexTimeout(123))
        ));
    }

    #[test]
    fn test_read_word_and_write_word_reject_0xff_without_wrapping_to_0x00() {
        let mut init = [0u8; 256];
        init[0x00] = 0xAA;
        init[0xFF] = 0x55;
        let locks = std::sync::Arc::new(AtomicU64::new(0));
        let ec = EmbeddedController::with_backends(
            Box::new(MockEcPortIo::new(init)),
            Box::new(CountingLock {
                locks: locks.clone(),
            }),
        );

        assert!(matches!(
            ec.read_word(0xFF),
            Err(EcError::InvalidRegister(0xFF, _))
        ));
        assert!(matches!(
            ec.write_word(0xFF, 0x1234),
            Err(EcError::InvalidRegister(0xFF, _))
        ));
        // Must reject before acquiring any EC lock or writing any byte
        assert_eq!(locks.load(Ordering::SeqCst), 0);
        assert!(ec.trace_snapshot().is_empty());
        // Register 0x00 and 0xFF remain completely untouched
        assert_eq!(ec.read_byte(0x00).unwrap(), 0xAA);
        assert_eq!(ec.read_byte(0xFF).unwrap(), 0x55);

        // Boundary 0xFE is valid (reads/writes 0xFE and 0xFF)
        ec.write_word(0xFE, 0xBEEF).unwrap();
        assert_eq!(ec.read_word(0xFE).unwrap(), 0xBEEF);
        assert_eq!(ec.read_byte(0x00).unwrap(), 0xAA);
    }

    #[test]
    fn test_read_word_succeeds_with_retry_limit_one_and_spin_yield_overflow_safe() {
        let mut init = [0u8; 256];
        init[0xB0] = 0x34;
        init[0xB1] = 0x12;

        // Even with retry_limit = 1, read_word must perform at least 2 reads for torn-read verification.
        let timing = EcTimingConfig {
            retry_limit: 1,
            wait_limit: 3,
            wait_spin_count: u32::MAX,
            wait_yield_count: u32::MAX,
            mutex_timeout_ms: 50,
        };
        let ec = EmbeddedController::with_backends_and_timing(
            Box::new(MockEcPortIo::new(init)),
            Box::new(MockLock {
                fail_timeout: false,
            }),
            timing,
        );
        assert_eq!(ec.read_word(0xB0).unwrap(), 0x1234);

        // Also exercise wait_for_status loop with wait_spin_count=1 and wait_yield_count=u32::MAX
        // (would overflow without saturating_add under overflow-checks).
        let timing_overflow = EcTimingConfig {
            retry_limit: 1,
            wait_limit: 3,
            wait_spin_count: 1,
            wait_yield_count: u32::MAX,
            mutex_timeout_ms: 50,
        };
        let ec_obf = EmbeddedController::with_backends_and_timing(
            Box::new(ObNeverReadyPort),
            Box::new(MockLock {
                fail_timeout: false,
            }),
            timing_overflow,
        );
        assert!(matches!(
            ec_obf.read_byte(0x57),
            Err(EcError::WaitTimeout(_))
        ));
    }

    #[test]
    fn test_read_registers_batches_under_single_lock_and_caches_pawnio_version() {
        let mut init = [0u8; 256];
        init[0x57] = 61;
        init[0xB7] = 54;
        init[0x58] = 48;
        init[0x59] = 44;
        init[0x34] = 28;
        init[0x35] = 31;

        let locks = std::sync::Arc::new(AtomicU64::new(0));
        let ec = EmbeddedController::with_backends(
            Box::new(MockEcPortIo::new(init)),
            Box::new(CountingLock {
                locks: locks.clone(),
            }),
        )
        .with_pawnio_version(Some(0x0002_0001));

        assert_eq!(ec.pawnio_version(), Some(0x0002_0001));
        let trait_obj: &dyn EcIo = &ec;
        assert_eq!(trait_obj.pawnio_version(), Some(0x0002_0001));

        // Empty slice acquires zero locks
        let mut empty = [];
        trait_obj.read_registers(&[], &mut empty).unwrap();
        assert_eq!(locks.load(Ordering::SeqCst), 0);

        // Slice length mismatch returns InvalidRegister without acquiring any lock
        let mut bad = [0u8; 2];
        assert!(
            trait_obj
                .read_registers(&[0x57, 0xB7, 0x58], &mut bad)
                .is_err()
        );
        assert_eq!(locks.load(Ordering::SeqCst), 0);

        // 6-register batch acquires Global\Access_EC mutex exactly ONCE and does not flood trace
        let regs = [0x57, 0xB7, 0x58, 0x59, 0x34, 0x35];
        let mut out = [0u8; 6];
        trait_obj.read_registers(&regs, &mut out).unwrap();
        assert_eq!(out, [61, 54, 48, 44, 28, 31]);
        assert_eq!(locks.load(Ordering::SeqCst), 1);
        assert!(ec.trace_snapshot().is_empty());
    }

    #[test]
    fn test_single_byte_retry_limit_one_honored_and_wait_read_fail_exposed_on_trait() {
        let timing = EcTimingConfig {
            retry_limit: 1,
            wait_limit: 2,
            wait_spin_count: 1,
            wait_yield_count: 0,
            mutex_timeout_ms: 50,
        };
        let ec = EmbeddedController::with_backends_and_timing(
            Box::new(ObNeverReadyPort),
            Box::new(MockLock {
                fail_timeout: false,
            }),
            timing,
        );
        assert!(matches!(ec.read_byte(0x57), Err(EcError::WaitTimeout(_))));
        // With retry_limit=1, single-byte read attempts once instead of forcing 2 retries.
        let trait_obj: &dyn EcIo = &ec;
        assert_eq!(trait_obj.wait_read_fail_count(), 1);
    }

    #[test]
    fn test_dump_with_budget_releases_lock_and_respects_budget() {
        struct SlowPortIo {
            spin_delay: Duration,
        }
        impl EcPortIo for SlowPortIo {
            fn read_io_port(&self, port: u32) -> EcResult<u8> {
                if port == EcPort::Command as u32 {
                    return Ok(EcStatus::OutFull as u8);
                }
                let start = Instant::now();
                while start.elapsed() < self.spin_delay {
                    std::hint::spin_loop();
                }
                Ok(0x33)
            }
            fn write_io_port(&self, _port: u32, _value: u8) -> EcResult<()> {
                Ok(())
            }
        }

        let locks = std::sync::Arc::new(AtomicU64::new(0));
        let ec = EmbeddedController::with_backends(
            Box::new(SlowPortIo {
                spin_delay: Duration::from_millis(2),
            }),
            Box::new(CountingLock {
                locks: locks.clone(),
            }),
        );
        // 2ms spin per byte with 1ms lock_slice and 30ms total_budget deterministically
        // releases/re-acquires the lock multiple times and aborts cleanly with WaitTimeout.
        let res = ec.dump_with_budget(Duration::from_millis(1), Duration::from_millis(30));
        assert!(matches!(res, Err(EcError::WaitTimeout(_))));
        assert!(
            locks.load(Ordering::SeqCst) >= 2,
            "dump_with_budget must release and re-acquire lock across time slices"
        );
    }
}
