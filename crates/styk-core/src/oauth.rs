//! styk's OAuth 2.1 authorization server: pure policy and metadata documents.
//! Target-agnostic; unit-tested natively.
//!
//! Decision: styk is its own authorization server rather than pointing MCP
//! clients straight at id.everruns.com. MCP clients need open dynamic client
//! registration (RFC 7591) and issue tokens audience-bound to the MCP resource;
//! id.everruns.com gates registration behind an admin token and is shared with
//! the rest of Everruns Cloud. styk therefore registers ONE first-party client
//! at id and federates the human login through it, while minting its own
//! short-lived, resource-scoped tokens for MCP clients.

use crate::config::DEFAULT_SCOPE;
use url::Url;

/// Largest registration document styk will read.
///
/// `POST /register` is the one write endpoint that needs no account, so no
/// per-account quota reaches it.
/// A registration is a name and a handful of redirect URIs; four kilobytes is
/// already generous, and refusing before the body is parsed means a megabyte
/// of nonsense costs a length check rather than a JSON parse.
pub const MAX_REGISTRATION_BYTES: usize = 4 * 1024;

/// How long a registration that never went anywhere is kept.
///
/// An open registration endpoint accumulates rows: every client that ever
/// tried styk once, plus everything a scanner posted. A client that has never
/// held a code or a token in thirty days is not a client, and RFC 7591 clients
/// register freely, so the cost of being wrong is one re-registration.
pub const UNUSED_CLIENT_TTL: u64 = 30 * 24 * 60 * 60;

/// Is this registration body too large to bother parsing?
pub fn registration_too_large(len: usize) -> bool {
    len > MAX_REGISTRATION_BYTES
}

/// Redirect-URI policy: absolute, no fragment, and either `https://` to any
/// host, `http://` to loopback (native MCP clients), or a private-use scheme
/// (`com.example.app:/cb`, `cursor://anysphere.cursor-mcp/oauth/callback`) as
/// allowed by RFC 8252 for installed apps.
///
/// Decision: a private-use scheme is accepted on its shape as a URI, not on
/// whether the reverse-DNS label sits in the scheme. RFC 8252 recommends
/// putting it there, but shipping MCP clients put it in the authority instead
/// — Cursor registers `cursor://anysphere.cursor-mcp/oauth/callback` — and the
/// old "scheme must contain a dot" rule rejected those at registration, which
/// left the connector stuck in an error state with no way to finish sign-in.
/// Insisting on the dot bought nothing: a private-use scheme is delivered to
/// whichever locally installed app claimed it either way, so what protects the
/// code is PKCE plus exact redirect matching, not the spelling of the scheme.
/// The schemes that would turn a redirect into script execution or a local
/// file read are still refused by name.
pub fn is_allowed_redirect_uri(uri: &str) -> bool {
    let Ok(u) = Url::parse(uri) else { return false };
    if u.fragment().is_some() {
        return false;
    }
    match u.scheme() {
        "https" => u.host_str().is_some(),
        "http" => u.host_str().map(is_loopback_host).unwrap_or(false),
        // Reject the well-known dangerous schemes explicitly.
        "javascript" | "data" | "file" | "vbscript" | "blob" | "about" => false,
        // Any other scheme is a private-use one, as long as it actually names
        // a destination: a bare `myapp:` receives nothing.
        _ => u.host_str().is_some() || u.path().len() > 1,
    }
}

fn is_loopback_host(host: &str) -> bool {
    if host == "localhost" || host == "::1" || host == "[::1]" {
        return true;
    }
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        return ip.octets()[0] == 127;
    }
    false
}

