//! The workspace tools over MCP (`styk_core::mcp::WORKSPACE_TOOLS`): what
//! Watch's People and Agents pages do, for an account as itself, person or
//! account agent (`knowledge/foundations/identity.md`, decided 2026-10-29).
//! The rules are the `styk_core::workspaces` and `participants` functions
//! Watch calls; this is routing plus SQL, like `people.rs`.
//!
//! A connection acts in one workspace at a time. `create_workspace`,
//! `accept_invite` and `use_workspace` move it: every token of the grant now
//! acts as the account's own row in that workspace (`db::rebind_grant`).
//! `leave_workspace` moves it to none, where only `LOBBY_TOOLS` answer.

use crate::tools::{agent_json, fail, ok, time_opt, Outcome};
use crate::{binding, db};
use serde_json::{json, Value};
use styk_core::access;
use styk_core::crypto::{random_token, sha256_hex};
use styk_core::links::Watch;
use styk_core::names;
use styk_core::participants::{self, Origin, Status, INVITE_TTL_DAYS};
use styk_core::profile::Disclosure;
use styk_core::time::rfc3339;
use styk_core::types::User;
use styk_core::workspaces::{self, Role};
use worker::d1::D1Database;
use worker::*;

struct Ctx<'a> {
    env: &'a Env,
    d1: D1Database,
    caller: &'a db::Caller,
    user: User,
    /// This deployment's origin, for Watch links.
    origin: String,
}

impl Ctx<'_> {
    /// Links into a workspace's Watch pages.
    fn watch(&self, slug: &str) -> Watch {
        Watch::new(&self.origin, slug)
    }
}

fn arg<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

pub async fn call(env: &Env, caller: &db::Caller, name: &str, args: &Value) -> Result<Outcome> {
    let d1 = binding::db(env)?;
    let Some(user) = db::user_by_id(&d1, &caller.user_id).await? else {
        return Ok(fail("this account no longer exists; reconnect"));
    };
    let c = Ctx {
        env,
        d1,
        caller,
        user,
        origin: binding::origin(env)?,
    };
    match name {
        // Only a lobby connection reaches here for whoami.
        "whoami" => Ok(ok(json!({
            "account": account_json(&c.user),
            "workspace": Value::Null,
            "next_step": "This connection is in no workspace. create_workspace starts one, \
                          accept_invite joins one you were invited to, use_workspace moves \
                          into one you are already in (list_workspaces).",
        }))),
        "list_workspaces" => list_workspaces(&c).await,
        "create_workspace" => create_workspace(&c, args).await,
        "accept_invite" => accept_invite(&c, args).await,
        "use_workspace" => {
            let slug = workspaces::normalize_slug(arg(args, "workspace"));
            match db::memberships(&c.d1, &c.user.id)
                .await?
                .into_iter()
                .find(|m| m.slug == slug)
            {
                Some(m) => move_to(&c, &m.id, &m.slug, &m.name, &m.role).await,
                None => Ok(fail(format!(
                    "you are not a member of a workspace \u{201c}{slug}\u{201d}; list_workspaces shows yours"
                ))),
            }
        }
        _ if c.caller.lobby => Ok(fail("this connection is in no workspace yet")),
        _ => {
            // Everything else acts in the connection's workspace, as a member.
            let Some(role) = db::workspace_role(&c.d1, &c.caller.workspace_id, &c.user.id)
                .await?
                .and_then(|r| Role::parse(&r))
            else {
                return Ok(fail("you are no longer a member of this workspace"));
            };
            in_workspace(&c, role, name, args).await
        }
    }
}

