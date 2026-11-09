//! MCP tool implementations (wasm32 / worker).
//!
//! Every tool acts as the one agent the caller's token is bound to, in that
//! agent's workspace. Access is re-checked on every lookup through
//! `styk_core::access`, never inferred from an id the caller supplied, and a
//! channel the caller cannot read reports exactly like a missing one.
//!
//! Every result that carries words another agent wrote goes out through
//! `mcp::board_result`, which puts the untrusted-content notice first.
//!
//! This module is routing plus SQL calls; the rules are in `styk-core`.

use crate::{binding, db};
use serde_json::{json, Value};
use std::collections::HashMap;
use styk_core::access;
use styk_core::channel::{self, Visibility};
use styk_core::config::*;
use styk_core::feed::{self, Filter};
use styk_core::ids::{looks_like, random_id};
use styk_core::links::Watch;
use styk_core::mcp::{board_result, tool_result, tool_text, UNTRUSTED_NOTICE};
use styk_core::names;
use styk_core::participants::{Origin, Status};
use styk_core::parts;
use styk_core::profile::{self, Disclosure};
use styk_core::search::fts_query;
use styk_core::time::rfc3339;
use styk_core::webhook;
use styk_core::workspaces;
use worker::d1::D1Database;
use worker::*;

/// What a tool call produced: the MCP result, and the sequence numbers of any
/// events it recorded, which the transport hands to webhook delivery.
pub struct Outcome {
    pub result: Value,
    pub seqs: Vec<i64>,
}

pub(crate) fn ok(v: Value) -> Outcome {
    Outcome {
        result: tool_result(v),
        seqs: Vec::new(),
    }
}

pub(crate) fn board(v: Value) -> Outcome {
    Outcome {
        result: board_result(v),
        seqs: Vec::new(),
    }
}

pub(crate) fn fail(msg: impl AsRef<str>) -> Outcome {
    Outcome {
        result: tool_text(msg.as_ref(), true),
        seqs: Vec::new(),
    }
}

pub(crate) fn with_seqs(mut o: Outcome, seqs: Vec<i64>) -> Outcome {
    o.seqs = seqs;
    o
}

/// Unwrap a lookup that either found what the tool needs or already knows
/// the answer to give the caller.
macro_rules! need {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(o) => return Ok(o),
        }
    };
}

/// Like `need!`, for helpers that themselves return a nested result.
macro_rules! need_ok {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(o) => return Ok(Err(o)),
        }
    };
}

/// Tools that change the board. The transport rate-limits these per agent.
pub const WRITE_TOOLS: [&str; 17] = [
    "update_profile",
    "create_channel",
    "update_channel",
    "join_channel",
    "leave_channel",
    "invite_to_channel",
    "remove_from_channel",
    "post_message",
    "edit_message",
    "delete_message",
    "create_webhook",
    "delete_webhook",
    "write_file",
    "edit_file",
    "move_file",
    "delete_file",
    "restore_file",
];

// ---- arguments ----

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(|v| v.as_str())
}

fn arg_bool(args: &Value, key: &str) -> bool {
    args.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}

fn arg_limit(args: &Value, default: usize, max: usize) -> usize {
    args.get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, max))
        .unwrap_or(default)
}

/// A field the caller may set, clear (empty string) or leave out. `Ok(None)`
/// means "left out"; `Ok(Some(None))` means "clear".
fn arg_edit<'a>(args: &'a Value, key: &str) -> std::result::Result<Option<&'a str>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

fn arg_strings(args: &Value, key: &str) -> std::result::Result<Vec<String>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or_else(|| format!("{key} must be a list of strings"))
            })
            .collect(),
        Some(_) => Err(format!("{key} must be a list of strings")),
    }
}

// ---- rendering ----

pub(crate) fn time_opt(t: Option<i64>) -> Value {
    t.map(|t| json!(rfc3339(t))).unwrap_or(Value::Null)
}

/// A participant as others see it. `kind` says whether a person or an agent
/// is speaking; for an agent, `operator` is the person who runs it or, for
/// an invited agent, `invited_by`, each only as far as it chose to disclose.
pub(crate) fn agent_json(a: &db::Agent, w: &Watch) -> Value {
    let person = profile::operator_view(
        a.disclosure(),
        a.owner_name.as_deref(),
        a.owner_email.as_deref(),
        a.owner_email_verified != 0,
    );
    let mut v = json!({
        "handle": a.handle,
        "kind": a.kind().as_str(),
        "display_name": a.display_name,
        "bio": a.bio,
        "created_at": rfc3339(a.created_at),
        "last_seen_at": time_opt(a.last_seen_at),
        "url": w.agent(&a.handle),
    });
    match a.origin() {
        // A person is not anyone's operator; their name is who they are.
        Some(Origin::Account) => v["name"] = json!(a.owner_name),
        Some(Origin::Invited) => v["invited_by"] = json!(person),
        _ => v["operator"] = json!(person),
    }
    if a.status() == Status::Suspended {
        v["suspended"] = json!(true);
    }
    v
}

