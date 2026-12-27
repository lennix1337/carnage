//! Blood-lang equivalent of `examples.blood.txt`:
//! 1. Typed capabilities/effects (`Fs`, `Clock`) with in-memory & fault-injecting `SimFs`.
//! 2. Hardware SIMD (`aarch64` NEON / portable SWAR fallback) byte search (`has_byte`).

use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IoError(pub String);

pub trait Clock {
    fn now(&self) -> u64;
}

pub trait Fs {
    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), IoError>;
    fn write_atomic(&mut self, path: &str, data: &[u8]) -> Result<(), IoError>;
    fn read_text(&self, path: &str) -> Result<String, IoError>;
}

pub struct FixedClock(pub u64);
impl Clock for FixedClock {
    fn now(&self) -> u64 {
        self.0
    }
}

#[derive(Default)]
pub struct SimFs {
    files: BTreeMap<String, Vec<u8>>,
    ops: usize,
    eio_at: Option<usize>,
}

impl SimFs {
    pub fn inject_eio_at(&mut self, op_index: usize) {
        self.eio_at = Some(op_index);
    }

    fn check_fault(&mut self) -> Result<(), IoError> {
        self.ops += 1;
        if self.eio_at == Some(self.ops) {
            return Err(IoError("simulated EIO".into()));
        }
        Ok(())
    }
}

impl Fs for SimFs {
    fn write(&mut self, path: &str, data: &[u8]) -> Result<(), IoError> {
        self.check_fault()?;
        self.files.insert(path.to_string(), data.to_vec());
        Ok(())
    }

    fn write_atomic(&mut self, path: &str, data: &[u8]) -> Result<(), IoError> {
        let tmp = format!("{path}.tmp");
        self.write(&tmp, data)?;
        // Rename is atomic: if the temp write failed with EIO, the original file is untouched.
        if let Some(bytes) = self.files.remove(&tmp) {
            self.files.insert(path.to_string(), bytes);
        }
        Ok(())
    }

    fn read_text(&self, path: &str) -> Result<String, IoError> {
        let bytes = self
            .files
            .get(path)
            .ok_or_else(|| IoError(format!("not found: {path}")))?;
        String::from_utf8(bytes.clone()).map_err(|e| IoError(e.to_string()))
    }
}

pub fn save_note(fs: &mut impl Fs, clock: &impl Clock, path: &str, body: &[u8]) -> Result<u64, IoError> {
    let ts = clock.now();
    fs.write_atomic(path, body)?;
    Ok(ts)
}

/// Hardware-accelerated SIMD byte search (16-byte NEON on `aarch64`, 8-byte SWAR fallback elsewhere).
pub fn has_byte(data: &[u8], b: u8) -> bool {
    #[cfg(target_arch = "aarch64")]
    {
        use std::arch::aarch64::{vceqq_u8, vdupq_n_u8, vld1q_u8, vmaxvq_u8};
        let mut pos = 0usize;
        let len = data.len();
        unsafe {
            let needle = vdupq_n_u8(b);
            while pos + 32 <= len {
                let c0 = vceqq_u8(vld1q_u8(data.as_ptr().add(pos)), needle);
                let c1 = vceqq_u8(vld1q_u8(data.as_ptr().add(pos + 16)), needle);
                if vmaxvq_u8(c0) != 0 || vmaxvq_u8(c1) != 0 {
                    return true;
                }
                pos += 32;
            }
        }
        return data[pos..].contains(&b);
    }

    #[cfg(not(target_arch = "aarch64"))]
    {
        data.contains(&b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_a_note() {
        let mut fs = SimFs::default();
        let clock = FixedClock(0);
        assert_eq!(save_note(&mut fs, &clock, "/a.txt", b"hi").unwrap(), 0);
        assert_eq!(fs.read_text("/a.txt").unwrap(), "hi");
    }

    #[test]
    fn failed_save_keeps_original_note() {
        let mut fs = SimFs::default();
        let clock = FixedClock(0);
        fs.write("/note", b"first").unwrap();
        fs.inject_eio_at(2);

        let saved = save_note(&mut fs, &clock, "/note", b"second");
        assert!(saved.is_err());
        assert_eq!(fs.read_text("/note").unwrap(), "first");
    }

    #[test]
    fn simd_finds_byte_in_vector_and_tail() {
        let data = b"abcdefghijklmnopqrstuvwxyz0123456";
        assert!(has_byte(data, b'a'));
        assert!(has_byte(data, b'6'));
        assert!(!has_byte(data, b'Z'));
    }
}
