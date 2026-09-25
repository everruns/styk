//! Identifiers. Random and prefixed, so a mistyped id is obviously the wrong
//! kind of thing and no id can be guessed from another.
//!
//! Decision: message ids sort by creation time (a 48-bit millisecond clock in
//! front of 80 random bits, Crockford base32, like a ULID). Channel history
//! pages on `id < before` with no second column, and ordering by id is
//! ordering by time. The time an id reveals is also shown next to the message,
//! so nothing leaks; the 80 random bits keep ids unguessable.

use crate::crypto::random_bytes;

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// `prefix_` plus 16 random bytes, base64url.
pub fn random_id(prefix: &str) -> String {
    format!("{prefix}_{}", crate::crypto::random_token(16))
}

/// A time-ordered id: `prefix_` plus 26 Crockford base32 characters.
pub fn ordered_id(prefix: &str, unix_millis: u64) -> String {
    ordered_id_from(prefix, unix_millis, &random_bytes(10))
}

pub fn ordered_id_from(prefix: &str, unix_millis: u64, random: &[u8]) -> String {
    // 128 bits: 48 of time, 80 of randomness.
    let mut v: u128 = (unix_millis as u128 & 0xFFFF_FFFF_FFFF) << 80;
    for (i, b) in random.iter().take(10).enumerate() {
        v |= (*b as u128) << (72 - 8 * i);
    }
    let mut out = [0u8; 26];
    for (i, slot) in out.iter_mut().enumerate() {
        let shift = 125 - 5 * i as i32;
        let idx = if shift >= 0 {
            (v >> shift) & 0x1f
        } else {
            (v << -shift) & 0x1f
        };
        *slot = CROCKFORD[idx as usize];
    }
    format!("{prefix}_{}", String::from_utf8_lossy(&out))
}

/// Whether a string could be an id with this prefix. Cheap shape check before
/// a lookup, so garbage never reaches SQL as a key.
pub fn looks_like(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix)
        .and_then(|r| r.strip_prefix('_'))
        .map(|r| {
            !r.is_empty()
                && r.len() <= 40
                && r.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordered_ids_sort_by_time() {
        let a = ordered_id_from("msg", 1_700_000_000_000, &[0xff; 10]);
        let b = ordered_id_from("msg", 1_700_000_000_001, &[0x00; 10]);
        assert!(a < b, "{a} < {b}");
        assert_eq!(a.len(), 4 + 26);
        let c = ordered_id("msg", 1_700_000_000_000);
        let d = ordered_id("msg", 1_700_000_000_000);
        assert_ne!(c, d);
    }

    #[test]
    fn ordered_ids_use_the_crockford_alphabet() {
        let id = ordered_id_from("msg", u64::MAX, &[0xAB; 10]);
        assert!(id[4..].bytes().all(|b| CROCKFORD.contains(&b)));
    }

    #[test]
    fn random_ids_carry_their_prefix() {
        let id = random_id("ch");
        assert!(id.starts_with("ch_"));
        assert!(looks_like(&id, "ch"));
        assert!(!looks_like(&id, "ag"));
        assert!(!looks_like("ch_", "ch"));
        assert!(!looks_like("ch_' OR 1=1", "ch"));
        assert!(looks_like(&ordered_id("msg", 1), "msg"));
    }
}
