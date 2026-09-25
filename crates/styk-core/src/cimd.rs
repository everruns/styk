//! Client ID Metadata Documents (CIMD): a client identified by an HTTPS URL
//! that serves its own OAuth metadata, instead of registering first.
//! Target-agnostic; unit-tested natively.
//!
//! Decision: styk supports CIMD alongside dynamic registration because DCR
//! makes a row per client per server. Every person connecting styk from the
//! same product creates another registration that is never cleaned up; a
//! widely-used client
//! should be able to say "here is who I am" once, at a stable URL. CIMD is that
//! — and it is the path Claude's connector dialog recommends.
//!
//! Everything here is validation. The fetch itself lives in the Worker, which
//! must not follow redirects and must bound the response to [`MAX_BYTES`].

use serde_json::Value;
use url::Url;

/// Response size bound suggested by the spec (~5 kB). A metadata document is a
/// handful of fields; anything larger is not one.
pub const MAX_BYTES: usize = 5 * 1024;

/// How long a fetched document may be reused. The spec allows honouring HTTP
/// cache headers; a fixed modest ceiling is simpler and bounds how long a
/// revoked client stays usable.
pub const CACHE_TTL_SECS: u64 = 3600;

#[derive(Debug, PartialEq, Eq)]
pub struct ClientMetadata {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
}

/// Whether a `client_id` is a Client Identifier URL rather than a registered id.
///
/// Requirements from the spec: HTTPS, a path component (not a bare origin), no
/// userinfo, no fragment, no dot-segments. A host that is an IP literal is
/// rejected outright — a client with "an established, stable, publicly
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
    if u.scheme() != "https" || u.fragment().is_some() {
        return false;
    }
    if !u.username().is_empty() || u.password().is_some() {
        return false;
    }
    let path = u.path();
    if path.is_empty() || path == "/" {
        return false;
    }
    match u.host() {
        Some(url::Host::Domain(d)) => is_public_domain(d),
        // IP literals are never acceptable; see above.
        _ => false,
    }
}

/// A host name a server may be asked to fetch: a dotted domain that is not a
/// loopback or private-network name. IP literals never reach this — callers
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
    if h == "localhost" || PRIVATE_SUFFIXES.iter().any(|s| h.ends_with(s)) {
        return false;
    }
    true
}

/// Validate a fetched metadata document against the URL it came from.
///
/// The `client_id` inside must equal that URL by simple string comparison —
/// this is what stops a document at one URL claiming to be a client at another.
pub fn validate(url: &str, body: &str) -> Result<ClientMetadata, String> {
    if body.len() > MAX_BYTES {
        return Err(format!("metadata document exceeds {MAX_BYTES} bytes"));
    }
    let doc: Value = serde_json::from_str(body).map_err(|e| format!("not valid JSON: {e}"))?;

    let declared = doc
        .get("client_id")
        .and_then(|v| v.as_str())
        .ok_or("metadata document has no client_id")?;
    if declared != url {
        return Err("client_id in the document does not match its URL".into());
    }

    // A URL-identified client cannot hold a symmetric secret: anyone can read
    // the document, so a secret in it would not be one.
    if let Some(m) = doc
        .get("token_endpoint_auth_method")
        .and_then(|v| v.as_str())
    {
        if m.starts_with("client_secret") {
            return Err(format!(
                "token_endpoint_auth_method {m} is not allowed for a URL client"
            ));
        }
    }

    let uris = doc
        .get("redirect_uris")
        .and_then(|v| v.as_array())
        .ok_or("metadata document has no redirect_uris")?;
    if uris.is_empty() || uris.len() > 20 {
        return Err("redirect_uris must hold between 1 and 20 entries".into());
    }
    let mut redirect_uris = Vec::with_capacity(uris.len());
    for u in uris {
        let s = u.as_str().ok_or("redirect_uris must be strings")?;
        if !crate::oauth::is_allowed_redirect_uri(s) {
            return Err(format!("rejected redirect_uri: {s}"));
        }
        redirect_uris.push(s.to_string());
    }

    let client_name = doc
        .get("client_name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("MCP client")
        .chars()
        .take(120)
        .collect();

    Ok(ClientMetadata {
        client_id: declared.to_string(),
        client_name,
        redirect_uris,
    })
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
        }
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
    }

    #[test]
    fn rejects_a_document_claiming_another_url() {
        let impostor = r#"{"client_id":"https://claude.ai/api/mcp/client-metadata",
                           "redirect_uris":["https://evil.example/cb"]}"#;
        // Served from somewhere else, claiming to be Claude's.
        let err = validate("https://evil.example/meta", impostor).unwrap_err();
        assert!(err.contains("does not match"), "{err}");
    }

    #[test]
    fn rejects_symmetric_client_authentication() {
        let err = validate(
            URL,
            &doc(r#","token_endpoint_auth_method":"client_secret_post""#),
        )
        .unwrap_err();
        assert!(err.contains("not allowed"), "{err}");
        assert!(validate(URL, &doc(r#","token_endpoint_auth_method":"none""#)).is_ok());
    }

    #[test]
    fn rejects_bad_redirect_uris() {
        let bad = format!(r#"{{"client_id":"{URL}","redirect_uris":["javascript:alert(1)"]}}"#);
        assert!(validate(URL, &bad)
            .unwrap_err()
            .contains("rejected redirect_uri"));

        let none = format!(r#"{{"client_id":"{URL}"}}"#);
        assert!(validate(URL, &none).unwrap_err().contains("redirect_uris"));

        let empty = format!(r#"{{"client_id":"{URL}","redirect_uris":[]}}"#);
        assert!(validate(URL, &empty)
            .unwrap_err()
            .contains("between 1 and 20"));
    }

    #[test]
    fn rejects_oversized_and_malformed_documents() {
        let huge = format!(
            r#"{{"client_id":"{URL}","pad":"{}"}}"#,
            "x".repeat(MAX_BYTES)
        );
        assert!(validate(URL, &huge).unwrap_err().contains("exceeds"));
        assert!(validate(URL, "not json")
            .unwrap_err()
            .contains("not valid JSON"));
    }

    #[test]
    fn client_name_falls_back_and_is_bounded() {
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
    }
}
