use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub const EC_TRACE_CAPACITY: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EcTraceOp {
    Read,
    Write,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EcTraceEntry {
    pub timestamp_ms: u64,
    pub register: u8,
    pub value: u8,
    pub op: EcTraceOp,
}

impl Default for EcTraceEntry {
    fn default() -> Self {
        Self {
            timestamp_ms: 0,
            register: 0,
            value: 0,
            op: EcTraceOp::Read,
        }
    }
}

struct EcTraceInner {
    buffer: Box<[EcTraceEntry; EC_TRACE_CAPACITY]>,
    head: usize,
}

impl EcTraceInner {
    fn new() -> Self {
        Self {
            buffer: Box::new([EcTraceEntry::default(); EC_TRACE_CAPACITY]),
            head: 0,
        }
    }
}

pub struct EcTrace {
    enabled: AtomicBool,
    inner: Mutex<EcTraceInner>,
}

impl Default for EcTrace {
    fn default() -> Self {
        Self::new()
    }
}

impl EcTrace {
    pub fn new() -> Self {
        Self {
            enabled: AtomicBool::new(true),
            inner: Mutex::new(EcTraceInner::new()),
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn record_read(&self, register: u8, value: u8) {
        self.record(EcTraceOp::Read, register, value);
    }

    pub fn record_write(&self, register: u8, value: u8) {
        self.record(EcTraceOp::Write, register, value);
    }

    fn record(&self, op: EcTraceOp, register: u8, value: u8) {
        if !self.is_enabled() {
            return;
        }
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .max(1) as u64;
        self.record_with_timestamp(op, register, value, ts);
    }

    pub fn record_with_timestamp(&self, op: EcTraceOp, register: u8, value: u8, timestamp_ms: u64) {
        if !self.is_enabled() {
            return;
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let idx = guard.head;
        guard.buffer[idx] = EcTraceEntry {
            timestamp_ms: timestamp_ms.max(1),
            register,
            value,
            op,
        };
        guard.head = (idx + 1) % EC_TRACE_CAPACITY;
    }

    /// Returns recorded trace entries in chronological order (oldest first).
    pub fn snapshot(&self) -> Vec<EcTraceEntry> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::with_capacity(EC_TRACE_CAPACITY);
        for offset in 0..EC_TRACE_CAPACITY {
            let idx = (guard.head + offset) % EC_TRACE_CAPACITY;
            let entry = guard.buffer[idx];
            if entry.timestamp_ms != 0 {
                out.push(entry);
            }
        }
        out
    }

    pub fn format_markdown(&self, max_entries: usize) -> String {
        let entries = self.snapshot();
        if entries.is_empty() || max_entries == 0 {
            return "No EC trace entries recorded.".to_string();
        }
        let start = entries.len().saturating_sub(max_entries);
        let slice = &entries[start..];
        let newest_ts = slice.last().map(|e| e.timestamp_ms).unwrap_or(0) as i64;

        let mut out = String::from("```text\n   Δms  Op     Reg   Val\n");
        for entry in slice {
            let delta = (entry.timestamp_ms as i64) - newest_ts;
            let op_str = match entry.op {
                EcTraceOp::Read => "READ ",
                EcTraceOp::Write => "WRITE",
            };
            out.push_str(&format!(
                "{:>6}  {}  0x{:02X}  0x{:02X}\n",
                delta, op_str, entry.register, entry.value
            ));
        }
        out.push_str("```");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ec_trace_wraparound_and_chronological_snapshot() {
        let trace = EcTrace::new();
        assert!(trace.is_enabled());

        // Write 1100 entries (> 1024 capacity)
        for i in 0..1100u64 {
            let reg = (i % 256) as u8;
            let val = ((i * 3) % 256) as u8;
            if i % 2 == 0 {
                trace.record_with_timestamp(EcTraceOp::Read, reg, val, 1000 + i);
            } else {
                trace.record_with_timestamp(EcTraceOp::Write, reg, val, 1000 + i);
            }
        }

        let snap = trace.snapshot();
        assert_eq!(snap.len(), EC_TRACE_CAPACITY);
        // Oldest retained entry should be i = 1100 - 1024 = 76
        assert_eq!(snap[0].timestamp_ms, 1076);
        assert_eq!(snap[0].register, (76 % 256) as u8);
        assert_eq!(snap[0].op, EcTraceOp::Read);

        // Newest entry should be i = 1099
        let last = snap.last().unwrap();
        assert_eq!(last.timestamp_ms, 2099);
        assert_eq!(last.register, (1099 % 256) as u8);
        assert_eq!(last.op, EcTraceOp::Write);

        // Strictly monotonically increasing timestamps
        for w in snap.windows(2) {
            assert!(w[0].timestamp_ms < w[1].timestamp_ms);
        }
    }

    #[test]
    fn test_ec_trace_enable_disable() {
        let trace = EcTrace::new();
        trace.record_with_timestamp(EcTraceOp::Read, 0x57, 45, 100);
        trace.set_enabled(false);
        assert!(!trace.is_enabled());
        trace.record_with_timestamp(EcTraceOp::Write, 0x62, 0x10, 200);
        trace.set_enabled(true);
        trace.record_with_timestamp(EcTraceOp::Read, 0xB7, 50, 300);

        let snap = trace.snapshot();
        assert_eq!(snap.len(), 2);
        assert_eq!(snap[0].register, 0x57);
        assert_eq!(snap[1].register, 0xB7);
    }

    #[test]
    fn test_ec_trace_format_markdown() {
        let trace = EcTrace::new();
        assert_eq!(trace.format_markdown(256), "No EC trace entries recorded.");

        trace.record_with_timestamp(EcTraceOp::Read, 0x57, 0x2D, 1000);
        trace.record_with_timestamp(EcTraceOp::Write, 0x2E, 0x32, 1025);

        let md = trace.format_markdown(256);
        assert!(md.contains("Δms"));
        assert!(md.contains("READ "));
        assert!(md.contains("WRITE"));
        assert!(md.contains("0x57"));
        assert!(md.contains("0x2D"));
        assert!(md.contains("-25"));
        assert!(md.contains("0  WRITE  0x2E  0x32"));

        // max_entries truncation keeps newest entries
        let md_one = trace.format_markdown(1);
        assert!(!md_one.contains("0x57"));
        assert!(md_one.contains("0x2E"));
    }
}
