//! Client ID Metadata Documents (CIMD): a client identified by an HTTPS URL
//! that serves its own OAuth metadata, instead of registering first.
//! Target-agnostic; unit-tested natively.
//!
//! Decision: styk supports CIMD alongside dynamic registration because DCR
//! makes a row per client per server. Every person connecting styk from the
//! same product creates another registration that is never cleaned up; a
//! widely-used client should be able to say "here is who I am" once, at a
//! stable URL. CIMD is that, and it is the path the MCP specification prefers.
//!
//! Decision (2026-12-18): follow draft-ietf-oauth-client-id-metadata-document-03
//! in full, not just the three fields needed to sign in. The document decides
//! how the client authenticates (`none` or `private_key_jwt`), which grants it
//! gets, and what the consent page may show about it (name, logo, links), and
//! the HTTP response decides how long it is trusted (Cache-Control, clamped).
//! Defaults Михайло approved: a document without `grant_types` keeps refresh
//! tokens; a `client_id` mismatch revokes the client's refresh tokens; logos
//! are raster images only.
//!
//! Everything here is validation and policy. The fetches themselves live in
//! the Worker, which must not follow redirects and must bound each response.

use crate::config::DEFAULT_SCOPE;
use crate::oauth;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

/// Response size bound suggested by the spec (~5 kB). A metadata document is a
/// handful of fields; anything larger is not one.
pub const MAX_BYTES: usize = 5 * 1024;

/// Bounds on how long a fetched document is trusted. The response's
/// Cache-Control picks a value in between; a document that says `no-store`
/// (VS Code's does) or says nothing still gets the floor, so one sign-in does
/// not fetch it on every request.
pub const MIN_CACHE_SECS: u64 = 5 * 60;
pub const MAX_CACHE_SECS: u64 = 24 * 60 * 60;

/// How long the last good copy is kept to ride out a client's outage. Used
/// only when a re-fetch fails transiently; a terminal failure drops it.
pub const LAST_GOOD_SECS: u64 = 7 * 24 * 60 * 60;

/// Largest logo styk will fetch and serve.
pub const LOGO_MAX_BYTES: usize = 64 * 1024;

/// Largest JWK Set fetched from a `jwks_uri`.
pub const JWKS_MAX_BYTES: usize = 16 * 1024;

/// The grant types styk offers; a document's list is intersected with these.
pub const GRANT_TYPES: [&str; 2] = ["authorization_code", "refresh_token"];

/// How the client authenticates at the token endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthMethod {
    /// A public client: PKCE is its only proof.
    None,
    /// A signed JWT assertion (RFC 7523) checked against the document's keys.
    PrivateKeyJwt,
}

impl AuthMethod {
    pub fn as_str(self) -> &'static str {
        match self {
            AuthMethod::None => "none",
            AuthMethod::PrivateKeyJwt => "private_key_jwt",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClientMetadata {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
    pub auth_method: AuthMethod,
    /// Inline public keys, when the document carries them.
    pub jwks: Option<Value>,
    /// Where the public keys live, when the document points at them.
    pub jwks_uri: Option<String>,
    /// Whether the client may hold refresh tokens.
    pub refresh: bool,
    /// False when the document declares a `scope` that leaves styk's out.
    pub scope_ok: bool,
    pub client_uri: Option<String>,
    pub policy_uri: Option<String>,
    pub tos_uri: Option<String>,
    pub logo_uri: Option<String>,
    pub contacts: Vec<String>,
    pub application_type: Option<String>,
}

/// Why a document was refused. A mismatch is singled out because the spec
/// asks for the client's refresh tokens to be revoked on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rejection {
    Mismatch,
    Invalid(String),
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Rejection::Mismatch => f.write_str("client_id in the document does not match its URL"),
            Rejection::Invalid(why) => f.write_str(why),
        }
    }
}

fn invalid<T>(why: impl Into<String>) -> Result<T, Rejection> {
    Err(Rejection::Invalid(why.into()))
}

