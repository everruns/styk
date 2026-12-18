//! Client authentication at the token endpoint: `private_key_jwt` (RFC 7523
//! §2.2) for Client ID Metadata Document clients, and the rule that a public
//! client must not present credentials at all. Target-agnostic; the signature
//! itself is checked by the Worker with WebCrypto, from the algorithm
//! parameters chosen here.
//!
//! Decision: verify signatures with the Workers WebCrypto API rather than a
//! Rust crypto crate. It is already in the runtime, adds no dependency to
//! vet, and covers every algorithm on the allowlist below.

use crate::crypto::b64url_decode;
use serde_json::{json, Value};

pub const ASSERTION_TYPE: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";

/// The algorithm allowlist (RFC 8725 §3.1). `none` and HMAC never pass.
pub const SIGNING_ALGS: [&str; 4] = ["RS256", "PS256", "ES256", "EdDSA"];

/// The furthest ahead an assertion's `exp` may be: it is a one-shot proof,
/// not a credential to keep.
pub const MAX_LIFETIME: u64 = 5 * 60;

/// Clock skew tolerated on `exp`, `nbf` and `iat`.
pub const SKEW: u64 = 60;

/// Largest assertion read.
pub const MAX_ASSERTION_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct Jwt {
    pub header: Value,
    pub claims: Value,
    /// `base64url(header) . base64url(payload)`: the bytes that were signed.
    pub signing_input: String,
    pub signature: Vec<u8>,
}

/// Split and decode a compact JWS. Nothing is trusted yet.
pub fn parse(assertion: &str) -> Result<Jwt, String> {
    if assertion.len() > MAX_ASSERTION_BYTES {
        return Err("client_assertion is too large".into());
    }
    let mut parts = assertion.split('.');
    let (Some(h), Some(p), Some(s), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err("client_assertion is not a compact JWS".into());
    };
    let decode_json = |seg: &str| -> Result<Value, String> {
        let bytes = b64url_decode(seg).map_err(|_| "client_assertion is not base64url")?;
        serde_json::from_slice(&bytes).map_err(|_| "client_assertion is not JSON".to_string())
    };
    let header = decode_json(h)?;
    let claims = decode_json(p)?;
    if !header.is_object() || !claims.is_object() {
        return Err("client_assertion is not a JWT".into());
    }
    let signature = b64url_decode(s).map_err(|_| "client_assertion signature is not base64url")?;
    if signature.is_empty() {
        return Err("client_assertion is unsigned".into());
    }
    Ok(Jwt {
        header,
        claims,
        signing_input: format!("{h}.{p}"),
        signature,
    })
}

/// The client an assertion claims to come from (`sub`), before anything is
/// verified. Used only to know which document to fetch.
pub fn claimed_client(jwt: &Jwt) -> Option<&str> {
    jwt.claims.get("sub").and_then(Value::as_str)
}

/// What a valid assertion leaves behind: what to remember so it cannot be
/// replayed, and for how long.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Accepted {
    pub alg: String,
    pub kid: Option<String>,
    pub jti: String,
    pub exp: u64,
}

