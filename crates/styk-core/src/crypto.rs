//! base64url, hashing, HMAC and secure random. Target-agnostic (no `worker`
//! dependency) so it unit-tests natively.

use base64::{engine::general_purpose::STANDARD, engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub fn b64url(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

pub fn b64url_decode(s: &str) -> Result<Vec<u8>, String> {
    URL_SAFE_NO_PAD.decode(s).map_err(|e| e.to_string())
}

/// Standard (padded) base64 — the wire format for binary attachments.
pub fn b64_standard_decode(s: &str) -> Result<Vec<u8>, String> {
    STANDARD.decode(s.trim()).map_err(|e| e.to_string())
}

pub fn sha256_hex(input: &str) -> String {
    hex(&Sha256::digest(input.as_bytes()))
}

pub fn sha256_hex_bytes(input: &[u8]) -> String {
    hex(&Sha256::digest(input))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::getrandom(&mut buf).expect("rng");
    b64url(&buf)
}

pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    getrandom::getrandom(&mut buf).expect("rng");
    buf
}

pub fn ct_eq(a: &str, b: &str) -> bool {
    a.as_bytes().ct_eq(b.as_bytes()).into()
}

pub fn ct_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

/// HMAC-SHA256 over strings, base64url encoded.
pub fn hmac_sha256(secret: &str, message: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("hmac accepts any key");
    mac.update(message.as_bytes());
    b64url(&mac.finalize().into_bytes())
}

/// HMAC-SHA256 with a raw byte key, returning the raw MAC. Webhook signing
/// (Standard Webhooks) keys on bytes, not on a string.
pub fn hmac_sha256_raw(key: &[u8], message: &[u8]) -> Vec<u8> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("hmac accepts any key");
    mac.update(message);
    mac.finalize().into_bytes().to_vec()
}

/// Standard (padded) base64.
pub fn b64_standard(bytes: &[u8]) -> String {
    STANDARD.encode(bytes)
}

/// PKCE S256 challenge for a verifier (RFC 7636).
pub fn s256_challenge(verifier: &str) -> String {
    b64url(&Sha256::digest(verifier.as_bytes()))
}

/// RFC 7636 §4.6 verification. Verifier length is bounded at 43..=128.
pub fn verify_pkce(verifier: &str, stored_challenge: &str) -> bool {
    if verifier.len() < 43 || verifier.len() > 128 {
        return false;
    }
    ct_eq(&s256_challenge(verifier), stored_challenge)
}

#[cfg(test)]
mod tests {
    use super::*;

    // RFC 7636 Appendix B test vector.
    const VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
    const CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

    #[test]
    fn pkce_matches_rfc_vector() {
        assert_eq!(s256_challenge(VERIFIER), CHALLENGE);
        assert!(verify_pkce(VERIFIER, CHALLENGE));
    }

    #[test]
    fn pkce_rejects_wrong_and_out_of_range_verifiers() {
        assert!(!verify_pkce(&"x".repeat(43), CHALLENGE));
        assert!(!verify_pkce("short", CHALLENGE));
        assert!(!verify_pkce(&"y".repeat(129), CHALLENGE));
    }

    #[test]
    fn hmac_is_deterministic_and_key_dependent() {
        assert_eq!(hmac_sha256("k", "m"), hmac_sha256("k", "m"));
        assert_ne!(hmac_sha256("k", "m"), hmac_sha256("k2", "m"));
        assert_ne!(hmac_sha256("k", "m"), hmac_sha256("k", "m2"));
    }

    #[test]
    fn random_tokens_are_unique_and_url_safe() {
        let a = random_token(16);
        let b = random_token(16);
        assert_ne!(a, b);
        assert!(a
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    }

    #[test]
    fn base64_roundtrips() {
        assert_eq!(b64url_decode(&b64url(b"hello")).unwrap(), b"hello");
        assert_eq!(b64_standard_decode("aGVsbG8=").unwrap(), b"hello");
        assert!(b64_standard_decode("not base64 !!").is_err());
    }
}