/// Exact-match registered redirect URI check (OAuth 2.1 forbids prefix
/// matching), with RFC 8252's loopback HTTP port exception.
///
/// Decision: native clients bind an ephemeral port per login and register the
/// callback without one — Codex's metadata document lists
/// `http://127.0.0.1/callback/<id>` and then sends `http://127.0.0.1:<port>/…`.
/// RFC 8252 §7.3 requires the server to accept any port there. Only the port
/// may change; scheme, host, path and query still match byte for byte, and
/// `/token` still requires the exact URI that `/authorize` was given.
pub fn is_registered_redirect(registered: &[String], uri: &str) -> bool {
    if registered.iter().any(|r| r == uri) {
        return true;
    }
    let Some(parts) = loopback_redirect_parts(uri) else {
        return false;
    };
    registered
        .iter()
        .any(|r| loopback_redirect_parts(r) == Some(parts))
}

/// Split a loopback HTTP URI into (authority without port, rest), comparing raw
/// text so URL normalization cannot also change the host, path or query.
fn loopback_redirect_parts(uri: &str) -> Option<(&str, &str)> {
    let u = Url::parse(uri).ok()?;
    if u.scheme() != "http" || u.fragment().is_some() || !is_loopback_host(u.host_str()?) {
        return None;
    }
    let start = uri.find("://")? + 3;
    let end = uri[start..]
        .find(['/', '?', '#'])
        .map(|i| start + i)
        .unwrap_or(uri.len());
    let authority = &uri[..end];
    let without_port = match authority.rsplit_once(':') {
        Some((prefix, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => {
            prefix
        }
        _ => authority,
    };
    Some((without_port, &uri[end..]))
}

/// Validate a dynamic client registration request body.
pub fn validate_registration(
    client_name: Option<&str>,
    redirect_uris: Option<&[serde_json::Value]>,
) -> Result<(String, Vec<String>), (&'static str, String)> {
    let name = client_name.map(str::trim).unwrap_or("");
    let name = if name.is_empty() { "MCP client" } else { name };
    if name.chars().count() > 120 {
        return Err(("invalid_client_metadata", "client_name too long".into()));
    }
    let Some(uris) = redirect_uris else {
        return Err(("invalid_redirect_uri", "redirect_uris is required".into()));
    };
    if uris.is_empty() || uris.len() > 10 {
        return Err((
            "invalid_redirect_uri",
            "between 1 and 10 redirect_uris are required".into(),
        ));
    }
    let mut out = Vec::with_capacity(uris.len());
    for u in uris {
        match u.as_str() {
            Some(s) if is_allowed_redirect_uri(s) => out.push(s.to_string()),
            Some(s) => {
                return Err((
                    "invalid_redirect_uri",
                    format!("rejected redirect_uri: {s}"),
                ))
            }
            None => {
                return Err((
                    "invalid_redirect_uri",
                    "redirect_uris must be strings".into(),
                ))
            }
        }
    }
    Ok((name.to_string(), out))
}

/// Where an authorization response — and therefore the token — will be
/// delivered, described for a human reading the consent screen.
///
/// Decision: the redirect host is the only claim on the consent screen that a
/// client cannot forge. `client_name` comes from open dynamic registration, so
/// anything may call itself "Codex"; the redirect URI is checked against the
/// registration and is what actually receives the code. It therefore has to be
/// stated in terms a person can act on — "this computer" rather than a bare
/// loopback IP, which reads like a warning when it is in fact the safest case.
#[derive(Debug, PartialEq, Eq)]
pub enum RedirectTarget {
    /// Loopback (RFC 8252 native app) or a private-use scheme: whatever
    /// receives the token is already running on the user's own machine.
    ThisDevice,
    /// A remote host that will receive the token.
    Remote(String),
}

pub fn redirect_target(uri: &str) -> RedirectTarget {
    let Ok(u) = Url::parse(uri) else {
        return RedirectTarget::Remote(uri.to_string());
    };
    match u.scheme() {
        "http" | "https" => match u.host_str() {
            Some(h) if is_loopback_host(h) => RedirectTarget::ThisDevice,
            Some(h) => RedirectTarget::Remote(h.to_string()),
            None => RedirectTarget::Remote(uri.to_string()),
        },
        // A private-use scheme is handed to a locally installed app.
        _ => RedirectTarget::ThisDevice,
    }
}

/// RFC 8414 authorization server metadata.
pub fn authorization_server_metadata(issuer: &str) -> serde_json::Value {
    serde_json::json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/authorize"),
        "token_endpoint": format!("{issuer}/token"),
        "registration_endpoint": format!("{issuer}/register"),
        "revocation_endpoint": format!("{issuer}/revoke"),
        // Public clients again: the token being revoked is the credential.
        "revocation_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": [DEFAULT_SCOPE],
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        // Public clients (PKCE only), or a Client ID Metadata Document client
        // proving itself with a key its document publishes. Never a shared
        // secret: see styk_core::client_auth.
        "token_endpoint_auth_methods_supported": ["none", "private_key_jwt"],
        "token_endpoint_auth_signing_alg_values_supported": crate::client_auth::SIGNING_ALGS,
        // RFC 9207: every authorization response names its issuer, so a
        // client talking to several servers cannot be mixed up.
        "authorization_response_iss_parameter_supported": true,
        // A client may identify itself by an HTTPS URL serving its own
        // metadata, instead of registering. See styk_core::cimd.
        "client_id_metadata_document_supported": true,
        "service_documentation": format!("{issuer}/"),
    })
}

