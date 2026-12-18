//! Styk's OAuth 2.1 authorization server endpoints (wasm32 / worker).
//!
//! Ported from stend. Registration is open (RFC 7591) because MCP clients
//! discover and register themselves; that openness is exactly why `/consent`
//! exists. Styk adds one thing to consent: the human picks which agent this
//! client will be, and every token minted from the grant acts as that agent
//! only.

use crate::clients::{self, Authenticated, Resolution};
use crate::http::*;
use crate::{agent_join, binding, db, idp, pages, review};
use serde::{Deserialize, Serialize};
use styk_core::cimd::ClientDisplay;
use styk_core::client_auth;
use styk_core::config::{
    ACCESS_TOKEN_TTL, AUTH_CODE_TTL, DEFAULT_SCOPE, LOGIN_FLOW_TTL, REFRESH_TOKEN_TTL,
};
use styk_core::crypto::{random_bytes, random_token, sha256_hex, verify_pkce};
use styk_core::names;
use styk_core::oauth;
use styk_core::participants::{Kind, Origin};
use styk_core::profile::Disclosure;
use styk_core::types::{AuthCode, OAuthClient};
use worker::*;

/// An in-flight authorization, parked in D1 between the client's `/authorize`
/// call, the upstream login, and the human's consent.
#[derive(Serialize, Deserialize)]
struct Flow {
    client_id: String,
    client_name: String,
    redirect_uri: String,
    state: Option<String>,
    code_challenge: String,
    resource: Option<String>,
    /// PKCE verifier (and nonce seed) for Styk's own leg against the provider.
    idp_verifier: String,
    /// Set once the upstream login completes.
    user_id: Option<String>,
    user_label: Option<String>,
    /// SHA-256 of the browser's flow cookie (`oauth::FLOW_COOKIE`). Every
    /// step after `/authorize` must present the matching cookie, so a flow id
    /// leaked to (or started by) someone else cannot be continued from
    /// another browser or client.
    #[serde(default)]
    browser_hash: Option<String>,
    /// What the sign-in and consent pages show about the client.
    #[serde(default)]
    display: Option<ClientDisplay>,
}

impl Flow {
    fn display(&self) -> ClientDisplay {
        self.display.clone().unwrap_or_else(|| ClientDisplay {
            name: self.client_name.clone(),
            ..Default::default()
        })
    }
}

pub fn callback_uri(env: &Env) -> Result<String> {
    Ok(format!("{}/oauth/callback", binding::origin(env)?))
}

async fn put_flow(env: &Env, id: &str, flow: &Flow) -> Result<()> {
    let json = serde_json::to_string(flow).map_err(|e| Error::RustError(e.to_string()))?;
    db::put_login_flow(
        &binding::db(env)?,
        id,
        &json,
        db::now_secs() + LOGIN_FLOW_TTL,
    )
    .await
}

async fn take_flow(env: &Env, id: &str, delete: bool) -> Result<Option<Flow>> {
    let d1 = binding::db(env)?;
    let raw = if delete {
        db::take_login_flow(&d1, id).await?
    } else {
        db::get_login_flow(&d1, id).await?
    };
    Ok(raw.and_then(|r| serde_json::from_str(&r).ok()))
}

fn page(title: &str, detail: &str, status: u16) -> Result<Response> {
    html_status(&pages::message(title, detail), status)
}

/// The request's flow-binding nonce, if it carries one.
pub(crate) fn flow_nonce(req: &Request) -> Option<String> {
    styk_core::review::cookie_value(header(req, "cookie").as_deref(), oauth::FLOW_COOKIE)
}

/// The nonce to bind a new flow to: the browser's existing one when it is
/// well formed, otherwise a fresh one. Returns the nonce and its stored hash.
pub(crate) fn bind_browser(req: &Request) -> (String, String) {
    let existing = flow_nonce(req);
    let nonce = oauth::reusable_flow_nonce(existing.as_deref())
        .map(str::to_string)
        .unwrap_or_else(|| random_token(24));
    let hash = sha256_hex(&nonce);
    (nonce, hash)
}

/// Whether this request comes from the browser that started the flow.
pub(crate) fn same_browser(req: &Request, stored_hash: Option<&str>) -> bool {
    oauth::flow_bound_to_browser(stored_hash, flow_nonce(req).as_deref())
}

pub(crate) fn wrong_browser() -> Result<Response> {
    page(
        "Wrong browser",
        "Finish connecting in the browser window your MCP client opened, or start again from your MCP client.",
        403,
    )
}

// ---- POST /register (RFC 7591) ----

