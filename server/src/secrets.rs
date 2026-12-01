//! Random values from the operating system (port of Python's `secrets` helpers).

use base64::Engine as _;

/// `n` random bytes from the operating system.
pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    // The OS random source failing is not recoverable; refuse to continue with weak values.
    if getrandom::fill(&mut buf).is_err() {
        panic!("the operating system random source is unavailable");
    }
    buf
}

/// `secrets.token_hex(n)`: `2n` lowercase hex characters.
pub fn token_hex(n: usize) -> String {
    hex(&random_bytes(n))
}

/// `secrets.token_urlsafe(n)`: URL-safe base64 of `n` random bytes, without padding.
pub fn token_urlsafe(n: usize) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(random_bytes(n))
}

/// `secrets.choice(alphabet)` repeated `count` times (uniform, by rejection sampling).
pub fn choose(alphabet: &[u8], count: usize) -> String {
    let n = alphabet.len();
    assert!((1..=256).contains(&n));
    let limit = 256 - (256 % n); // bytes at or above this would bias the choice
    let mut out = String::with_capacity(count);
    while out.len() < count {
        for b in random_bytes(count * 2) {
            if (b as usize) < limit && out.len() < count {
                out.push(alphabet[b as usize % n] as char);
            }
        }
    }
    out
}

/// Lowercase hex of bytes (`bytes.hex()`).
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 15) as usize] as char);
    }
    out
}

/// `bytes.fromhex(text)` (whitespace between bytes allowed, like Python).
pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !digits.len().is_multiple_of(2) {
        return None;
    }
    digits
        .chunks(2)
        .map(|pair| {
            let hi = (pair[0] as char).to_digit(16)?;
            let lo = (pair[1] as char).to_digit(16)?;
            Some((hi * 16 + lo) as u8)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats() {
        assert_eq!(token_hex(8).len(), 16);
        assert_eq!(token_urlsafe(48).len(), 64);
        let code = choose(b"AB", 12);
        assert!(code.len() == 12 && code.bytes().all(|b| b == b'A' || b == b'B'));
        assert_eq!(from_hex("0aff"), Some(vec![10, 255]));
        assert_eq!(from_hex("0g"), None);
        assert_eq!(hex(&[1, 171]), "01ab");
    }
}