/// RFC 9728 protected resource metadata, the MCP authorization entry point.
pub fn protected_resource_metadata(issuer: &str) -> serde_json::Value {
    serde_json::json!({
        "resource": format!("{issuer}/mcp"),
        "authorization_servers": [issuer],
        "scopes_supported": [DEFAULT_SCOPE],
        "bearer_methods_supported": ["header"],
        "resource_documentation": format!("{issuer}/"),
    })
}

/// `WWW-Authenticate` value that points an MCP client at the metadata document.
pub fn www_authenticate(issuer: &str, error: &str, description: &str) -> String {
    format!(
        "Bearer realm=\"styk\", error=\"{error}\", error_description=\"{description}\", \
         resource_metadata=\"{issuer}/.well-known/oauth-protected-resource\""
    )
}

/// Pull a bearer token out of an Authorization header value.
pub fn bearer_token(header: Option<&str>) -> Option<String> {
    let h = header?.trim();
    let (scheme, rest) = h.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = rest.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

/// What presenting a refresh token that has already been rotated means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpentRefresh {
    /// Inside the grace window, replay not yet used: mint once more.
    Grace,
    /// Inside the grace window but already replayed: refuse, revoke nothing,
    /// so a third concurrent refresh cannot disconnect the winner.
    Refuse,
    /// After the window: the token leaked. Revoke the whole connection.
    Reuse,
}

/// Classify a replay of a rotated refresh token.
///
/// Decision: rotation alone turns a lost response, or two sessions of one MCP
/// host refreshing together, into `invalid_grant` and a full reconnect. The
/// replay is honoured once inside [`crate::config::REFRESH_REUSE_GRACE`]; any
/// later replay is treated as theft and revokes the connection (OAuth 2.0
/// Security BCP, RFC 9700 §4.14.2). The added exposure is one more redemption
/// of an already-used token for at most a minute; an unused stolen token was
/// always redeemable.
pub fn spent_refresh(rotated_at: u64, grace_used: bool, now: u64) -> SpentRefresh {
    if now.saturating_sub(rotated_at) > crate::config::REFRESH_REUSE_GRACE {
        SpentRefresh::Reuse
    } else if grace_used {
        SpentRefresh::Refuse
    } else {
        SpentRefresh::Grace
    }
}