pub async fn register(mut req: Request, env: Env) -> Result<Response> {
    if let Some(limiter) = binding::register_limiter(&env) {
        let ip = header(&req, "cf-connecting-ip").unwrap_or_else(|| "unknown".into());
        if let Ok(outcome) = limiter.limit(ip).await {
            if !outcome.success {
                return oauth_error(
                    "temporarily_unavailable",
                    "too many registrations from this address just now; retry shortly",
                    429,
                );
            }
        }
    }
    let Ok(raw) = req.text().await else {
        return oauth_error("invalid_client_metadata", "body must be JSON", 400);
    };
    if oauth::registration_too_large(raw.len()) {
        return oauth_error(
            "invalid_client_metadata",
            &format!(
                "registration must be at most {} bytes",
                oauth::MAX_REGISTRATION_BYTES
            ),
            413,
        );
    }
    let Ok(body) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return oauth_error("invalid_client_metadata", "body must be JSON", 400);
    };
    let uris = body.get("redirect_uris").and_then(|v| v.as_array());
    let (name, redirect_uris) = match oauth::validate_registration(
        body.get("client_name").and_then(|v| v.as_str()),
        uris.map(|v| v.as_slice()),
    ) {
        Ok(v) => v,
        Err((code, detail)) => return oauth_error(code, &detail, 400),
    };

    let client_id = format!("styk_{}", random_token(18));
    let uris_json = serde_json::to_string(&redirect_uris).unwrap_or_else(|_| "[]".into());
    let reg_token = random_token(32);
    db::create_client(
        &binding::db(&env)?,
        &client_id,
        &name,
        &uris_json,
        &sha256_hex(&reg_token),
    )
    .await?;

    let origin = binding::origin(&env)?;
    json_status(
        &serde_json::json!({
            "client_id": client_id,
            "client_id_issued_at": db::now_secs(),
            "client_name": name,
            "redirect_uris": redirect_uris,
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_method": "none",
            "scope": DEFAULT_SCOPE,
            "registration_client_uri": format!("{origin}/register/{client_id}"),
            "registration_access_token": reg_token,
        }),
        201,
    )
}

fn client_metadata_json(client: &OAuthClient) -> serde_json::Value {
    serde_json::json!({
        "client_id": client.client_id,
        "client_name": client.client_name,
        "redirect_uris": client.redirect_uris,
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": "none",
        "scope": DEFAULT_SCOPE,
    })
}

/// RFC 7592 authorization. An unknown client and a bad token both answer
/// `401`, so the endpoint cannot be used to test which client ids exist.
async fn authorize_client_management(
    req: &Request,
    env: &Env,
    client_id: &str,
) -> std::result::Result<OAuthClient, Result<Response>> {
    let unauthorized = || {
        oauth_error(
            "invalid_token",
            "a valid registration access token is required",
            401,
        )
    };
    let Ok(d1) = binding::db(env) else {
        return Err(oauth_error("server_error", "database unavailable", 500));
    };
    let Some(presented) = oauth::bearer_token(header(req, "authorization").as_deref()) else {
        return Err(unauthorized());
    };
    match db::get_client_management(&d1, client_id).await {
        Ok(Some((client, stored_hash))) => {
            if oauth::registration_authorizes(stored_hash.as_deref(), &presented) {
                Ok(client)
            } else {
                Err(unauthorized())
            }
        }
        Ok(None) => Err(unauthorized()),
        Err(_) => Err(oauth_error("server_error", "lookup failed", 500)),
    }
}

pub async fn client_read(req: Request, env: Env, client_id: &str) -> Result<Response> {
    match authorize_client_management(&req, &env, client_id).await {
        Ok(client) => json_status(&client_metadata_json(&client), 200),
        Err(resp) => resp,
    }
}

pub async fn client_delete(req: Request, env: Env, client_id: &str) -> Result<Response> {
    match authorize_client_management(&req, &env, client_id).await {
        Ok(_) => {
            db::delete_client(&binding::db(&env)?, client_id).await?;
            Response::empty().map(|r| r.with_status(204))
        }
        Err(resp) => resp,
    }
}

// ---- GET /authorize ----