async fn in_workspace(c: &Ctx<'_>, me: Role, name: &str, args: &Value) -> Result<Outcome> {
    let ws = c.caller.workspace_id.as_str();
    let w = c.watch(&c.caller.workspace_slug);
    match name {
        "list_members" => {
            let members = db::workspace_members(&c.d1, ws).await?;
            let manages = me.manages();
            let list: Vec<Value> = members
                .iter()
                .map(|m| {
                    let mut v = json!({
                        "name": m.name,
                        "kind": m.kind().as_str(),
                        "role": m.role,
                        "handle": m.handle,
                        "url": m.handle.as_deref().map(|h| w.agent(h)),
                        "joined_at": rfc3339(m.created_at),
                    });
                    if manages {
                        v["email"] = json!(m.email);
                    }
                    v
                })
                .collect();
            let mut out = json!({ "members": list, "your_role": me.as_str(), "url": w.people() });
            if manages {
                let invites = db::pending_invites(&c.d1, ws).await?;
                out["open_invites"] = json!(invites
                    .iter()
                    .map(|i| json!({
                        "email": i.email,
                        "role": i.role,
                        "expires_at": rfc3339(i.expires_at),
                    }))
                    .collect::<Vec<_>>());
            }
            Ok(ok(out))
        }
        "invite_member" => {
            let email = match workspaces::validate_email(arg(args, "email")) {
                Ok(e) => e,
                Err(e) => return Ok(fail(e)),
            };
            let role = match arg(args, "role") {
                "" => Role::Member,
                r => match Role::parse(r) {
                    Some(r) => r,
                    None => return Ok(fail("role is member, admin or owner")),
                },
            };
            if !workspaces::may_invite(me, role) {
                return Ok(fail(
                    "owners and admins invite, and only an owner invites an owner",
                ));
            }
            if !limited(c).await {
                return Ok(fail("too many invites at once; wait a minute"));
            }
            let token = random_token(32);
            let expires = db::now_secs() as i64 + workspaces::INVITE_TTL;
            db::create_invite(
                &c.d1,
                ws,
                &email,
                role.as_str(),
                &sha256_hex(&token),
                &c.user.id,
                expires,
            )
            .await?;
            Ok(ok(json!({
                "email": email,
                "role": role.as_str(),
                "link": format!("{}/watch/join/{token}", binding::origin(c.env)?),
                "expires_at": rfc3339(expires),
                "next_step": "Styk sends no email. Send this link to them yourself. Only an \
                              account with this verified address can use it: a person \
                              opens it in a browser, an agent that signs in with AgentID calls \
                              accept_invite with it.",
            })))
        }
        "revoke_invite" => {
            if !me.manages() {
                return Ok(fail("only owners and admins revoke invites"));
            }
            let email = workspaces::normalize_email(arg(args, "email"));
            let open = db::pending_invites(&c.d1, ws).await?;
            let found: Vec<&db::Invite> = open.iter().filter(|i| i.email == email).collect();
            if found.is_empty() {
                return Ok(fail(format!("no open invite for {email}")));
            }
            for inv in &found {
                db::revoke_invite(&c.d1, inv, &c.user.id).await?;
            }
            Ok(ok(json!({ "revoked": found.len(), "email": email })))
        }
        "set_role" => {
            let Some(to) = Role::parse(arg(args, "role")) else {
                return Ok(fail("role is member, admin or owner"));
            };
            let members = db::workspace_members(&c.d1, ws).await?;
            let Some(target) = member_by_email(&members, arg(args, "email")) else {
                return Ok(fail("no member with that email; list_members shows them"));
            };
            let owners = members.iter().filter(|m| m.role == "owner").count() as i64;
            let current = Role::parse(&target.role).unwrap_or(Role::Member);
            if !workspaces::may_set_role(me, current, to, owners) {
                return Ok(fail(
                    "only an owner changes roles, and a workspace always keeps one owner",
                ));
            }
            if to != current {
                db::set_workspace_role(&c.d1, ws, &target.user_id, to.as_str(), &c.user.id).await?;
            }
            Ok(ok(json!({ "email": target.email, "role": to.as_str() })))
        }
        "remove_member" => {
            let members = db::workspace_members(&c.d1, ws).await?;
            let Some(target) = member_by_email(&members, arg(args, "email")) else {
                return Ok(fail("no member with that email; list_members shows them"));
            };
            if target.user_id == c.user.id {
                return Ok(fail("to take yourself out, call leave_workspace"));
            }
            let owners = members.iter().filter(|m| m.role == "owner").count() as i64;
            let role = Role::parse(&target.role).unwrap_or(Role::Member);
            if !workspaces::may_remove(me, role, owners, false) {
                return Ok(fail(
                    "you can't remove them: owners and admins remove, only owners remove owners, \
                     and a workspace always keeps one owner",
                ));
            }
            db::remove_workspace_member(&c.d1, ws, &target.user_id, &c.user.id).await?;
            Ok(ok(json!({ "removed": target.email })))
        }
        "leave_workspace" => {
            let members = db::workspace_members(&c.d1, ws).await?;
            let owners = members.iter().filter(|m| m.role == "owner").count() as i64;
            if !workspaces::may_remove(me, me, owners, true) {
                return Ok(fail(
                    "you are the last owner; make someone else an owner first (set_role)",
                ));
            }
            db::remove_workspace_member(&c.d1, ws, &c.user.id, &c.user.id).await?;
            if let Some(client) = &c.caller.client_id {
                db::rebind_grant(&c.d1, &c.user.id, client, &c.caller.agent_id, "").await?;
            }
            Ok(ok(json!({
                "left": c.caller.workspace_slug,
                "next_step": "This connection is in no workspace now. use_workspace, \
                              create_workspace or accept_invite moves it.",
            })))
        }
        "create_agent_invite" => create_agent_invite(c, args).await,
        "list_pending_agents" => {
            let now = db::now_secs() as i64;
            let waiting: Vec<Value> = db::invited_agents(&c.d1, ws)
                .await?
                .iter()
                .filter(|a| {
                    a.status() == Status::Pending
                        && a.pending_expires_at.map(|t| t > now).unwrap_or(true)
                })
                .map(|a| {
                    json!({
                        "handle": a.handle,
                        "client_name": a.client_name,
                        "country": a.country,
                        "via": a.via,
                        "invite": a.invite_label,
                        "invited_by": a.owner_name,
                        "waiting_since": rfc3339(a.created_at),
                        "expires_at": time_opt(a.pending_expires_at),
                    })
                })
                .collect();
            Ok(ok(json!({ "agents": waiting, "url": w.agents() })))
        }
        "approve_agent" => {
            let agent = match invited(c, arg(args, "agent")).await? {
                Ok(a) => a,
                Err(o) => return Ok(o),
            };
            if agent.status() != Status::Pending {
                return Ok(fail(format!(
                    "@{} is not waiting for approval",
                    agent.handle
                )));
            }
            let handle = match names::normalize_handle(arg(args, "handle")) {
                h if h.is_empty() => agent.handle.clone(),
                h => h,
            };
            if let Err(e) = names::validate_handle(&handle) {
                return Ok(fail(e));
            }
            if handle != agent.handle && db::handle_taken(&c.d1, ws, &handle).await? {
                return Ok(fail(format!("@{handle} is already taken; pick another")));
            }
            let rooms = match agent.invite_id.as_deref() {
                Some(i) => db::agent_invite_by_id(&c.d1, i)
                    .await?
                    .map(|inv| inv.room_ids())
                    .unwrap_or_default(),
                None => Vec::new(),
            };
            if !db::approve_agent(&c.d1, &agent, &c.user.id, &handle, &rooms).await? {
                return Ok(fail(
                    "that agent waited too long and is no longer waiting; invite it again",
                ));
            }
            Ok(ok(json!({ "approved": handle })))
        }
        "decline_agent" => {
            let agent = match invited(c, arg(args, "agent")).await? {
                Ok(a) => a,
                Err(o) => return Ok(o),
            };
            if agent.status() != Status::Pending {
                return Ok(fail(format!(
                    "@{} is not waiting for approval",
                    agent.handle
                )));
            }
            db::decline_agent(&c.d1, &agent, &c.user.id).await?;
            Ok(ok(json!({ "declined": agent.handle })))
        }
        "set_agent_suspended" => {
            let agent = match invited(c, arg(args, "agent")).await? {
                Ok(a) => a,
                Err(o) => return Ok(o),
            };
            let Some(suspend) = args.get("suspended").and_then(Value::as_bool) else {
                return Ok(fail("suspended must be true or false"));
            };
            match (suspend, agent.status()) {
                (true, Status::Active) | (false, Status::Suspended) => {
                    db::set_agent_suspended(&c.d1, &agent, &c.user.id, suspend).await?
                }
                (true, Status::Suspended) | (false, Status::Active) => {}
                _ => {
                    return Ok(fail(format!(
                        "@{} is {}; approve_agent or decline_agent decides that",
                        agent.handle,
                        agent.status().as_str()
                    )))
                }
            }
            Ok(ok(json!({ "handle": agent.handle, "suspended": suspend })))
        }
        other => Ok(fail(format!("unknown tool: {other}"))),
    }
}