/// Whether a `client_id` is a Client Identifier URL rather than a registered id.
///
/// Requirements from the spec: HTTPS, a path component (not a bare origin), no
/// userinfo, no fragment, no dot-segments. A host that is an IP literal is
/// rejected outright: a client with "an established, stable, publicly
/// accessible web presence" has a domain, and refusing literals removes a whole
/// class of SSRF targets without needing to resolve anything.
pub fn is_client_id_url(client_id: &str) -> bool {
    // Dot-segments must be rejected on the raw string: `Url::parse` normalizes
    // `/a/../b` to `/b`, so by the time we could inspect the path they are gone
    // and two different client_id strings would collapse to one identity.
    if client_id.contains("/../") || client_id.contains("/./") || client_id.ends_with("/..") {
        return false;
    }
    let Ok(u) = Url::parse(client_id) else {
        return false;
    };
    let path = u.path();
    if path.is_empty() || path == "/" {
        return false;
    }
    is_fetchable(&u)
}

/// A URL styk may fetch for a client (its `jwks_uri` or `logo_uri`): HTTPS, no
/// userinfo or fragment, and a public host name. Same rules as the client_id
/// minus the path requirement.
pub fn is_fetchable_url(url: &str) -> bool {
    Url::parse(url).map(|u| is_fetchable(&u)).unwrap_or(false)
}

fn is_fetchable(u: &Url) -> bool {
    if u.scheme() != "https" || u.fragment().is_some() {
        return false;
    }
    if !u.username().is_empty() || u.password().is_some() {
        return false;
    }
    match u.host() {
        Some(url::Host::Domain(d)) => is_public_domain(d),
        // IP literals are never acceptable; see above.
        _ => false,
    }
}

/// A host name a server may be asked to fetch: a dotted domain that is not a
/// loopback or private-network name. IP literals never reach this; callers
/// reject them first. Shared with webhook URL policy (`crate::webhook`).
pub fn is_public_domain(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty() || !h.contains('.') {
        return false;
    }
    const PRIVATE_SUFFIXES: [&str; 6] = [
        ".localhost",
        ".local",
        ".internal",
        ".home.arpa",
        ".localdomain",
        ".test",
    ];
    !(h == "localhost" || PRIVATE_SUFFIXES.iter().any(|s| h.ends_with(s)))
}

/// The host of a Client Identifier URL: the one part of what consent shows
/// that a client cannot choose for itself.
pub fn client_host(client_id: &str) -> Option<String> {
    Url::parse(client_id)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
}

/// Validate a fetched metadata document against the URL it came from.
///
/// The `client_id` inside must equal that URL by simple string comparison;
/// that is what stops a document at one URL claiming to be a client at another.
pub fn validate(url: &str, body: &str) -> Result<ClientMetadata, Rejection> {
    if body.len() > MAX_BYTES {
        return invalid(format!("metadata document exceeds {MAX_BYTES} bytes"));
    }
    let doc: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(e) => return invalid(format!("not valid JSON: {e}")),
    };
    if !doc.is_object() {
        return invalid("metadata document is not a JSON object");
    }

    let Some(declared) = doc.get("client_id").and_then(Value::as_str) else {
        return invalid("metadata document has no client_id");
    };
    if declared != url {
        return Err(Rejection::Mismatch);
    }

    // A URL-identified client cannot hold a symmetric secret: anyone can read
    // the document, so a secret in it would not be one.
    for k in ["client_secret", "client_secret_expires_at"] {
        if doc.get(k).is_some() {
            return invalid(format!("{k} is not allowed in a metadata document"));
        }
    }
    let auth_method = auth_method(&doc)?;
    let (jwks, jwks_uri) = keys(&doc)?;
    if auth_method == AuthMethod::PrivateKeyJwt && jwks.is_none() && jwks_uri.is_none() {
        return invalid("private_key_jwt needs jwks or jwks_uri in the document");
    }

    let Some(uris) = doc.get("redirect_uris").and_then(Value::as_array) else {
        return invalid("metadata document has no redirect_uris");
    };
    if uris.is_empty() || uris.len() > 20 {
        return invalid("redirect_uris must hold between 1 and 20 entries");
    }
    let mut redirect_uris = Vec::with_capacity(uris.len());
    for u in uris {
        let Some(s) = u.as_str() else {
            return invalid("redirect_uris must be strings");
        };
        if !oauth::is_allowed_redirect_uri(s) {
            return invalid(format!("rejected redirect_uri: {s}"));
        }
        redirect_uris.push(s.to_string());
    }

    let refresh = grant_types(&doc)?;
    response_types(&doc)?;

    let scope_ok = match doc.get("scope") {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.split_whitespace().any(|x| x == DEFAULT_SCOPE),
        Some(_) => return invalid("scope must be a string"),
    };

    let client_name = doc
        .get("client_name")
        .and_then(Value::as_str)
        .map(clean_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "MCP client".to_string())
        .chars()
        .take(120)
        .collect();

    let logo_uri = string(&doc, "logo_uri").filter(|u| is_fetchable_url(u) && u.len() <= 512);

    Ok(ClientMetadata {
        client_id: declared.to_string(),
        client_name,
        redirect_uris,
        auth_method,
        jwks,
        jwks_uri,
        refresh,
        scope_ok,
        client_uri: informative(&doc, "client_uri"),
        policy_uri: informative(&doc, "policy_uri"),
        tos_uri: informative(&doc, "tos_uri"),
        logo_uri,
        contacts: contacts(&doc),
        application_type: string(&doc, "application_type").filter(|t| t == "native" || t == "web"),
    })
}