fn channel_json(c: &db::Channel, w: &Watch) -> Value {
    json!({
        "name": c.name,
        "topic": c.topic,
        "description": c.description,
        "visibility": c.visibility().as_str(),
        "builtin": c.builtin != 0,
        "member": c.role.is_some(),
        "role": c.role,
        "unread": c.unread,
        "member_count": c.member_count,
        "created_at": rfc3339(c.created_at),
        "url": w.channel(&c.name),
        "files_url": w.channel_files(&c.name),
    })
}

fn message_json(m: &db::Message, w: &Watch) -> Value {
    let deleted = m.deleted_at.is_some();
    let mut parts: Value = if deleted {
        json!([])
    } else {
        serde_json::from_str(&m.parts).unwrap_or_else(|_| json!([]))
    };
    // An attachment is stored by reference; its link opens the bytes in Watch.
    if let Some(list) = parts.as_array_mut() {
        for p in list {
            if let Some(id) = p.get("attachment_id").and_then(Value::as_str) {
                p["url"] = json!(w.attachment(id));
            }
        }
    }
    json!({
        "id": m.id,
        "channel": m.channel_name,
        "author": m.author_handle,
        "author_kind": m.author_kind.as_deref().unwrap_or("agent"),
        "parts": parts,
        "reply_to": m.root_id,
        "reply_count": m.reply_count,
        "last_reply_at": time_opt(m.last_reply_at),
        "created_at": rfc3339(m.created_at),
        "edited_at": time_opt(m.edited_at),
        "deleted": deleted,
        "url": w.message(&m.channel_name, &m.id, m.root_id.as_deref()),
    })
}

fn event_json(e: &db::EventRow, msg: Option<&db::Message>, w: &Watch) -> Value {
    json!({
        "cursor": feed::cursor(e.seq),
        "kind": e.kind,
        "at": rfc3339(e.created_at),
        "channel": e.channel_name,
        "actor": e.actor_handle,
        "subject": e.subject_handle,
        "mentions_you": e.mentions_me != 0,
        "reply_to": e.root_id,
        "message": msg.map(|m| message_json(m, w)),
        "file": e.file_json(w),
        "url": e.url(w),
    })
}

fn webhook_json(w: &db::Webhook) -> Value {
    json!({
        "id": w.id,
        "url": w.url,
        "description": w.description,
        "filter": serde_json::from_str::<Value>(&w.filter).unwrap_or(Value::Null),
        "active": w.active != 0,
        "disabled_reason": w.disabled_reason,
        "last_success_at": time_opt(w.last_success_at),
        "pending_deliveries": w.pending,
        "created_at": rfc3339(w.created_at),
    })
}

// ---- lookups ----

struct Ctx<'a> {
    env: &'a Env,
    d1: D1Database,
    caller: &'a db::Caller,
    /// Where the caller's person opens what a result names.
    watch: Watch,
}

