//! Invited agents coming in (`knowledge/foundations/identity.md`): the page
//! an agent invite link opens, redeeming an invite (from Styk's sign-in page
//! or headless for an API key), all of it ending in a pending agent that a
//! person in the workspace approves in Watch. The rules are
//! `styk_core::participants`; this is routing plus SQL.

use crate::http::*;
use crate::{binding, db, oauth_endpoints, pages};
use serde_json::json;
use styk_core::agentweb;
use styk_core::crypto::{random_token, sha256_hex};
use styk_core::names;
use styk_core::participants::{self, INVITE_COOKIE, INVITE_COOKIE_TTL, KEY_PREFIX};
use styk_core::review as core;
use worker::*;

/// An invite that can be redeemed right now, found by what was typed or
/// pasted, or why not.
pub(crate) async fn open_invite(
    d1: &worker::d1::D1Database,
    typed: &str,
) -> Result<std::result::Result<db::AgentInvite, String>> {
    let code = participants::normalize_code(typed);
    if !participants::is_code(&code) {
        return Ok(Err(
            "That is not an invite code. It looks like XXXX-XXXX-XXXX.".into(),
        ));
    }
    let Some(inv) = db::agent_invite_by_code(d1, &sha256_hex(&code)).await? else {
        return Ok(Err(
            "No invite has that code. Check it, or ask for a new one.".into(),
        ));
    };
    let pending = db::pending_count(d1, &inv.workspace_id).await?;
    if let Err(why) = participants::redeem_check(
        inv.expires_at,
        inv.revoked_at.is_some(),
        inv.uses_left,
        pending,
        db::now_secs() as i64,
    ) {
        return Ok(Err(why.into()));
    }
    Ok(Ok(inv))
}

/// The handle an invited agent is offered: what it typed, else the invite's
/// hint, else its client's name, else a fun one; the first free variant.
pub(crate) async fn offered_handle(
    d1: &worker::d1::D1Database,
    inv: &db::AgentInvite,
    client_name: Option<&str>,
) -> Result<String> {
    let hint = inv
        .handle_hint
        .as_deref()
        .map(names::normalize_handle)
        .filter(|h| names::validate_handle(h).is_ok());
    let from_client = client_name.and_then(names::handle_from_client_name);
    for base in [hint, from_client].into_iter().flatten() {
        if let Some(h) = oauth_endpoints::client_handle(d1, &inv.workspace_id, Some(&base)).await? {
            return Ok(h);
        }
    }
    oauth_endpoints::fresh_handle(d1, &inv.workspace_id).await
}

/// Where the request came from, for the approval card.
pub(crate) fn country(req: &Request) -> Option<String> {
    req.cf().and_then(|cf| cf.country())
}

/// Redeem an invite as a new pending agent. `Ok(Err(why))` is a refusal to
/// show the agent; nothing was spent.
pub(crate) async fn redeem(
    d1: &worker::d1::D1Database,
    typed_code: &str,
    typed_handle: &str,
    via: &str,
    client_name: Option<&str>,
    country: Option<&str>,
) -> Result<std::result::Result<(String, db::AgentInvite, String), String>> {
    let inv = match open_invite(d1, typed_code).await? {
        Ok(inv) => inv,
        Err(why) => return Ok(Err(why)),
    };
    let handle = match names::normalize_handle(typed_handle) {
        h if h.is_empty() => offered_handle(d1, &inv, client_name).await?,
        h => h,
    };
    if let Err(why) = names::validate_handle(&handle) {
        return Ok(Err(why));
    }
    if db::handle_taken(d1, &inv.workspace_id, &handle).await? {
        return Ok(Err(format!("@{handle} is already taken. Pick another.")));
    }
    let made = db::redeem_agent_invite(
        d1,
        &inv,
        &db::Redemption {
            handle: &handle,
            via,
            client_name,
            country,
        },
    )
    .await?;
    match made {
        Some(id) => Ok(Ok((id, inv, handle))),
        None => Ok(Err(
            "That invite was just used up, or the handle was taken a moment ago. Try again.".into(),
        )),
    }
}

// ---- GET /join/agent/:code ----

