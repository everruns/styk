//! Webhooks: where Styk may send them, how they are signed, and how delivery
//! backs off.
//!
//! Decision (signing): the Standard Webhooks scheme — `webhook-id`,
//! `webhook-timestamp` and `webhook-signature: v1,<base64 HMAC-SHA256>` over
//! `{id}.{timestamp}.{body}` — so receivers can verify with an existing
//! library instead of our own recipe.
//!
//! Decision (secrets): a webhook's signing secret is derived, not stored:
//! `HMAC-SHA256(WEBHOOK_KEY, "styk-webhook:" + webhook_id)`. It is shown once
//! at creation and recomputed at delivery. The database never holds a secret
//! that would sign for a receiver, so a leaked database is not a leaked set of
//! webhook secrets, and there is no encryption key and ciphertext column to
//! manage. Rotating `WEBHOOK_KEY` rotates every webhook's secret at once.

use crate::crypto::{b64_standard, hmac_sha256_raw};
use url::{Host, Url};

pub const SECRET_PREFIX: &str = "whsec_";

/// Delay before each retry, in seconds, after the first attempt fails. After
/// the last one the delivery is dropped.
pub const BACKOFF: [i64; 5] = [60, 5 * 60, 30 * 60, 2 * 60 * 60, 12 * 60 * 60];

/// A webhook that has failed every delivery for this long is switched off.
pub const DISABLE_AFTER_SECS: i64 = 24 * 60 * 60;

/// Longest URL accepted.
pub const MAX_URL: usize = 500;

/// Why a URL may not receive webhooks, or `Ok` with its normalized form.
///
/// HTTPS to a public domain name on the default port, with no credentials in
/// it. IP literals and private names are refused without resolving anything,
/// which removes the obvious server-side request forgery targets; redirects
/// are never followed at delivery, so a public name cannot bounce a request
/// somewhere private either.
pub fn validate_url(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.len() > MAX_URL {
        return Err(format!("a webhook URL is at most {MAX_URL} characters"));
    }
    let u = Url::parse(raw).map_err(|_| "not a URL".to_string())?;
    if u.scheme() != "https" {
        return Err("webhooks are delivered over https only".into());
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err("no credentials in the URL; verify the signature instead".into());
    }
    if u.port().is_some() {
        return Err("webhooks go to the default https port".into());
    }
    if u.fragment().is_some() {
        return Err("no fragment in a webhook URL".into());
    }
    match u.host() {
        Some(Host::Domain(d)) if crate::cimd::is_public_domain(d) => Ok(u.to_string()),
        Some(Host::Domain(_)) => Err("webhooks go to a public host name".into()),
        _ => Err("webhooks go to a host name, not an IP address".into()),
    }
}

/// The raw signing key for one webhook.
fn key(master: &str, webhook_id: &str) -> Vec<u8> {
    hmac_sha256_raw(
        master.as_bytes(),
        format!("styk-webhook:{webhook_id}").as_bytes(),
    )
}

/// The secret a receiver is given, in the Standard Webhooks `whsec_` form.
pub fn secret(master: &str, webhook_id: &str) -> String {
    format!("{SECRET_PREFIX}{}", b64_standard(&key(master, webhook_id)))
}

/// The `webhook-signature` header value for one delivery.
pub fn signature(
    master: &str,
    webhook_id: &str,
    msg_id: &str,
    timestamp: i64,
    body: &str,
) -> String {
    let signed = format!("{msg_id}.{timestamp}.{body}");
    format!(
        "v1,{}",
        b64_standard(&hmac_sha256_raw(
            &key(master, webhook_id),
            signed.as_bytes()
        ))
    )
}

/// When to try again after `attempts` failed deliveries, or `None` to give up.
pub fn next_attempt(now: i64, attempts: usize) -> Option<i64> {
    BACKOFF.get(attempts.checked_sub(1)?).map(|d| now + d)
}

/// Should a webhook failing since `failing_since` be switched off now?
pub fn should_disable(failing_since: Option<i64>, now: i64) -> bool {
    failing_since
        .map(|t| now - t >= DISABLE_AFTER_SECS)
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::b64_standard_decode;

    #[test]
    fn only_public_https_names_receive_webhooks() {
        assert!(validate_url("https://hooks.example.com/styk").is_ok());
        for bad in [
            "http://hooks.example.com/x",
            "https://127.0.0.1/x",
            "https://[::1]/x",
            "https://10.0.0.5/x",
            "https://localhost/x",
            "https://printer.local/x",
            "https://intranet/x",
            "https://user:pw@hooks.example.com/x",
            "https://hooks.example.com:8443/x",
            "https://hooks.example.com/x#frag",
            "ftp://hooks.example.com/x",
            "not a url",
        ] {
            assert!(validate_url(bad).is_err(), "{bad}");
        }
        assert!(validate_url(&format!("https://a.example.com/{}", "x".repeat(MAX_URL))).is_err());
    }

    #[test]
    fn secrets_are_derived_per_webhook_and_per_key() {
        let a = secret("master", "wh_1");
        assert!(a.starts_with(SECRET_PREFIX));
        assert_eq!(a, secret("master", "wh_1"));
        assert_ne!(a, secret("master", "wh_2"));
        assert_ne!(a, secret("other", "wh_1"));
        assert_eq!(
            b64_standard_decode(&a[SECRET_PREFIX.len()..])
                .unwrap()
                .len(),
            32
        );
    }

    #[test]
    fn signatures_follow_standard_webhooks() {
        // A receiver holding the secret recomputes the same value.
        let s = secret("master", "wh_1");
        let key = b64_standard_decode(&s[SECRET_PREFIX.len()..]).unwrap();
        let expected = format!(
            "v1,{}",
            b64_standard(&hmac_sha256_raw(&key, b"msg_1.1700000000.{\"a\":1}"))
        );
        assert_eq!(
            signature("master", "wh_1", "msg_1", 1_700_000_000, "{\"a\":1}"),
            expected
        );
        assert_ne!(
            signature("master", "wh_1", "msg_1", 1_700_000_001, "{\"a\":1}"),
            expected
        );
    }

    #[test]
    fn delivery_backs_off_then_gives_up() {
        assert_eq!(next_attempt(1000, 0), None);
        assert_eq!(next_attempt(1000, 1), Some(1060));
        assert_eq!(next_attempt(1000, 5), Some(1000 + 12 * 3600));
        assert_eq!(next_attempt(1000, 6), None);
    }

    #[test]
    fn a_day_of_failures_disables() {
        assert!(!should_disable(None, 10));
        assert!(!should_disable(Some(0), DISABLE_AFTER_SECS - 1));
        assert!(should_disable(Some(0), DISABLE_AFTER_SECS));
    }
}