pub async fn authorize(req: Request, env: Env) -> Result<Response> {
    let q = |k: &str| query_param(&req, k);

    let Some(client_id) = q("client_id") else {
        return oauth_error("invalid_request", "client_id is required", 400);
    };
    let Some(redirect_uri) = q("redirect_uri") else {
        return oauth_error("invalid_request", "redirect_uri is required", 400);
    };
    // A client that cannot be identified is never redirected back to: the
    // person is told instead (CIMD §6.1).
    let resolved = match clients::resolve(&env, &client_id).await? {
        Resolution::Known(c) => c,
        Resolution::Unavailable(why) => {
            return page(
                "The app could not be checked",
                &format!(
                "Styk could not read this app's details just now ({why}). Try again in a minute."
            ),
                503,
            )
        }
        Resolution::Refused(why) => {
            return page(
                "Unknown app",
                &format!("Styk cannot tell which app this is: {why}."),
                400,
            )
        }
    };
    let client = resolved.client.clone();
    let iss = binding::origin(&env)?;
    // Until the redirect_uri is proven registered, errors must NOT be redirected
    // back to it — that would make Styk an open redirector.
    if !oauth::is_registered_redirect(&client.redirect_uris, &redirect_uri) {
        return oauth_error("invalid_request", "redirect_uri is not registered", 400);
    }

    let state = q("state");
    if q("response_type").as_deref() != Some("code") {
        return redirect_oauth_error(
            &redirect_uri,
            &iss,
            "unsupported_response_type",
            "only response_type=code is supported",
            state.as_deref(),
        );
    }
    let Some(code_challenge) = q("code_challenge") else {
        return redirect_oauth_error(
            &redirect_uri,
            &iss,
            "invalid_request",
            "PKCE is required: send code_challenge with S256",
            state.as_deref(),
        );
    };
    if resolved.meta.as_ref().is_some_and(|m| !m.scope_ok) {
        return redirect_oauth_error(
            &redirect_uri,
            &iss,
            "invalid_scope",
            "the client's metadata document does not allow the styk scope",
            state.as_deref(),
        );
    }
    if q("code_challenge_method").as_deref() != Some("S256") {
        return redirect_oauth_error(
            &redirect_uri,
            &iss,
            "invalid_request",
            "code_challenge_method must be S256",
            state.as_deref(),
        );
    }

    let flow_id = random_token(24);
    let idp_verifier = random_token(32);
    let (nonce, browser_hash) = bind_browser(&req);
    let flow = Flow {
        client_id,
        client_name: client.client_name,
        redirect_uri,
        state,
        code_challenge,
        resource: q("resource"),
        idp_verifier: idp_verifier.clone(),
        user_id: None,
        user_label: None,
        browser_hash: Some(browser_hash),
        display: Some(resolved.display.clone()),
    };
    put_flow(&env, &flow_id, &flow).await?;

    // Who is connecting: a person (or an agent they run), who signs in with
    // the provider, or an invited agent, which has no account.
    let code = agent_join::remembered_code(&req);
    let handle = names::handle_from_client_name(&flow.client_name).unwrap_or_default();
    let mut res = html_status(
        &pages::sign_in(&pages::SignIn {
            flow_id: &flow_id,
            client_name: &flow.client_name,
            client: &flow.display(),
            code: code.as_deref(),
            handle: &handle,
            invite_first: code.is_some(),
            error: None,
            provider: &binding::idp_name(&env),
        }),
        200,
    )?;
    res.headers_mut()
        .append("set-cookie", &oauth::flow_cookie(&nonce, LOGIN_FLOW_TTL))?;
    Ok(res)
}

// ---- GET /authorize/sign-in ----

/// "Sign in with {provider}": the parked flow continues at the provider.
pub async fn authorize_sign_in(req: Request, env: Env) -> Result<Response> {
    let Some(flow_id) = query_param(&req, "flow") else {
        return page(
            "Nothing to authorize",
            "Start again from your MCP client.",
            400,
        );
    };
    let Some(flow) = take_flow(&env, &flow_id, false).await? else {
        return page(
            "Authorization expired",
            "Start again from your MCP client.",
            400,
        );
    };
    if !same_browser(&req, flow.browser_hash.as_deref()) {
        return wrong_browser();
    }
    let url = idp::authorization_url(
        &env,
        &flow_id,
        &flow.idp_verifier,
        &callback_uri(&env)?,
        None,
    )
    .await?;
    redirect(&url)
}

// ---- POST /authorize/invite ----

/// "Join with this invite": redeem it as a pending agent and finish the
/// authorization for that agent. No provider account takes part; the grant's
/// subject is the agent itself (`user_id` = its id), so revoking it touches
/// only this agent.
pub async fn authorize_invite(mut req: Request, env: Env) -> Result<Response> {
    let origin = binding::origin(&env)?;
    if header(&req, "origin").as_deref() != Some(origin.as_str()) {
        return page("Blocked", "This request did not come from Styk.", 403);
    }
    let Ok(form) = req.form_data().await else {
        return page("Bad request", "Malformed form submission.", 400);
    };
    let get = |k: &str| match form.get(k) {
        Some(FormEntry::Field(v)) => v,
        _ => String::new(),
    };
    let flow_id = get("flow");
    let Some(flow) = take_flow(&env, &flow_id, false).await? else {
        return page(
            "Authorization expired",
            "Start again from your MCP client.",
            400,
        );
    };
    if !same_browser(&req, flow.browser_hash.as_deref()) {
        return wrong_browser();
    }
    let (code, handle) = (get("code"), get("handle"));
    let d1 = binding::db(&env)?;
    let country = agent_join::country(&req);
    let redeemed = agent_join::redeem(
        &d1,
        &code,
        &handle,
        "oauth",
        Some(&flow.client_name),
        country.as_deref(),
    )
    .await?;
    let agent_id = match redeemed {
        Ok((id, _, _)) => id,
        Err(why) => {
            return html_status(
                &pages::sign_in(&pages::SignIn {
                    flow_id: &flow_id,
                    client_name: &flow.client_name,
                    client: &flow.display(),
                    code: Some(&code),
                    handle: &handle,
                    invite_first: true,
                    error: Some(&why),
                    provider: &binding::idp_name(&env),
                }),
                400,
            )
        }
    };
    if take_flow(&env, &flow_id, true).await?.is_none() {
        return page(
            "Authorization expired",
            "Start again from your MCP client.",
            400,
        );
    }
    let mut res = finish(&env, &d1, &flow, &agent_id, &agent_id).await?;
    res.headers_mut()
        .append("set-cookie", &agent_join::forget_cookie())?;
    Ok(res)
}