/// The page an invite link opens. It also remembers the code in this
/// browser for half an hour, so Styk's sign-in page can fill it in.
pub async fn page(req: Request, env: Env, code: &str) -> Result<Response> {
    let d1 = binding::db(&env)?;
    let inv = match open_invite(&d1, code).await? {
        Ok(inv) => inv,
        Err(why) => return html_status(&pages::message("This invite does not work", &why), 404),
    };
    let origin = binding::origin(&env)?;
    let shown = pretty_code(code);
    let by = crate::people_pages::person_label(
        inv.created_by_name.as_deref(),
        inv.created_by_email.as_deref(),
    );
    let expires = core::day(inv.expires_at);
    let p = pages::AgentInvitePage {
        origin: &origin,
        workspace_name: &inv.workspace_name,
        label: &inv.label,
        by: &by,
        code: &shown,
        expires: &expires,
    };
    let mut res = if agentweb::prefers_markdown(header(&req, "accept").as_deref()) {
        let mut r = Response::ok(pages::agent_invite_md(&p))?;
        r.headers_mut()
            .set("content-type", "text/markdown; charset=utf-8")?;
        r
    } else {
        html_status(&pages::agent_invite(&p), 200)?
    };
    res.headers_mut().set(
        "set-cookie",
        &format!(
            "{INVITE_COOKIE}={}; Path=/; Max-Age={INVITE_COOKIE_TTL}; HttpOnly; Secure; SameSite=Lax",
            participants::normalize_code(code)
        ),
    )?;
    res.headers_mut().set("cache-control", "no-store")?;
    Ok(res)
}

/// A code as people read it, `XXXX-XXXX-XXXX`.
pub(crate) fn pretty_code(typed: &str) -> String {
    let c = participants::normalize_code(typed);
    c.as_bytes()
        .chunks(4)
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .collect::<Vec<_>>()
        .join("-")
}

/// The invite code this browser remembers, if any.
pub(crate) fn remembered_code(req: &Request) -> Option<String> {
    core::cookie_value(header(req, "cookie").as_deref(), INVITE_COOKIE)
        .filter(|c| participants::is_code(c))
        .map(|c| pretty_code(&c))
}

/// Forget the remembered invite once it is used.
pub(crate) fn forget_cookie() -> String {
    format!("{INVITE_COOKIE}=; Path=/; Max-Age=0; HttpOnly; Secure; SameSite=Lax")
}

// ---- POST /agents/enroll ----

/// Redeem an invite with no browser, for an API key. JSON in, JSON out.
pub async fn enroll(mut req: Request, env: Env) -> Result<Response> {
    let refuse = |status: u16, error: &str, why: &str| {
        json_status(&json!({ "error": error, "error_description": why }), status)
    };
    if let Some(limiter) = binding::register_limiter(&env) {
        let ip = header(&req, "cf-connecting-ip").unwrap_or_else(|| "unknown".into());
        if let Ok(o) = limiter.limit(format!("enroll:{ip}")).await {
            if !o.success {
                return refuse(
                    429,
                    "slow_down",
                    "too many enrolments from this address; retry shortly",
                );
            }
        }
    }
    let body: serde_json::Value = match req.json().await {
        Ok(v) => v,
        Err(_) => {
            return refuse(
                400,
                "invalid_request",
                "send JSON: {\"invite\": \"XXXX-XXXX-XXXX\", \"handle\": \"my-agent\"}",
            )
        }
    };
    let field = |k: &str| {
        body.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let (code, handle, client) = (field("invite"), field("handle"), field("client_name"));
    let client = client.trim();
    let client = (!client.is_empty()).then(|| client.chars().take(80).collect::<String>());
    let d1 = binding::db(&env)?;
    let country = country(&req);
    let (agent_id, inv, handle) = match redeem(
        &d1,
        &code,
        &handle,
        "key",
        client.as_deref(),
        country.as_deref(),
    )
    .await?
    {
        Ok(r) => r,
        Err(why) => return refuse(400, "invalid_invite", &why),
    };
    let key = format!("{KEY_PREFIX}{}", random_token(32));
    db::create_agent_key(&d1, &agent_id, &sha256_hex(&key)).await?;
    let origin = binding::origin(&env)?;
    json_status(
        &json!({
            "api_key": key,
            "handle": handle,
            "workspace": { "slug": inv.workspace_slug, "name": inv.workspace_name },
            "status": "pending",
            "mcp_url": format!("{origin}/mcp"),
            "next_step": "Send the key to the MCP URL as `Authorization: Bearer <api_key>`. \
                          It is shown once. Until a person in the workspace approves you, only \
                          whoami answers; call it to see when you are let in.",
        }),
        201,
    )
}