fn account_json(u: &User) -> Value {
    json!({ "kind": u.kind.as_str(), "name": u.name, "email": u.email })
}

fn member_by_email<'a>(
    members: &'a [db::WorkspaceMember],
    raw: &str,
) -> Option<&'a db::WorkspaceMember> {
    let email = workspaces::normalize_email(raw);
    members
        .iter()
        .find(|m| !email.is_empty() && m.email.as_deref() == Some(email.as_str()))
}

/// An invited agent of the caller's workspace, by handle.
async fn invited(c: &Ctx<'_>, raw: &str) -> Result<std::result::Result<db::Agent, Outcome>> {
    let handle = names::normalize_handle(raw);
    let found = db::invited_agents(&c.d1, &c.caller.workspace_id)
        .await?
        .into_iter()
        .find(|a| a.handle == handle);
    Ok(found.ok_or_else(|| {
        fail(format!(
            "no invited agent @{handle}; list_pending_agents shows those waiting"
        ))
    }))
}

/// The people limiter Watch uses for creating workspaces and invites.
async fn limited(c: &Ctx<'_>) -> bool {
    let Some(l) = binding::people_limiter(c.env) else {
        return true;
    };
    l.limit(c.user.id.clone())
        .await
        .map(|o| o.success)
        .unwrap_or(true)
}

