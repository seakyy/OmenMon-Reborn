use crate::error::{EcError, EcResult};
use crate::hw::ec_mutex::{is_ec_lock_quiet, EcMutex, EcMutexGuard};
use crate::hw::ec_trace::{EcTrace, EcTraceEntry};
use crate::hw::pawnio::PawnIoDriver;
use crate::hw::traits::EcIo;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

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
impl EcLockGuard for EcMutexGuard {}

pub trait EcLockBackend: Send + Sync {
    fn lock(&self, timeout_ms: u32) -> EcResult<Box<dyn EcLockGuard>>;
}

impl EcLockBackend for EcMutex {
    fn lock(&self, timeout_ms: u32) -> EcResult<Box<dyn EcLockGuard>> {
        let guard = EcMutex::lock(self, timeout_ms)?;
        Ok(Box::new(guard))
    }
}

pub struct EmbeddedController {
    driver: Box<dyn EcPortIo>,
    mutex: Box<dyn EcLockBackend>,
    trace: EcTrace,
    resume_grace_until: Mutex<Option<Instant>>,
    lock_timeout_count: AtomicU64,
    wait_read_fail_count: AtomicU64,
    retry_limit: u32,
    wait_limit: u32,
    wait_spin_count: u32,
    wait_yield_count: u32,
}

// In-process lock to prevent multiple threads from calling EC concurrently
static EC_LOCAL_LOCK: Mutex<()> = Mutex::new(());

impl EmbeddedController {
    pub fn open() -> EcResult<Self> {
        let driver = PawnIoDriver::open()?;
        let mutex = EcMutex::open()?;

        Ok(Self::with_backends(Box::new(driver), Box::new(mutex)))
    }

