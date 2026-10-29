//! Upstream login federation to id.everruns.com (wasm32 / worker).
//!
//! Decision: Styk never sees a user password. It runs the OIDC authorization
//! code flow with PKCE against id.everruns.com as a confidential first-party
//! client, and reads identity from the returned `id_token`.
//!
//! Decision (id_token verification): the token is read from the response of a
//! direct, server-to-server TLS call to the IdP's token endpoint, which OIDC
//! Core §3.1.3.7 explicitly allows to stand in for signature verification. That
//! keeps a JWKS fetch and an RSA verify out of every login. Anything that
//! widens this to a token received over a redirect must verify the signature.

use crate::binding;
use styk_core::crypto::b64url_decode;
use worker::*;

pub struct IdpIdentity {
    pub sub: String,
    pub email: Option<String>,
    pub name: Option<String>,
    /// The IdP's own verdict on the address. Admission to a workspace and showing
    /// the address to other agents both require it: the Google login path
    /// issues a session even for an unverified address, and a session is not
    /// an authorization. See `knowledge/security/authorization.md`.
    pub email_verified: bool,
    /// This login was an agent's: id.everruns.com says `actor_type: "agent"`
    /// when the sign-in went through AgentID. Absent means a person.
    pub agent: bool,
}

/// Build the upstream authorization URL.
///
/// `prompt` carries OIDC Core §3.1.2.1 values through to the provider.
/// `Some("login")` forces re-authentication even when the browser already has
/// an ID session — the mechanism behind "use a different account". Without it
/// a signed-in browser is silently reused and the person cannot switch.
pub fn authorization_url(
    env: &Env,
    state: &str,
    code_challenge: &str,
    redirect_uri: &str,
    prompt: Option<&str>,
) -> Result<String> {
    let issuer = binding::idp_issuer(env)?;
    let mut url =
        Url::parse(&format!("{issuer}/authorize")).map_err(|e| Error::RustError(e.to_string()))?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("response_type", "code");
        q.append_pair("client_id", &binding::idp_client_id(env)?);
        q.append_pair("redirect_uri", redirect_uri);
        q.append_pair("scope", "openid profile email");
        q.append_pair("state", state);
        q.append_pair("code_challenge", code_challenge);
        q.append_pair("code_challenge_method", "S256");
        if let Some(p) = prompt {
            q.append_pair("prompt", p);
        }
    }
    Ok(url.to_string())
}

/// Exchange an upstream authorization code for the user's identity.
pub async fn exchange_code(
    env: &Env,
    code: &str,
    redirect_uri: &str,
    code_verifier: &str,
) -> Result<IdpIdentity> {
    let issuer = binding::idp_issuer(env)?;
    let body = form_urlencoded(&[
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", code_verifier),
        ("client_id", &binding::idp_client_id(env)?),
        ("client_secret", &binding::idp_client_secret(env)?),
    ]);

    let headers = Headers::new();
    headers.set("content-type", "application/x-www-form-urlencoded")?;
    headers.set("accept", "application/json")?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(body.into()));
    let req = Request::new_with_init(&format!("{issuer}/token"), &init)?;

    let mut res = Fetch::Request(req).send().await?;
    if res.status_code() != 200 {
        let detail = res.text().await.unwrap_or_default();
        return Err(Error::RustError(format!(
            "identity provider rejected the code exchange ({}): {}",
            res.status_code(),
            truncate(&detail, 200)
        )));
    }
    let payload: serde_json::Value = res.json().await?;
    let id_token = payload
        .get("id_token")
        .and_then(|v| v.as_str())
        .ok_or_else(|| Error::RustError("identity provider returned no id_token".into()))?;
    identity_from_id_token(id_token).map_err(Error::RustError)
}

/// Decode the identity claims out of an id_token payload.
fn identity_from_id_token(id_token: &str) -> std::result::Result<IdpIdentity, String> {
    let payload = id_token.split('.').nth(1).ok_or("malformed id_token")?;
    let bytes = b64url_decode(payload)?;
    let claims: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|e| format!("id_token claims: {e}"))?;
    let sub = claims
        .get("sub")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or("id_token has no sub")?;
    Ok(IdpIdentity {
        sub: sub.to_string(),
        // Normalized to the IdP's own key so the allowlist and the login agree
        // on the address.
        email: claims
            .get("email")
            .and_then(|v| v.as_str())
            .map(|e| e.trim().to_ascii_lowercase())
            .filter(|e| !e.is_empty()),
        name: claims
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        // Absent reads as unverified: fail closed.
        email_verified: claims
            .get("email_verified")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        agent: claims.get("actor_type").and_then(|v| v.as_str()) == Some("agent"),
    })
}

fn form_urlencoded(pairs: &[(&str, &str)]) -> String {
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        ser.append_pair(k, v);
    }
    ser.finish()
}

fn truncate(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}