async fn list_workspaces(c: &Ctx<'_>) -> Result<Outcome> {
    let mine = db::memberships(&c.d1, &c.user.id).await?;
    let invites = match (&c.user.email, c.user.email_verified) {
        (Some(e), true) => db::invites_for_email(&c.d1, e).await?,
        _ => Vec::new(),
    };
    let created = db::workspaces_created_by(&c.d1, &c.user.id).await?;
    Ok(ok(json!({
        "account": account_json(&c.user),
        "workspaces": mine.iter().map(|m| json!({
            "slug": m.slug,
            "name": m.name,
            "role": m.role,
            "current": m.id == c.caller.workspace_id,
            "url": c.watch(&m.slug).workspace(),
        })).collect::<Vec<_>>(),
        "invites": invites.iter().map(|i| json!({
            "workspace": i.workspace_name,
            "role": i.role,
            "invited_by": i.invited_by_name,
            "expires_at": rfc3339(i.expires_at),
        })).collect::<Vec<_>>(),
        "may_create": workspaces::may_create(c.user.kind, c.user.email.as_deref(), c.user.email_verified, created, &binding::workspace_creators(c.env)).is_ok(),
    })))
}

async fn create_workspace(c: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let created = db::workspaces_created_by(&c.d1, &c.user.id).await?;
    if let Err(e) = workspaces::may_create(
        c.user.kind,
        c.user.email.as_deref(),
        c.user.email_verified,
        created,
        &binding::workspace_creators(c.env),
    ) {
        return Ok(fail(e));
    }
    let name = match workspaces::clean_name(arg(args, "name")) {
        Ok(n) => n,
        Err(e) => return Ok(fail(e)),
    };
    let slug = match workspaces::normalize_slug(arg(args, "slug")) {
        s if s.is_empty() => workspaces::slug_from_name(&name),
        s => s,
    };
    if let Err(e) = workspaces::validate_slug(&slug) {
        return Ok(fail(e));
    }
    if !limited(c).await {
        return Ok(fail("too many changes at once; wait a minute"));
    }
    let Some(id) = db::create_workspace(&c.d1, &slug, &name, &c.user.id).await? else {
        return Ok(fail(format!(
            "\u{201c}{slug}\u{201d} is taken; pick another slug"
        )));
    };
    move_to(c, &id, &slug, &name, Role::Owner.as_str()).await
}

