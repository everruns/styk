//! Who an OAuth client is: a registered (DCR) row, or a Client ID Metadata
//! Document fetched from the client's own URL, with its keys and logo; and
//! how a client proves itself at `/token`. The rules are in
//! `styk_core::cimd` and `styk_core::client_auth`; this is the fetching,
//! caching and WebCrypto around them (`knowledge/foundations/cimd.md`).

use crate::{binding, db};
use serde_json::Value;
use styk_core::cimd::{self, ClientDisplay, ClientMetadata, Rejection};
use styk_core::client_auth::{self, Presented};
use styk_core::crypto::{sha256_hex, sha256_hex_bytes};
use styk_core::types::OAuthClient;
use worker::js_sys::{self, Reflect, Uint8Array};
use worker::wasm_bindgen::{JsCast, JsValue};
use worker::*;

/// The document as last validated, trusted for its Cache-Control lifetime.
const FRESH_PREFIX: &str = "cimd:";
/// The same, kept for a week to ride out the client's outages.
const LAST_GOOD_PREFIX: &str = "cimdlast:";
/// A proxied logo, by the SHA-256 of its bytes.
const LOGO_PREFIX: &str = "cimdlogo:";
/// A spent assertion `jti`, until the assertion expires.
const JTI_PREFIX: &str = "cimdjti:";

/// A client styk knows who it is.
pub(crate) struct Client {
    pub client: OAuthClient,
    pub display: ClientDisplay,
    /// The validated document, for a URL client.
    pub meta: Option<ClientMetadata>,
    /// Its public keys, inline or fetched from `jwks_uri`.
    pub jwks: Option<Value>,
}

impl Client {
    pub fn refresh(&self) -> bool {
        self.meta.as_ref().is_none_or(|m| m.refresh)
    }
}

pub(crate) enum Resolution {
    Known(Box<Client>),
    /// The client's host could not be reached just now, and no earlier good
    /// copy exists. Try again; nothing is revoked.
    Unavailable(String),
    /// Unknown, or its document is invalid.
    Refused(String),
}

pub(crate) async fn resolve(env: &Env, client_id: &str) -> Result<Resolution> {
    if cimd::is_client_id_url(client_id) {
        return resolve_url_client(env, client_id).await;
    }
    Ok(match db::get_client(&binding::db(env)?, client_id).await? {
        Some(c) => Resolution::Known(Box::new(Client {
            display: ClientDisplay::registered(&c.client_name, &c.redirect_uris),
            client: c,
            meta: None,
            jwks: None,
        })),
        None => Resolution::Refused(
            "unknown client_id: register at /register, or use an https Client ID Metadata \
             Document URL"
                .into(),
        ),
    })
}

fn known(meta: ClientMetadata, cached: &cimd::Cached) -> Resolution {
    let jwks = meta.jwks.clone().or_else(|| cached.jwks.clone());
    Resolution::Known(Box::new(Client {
        client: OAuthClient {
            client_id: meta.client_id.clone(),
            client_name: meta.client_name.clone(),
            redirect_uris: meta.redirect_uris.clone(),
        },
        display: ClientDisplay::from_metadata(&meta, cached.logo.clone()),
        meta: Some(meta),
        jwks,
    }))
}

async fn cached(kv: &kv::KvStore, key: &str, url: &str) -> Option<(ClientMetadata, cimd::Cached)> {
    let c: cimd::Cached = kv.get(key).json().await.ok().flatten()?;
    let meta = cimd::validate(url, &c.body).ok()?;
    Some((meta, c))
}

/// Fresh copy, else fetch; a transient failure falls back to the last good
/// copy, a terminal one drops both and (on a client_id mismatch) the
/// client's refresh tokens.
async fn resolve_url_client(env: &Env, url: &str) -> Result<Resolution> {
    let kv = binding::kv(env)?;
    let h = sha256_hex(url);
    let fresh_key = format!("{FRESH_PREFIX}{h}");
    let last_key = format!("{LAST_GOOD_PREFIX}{h}");
    if let Some((meta, c)) = cached(&kv, &fresh_key, url).await {
        return Ok(known(meta, &c));
    }
    match fetch_document(&kv, url).await? {
        Fetched::Good(good) => {
            let (meta, c, ttl) = *good;
            let raw = serde_json::to_string(&c).map_err(|e| Error::RustError(e.to_string()))?;
            kv.put(&fresh_key, raw.clone())?
                .expiration_ttl(ttl)
                .execute()
                .await?;
            kv.put(&last_key, raw)?
                .expiration_ttl(cimd::LAST_GOOD_SECS)
                .execute()
                .await?;
            Ok(known(meta, &c))
        }
        Fetched::Transient(why) => Ok(match cached(&kv, &last_key, url).await {
            Some((meta, c)) => known(meta, &c),
            None => Resolution::Unavailable(why),
        }),
        Fetched::Terminal(rejection) => {
            let _ = kv.delete(&fresh_key).await;
            let _ = kv.delete(&last_key).await;
            if rejection == Rejection::Mismatch {
                db::revoke_client_refresh_tokens(&binding::db(env)?, url).await?;
            }
            Ok(Resolution::Refused(rejection.to_string()))
        }
    }
}

