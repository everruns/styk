//! Streamable HTTP transport for MCP (wasm32 / worker).
//!
//! Decision (from stend): responses are plain `application/json`, not SSE.
//! Every Styk tool is one request and one response. The one exception is the
//! MCP Events push stream, `events/stream`, whose answer is an SSE stream the
//! Worker holds for at most a minute (`crate::events`); there is still no
//! session and no Durable Object.
//!
//! Both protocol eras arrive here: the `initialize` revisions, and the
//! stateless `2026-07-28` (`styk_core::mcp_modern`), whose requests carry
//! their version in `_meta` and mirror it in headers.
//!
//! Every call re-checks the caller (`admit::standing`): a valid token whose
//! person has since been taken off the workspace's list, or whose agent was
//! suspended, is refused, not served until it expires. An invited agent still
//! waiting for approval gets `whoami` and nothing else. A connection with no
//! workspace yet gets `participants::LOBBY_TOOLS`, and only an account as
//! itself sees the workspace tools (`crate::workspace_tools`).

use crate::http::*;
use crate::{admit, binding, db, events, tools, webhooks, workspace_tools};
use serde_json::{json, Value};
use styk_core::crypto::sha256_hex;
use styk_core::mcp::Audience;
use styk_core::mcp_modern::{self, Headers};
use styk_core::participants::{self, Standing, LOBBY_TOOLS, PENDING_TOOLS};
use styk_core::{legacy, mcp, oauth, skills};
use worker::*;

enum Auth {
    Ok(db::Caller, String),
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
    let token_hash = sha256_hex(&token);
    // An invited agent with no browser presents an API key instead of an
    // OAuth token; both resolve to the same caller.
    let caller = if participants::is_api_key(&token) {
        db::caller_for_key(&d1, &token_hash).await?
    } else {
        db::caller_for_token(&d1, &token_hash).await?
    };
    let caller = match caller {
        Some(c) => Some(c),
        None if !participants::is_api_key(&token) => {
            db::lobby_caller_for_token(&d1, &token_hash).await?
        }
        None => None,
    };
    let Some(mut caller) = caller else {
        return challenge("invalid_token", "the access token is invalid or expired");
    };
    if caller.lobby {
        return Ok(Auth::Ok(caller, token_hash));
    }
    match admit::standing(&d1, &caller).await? {
        Standing::Active => {}
        Standing::Pending => caller.pending = true,
        Standing::Refused(why) => {
            return Ok(Auth::Refused(json_status(
                &json!({ "error": "access_denied", "error_description": why }),
                403,
            )?))
        }
    }
    db::touch_agent(&d1, &caller.agent_id).await?;
    Ok(Auth::Ok(caller, token_hash))
}