/// Check everything about an assertion except its signature.
///
/// `aud` must name styk: its issuer (RFC 7523bis) or, for clients written to
/// RFC 7523, the token endpoint URL.
pub fn check_claims(
    jwt: &Jwt,
    client_id: &str,
    issuer: &str,
    token_endpoint: &str,
    now: u64,
) -> Result<Accepted, String> {
    let h = |k: &str| jwt.header.get(k);
    let Some(alg) = h("alg").and_then(Value::as_str) else {
        return Err("client_assertion has no alg".into());
    };
    if !SIGNING_ALGS.contains(&alg) {
        return Err(format!("client_assertion alg {alg} is not allowed"));
    }
    if let Some(typ) = h("typ") {
        // Explicit typing (RFC 8725 §3.11) is preferred; plain JWT is
        // tolerated while rfc7523bis is a draft. Anything else is another
        // kind of token being replayed here.
        let t = typ.as_str().unwrap_or("").to_ascii_lowercase();
        if !(t == "client-authentication+jwt" || t == "jwt") {
            return Err(format!(
                "client_assertion typ {t} is not a client assertion"
            ));
        }
    }
    if h("crit").is_some() {
        return Err("client_assertion crit headers are not supported".into());
    }
    let kid = h("kid").and_then(Value::as_str).map(str::to_string);

    let c = |k: &str| jwt.claims.get(k);
    let s = |k: &str| c(k).and_then(Value::as_str);
    if s("iss") != Some(client_id) || s("sub") != Some(client_id) {
        return Err("client_assertion iss and sub must both be the client_id".into());
    }
    let aud_ok = match c("aud") {
        Some(Value::String(a)) => a == issuer || a == token_endpoint,
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .any(|a| a == issuer || a == token_endpoint),
        _ => false,
    };
    if !aud_ok {
        return Err("client_assertion aud must be styk's issuer".into());
    }
    let Some(exp) = c("exp").and_then(Value::as_u64) else {
        return Err("client_assertion has no exp".into());
    };
    if exp + SKEW < now {
        return Err("client_assertion has expired".into());
    }
    if exp > now + MAX_LIFETIME + SKEW {
        return Err("client_assertion lives too long (5 minutes at most)".into());
    }
    for k in ["iat", "nbf"] {
        if let Some(v) = c(k) {
            match v.as_u64() {
                Some(t) if t <= now + SKEW => {}
                _ => return Err(format!("client_assertion {k} is in the future")),
            }
        }
    }
    let jti = match s("jti") {
        Some(j) if !j.is_empty() && j.len() <= 256 => j.to_string(),
        _ => return Err("client_assertion needs a jti".into()),
    };
    Ok(Accepted {
        alg: alg.to_string(),
        kid,
        jti,
        exp,
    })
}

/// The key that should have signed an assertion with this `alg` and `kid`.
/// Without a `kid` there must be exactly one candidate.
pub fn select_key<'a>(jwks: &'a Value, alg: &str, kid: Option<&str>) -> Result<&'a Value, String> {
    let keys = jwks
        .get("keys")
        .and_then(Value::as_array)
        .ok_or("the client's jwks has no keys")?;
    let fits = |k: &&Value| {
        let g = |f: &str| k.get(f).and_then(Value::as_str);
        let shape = match alg {
            "RS256" | "PS256" => g("kty") == Some("RSA"),
            "ES256" => g("kty") == Some("EC") && g("crv") == Some("P-256"),
            "EdDSA" => g("kty") == Some("OKP") && g("crv") == Some("Ed25519"),
            _ => false,
        };
        shape
            && g("use").is_none_or(|u| u == "sig")
            && g("alg").is_none_or(|a| a == alg)
            && kid.is_none_or(|want| g("kid") == Some(want))
    };
    let mut found = keys.iter().filter(fits);
    match (found.next(), found.next(), kid) {
        (Some(k), None, _) => Ok(k),
        (Some(k), Some(_), Some(_)) => Ok(k),
        (Some(_), Some(_), None) => Err("several keys fit; the assertion needs a kid".into()),
        (None, _, _) => Err("no key in the client's jwks fits the assertion".into()),
    }
}

/// The public members of a JWK, as WebCrypto's `importKey("jwk", …)` wants
/// them. Anything else (`alg`, `use`, `key_ops`) could only conflict.
pub fn public_jwk(jwk: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for k in ["kty", "n", "e", "crv", "x", "y"] {
        if let Some(v) = jwk.get(k) {
            out.insert(k.to_string(), v.clone());
        }
    }
    Value::Object(out)
}