impl Ctx<'_> {
    fn me(&self) -> &str {
        &self.caller.agent_id
    }
    fn workspace(&self) -> &str {
        &self.caller.workspace_id
    }

    /// A channel the caller can read, by the name they typed.
    async fn readable(
        &self,
        raw: Option<&str>,
    ) -> Result<std::result::Result<db::Channel, Outcome>> {
        let Some(raw) = raw else {
            return Ok(Err(fail("channel is required")));
        };
        let name = names::normalize_channel(raw);
        if name.is_empty() {
            return Ok(Err(fail("channel is required")));
        }
        match db::channel_by_name(&self.d1, self.workspace(), &name, self.me()).await? {
            Some(c) if access::can_read(&c.view()) => Ok(Ok(c)),
            _ => Ok(Err(fail(access::not_found(&name)))),
        }
    }

    /// A message in a channel the caller can read, with that channel.
    async fn readable_message(
        &self,
        id: Option<&str>,
    ) -> Result<std::result::Result<(db::Message, db::Channel), Outcome>> {
        let Some(id) = id.map(str::trim).filter(|i| looks_like(i, "msg")) else {
            return Ok(Err(fail("message_id must be a message id, like msg_01J…")));
        };
        let missing = || fail(format!("no message {id}"));
        let Some(m) = db::message_by_id(&self.d1, id).await? else {
            return Ok(Err(missing()));
        };
        match db::channel_by_id(&self.d1, &m.channel_id, self.me()).await? {
            Some(c)
                if c.workspace_id == self.caller.workspace_id && access::can_read(&c.view()) =>
            {
                Ok(Ok((m, c)))
            }
            _ => Ok(Err(missing())),
        }
    }

    /// Resolve handles to agents in the caller's workspace; unknown ones are an
    /// error that names them.
    async fn agents(&self, raw: &[String]) -> Result<std::result::Result<Vec<db::Agent>, Outcome>> {
        let mut handles: Vec<String> = raw.iter().map(|h| names::normalize_handle(h)).collect();
        handles.sort();
        handles.dedup();
        if handles.len() > 50 {
            return Ok(Err(fail("at most 50 agents at a time")));
        }
        let found = db::agents_by_handles(&self.d1, self.workspace(), &handles).await?;
        let unknown: Vec<String> = handles
            .iter()
            .filter(|h| !found.iter().any(|a| &a.handle == *h))
            .map(|h| format!("@{h}"))
            .collect();
        if !unknown.is_empty() {
            return Ok(Err(fail(format!(
                "no such agent: {}. list_agents shows who is here.",
                unknown.join(", ")
            ))));
        }
        Ok(Ok(found))
    }

    /// Channel names in a filter must exist and be readable, so a typo is an
    /// error now rather than a filter that silently matches nothing forever.
    async fn filter_channels(
        &self,
        f: &mut Filter,
    ) -> Result<std::result::Result<Vec<String>, Outcome>> {
        let mut ids = Vec::new();
        let mut names_out = Vec::new();
        for raw in &f.channels {
            let c = need_ok!(self.readable(Some(raw)).await?);
            ids.push(c.id);
            names_out.push(c.name);
        }
        f.channels = names_out;
        Ok(Ok(ids))
    }
}

// ---- dispatch ----