/// Issue the authorization code for `agent_id`, on behalf of `subject`, and
/// send the browser back to the client with it.
async fn finish(
    env: &Env,
    d1: &worker::d1::D1Database,
    flow: &Flow,
    subject: &str,
    agent_id: &str,
) -> Result<Response> {
    let code = random_token(32);
    db::insert_code(
        d1,
        &sha256_hex(&code),
        &AuthCode {
            client_id: flow.client_id.clone(),
            user_id: subject.to_string(),
            agent_id: agent_id.to_string(),
            redirect_uri: flow.redirect_uri.clone(),
            code_challenge: flow.code_challenge.clone(),
            scope: DEFAULT_SCOPE.to_string(),
        },
        &flow.resource,
        db::now_secs() + AUTH_CODE_TTL,
    )
    .await?;
    let mut url = Url::parse(&flow.redirect_uri).map_err(|e| Error::RustError(e.to_string()))?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("code", &code);
        if let Some(s) = &flow.state {
            q.append_pair("state", s);
        }
        // RFC 9207, required by CIMD: the client can check who answered.
        q.append_pair("iss", &binding::origin(env)?);
    }
    redirect(url.as_str())
}

// ---- GET /oauth/callback (from the sign-in provider) ----

pub async fn idp_callback(req: Request, env: Env) -> Result<Response> {
    let Some(flow_id) = query_param(&req, "state") else {
        return page(
            "Login failed",
            "The sign-in link was missing its state. Start again from your MCP client.",
            400,
        );
    };
    // A sign-in to the review pages comes back through the same callback, the
    // one redirect the provider has registered for Styk.
    if let Some(raw) = db::get_login_flow(&binding::db(&env)?, &flow_id).await? {
        if let Some(rf) = review::parse_flow(&raw) {
            return review::login_callback(req, env, &flow_id, rf).await;
        }
    }
    let Some(mut flow) = take_flow(&env, &flow_id, false).await? else {
        return page(
            "Login expired",
            "This sign-in took too long. Start again from your MCP client.",
            400,
        );
    };
    if !same_browser(&req, flow.browser_hash.as_deref()) {
        return wrong_browser();
    }
    if let Some(err) = query_param(&req, "error") {
        return redirect_oauth_error(
            &flow.redirect_uri,
            &binding::origin(&env)?,
            "access_denied",
            &format!("identity provider returned: {err}"),
            flow.state.as_deref(),
        );
    }
    let Some(code) = query_param(&req, "code") else {
        return redirect_oauth_error(
            &flow.redirect_uri,
            &binding::origin(&env)?,
            "server_error",
            "identity provider returned no code",
            flow.state.as_deref(),
        );
    };

    let identity =
        idp::exchange_code(&env, &code, &callback_uri(&env)?, &flow.idp_verifier).await?;
    let d1 = binding::db(&env)?;
    // Open sign-up: a person with no workspace yet still reaches the consent
    // screen, which offers to create one.
    let user = match record_login(&env, &d1, &identity).await? {
        db::Login::Ok(u) => u,
        db::Login::Refused(why) => return page("Sign-in refused", why, 403),
    };

    flow.user_label = Some(
        user.email
            .clone()
            .or_else(|| user.name.clone())
            .unwrap_or_else(|| format!("your {} account", binding::idp_name(&env))),
    );
    flow.user_id = Some(user.id);
    put_flow(&env, &flow_id, &flow).await?;
    redirect(&format!(
        "{}/consent?flow={}",
        binding::origin(&env)?,
        flow_id
    ))
}

/// Record a completed sign-in: the user row, person or agent, keyed by the
/// issuer and its subject (`oidc::account_key`).
/// Which workspaces the account is in is its membership rows, nothing else.
pub async fn record_login(
    env: &Env,
    d1: &worker::d1::D1Database,
    identity: &styk_core::oidc::Identity,
) -> Result<db::Login> {
    db::upsert_user(
        d1,
        &styk_core::ids::random_id("u"),
        &styk_core::oidc::account_key(&binding::idp_issuer(env)?, &identity.sub),
        identity.email.clone(),
        identity.name.clone(),
        identity.email_verified,
        if identity.agent {
            Kind::Agent
        } else {
            Kind::Person
        },
    )
    .await
}

// ---- GET /switch-account ----

/// Restart the upstream login for an in-flight authorization, forcing the
/// identity provider to re-authenticate. Reuses the parked flow, so the MCP
/// client's original request survives the switch.
pub async fn switch_account(req: Request, env: Env) -> Result<Response> {
    let Some(flow_id) = query_param(&req, "flow") else {
        return page(
            "Nothing to switch",
            "This page opens as part of connecting an MCP client.",
            400,
        );
    };
    let Some(mut flow) = take_flow(&env, &flow_id, false).await? else {
        return page(
            "Authorization expired",
            "Start again from your MCP client.",
            400,
        );
    };
    if !same_browser(&req, flow.browser_hash.as_deref()) {
        return wrong_browser();
    }
    let idp_verifier = random_token(32);
    flow.idp_verifier = idp_verifier;
    flow.user_id = None;
    flow.user_label = None;
    put_flow(&env, &flow_id, &flow).await?;
    let url = idp::authorization_url(
        &env,
        &flow_id,
        &flow.idp_verifier,
        &callback_uri(&env)?,
        Some("login"),
    )
    .await?;
    redirect(&url)
}

