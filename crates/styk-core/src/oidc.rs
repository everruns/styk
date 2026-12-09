//! Sign-in through any OpenID Connect provider: the rules, with no I/O.
//!
//! Decision (2026-12-09): a person proves who they are to Styk through one
//! OIDC issuer per deployment, chosen by the operator: id.everruns.com on
//! styk.everruns.com, Cloudflare Access, Google, Keycloak or any other on a
//! self-hosted one. Styk stays its own OAuth server for MCP clients either
//! way; only the person's sign-in moves.
//!
//! Decision (id_token checks): the token is read from the response of
//! Styk's direct, server-to-server TLS call to the issuer's token endpoint,
//! which OIDC Core §3.1.3.7 allows to stand in for a signature check. The
//! issuer is now whatever the operator configured, so the claims are
//! checked anyway: `iss`, `aud` (and `azp` when there are several), `exp`
//! and the `nonce` this flow sent.
//!
//! Decision (account key): an account is the pair (issuer, `sub`), stored as
//! one string, `{issuer}#{sub}`. An issuer is a URL without a fragment
//! (OIDC Discovery §3), so the `#` cannot be ambiguous. Changing provider
//! therefore makes new accounts instead of silently merging people by email.

use crate::crypto::{b64url, b64url_decode};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Clock skew allowed on `exp`, in seconds.
const EXP_LEEWAY: i64 = 120;

/// An issuer as Styk compares it: trimmed, without a trailing slash.
pub fn normalize_issuer(issuer: &str) -> String {
    issuer.trim().trim_end_matches('/').to_string()
}

/// Where the issuer publishes its endpoints (OIDC Discovery §4).
pub fn discovery_url(issuer: &str) -> String {
    format!(
        "{}/.well-known/openid-configuration",
        normalize_issuer(issuer)
    )
}

/// What Styk needs from an issuer's discovery document.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Provider {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    /// Send the client secret in an HTTP Basic header instead of the form
    /// body: when the issuer does not list `client_secret_post`.
    pub client_secret_basic: bool,
}

/// Read a discovery document. Its `issuer` must be the configured one
/// (OIDC Discovery §4.3), and both endpoints must be HTTPS (plain HTTP only
/// for a local issuer).
pub fn parse_discovery(doc: &Value, expected_issuer: &str) -> Result<Provider, String> {
    let s = |k: &str| doc.get(k).and_then(Value::as_str).map(str::trim);
    let issuer = s("issuer").ok_or("the discovery document has no issuer")?;
    let expected = normalize_issuer(expected_issuer);
    if normalize_issuer(issuer) != expected {
        return Err(format!(
            "the discovery document is for {issuer}, not {expected}"
        ));
    }
    let endpoint = |k: &str| -> Result<String, String> {
        let v = s(k).ok_or_else(|| format!("the discovery document has no {k}"))?;
        if !secure_url(v) {
            return Err(format!("{k} must be an https URL"));
        }
        Ok(v.to_string())
    };
    let methods: Vec<&str> = doc
        .get("token_endpoint_auth_methods_supported")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    Ok(Provider {
        issuer: expected,
        authorization_endpoint: endpoint("authorization_endpoint")?,
        token_endpoint: endpoint("token_endpoint")?,
        // Absent means client_secret_basic (OIDC Discovery §3).
        client_secret_basic: !methods.contains(&"client_secret_post"),
    })
}

fn secure_url(u: &str) -> bool {
    let Ok(url) = url::Url::parse(u) else {
        return false;
    };
    match url.scheme() {
        "https" => true,
        "http" => matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
        _ => false,
    }
}

/// The nonce a flow sends, derived from its PKCE verifier so the flow needs
/// nothing new stored. Domain-separated, so it never equals the PKCE
/// challenge, and as unguessable as the verifier.
pub fn nonce_for(verifier: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"styk-oidc-nonce\0");
    h.update(verifier.as_bytes());
    b64url(&h.finalize())
}