enum Fetched {
    Good(Box<(ClientMetadata, cimd::Cached, u64)>),
    Transient(String),
    Terminal(Rejection),
}

enum Got {
    Body {
        bytes: Vec<u8>,
        cache_control: Option<String>,
    },
    Status(u16),
    TooLarge,
    Network(String),
}

/// One GET for a client: no redirects, no cookies, and at most `cap` bytes.
async fn get_bounded(url: &str, accept: &str, cap: usize) -> Result<Got> {
    let mut init = RequestInit::new();
    init.with_method(Method::Get)
        .with_redirect(RequestRedirect::Manual);
    let headers = Headers::new();
    headers.set("accept", accept)?;
    init.with_headers(headers);
    let req = Request::new_with_init(url, &init)?;
    let mut res = match Fetch::Request(req).send().await {
        Ok(r) => r,
        Err(e) => return Ok(Got::Network(e.to_string())),
    };
    if res.status_code() != 200 {
        return Ok(Got::Status(res.status_code()));
    }
    let declared = res
        .headers()
        .get("content-length")?
        .and_then(|l| l.parse::<usize>().ok());
    if declared.is_some_and(|l| l > cap) {
        return Ok(Got::TooLarge);
    }
    let cache_control = res.headers().get("cache-control")?;
    match res.bytes().await {
        Ok(bytes) if bytes.len() > cap => Ok(Got::TooLarge),
        Ok(bytes) => Ok(Got::Body {
            bytes,
            cache_control,
        }),
        Err(e) => Ok(Got::Network(e.to_string())),
    }
}

async fn fetch_document(kv: &kv::KvStore, url: &str) -> Result<Fetched> {
    let terminal = |why: String| Ok(Fetched::Terminal(Rejection::Invalid(why)));
    let (bytes, cache_control) = match get_bounded(url, "application/json", cimd::MAX_BYTES).await?
    {
        Got::Body {
            bytes,
            cache_control,
        } => (bytes, cache_control),
        Got::Status(s) if cimd::is_transient_status(s) => {
            return Ok(Fetched::Transient(format!(
                "the metadata document answered {s}; try again shortly"
            )))
        }
        Got::Status(s) => {
            return terminal(format!("the metadata document must answer 200; got {s}"))
        }
        Got::TooLarge => {
            return terminal(format!(
                "metadata document exceeds {} bytes",
                cimd::MAX_BYTES
            ))
        }
        Got::Network(e) => {
            return Ok(Fetched::Transient(format!(
                "could not fetch the metadata document: {e}"
            )))
        }
    };
    let Ok(body) = String::from_utf8(bytes) else {
        return terminal("the metadata document is not UTF-8".into());
    };
    let meta = match cimd::validate(url, &body) {
        Ok(m) => m,
        Err(r) => return Ok(Fetched::Terminal(r)),
    };

    // Keys by reference are part of the document: fetched now, under the
    // same rules, and cached with it.
    let mut jwks = None;
    if let Some(uri) = &meta.jwks_uri {
        match get_bounded(uri, "application/json", cimd::JWKS_MAX_BYTES).await? {
            Got::Body { bytes, .. } => {
                let set: Value = match serde_json::from_slice(&bytes) {
                    Ok(v) => v,
                    Err(_) => return terminal("jwks_uri did not answer JSON".into()),
                };
                if let Err(why) = cimd::check_jwks(&set) {
                    return terminal(format!("jwks_uri: {why}"));
                }
                jwks = Some(set);
            }
            Got::Status(s) if cimd::is_transient_status(s) => {
                return Ok(Fetched::Transient(format!("jwks_uri answered {s}")))
            }
            Got::Network(e) => return Ok(Fetched::Transient(format!("jwks_uri: {e}"))),
            Got::Status(s) => return terminal(format!("jwks_uri must answer 200; got {s}")),
            Got::TooLarge => return terminal("jwks_uri answered too much".into()),
        }
    }

    // A logo is a nicety: one that fails is simply not shown.
    let logo = match &meta.logo_uri {
        Some(uri) => fetch_logo(kv, uri).await.unwrap_or(None),
        None => None,
    };

    let ttl = cimd::cache_ttl(cache_control.as_deref());
    Ok(Fetched::Good(Box::new((
        meta,
        cimd::Cached { body, jwks, logo },
        ttl,
    ))))
}