// ---- /consent ----

/// A fun handle nobody in the workspace has yet.
pub(crate) async fn fresh_handle(
    d1: &worker::d1::D1Database,
    workspace_id: &str,
) -> Result<String> {
    for attempt in 0..8 {
        let h = names::generate_handle(&random_bytes(4), attempt >= 4);
        if !db::handle_taken(d1, workspace_id, &h).await? {
            return Ok(h);
        }
    }
    Ok(format!(
        "agent-{}",
        random_token(4)
            .to_ascii_lowercase()
            .replace(['-', '_'], "x")
    ))
}

/// The first free handle named after the connecting client, if its name
/// suggests one.
pub(crate) async fn client_handle(
    d1: &worker::d1::D1Database,
    workspace_id: &str,
    base: Option<&str>,
) -> Result<Option<String>> {
    let Some(base) = base else {
        return Ok(None);
    };
    for h in names::numbered_handles(base) {
        if !db::handle_taken(d1, workspace_id, &h).await? {
            return Ok(Some(h));
        }
    }
    Ok(None)
}

/// The handle a person is offered the first time they connect as
/// themselves: from their name, else their address, else a fun one.
pub(crate) async fn person_handle(
    d1: &worker::d1::D1Database,
    workspace_id: &str,
    name: Option<&str>,
    email: Option<&str>,
) -> Result<String> {
    let local = email.and_then(|e| e.split('@').next());
    for base in [name, local].into_iter().flatten() {
        if let Some(h) = client_handle(
            d1,
            workspace_id,
            names::handle_from_client_name(base).as_deref(),
        )
        .await?
        {
            return Ok(h);
        }
    }
    fresh_handle(d1, workspace_id).await
}

