//! Typed accessors for Worker bindings (wasm32). Centralizes binding names so
//! handlers stay declarative.

use worker::d1::D1Database;
use worker::*;

/// Public origin of this deployment, e.g. `https://styk.everruns.com`.
/// Also the OAuth issuer identifier.
pub fn origin(env: &Env) -> Result<String> {
    Ok(env.var("ORIGIN")?.to_string())
}

/// Links into a workspace's Watch pages, for MCP results and events.
pub fn watch(env: &Env, workspace_slug: &str) -> Result<styk_core::links::Watch> {
    Ok(styk_core::links::Watch::new(&origin(env)?, workspace_slug))
}

/// Issuer of the deployment's sign-in provider (`styk_core::oidc`):
/// id.everruns.com on styk.everruns.com, any OIDC issuer elsewhere.
pub fn idp_issuer(env: &Env) -> Result<String> {
    Ok(styk_core::oidc::normalize_issuer(
        &env.var("IDP_ISSUER")?.to_string(),
    ))
}

/// What sign-in buttons call the provider (`IDP_NAME`, optional).
pub fn idp_name(env: &Env) -> String {
    let configured = optional_var(env, "IDP_NAME");
    styk_core::oidc::display_name(configured.as_deref(), &idp_issuer(env).unwrap_or_default())
}

/// Count the provider's addresses as verified even without `email_verified`
/// (`IDP_TRUST_EMAIL=true`): for issuers such as Cloudflare Access that only
/// hand out addresses they checked.
pub fn idp_trust_email(env: &Env) -> bool {
    optional_var(env, "IDP_TRUST_EMAIL").is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
}

/// Who may create a workspace here (`WORKSPACE_CREATORS`; unset is anyone).
pub fn workspace_creators(env: &Env) -> styk_core::oidc::Creators {
    styk_core::oidc::Creators::parse(optional_var(env, "WORKSPACE_CREATORS").as_deref())
}

fn optional_var(env: &Env, name: &str) -> Option<String> {
    env.var(name).ok().map(|v| v.to_string())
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

pub fn db(env: &Env) -> Result<D1Database> {
    env.d1("DB")
}

/// Room file bodies, content-addressed (`styk_core::files::blob_key`).
pub fn files(env: &Env) -> Result<Bucket> {
    env.bucket("FILES")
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
/// the daily per-workspace message cap in D1 is the durable bound behind it.
pub fn write_limiter(env: &Env) -> Option<RateLimiter> {
    env.get_binding::<RateLimiter>("WRITE_RL").ok()
}

/// Per-person limiter in front of creating workspaces and invites in Watch. The
/// durable bounds are the per-person workspace cap and invite expiry.
pub fn people_limiter(env: &Env) -> Option<RateLimiter> {
    env.get_binding::<RateLimiter>("PEOPLE_RL").ok()
}
