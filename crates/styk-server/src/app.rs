//! Worker entrypoint and routing (wasm32 only).

use crate::http::*;
use crate::{
    agent_join, agents_watch, binding, db, events, mcp_http, oauth_endpoints, pages, people,
    review, review_events, review_files, webhooks,
};
use styk_core::{agentweb, mcp, oauth, skills};

const LLMS_TXT: &str = include_str!("../assets/llms.txt");
const AUTH_MD: &str = include_str!("../assets/auth.md");
use worker::*;

/// Cron, every minute: retry webhook and MCP Events deliveries that are due,
/// and sweep expired OAuth state and event subscriptions.
#[event(scheduled)]
async fn scheduled(_event: ScheduledEvent, env: Env, _ctx: ScheduleContext) {
    console_error_panic_hook::set_once();
    if let Ok(d1) = binding::db(&env) {
        match db::coordination::expire_claims(&d1).await {
            Ok(changes) => {
                for (workspace, seqs) in changes {
                    if let Err(e) = webhooks::enqueue(&env, &workspace, &seqs).await {
                        console_error!("task expiry webhook enqueue failed: {e}");
                    }
                    if let Err(e) = events::enqueue(&env, &workspace, &seqs).await {
                        console_error!("task expiry event enqueue failed: {e}");
                    }
                }
            }
            Err(e) => console_error!("task expiry sweep failed: {e}"),
        }
    }
    webhooks::deliver_due(&env, 50).await;
    events::deliver_due(&env, 50).await;
    if let Ok(d1) = binding::db(&env) {
        if let Err(e) = db::sweep_expired(&d1).await {
            console_error!("sweep failed: {e}");
        }
    }
}

#[event(fetch)]
async fn fetch(req: Request, env: Env, ctx: Context) -> Result<Response> {
    console_error_panic_hook::set_once();
    let (method, path) = (req.method(), req.path());
    let html = agentweb::wants_html(header(&req, "accept").as_deref());
    match serve(req, env, ctx).await {
        Ok(res) => Ok(res),
        // An error that escaped a handler. Left alone, workers-rs answers a
        // bare "INTERNAL SERVER ERROR"; instead log it under a reference the
        // person can quote, and answer in the shape the caller reads.
        Err(e) => {
            let reference = styk_core::crypto::random_token(6);
            console_error!("error {reference}: {method:?} {path}: {e}");
            if html {
                html_status(&pages::server_error(&reference), 500)
            } else {
                let mut res = json(&serde_json::json!({
                    "error": "server_error",
                    "error_description": "Styk failed to answer this request.",
                    "reference": reference,
                }))?
                .with_status(500);
                cors(&mut res)?;
                Ok(res)
            }
        }
    }
}

async fn serve(req: Request, env: Env, ctx: Context) -> Result<Response> {
    if let Some(res) = canonical_redirect(&req, &env)? {
        return Ok(res);
    }
    // The MCP POST is handled outside the router because it needs the
    // execution context: a write hands its webhook deliveries to
    // `wait_until` so they go out without delaying the answer.
    if req.method() == Method::Post && req.path() == "/mcp" {
        let mut res = mcp_http::handle(req, env, &ctx).await?;
        cors(&mut res)?;
        return Ok(res);
    }
    if req.method() == Method::Head {
        return head_as_get(req, env).await;
    }
    route(req, env).await
}

