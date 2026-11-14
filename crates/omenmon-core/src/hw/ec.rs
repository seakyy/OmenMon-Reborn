use crate::error::{EcError, EcResult};
use crate::hw::ec_mutex::EcMutex;
use crate::hw::pawnio::PawnIoDriver;
use std::sync::Mutex;
use std::time::Duration;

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

pub struct EmbeddedController {
    driver: PawnIoDriver,
    mutex: EcMutex,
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

        Ok(Self {
            driver,
            mutex,
            retry_limit: 3,
            wait_limit: 30,
            wait_spin_count: 5,
            wait_yield_count: 10,
        })
    }

    /// Read a single byte from an EC register with retry budget
    pub fn read_byte(&self, register: u8) -> EcResult<u8> {
        let _local_guard = EC_LOCAL_LOCK.lock().unwrap();
        let _mutex_guard = self.mutex.lock(200)?;

        self.read_byte_internal(register)
    }

    /// Read a 16-bit little-endian word from two consecutive registers (reg and reg+1)
    /// Features torn-read protection: requires two consecutive identical word reads before trusting the value
    pub fn read_word(&self, register: u8) -> EcResult<u16> {
        let _local_guard = EC_LOCAL_LOCK.lock().unwrap();
        let _mutex_guard = self.mutex.lock(200)?;

        let mut previous: u16 = 0;
        let mut have_previous = false;
        let mut last_read: u16 = 0;

        for _ in 0..self.retry_limit {
            if let Ok(value) = self.read_word_internal(register) {
                last_read = value;
                if have_previous && value == previous {
                    return Ok(value);
                }
                previous = value;
                have_previous = true;
            }
        }

        if have_previous {
            Ok(last_read)
        } else {
            Err(EcError::TornRead(register))
        }
    }

    /// Write a single byte to an EC register with retry budget
    pub fn write_byte(&self, register: u8, value: u8) -> EcResult<()> {
        let _local_guard = EC_LOCAL_LOCK.lock().unwrap();
        let _mutex_guard = self.mutex.lock(200)?;

        for _ in 0..self.retry_limit {
            if self.write_byte_internal(register, value).is_ok() {
                return Ok(());
            }
        }
        Err(EcError::ExecuteFailed(format!("Failed to write byte 0x{:02X} to 0x{:02X}", value, register)))
    }

    /// Write a 16-bit word to two consecutive registers (little-endian)
    pub fn write_word(&self, register: u8, value: u16) -> EcResult<()> {
        let low = (value & 0xFF) as u8;
        let high = ((value >> 8) & 0xFF) as u8;

        self.write_byte(register, low)?;
        self.write_byte(register.wrapping_add(1), high)
    }

    /// Atomic 256-byte EC dump under a single mutex lock
    pub fn dump(&self) -> EcResult<[u8; 256]> {
        let _local_guard = EC_LOCAL_LOCK.lock().unwrap();
        let _mutex_guard = self.mutex.lock(1000)?;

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
        self.wait_for_status(EcStatus::OutFull, true)
    }

    fn read_byte_internal(&self, register: u8) -> EcResult<u8> {
        for _ in 0..self.retry_limit {
            if self.wait_write() {
                let _ = self.driver.write_io_port(EcPort::Command as u32, EcCommand::Read as u8);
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
        Err(EcError::WaitTimeout(format!("read_byte_internal(0x{:02X})", register)))
    }

    fn read_word_internal(&self, register: u8) -> EcResult<u16> {
        let low = self.read_byte_internal(register)?;
        let high = self.read_byte_internal(register.wrapping_add(1))?;
        Ok((low as u16) | ((high as u16) << 8))
    }

    fn write_byte_internal(&self, register: u8, value: u8) -> EcResult<()> {
        if self.wait_write() {
            let _ = self.driver.write_io_port(EcPort::Command as u32, EcCommand::Write as u8);
            if self.wait_write() {
                let _ = self.driver.write_io_port(EcPort::Data as u32, register);
                if self.wait_write() {
                    let _ = self.driver.write_io_port(EcPort::Data as u32, value);
                    return Ok(());
                }
            }
        }
        Err(EcError::WaitTimeout(format!("write_byte_internal(0x{:02X})", register)))
    }
}
