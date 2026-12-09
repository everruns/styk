//! Upstream sign-in through the deployment's OpenID Connect issuer (wasm32 /
//! worker): id.everruns.com on styk.everruns.com, any OIDC provider on a
//! self-hosted Styk. The rules (discovery, claim checks, account keys) are
//! `styk_core::oidc`; this module is the HTTP around them.
//!
//! Decision: Styk never sees a user password. It runs the authorization code
//! flow with PKCE and a nonce as a confidential client, and reads identity
//! from the id_token in the token endpoint's direct TLS response (see
//! `styk_core::oidc` for why that stands in for a signature check). Anything
//! that widens this to a token received over a redirect must verify the
//! signature.

use crate::binding;
use styk_core::crypto::{b64_standard, s256_challenge};
use styk_core::oidc::{self, Identity, Provider};
use worker::*;

/// How long a discovery document is cached in KV.
const DISCOVERY_TTL_SECS: u64 = 3600;
const DISCOVERY_PREFIX: &str = "oidc:discovery:";

/// The issuer's endpoints, from its discovery document (cached in KV).
async fn provider(env: &Env) -> Result<Provider> {
    let issuer = binding::idp_issuer(env)?;
    if issuer.is_empty() {
        return Err(Error::RustError(
            "no sign-in provider is configured (IDP_ISSUER)".into(),
        ));
    }
    let kv = binding::kv(env)?;
    let cache_key = format!("{DISCOVERY_PREFIX}{issuer}");
    if let Some(raw) = kv.get(&cache_key).text().await? {
        if let Ok(p) = serde_json::from_str::<Provider>(&raw) {
            if p.issuer == issuer {
                return Ok(p);
            }
        }
    }
    let mut init = RequestInit::new();
    init.with_method(Method::Get)
        .with_redirect(RequestRedirect::Manual);
    let headers = Headers::new();
    headers.set("accept", "application/json")?;
    init.with_headers(headers);
    let req = Request::new_with_init(&oidc::discovery_url(&issuer), &init)?;
    let mut res = Fetch::Request(req).send().await?;
    if res.status_code() != 200 {
        return Err(Error::RustError(format!(
            "the sign-in provider's discovery document answered {}",
            res.status_code()
        )));
    }
    let doc: serde_json::Value = res.json().await?;
    let p = oidc::parse_discovery(&doc, &issuer).map_err(Error::RustError)?;
    let json = serde_json::to_string(&p).map_err(|e| Error::RustError(e.to_string()))?;
    kv.put(&cache_key, json)?
        .expiration_ttl(DISCOVERY_TTL_SECS)
        .execute()
        .await?;
    Ok(p)
}

/// Build the upstream authorization URL for a flow whose PKCE verifier is
/// `verifier`; the nonce is derived from it (`oidc::nonce_for`).
///
/// `prompt` carries OIDC Core §3.1.2.1 values through to the provider.
/// `Some("login")` forces re-authentication even when the browser already has
/// a session there: the mechanism behind "use a different account".
pub async fn authorization_url(
    env: &Env,
    state: &str,
    verifier: &str,
    redirect_uri: &str,
    prompt: Option<&str>,
) -> Result<String> {
    let p = provider(env).await?;
    let mut url =
        Url::parse(&p.authorization_endpoint).map_err(|e| Error::RustError(e.to_string()))?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("response_type", "code");
        q.append_pair("client_id", &binding::idp_client_id(env)?);
        q.append_pair("redirect_uri", redirect_uri);
        q.append_pair("scope", "openid profile email");
        q.append_pair("state", state);
        q.append_pair("nonce", &oidc::nonce_for(verifier));
        q.append_pair("code_challenge", &s256_challenge(verifier));
        q.append_pair("code_challenge_method", "S256");
        if let Some(p) = prompt {
            q.append_pair("prompt", p);
        }
    }
    Ok(url.to_string())
}

/// Exchange an upstream authorization code for the person's identity, with
/// every claim checked against this flow.
pub async fn exchange_code(
    env: &Env,
    code: &str,
    redirect_uri: &str,
    verifier: &str,
) -> Result<Identity> {
    let p = provider(env).await?;
    let client_id = binding::idp_client_id(env)?;
    let client_secret = binding::idp_client_secret(env)?;
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", verifier),
    ];
    let headers = Headers::new();
    headers.set("content-type", "application/x-www-form-urlencoded")?;
    headers.set("accept", "application/json")?;
    if p.client_secret_basic {
        // RFC 6749 §2.3.1: both parts form-urlencoded before the Basic pair.
        let enc = |v: &str| url::form_urlencoded::byte_serialize(v.as_bytes()).collect::<String>();
        let pair = format!("{}:{}", enc(&client_id), enc(&client_secret));
        headers.set(
            "authorization",
            &format!("Basic {}", b64_standard(pair.as_bytes())),
        )?;
    } else {
        form.push(("client_id", &client_id));
        form.push(("client_secret", &client_secret));
    }
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(form_urlencoded(&form).into()));
    let req = Request::new_with_init(&p.token_endpoint, &init)?;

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
    let claims = oidc::id_token_claims(id_token).map_err(Error::RustError)?;
    oidc::identity(
        &claims,
        &oidc::Expect {
            issuer: &p.issuer,
            client_id: &client_id,
            nonce: &oidc::nonce_for(verifier),
            now: (Date::now().as_millis() / 1000) as i64,
            trust_email: binding::idp_trust_email(env),
        },
    )
    .map_err(Error::RustError)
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
