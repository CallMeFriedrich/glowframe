//! Random tokens and the DPAPI-protected MQTT password (SPEC §6.6).

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom, CRYPT_INTEGER_BLOB,
    CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};

/// `n` random bytes as lowercase hex from the system RNG; `None` if the
/// RNG fails (then no token is created and the remote stays off).
pub fn random_hex(n: usize) -> Option<String> {
    let mut buf = vec![0u8; n];
    // SAFETY: the buffer is valid and writable for its length.
    let status = unsafe { BCryptGenRandom(None, &mut buf, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    status.is_ok().then(|| to_hex(&buf))
}

fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Encrypts for the current Windows user; hex for the settings file.
pub fn protect(plain: &str) -> Option<String> {
    if plain.is_empty() {
        return Some(String::new());
    }
    let mut data = plain.as_bytes().to_vec();
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: input points to `data`, which outlives the call; the output
    // blob is allocated by the system and freed with LocalFree below.
    unsafe {
        CryptProtectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
        .ok()?;
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData.cast())));
        Some(to_hex(&bytes))
    }
}

/// Decrypts a value written by [`protect`]; `None` if it is not readable
/// (other user or machine, damaged).
pub fn unprotect(hex: &str) -> Option<String> {
    if hex.is_empty() {
        return Some(String::new());
    }
    let mut data = from_hex(hex)?;
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: as in `protect`.
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
        .ok()?;
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData.cast())));
        String::from_utf8(bytes).ok()
    }
}

/// Constant-time comparison for the web token.
pub fn same(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.bytes()
        .zip(b.bytes())
        .fold(0u8, |acc, (x, y)| acc | (x ^ y))
        == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_hex_has_length_and_varies() {
        let a = random_hex(12).unwrap();
        assert_eq!(a.len(), 24);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(Some(a), random_hex(12));
    }

    #[test]
    fn dpapi_round_trip() {
        let enc = protect("s3cret pw").unwrap();
        assert!(!enc.contains("s3cret"));
        assert_eq!(unprotect(&enc).as_deref(), Some("s3cret pw"));
        assert_eq!(unprotect("zz"), None);
        assert_eq!(protect("").as_deref(), Some(""));
    }

    #[test]
    fn same_compares() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "ab"));
    }
}