/// What a `POST /revoke` call should actually delete.
///
/// RFC 7009 §2.1 says an authorization server SHOULD invalidate every token
/// issued under the same authorization grant, and MCP clients rely on that:
/// a client that hands back one token (usually the refresh token) expects to
/// be disconnected, not to keep an access token that answers for another hour.
/// So a known token revokes its whole grant.
///
/// Decision: the grant is one connection, not every connection of this client
/// for this user. A CIMD client id such as claude.ai's is shared by all of that
/// host's sessions, so a user-wide revoke from one disconnected all of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Revocation {
    /// Delete every token issued under this one connection.
    Grant { grant_id: String },
    /// Nothing to delete: the token is unknown, or the caller claims to be a
    /// different client than the one the token was issued to.
    Nothing,
}

/// Decide what a revocation request revokes.
///
/// `owner` is who the presented token belongs to (`None` when styk has never
/// heard of it), `client_id_param` the optional `client_id` form field. A
/// public client cannot authenticate, so the token itself is the credential;
/// a `client_id` that disagrees with it is a caller revoking somebody else's
/// grant, and revokes nothing.
pub fn revocation_for(
    owner: Option<crate::types::TokenOwner>,
    client_id_param: Option<&str>,
) -> Revocation {
    let Some(owner) = owner else {
        return Revocation::Nothing;
    };
    if let Some(cid) = client_id_param {
        if cid != owner.client_id {
            return Revocation::Nothing;
        }
    }
    Revocation::Grant {
        grant_id: owner.grant_id,
    }
}

/// Whether a presented registration access token authorizes managing this
/// client's registration (RFC 7592 read/delete at `/register/{client_id}`).
///
/// The token issued at registration is the credential — public clients hold no
/// secret — and it is stored only as a SHA-256 hash, so the comparison hashes
/// the presented token and checks it in constant time. Two cases deny outright:
/// a client registered before tokens were issued (`stored_hash` is `None`), and
/// an empty presented token. Both would otherwise risk matching a blank stored
/// value, which must never authorize anything.
pub fn registration_authorizes(stored_hash: Option<&str>, presented_token: &str) -> bool {
    let Some(stored) = stored_hash else {
        return false;
    };
    if stored.is_empty() || presented_token.is_empty() {
        return false;
    }
    crate::crypto::ct_eq(stored, &crate::crypto::sha256_hex(presented_token))
}

/// Cookie that ties a parked login flow to the browser that started it.
///
/// A flow id is handed to whoever calls `/authorize`, so on its own it is a
/// bearer credential: an attacker could start a flow, send the victim the
/// sign-in link, and approve consent for the victim's identity from their own
/// client. Every step after `/authorize` therefore also requires this cookie,
/// whose hash the flow stores. `__Host-` stops a sibling `*.everruns.com`
/// host from planting a value; `SameSite=Lax` still sends it on the top-level
/// redirect back from id.everruns.com.
pub const FLOW_COOKIE: &str = "__Host-styk_flow";

/// `Set-Cookie` for the flow-binding nonce.
pub fn flow_cookie(nonce: &str, max_age: u64) -> String {
    format!("{FLOW_COOKIE}={nonce}; Path=/; Max-Age={max_age}; HttpOnly; Secure; SameSite=Lax")
}

