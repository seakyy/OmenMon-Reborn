//! Native Windows CNG (`bcrypt.dll`) SHA-256 hashing and constant-time digest comparison.
//!
//! Uses only the Windows Cryptography Next Generation API (`BCrypt*`) with zero third-party
//! cryptographic crates and RAII handle guards for deterministic cleanup.

use windows::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_HANDLE, BCRYPT_HASH_HANDLE, BCRYPT_HASH_LENGTH, BCRYPT_OBJECT_LENGTH,
    BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS, BCRYPT_SHA256_ALGORITHM, BCryptCloseAlgorithmProvider,
    BCryptCreateHash, BCryptDestroyHash, BCryptFinishHash, BCryptGetProperty, BCryptHashData,
    BCryptOpenAlgorithmProvider,
};
use windows::core::PCWSTR;

/// Maximum bytes passed to a single `BCryptHashData` call (safely below `u32::MAX`).
const HASH_CHUNK_SIZE: usize = 16 * 1024 * 1024;

struct AlgProviderGuard(BCRYPT_ALG_HANDLE);

impl AlgProviderGuard {
    fn open_sha256() -> std::result::Result<Self, String> {
        let mut handle = BCRYPT_ALG_HANDLE::default();
        let status = unsafe {
            BCryptOpenAlgorithmProvider(
                &mut handle,
                BCRYPT_SHA256_ALGORITHM,
                PCWSTR::null(),
                BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
            )
        };
        if status.is_err() || handle.0.is_null() {
            return Err(format!(
                "BCryptOpenAlgorithmProvider(SHA256) failed (NTSTATUS 0x{:08X})",
                status.0 as u32
            ));
        }
        Ok(Self(handle))
    }

    fn query_u32_property(&self, prop: PCWSTR, label: &str) -> std::result::Result<u32, String> {
        let mut buf = [0u8; std::mem::size_of::<u32>()];
        let mut result_len: u32 = 0;
        let status = unsafe {
            BCryptGetProperty(
                BCRYPT_HANDLE(self.0.0),
                prop,
                Some(&mut buf),
                &mut result_len,
                0,
            )
        };
        if status.is_err() || result_len as usize != buf.len() {
            return Err(format!(
                "BCryptGetProperty({}) failed (NTSTATUS 0x{:08X}, bytes={})",
                label, status.0 as u32, result_len
            ));
        }
        Ok(u32::from_ne_bytes(buf))
    }
}

impl Drop for AlgProviderGuard {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            unsafe {
                let _ = BCryptCloseAlgorithmProvider(self.0, 0);
            }
        }
    }
}

/// RAII guard for a CNG hash handle and its backing object buffer.
///
/// `Drop::drop` destroys `handle` via `BCryptDestroyHash` before `_object_buf` is freed.
struct HashGuard {
    handle: BCRYPT_HASH_HANDLE,
    _object_buf: Box<[u8]>,
}

impl HashGuard {
    fn create(alg: &AlgProviderGuard, object_len: usize) -> std::result::Result<Self, String> {
        if object_len == 0 {
            return Err("BCrypt BCRYPT_OBJECT_LENGTH returned 0".into());
        }
        let mut object_buf = vec![0u8; object_len].into_boxed_slice();
        let mut handle = BCRYPT_HASH_HANDLE::default();
        let status =
            unsafe { BCryptCreateHash(alg.0, &mut handle, Some(&mut object_buf), None, 0) };
        if status.is_err() || handle.0.is_null() {
            return Err(format!(
                "BCryptCreateHash(SHA256) failed (NTSTATUS 0x{:08X})",
                status.0 as u32
            ));
        }
        Ok(Self {
            handle,
            _object_buf: object_buf,
        })
    }

    fn update(&mut self, data: &[u8]) -> std::result::Result<(), String> {
        for chunk in data.chunks(HASH_CHUNK_SIZE) {
            let status = unsafe { BCryptHashData(self.handle, chunk, 0) };
            if status.is_err() {
                return Err(format!(
                    "BCryptHashData failed (NTSTATUS 0x{:08X})",
                    status.0 as u32
                ));
            }
        }
        Ok(())
    }

    fn finish(self) -> std::result::Result<[u8; 32], String> {
        let mut digest = [0u8; 32];
        let status = unsafe { BCryptFinishHash(self.handle, &mut digest, 0) };
        if status.is_err() {
            return Err(format!(
                "BCryptFinishHash failed (NTSTATUS 0x{:08X})",
                status.0 as u32
            ));
        }
        Ok(digest)
    }
}

impl Drop for HashGuard {
    fn drop(&mut self) {
        if !self.handle.0.is_null() {
            unsafe {
                let _ = BCryptDestroyHash(self.handle);
            }
        }
    }
}