/// WebCrypto parameters for an allowed `alg`: (importKey algorithm, verify
/// algorithm). A JWS ES256 signature is already the raw r||s WebCrypto wants.
pub fn webcrypto(alg: &str) -> Option<(Value, Value)> {
    Some(match alg {
        "RS256" => (
            json!({"name": "RSASSA-PKCS1-v1_5", "hash": "SHA-256"}),
            json!({"name": "RSASSA-PKCS1-v1_5"}),
        ),
        "PS256" => (
            json!({"name": "RSA-PSS", "hash": "SHA-256"}),
            json!({"name": "RSA-PSS", "saltLength": 32}),
        ),
        "ES256" => (
            json!({"name": "ECDSA", "namedCurve": "P-256"}),
            json!({"name": "ECDSA", "hash": "SHA-256"}),
        ),
        "EdDSA" => (json!({"name": "Ed25519"}), json!({"name": "Ed25519"})),
        _ => return None,
    })
}

/// What a token request carries to authenticate its client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Presented {
    Nothing,
    /// A JWT bearer assertion (the assertion type was right).
    Assertion(String),
    /// Something else: a secret, a Basic header, a wrong assertion type.
    Other(&'static str),
}

/// Classify a token request's credentials from its form fields and
/// Authorization header.
pub fn presented(
    assertion_type: &str,
    assertion: &str,
    client_secret: &str,
    authorization: Option<&str>,
) -> Presented {
    if let Some(basic) = authorization.and_then(basic_credentials) {
        // `Basic base64(client_id:)` with no secret, which some public
        // clients send, authenticates nothing and is not refused.
        if !basic.is_empty() {
            return Presented::Other("HTTP Basic client authentication");
        }
    }
    if !client_secret.is_empty() {
        return Presented::Other("client_secret");
    }
    match (assertion_type, assertion) {
        ("", "") => Presented::Nothing,
        (ASSERTION_TYPE, a) if !a.is_empty() => Presented::Assertion(a.to_string()),
        _ => Presented::Other("an unsupported client_assertion"),
    }
}