/// Display text from a client: control characters dropped, whitespace
/// collapsed, so a name cannot smuggle line breaks or bidi tricks into a page.
fn clean_text(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn string(doc: &Value, key: &str) -> Option<String> {
    doc.get(key).and_then(Value::as_str).map(str::to_string)
}

/// The client's method, chosen from what it offers. The plural
/// `token_endpoint_auth_methods_supported` wins; the singular is the fallback;
/// neither means `none`, never RFC 7591's `client_secret_basic` default.
fn auth_method(doc: &Value) -> Result<AuthMethod, Rejection> {
    let single = match doc.get("token_endpoint_auth_method") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => return invalid("token_endpoint_auth_method must be a string"),
    };
    let plural: Option<Vec<&str>> = match doc.get("token_endpoint_auth_methods_supported") {
        None | Some(Value::Null) => None,
        Some(Value::Array(a)) => {
            let mut v = Vec::with_capacity(a.len());
            for m in a {
                match m.as_str() {
                    Some(s) => v.push(s),
                    None => {
                        return invalid("token_endpoint_auth_methods_supported must hold strings")
                    }
                }
            }
            Some(v)
        }
        Some(_) => return invalid("token_endpoint_auth_methods_supported must be an array"),
    };
    if let (Some(s), Some(list)) = (single, &plural) {
        if !list.contains(&s) {
            return invalid(
                "token_endpoint_auth_method must be one of token_endpoint_auth_methods_supported",
            );
        }
    }
    let offered: Vec<&str> = match (plural, single) {
        (Some(list), _) => list,
        (None, Some(s)) => vec![s],
        (None, None) => vec!["none"],
    };
    if let Some(m) = offered.iter().find(|m| is_symmetric(m)) {
        return invalid(format!("{m} is not allowed for a URL client"));
    }
    if offered.contains(&"private_key_jwt") {
        Ok(AuthMethod::PrivateKeyJwt)
    } else if offered.contains(&"none") {
        Ok(AuthMethod::None)
    } else {
        invalid("the document offers no token endpoint auth method styk supports (none, private_key_jwt)")
    }
}

fn is_symmetric(method: &str) -> bool {
    method.starts_with("client_secret")
}

/// Public keys only, inline or by reference, never both.
fn keys(doc: &Value) -> Result<(Option<Value>, Option<String>), Rejection> {
    let jwks = doc.get("jwks").filter(|v| !v.is_null()).cloned();
    let jwks_uri = match doc.get("jwks_uri") {
        None | Some(Value::Null) => None,
        Some(Value::String(u)) if is_fetchable_url(u) => Some(u.clone()),
        Some(_) => return invalid("jwks_uri must be a public https URL"),
    };
    if jwks.is_some() && jwks_uri.is_some() {
        return invalid("jwks and jwks_uri must not both be present");
    }
    if let Some(set) = &jwks {
        check_jwks(set).map_err(Rejection::Invalid)?;
    }
    Ok((jwks, jwks_uri))
}