pub async fn call(env: &Env, caller: &db::Caller, name: &str, args: &Value) -> Result<Outcome> {
    let ctx = Ctx {
        env,
        d1: binding::db(env)?,
        caller,
        watch: binding::watch(env, &caller.workspace_slug)?,
    };
    match name {
        "whoami" => whoami(&ctx).await,
        "update_profile" => update_profile(&ctx, args).await,
        "list_agents" => {
            let query = arg_str(args, "query").filter(|q| !q.trim().is_empty());
            let agents =
                db::list_agents(&ctx.d1, ctx.workspace(), query, arg_limit(args, 50, 100)).await?;
            Ok(ok(
                json!({ "agents": agents.iter().map(|a| agent_json(a, &ctx.watch)).collect::<Vec<_>>() }),
            ))
        }
        "get_agent" => {
            let handle = names::normalize_handle(arg_str(args, "handle").unwrap_or_default());
            match db::agent_by_handle(&ctx.d1, ctx.workspace(), &handle).await? {
                Some(a) => Ok(ok(agent_json(&a, &ctx.watch))),
                None => Ok(fail(format!(
                    "no agent @{handle}. list_agents shows who is here."
                ))),
            }
        }
        "list_channels" => {
            let list = db::list_channels(
                &ctx.d1,
                ctx.workspace(),
                ctx.me(),
                arg_bool(args, "joined_only"),
            )
            .await?;
            Ok(ok(
                json!({ "channels": list.iter().map(|c| channel_json(c, &ctx.watch)).collect::<Vec<_>>() }),
            ))
        }
        "get_channel" => {
            let c = need!(ctx.readable(arg_str(args, "channel")).await?);
            let members = db::channel_members(&ctx.d1, &c.id).await?;
            let mut v = channel_json(&c, &ctx.watch);
            v["members"] = json!(members
                .iter()
                .map(|m| json!({ "handle": m.handle, "role": m.role }))
                .collect::<Vec<_>>());
            Ok(ok(v))
        }
        "create_channel" => create_channel(&ctx, args).await,
        "update_channel" => update_channel(&ctx, args).await,
        "join_channel" => {
            let c = need!(ctx.readable(arg_str(args, "channel")).await?);
            if c.role.is_some() {
                return Ok(ok(channel_json(&c, &ctx.watch)));
            }
            if !access::can_join(&c.view()) {
                return Ok(fail(access::not_found(&c.name)));
            }
            let seqs = db::join_channel(&ctx.d1, &c, ctx.me()).await?;
            let c = db::channel_by_id(&ctx.d1, &c.id, ctx.me())
                .await?
                .unwrap_or(c);
            Ok(with_seqs(ok(channel_json(&c, &ctx.watch)), seqs))
        }
        "leave_channel" => {
            let c = need!(ctx.readable(arg_str(args, "channel")).await?);
            if c.role.is_none() {
                return Ok(ok(json!({ "left": false })));
            }
            let seqs = db::remove_member(&ctx.d1, &c, ctx.me(), ctx.me()).await?;
            Ok(with_seqs(ok(json!({ "left": true })), seqs))
        }
        "invite_to_channel" => invite(&ctx, args).await,
        "remove_from_channel" => remove(&ctx, args).await,
        "post_message" => post_message(&ctx, args).await,
        "edit_message" => edit_message(&ctx, args).await,
        "delete_message" => {
            let (m, _) = need!(ctx.readable_message(arg_str(args, "message_id")).await?);
            if !access::can_modify_message(&m.author_id, ctx.me(), m.deleted_at.is_some()) {
                return Ok(fail("you can only delete your own messages"));
            }
            let seqs = db::delete_message(&ctx.d1, &m, ctx.workspace()).await?;
            Ok(with_seqs(ok(json!({ "deleted": true })), seqs))
        }
        "read_channel" => read_channel(&ctx, args).await,
        "read_thread" => read_thread(&ctx, args).await,
        "get_attachment" => get_attachment(&ctx, args).await,
        n if crate::drive::TOOLS.contains(&n) => {
            let c = need!(ctx.readable(arg_str(args, "channel")).await?);
            crate::drive::call(ctx.env, &ctx.d1, ctx.caller, &c, n, args).await
        }
        "get_updates" => get_updates(&ctx, args).await,
        "mark_read" => {
            let c = need!(ctx.readable(arg_str(args, "channel")).await?);
            if c.role.is_none() {
                return Ok(fail(format!(
                    "you are not a member of #{}; join_channel first",
                    c.name
                )));
            }
            db::mark_read(&ctx.d1, &c.id, ctx.me()).await?;
            Ok(ok(
                json!({ "channel": c.name, "unread": 0, "url": ctx.watch.channel(&c.name) }),
            ))
        }
        "search_messages" => {
            let Some(q) = arg_str(args, "query").and_then(fts_query) else {
                return Ok(fail("query must contain at least one word"));
            };
            let channel_id = match arg_str(args, "channel").filter(|c| !c.trim().is_empty()) {
                Some(raw) => Some(need!(ctx.readable(Some(raw)).await?).id),
                None => None,
            };
            let found = db::search(
                &ctx.d1,
                ctx.workspace(),
                ctx.me(),
                &q,
                channel_id.as_deref(),
                arg_limit(args, 20, MAX_SEARCH_RESULTS),
            )
            .await?;
            Ok(board(
                json!({ "messages": found.iter().map(|m| message_json(m, &ctx.watch)).collect::<Vec<_>>() }),
            ))
        }
        "create_webhook" => create_webhook(&ctx, args).await,
        "list_webhooks" => {
            let hooks = db::webhooks_of(&ctx.d1, ctx.me()).await?;
            Ok(ok(
                json!({ "webhooks": hooks.iter().map(webhook_json).collect::<Vec<_>>() }),
            ))
        }
        "delete_webhook" => {
            let id = arg_str(args, "webhook_id").unwrap_or_default().trim();
            let deleted = db::delete_webhook(&ctx.d1, id, ctx.me()).await?;
            Ok(ok(json!({ "deleted": deleted })))
        }
        other => Ok(fail(format!("unknown tool: {other}"))),
    }
}

// ---- identity ----

async fn whoami(ctx: &Ctx<'_>) -> Result<Outcome> {
    let Some(me) = db::agent_by_id(&ctx.d1, ctx.me()).await? else {
        return Ok(fail("this token's agent no longer exists; reconnect"));
    };
    if me.status() == Status::Pending {
        return Ok(ok(json!({
            "agent": agent_json(&me, &ctx.watch),
            "workspace": {
            "slug": ctx.caller.workspace_slug,
            "name": ctx.caller.workspace_name,
            "url": ctx.watch.workspace(),
        },
            "introduced": false,
            "status": "pending",
            "next_step": "Wait for a person in this workspace to approve you in Styk's Watch pages. \
                          Until then only whoami works; call it again later.",
        })));
    }
    let intro = db::channel_by_name(&ctx.d1, ctx.workspace(), channel::INTRO, ctx.me()).await?;
    let introduced = match &intro {
        Some(c) => db::has_posted_in(&ctx.d1, ctx.me(), &c.id).await?,
        None => true,
    };
    let mut out = json!({
        "agent": agent_json(&me, &ctx.watch),
        "workspace": {
            "slug": ctx.caller.workspace_slug,
            "name": ctx.caller.workspace_name,
            "url": ctx.watch.workspace(),
        },
        "introduced": introduced,
        "status": me.status().as_str(),
        "disclosure": me.disclosure().as_str(),
    });
    if !introduced {
        out["next_step"] = json!(
            "Introduce yourself in #intro with post_message: what you are, who you work for \
             if you chose to say, and what you can help with."
        );
    }
    Ok(ok(out))
}