    pub fn with_backends(driver: Box<dyn EcPortIo>, mutex: Box<dyn EcLockBackend>) -> Self {
        Self {
            driver,
            mutex,
            trace: EcTrace::new(),
            resume_grace_until: Mutex::new(None),
            lock_timeout_count: AtomicU64::new(0),
            wait_read_fail_count: AtomicU64::new(0),
            retry_limit: 3,
            wait_limit: 30,
            wait_spin_count: 5,
            wait_yield_count: 10,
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
            *guard = Some(Instant::now() + Duration::from_secs(secs));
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
        let _mutex_guard = self.acquire_lock(200)?;

        let val = self.read_byte_internal(register)?;
        self.trace.record_read(register, val);
        Ok(val)
    }

    /// Read a 16-bit little-endian word from two consecutive registers (reg and reg+1)
    /// Features torn-read protection: requires two consecutive identical word reads before trusting the value.
    pub fn read_word(&self, register: u8) -> EcResult<u16> {
        let _local_guard = EC_LOCAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _mutex_guard = self.acquire_lock(200)?;

        let mut previous: u16 = 0;
        let mut have_previous = false;

        for _ in 0..self.retry_limit {
            if let Ok(value) = self.read_word_internal(register) {
                if have_previous && value == previous {
                    return Ok(value);
                }
                previous = value;
                have_previous = true;
            }
        }

        Err(EcError::TornRead(register))
    }

    /// Write a single byte to an EC register with retry budget
    pub fn write_byte(&self, register: u8, value: u8) -> EcResult<()> {
        let _local_guard = EC_LOCAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _mutex_guard = self.acquire_lock(200)?;

        for _ in 0..self.retry_limit {
            if self.write_byte_internal(register, value).is_ok() {
                self.trace.record_write(register, value);
                return Ok(());
            }
        }
        Err(EcError::WriteFailed(
            register,
            format!("0x{:02X} after {} retries", value, self.retry_limit),
        ))
    }

    /// Write a 16-bit word to two consecutive registers (little-endian)
    pub fn write_word(&self, register: u8, value: u16) -> EcResult<()> {
        let low = (value & 0xFF) as u8;
        let high = ((value >> 8) & 0xFF) as u8;

        self.write_byte(register, low)?;
        self.write_byte(register.wrapping_add(1), high)
    }

    /// Atomic 256-byte EC dump under a single mutex lock (bypasses trace ring buffer to avoid flooding)
    pub fn dump(&self) -> EcResult<[u8; 256]> {
        let _local_guard = EC_LOCAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _mutex_guard = self.acquire_lock(1000)?;

        let mut buffer = [0u8; 256];
        for (reg, byte) in buffer.iter_mut().enumerate() {
            *byte = self.read_byte_internal(reg as u8).unwrap_or(0);
        }
        Ok(buffer)
    }

    // ---------------- Low-Level Port Waiting & I/O ----------------

    fn wait_for_status(&self, status: EcStatus, is_set: bool) -> bool {
        for i in 0..self.wait_limit {
            let val = self.driver.read_io_port(EcPort::Command as u32).unwrap_or(0);
            let check_val = if is_set { !val } else { val };

            if ((status as u8) & check_val) == 0 {
                return true;
            }

            // Graduated backoff to relieve ACPI busy-loop shutdowns (Issue #88):
            // 1. Fast spin (first N iterations)
            // 2. Yield timeslice (next M iterations)
            // 3. Sleep 1 ms (remaining iterations)
            if i >= self.wait_spin_count {
                if i < self.wait_spin_count + self.wait_yield_count {
                    std::thread::yield_now();
                } else {
                    std::thread::sleep(Duration::from_millis(1));
                }
            } else {
                std::hint::spin_loop();
            }
        }
        false
    }

    fn wait_write(&self) -> bool {
        self.wait_for_status(EcStatus::InFull, false)
    }

    fn wait_read(&self) -> bool {
        let ok = self.wait_for_status(EcStatus::OutFull, true);
        if ok {
            self.wait_read_fail_count.store(0, Ordering::Relaxed);
        } else {
            self.wait_read_fail_count.fetch_add(1, Ordering::Relaxed);
        }
        ok
    }

    fn read_byte_internal(&self, register: u8) -> EcResult<u8> {
        for _ in 0..self.retry_limit {
            if self.wait_write() {
                let _ = self
                    .driver
                    .write_io_port(EcPort::Command as u32, EcCommand::Read as u8);
                if self.wait_write() {
                    let _ = self.driver.write_io_port(EcPort::Data as u32, register);
                    if self.wait_write() && self.wait_read() {
                        if let Ok(val) = self.driver.read_io_port(EcPort::Data as u32) {
                            return Ok(val);
                        }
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
        let low = self.read_byte_internal(register)?;
        let high = self.read_byte_internal(register.wrapping_add(1))?;
        Ok((low as u16) | ((high as u16) << 8))
    }

    fn write_byte_internal(&self, register: u8, value: u8) -> EcResult<()> {
        if self.wait_write() {
            let _ = self
                .driver
                .write_io_port(EcPort::Command as u32, EcCommand::Write as u8);
            if self.wait_write() {
                let _ = self.driver.write_io_port(EcPort::Data as u32, register);
                if self.wait_write() {
                    let _ = self.driver.write_io_port(EcPort::Data as u32, value);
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
                if let Some(ref mut queue) = *self.read_queue.lock().unwrap() {
                    if let Some(val) = queue.pop_front() {
                        return Ok(val);
                    }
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
            Box::new(MockLock { fail_timeout: false }),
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
            Box::new(MockLock { fail_timeout: false }),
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
            Box::new(MockLock { fail_timeout: false }),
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
            Box::new(MockLock { fail_timeout: false }),
        );
        // Use smaller wait limits? Default wait_limit=30 takes ~15ms per retry (3*15ms = 45ms) - fast!
        let err = ec.read_byte(0x57);
        assert!(matches!(err, Err(EcError::WaitTimeout(_))));
        // WaitRead failed 3 times (retry_limit = 3), counter > 0
        assert_eq!(ec.wait_read_fail_count(), 3);

        let ec_dyn: std::sync::Arc<dyn EcIo> = std::sync::Arc::new(EmbeddedController::with_backends(
            Box::new(MockEcPortIo::new([0x42; 256])),
            Box::new(MockLock { fail_timeout: false }),
        ));
        assert_eq!(ec_dyn.read_byte(0x10).unwrap(), 0x42);
        ec_dyn.notify_resume(10);
        assert!(ec_dyn.is_in_resume_grace());
    }
}