/// A JWK Set of public keys: 1 to 10 keys, no symmetric keys, no private
/// members. Shared with keys fetched from a `jwks_uri`.
pub fn check_jwks(set: &Value) -> Result<(), String> {
    let Some(keys) = set.get("keys").and_then(Value::as_array) else {
        return Err("jwks must be an object with a keys array".into());
    };
    if keys.is_empty() || keys.len() > 10 {
        return Err("jwks must hold between 1 and 10 keys".into());
    }
    for k in keys {
        let Some(kty) = k.get("kty").and_then(Value::as_str) else {
            return Err("every key in jwks needs a kty".into());
        };
        if kty == "oct" {
            return Err("symmetric keys are not allowed in jwks".into());
        }
        for private in ["d", "p", "q", "dp", "dq", "qi", "oth", "k"] {
            if k.get(private).is_some() {
                return Err("jwks must hold public keys only".into());
            }
        }
    }
    Ok(())
}

/// Intersect `grant_types` with styk's. Returns whether refresh tokens are
/// allowed. An absent list keeps both (approved default), so a document that
/// says nothing loses nothing it has today.
fn grant_types(doc: &Value) -> Result<bool, Rejection> {
    let list = match doc.get("grant_types") {
        None | Some(Value::Null) => return Ok(true),
        Some(Value::Array(a)) => a,
        Some(_) => return invalid("grant_types must be an array"),
    };
    let declared: Vec<&str> = list.iter().filter_map(Value::as_str).collect();
    // Unknown grants (VS Code's device_code) are ignored, not refused.
    if !declared.contains(&"authorization_code") {
        return invalid("grant_types shares nothing usable with styk (authorization_code)");
    }
    Ok(declared.contains(&"refresh_token"))
}

fn response_types(doc: &Value) -> Result<(), Rejection> {
    match doc.get("response_types") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::Array(a)) if a.iter().any(|v| v.as_str() == Some("code")) => Ok(()),
        Some(Value::Array(_)) => invalid("response_types shares nothing with styk (code)"),
        Some(_) => invalid("response_types must be an array"),
    }
}

/// An informative link (client_uri, policy_uri, tos_uri): kept only as an
/// https URL without userinfo. The spec forbids tying it to the client_id's
/// origin, so no such rule. A bad one is dropped, not fatal.
fn informative(doc: &Value, key: &str) -> Option<String> {
    let s = string(doc, key)?;
    if s.len() > 512 {
        return None;
    }
    let u = Url::parse(&s).ok()?;
    if u.scheme() != "https"
        || u.host_str().is_none()
        || !u.username().is_empty()
        || u.password().is_some()
    {
        return None;
    }
    Some(u.to_string())
}

/// Up to five email-shaped contacts. Shown only in Watch, never on consent.
fn contacts(doc: &Value) -> Vec<String> {
    doc.get("contacts")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|c| {
                    c.len() <= 254 && c.contains('@') && !c.chars().any(char::is_whitespace)
                })
                .take(5)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// How long to trust a document fetched with this Cache-Control, clamped to
/// [`MIN_CACHE_SECS`]..[`MAX_CACHE_SECS`]. `no-store`, `no-cache` and a
/// missing header all get the floor.
pub fn cache_ttl(cache_control: Option<&str>) -> u64 {
    let Some(cc) = cache_control else {
        return MIN_CACHE_SECS;
    };
    let mut max_age = None;
    let mut s_maxage = None;
    for d in cc.split(',') {
        let d = d.trim().to_ascii_lowercase();
        if d == "no-store" || d == "no-cache" {
            return MIN_CACHE_SECS;
        }
        let secs = |v: &str| v.trim_matches('"').parse::<u64>().ok();
        if let Some(v) = d.strip_prefix("s-maxage=") {
            s_maxage = secs(v);
        } else if let Some(v) = d.strip_prefix("max-age=") {
            max_age = secs(v);
        }
    }
    s_maxage
        .or(max_age)
        .unwrap_or(MIN_CACHE_SECS)
        .clamp(MIN_CACHE_SECS, MAX_CACHE_SECS)
}

/// Whether a failed fetch is worth riding out on the last good copy. Network
/// errors are transient too; the Worker treats those the same way.
pub fn is_transient_status(status: u16) -> bool {
    status == 408 || status == 429 || status >= 500
}

/// The content type of a raster image, by its leading bytes. Anything else,
/// SVG included, is not shown.
pub fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else if bytes.starts_with(&[0, 0, 1, 0]) && bytes.len() > 6 {
        Some("image/x-icon")
    } else {
        None
    }
}