/// A browser's nonce is reused across flows it starts, so two MCP clients
/// connecting at once in one browser both keep working. Only a value Styk
/// could have issued is reused; anything else gets a fresh nonce.
pub fn reusable_flow_nonce(cookie: Option<&str>) -> Option<&str> {
    cookie.filter(|v| {
        (32..=128).contains(&v.len())
            && v.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
}

/// Whether the request's flow cookie is the one the flow was started with.
/// A flow without a stored hash (parked before binding existed) and a missing
/// or empty cookie both deny.
pub fn flow_bound_to_browser(stored_hash: Option<&str>, cookie_nonce: Option<&str>) -> bool {
    match (stored_hash, cookie_nonce) {
        (Some(stored), Some(nonce)) if !stored.is_empty() && !nonce.is_empty() => {
            crate::crypto::ct_eq(stored, &crate::crypto::sha256_hex(nonce))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flow_continues_only_in_the_browser_that_started_it() {
        let nonce = crate::crypto::random_token(24);
        let stored = crate::crypto::sha256_hex(&nonce);
        assert!(flow_bound_to_browser(Some(&stored), Some(&nonce)));
        // Another browser (the victim's, holding a different or no cookie).
        assert!(!flow_bound_to_browser(
            Some(&stored),
            Some("someone-elses-nonce")
        ));
        assert!(!flow_bound_to_browser(Some(&stored), None));
        assert!(!flow_bound_to_browser(Some(&stored), Some("")));
        // A flow parked before binding existed never continues.
        assert!(!flow_bound_to_browser(None, Some(&nonce)));
        assert!(!flow_bound_to_browser(Some(""), Some("")));
    }

    #[test]
    fn flow_cookie_is_host_only_and_reuse_is_shape_checked() {
        let c = flow_cookie("abc", 600);
        assert!(c.starts_with("__Host-styk_flow=abc;"));
        assert!(c.contains("Path=/;") && c.contains("HttpOnly") && c.contains("Secure"));
        assert!(!c.contains("Domain"));
        let issued = crate::crypto::random_token(24);
        assert_eq!(reusable_flow_nonce(Some(&issued)), Some(issued.as_str()));
        assert_eq!(reusable_flow_nonce(Some("short")), None);
        assert_eq!(reusable_flow_nonce(Some(&"a;b".repeat(20))), None);
        assert_eq!(reusable_flow_nonce(None), None);
    }

    #[test]
    fn registration_management_needs_the_right_token() {
        let token = "reg-secret-token";
        let stored = crate::crypto::sha256_hex(token);
        assert!(registration_authorizes(Some(&stored), token));
        assert!(!registration_authorizes(Some(&stored), "wrong-token"));
        // A client registered before tokens existed can never be self-managed.
        assert!(!registration_authorizes(None, token));
        // An empty presented token must not match a blank or any stored hash.
        assert!(!registration_authorizes(Some(&stored), ""));
        assert!(!registration_authorizes(Some(""), ""));
        assert!(!registration_authorizes(Some(""), token));
    }

    #[test]
    fn redirect_uri_policy() {
        assert!(is_allowed_redirect_uri(
            "https://claude.ai/api/mcp/auth_callback"
        ));
        assert!(is_allowed_redirect_uri("http://localhost:8976/callback"));
        assert!(is_allowed_redirect_uri("http://127.0.0.1/cb"));
        assert!(is_allowed_redirect_uri("com.example.app:/oauth"));
        // Cursor: the reverse-DNS label is in the authority, not the scheme.
        assert!(is_allowed_redirect_uri(
            "cursor://anysphere.cursor-mcp/oauth/callback"
        ));
        assert!(is_allowed_redirect_uri("vscode://mcp/callback"));

        assert!(!is_allowed_redirect_uri("http://evil.com/cb"));
        assert!(!is_allowed_redirect_uri("javascript:alert(1)"));
        assert!(!is_allowed_redirect_uri("data:text/html,x"));
        assert!(!is_allowed_redirect_uri("file:///etc/passwd"));
        assert!(!is_allowed_redirect_uri("//evil.com/cb"));
        assert!(!is_allowed_redirect_uri("https://ok.example/cb#frag"));
        // A private-use scheme that names no destination receives nothing.
        assert!(!is_allowed_redirect_uri("myapp:"));
        assert!(!is_allowed_redirect_uri("myapp:/"));
    }

    #[test]
    fn registered_redirects_match_exactly() {
        let reg = vec!["https://a.example/cb".to_string()];
        assert!(is_registered_redirect(&reg, "https://a.example/cb"));
        assert!(!is_registered_redirect(&reg, "https://a.example/cb2"));
        assert!(!is_registered_redirect(&reg, "https://a.example/cb/"));
        assert!(!is_registered_redirect(
            &["https://a.example:8443/cb".into()],
            "https://a.example:9443/cb"
        ));
        assert!(!is_registered_redirect(
            &["https://127.0.0.1:8443/cb".into()],
            "https://127.0.0.1:9443/cb"
        ));
    }

    #[test]
    fn codex_loopback_callback_with_ephemeral_port_is_registered() {
        // Codex's published metadata document registers port-less callbacks.
        let reg = vec![
            "http://127.0.0.1/callback/LnV9FugJNA4H".to_string(),
            "http://localhost/callback/LnV9FugJNA4H".to_string(),
        ];
        assert!(is_registered_redirect(
            &reg,
            "http://127.0.0.1:1455/callback/LnV9FugJNA4H"
        ));
        assert!(is_registered_redirect(
            &reg,
            "http://localhost:51004/callback/LnV9FugJNA4H"
        ));
        assert!(!is_registered_redirect(
            &reg,
            "http://127.0.0.1:1455/callback/other"
        ));
    }

    #[test]
    fn loopback_redirects_allow_only_the_port_to_change() {
        for host in ["127.0.0.1", "localhost", "[::1]"] {
            let uri = format!("http://{host}:8976/callback?client=native");
            let reg = vec![uri.clone()];
            for port in ["", ":80", ":51004", ":65535"] {
                let other = format!("http://{host}{port}/callback?client=native");
                assert!(is_registered_redirect(&reg, &other), "{other}");
                assert!(is_registered_redirect(&[other], &uri), "{uri}");
            }
            for other in [
                format!("https://{host}:51004/callback?client=native"),
                format!("http://{host}:51004/callback2?client=native"),
                format!("http://{host}:51004/a/../callback?client=native"),
                format!("http://{host}:51004/%63allback?client=native"),
                format!("http://{host}:51004/callback?client=other"),
                format!("http://{host}:51004/callback?client=native#fragment"),
                format!("http://user@{host}:51004/callback?client=native"),
                format!("http://{host}:65536/callback?client=native"),
                "http://evil.example:51004/callback?client=native".into(),
            ] {
                assert!(!is_registered_redirect(&reg, &other), "{other}");
            }
        }
        assert!(!is_registered_redirect(
            &["http://127.0.0.1:8976/callback".into()],
            "http://localhost:51004/callback"
        ));
    }

    #[test]
    fn registration_validation() {
        let uris = vec![serde_json::json!("https://a.example/cb")];
        let (name, out) = validate_registration(None, Some(&uris)).unwrap();
        assert_eq!(name, "MCP client");
        assert_eq!(out, vec!["https://a.example/cb"]);

        assert_eq!(
            validate_registration(Some("x"), None).unwrap_err().0,
            "invalid_redirect_uri"
        );
        assert_eq!(
            validate_registration(Some("x"), Some(&[])).unwrap_err().0,
            "invalid_redirect_uri"
        );

        let bad = vec![serde_json::json!("javascript:alert(1)")];
        assert_eq!(
            validate_registration(Some("x"), Some(&bad)).unwrap_err().0,
            "invalid_redirect_uri"
        );

        let nonstring = vec![serde_json::json!(42)];
        assert!(validate_registration(Some("x"), Some(&nonstring)).is_err());
    }

    #[test]
    fn redirect_target_distinguishes_local_from_remote() {
        // Native CLI clients (Codex, Claude Code) use a loopback redirect: the
        // token never leaves the machine, and the screen should say so.
        assert_eq!(
            redirect_target("http://127.0.0.1:1455/callback"),
            RedirectTarget::ThisDevice
        );
        assert_eq!(
            redirect_target("http://localhost:8976/cb"),
            RedirectTarget::ThisDevice
        );
        assert_eq!(
            redirect_target("http://[::1]:900/cb"),
            RedirectTarget::ThisDevice
        );
        assert_eq!(
            redirect_target("com.example.app:/oauth"),
            RedirectTarget::ThisDevice
        );

        assert_eq!(
            redirect_target("https://claude.ai/api/mcp/auth_callback"),
            RedirectTarget::Remote("claude.ai".into())
        );
    }

    #[test]
    fn redirect_target_falls_back_to_the_raw_uri() {
        // Unparseable input is shown verbatim rather than silently called local.
        assert_eq!(
            redirect_target("not a url"),
            RedirectTarget::Remote("not a url".into())
        );
    }

    #[test]
    fn metadata_documents_are_self_consistent() {
        let iss = "https://styk.everruns.com";
        let asm = authorization_server_metadata(iss);
        assert_eq!(asm["issuer"], iss);
        assert_eq!(asm["authorization_endpoint"], format!("{iss}/authorize"));
        assert_eq!(asm["code_challenge_methods_supported"][0], "S256");
        assert_eq!(asm["token_endpoint_auth_methods_supported"][0], "none");
        assert_eq!(
            asm["token_endpoint_auth_methods_supported"][1],
            "private_key_jwt"
        );
        assert_eq!(asm["authorization_response_iss_parameter_supported"], true);
        // A client may identify itself by URL instead of registering.
        assert_eq!(asm["client_id_metadata_document_supported"], true);

        let prm = protected_resource_metadata(iss);
        assert_eq!(prm["resource"], format!("{iss}/mcp"));
        assert_eq!(prm["authorization_servers"][0], iss);
    }

    #[test]
    fn www_authenticate_points_at_metadata() {
        let v = www_authenticate("https://s.example", "invalid_token", "expired");
        assert!(v.contains(
            "resource_metadata=\"https://s.example/.well-known/oauth-protected-resource\""
        ));
    }

    #[test]
    fn revoking_one_token_revokes_the_whole_grant() {
        let owner = crate::types::TokenOwner {
            user_id: "u1".into(),
            client_id: "c1".into(),
            grant_id: "g1".into(),
        };
        assert_eq!(
            revocation_for(Some(owner.clone()), None),
            Revocation::Grant {
                grant_id: "g1".into()
            }
        );
        // A client_id that agrees with the token is fine.
        assert_eq!(
            revocation_for(Some(owner.clone()), Some("c1")),
            Revocation::Grant {
                grant_id: "g1".into()
            }
        );
        // One that disagrees revokes nothing.
        assert_eq!(revocation_for(Some(owner), Some("c2")), Revocation::Nothing);
        // An unknown token is a 200 that deletes nothing (RFC 7009 §2.2).
        assert_eq!(revocation_for(None, None), Revocation::Nothing);
    }

    #[test]
    fn a_rotated_refresh_token_is_honoured_once_inside_the_grace_window() {
        use crate::config::REFRESH_REUSE_GRACE as G;
        assert_eq!(spent_refresh(1000, false, 1000), SpentRefresh::Grace);
        assert_eq!(spent_refresh(1000, false, 1000 + G), SpentRefresh::Grace);
        // A second replay in the window is refused without revoking.
        assert_eq!(spent_refresh(1000, true, 1010), SpentRefresh::Refuse);
        // After the window any replay is theft, used grace or not.
        assert_eq!(spent_refresh(1000, false, 1001 + G), SpentRefresh::Reuse);
        assert_eq!(spent_refresh(1000, true, 1001 + G), SpentRefresh::Reuse);
    }

    #[test]
    fn a_registration_body_is_bounded() {
        assert!(!registration_too_large(0));
        assert!(!registration_too_large(MAX_REGISTRATION_BYTES));
        assert!(registration_too_large(MAX_REGISTRATION_BYTES + 1));
    }

    #[test]
    fn bearer_parsing() {
        assert_eq!(bearer_token(Some("Bearer abc")).unwrap(), "abc");
        assert_eq!(bearer_token(Some("bearer  abc ")).unwrap(), "abc");
        assert_eq!(bearer_token(Some("Basic abc")), None);
        assert_eq!(bearer_token(Some("Bearer")), None);
        assert_eq!(bearer_token(Some("Bearer ")), None);
        assert_eq!(bearer_token(None), None);
    }
}
