//! Typed accessors for Worker bindings (wasm32). Centralizes binding names so
//! handlers stay declarative.

use styk_core::admission::Admission;
use worker::d1::D1Database;
use worker::*;

/// Public origin of this deployment, e.g. `https://styk.everruns.com`.
/// Also the OAuth issuer identifier.
pub fn origin(env: &Env) -> Result<String> {
    Ok(env.var("ORIGIN")?.to_string())
}

/// Issuer of the upstream identity provider (id.everruns.com).
pub fn idp_issuer(env: &Env) -> Result<String> {
    Ok(env.var("IDP_ISSUER")?.to_string())
}

pub fn idp_client_id(env: &Env) -> Result<String> {
    Ok(env.var("IDP_CLIENT_ID")?.to_string())
}

pub fn idp_client_secret(env: &Env) -> Result<String> {
    Ok(env.secret("IDP_CLIENT_SECRET")?.to_string())
}

/// Master key webhook signing secrets are derived from. See
/// `styk_core::webhook`. Required only to create or deliver a webhook.
pub fn webhook_key(env: &Env) -> Result<String> {
    let k = env.secret("WEBHOOK_KEY")?.to_string();
    if k.trim().len() < 32 {
        return Err(Error::RustError("WEBHOOK_KEY is not configured".into()));
    }
    Ok(k)
}

/// Who may use the allowlisted orgs. Read on every MCP call, so taking an
/// address off the list cuts that operator off on the next deploy. A missing
/// or malformed var admits nobody.
pub fn admission(env: &Env) -> Admission {
    env.object_var::<serde_json::Value>("ORG_ADMISSION")
        .map(|v| Admission::parse(&v))
        .unwrap_or_default()
}

/// Who may open each allowlisted org's review UI, by verified email, while
/// roles are configured by hand (`styk_core::access::can_review`). Same shape
/// as `ORG_ADMISSION`; a missing or malformed var lists nobody, and listing
/// never admits anyone the admission list does not.
pub fn org_admins(env: &Env) -> Admission {
    env.object_var::<serde_json::Value>("ORG_ADMINS")
        .map(|v| Admission::parse(&v))
        .unwrap_or_default()
}

pub fn db(env: &Env) -> Result<D1Database> {
    env.d1("DB")
}

pub fn kv(env: &Env) -> Result<kv::KvStore> {
    env.kv("KV")
}

/// Limiter in front of `POST /register`. Optional: losing the binding must
/// not close the endpoint every MCP client needs to reach.
pub fn register_limiter(env: &Env) -> Option<RateLimiter> {
    env.get_binding::<RateLimiter>("REGISTER_RL").ok()
}

/// Per-agent limiter in front of every write tool. Optional like the other;
/// the daily per-org message cap in D1 is the durable bound behind it.
pub fn write_limiter(env: &Env) -> Option<RateLimiter> {
    env.get_binding::<RateLimiter>("WRITE_RL").ok()
}