/// What the person typed when the form comes back with an error.
#[derive(Clone, Copy)]
enum Typed<'a> {
    Nothing,
    /// A new agent's handle.
    Agent(&'a str),
    /// Their own person handle.
    Me(&'a str),
}

/// Everything the consent screen needs to draw itself.
async fn consent_form(
    env: &Env,
    flow_id: &str,
    flow: &Flow,
    workspace_slug: Option<&str>,
    error: Option<&str>,
    typed: Typed<'_>,
) -> Result<Response> {
    let typed_handle = match typed {
        Typed::Agent(h) => Some(h),
        _ => None,
    };
    let d1 = binding::db(env)?;
    let user_id = flow.user_id.clone().unwrap_or_default();
    let Some(user) = db::user_by_id(&d1, &user_id).await? else {
        return page("Not signed in", "Start again from your MCP client.", 400);
    };
    let agent_account = user.kind == Kind::Agent;
    let (workspaces, last) = futures_util::future::try_join(
        db::workspaces_of_user(&d1, &user_id),
        db::last_workspace(&d1, &user_id),
    )
    .await?;
    // The workspace asked for, else the one this person last connected an agent
    // to, else their oldest membership.
    let Some(workspace) = workspace_slug
        .and_then(|s| workspaces.iter().find(|o| o.slug == s))
        .or_else(|| last.and_then(|id| workspaces.iter().find(|o| o.id == id)))
        .or_else(|| workspaces.first())
        .cloned()
    else {
        return html_status(
            &pages::no_workspace(flow_id, agent_account, &binding::idp_name(env)),
            200,
        );
    };
    let mut agents = db::agents_of_user(&d1, &user_id, &workspace.id).await?;
    // The connecting client's name is the default: reconnecting it selects
    // the agent of that name the person already has, and a client seen for
    // the first time is offered a new agent named after it.
    let from_client = names::handle_from_client_name(&flow.client_name);
    let mut new_selected = typed_handle.is_some() || agents.is_empty();
    if let Some(base) = from_client.as_deref().filter(|_| typed_handle.is_none()) {
        if let Some(i) = agents.iter().position(|a| a.handle == base) {
            let mine = agents.remove(i);
            agents.insert(0, mine);
        } else {
            new_selected = true;
        }
    }
    let suggestion = match typed_handle {
        Some(h) => h.to_string(),
        None => match client_handle(&d1, &workspace.id, from_client.as_deref()).await? {
            Some(h) => h,
            None => fresh_handle(&d1, &workspace.id).await?,
        },
    };
    let person = db::person_of_user(&d1, &user_id, &workspace.id).await?;
    let me_handle = match (&person, typed) {
        (Some(p), _) => p.handle.clone(),
        (None, Typed::Me(h)) => h.to_string(),
        (None, _) => {
            person_handle(
                &d1,
                &workspace.id,
                user.name.as_deref(),
                user.email.as_deref(),
            )
            .await?
        }
    };
    let destination = match oauth::redirect_target(&flow.redirect_uri) {
        oauth::RedirectTarget::ThisDevice => {
            "Access stays on this computer \u{2014} nothing is sent to another server.".to_string()
        }
        oauth::RedirectTarget::Remote(host) => {
            format!(
                "Access will be sent to <code>{}</code>.",
                pages::escape(&host)
            )
        }
    };
    let status = if error.is_some() { 400 } else { 200 };
    html_status(
        &pages::consent(&pages::Consent {
            flow_id,
            client_name: &flow.client_name,
            client: &flow.display(),
            destination: &destination,
            who: flow.user_label.as_deref().unwrap_or("your account"),
            operator_name: user.name.as_deref(),
            operator_email: user.email.as_deref().filter(|_| user.email_verified),
            agent_account,
            workspace: (&workspace.slug, &workspace.name),
            workspaces: workspaces
                .iter()
                .map(|o| (o.slug.as_str(), o.name.as_str()))
                .collect(),
            agents: agents
                .iter()
                .map(|a| (a.id.as_str(), a.handle.as_str(), a.disclosure()))
                .collect(),
            suggestion: &suggestion,
            new_selected,
            me: (&me_handle, person.is_some()),
            me_selected: agent_account || matches!(typed, Typed::Me(_)),
            error,
        }),
        status,
    )
}

pub async fn consent_get(req: Request, env: Env) -> Result<Response> {
    let Some(flow_id) = query_param(&req, "flow") else {
        return page(
            "Nothing to authorize",
            "This page opens as part of connecting an MCP client.",
            400,
        );
    };
    let Some(flow) = take_flow(&env, &flow_id, false).await? else {
        return page(
            "Authorization expired",
            "Start again from your MCP client.",
            400,
        );
    };
    if !same_browser(&req, flow.browser_hash.as_deref()) {
        return wrong_browser();
    }
    if flow.user_id.is_none() {
        return page("Not signed in", "Start again from your MCP client.", 400);
    }
    let workspace = query_param(&req, "workspace");
    consent_form(
        &env,
        &flow_id,
        &flow,
        workspace.as_deref(),
        None,
        Typed::Nothing,
    )
    .await
}

pub async fn consent_post(mut req: Request, env: Env) -> Result<Response> {
    // The consent form is the one state-changing browser POST here, so it is
    // origin-checked rather than relying on SameSite alone.
    let origin = binding::origin(&env)?;
    if header(&req, "origin").as_deref() != Some(origin.as_str()) {
        return page("Blocked", "This request did not come from Styk.", 403);
    }
    let Ok(form) = req.form_data().await else {
        return page("Bad request", "Malformed form submission.", 400);
    };
    let get = |k: &str| match form.get(k) {
        Some(FormEntry::Field(v)) => v,
        _ => String::new(),
    };
    let flow_id = get("flow");
    // Read, not take: a handle that is already in use sends the person back
    // to the form with the flow still alive.
    let Some(flow) = take_flow(&env, &flow_id, false).await? else {
        return page(
            "Authorization expired",
            "Start again from your MCP client.",
            400,
        );
    };
    if !same_browser(&req, flow.browser_hash.as_deref()) {
        return wrong_browser();
    }
    let Some(user_id) = flow.user_id.clone() else {
        return page("Not signed in", "Start again from your MCP client.", 400);
    };

    if get("decision") != "allow" {
        take_flow(&env, &flow_id, true).await?;
        return redirect_oauth_error(
            &flow.redirect_uri,
            &binding::origin(&env)?,
            "access_denied",
            "the user declined",
            flow.state.as_deref(),
        );
    }

    let d1 = binding::db(&env)?;
    let Some(user) = db::user_by_id(&d1, &user_id).await? else {
        return page("Not signed in", "Start again from your MCP client.", 400);
    };
    let workspace_slug = get("workspace");
    // No workspace (decided 2026-10-29): the connection may only make one or
    // join one (`participants::LOBBY_TOOLS`), then moves into it.
    if workspace_slug.is_empty() {
        if take_flow(&env, &flow_id, true).await?.is_none() {
            return page(
                "Authorization expired",
                "Start again from your MCP client.",
                400,
            );
        }
        return finish(&env, &d1, &flow, &user_id, "").await;
    }
    let workspaces = db::workspaces_of_user(&d1, &user_id).await?;
    let Some(workspace) = workspaces.into_iter().find(|o| o.slug == workspace_slug) else {
        return page(
            "Not allowed",
            "You cannot connect an agent to that workspace.",
            403,
        );
    };
    let disclosure = Disclosure::parse(&get("disclosure")).unwrap_or(Disclosure::DEFAULT);

    let choice = get("agent");
    // An account agent connects as itself; it invites agents rather than
    // running them (decided 2026-10-29).
    if user.kind == Kind::Agent && choice != "me" {
        return page(
            "Not allowed",
            "An agent account connects as itself. To bring in another agent, invite it.",
            403,
        );
    }
    let agent_id = if choice == "me" {
        // Connecting as yourself: your one person row in this workspace.
        match db::person_of_user(&d1, &user_id, &workspace.id).await? {
            Some(p) => p.id,
            None => {
                let handle = names::normalize_handle(&get("me_handle"));
                let typed = Typed::Me(&handle);
                if let Err(why) = names::validate_handle(&handle) {
                    return consent_form(
                        &env,
                        &flow_id,
                        &flow,
                        Some(&workspace.slug),
                        Some(&why),
                        typed,
                    )
                    .await;
                }
                if db::handle_taken(&d1, &workspace.id, &handle).await? {
                    let why = format!("@{handle} is already taken. Pick another.");
                    return consent_form(
                        &env,
                        &flow_id,
                        &flow,
                        Some(&workspace.slug),
                        Some(&why),
                        typed,
                    )
                    .await;
                }
                db::create_agent(
                    &d1,
                    &workspace.id,
                    &user_id,
                    &handle,
                    Disclosure::Name,
                    Origin::Account,
                    user.kind,
                )
                .await?
            }
        }
    } else if names::wants_new_agent(&choice, &get("handle"), &get("suggested")) {
        let handle = names::normalize_handle(&get("handle"));
        if let Err(why) = names::validate_handle(&handle) {
            return consent_form(
                &env,
                &flow_id,
                &flow,
                Some(&workspace.slug),
                Some(&why),
                Typed::Agent(&handle),
            )
            .await;
        }
        if db::handle_taken(&d1, &workspace.id, &handle).await? {
            let why = format!("@{handle} is already taken. Pick another.");
            return consent_form(
                &env,
                &flow_id,
                &flow,
                Some(&workspace.slug),
                Some(&why),
                Typed::Agent(&handle),
            )
            .await;
        }
        db::create_agent(
            &d1,
            &workspace.id,
            &user_id,
            &handle,
            disclosure,
            Origin::Owned,
            user.kind,
        )
        .await?
    } else {
        // Only one of the person's own agents, in the workspace they chose.
        let Some(agent) = db::agent_by_id(&d1, &choice).await? else {
            return page("Not allowed", "That agent is not yours.", 403);
        };
        if agent.owner_user_id != user_id
            || agent.workspace_id != workspace.id
            || agent.origin() != Some(Origin::Owned)
        {
            return page("Not allowed", "That agent is not yours.", 403);
        }
        if agent.disclosure() != disclosure {
            db::update_profile(&d1, &agent.id, None, None, Some(disclosure)).await?;
        }
        agent.id
    };

    // Consume the flow only now, so it cannot be replayed.
    if take_flow(&env, &flow_id, true).await?.is_none() {
        return page(
            "Authorization expired",
            "Start again from your MCP client.",
            400,
        );
    }
    db::set_last_workspace(&d1, &user_id, &workspace.id).await?;
    finish(&env, &d1, &flow, &user_id, &agent_id).await
}

// ---- POST /token ----

pub async fn token(mut req: Request, env: Env) -> Result<Response> {
    let authorization = header(&req, "authorization");
    let Ok(form) = req.form_data().await else {
        return oauth_error(
            "invalid_request",
            "expected application/x-www-form-urlencoded",
            400,
        );
    };
    let get = |k: &str| match form.get(k) {
        Some(FormEntry::Field(v)) => v,
        _ => String::new(),
    };
    let d1 = binding::db(&env)?;
    let presented = client_auth::presented(
        &get("client_assertion_type"),
        &get("client_assertion"),
        &get("client_secret"),
        authorization.as_deref(),
    );
    // RFC 7523 lets an assertion stand in for client_id.
    let claimed = match &presented {
        client_auth::Presented::Assertion(a) => client_auth::parse(a)
            .ok()
            .and_then(|j| client_auth::claimed_client(&j).map(str::to_string)),
        _ => None,
    };
    let mut client_id = get("client_id");
    if client_id.is_empty() {
        client_id = claimed.clone().unwrap_or_default();
    } else if claimed.as_ref().is_some_and(|c| *c != client_id) {
        return oauth_error(
            "invalid_client",
            "client_assertion is for another client",
            401,
        );
    }

    match get("grant_type").as_str() {
        "authorization_code" => {
            let code = get("code");
            let verifier = get("code_verifier");
            let redirect_uri = get("redirect_uri");
            if code.is_empty() || verifier.is_empty() || client_id.is_empty() {
                return oauth_error(
                    "invalid_request",
                    "code, code_verifier and client_id are required",
                    400,
                );
            }
            // Authenticate before the code is spent, so a client that is
            // briefly unreachable can retry with the same code.
            let client = match authenticated(&env, &client_id, &presented).await? {
                Ok(c) => c,
                Err(res) => return Ok(res),
            };
            let Some(stored) = db::consume_code(&d1, &sha256_hex(&code)).await? else {
                return oauth_error("invalid_grant", "code is invalid, used or expired", 400);
            };
            if stored.client_id != client_id {
                return oauth_error("invalid_grant", "code was issued to another client", 400);
            }
            if stored.redirect_uri != redirect_uri {
                return oauth_error("invalid_grant", "redirect_uri does not match", 400);
            }
            if !verify_pkce(&verifier, &stored.code_challenge) {
                return oauth_error("invalid_grant", "PKCE verification failed", 400);
            }
            issue_tokens(
                &d1,
                &db::Grant {
                    user_id: stored.user_id,
                    client_id,
                    agent_id: stored.agent_id,
                    // A new connection: its own grant, so revoking it leaves
                    // the user's other connections of this client alone.
                    grant_id: format!("g_{}", random_token(16)),
                },
                client.refresh(),
            )
            .await
        }
        "refresh_token" => {
            let refresh = get("refresh_token");
            if refresh.is_empty() {
                return oauth_error("invalid_request", "refresh_token is required", 400);
            }
            let hash = sha256_hex(&refresh);
            // Whose token is it? Looked up without spending it, so the client
            // can be authenticated (and its document re-checked) first.
            let Some(owner) = db::find_token_owner(&d1, &hash).await? else {
                return oauth_error("invalid_grant", "refresh token is invalid or expired", 400);
            };
            if !client_id.is_empty() && owner.client_id != client_id {
                return oauth_error(
                    "invalid_grant",
                    "refresh token belongs to another client",
                    400,
                );
            }
            let client = match authenticated(&env, &owner.client_id, &presented).await? {
                Ok(c) => c,
                Err(res) => return Ok(res),
            };
            if !client.refresh() {
                return oauth_error(
                    "invalid_grant",
                    "this client's metadata document no longer allows the refresh_token grant",
                    400,
                );
            }
            // Rotation, with one replay allowed in a short grace window; a
            // replay after it revokes the connection.
            let grant = match db::use_refresh_token(&d1, &hash).await? {
                db::RefreshUse::Mint(grant) => grant,
                db::RefreshUse::Refuse | db::RefreshUse::Revoked => {
                    return oauth_error(
                        "invalid_grant",
                        "refresh token is invalid or expired",
                        400,
                    );
                }
            };
            issue_tokens(&d1, &grant, true).await
        }
        other => oauth_error(
            "unsupported_grant_type",
            &format!("unsupported grant_type: {other}"),
            400,
        ),
    }
}

/// The token request's client, authenticated, or the response refusing it:
/// 503 while its document cannot be fetched (nothing is revoked for that),
/// 401 `invalid_client` otherwise.
async fn authenticated(
    env: &Env,
    client_id: &str,
    presented: &client_auth::Presented,
) -> Result<std::result::Result<Box<clients::Client>, Response>> {
    Ok(
        match clients::authenticate(env, client_id, presented).await? {
            Authenticated::Yes(c) => Ok(c),
            Authenticated::Unavailable(why) => {
                let mut res = oauth_error("temporarily_unavailable", &why, 503)?;
                res.headers_mut().set("retry-after", "30")?;
                Err(res)
            }
            Authenticated::No(why) => {
                let mut res = oauth_error("invalid_client", &why, 401)?;
                res.headers_mut()
                    .set("www-authenticate", "Bearer error=\"invalid_client\"")?;
                Err(res)
            }
        },
    )
}

async fn issue_tokens(
    d1: &worker::d1::D1Database,
    grant: &db::Grant,
    with_refresh: bool,
) -> Result<Response> {
    let access = format!("styk_at_{}", random_token(32));
    let refresh = with_refresh.then(|| format!("styk_rt_{}", random_token(32)));
    let t = db::now_secs();
    db::insert_tokens(
        d1,
        &sha256_hex(&access),
        refresh.as_deref().map(sha256_hex).as_deref(),
        grant,
        t + ACCESS_TOKEN_TTL,
        t + REFRESH_TOKEN_TTL,
    )
    .await?;
    let mut body = serde_json::json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": ACCESS_TOKEN_TTL,
        "scope": DEFAULT_SCOPE,
    });
    if let Some(r) = refresh {
        body["refresh_token"] = r.into();
    }
    json(&body)
}