/// The password part of a Basic Authorization header ("" when there is none).
fn basic_credentials(authorization: &str) -> Option<String> {
    let (scheme, rest) = authorization.trim().split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let decoded = crate::crypto::b64_standard_decode(rest.trim()).ok();
    let text = decoded.and_then(|d| String::from_utf8(d).ok());
    Some(match text.as_deref().and_then(|t| t.split_once(':')) {
        Some((_, secret)) => secret.to_string(),
        // Undecodable: treat it as a credential, so it is refused.
        None => "?".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::b64url;

    const CID: &str = "https://client.example/meta.json";
    const ISS: &str = "https://styk.example";
    const TE: &str = "https://styk.example/token";
    const NOW: u64 = 1_000_000;

    fn jwt(header: Value, claims: Value) -> Jwt {
        let h = b64url(header.to_string().as_bytes());
        let p = b64url(claims.to_string().as_bytes());
        parse(&format!("{h}.{p}.{}", b64url(b"sig"))).unwrap()
    }

    fn claims() -> Value {
        json!({"iss": CID, "sub": CID, "aud": ISS, "exp": NOW + 60, "iat": NOW, "jti": "j1"})
    }

    fn check(h: Value, c: Value) -> Result<Accepted, String> {
        check_claims(&jwt(h, c), CID, ISS, TE, NOW)
    }

    #[test]
    fn parses_only_compact_signed_jwts() {
        assert!(parse("a.b").is_err());
        assert!(parse("a.b.c.d").is_err());
        assert!(parse(&format!("{}.{}.", b64url(b"{}"), b64url(b"{}")))
            .unwrap_err()
            .contains("unsigned"));
        assert!(parse(&"x".repeat(MAX_ASSERTION_BYTES + 1))
            .unwrap_err()
            .contains("too large"));
        let j = jwt(json!({"alg": "EdDSA"}), claims());
        assert_eq!(claimed_client(&j), Some(CID));
        assert!(j.signing_input.split('.').count() == 2);
    }

    #[test]
    fn accepts_a_good_assertion() {
        let a = check(
            json!({"alg": "EdDSA", "typ": "client-authentication+jwt", "kid": "k1"}),
            claims(),
        )
        .unwrap();
        assert_eq!(
            a,
            Accepted {
                alg: "EdDSA".into(),
                kid: Some("k1".into()),
                jti: "j1".into(),
                exp: NOW + 60
            }
        );
        // The token endpoint as aud, in an array, and a plain JWT typ.
        let mut c = claims();
        c["aud"] = json!(["https://other.example", TE]);
        assert!(check(json!({"alg": "ES256", "typ": "JWT"}), c).is_ok());
    }

    #[test]
    fn refuses_unsafe_algorithms_and_types() {
        for alg in ["none", "HS256", "RS512", ""] {
            assert!(check(json!({"alg": alg}), claims()).is_err(), "{alg}");
        }
        assert!(check(json!({"alg": "RS256", "typ": "at+jwt"}), claims())
            .unwrap_err()
            .contains("typ"));
        assert!(check(json!({"alg": "RS256", "crit": ["b64"]}), claims())
            .unwrap_err()
            .contains("crit"));
    }

    #[test]
    fn refuses_bad_claims() {
        let h = json!({"alg": "RS256"});
        let with = |k: &str, v: Value| {
            let mut c = claims();
            c[k] = v;
            check(h.clone(), c).unwrap_err()
        };
        assert!(with("iss", json!("https://evil.example/m")).contains("iss and sub"));
        assert!(with("sub", json!("https://evil.example/m")).contains("iss and sub"));
        assert!(with("aud", json!("https://other.example")).contains("aud"));
        assert!(with("exp", json!(NOW - SKEW - 1)).contains("expired"));
        assert!(with("exp", json!(NOW + 3600)).contains("too long"));
        assert!(with("nbf", json!(NOW + 600)).contains("future"));
        assert!(with("iat", json!(NOW + 600)).contains("future"));
        assert!(with("jti", json!("")).contains("jti"));
        let mut c = claims();
        c.as_object_mut().unwrap().remove("exp");
        assert!(check(h, c).unwrap_err().contains("exp"));
    }

    #[test]
    fn selects_the_right_key() {
        let set = json!({"keys": [
            {"kty": "RSA", "kid": "r1", "n": "n", "e": "AQAB", "use": "sig"},
            {"kty": "RSA", "kid": "r2", "n": "n2", "e": "AQAB", "use": "enc"},
            {"kty": "EC", "crv": "P-256", "kid": "e1", "x": "x", "y": "y"},
            {"kty": "OKP", "crv": "Ed25519", "x": "x"}
        ]});
        assert_eq!(
            select_key(&set, "RS256", None).unwrap()["kid"],
            "r1",
            "the enc key is skipped"
        );
        assert_eq!(select_key(&set, "ES256", Some("e1")).unwrap()["kid"], "e1");
        assert!(select_key(&set, "ES256", Some("nope")).is_err());
        assert_eq!(select_key(&set, "EdDSA", None).unwrap()["kty"], "OKP");
        let two = json!({"keys": [{"kty": "EC", "crv": "P-256", "kid": "a"}, {"kty": "EC", "crv": "P-256", "kid": "b"}]});
        assert!(select_key(&two, "ES256", None).unwrap_err().contains("kid"));
        assert_eq!(
            public_jwk(&set["keys"][0]),
            json!({"kty": "RSA", "n": "n", "e": "AQAB"})
        );
    }

    #[test]
    fn every_allowed_alg_has_webcrypto_parameters() {
        for alg in SIGNING_ALGS {
            assert!(webcrypto(alg).is_some(), "{alg}");
        }
        assert!(webcrypto("HS256").is_none());
    }

    #[test]
    fn classifies_presented_credentials() {
        assert_eq!(presented("", "", "", None), Presented::Nothing);
        assert_eq!(
            presented(ASSERTION_TYPE, "a.b.c", "", None),
            Presented::Assertion("a.b.c".into())
        );
        assert!(matches!(
            presented("", "", "s3cret", None),
            Presented::Other(_)
        ));
        assert!(matches!(
            presented("", "", "", Some("Basic eDp5")),
            Presented::Other(_)
        ));
        assert!(matches!(
            presented("urn:other", "a.b.c", "", None),
            Presented::Other(_)
        ));
        // A bearer header is not client authentication.
        assert_eq!(presented("", "", "", Some("Bearer x")), Presented::Nothing);
    }
}