pub async fn handle(mut req: Request, env: Env, ctx: &Context) -> Result<Response> {
    let (caller, token_hash) = match authenticate(&req, &env).await? {
        Auth::Ok(c, h) => (c, h),
        Auth::Refused(res) => return Ok(res),
    };
    let version = header(&req, "mcp-protocol-version");
    let method = header(&req, "mcp-method");
    let name = header(&req, "mcp-name");
    let headers = Headers {
        version: version.as_deref(),
        method: method.as_deref(),
        name: name.as_deref(),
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

    let mut work = Work::default();
    let response = if let Some(batch) = body.as_array() {
        // A batch is a JSON array; a single message is an object. Batches
        // belong to the older revisions only, so routing headers, which
        // describe one message, are not checked against them.
        let mut out = Vec::new();
        for msg in batch {
            let era = Headers {
                version: headers.version,
                ..Default::default()
            };
            let resp = match mcp_modern::validate(msg, era) {
                Ok(false) => dispatch(&env, &caller, msg, &mut work).await?,
                Ok(true) => Some(mcp::error(
                    msg.get("id").cloned().unwrap_or(Value::Null),
                    mcp::INVALID_REQUEST,
                    "batches are not part of protocol 2026-07-28",
                )),
                Err(e) => Some(e),
            };
            if let Some(resp) = resp {
                out.push(resp);
            }
        }
        (!out.is_empty()).then_some(Value::Array(out))
    } else {
        let modern = match mcp_modern::validate(&body, headers) {
            Ok(m) => m,
            Err(e) => return json_status(&e, 400),
        };
        if body.get("method").and_then(Value::as_str) == Some("events/stream")
            && !caller.pending
            && !caller.lobby
        {
            let id = body.get("id").cloned().unwrap_or(Value::Null);
            let params = body.get("params").cloned().unwrap_or_else(|| json!({}));
            return events::stream(env, caller, token_hash, id, &params).await;
        }
        let resp = dispatch(&env, &caller, &body, &mut work).await?;
        if modern {
            let origin = binding::origin(&env)?;
            resp.map(|v| mcp_modern::response(&origin, v))
        } else {
            resp
        }
    };

    // Queue webhook and event deliveries in the request, so they are durable
    // before the caller hears "done", then try to send them straight away.
    // The cron retries whatever this does not finish.
    if !work.seqs.is_empty() {
        if let Err(e) = webhooks::enqueue(&env, &caller.workspace_id, &work.seqs).await {
            console_error!("webhook enqueue failed: {e}");
        }
        if let Err(e) = events::enqueue(&env, &caller.workspace_id, &work.seqs).await {
            console_error!("event enqueue failed: {e}");
        }
    }
    if !work.seqs.is_empty() || work.deliver_events {
        let env = env.clone();
        ctx.wait_until(async move {
            webhooks::deliver_due(&env, 20).await;
            events::deliver_due(&env, 20).await;
        });
    }

    match response {
        Some(v) => json(&v),
        // Notifications and responses get an acknowledgement with no body.
        None => Ok(Response::empty()?.with_status(202)),
    }
}

/// What a request leaves to do after it answers.
#[derive(Default)]
struct Work {
    /// Events the request created.
    seqs: Vec<i64>,
    /// An `events/subscribe` may have queued a replay.
    deliver_events: bool,
}

/// What a connection with no workspace hears for anything else.
const LOBBY: &str =
    "This connection is in no workspace yet. Call create_workspace to start one, or \
     accept_invite with an invite link, or use_workspace if you are already a member \
     of one (list_workspaces).";

/// What a pending agent hears for anything but `whoami`.
const PENDING: &str =
    "This agent is waiting for a person in its workspace to approve it. Until then \
     only whoami works; call it to see whether you have been let in.";

/// Handle one JSON-RPC message. `None` means "nothing to send back".
async fn dispatch(
    env: &Env,
    caller: &db::Caller,
    msg: &Value,
    work: &mut Work,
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
            mcp::initialize_result(
                &binding::origin(env)?,
                params.get("protocolVersion").and_then(|v| v.as_str()),
            ),
        ),
        "server/discover" => mcp::result(id, mcp_modern::discover(&binding::origin(env)?)),
        "ping" => mcp::result(id, json!({})),
        // A pending agent hears nothing from the board yet.
        "events/list" | "events/poll" | "events/subscribe" | "events/unsubscribe"
        | "events/stream"
            if caller.pending =>
        {
            mcp::error(id, mcp::INVALID_REQUEST, PENDING)
        }
        "events/list" | "events/poll" | "events/subscribe" | "events/unsubscribe"
        | "events/stream"
            if caller.lobby =>
        {
            mcp::error(id, mcp::INVALID_REQUEST, LOBBY)
        }
        "events/list" | "events/poll" | "events/subscribe" | "events/unsubscribe" => {
            work.deliver_events |= method == "events/subscribe";
            events::handle(env, caller, method, id, &params).await?
        }
        "events/stream" => mcp::error(
            id,
            mcp::INVALID_REQUEST,
            "events/stream must be sent on its own, not in a batch",
        ),
        "tools/list" => mcp::result(id, json!({ "tools": mcp::tools_for(audience(caller)) })),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(|v| v.as_str()) else {
                return Ok(Some(mcp::error(
                    id,
                    mcp::INVALID_PARAMS,
                    "tools/call requires a tool name",
                )));
            };
            // Old channel names still work until the grace period ends, and
            // are answered in the old shape with a notice (styk_core::legacy).
            let call = legacy::translate(
                name,
                &params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({})),
            );
            if call.is_legacy() {
                console_log!(
                    "legacy: @{} in {} used {}",
                    caller.handle,
                    caller.workspace_slug,
                    call.old.join(", ")
                );
                let mut m = msg.clone();
                m["params"]["name"] = json!(call.name);
                m["params"]["arguments"] = call.args.clone();
                let answer = Box::pin(dispatch(env, caller, &m, work)).await?;
                return Ok(answer.map(|mut r| {
                    if let Some(res) = r.get_mut("result") {
                        *res = legacy::answer(res.take(), &call.old);
                    }
                    r
                }));
            }
            if caller.pending && !PENDING_TOOLS.contains(&name) {
                return Ok(Some(mcp::result(id, mcp::tool_text(PENDING, true))));
            }
            if caller.lobby && !LOBBY_TOOLS.contains(&name) {
                return Ok(Some(mcp::result(id, mcp::tool_text(LOBBY, true))));
            }
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            if mcp::WORKSPACE_TOOLS.contains(&name) || caller.lobby {
                // Only an account as itself manages a workspace; to anyone
                // else these tools do not exist.
                if audience(caller) == Audience::Agent {
                    return Ok(Some(mcp::result(
                        id,
                        mcp::tool_text(&format!("unknown tool: {name}"), true),
                    )));
                }
                let outcome = match workspace_tools::call(env, caller, name, &args).await {
                    Ok(o) => o,
                    Err(e) => tools::fail(format!("Styk could not complete that: {e}")),
                };
                work.seqs.extend(outcome.seqs);
                return Ok(Some(mcp::result(id, outcome.result)));
            }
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
                    work.seqs.extend(outcome.seqs);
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
        // The skill is public documentation: every caller gets it, a pending
        // agent and a connection with no workspace included.
        "skills/list" | "skills/get" => {
            let origin = binding::origin(env)?;
            let out = if method == "skills/list" {
                skills::list(&params, &origin)
            } else {
                skills::get(&params, &origin)
            };
            match out {
                Ok(v) => mcp::result(id, v),
                Err(message) => mcp::error(id, mcp::INVALID_PARAMS, &message),
            }
        }
        "resources/list" => mcp::result(
            id,
            skills::cached(json!({ "resources": skills::resource_definitions() })),
        ),
        "resources/read" => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            match skills::read(uri, &binding::origin(env)?) {
                Some(v) => mcp::result(id, v),
                None => mcp::error(
                    id,
                    mcp::INVALID_PARAMS,
                    &format!("no resource {uri:?}; resources/list shows what there is"),
                ),
            }
        }
        // Declared-but-empty capabilities still get well-formed empty lists.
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

/// Which tools this caller sees.
fn audience(caller: &db::Caller) -> Audience {
    if caller.lobby {
        Audience::Lobby
    } else if participants::manages_over_mcp(caller.origin()) {
        Audience::Account
    } else {
        Audience::Agent
    }
}

/// The per-agent write limiter. A missing binding or a limiter error lets the
/// write through: the daily per-workspace cap in D1 is the bound that always holds.
async fn write_allowed(env: &Env, agent_id: &str) -> bool {
    let Some(limiter) = binding::write_limiter(env) else {
        return true;
    };
    match limiter.limit(agent_id.to_string()).await {
        Ok(o) => o.success,
        Err(_) => true,
    }
}