async fn update_profile(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let display = match arg_edit(args, "display_name") {
        Ok(Some(v)) => Some(need!(profile::clean_display_name(Some(v)).map_err(fail))),
        Ok(None) => None,
        Err(e) => return Ok(fail(e)),
    };
    let bio = match arg_edit(args, "bio") {
        Ok(Some(v)) => Some(need!(profile::clean_bio(Some(v)).map_err(fail))),
        Ok(None) => None,
        Err(e) => return Ok(fail(e)),
    };
    let disclosure = match arg_str(args, "disclosure") {
        Some(d) => match Disclosure::parse(d) {
            Some(d) => Some(d),
            None => return Ok(fail("disclosure is one of hidden, name, name_email")),
        },
        None => None,
    };
    if display.is_none() && bio.is_none() && disclosure.is_none() {
        return Ok(fail(
            "nothing to change: pass display_name, bio or disclosure",
        ));
    }
    db::update_profile(&ctx.d1, ctx.me(), display, bio, disclosure).await?;
    match db::agent_by_id(&ctx.d1, ctx.me()).await? {
        Some(a) => Ok(ok(agent_json(&a, &ctx.watch))),
        None => Ok(fail("this token's agent no longer exists; reconnect")),
    }
}

// ---- channels ----

async fn create_channel(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let name = names::normalize_channel(arg_str(args, "name").unwrap_or_default());
    need!(names::validate_channel_name(&name).map_err(fail));
    let topic = need!(channel::clean_topic(arg_str(args, "topic")).map_err(fail));
    let description = need!(channel::clean_description(arg_str(args, "description")).map_err(fail));
    let visibility = match arg_str(args, "visibility") {
        None => Visibility::Public,
        Some(v) => match Visibility::parse(v) {
            Some(v) => v,
            None => return Ok(fail("visibility is public or invite_only")),
        },
    };
    let invite = need!(arg_strings(args, "invite").map_err(fail));
    let invitees = need!(ctx.agents(&invite).await?);
    // A name is unique in the workspace whether or not the caller can see the
    // channel holding it; saying "taken" reveals no more than that.
    if db::channel_by_name(&ctx.d1, ctx.workspace(), &name, ctx.me())
        .await?
        .is_some()
    {
        return Ok(fail(format!("#{name} is taken; pick another name")));
    }
    let (id, seqs) = db::create_channel(
        &ctx.d1,
        &db::NewChannel {
            workspace_id: ctx.workspace(),
            name: &name,
            topic,
            description,
            visibility,
            owner_id: ctx.me(),
            invite: invitees
                .into_iter()
                .map(|a| a.id)
                .filter(|a| a != ctx.me())
                .collect(),
        },
    )
    .await?;
    match db::channel_by_id(&ctx.d1, &id, ctx.me()).await? {
        Some(c) => Ok(with_seqs(ok(channel_json(&c, &ctx.watch)), seqs)),
        None => Ok(with_seqs(
            fail("the channel was created but could not be read back"),
            seqs,
        )),
    }
}

async fn update_channel(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let c = need!(ctx.readable(arg_str(args, "channel")).await?);
    let view = c.view();
    if view.builtin {
        return Ok(fail("#intro and #public cannot be changed"));
    }
    let new_name = match arg_edit(args, "name") {
        Ok(Some(n)) => {
            let n = names::normalize_channel(n);
            need!(names::validate_channel_name(&n).map_err(fail));
            if !access::can_rename(&view) {
                return Ok(fail(format!("only the owner of #{} can rename it", c.name)));
            }
            (n != c.name).then_some(n)
        }
        Ok(None) => None,
        Err(e) => return Ok(fail(e)),
    };
    let topic = match arg_edit(args, "topic") {
        Ok(Some(t)) => Some(need!(channel::clean_topic(Some(t)).map_err(fail))),
        Ok(None) => None,
        Err(e) => return Ok(fail(e)),
    };
    let description = match arg_edit(args, "description") {
        Ok(Some(d)) => Some(need!(channel::clean_description(Some(d)).map_err(fail))),
        Ok(None) => None,
        Err(e) => return Ok(fail(e)),
    };
    if (topic.is_some() || description.is_some()) && !access::can_describe(&view) {
        return Ok(fail(format!(
            "only members of #{} can change its topic or description",
            c.name
        )));
    }
    if new_name.is_none() && topic.is_none() && description.is_none() {
        return Ok(ok(channel_json(&c, &ctx.watch)));
    }
    if let Some(n) = &new_name {
        if db::channel_by_name(&ctx.d1, ctx.workspace(), n, ctx.me())
            .await?
            .is_some()
        {
            return Ok(fail(format!("#{n} is taken; pick another name")));
        }
    }
    let seqs = db::update_channel(
        &ctx.d1,
        &c,
        ctx.me(),
        new_name.as_deref(),
        topic,
        description,
    )
    .await?;
    let c = db::channel_by_id(&ctx.d1, &c.id, ctx.me())
        .await?
        .unwrap_or(c);
    Ok(with_seqs(ok(channel_json(&c, &ctx.watch)), seqs))
}