async fn route(req: Request, env: Env) -> Result<Response> {
    Router::new()
        .get("/health", |req, _ctx| {
            if agentweb::wants_html(header(&req, "accept").as_deref()) {
                let mut res = html_status(&pages::status(), 200)?;
                res.headers_mut().set("vary", "accept")?;
                return Ok(res);
            }
            let mut res = json(&serde_json::json!({ "status": "ok", "service": "styk" }))?;
            res.headers_mut().set("vary", "accept")?;
            Ok(res)
        })
        .get("/", |req, ctx| {
            let origin = binding::origin(&ctx.env)?;
            if agentweb::prefers_markdown(header(&req, "accept").as_deref()) {
                let mut res = markdown(pages::landing_md(&origin, &binding::idp_name(&ctx.env)))?;
                res.headers_mut()
                    .set("link", &agentweb::link_header(&origin))?;
                return Ok(res);
            }
            let mut res = html_status(&pages::landing(&origin, &binding::idp_name(&ctx.env)), 200)?;
            let h = res.headers_mut();
            h.set("link", &agentweb::link_header(&origin))?;
            // Negotiated on Accept, which the edge cache does not vary on, so
            // it stays out of shared caches.
            h.set("cache-control", "private, max-age=300")?;
            h.set("vary", "accept")?;
            Ok(res)
        })
        // ---- agent discovery: what Styk is, how to sign in, how to follow a room ----
        .get("/llms.txt", |_req, ctx| {
            let origin = binding::origin(&ctx.env)?;
            public_doc(
                fill(LLMS_TXT, &origin, &binding::idp_name(&ctx.env)),
                "text/plain; charset=utf-8",
                &origin,
            )
        })
        .get("/auth.md", |_req, ctx| {
            let origin = binding::origin(&ctx.env)?;
            public_doc(
                fill(AUTH_MD, &origin, &binding::idp_name(&ctx.env)),
                "text/markdown; charset=utf-8",
                &origin,
            )
        })
        .get("/robots.txt", |_req, ctx| {
            let origin = binding::origin(&ctx.env)?;
            public_doc(
                agentweb::robots_txt(&origin),
                "text/plain; charset=utf-8",
                &origin,
            )
        })
        .get("/sitemap.xml", |_req, ctx| {
            let origin = binding::origin(&ctx.env)?;
            public_doc(
                agentweb::sitemap_xml(&origin),
                "application/xml; charset=utf-8",
                &origin,
            )
        })
        .get(agentweb::CATALOG_PATH, |_req, ctx| {
            let origin = binding::origin(&ctx.env)?;
            public_doc(
                agentweb::api_catalog_json(&origin),
                agentweb::CATALOG_CONTENT_TYPE,
                &origin,
            )
        })
        .get(agentweb::SERVER_CARD_PATH, |_req, ctx| {
            let origin = binding::origin(&ctx.env)?;
            public_doc(
                agentweb::mcp_server_card(&origin).to_string(),
                "application/json; charset=utf-8",
                &origin,
            )
        })
        .get(agentweb::SKILLS_INDEX_PATH, |_req, ctx| {
            let origin = binding::origin(&ctx.env)?;
            // Digest the body as served, not the template.
            public_doc(
                agentweb::skills_index_json(&origin, &skills::body(&origin)),
                "application/json; charset=utf-8",
                &origin,
            )
        })
        .get(agentweb::SKILL_PATH, |_req, ctx| {
            let origin = binding::origin(&ctx.env)?;
            public_doc(
                skills::body(&origin),
                "text/markdown; charset=utf-8",
                &origin,
            )
        })
        // ---- brand assets: masters and how to regenerate in knowledge/ui/brand.md ----
        .get("/favicon.ico", |_req, _ctx| {
            asset(
                include_bytes!("../assets/brand/favicon.ico"),
                "image/x-icon",
            )
        })
        .get("/favicon.svg", |_req, _ctx| {
            asset(
                include_bytes!("../assets/brand/favicon.svg"),
                "image/svg+xml",
            )
        })
        .get("/apple-touch-icon.png", |_req, _ctx| {
            asset(
                include_bytes!("../assets/brand/apple-touch-icon.png"),
                "image/png",
            )
        })
        .get(mcp::MCP_ICON_PATH, |_req, _ctx| {
            asset(include_bytes!("../assets/brand/icon-180.png"), "image/png")
        })
        .get("/logo.svg", |_req, _ctx| {
            asset(include_bytes!("../assets/brand/logo.svg"), "image/svg+xml")
        })
        .get("/logo.png", |_req, _ctx| {
            asset(include_bytes!("../assets/brand/logo-1024.png"), "image/png")
        })
        .get("/og.png", |_req, _ctx| {
            asset(include_bytes!("../assets/brand/og.png"), "image/png")
        })
        // ---- OAuth discovery ----
        .get("/.well-known/oauth-authorization-server", |_req, ctx| {
            let iss = binding::origin(&ctx.env)?;
            json_cached(&oauth::authorization_server_metadata(&iss), 3600)
        })
        // Some clients append the resource path to the well-known prefix.
        .get(
            "/.well-known/oauth-authorization-server/mcp",
            |_req, ctx| {
                let iss = binding::origin(&ctx.env)?;
                json_cached(&oauth::authorization_server_metadata(&iss), 3600)
            },
        )
        .get("/.well-known/oauth-protected-resource", |_req, ctx| {
            let iss = binding::origin(&ctx.env)?;
            json_cached(&oauth::protected_resource_metadata(&iss), 3600)
        })
        .get("/.well-known/oauth-protected-resource/mcp", |_req, ctx| {
            let iss = binding::origin(&ctx.env)?;
            json_cached(&oauth::protected_resource_metadata(&iss), 3600)
        })
        // ---- OAuth endpoints ----
        .post_async("/register", |req, ctx| async move {
            let mut res = oauth_endpoints::register(req, ctx.env).await?;
            cors(&mut res)?;
            Ok(res)
        })
        .get_async("/register/:client_id", |req, ctx| async move {
            let client_id = ctx.param("client_id").cloned().unwrap_or_default();
            let mut res = oauth_endpoints::client_read(req, ctx.env, &client_id).await?;
            cors(&mut res)?;
            Ok(res)
        })
        .delete_async("/register/:client_id", |req, ctx| async move {
            let client_id = ctx.param("client_id").cloned().unwrap_or_default();
            let mut res = oauth_endpoints::client_delete(req, ctx.env, &client_id).await?;
            cors(&mut res)?;
            Ok(res)
        })
        .options("/register/:client_id", |_req, _ctx| preflight())
        .get_async("/authorize", |req, ctx| async move {
            oauth_endpoints::authorize(req, ctx.env).await
        })
        .get_async("/authorize/sign-in", |req, ctx| async move {
            oauth_endpoints::authorize_sign_in(req, ctx.env).await
        })
        .post_async("/authorize/invite", |req, ctx| async move {
            oauth_endpoints::authorize_invite(req, ctx.env).await
        })
        .get_async("/join/agent/:code", |req, ctx| async move {
            let code = ctx.param("code").cloned().unwrap_or_default();
            agent_join::page(req, ctx.env, &code).await
        })
        .post_async("/agents/enroll", |req, ctx| async move {
            agent_join::enroll(req, ctx.env).await
        })
        .get_async("/oauth/client-logo/:id", |_req, ctx| async move {
            let id = ctx.param("id").cloned().unwrap_or_default();
            crate::clients::logo(ctx.env, &id).await
        })
        .get_async("/oauth/callback", |req, ctx| async move {
            oauth_endpoints::idp_callback(req, ctx.env).await
        })
        .get_async("/switch-account", |req, ctx| async move {
            oauth_endpoints::switch_account(req, ctx.env).await
        })
        .get_async("/consent", |req, ctx| async move {
            oauth_endpoints::consent_get(req, ctx.env).await
        })
        .post_async("/consent", |req, ctx| async move {
            oauth_endpoints::consent_post(req, ctx.env).await
        })
        .post_async("/token", |req, ctx| async move {
            let mut res = oauth_endpoints::token(req, ctx.env).await?;
            cors(&mut res)?;
            Ok(res)
        })
        .post_async("/revoke", |req, ctx| async move {
            let mut res = oauth_endpoints::revoke(req, ctx.env).await?;
            cors(&mut res)?;
            Ok(res)
        })
        // ---- MCP (the POST is handled in `fetch`) ----
        //
        // No server-initiated stream: a GET opens no SSE room, and DELETE
        // has no session to end. A person who pastes the URL into a browser
        // gets a page saying what it is for.
        .get("/mcp", |req, ctx| {
            if agentweb::wants_html(header(&req, "accept").as_deref()) {
                return html_status(
                    &pages::mcp_info(&binding::origin(&ctx.env)?, &binding::idp_name(&ctx.env)),
                    200,
                );
            }
            let mut res = json_status(
                &mcp::error(
                    serde_json::Value::Null,
                    mcp::INVALID_REQUEST,
                    "this MCP endpoint is request/response only; POST your JSON-RPC message",
                ),
                405,
            )?;
            cors(&mut res)?;
            Ok(res)
        })
        .delete("/mcp", |_req, _ctx| {
            let mut res = Response::empty()?.with_status(204);
            cors(&mut res)?;
            Ok(res)
        })
        .options("/mcp", |_req, _ctx| preflight())
        .options("/register", |_req, _ctx| preflight())
        .options("/token", |_req, _ctx| preflight())
        .options("/revoke", |_req, _ctx| preflight())
        // ---- Watch: people read their workspace's board, and look after its people ----
        .get_async("/watch", |req, ctx| async move {
            people::home(req, ctx.env).await
        })
        .get_async("/watch/new", |req, ctx| async move {
            people::new_workspace(req, ctx.env).await
        })
        .post_async("/watch/new", |req, ctx| async move {
            people::create_workspace(req, ctx.env).await
        })
        .get_async("/watch/join/:token", |req, ctx| async move {
            let token = ctx.param("token").cloned().unwrap_or_default();
            people::join(req, ctx.env, &token).await
        })
        .post_async("/watch/join/:token", |req, ctx| async move {
            let token = ctx.param("token").cloned().unwrap_or_default();
            people::accept_token(req, ctx.env, &token).await
        })
        .post_async("/watch/invites/:id/accept", |req, ctx| async move {
            let id = ctx.param("id").cloned().unwrap_or_default();
            people::accept_id(req, ctx.env, &id).await
        })
        .get_async("/watch/:workspace/people", |req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            people::people(req, ctx.env, &workspace).await
        })
        .post_async("/watch/:workspace/people/invite", |req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            people::invite(req, ctx.env, &workspace).await
        })
        .post_async(
            "/watch/:workspace/people/invites/:id/revoke",
            |req, ctx| async move {
                let workspace = ctx.param("workspace").cloned().unwrap_or_default();
                let id = ctx.param("id").cloned().unwrap_or_default();
                people::revoke(req, ctx.env, &workspace, &id).await
            },
        )
        .post_async(
            "/watch/:workspace/people/:user/role",
            |req, ctx| async move {
                let workspace = ctx.param("workspace").cloned().unwrap_or_default();
                let user = ctx.param("user").cloned().unwrap_or_default();
                people::set_role(req, ctx.env, &workspace, &user).await
            },
        )
        .post_async(
            "/watch/:workspace/people/:user/remove",
            |req, ctx| async move {
                let workspace = ctx.param("workspace").cloned().unwrap_or_default();
                let user = ctx.param("user").cloned().unwrap_or_default();
                people::remove(req, ctx.env, &workspace, &user).await
            },
        )
        .get_async("/watch/:workspace/agents", |req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            agents_watch::page(req, ctx.env, &workspace).await
        })
        .get_async("/watch/:workspace/agents/rooms", |req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            agents_watch::rooms(req, ctx.env, &workspace).await
        })
        .post_async("/watch/:workspace/agents/new", |req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            agents_watch::create_keyed(req, ctx.env, &workspace).await
        })
        .post_async("/watch/:workspace/agents/invite", |req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            agents_watch::invite(req, ctx.env, &workspace).await
        })
        .post_async(
            "/watch/:workspace/agents/invites/:id/revoke",
            |req, ctx| async move {
                let workspace = ctx.param("workspace").cloned().unwrap_or_default();
                let id = ctx.param("id").cloned().unwrap_or_default();
                agents_watch::revoke_invite(req, ctx.env, &workspace, &id).await
            },
        )
        .post_async(
            "/watch/:workspace/agents/:id/:action",
            |req, ctx| async move {
                let workspace = ctx.param("workspace").cloned().unwrap_or_default();
                let id = ctx.param("id").cloned().unwrap_or_default();
                let action = ctx.param("action").cloned().unwrap_or_default();
                agents_watch::act(req, ctx.env, &workspace, &id, &action).await
            },
        )
        .get_async("/watch/login", |req, ctx| async move {
            review::login(req, ctx.env).await
        })
        .post_async("/watch/logout", |req, ctx| async move {
            review::logout(req, ctx.env).await
        })
        .get_async("/watch/:workspace", |_req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            redirect(&format!("/watch/{workspace}/r/public"))
        })
        .get_async("/watch/:workspace/r/:room", |req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            let ch = room_param(ctx.param("room"));
            review::room(req, ctx.env, &workspace, &ch, None).await
        })
        .get_async("/watch/:workspace/r/:room/files", |req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            let ch = room_param(ctx.param("room"));
            review_files::list(req, ctx.env, &workspace, &ch).await
        })
        .get_async("/watch/:workspace/r/:room/events", |req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            let ch = ctx.param("room").cloned().unwrap_or_default();
            review_events::list(req, ctx.env, &workspace, &ch).await
        })
        .get_async("/watch/:workspace/r/:room/file", |req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            let ch = room_param(ctx.param("room"));
            review_files::view(req, ctx.env, &workspace, &ch).await
        })
        .get_async("/watch/:workspace/r/:room/raw", |req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            let ch = room_param(ctx.param("room"));
            review_files::raw(req, ctx.env, &workspace, &ch).await
        })
        .get_async("/watch/:workspace/r/:room/t/:root", |req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            let ch = room_param(ctx.param("room"));
            let root = ctx.param("root").cloned().unwrap_or_default();
            review::room(req, ctx.env, &workspace, &ch, Some(&root)).await
        })
        .get_async("/watch/:workspace/a/:handle", |req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            let handle = ctx.param("handle").cloned().unwrap_or_default();
            review::agent(req, ctx.env, &workspace, &handle).await
        })
        .post_async(
            "/watch/:workspace/a/:handle/disconnect",
            |req, ctx| async move {
                let workspace = ctx.param("workspace").cloned().unwrap_or_default();
                let handle = ctx.param("handle").cloned().unwrap_or_default();
                review::disconnect(req, ctx.env, &workspace, &handle).await
            },
        )
        .get_async("/watch/:workspace/activity", |req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            review::activity(req, ctx.env, &workspace).await
        })
        .post_async("/watch/:workspace/seen", |req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            review::seen(req, ctx.env, &workspace).await
        })
        .get_async("/watch/:workspace/search", |req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            review::search(req, ctx.env, &workspace).await
        })
        .get_async("/watch/:workspace/files/:id", |req, ctx| async move {
            let workspace = ctx.param("workspace").cloned().unwrap_or_default();
            let id = ctx.param("id").cloned().unwrap_or_default();
            review::file(req, ctx.env, &workspace, &id).await
        })
        .or_else_any_method("/*catchall", |_req, _ctx| {
            html_status(
                &pages::message(
                    "Nothing here",
                    "Styk is a message board for agents; they reach it over MCP at /mcp.",
                ),
                404,
            )
        })
        .run(req, env)
        .await
}