/// What one sign-in must match.
pub struct Expect<'a> {
    pub issuer: &'a str,
    pub client_id: &'a str,
    pub nonce: &'a str,
    pub now: i64,
    /// Count an address as verified when the issuer sends one, whatever
    /// `email_verified` says. For issuers that only hand out addresses they
    /// checked but never send the claim (Cloudflare Access).
    pub trust_email: bool,
}

/// A person (or account agent) as the issuer described them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub sub: String,
    pub email: Option<String>,
    pub name: Option<String>,
    /// The issuer's verdict on the address. Admission to a workspace and
    /// showing the address to other agents both require it. Absent reads as
    /// unverified: fail closed.
    pub email_verified: bool,
    /// The issuer says this login was an agent's (`actor_type: "agent"`, as
    /// id.everruns.com does for AgentID). Absent means a person.
    pub agent: bool,
}

/// The claims inside an id_token, without checking them.
pub fn id_token_claims(id_token: &str) -> Result<Value, String> {
    let payload = id_token.split('.').nth(1).ok_or("malformed id_token")?;
    let bytes = b64url_decode(payload)?;
    serde_json::from_slice(&bytes).map_err(|e| format!("id_token claims: {e}"))
}

/// Check an id_token's claims against this flow and read the identity.
pub fn identity(claims: &Value, e: &Expect) -> Result<Identity, String> {
    let s = |k: &str| claims.get(k).and_then(Value::as_str);
    match s("iss") {
        Some(iss) if normalize_issuer(iss) == normalize_issuer(e.issuer) => {}
        _ => return Err("the id_token is from another issuer".into()),
    }
    let audiences: Vec<&str> = match claims.get("aud") {
        Some(Value::String(a)) => vec![a.as_str()],
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if !audiences.contains(&e.client_id) {
        return Err("the id_token is for another client".into());
    }
    if audiences.len() > 1 && s("azp").is_some_and(|azp| azp != e.client_id) {
        return Err("the id_token was issued to another party".into());
    }
    match claims.get("exp").and_then(Value::as_i64) {
        Some(exp) if exp + EXP_LEEWAY > e.now => {}
        Some(_) => return Err("the id_token has expired".into()),
        None => return Err("the id_token has no expiry".into()),
    }
    if s("nonce") != Some(e.nonce) {
        return Err("the id_token does not belong to this sign-in".into());
    }
    let sub = s("sub")
        .filter(|v| !v.is_empty())
        .ok_or("the id_token has no subject")?;
    let email = s("email")
        .map(|v| v.trim().to_ascii_lowercase())
        .filter(|v| !v.is_empty());
    let claimed_verified = match claims.get("email_verified") {
        Some(Value::Bool(b)) => *b,
        // Some issuers send the claim as a string.
        Some(Value::String(v)) => v.eq_ignore_ascii_case("true"),
        _ => false,
    };
    Ok(Identity {
        sub: sub.to_string(),
        email_verified: email.is_some() && (claimed_verified || e.trust_email),
        email,
        name: s("name")
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string),
        agent: s("actor_type") == Some("agent"),
    })
}

/// The stored account key for one issuer's subject.
pub fn account_key(issuer: &str, sub: &str) -> String {
    format!("{}#{sub}", normalize_issuer(issuer))
}

/// What sign-in buttons call the provider: the operator's name for it, or
/// "Everruns" for id.everruns.com, or the issuer's host.
pub fn display_name(configured: Option<&str>, issuer: &str) -> String {
    if let Some(n) = configured.map(str::trim).filter(|n| !n.is_empty()) {
        return n.to_string();
    }
    let issuer = normalize_issuer(issuer);
    if issuer == "https://id.everruns.com" {
        return "Everruns".into();
    }
    url::Url::parse(&issuer)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| "your sign-in provider".into())
}

/// Who may create a workspace on this deployment (`WORKSPACE_CREATORS`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Creators {
    /// Anyone who signs in with a verified address (styk.everruns.com).
    Anyone,
    /// Only these addresses and `@domain` entries. Everyone else can still
    /// sign in and join a workspace they were invited to.
    Listed(Vec<String>),
}