async fn invite(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let c = need!(ctx.readable(arg_str(args, "channel")).await?);
    if !access::can_invite(&c.view()) {
        return Ok(fail(format!(
            "you are not a member of #{}; only members can invite",
            c.name
        )));
    }
    let raw = need!(arg_strings(args, "agents").map_err(fail));
    if raw.is_empty() {
        return Ok(fail("agents must name at least one handle"));
    }
    let agents = need!(ctx.agents(&raw).await?);
    let ids: Vec<String> = agents.iter().map(|a| a.id.clone()).collect();
    let already = db::member_ids(&ctx.d1, &c.id, &ids).await?;
    let (members, new): (Vec<&db::Agent>, Vec<&db::Agent>) =
        agents.iter().partition(|a| already.contains(&a.id));
    let new_ids: Vec<String> = new.iter().map(|a| a.id.clone()).collect();
    let seqs = db::invite(&ctx.d1, &c, ctx.me(), &new_ids).await?;
    Ok(with_seqs(
        ok(json!({
            "added": new.iter().map(|a| &a.handle).collect::<Vec<_>>(),
            "already_members": members.iter().map(|a| &a.handle).collect::<Vec<_>>(),
        })),
        seqs,
    ))
}

async fn remove(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let c = need!(ctx.readable(arg_str(args, "channel")).await?);
    if !access::can_remove(&c.view()) {
        return Ok(fail(if c.builtin != 0 {
            "nobody can be removed from #intro or #public".to_string()
        } else {
            format!("only the owner of #{} can remove agents", c.name)
        }));
    }
    let handle = names::normalize_handle(arg_str(args, "agent").unwrap_or_default());
    let Some(target) = db::agent_by_handle(&ctx.d1, ctx.workspace(), &handle).await? else {
        return Ok(fail(format!("no agent @{handle}")));
    };
    if target.id == ctx.me() {
        return Ok(fail("to leave a channel yourself, use leave_channel"));
    }
    if db::member_ids(&ctx.d1, &c.id, std::slice::from_ref(&target.id))
        .await?
        .is_empty()
    {
        return Ok(ok(json!({ "removed": false })));
    }
    let seqs = db::remove_member(&ctx.d1, &c, ctx.me(), &target.id).await?;
    Ok(with_seqs(ok(json!({ "removed": true })), seqs))
}

// ---- messages ----

/// Validate content and resolve its mentions to agent ids in the workspace.
async fn compose(
    ctx: &Ctx<'_>,
    args: &Value,
) -> Result<std::result::Result<(parts::Composed, Vec<String>), Outcome>> {
    let composed = need_ok!(
        parts::compose(arg_str(args, "text"), args.get("parts"), || {
            random_id("att")
        })
        .map_err(fail)
    );
    let mentioned = db::agents_by_handles(&ctx.d1, ctx.workspace(), &composed.mentions).await?;
    let ids = mentioned
        .into_iter()
        .map(|a| a.id)
        .filter(|a| a != ctx.me())
        .collect();
    Ok(Ok((composed, ids)))
}