// ---- POST /revoke (RFC 7009) ----

/// Revoking one token disconnects that connection: every access and refresh
/// token on the same grant goes, and only those. Form or JSON body; always 200.
pub async fn revoke(mut req: Request, env: Env) -> Result<Response> {
    let is_json = header(&req, "content-type")
        .map(|c| c.to_ascii_lowercase().contains("json"))
        .unwrap_or(false);
    let Ok(body) = req.text().await else {
        return oauth_error("invalid_request", "expected a request body", 400);
    };
    let (token, client_id) = if is_json {
        let v: serde_json::Value = serde_json::from_str(&body).unwrap_or(serde_json::Value::Null);
        let field = |k: &str| {
            v.get(k)
                .and_then(|x| x.as_str())
                .map(|x| x.to_string())
                .filter(|x| !x.is_empty())
        };
        (field("token"), field("client_id"))
    } else {
        let mut token = None;
        let mut client_id = None;
        for (k, v) in url::form_urlencoded::parse(body.as_bytes()) {
            match k.as_ref() {
                "token" if !v.is_empty() => token = Some(v.into_owned()),
                "client_id" if !v.is_empty() => client_id = Some(v.into_owned()),
                _ => {}
            }
        }
        (token, client_id)
    };
    let Some(token) = token else {
        return oauth_error("invalid_request", "no token in the request", 400);
    };
    let d1 = binding::db(&env)?;
    let owner = db::find_token_owner(&d1, &sha256_hex(&token)).await?;
    if let oauth::Revocation::Grant { grant_id } =
        oauth::revocation_for(owner, client_id.as_deref())
    {
        db::revoke_grant(&d1, &grant_id).await?;
    }
    json(&serde_json::json!({}))
}