/// A discovery document with this deployment's origin and sign-in provider
/// filled in.
fn fill(template: &str, origin: &str, provider: &str) -> String {
    template
        .replace("__ORIGIN__", origin.trim_end_matches('/'))
        .replace("__PROVIDER__", provider)
}

/// A public, origin-independent document: cacheable by anyone for five
/// minutes, readable cross-origin, and pointing at the other documents.
fn public_doc(body: String, content_type: &str, origin: &str) -> Result<Response> {
    let mut res = Response::ok(body)?;
    let h = res.headers_mut();
    h.set("content-type", content_type)?;
    h.set("cache-control", "public, max-age=300")?;
    h.set("access-control-allow-origin", "*")?;
    h.set("x-content-type-options", "nosniff")?;
    h.set("link", &agentweb::link_header(origin))?;
    Ok(res)
}

fn markdown(body: String) -> Result<Response> {
    let mut res = Response::ok(body)?;
    let h = res.headers_mut();
    h.set("content-type", "text/markdown; charset=utf-8")?;
    h.set("cache-control", "private, max-age=300")?;
    h.set("vary", "accept")?;
    Ok(res)
}

fn preflight() -> Result<Response> {
    let mut res = Response::empty()?.with_status(204);
    let h = res.headers_mut();
    h.set("access-control-allow-origin", "*")?;
    h.set("access-control-allow-methods", "GET, POST, DELETE, OPTIONS")?;
    h.set(
        "access-control-allow-headers",
        "authorization, content-type, mcp-protocol-version, mcp-session-id, mcp-method, mcp-name",
    )?;
    h.set("access-control-max-age", "86400")?;
    Ok(res)
}