/// Computes the SHA-256 digest of `data` using Windows CNG (`BCrypt`).
pub fn sha256_bytes(data: &[u8]) -> std::result::Result<[u8; 32], String> {
    let alg = AlgProviderGuard::open_sha256()?;
    let object_len = alg.query_u32_property(BCRYPT_OBJECT_LENGTH, "ObjectLength")? as usize;
    let hash_len = alg.query_u32_property(BCRYPT_HASH_LENGTH, "HashDigestLength")? as usize;
    if hash_len != 32 {
        return Err(format!(
            "Unexpected SHA-256 HashDigestLength from CNG: {} (expected 32)",
            hash_len
        ));
    }

    let mut hash = HashGuard::create(&alg, object_len)?;
    hash.update(data)?;
    hash.finish()
}

/// Computes the lowercase 64-character hexadecimal SHA-256 digest of `data` using Windows CNG.
pub fn sha256_hex(data: &[u8]) -> std::result::Result<String, String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = sha256_bytes(data)?;
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0F) as usize] as char);
    }
    Ok(out)
}

#[inline]
fn ct_le(a: u8, b: u8) -> u8 {
    let diff = i32::from(b) - i32::from(a);
    ((!diff) >> 31) as u8 & 1
}

#[inline]
fn ct_in_range(x: u8, lo: u8, hi: u8) -> u8 {
    ct_le(lo, x) & ct_le(x, hi)
}

#[inline]
fn hex_nibble_ct(byte: u8) -> (u8, u8) {
    let is_dec = ct_in_range(byte, b'0', b'9');
    let is_low = ct_in_range(byte, b'a', b'f');
    let is_upp = ct_in_range(byte, b'A', b'F');

    let valid = is_dec | is_low | is_upp;
    let dec_val = byte.wrapping_sub(b'0');
    let low_val = byte.wrapping_sub(b'a').wrapping_add(10);
    let upp_val = byte.wrapping_sub(b'A').wrapping_add(10);

    let nibble = (0u8.wrapping_sub(is_dec) & dec_val)
        | (0u8.wrapping_sub(is_low) & low_val)
        | (0u8.wrapping_sub(is_upp) & upp_val);
    (nibble, valid)
}

/// Compares two 64-character ASCII hexadecimal SHA-256 digests in constant time,
/// treating ASCII hex case (`a-f` / `A-F`) as equivalent and rejecting any non-hex
/// characters or non-64-byte inputs.
pub fn constant_time_eq_hex(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != 64 || bb.len() != 64 {
        return false;
    }

    let mut diff: u8 = 0;
    let mut invalid: u8 = 0;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        let (nx, ok_x) = hex_nibble_ct(x);
        let (ny, ok_y) = hex_nibble_ct(y);
        diff |= nx ^ ny;
        invalid |= (ok_x ^ 1) | (ok_y ^ 1);
    }

    std::hint::black_box(diff | invalid) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sha256_nist_fips_180_4_vectors() {
        // NIST FIPS 180-4: empty input
        assert_eq!(
            sha256_hex(b"").unwrap(),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );

        // NIST FIPS 180-4: "abc"
        assert_eq!(
            sha256_hex(b"abc").unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        // NIST FIPS 180-4: two-block message
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq").unwrap(),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );

        // NIST FIPS 180-4: 1,000,000 repetitions of 'a' (multi-kilobyte / 1 MB input)
        let one_million_a = vec![b'a'; 1_000_000];
        assert_eq!(
            sha256_hex(&one_million_a).unwrap(),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );

        // Raw byte digest matches hex representation
        let raw = sha256_bytes(b"abc").unwrap();
        assert_eq!(raw[0], 0xba);
        assert_eq!(raw[1], 0x78);
        assert_eq!(raw[31], 0xad);
    }

    #[test]
    fn test_constant_time_eq_hex() {
        let lower = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let upper = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";
        let mixed = "Ba7816bF8f01CfeA414140de5dae2223b00361A396177a9cb410ff61f20015aD";

        assert!(constant_time_eq_hex(lower, lower));
        assert!(constant_time_eq_hex(lower, upper));
        assert!(constant_time_eq_hex(lower, mixed));

        // 1-char diffs at beginning, middle, and end
        assert!(!constant_time_eq_hex(
            lower,
            "aa7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        ));
        assert!(!constant_time_eq_hex(
            lower,
            "ba7816bf8f01cfea414140de5dae2224b00361a396177a9cb410ff61f20015ad"
        ));
        assert!(!constant_time_eq_hex(
            lower,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ae"
        ));

        // Length mismatches
        assert!(!constant_time_eq_hex("", ""));
        assert!(!constant_time_eq_hex(&lower[..63], &lower[..63]));
        assert!(!constant_time_eq_hex(lower, &format!("{}0", lower)));

        // Non-hex characters must be rejected even if identical on both sides
        let non_hex = "za7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(!constant_time_eq_hex(non_hex, non_hex));
        let space_hex = " a7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(!constant_time_eq_hex(space_hex, space_hex));
    }
}