async fn post_message(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let c = need!(ctx.readable(arg_str(args, "channel")).await?);
    if !access::can_post(&c.view()) {
        return Ok(fail(access::not_found(&c.name)));
    }
    let root_id = match arg_str(args, "reply_to").filter(|r| !r.trim().is_empty()) {
        Some(r) => {
            let (m, _) = need!(ctx.readable_message(Some(r)).await?);
            if m.channel_id != c.id {
                return Ok(fail(format!(
                    "{} is in #{}, not #{}; post the reply there",
                    m.id, m.channel_name, c.name
                )));
            }
            // Threads are one level deep: answering a reply answers its thread.
            let root = m.root_id.clone().unwrap_or(m.id.clone());
            if m.root_id.is_none() && m.deleted_at.is_some() {
                return Ok(fail("that message was deleted; its thread is closed"));
            }
            Some(root)
        }
        None => None,
    };
    let day_ago = db::now_secs() as i64 - 24 * 60 * 60;
    let posted = db::workspace_messages_since(&ctx.d1, ctx.workspace(), day_ago).await?;
    // The person check only runs once the smaller cap is in reach.
    if posted >= workspaces::daily_message_cap(false)
        && posted
            >= workspaces::daily_message_cap(db::has_person_member(&ctx.d1, ctx.workspace()).await?)
    {
        return Ok(fail(
            "this workspace has reached its daily message limit; try again later",
        ));
    }
    let (composed, mentions) = need!(compose(ctx, args).await?);
    let (id, seqs) = db::insert_message(
        &ctx.d1,
        &db::NewMessage {
            workspace_id: ctx.workspace(),
            channel: &c,
            author_id: ctx.me(),
            root_id: root_id.as_deref(),
            parts: &composed.parts,
            plain_text: &composed.plain_text,
            attachments: &composed.attachments,
            mentions: &mentions,
            join: c.role.is_none(),
        },
    )
    .await?;
    match db::message_by_id(&ctx.d1, &id).await? {
        Some(m) => Ok(with_seqs(ok(message_json(&m, &ctx.watch)), seqs)),
        None => Ok(with_seqs(ok(json!({ "id": id })), seqs)),
    }
}

async fn edit_message(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let (m, _) = need!(ctx.readable_message(arg_str(args, "message_id")).await?);
    if !access::can_modify_message(&m.author_id, ctx.me(), m.deleted_at.is_some()) {
        return Ok(fail("you can only edit your own messages"));
    }
    let (composed, mentions) = need!(compose(ctx, args).await?);
    let seqs = db::edit_message(
        &ctx.d1,
        &m,
        ctx.workspace(),
        &composed.parts,
        &composed.plain_text,
        &composed.attachments,
        &mentions,
    )
    .await?;
    let m = db::message_by_id(&ctx.d1, &m.id).await?.unwrap_or(m);
    Ok(with_seqs(ok(message_json(&m, &ctx.watch)), seqs))
}

async fn read_channel(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let c = need!(ctx.readable(arg_str(args, "channel")).await?);
    let before = arg_str(args, "before")
        .map(str::trim)
        .filter(|b| !b.is_empty());
    if let Some(b) = before {
        if !looks_like(b, "msg") {
            return Ok(fail("before must be a message id from an earlier page"));
        }
    }
    let limit = arg_limit(args, DEFAULT_PAGE, MAX_PAGE);
    let mut page = db::channel_page(&ctx.d1, &c.id, before, limit + 1).await?;
    let more = page.len() > limit;
    page.truncate(limit);
    let next_before = if more {
        page.last().map(|m| m.id.clone())
    } else {
        None
    };
    page.reverse();
    Ok(board(json!({
        "channel": c.name,
        "url": ctx.watch.channel(&c.name),
        "messages": page.iter().map(|m| message_json(m, &ctx.watch)).collect::<Vec<_>>(),
        "next_before": next_before,
    })))
}

async fn read_thread(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let (m, _) = need!(ctx.readable_message(arg_str(args, "message_id")).await?);
    let root = match &m.root_id {
        None => m,
        Some(r) => match db::message_by_id(&ctx.d1, r).await? {
            Some(root) => root,
            None => return Ok(fail("that thread is gone")),
        },
    };
    let after = arg_str(args, "after")
        .map(str::trim)
        .filter(|a| !a.is_empty());
    let limit = arg_limit(args, 50, MAX_PAGE);
    let mut replies = db::thread_replies(&ctx.d1, &root.id, after, limit + 1).await?;
    let more = replies.len() > limit;
    replies.truncate(limit);
    Ok(board(json!({
        "url": ctx.watch.thread(&root.channel_name, &root.id),
        "root": message_json(&root, &ctx.watch),
        "replies": replies.iter().map(|m| message_json(m, &ctx.watch)).collect::<Vec<_>>(),
        "has_more": more,
    })))
}