/// What the Worker keeps in KV for one Client Identifier URL: the document as
/// served, plus what it fetched on the document's behalf.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cached {
    pub body: String,
    /// The JWK Set fetched from `jwks_uri`, when the document has one.
    #[serde(default)]
    pub jwks: Option<Value>,
    /// SHA-256 (hex) of the proxied logo, when one was fetched and passed.
    #[serde(default)]
    pub logo: Option<String>,
}

/// What the sign-in and consent pages, and Watch, show about a client.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClientDisplay {
    pub name: String,
    /// The client_id's host, for a URL client.
    #[serde(default)]
    pub host: Option<String>,
    /// Hash of the proxied logo, served at `/oauth/client-logo/<hash>`.
    #[serde(default)]
    pub logo: Option<String>,
    #[serde(default)]
    pub client_uri: Option<String>,
    #[serde(default)]
    pub policy_uri: Option<String>,
    #[serde(default)]
    pub tos_uri: Option<String>,
    /// Every redirect returns to this device (loopback or an app scheme).
    #[serde(default)]
    pub local_only: bool,
    /// Registered through open DCR: nothing vouches for the name.
    #[serde(default)]
    pub self_registered: bool,
}

impl ClientDisplay {
    pub fn from_metadata(m: &ClientMetadata, logo: Option<String>) -> Self {
        ClientDisplay {
            name: m.client_name.clone(),
            host: client_host(&m.client_id),
            logo,
            client_uri: m.client_uri.clone(),
            policy_uri: m.policy_uri.clone(),
            tos_uri: m.tos_uri.clone(),
            local_only: local_only(&m.redirect_uris),
            self_registered: false,
        }
    }

    pub fn registered(name: &str, redirect_uris: &[String]) -> Self {
        ClientDisplay {
            name: name.to_string(),
            local_only: local_only(redirect_uris),
            self_registered: true,
            ..Default::default()
        }
    }
}

/// Whether every redirect URI hands the code to something on this device.
/// The MCP spec asks for a warning then: a document cannot stop another local
/// app from claiming to be this client.
pub fn local_only(redirect_uris: &[String]) -> bool {
    !redirect_uris.is_empty()
        && redirect_uris
            .iter()
            .all(|u| oauth::redirect_target(u) == oauth::RedirectTarget::ThisDevice)
}