/// Fetch a logo, keep it only if it is a raster image, and store it under the
/// hash of its bytes. The browser is only ever given styk's copy, so the
/// client cannot track who looks at it or swap it after this check.
async fn fetch_logo(kv: &kv::KvStore, uri: &str) -> Result<Option<String>> {
    let Got::Body { bytes, .. } = get_bounded(uri, "image/*", cimd::LOGO_MAX_BYTES).await? else {
        return Ok(None);
    };
    let Some(content_type) = cimd::sniff_image(&bytes) else {
        return Ok(None);
    };
    let id = sha256_hex_bytes(&bytes);
    kv.put_bytes(&format!("{LOGO_PREFIX}{id}"), &bytes)?
        .metadata(content_type)?
        .expiration_ttl(cimd::LAST_GOOD_SECS)
        .execute()
        .await?;
    Ok(Some(id))
}

/// `GET /oauth/client-logo/:id`: a logo styk fetched and checked, served as
/// an inert image.
pub async fn logo(env: Env, id: &str) -> Result<Response> {
    if !cimd::is_logo_id(id) {
        return Response::error("Not found", 404);
    }
    let kv = binding::kv(&env)?;
    let (bytes, content_type) = kv
        .get(&format!("{LOGO_PREFIX}{id}"))
        .bytes_with_metadata::<String>()
        .await?;
    let (Some(bytes), Some(content_type)) = (bytes, content_type) else {
        return Response::error("Not found", 404);
    };
    // Re-checked on the way out: only what sniffs as the stored type leaves.
    if cimd::sniff_image(&bytes) != Some(content_type.as_str()) {
        return Response::error("Not found", 404);
    }
    let mut res = Response::from_bytes(bytes)?;
    let h = res.headers_mut();
    h.set("content-type", &content_type)?;
    h.set("x-content-type-options", "nosniff")?;
    h.set("content-security-policy", "default-src 'none'; sandbox")?;
    h.set("cross-origin-resource-policy", "same-origin")?;
    // The id is the hash of the bytes, so the content never changes.
    h.set("cache-control", "public, max-age=86400, immutable")?;
    Ok(res)
}

/// How a token request's client was authenticated.
pub(crate) enum Authenticated {
    Yes(Box<Client>),
    /// 503: the client's document could not be fetched just now.
    Unavailable(String),
    /// 401 `invalid_client`.
    No(String),
}

/// Authenticate the client of a token request. A public client must present
/// nothing; a `private_key_jwt` client must present a valid, unspent
/// assertion signed by a key its document publishes.
pub(crate) async fn authenticate(
    env: &Env,
    client_id: &str,
    presented: &Presented,
) -> Result<Authenticated> {
    let client = match resolve(env, client_id).await? {
        Resolution::Known(c) => c,
        Resolution::Unavailable(why) => return Ok(Authenticated::Unavailable(why)),
        Resolution::Refused(why) => return Ok(Authenticated::No(why)),
    };
    let method = client
        .meta
        .as_ref()
        .map(|m| m.auth_method)
        .unwrap_or(cimd::AuthMethod::None);
    match (method, presented) {
        (cimd::AuthMethod::None, Presented::Nothing) => Ok(Authenticated::Yes(client)),
        (cimd::AuthMethod::None, _) => Ok(Authenticated::No(
            "this client is public (token_endpoint_auth_method none) and must not send credentials"
                .into(),
        )),
        (cimd::AuthMethod::PrivateKeyJwt, Presented::Assertion(a)) => {
            match verify_assertion(env, &client, a).await? {
                Ok(()) => Ok(Authenticated::Yes(client)),
                Err(why) => Ok(Authenticated::No(why)),
            }
        }
        (cimd::AuthMethod::PrivateKeyJwt, Presented::Other(what)) => Ok(Authenticated::No(
            format!("this client authenticates with private_key_jwt, not {what}"),
        )),
        (cimd::AuthMethod::PrivateKeyJwt, Presented::Nothing) => Ok(Authenticated::No(
            "this client's document requires private_key_jwt: send client_assertion".into(),
        )),
    }
}