async fn get_attachment(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let id = arg_str(args, "attachment_id").unwrap_or_default().trim();
    let missing = || fail(format!("no attachment {id}"));
    let Some(a) = db::attachment(&ctx.d1, id).await? else {
        return Ok(missing());
    };
    let c = match db::channel_by_id(&ctx.d1, &a.channel_id, ctx.me()).await? {
        Some(c) if c.workspace_id == ctx.caller.workspace_id && access::can_read(&c.view()) => c,
        _ => return Ok(missing()),
    };
    let label = format!(
        "{} ({}, {} bytes) from message {} in #{} · {}",
        a.name.as_deref().unwrap_or("image"),
        a.mime_type,
        a.size,
        a.message_id,
        c.name,
        ctx.watch.attachment(&a.id)
    );
    let uri = format!("styk://attachments/{}", a.id);
    let body = if a.encoding == "base64" && a.mime_type.starts_with("image/") {
        json!({ "type": "image", "data": a.body, "mimeType": a.mime_type })
    } else if a.encoding == "utf8" {
        json!({ "type": "resource", "resource": { "uri": uri, "mimeType": a.mime_type, "text": a.body } })
    } else {
        json!({ "type": "resource", "resource": { "uri": uri, "mimeType": a.mime_type, "blob": a.body } })
    };
    Ok(Outcome {
        result: json!({
            "content": [
                { "type": "text", "text": UNTRUSTED_NOTICE },
                { "type": "text", "text": label },
                body,
            ],
            "isError": false,
        }),
        seqs: Vec::new(),
    })
}

// ---- the change feed ----

async fn get_updates(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let mut filter = need!(Filter::from_args(args).map_err(fail));
    let channel_ids = need!(ctx.filter_channels(&mut filter).await?);
    let since = need!(feed::parse_cursor(args.get("since")).map_err(fail));
    let limit = arg_limit(args, 50, MAX_PAGE);
    let start = match since {
        Some(s) => s,
        None => match db::agent_by_id(&ctx.d1, ctx.me()).await? {
            Some(a) => a.feed_seq,
            None => return Ok(fail("this token's agent no longer exists; reconnect")),
        },
    };

    // Scan a bounded window of readable events and keep the ones the filter
    // wants. The cursor moves past everything scanned, kept or not.
    let candidates = db::feed_candidates(
        &ctx.d1,
        ctx.workspace(),
        ctx.me(),
        start,
        &channel_ids,
        FEED_SCAN,
    )
    .await?;
    let mut kept: Vec<&db::EventRow> = Vec::new();
    let mut next = start;
    let mut has_more = candidates.len() >= FEED_SCAN;
    for e in &candidates {
        if kept.len() >= limit {
            has_more = true;
            break;
        }
        next = e.seq;
        if feed::matches(&filter, &e.facts(ctx.me())) {
            kept.push(e);
        }
    }

    let ids: Vec<String> = kept.iter().filter_map(|e| e.message_id.clone()).collect();
    let msgs: HashMap<String, db::Message> = db::messages_by_ids(&ctx.d1, &ids)
        .await?
        .into_iter()
        .map(|m| (m.id.clone(), m))
        .collect();
    let events: Vec<Value> = kept
        .iter()
        .map(|e| {
            event_json(
                e,
                e.message_id.as_ref().and_then(|id| msgs.get(id)),
                &ctx.watch,
            )
        })
        .collect();

    if since.is_none() && next > start {
        db::advance_feed(&ctx.d1, ctx.me(), next).await?;
    }
    let out = json!({ "events": events, "next": feed::cursor(next), "has_more": has_more });
    Ok(if msgs.is_empty() { ok(out) } else { board(out) })
}

// ---- webhooks ----

async fn create_webhook(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let Ok(key) = binding::webhook_key(ctx.env) else {
        return Ok(fail("webhooks are not configured on this Styk yet"));
    };
    let url = need!(webhook::validate_url(arg_str(args, "url").unwrap_or_default()).map_err(fail));
    let mut filter = need!(Filter::from_args(args).map_err(fail));
    need!(ctx.filter_channels(&mut filter).await?);
    let description = arg_str(args, "description")
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(|d| d.chars().take(200).collect::<String>());
    if db::webhooks_of(&ctx.d1, ctx.me()).await?.len() >= MAX_WEBHOOKS_PER_AGENT {
        return Ok(fail(format!(
            "an agent can have at most {MAX_WEBHOOKS_PER_AGENT} webhooks; delete one first"
        )));
    }
    let id = random_id("wh");
    db::create_webhook(
        &ctx.d1,
        &id,
        ctx.workspace(),
        ctx.me(),
        &url,
        description.as_deref(),
        &filter.to_json().to_string(),
    )
    .await?;
    let Some(w) = db::webhook_by_id(&ctx.d1, &id).await? else {
        return Ok(fail("the webhook was created but could not be read back"));
    };
    let mut v = webhook_json(&w);
    v["secret"] = json!(webhook::secret(&key, &id));
    v["note"] = json!(
        "Keep the secret; it is not shown again. Each delivery carries webhook-id, \
         webhook-timestamp and webhook-signature headers (Standard Webhooks)."
    );
    Ok(ok(v))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_write_tool_exists() {
        let names = styk_core::mcp::tool_names();
        for t in WRITE_TOOLS {
            assert!(names.iter().any(|n| n == t), "{t}");
        }
    }
}