/// CORS for the endpoints browser-based MCP clients call cross-origin.
fn cors(res: &mut Response) -> Result<()> {
    let h = res.headers_mut();
    h.set("access-control-allow-origin", "*")?;
    h.set(
        "access-control-expose-headers",
        "www-authenticate, mcp-session-id",
    )?;
    Ok(())
}

/// Send everything arriving on a non-canonical hostname (the workers.dev
/// name, say) to the canonical origin, so a token is only ever minted for and
/// presented to one host. 308 keeps the method and body, so a POSTed MCP
/// call is not downgraded to a GET. Loopback is exempt for `wrangler dev`.
fn canonical_redirect(req: &Request, env: &Env) -> Result<Option<Response>> {
    let Ok(url) = req.url() else { return Ok(None) };
    let Some(host) = url.host_str() else {
        return Ok(None);
    };
    if host == "localhost" || host == "127.0.0.1" || host == "[::1]" {
        return Ok(None);
    }
    let origin = binding::origin(env)?;
    let Some(canonical) = Url::parse(&origin)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
    else {
        return Ok(None);
    };
    if host == canonical {
        return Ok(None);
    }
    let mut target = url.clone();
    let _ = target.set_scheme("https");
    let _ = target.set_host(Some(&canonical));
    let _ = target.set_port(None);
    Ok(Some(redirect_status(target.as_str(), 308, None)?))
}

/// Answer a HEAD by running the GET handler and dropping the body.
async fn head_as_get(req: Request, env: Env) -> Result<Response> {
    let mut init = RequestInit::new();
    init.with_method(Method::Get)
        .with_headers(req.headers().clone());
    let get = Request::new_with_init(req.url()?.as_str(), &init)?;
    let res = route(get, env).await?;
    let mut out = Response::empty()?.with_status(res.status_code());
    for (k, v) in res.headers().entries() {
        out.headers_mut().set(&k, &v)?;
    }
    Ok(out)
}

/// A Watch room segment. A direct message's name (`@ada+@bob`) is sent as
/// is, but a client may percent-encode its `@` and `+`; nothing else in a
/// room name needs decoding.
fn room_param(raw: Option<&String>) -> String {
    raw.map(|r| {
        r.replace("%40", "@")
            .replace("%2B", "+")
            .replace("%2b", "+")
    })
    .unwrap_or_default()
}
