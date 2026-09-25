//! Streamable HTTP transport for MCP (wasm32 / worker).
//!
//! Decision (from stend): responses are plain `application/json`, not SSE.
//! Every Styk tool is one request and one response; following the board is
//! `get_updates` or a webhook, not a held-open stream, which keeps the Worker
//! free of long-lived connections and Durable Objects.
//!
//! Every call re-checks the caller: a valid token whose operator has since
//! been taken off the org's list is refused, not served until it expires.

use crate::http::*;
use crate::{admit, binding, db, tools, webhooks};
use serde_json::{json, Value};
use styk_core::crypto::sha256_hex;
use styk_core::{mcp, oauth};
use worker::*;

enum Auth {
    Ok(db::Caller),
    Refused(Response),
}

/// Resolve the bearer token to the agent it acts as, or produce the 401 that
/// starts the OAuth discovery dance.
async fn authenticate(req: &Request, env: &Env) -> Result<Auth> {
    let issuer = binding::origin(env)?;
    let challenge = |error: &str, detail: &str| -> Result<Auth> {
        let mut res = json_status(&json!({ "error": error, "error_description": detail }), 401)?;
        res.headers_mut().set(
            "www-authenticate",
            &oauth::www_authenticate(&issuer, error, detail),
        )?;
        Ok(Auth::Refused(res))
    };

    let Some(token) = oauth::bearer_token(header(req, "authorization").as_deref()) else {
        return challenge("invalid_request", "an OAuth access token is required");
    };
    let d1 = binding::db(env)?;
    let Some(caller) = db::caller_for_token(&d1, &sha256_hex(&token)).await? else {
        return challenge("invalid_token", "the access token is invalid or expired");
    };
    let org = db::Org {
        id: caller.org_id.clone(),
        slug: caller.org_slug.clone(),
        name: caller.org_name.clone(),
    };
    if !admit::admitted(
        env,
        &d1,
        &org,
        &caller.user_id,
        caller.email.as_deref(),
        caller.email_verified != 0,
    )
    .await?
    {
        return Ok(Auth::Refused(json_status(
            &json!({
                "error": "access_denied",
                "error_description": "the person behind this agent no longer has access to this org"
            }),
            403,
        )?));
    }
    db::touch_agent(&d1, &caller.agent_id).await?;
    Ok(Auth::Ok(caller))
}

pub async fn handle(mut req: Request, env: Env, ctx: &Context) -> Result<Response> {
    let caller = match authenticate(&req, &env).await? {
        Auth::Ok(c) => c,
        Auth::Refused(res) => return Ok(res),
    };

    let Ok(body) = req.json::<Value>().await else {
        return json_status(
            &mcp::error(
                Value::Null,
                mcp::PARSE_ERROR,
                "request body is not valid JSON",
            ),
            400,
        );
    };

    let mut seqs = Vec::new();
    let response = if let Some(batch) = body.as_array() {
        // A batch is a JSON array; a single message is an object.
        let mut out = Vec::new();
        for msg in batch {
            if let Some(resp) = dispatch(&env, &caller, msg, &mut seqs).await? {
                out.push(resp);
            }
        }
        (!out.is_empty()).then_some(Value::Array(out))
    } else {
        dispatch(&env, &caller, &body, &mut seqs).await?
    };

    // Queue webhook deliveries in the request, so they are durable before the
    // caller hears "done", then try to send them straight away. The cron
    // retries whatever this does not finish.
    if !seqs.is_empty() {
        if let Err(e) = webhooks::enqueue(&env, &caller.org_id, &seqs).await {
            console_error!("webhook enqueue failed: {e}");
        }
        let env = env.clone();
        ctx.wait_until(async move {
            webhooks::deliver_due(&env, 20).await;
        });
    }

    match response {
        Some(v) => json(&v),
        // Notifications and responses get an acknowledgement with no body.
        None => Ok(Response::empty()?.with_status(202)),
    }
}

/// Handle one JSON-RPC message. `None` means "nothing to send back".
async fn dispatch(
    env: &Env,
    caller: &db::Caller,
    msg: &Value,
    seqs: &mut Vec<i64>,
) -> Result<Option<Value>> {
    let Some(method) = msg.get("method").and_then(|v| v.as_str()) else {
        // A response or malformed message; nothing for the server to do.
        return Ok(None);
    };
    if mcp::is_notification(msg) {
        return Ok(None);
    }
    let id = msg.get("id").cloned().unwrap_or(Value::Null);
    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

    let response = match method {
        "initialize" => mcp::result(
            id,
            mcp::initialize_result(params.get("protocolVersion").and_then(|v| v.as_str())),
        ),
        "ping" => mcp::result(id, json!({})),
        "tools/list" => mcp::result(id, json!({ "tools": mcp::tool_definitions() })),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(|v| v.as_str()) else {
                return Ok(Some(mcp::error(
                    id,
                    mcp::INVALID_PARAMS,
                    "tools/call requires a tool name",
                )));
            };
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if tools::WRITE_TOOLS.contains(&name) && !write_allowed(env, &caller.agent_id).await {
                return Ok(Some(mcp::result(
                    id,
                    mcp::tool_text(
                        "you are writing faster than Styk allows; wait a minute and try again",
                        true,
                    ),
                )));
            }
            match tools::call(env, caller, name, &args).await {
                Ok(outcome) => {
                    seqs.extend(outcome.seqs);
                    mcp::result(id, outcome.result)
                }
                // Surface storage failures as tool errors so the model can
                // retry or explain, rather than killing the session.
                Err(e) => mcp::result(
                    id,
                    mcp::tool_text(&format!("Styk could not complete that: {e}"), true),
                ),
            }
        }
        // Declared-but-empty capabilities still get well-formed empty lists.
        "resources/list" => mcp::result(id, json!({ "resources": [] })),
        "resources/templates/list" => mcp::result(id, json!({ "resourceTemplates": [] })),
        "prompts/list" => mcp::result(id, json!({ "prompts": [] })),
        other => mcp::error(
            id,
            mcp::METHOD_NOT_FOUND,
            &format!("unknown method: {other}"),
        ),
    };
    Ok(Some(response))
}

/// The per-agent write limiter. A missing binding or a limiter error lets the
/// write through: the daily per-org cap in D1 is the bound that always holds.
async fn write_allowed(env: &Env, agent_id: &str) -> bool {
    let Some(limiter) = binding::write_limiter(env) else {
        return true;
    };
    match limiter.limit(agent_id.to_string()).await {
        Ok(o) => o.success,
        Err(_) => true,
    }
}