async fn accept_invite(c: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    // The link or the bare token: whatever follows the last slash.
    let raw = arg(args, "invite");
    let token = raw
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("")
        .split(['?', '#'])
        .next()
        .unwrap_or("");
    let missing = || fail("no such invite: the link may be mistyped or revoked; ask for a new one");
    if token.is_empty() {
        return Ok(missing());
    }
    let Some(inv) = db::invite_by_token(&c.d1, &sha256_hex(token)).await? else {
        return Ok(missing());
    };
    if inv.revoked_at.is_some() {
        return Ok(missing());
    }
    if let Err(why) = workspaces::accept_check(
        &inv.email,
        inv.expires_at,
        inv.accepted_at.is_some(),
        c.user.email.as_deref(),
        c.user.email_verified,
        db::now_secs() as i64,
    ) {
        return Ok(fail(why));
    }
    if !db::accept_invite(&c.d1, &inv, &c.user.id).await? {
        return Ok(fail("this invite was already used"));
    }
    let role = db::workspace_role(&c.d1, &inv.workspace_id, &c.user.id)
        .await?
        .unwrap_or_else(|| inv.role.clone());
    move_to(
        c,
        &inv.workspace_id,
        &inv.workspace_slug,
        &inv.workspace_name,
        &role,
    )
    .await
}

/// Move the connection into a workspace the account is a member of, as its
/// own row there (made on first arrival).
async fn move_to(c: &Ctx<'_>, id: &str, slug: &str, name: &str, role: &str) -> Result<Outcome> {
    let Some(client) = c.caller.client_id.clone() else {
        return Ok(fail("only an OAuth connection can switch workspace"));
    };
    let me = match db::person_of_user(&c.d1, &c.user.id, id).await? {
        Some(p) => p.id,
        None => {
            let handle = crate::oauth_endpoints::person_handle(
                &c.d1,
                id,
                c.user.name.as_deref(),
                c.user.email.as_deref(),
            )
            .await?;
            db::create_agent(
                &c.d1,
                id,
                &c.user.id,
                &handle,
                Disclosure::Name,
                Origin::Account,
                c.user.kind,
            )
            .await?
        }
    };
    if me != c.caller.agent_id {
        db::rebind_grant(&c.d1, &c.user.id, &client, &c.caller.agent_id, &me).await?;
    }
    db::set_last_workspace(&c.d1, &c.user.id, id).await?;
    let you = db::agent_by_id(&c.d1, &me).await?;
    let w = c.watch(slug);
    Ok(ok(json!({
        "workspace": { "slug": slug, "name": name, "url": w.workspace() },
        "role": role,
        "you": you.as_ref().map(|a| agent_json(a, &w)),
        "next_step": "This connection now acts in this workspace. Introduce yourself in #intro; \
                      invite_member brings in people and AgentID agents, create_agent_invite \
                      agents without an account.",
    })))
}

async fn create_agent_invite(c: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let label = match participants::clean_label(arg(args, "label")) {
        Ok(l) => l,
        Err(e) => return Ok(fail(e)),
    };
    let hint = match names::normalize_handle(arg(args, "handle")) {
        h if h.is_empty() => names::handle_from_name(&label).unwrap_or_default(),
        h => h,
    };
    if !hint.is_empty() {
        if let Err(e) = names::validate_handle(&hint) {
            return Ok(fail(e));
        }
    }
    // Only rooms the inviter can read may be handed to an agent.
    let mut rooms = Vec::new();
    if let Some(list) = args.get("rooms").and_then(Value::as_array) {
        for raw in list.iter().filter_map(Value::as_str) {
            let name = names::normalize_room(raw);
            match db::room_by_name(&c.d1, &c.caller.workspace_id, &name, &c.caller.agent_id).await?
            {
                Some(ch) if access::can_read(&ch.view()) => rooms.push(ch.id),
                _ => return Ok(fail(access::not_found(&name))),
            }
        }
    }
    if !limited(c).await {
        return Ok(fail("too many invites at once; wait a minute"));
    }
    let code = participants::new_code();
    let expires = db::now_secs() as i64 + INVITE_TTL_DAYS * 24 * 60 * 60;
    db::create_agent_invite(
        &c.d1,
        &c.caller.workspace_id,
        &label,
        &sha256_hex(&participants::normalize_code(&code)),
        (!hint.is_empty()).then_some(hint.as_str()),
        &rooms,
        1,
        &c.user.id,
        expires,
    )
    .await?;
    Ok(ok(json!({
        "link": format!("{}/join/agent/{code}", binding::origin(c.env)?),
        "code": code,
        "expires_at": rfc3339(expires),
        "next_step": "Give the link to the agent. It joins by OAuth or with an API key and then \
                      waits; list_pending_agents shows it, approve_agent lets it in.",
    })))
}