async fn verify_assertion(
    env: &Env,
    client: &Client,
    assertion: &str,
) -> Result<std::result::Result<(), String>> {
    let jwt = match client_auth::parse(assertion) {
        Ok(j) => j,
        Err(e) => return Ok(Err(e)),
    };
    let issuer = binding::origin(env)?;
    let now = db::now_secs();
    let accepted = match client_auth::check_claims(
        &jwt,
        &client.client.client_id,
        &issuer,
        &format!("{issuer}/token"),
        now,
    ) {
        Ok(a) => a,
        Err(e) => return Ok(Err(e)),
    };
    let Some(jwks) = &client.jwks else {
        return Ok(Err("the client's document publishes no keys".into()));
    };
    let key = match client_auth::select_key(jwks, &accepted.alg, accepted.kid.as_deref()) {
        Ok(k) => k,
        Err(e) => return Ok(Err(e)),
    };
    let Some((import_alg, verify_alg)) = client_auth::webcrypto(&accepted.alg) else {
        return Ok(Err("unsupported alg".into()));
    };
    match webcrypto_verify(
        &client_auth::public_jwk(key),
        &import_alg,
        &verify_alg,
        &jwt.signature,
        jwt.signing_input.as_bytes(),
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => return Ok(Err("client_assertion signature does not verify".into())),
        Err(e) => return Ok(Err(format!("client_assertion key is unusable: {e}"))),
    }

    // Single use: the jti is remembered until the assertion expires.
    let kv = binding::kv(env)?;
    let key = format!(
        "{JTI_PREFIX}{}",
        sha256_hex(&format!("{}\n{}", client.client.client_id, accepted.jti))
    );
    if kv.get(&key).text().await?.is_some() {
        return Ok(Err("client_assertion was already used (jti replay)".into()));
    }
    let ttl = (accepted.exp + client_auth::SKEW)
        .saturating_sub(now)
        .max(60);
    kv.put(&key, "1")?.expiration_ttl(ttl).execute().await?;
    Ok(Ok(()))
}

fn js_err(e: JsValue) -> String {
    e.as_string()
        .or_else(|| {
            Reflect::get(&e, &"message".into())
                .ok()
                .and_then(|m| m.as_string())
        })
        .unwrap_or_else(|| "WebCrypto error".into())
}

fn to_js(v: &Value) -> std::result::Result<JsValue, String> {
    js_sys::JSON::parse(&v.to_string()).map_err(js_err)
}

/// `crypto.subtle.importKey("jwk", …)` then `crypto.subtle.verify(…)`.
async fn webcrypto_verify(
    jwk: &Value,
    import_alg: &Value,
    verify_alg: &Value,
    signature: &[u8],
    data: &[u8],
) -> std::result::Result<bool, String> {
    let global = js_sys::global();
    let crypto = Reflect::get(&global, &"crypto".into()).map_err(js_err)?;
    let subtle = Reflect::get(&crypto, &"subtle".into()).map_err(js_err)?;
    let call = |name: &str, args: &js_sys::Array| -> std::result::Result<js_sys::Promise, String> {
        let f: js_sys::Function = Reflect::get(&subtle, &name.into())
            .map_err(js_err)?
            .dyn_into()
            .map_err(|_| format!("crypto.subtle.{name} is missing"))?;
        f.apply(&subtle, args)
            .map_err(js_err)?
            .dyn_into()
            .map_err(|_| format!("crypto.subtle.{name} returned no promise"))
    };
    let usages = js_sys::Array::of1(&"verify".into());
    let import_args = js_sys::Array::of5(
        &"jwk".into(),
        &to_js(jwk)?,
        &to_js(import_alg)?,
        &JsValue::FALSE,
        &usages,
    );
    let key = js_sys::futures::JsFuture::from(call("importKey", &import_args)?)
        .await
        .map_err(js_err)?;
    let verify_args = js_sys::Array::of4(
        &to_js(verify_alg)?,
        &key,
        &Uint8Array::from(signature),
        &Uint8Array::from(data),
    );
    let ok = js_sys::futures::JsFuture::from(call("verify", &verify_args)?)
        .await
        .map_err(js_err)?;
    Ok(ok.as_bool() == Some(true))
}