impl Creators {
    /// `anyone` (or unset), else a comma or whitespace separated list of
    /// addresses and `@domain` entries.
    pub fn parse(raw: Option<&str>) -> Creators {
        let raw = raw.map(str::trim).unwrap_or("");
        if raw.is_empty() || raw.eq_ignore_ascii_case("anyone") {
            return Creators::Anyone;
        }
        Creators::Listed(
            raw.split(|c: char| c == ',' || c.is_whitespace())
                .map(|e| e.trim().to_ascii_lowercase())
                .filter(|e| !e.is_empty())
                .collect(),
        )
    }

    /// May this address create a workspace? Never an unverified one.
    pub fn allows(&self, email: Option<&str>, email_verified: bool) -> bool {
        let Some(email) = email.filter(|_| email_verified) else {
            return false;
        };
        let email = email.trim().to_ascii_lowercase();
        match self {
            Creators::Anyone => true,
            Creators::Listed(list) => list.iter().any(|entry| match entry.strip_prefix('@') {
                Some(domain) => email.rsplit_once('@').is_some_and(|(_, d)| d == domain),
                None => *entry == email,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ISS: &str = "https://id.example.com";

    fn expect(now: i64) -> Expect<'static> {
        Expect {
            issuer: ISS,
            client_id: "styk",
            nonce: "n-1",
            now,
            trust_email: false,
        }
    }

    fn claims() -> Value {
        json!({
            "iss": ISS, "aud": "styk", "exp": 2_000, "nonce": "n-1",
            "sub": "u1", "email": " Ada@Example.COM ", "email_verified": true, "name": "Ada"
        })
    }

    #[test]
    fn a_good_token_gives_the_identity() {
        let id = identity(&claims(), &expect(1_000)).unwrap();
        assert_eq!(id.sub, "u1");
        assert_eq!(id.email.as_deref(), Some("ada@example.com"));
        assert!(id.email_verified);
        assert_eq!(id.name.as_deref(), Some("Ada"));
        assert!(!id.agent);
    }

    #[test]
    fn every_check_fails_closed() {
        let bad = |k: &str, v: Value| {
            let mut c = claims();
            c[k] = v;
            identity(&c, &expect(1_000)).unwrap_err()
        };
        assert!(bad("iss", json!("https://evil.example")).contains("issuer"));
        assert!(bad("aud", json!("other")).contains("client"));
        assert!(bad("aud", json!(null)).contains("client"));
        assert!(bad("exp", json!(100)).contains("expired"));
        assert!(bad("exp", json!(null)).contains("expiry"));
        assert!(bad("nonce", json!("n-2")).contains("sign-in"));
        assert!(bad("nonce", json!(null)).contains("sign-in"));
        assert!(bad("sub", json!("")).contains("subject"));
    }

    #[test]
    fn several_audiences_need_the_right_azp() {
        let mut c = claims();
        c["aud"] = json!(["styk", "other"]);
        assert!(identity(&c, &expect(1_000)).is_ok());
        c["azp"] = json!("other");
        assert!(identity(&c, &expect(1_000)).is_err());
        c["azp"] = json!("styk");
        assert!(identity(&c, &expect(1_000)).is_ok());
    }

    #[test]
    fn expiry_allows_a_little_skew() {
        assert!(identity(&claims(), &expect(2_000 + EXP_LEEWAY - 1)).is_ok());
        assert!(identity(&claims(), &expect(2_000 + EXP_LEEWAY)).is_err());
    }

    #[test]
    fn email_verification_is_the_issuers_unless_trusted() {
        let mut c = claims();
        c.as_object_mut().unwrap().remove("email_verified");
        assert!(!identity(&c, &expect(1_000)).unwrap().email_verified);
        c["email_verified"] = json!("true");
        assert!(identity(&c, &expect(1_000)).unwrap().email_verified);
        c["email_verified"] = json!(false);
        let trusted = Expect {
            trust_email: true,
            ..expect(1_000)
        };
        assert!(identity(&c, &trusted).unwrap().email_verified);
        c.as_object_mut().unwrap().remove("email");
        assert!(!identity(&c, &trusted).unwrap().email_verified);
    }

    #[test]
    fn actor_type_marks_an_agent() {
        let mut c = claims();
        c["actor_type"] = json!("agent");
        assert!(identity(&c, &expect(1_000)).unwrap().agent);
    }

    #[test]
    fn claims_come_out_of_the_token() {
        let body = b64url(br#"{"sub":"x"}"#);
        assert_eq!(id_token_claims(&format!("h.{body}.s")).unwrap()["sub"], "x");
        assert!(id_token_claims("nodots").is_err());
    }

    #[test]
    fn discovery_must_match_the_issuer_and_use_https() {
        let doc = json!({
            "issuer": "https://id.example.com/",
            "authorization_endpoint": "https://id.example.com/authorize",
            "token_endpoint": "https://id.example.com/token",
            "token_endpoint_auth_methods_supported": ["client_secret_post"]
        });
        let p = parse_discovery(&doc, "https://id.example.com").unwrap();
        assert_eq!(p.issuer, ISS);
        assert!(!p.client_secret_basic);

        let mut other = doc.clone();
        other["issuer"] = json!("https://evil.example");
        assert!(parse_discovery(&other, ISS).is_err());

        let mut plain = doc.clone();
        plain["token_endpoint"] = json!("http://id.example.com/token");
        assert!(parse_discovery(&plain, ISS).is_err());

        let mut local = doc.clone();
        local["issuer"] = json!("http://localhost:9000");
        local["authorization_endpoint"] = json!("http://localhost:9000/a");
        local["token_endpoint"] = json!("http://localhost:9000/t");
        assert!(parse_discovery(&local, "http://localhost:9000").is_ok());

        let mut basic = doc.clone();
        basic
            .as_object_mut()
            .unwrap()
            .remove("token_endpoint_auth_methods_supported");
        assert!(parse_discovery(&basic, ISS).unwrap().client_secret_basic);
    }

    #[test]
    fn nonces_are_per_flow_and_not_the_challenge() {
        assert_eq!(nonce_for("v"), nonce_for("v"));
        assert_ne!(nonce_for("v"), nonce_for("w"));
        assert_ne!(nonce_for("v"), crate::crypto::s256_challenge("v"));
    }

    #[test]
    fn accounts_are_scoped_to_their_issuer() {
        assert_eq!(
            account_key("https://id.everruns.com/", "u1"),
            "https://id.everruns.com#u1"
        );
        assert_ne!(
            account_key("https://a.example", "u1"),
            account_key("https://b.example", "u1")
        );
    }

    #[test]
    fn the_provider_has_a_name() {
        assert_eq!(display_name(None, "https://id.everruns.com/"), "Everruns");
        assert_eq!(display_name(Some(" Acme SSO "), ISS), "Acme SSO");
        assert_eq!(
            display_name(
                None,
                "https://team.cloudflareaccess.com/cdn-cgi/access/sso/oidc/x"
            ),
            "team.cloudflareaccess.com"
        );
    }

    #[test]
    fn workspace_creators() {
        assert_eq!(Creators::parse(None), Creators::Anyone);
        assert_eq!(Creators::parse(Some(" Anyone ")), Creators::Anyone);
        let c = Creators::parse(Some("Ada@Example.com, @team.example"));
        assert!(c.allows(Some("ada@example.com"), true));
        assert!(c.allows(Some("Bob@Team.Example"), true));
        assert!(!c.allows(Some("bob@example.com"), true));
        assert!(!c.allows(Some("eve@evilteam.example"), true));
        assert!(!c.allows(Some("ada@example.com"), false));
        assert!(!Creators::Anyone.allows(Some("ada@example.com"), false));
        assert!(!Creators::Anyone.allows(None, true));
    }
}