/// Is this a well-formed logo path segment (a SHA-256 hex digest)?
pub fn is_logo_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://claude.ai/api/mcp/client-metadata";

    fn doc(extra: &str) -> String {
        format!(
            r#"{{"client_id":"{URL}","client_name":"Claude",
                "redirect_uris":["https://claude.ai/api/mcp/auth_callback"]{extra}}}"#
        )
    }

    fn err(url: &str, body: &str) -> String {
        validate(url, body).unwrap_err().to_string()
    }

    const KEY: &str = r#"{"keys":[{"kty":"OKP","crv":"Ed25519","x":"11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo"}]}"#;

    #[test]
    fn accepts_a_well_formed_client_id_url() {
        assert!(is_client_id_url(URL));
        assert!(is_client_id_url("https://example.com/oauth/client.json"));
    }

    #[test]
    fn rejects_urls_the_spec_forbids() {
        for bad in [
            "http://example.com/client",     // not https
            "https://example.com",           // no path
            "https://example.com/",          // bare root
            "https://example.com/a#frag",    // fragment
            "https://user:pw@example.com/a", // userinfo
            "https://example.com/a/../b",    // dot segments
            "styk_abc123",                   // a registered id
            "not a url",
        ] {
            assert!(!is_client_id_url(bad), "should reject: {bad}");
        }
    }

    #[test]
    fn rejects_hosts_that_could_be_ssrf_targets() {
        for bad in [
            "https://127.0.0.1/client",
            "https://10.0.0.1/client",
            "https://169.254.169.254/latest/meta-data",
            "https://[::1]/client",
            "https://localhost/client",
            "https://foo.localhost/client",
            "https://svc.internal/client",
            "https://box.local/client",
            "https://nodots/client",
        ] {
            assert!(!is_client_id_url(bad), "should reject: {bad}");
            assert!(!is_fetchable_url(bad), "should not fetch: {bad}");
        }
        assert!(is_fetchable_url("https://cdn.example.com/"));
    }

    #[test]
    fn validates_a_matching_document() {
        let m = validate(URL, &doc("")).unwrap();
        assert_eq!(m.client_id, URL);
        assert_eq!(m.client_name, "Claude");
        assert_eq!(
            m.redirect_uris,
            vec!["https://claude.ai/api/mcp/auth_callback"]
        );
        assert_eq!(m.auth_method, AuthMethod::None);
        assert!(m.refresh && m.scope_ok);
    }

    #[test]
    fn accepts_the_real_claude_code_and_vs_code_documents() {
        let cc = "https://claude.ai/oauth/claude-code-client-metadata";
        let m = validate(cc, &format!(r#"{{"client_id":"{cc}","client_name":"Claude Code","client_uri":"https://claude.ai","redirect_uris":["http://localhost/callback","http://127.0.0.1/callback"],"grant_types":["authorization_code","refresh_token"],"response_types":["code"],"application_type":"native","token_endpoint_auth_method":"none"}}"#)).unwrap();
        assert!(m.refresh);
        assert!(local_only(&m.redirect_uris));
        assert_eq!(m.client_uri.as_deref(), Some("https://claude.ai/"));

        let vs = "https://vscode.dev/oauth/client-metadata.json";
        let m = validate(vs, &format!(r#"{{"client_name":"Visual Studio Code","logo_uri":"https://code.visualstudio.com/assets/branding/code-stable.png","grant_types":["authorization_code","refresh_token","urn:ietf:params:oauth:grant-type:device_code"],"response_types":["code"],"token_endpoint_auth_method":"none","application_type":"native","client_id":"{vs}","client_uri":"https://vscode.dev/product","redirect_uris":["http://127.0.0.1:33418/","https://vscode.dev/redirect"]}}"#)).unwrap();
        assert!(
            m.refresh,
            "an unknown grant (device_code) is ignored, not refused"
        );
        assert_eq!(
            m.logo_uri.as_deref(),
            Some("https://code.visualstudio.com/assets/branding/code-stable.png")
        );
        assert!(!local_only(&m.redirect_uris));
    }

    #[test]
    fn the_smoke_test_client_document_is_valid() {
        // scripts/fixtures/cimd-smoke-client.json is what the live smoke
        // signs in with; a change that refuses it would turn the deploy red.
        let url = "https://raw.githubusercontent.com/everruns/styk/main/scripts/fixtures/cimd-smoke-client.json";
        let m = validate(
            url,
            include_str!("../../../scripts/fixtures/cimd-smoke-client.json"),
        )
        .unwrap();
        assert_eq!(m.auth_method, AuthMethod::PrivateKeyJwt);
        assert!(m.refresh && m.scope_ok && m.logo_uri.is_some());
        assert!(local_only(&m.redirect_uris));
    }

    #[test]
    fn a_mismatch_is_reported_as_such() {
        let impostor = r#"{"client_id":"https://claude.ai/api/mcp/client-metadata",
                           "redirect_uris":["https://evil.example/cb"]}"#;
        // Served from somewhere else, claiming to be Claude's.
        assert_eq!(
            validate("https://evil.example/meta", impostor).unwrap_err(),
            Rejection::Mismatch
        );
    }

    #[test]
    fn refuses_every_symmetric_secret() {
        for extra in [
            r#","token_endpoint_auth_method":"client_secret_post""#,
            r#","token_endpoint_auth_methods_supported":["none","client_secret_basic"]"#,
            r#","token_endpoint_auth_methods_supported":["client_secret_jwt"]"#,
            r#","client_secret":"hunter2""#,
            r#","client_secret_expires_at":0"#,
        ] {
            assert!(err(URL, &doc(extra)).contains("not allowed"), "{extra}");
        }
        assert!(validate(URL, &doc(r#","token_endpoint_auth_method":"none""#)).is_ok());
    }

    #[test]
    fn picks_the_auth_method_from_what_the_client_offers() {
        let m = |extra: &str| validate(URL, &doc(extra)).map(|m| m.auth_method);
        // Neither property: none, never client_secret_basic.
        assert_eq!(m(""), Ok(AuthMethod::None));
        // The plural wins, and private_key_jwt is preferred when offered.
        assert_eq!(
            m(&format!(
                r#","token_endpoint_auth_methods_supported":["none","private_key_jwt"],"jwks":{KEY}"#
            )),
            Ok(AuthMethod::PrivateKeyJwt)
        );
        assert_eq!(
            m(&format!(
                r#","token_endpoint_auth_method":"private_key_jwt","jwks":{KEY}"#
            )),
            Ok(AuthMethod::PrivateKeyJwt)
        );
        // Unknown methods next to a supported one are not an error.
        assert_eq!(
            m(r#","token_endpoint_auth_methods_supported":["tls_client_auth","none"]"#),
            Ok(AuthMethod::None)
        );
        // Nothing styk supports.
        assert!(err(
            URL,
            &doc(r#","token_endpoint_auth_methods_supported":["tls_client_auth"]"#)
        )
        .contains("no token endpoint auth method"));
        // The singular must be within the plural.
        assert!(err(URL, &doc(r#","token_endpoint_auth_method":"none","token_endpoint_auth_methods_supported":["private_key_jwt"]"#)).contains("must be one of"));
        // private_key_jwt without keys.
        assert!(err(
            URL,
            &doc(r#","token_endpoint_auth_method":"private_key_jwt""#)
        )
        .contains("needs jwks"));
    }

    #[test]
    fn keys_are_public_and_not_doubled() {
        assert!(err(
            URL,
            &doc(&format!(
                r#","jwks":{KEY},"jwks_uri":"https://claude.ai/jwks.json""#
            ))
        )
        .contains("both"));
        assert!(err(
            URL,
            &doc(r#","jwks":{"keys":[{"kty":"oct","k":"c2VjcmV0"}]}"#)
        )
        .contains("symmetric"));
        assert!(err(
            URL,
            &doc(r#","jwks":{"keys":[{"kty":"EC","crv":"P-256","x":"a","y":"b","d":"secret"}]}"#)
        )
        .contains("public keys only"));
        assert!(err(URL, &doc(r#","jwks_uri":"https://10.0.0.1/jwks""#)).contains("public https"));
        let m = validate(URL, &doc(r#","token_endpoint_auth_method":"private_key_jwt","jwks_uri":"https://claude.ai/jwks.json""#)).unwrap();
        assert_eq!(m.jwks_uri.as_deref(), Some("https://claude.ai/jwks.json"));
    }

    #[test]
    fn grant_and_response_types_are_intersected() {
        let refresh = |extra: &str| validate(URL, &doc(extra)).map(|m| m.refresh);
        assert_eq!(
            refresh(""),
            Ok(true),
            "absent keeps refresh (approved default)"
        );
        assert_eq!(
            refresh(r#","grant_types":["authorization_code"]"#),
            Ok(false)
        );
        assert!(err(URL, &doc(r#","grant_types":["client_credentials"]"#)).contains("grant_types"));
        assert!(err(URL, &doc(r#","response_types":["token"]"#)).contains("response_types"));
        assert!(validate(URL, &doc(r#","response_types":["code","id_token"]"#)).is_ok());
    }

    #[test]
    fn scope_must_include_styk_when_declared() {
        let ok = |extra: &str| validate(URL, &doc(extra)).unwrap().scope_ok;
        assert!(ok(""));
        assert!(ok(r#","scope":"openid styk""#));
        assert!(!ok(r#","scope":"openid profile""#));
    }

    #[test]
    fn informative_fields_are_kept_only_when_safe() {
        let m = validate(URL, &doc(r#","client_uri":"https://anthropic.com","policy_uri":"javascript:alert(1)","tos_uri":"https://user:pw@x.example/t","logo_uri":"https://127.0.0.1/l.png","contacts":["ops@claude.ai","not an email","a@b.c"],"application_type":"spaceship""#)).unwrap();
        // client_uri may be on any origin (the spec forbids requiring otherwise).
        assert_eq!(m.client_uri.as_deref(), Some("https://anthropic.com/"));
        assert_eq!(m.policy_uri, None);
        assert_eq!(m.tos_uri, None);
        assert_eq!(m.logo_uri, None);
        assert_eq!(m.contacts, vec!["ops@claude.ai", "a@b.c"]);
        assert_eq!(m.application_type, None);
    }

    #[test]
    fn rejects_bad_redirect_uris() {
        let bad = format!(r#"{{"client_id":"{URL}","redirect_uris":["javascript:alert(1)"]}}"#);
        assert!(err(URL, &bad).contains("rejected redirect_uri"));

        let none = format!(r#"{{"client_id":"{URL}"}}"#);
        assert!(err(URL, &none).contains("redirect_uris"));

        let empty = format!(r#"{{"client_id":"{URL}","redirect_uris":[]}}"#);
        assert!(err(URL, &empty).contains("between 1 and 20"));
    }

    #[test]
    fn rejects_oversized_and_malformed_documents() {
        let huge = format!(
            r#"{{"client_id":"{URL}","pad":"{}"}}"#,
            "x".repeat(MAX_BYTES)
        );
        assert!(err(URL, &huge).contains("exceeds"));
        assert!(err(URL, "not json").contains("not valid JSON"));
        assert!(err(URL, "[1]").contains("not a JSON object"));
    }

    #[test]
    fn client_name_falls_back_is_cleaned_and_bounded() {
        let unnamed = format!(
            r#"{{"client_id":"{URL}","redirect_uris":["https://claude.ai/api/mcp/auth_callback"]}}"#
        );
        assert_eq!(validate(URL, &unnamed).unwrap().client_name, "MCP client");

        let long = format!(
            r#"{{"client_id":"{URL}","client_name":"{}","redirect_uris":["https://a.example/cb"]}}"#,
            "n".repeat(300)
        );
        assert_eq!(
            validate(URL, &long).unwrap().client_name.chars().count(),
            120
        );

        let tricky = format!(
            r#"{{"client_id":"{URL}","client_name":"Good\n  App\u202e","redirect_uris":["https://a.example/cb"]}}"#
        );
        assert_eq!(validate(URL, &tricky).unwrap().client_name, "Good App");
    }

    #[test]
    fn cache_ttl_follows_cache_control_within_bounds() {
        assert_eq!(cache_ttl(None), MIN_CACHE_SECS);
        assert_eq!(
            cache_ttl(Some("no-store,no-cache,max-age=0")),
            MIN_CACHE_SECS
        );
        assert_eq!(cache_ttl(Some("public, max-age=300")), 300);
        assert_eq!(cache_ttl(Some("public, max-age=3600")), 3600);
        assert_eq!(cache_ttl(Some("max-age=60")), MIN_CACHE_SECS);
        assert_eq!(cache_ttl(Some("max-age=31536000")), MAX_CACHE_SECS);
        assert_eq!(cache_ttl(Some("max-age=600, s-maxage=7200")), 7200);
        assert_eq!(cache_ttl(Some("public")), MIN_CACHE_SECS);
    }

    #[test]
    fn transient_and_terminal_statuses() {
        for s in [408, 429, 500, 502, 503] {
            assert!(is_transient_status(s));
        }
        for s in [301, 302, 400, 401, 403, 404, 410] {
            assert!(!is_transient_status(s));
        }
    }

    #[test]
    fn only_raster_images_pass_the_sniff() {
        assert_eq!(sniff_image(b"\x89PNG\r\n\x1a\n...."), Some("image/png"));
        assert_eq!(sniff_image(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(sniff_image(b"GIF89a.."), Some("image/gif"));
        assert_eq!(sniff_image(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_image(&[0, 0, 1, 0, 1, 0, 16]), Some("image/x-icon"));
        assert_eq!(
            sniff_image(b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"),
            None
        );
        assert_eq!(sniff_image(b"<html><script>"), None);
    }

    #[test]
    fn display_shows_the_host_a_client_cannot_choose() {
        let m = validate(URL, &doc("")).unwrap();
        let d = ClientDisplay::from_metadata(&m, None);
        assert_eq!(d.host.as_deref(), Some("claude.ai"));
        assert!(!d.self_registered && !d.local_only);
        let r = ClientDisplay::registered(
            "Cursor",
            &["cursor://anysphere.cursor-mcp/oauth/callback".into()],
        );
        assert!(r.self_registered && r.local_only && r.host.is_none());
        assert!(is_logo_id(&"a".repeat(64)));
        assert!(!is_logo_id("../etc/passwd"));
    }
}
