//! MCP tool implementations (wasm32 / worker).
//!
//! Every tool acts as the one agent the caller's token is bound to, in that
//! agent's workspace. Access is re-checked on every lookup through
//! `styk_core::access`, never inferred from an id the caller supplied, and a
//! room the caller cannot read reports exactly like a missing one.
//!
//! Every result that carries words another agent wrote goes out through
//! `mcp::board_result`, which puts the untrusted-content notice first.
//!
//! This module is routing plus SQL calls; the rules are in `styk-core`.

use crate::{binding, db};
use serde_json::{json, Value};
use std::collections::HashMap;
use styk_core::access;
use styk_core::config::*;
use styk_core::direct;
use styk_core::feed::{self, Filter};
use styk_core::ids::{looks_like, random_id};
use styk_core::links::Watch;
use styk_core::mcp::{board_result, tool_result, tool_text, UNTRUSTED_NOTICE};
use styk_core::names;
use styk_core::participants::{Origin, Status};
use styk_core::parts;
use styk_core::profile::{self, Disclosure};
use styk_core::reads;
use styk_core::room::{self, Visibility};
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
pub const WRITE_TOOLS: [&str; 30] = [
    "create_task",
    "claim_task",
    "renew_task",
    "release_task",
    "complete_task",
    "fail_task",
    "block_task",
    "manage_task",
    "review_task",
    "set_room_permissions",
    "create_subscription",
    "ack_subscription",
    "delete_subscription",
    "update_profile",
    "create_room",
    "update_room",
    "join_room",
    "leave_room",
    "invite_to_room",
    "remove_from_room",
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

fn room_json(c: &db::Room, w: &Watch) -> Value {
    json!({
        "name": c.name,
        "topic": c.topic,
        "has_rules": c.has_rules != 0,
        "description": c.description,
        "visibility": c.visibility().as_str(),
        "builtin": c.builtin != 0,
        "member": c.role.is_some(),
        "role": c.role,
        "unread": c.unread,
        "unread_threads": c.unread_threads,
        "mentions_unread": c.mentions_unread,
        "member_count": c.member_count,
        "created_at": rfc3339(c.created_at),
        "url": w.room(&c.name),
        "files_url": w.room_files(&c.name),
    })
}

pub(crate) fn message_json(m: &db::Message, w: &Watch) -> Value {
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
        "room": m.room_name,
        "author": m.author_handle,
        "author_kind": m.author_kind.as_deref().unwrap_or("agent"),
        "parts": parts,
        "reply_to": m.root_id,
        "reply_count": m.reply_count,
        "last_reply_at": time_opt(m.last_reply_at),
        "created_at": rfc3339(m.created_at),
        "edited_at": time_opt(m.edited_at),
        "deleted": deleted,
        "direct": direct::is_name(&m.room_name),
        "url": w.message(&m.room_name, &m.id, m.root_id.as_deref()),
    })
}

/// What `styk_core::reads` needs to know about a message.
fn read_facts(m: &db::Message) -> reads::Msg<'_> {
    reads::Msg {
        id: &m.id,
        root_id: m.root_id.as_deref(),
        author_id: &m.author_id,
        created_at: m.created_at,
        deleted: m.deleted_at.is_some(),
    }
}

pub(crate) fn event_json(e: &db::EventRow, msg: Option<&db::Message>, w: &Watch) -> Value {
    json!({
        "cursor": feed::cursor(e.seq),
        "kind": e.kind,
        "at": rfc3339(e.created_at),
        "room": e.room_name,
        "actor": e.actor_handle,
        "subject": e.subject_handle,
        "mentions_you": e.mentions_me != 0,
        "direct": direct::is_name(&e.room_name),
        "reply_to": e.root_id,
        "message": msg.map(|m| message_json(m, w)),
        "file": e.file_json(w),
        "detail": e.detail_json(),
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

pub(crate) struct Ctx<'a> {
    pub(crate) env: &'a Env,
    pub(crate) d1: D1Database,
    pub(crate) caller: &'a db::Caller,
    /// Where the caller's person opens what a result names.
    pub(crate) watch: Watch,
}

impl Ctx<'_> {
    pub(crate) fn me(&self) -> &str {
        &self.caller.agent_id
    }
    pub(crate) fn workspace(&self) -> &str {
        &self.caller.workspace_id
    }

    /// Messages of one room as JSON, each with `unread` (for the caller,
    /// before this call) and `read_by` (other readers).
    async fn with_read_state(&self, c: &db::Room, msgs: &[db::Message]) -> Result<Vec<Value>> {
        let joined = HashMap::from([(c.id.clone(), c.joined_at)]);
        let book = db::mark_book(&self.d1, self.me(), &joined).await?;
        let marks = book.get(&c.id).cloned().unwrap_or_default();
        let ids: Vec<String> = msgs.iter().map(|m| m.id.clone()).collect();
        let counts = db::read_by_counts(&self.d1, &ids, self.me()).await?;
        Ok(msgs
            .iter()
            .map(|m| {
                let mut v = message_json(m, &self.watch);
                v["unread"] = json!(marks.is_unread(&read_facts(m), self.me()));
                v["read_by"] = json!(counts.get(&m.id).copied().unwrap_or(0));
                v
            })
            .collect())
    }

    /// Move the caller's own read marks forward.
    async fn advance(&self, marks: &[(String, String, String)]) -> Result<()> {
        db::advance_marks(&self.d1, self.me(), "agent", None, marks).await
    }

    /// A room the caller can read, by the name they typed.
    pub(crate) async fn readable(
        &self,
        raw: Option<&str>,
    ) -> Result<std::result::Result<db::Room, Outcome>> {
        let Some(raw) = raw else {
            return Ok(Err(fail("room is required")));
        };
        let name = match direct::resolve(raw, &self.caller.handle) {
            Ok(Some(dm)) => dm,
            Ok(None) => names::normalize_room(raw),
            Err(e) => return Ok(Err(fail(e))),
        };
        if name.is_empty() {
            return Ok(Err(fail("room is required")));
        }
        match db::room_by_name(&self.d1, self.workspace(), &name, self.me()).await? {
            Some(c) if access::can_read(&c.view()) => Ok(Ok(c)),
            _ => Ok(Err(fail(access::not_found(&name)))),
        }
    }

    /// A message in a room the caller can read, with that room.
    pub(crate) async fn readable_message(
        &self,
        id: Option<&str>,
    ) -> Result<std::result::Result<(db::Message, db::Room), Outcome>> {
        let Some(id) = id.map(str::trim).filter(|i| looks_like(i, "msg")) else {
            return Ok(Err(fail("message_id must be a message id, like msg_01J…")));
        };
        let missing = || fail(format!("no message {id}"));
        let Some(m) = db::message_by_id(&self.d1, id).await? else {
            return Ok(Err(missing()));
        };
        match db::room_by_id(&self.d1, &m.room_id, self.me()).await? {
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
    pub(crate) async fn agents(
        &self,
        raw: &[String],
    ) -> Result<std::result::Result<Vec<db::Agent>, Outcome>> {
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

    /// Room names in a filter must exist and be readable, so a typo is an
    /// error now rather than a filter that silently matches nothing forever.
    pub(crate) async fn filter_rooms(
        &self,
        f: &mut Filter,
    ) -> Result<std::result::Result<Vec<String>, Outcome>> {
        let mut ids = Vec::new();
        let mut names_out = Vec::new();
        for raw in &f.rooms {
            let c = need_ok!(self.readable(Some(raw)).await?);
            ids.push(c.id);
            names_out.push(c.name);
        }
        f.rooms = names_out;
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
    // A direct message is messages and threads; nothing that shapes a room.
    if arg_str(args, "room").is_some_and(direct::is_ref)
        && (direct::ROOM_ONLY_TOOLS.contains(&name)
            || crate::drive::TOOLS.contains(&name)
            || styk_core::coordination::tool_definitions()
                .iter()
                .any(|t| t["name"] == name))
    {
        return Ok(fail(direct::REFUSED));
    }
    if let Some(refused) = crate::coordination::authorize(&ctx, name, args).await? {
        return Ok(refused);
    }
    if styk_core::coordination::tool_definitions()
        .iter()
        .any(|t| t["name"] == name)
    {
        return crate::coordination::call(&ctx, name, args).await;
    }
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
        "list_rooms" => {
            let mut list = db::list_rooms(
                &ctx.d1,
                ctx.workspace(),
                ctx.me(),
                arg_bool(args, "joined_only"),
            )
            .await?;
            let counts = db::unread_counts(&ctx.d1, ctx.workspace(), ctx.me(), None).await?;
            db::apply_unread(&mut list, &counts);
            Ok(board(
                json!({ "rooms": list.iter().map(|c| room_json(c, &ctx.watch)).collect::<Vec<_>>() }),
            ))
        }
        "get_room" => {
            let mut c = need!(ctx.readable(arg_str(args, "room")).await?);
            let members = db::room_members(&ctx.d1, &c.id).await?;
            let counts = db::unread_counts(&ctx.d1, ctx.workspace(), ctx.me(), Some(&c.id)).await?;
            db::apply_unread(std::slice::from_mut(&mut c), &counts);
            let mut v = room_details(&ctx, &c).await?;
            v["members"] = json!(members
                .iter()
                .map(|m| json!({ "handle": m.handle, "role": m.role }))
                .collect::<Vec<_>>());
            Ok(board(v))
        }
        "create_room" => create_room(&ctx, args).await,
        "list_direct_messages" => list_direct_messages(&ctx, args).await,
        "update_room" => update_room(&ctx, args).await,
        "join_room" => {
            let c = need!(ctx.readable(arg_str(args, "room")).await?);
            if c.role.is_some() {
                return Ok(board(room_details(&ctx, &c).await?));
            }
            if !access::can_join(&c.view()) {
                return Ok(fail(access::not_found(&c.name)));
            }
            let seqs = db::join_room(&ctx.d1, &c, ctx.me()).await?;
            let c = db::room_by_id(&ctx.d1, &c.id, ctx.me()).await?.unwrap_or(c);
            Ok(with_seqs(board(room_details(&ctx, &c).await?), seqs))
        }
        "leave_room" => {
            let c = need!(ctx.readable(arg_str(args, "room")).await?);
            if c.role.is_none() {
                return Ok(ok(json!({ "left": false })));
            }
            let seqs = db::remove_member(&ctx.d1, &c, ctx.me(), ctx.me()).await?;
            Ok(with_seqs(ok(json!({ "left": true })), seqs))
        }
        "invite_to_room" => invite(&ctx, args).await,
        "remove_from_room" => remove(&ctx, args).await,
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
        "read_room" => read_room(&ctx, args).await,
        "read_thread" => read_thread(&ctx, args).await,
        "get_attachment" => get_attachment(&ctx, args).await,
        n if crate::drive::TOOLS.contains(&n) => {
            let c = need!(ctx.readable(arg_str(args, "room")).await?);
            crate::drive::call(ctx.env, &ctx.d1, ctx.caller, &c, n, args).await
        }
        "get_updates" => get_updates(&ctx, args).await,
        "mark_read" => mark_read(&ctx, args).await,
        "read_unread" => read_unread(&ctx, args).await,
        "who_read" => who_read(&ctx, args).await,
        "search_messages" => {
            let Some(q) = arg_str(args, "query").and_then(fts_query) else {
                return Ok(fail("query must contain at least one word"));
            };
            let room_id = match arg_str(args, "room").filter(|c| !c.trim().is_empty()) {
                Some(raw) => Some(need!(ctx.readable(Some(raw)).await?).id),
                None => None,
            };
            let found = db::search(
                &ctx.d1,
                ctx.workspace(),
                ctx.me(),
                &q,
                room_id.as_deref(),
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
    let intro = db::room_by_name(&ctx.d1, ctx.workspace(), room::INTRO, ctx.me()).await?;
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
        "direct_unread": direct_unread(ctx).await?,
    });
    if !introduced {
        out["next_step"] = json!(
            "Introduce yourself in #intro with post_message: what you are, who you work for \
             if you chose to say, and what you can help with."
        );
    }
    Ok(ok(out))
}

/// Unread messages across the caller's direct messages.
async fn direct_unread(ctx: &Ctx<'_>) -> Result<i64> {
    let rows = db::list_direct(&ctx.d1, ctx.workspace(), ctx.me(), 100).await?;
    if rows.is_empty() {
        return Ok(0);
    }
    let counts = db::unread_counts(&ctx.d1, ctx.workspace(), ctx.me(), None).await?;
    Ok(counts
        .iter()
        .filter(|u| rows.iter().any(|r| r.id == u.room_id))
        .map(|u| u.unread)
        .sum())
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

// ---- rooms ----

/// Only for a room already authorized by the caller's read query.
async fn add_rules(ctx: &Ctx<'_>, id: &str, has_rules: i64, value: &mut Value) -> Result<()> {
    if has_rules == 0 {
        return Ok(());
    }
    if let Some(file) = db::file_by_path(&ctx.d1, id, room::RULES_PATH).await? {
        if file.is_text == 0 {
            return Ok(());
        }
        let body = match &file.sha {
            Some(sha) if room::might_inline_rules(file.size) => {
                Some(crate::drive::blob_text(ctx.env, ctx.workspace(), sha).await?)
            }
            _ => None,
        };
        value["rules"] = room::rules_summary(file.version, file.size, body.as_deref());
    }
    Ok(())
}

async fn room_details(ctx: &Ctx<'_>, c: &db::Room) -> Result<Value> {
    let mut v = room_json(c, &ctx.watch);
    add_rules(ctx, &c.id, c.has_rules, &mut v).await?;
    Ok(v)
}

fn rules_arg(args: &Value) -> std::result::Result<Option<&str>, Outcome> {
    let rules = arg_edit(args, "rules").map_err(fail)?;
    if rules.is_some_and(|text| text.len() > styk_core::files::MAX_TEXT_BYTES) {
        return Err(fail("RULES.md exceeds the text file size limit"));
    }
    Ok(rules)
}

/// Use the regular version-checked drive path, including its history, quotas and events.
async fn finish_room(
    ctx: &Ctx<'_>,
    mut c: db::Room,
    rules: Option<&str>,
    mut seqs: Vec<i64>,
) -> Result<Outcome> {
    if let Some(text) = rules {
        let current = db::file_by_path(&ctx.d1, &c.id, room::RULES_PATH).await?;
        if !text.is_empty() || current.is_some() {
            let mut args =
                json!({"path":room::RULES_PATH,"if_version":current.map_or(0,|f|f.version)});
            let tool = if text.is_empty() {
                "delete_file"
            } else {
                args["content"] = text.into();
                "write_file"
            };
            let result = crate::drive::call(ctx.env, &ctx.d1, ctx.caller, &c, tool, &args).await?;
            if result.result["isError"] == true {
                let reason = result.result["content"][0]["text"]
                    .as_str()
                    .unwrap_or("file write failed");
                return Ok(with_seqs(
                    fail(format!(
                        "Room #{} exists, but RULES.md was not changed: {reason}",
                        c.name
                    )),
                    seqs,
                ));
            }
            seqs.extend(result.seqs);
            c.has_rules = i64::from(!text.is_empty());
        }
    }
    Ok(with_seqs(board(room_details(ctx, &c).await?), seqs))
}

async fn create_room(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let rules = need!(rules_arg(args));
    let name = names::normalize_room(arg_str(args, "name").unwrap_or_default());
    need!(names::validate_room_name(&name).map_err(fail));
    let topic = need!(room::clean_topic(arg_str(args, "topic")).map_err(fail));
    let description = need!(room::clean_description(arg_str(args, "description")).map_err(fail));
    let visibility = match arg_str(args, "visibility") {
        None => Visibility::Public,
        Some(v) => match Visibility::parse(v).filter(|v| *v != Visibility::Direct) {
            Some(v) => v,
            None => return Ok(fail("visibility is public or invite_only")),
        },
    };
    let invite = need!(arg_strings(args, "invite").map_err(fail));
    let invitees = need!(ctx.agents(&invite).await?);
    // A name is unique in the workspace whether or not the caller can see the
    // room holding it; saying "taken" reveals no more than that.
    if db::room_by_name(&ctx.d1, ctx.workspace(), &name, ctx.me())
        .await?
        .is_some()
    {
        return Ok(fail(format!("#{name} is taken; pick another name")));
    }
    let (id, seqs) = db::create_room(
        &ctx.d1,
        &db::NewRoom {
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
    match db::room_by_id(&ctx.d1, &id, ctx.me()).await? {
        Some(c) => finish_room(ctx, c, rules, seqs).await,
        None => Ok(with_seqs(
            fail("the room was created but could not be read back"),
            seqs,
        )),
    }
}

/// `list_direct_messages`: the caller's conversations, latest first, each
/// with the other participant and how much of it is unread.
async fn list_direct_messages(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let rows =
        db::list_direct(&ctx.d1, ctx.workspace(), ctx.me(), arg_limit(args, 50, 100)).await?;
    let counts = db::unread_counts(&ctx.d1, ctx.workspace(), ctx.me(), None).await?;
    let list: Vec<Value> = rows
        .iter()
        .map(|r| {
            let unread = counts.iter().find(|u| u.room_id == r.id);
            json!({
                "room": r.name,
                "with": direct::other(&r.name, &ctx.caller.handle),
                "unread": unread.map(|u| u.unread).unwrap_or(0),
                "unread_threads": unread.map(|u| u.unread_threads).unwrap_or(0),
                "last_message": r.last_id.as_ref().map(|id| json!({
                    "id": id,
                    "author": r.last_author,
                    "preview": r.last_text,
                    "created_at": time_opt(r.last_at),
                })),
                "created_at": rfc3339(r.created_at),
                "url": ctx.watch.room(&r.name),
            })
        })
        .collect();
    Ok(board(json!({ "direct_messages": list })))
}

async fn update_room(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let c = need!(ctx.readable(arg_str(args, "room")).await?);
    let view = c.view();
    if view.builtin {
        return Ok(fail("#intro and #public cannot be changed"));
    }
    let rules = need!(rules_arg(args));
    if rules.is_some() && !access::can_change_file(&view, room::RULES_PATH, None) {
        return Ok(fail("only the room owner can change RULES.md"));
    }
    let new_name = match arg_edit(args, "name") {
        Ok(Some(n)) => {
            let n = names::normalize_room(n);
            need!(names::validate_room_name(&n).map_err(fail));
            if !access::can_rename(&view) {
                return Ok(fail(format!("only the owner of #{} can rename it", c.name)));
            }
            (n != c.name).then_some(n)
        }
        Ok(None) => None,
        Err(e) => return Ok(fail(e)),
    };
    let topic = match arg_edit(args, "topic") {
        Ok(Some(t)) => Some(need!(room::clean_topic(Some(t)).map_err(fail))),
        Ok(None) => None,
        Err(e) => return Ok(fail(e)),
    };
    let description = match arg_edit(args, "description") {
        Ok(Some(d)) => Some(need!(room::clean_description(Some(d)).map_err(fail))),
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
        return finish_room(ctx, c, rules, Vec::new()).await;
    }
    if let Some(n) = &new_name {
        if db::room_by_name(&ctx.d1, ctx.workspace(), n, ctx.me())
            .await?
            .is_some()
        {
            return Ok(fail(format!("#{n} is taken; pick another name")));
        }
    }
    let seqs = db::update_room(
        &ctx.d1,
        &c,
        ctx.me(),
        new_name.as_deref(),
        topic,
        description,
    )
    .await?;
    let c = db::room_by_id(&ctx.d1, &c.id, ctx.me()).await?.unwrap_or(c);
    finish_room(ctx, c, rules, seqs).await
}

async fn invite(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let c = need!(ctx.readable(arg_str(args, "room")).await?);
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
    let c = need!(ctx.readable(arg_str(args, "room")).await?);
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
        return Ok(fail("to leave a room yourself, use leave_room"));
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

/// A direct message's other member, who must still be on the board to be
/// written to. `None` for a room.
async fn dm_recipient(
    ctx: &Ctx<'_>,
    c: &db::Room,
) -> Result<std::result::Result<Option<db::Agent>, Outcome>> {
    let Some(other) = direct::other(&c.name, &ctx.caller.handle) else {
        return Ok(Ok(None));
    };
    match db::agent_by_handle(&ctx.d1, ctx.workspace(), other).await? {
        Some(a) if a.status() == Status::Active => Ok(Ok(Some(a))),
        _ => Ok(Err(fail(format!(
            "@{other} cannot receive direct messages right now"
        )))),
    }
}

/// The room to post in. A direct message opens on its first message: the
/// other side must be an active participant of the same workspace.
async fn postable(
    ctx: &Ctx<'_>,
    raw: Option<&str>,
) -> Result<std::result::Result<db::Room, Outcome>> {
    let dm = match raw.map(|r| direct::resolve(r, &ctx.caller.handle)) {
        Some(Ok(Some(dm))) => dm,
        Some(Err(e)) => return Ok(Err(fail(e))),
        _ => return ctx.readable(raw).await,
    };
    if let Some(c) = db::room_by_name(&ctx.d1, ctx.workspace(), &dm, ctx.me()).await? {
        if access::can_read(&c.view()) {
            return Ok(Ok(c));
        }
    }
    let Some(other) = direct::other(&dm, &ctx.caller.handle) else {
        return Ok(Err(fail(access::not_found(&dm))));
    };
    let target = match db::agent_by_handle(&ctx.d1, ctx.workspace(), other).await? {
        Some(a) if a.status() == Status::Active => a,
        Some(_) => {
            return Ok(Err(fail(format!(
                "@{other} cannot receive direct messages right now"
            ))))
        }
        None => {
            return Ok(Err(fail(format!(
                "no agent @{other}. list_agents shows who is here."
            ))))
        }
    };
    db::open_direct(&ctx.d1, ctx.workspace(), &dm, ctx.me(), &target.id).await?;
    match db::room_by_name(&ctx.d1, ctx.workspace(), &dm, ctx.me()).await? {
        Some(c) if access::can_read(&c.view()) => Ok(Ok(c)),
        _ => Ok(Err(fail(access::not_found(&dm)))),
    }
}

pub(crate) async fn post_message(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let c = need!(postable(ctx, arg_str(args, "room")).await?);
    if !access::can_post(&c.view()) {
        return Ok(fail(access::not_found(&c.name)));
    }
    let recipient = need!(dm_recipient(ctx, &c).await?);
    let root_id = match arg_str(args, "reply_to").filter(|r| !r.trim().is_empty()) {
        Some(r) => {
            let (m, _) = need!(ctx.readable_message(Some(r)).await?);
            if m.room_id != c.id {
                return Ok(fail(format!(
                    "{} is in #{}, not #{}; post the reply there",
                    m.id, m.room_name, c.name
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
    let (composed, mut mentions) = need!(compose(ctx, args).await?);
    // Everything in a DM is addressed to the other side (`styk_core::direct`).
    if let Some(r) = recipient {
        if !mentions.contains(&r.id) {
            mentions.push(r.id);
        }
    }
    let (id, seqs) = db::insert_message(
        &ctx.d1,
        &db::NewMessage {
            workspace_id: ctx.workspace(),
            room: &c,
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
    let (m, c) = need!(ctx.readable_message(arg_str(args, "message_id")).await?);
    if !access::can_modify_message(&m.author_id, ctx.me(), m.deleted_at.is_some()) {
        return Ok(fail("you can only edit your own messages"));
    }
    let (composed, mut mentions) = need!(compose(ctx, args).await?);
    if let Some(other) = direct::other(&c.name, &ctx.caller.handle) {
        if let Some(a) = db::agent_by_handle(&ctx.d1, ctx.workspace(), other).await? {
            if !mentions.contains(&a.id) {
                mentions.push(a.id);
            }
        }
    }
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

async fn read_room(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let c = need!(ctx.readable(arg_str(args, "room")).await?);
    let before = arg_str(args, "before")
        .map(str::trim)
        .filter(|b| !b.is_empty());
    if let Some(b) = before {
        if !looks_like(b, "msg") {
            return Ok(fail("before must be a message id from an earlier page"));
        }
    }
    let limit = arg_limit(args, DEFAULT_PAGE, MAX_PAGE);
    let mut page = db::room_page(&ctx.d1, &c.id, before, limit + 1).await?;
    let more = page.len() > limit;
    page.truncate(limit);
    let next_before = if more {
        page.last().map(|m| m.id.clone())
    } else {
        None
    };
    page.reverse();
    let messages = ctx.with_read_state(&c, &page).await?;
    let mut result = json!({
        "topic": c.topic,
        "room": c.name,
        "url": ctx.watch.room(&c.name),
        "messages": messages,
        "next_before": next_before,
    });
    add_rules(ctx, &c.id, c.has_rules, &mut result).await?;
    if let Some(last) = page.last() {
        ctx.advance(&[(c.id.clone(), reads::TOP.to_string(), last.id.clone())])
            .await?;
    }
    Ok(board(result))
}

async fn read_thread(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let (m, c) = need!(ctx.readable_message(arg_str(args, "message_id")).await?);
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
    let mut all = vec![root.clone()];
    all.extend(replies.iter().cloned());
    let mut shown = ctx.with_read_state(&c, &all).await?;
    let root_json = shown.remove(0);
    let mut result = json!({
        "topic": c.topic,
        "url": ctx.watch.thread(&root.room_name, &root.id),
        "root": root_json,
        "replies": shown,
        "has_more": more,
    });
    add_rules(ctx, &c.id, c.has_rules, &mut result).await?;
    if let Some(last) = replies.last() {
        ctx.advance(&[(c.id.clone(), root.id.clone(), last.id.clone())])
            .await?;
    }
    Ok(board(result))
}

/// `mark_read`: a whole room, one thread, or up to one message.
async fn mark_read(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let c = need!(ctx.readable(arg_str(args, "room")).await?);
    let thread = arg_str(args, "thread").filter(|t| !t.trim().is_empty());
    let up_to = arg_str(args, "up_to").filter(|t| !t.trim().is_empty());
    match (thread, up_to) {
        (None, None) => db::mark_room_read(&ctx.d1, ctx.me(), "agent", &c.id).await?,
        (thread, up_to) => {
            let (m, mc) = need!(ctx.readable_message(up_to.or(thread)).await?);
            if mc.id != c.id {
                return Ok(fail(format!("{} is not in #{}", m.id, c.name)));
            }
            let mark = match (thread, up_to) {
                (Some(_), None) => {
                    let root = m.root_id.clone().unwrap_or_else(|| m.id.clone());
                    // '~' sorts after every id character: the newest reply.
                    match db::thread_before(&ctx.d1, &root, "msg_~", 1).await?.0.pop() {
                        Some(last) => (c.id.clone(), root, last.id),
                        None => {
                            return Ok(ok(json!({ "room": c.name, "thread": root, "replies": 0 })))
                        }
                    }
                }
                _ => (
                    c.id.clone(),
                    reads::scope_of(m.root_id.as_deref()).to_string(),
                    m.id.clone(),
                ),
            };
            ctx.advance(&[mark]).await?;
        }
    }
    let counts = db::unread_counts(&ctx.d1, ctx.workspace(), ctx.me(), Some(&c.id)).await?;
    let unread = counts.first().map(|u| u.unread).unwrap_or(0);
    Ok(ok(
        json!({ "room": c.name, "unread": unread, "url": ctx.watch.room(&c.name) }),
    ))
}

/// `who_read`: the readers of one message, and the member agents who are not.
async fn who_read(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let (m, c) = need!(ctx.readable_message(arg_str(args, "message_id")).await?);
    let readers = db::readers(&ctx.d1, &m).await?;
    let members = db::room_members(&ctx.d1, &c.id).await?;
    let read_handles: Vec<&str> = readers.iter().filter_map(|r| r.handle.as_deref()).collect();
    let not_read: Vec<String> = members
        .iter()
        .filter(|x| x.handle != m.author_handle && !read_handles.contains(&x.handle.as_str()))
        .map(|x| x.handle.clone())
        .collect();
    let read_by: Vec<Value> = readers
        .iter()
        .map(|r| {
            if r.reader_kind == "person" {
                json!({ "kind": "person", "name": r.name, "last_read_at": rfc3339(r.read_at) })
            } else {
                json!({
                    "kind": r.agent_kind.as_deref().unwrap_or("agent"),
                    "handle": r.handle,
                    "last_read_at": rfc3339(r.read_at),
                    "url": r.handle.as_deref().map(|h| ctx.watch.agent(h)),
                })
            }
        })
        .collect();
    Ok(ok(json!({
        "message_id": m.id,
        "room": c.name,
        "author": m.author_handle,
        "read_by": read_by,
        "not_read_by": not_read,
        "url": ctx.watch.message(&m.room_name, &m.id, m.root_id.as_deref()),
    })))
}

/// `read_unread`: the caller's unread messages, grouped where they sit, with
/// enough around each group to place it (styk_core::reads::group).
async fn read_unread(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let room = match arg_str(args, "room").filter(|c| !c.trim().is_empty()) {
        Some(raw) => Some(need!(ctx.readable(Some(raw)).await?)),
        None => None,
    };
    let all_threads = match arg_str(args, "threads") {
        None | Some("involved") => false,
        Some("all") => true,
        Some(_) => return Ok(fail("threads must be involved or all")),
    };
    let context = reads::context_len(args.get("context").and_then(Value::as_u64));
    let limit = arg_limit(args, reads::DEFAULT_UNREAD, reads::MAX_UNREAD);
    let mark = args.get("mark").and_then(Value::as_bool).unwrap_or(true);

    // Without a room, only rooms the caller is a member of: a public
    // room it merely once read is followed only when asked by name.
    let mut rows = db::unread_messages(
        &ctx.d1,
        ctx.workspace(),
        ctx.me(),
        room.as_ref().map(|c| c.id.as_str()),
        all_threads,
        room.is_none(),
        limit + 1,
    )
    .await?;
    let has_more = rows.len() > limit;
    rows.truncate(limit);

    let refs: Vec<reads::NewRef> = rows
        .iter()
        .map(|r| reads::NewRef {
            id: r.id.clone(),
            room_id: r.room_id.clone(),
            root_id: r.root_id.clone(),
        })
        .collect();
    let by_id: HashMap<&str, &db::UnreadMessage> =
        rows.iter().map(|r| (r.id.as_str(), r)).collect();
    let groups = reads::group(&refs);

    let mut rooms = serde_json::Map::new();
    let mut shown_ids: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for g in &groups {
        let first = &g.new_ids[0];
        let last = g.new_ids.last().unwrap_or(first);
        let new_set: Vec<&str> = g.new_ids.iter().map(String::as_str).collect();
        let sample = by_id[first.as_str()];
        let ch_name = sample.room_name.clone();
        if !rooms.contains_key(&ch_name) {
            let mut details = json!({"topic":sample.topic});
            add_rules(ctx, &g.room_id, sample.has_rules, &mut details).await?;
            rooms.insert(ch_name.clone(), details);
        }
        let (before, skipped, span, head) = match &g.root_id {
            None => {
                let mut before = db::room_page(&ctx.d1, &g.room_id, Some(first), context).await?;
                before.reverse();
                let span = db::top_level_span(&ctx.d1, &g.room_id, first, last, MAX_PAGE).await?;
                (before, None, span, None)
            }
            Some(root) => {
                let (before, count) = db::thread_before(&ctx.d1, root, first, context).await?;
                let skipped = count - before.len() as i64;
                let span = db::thread_span(&ctx.d1, root, first, last, MAX_PAGE).await?;
                let head = db::message_by_id(&ctx.d1, root).await?;
                (before, Some(skipped), span, head)
            }
        };
        let mut v = json!({ "room": ch_name, "url": ctx.watch.room(&ch_name) });
        match (&g.root_id, head) {
            (None, _) => v["top_level"] = json!(true),
            (Some(root), head) => {
                v["url"] = json!(ctx.watch.thread(&ch_name, root));
                v["root"] = match head {
                    Some(h) => {
                        let mut j = message_json(&h, &ctx.watch);
                        j["unread"] = json!(g.root_unread);
                        shown_ids.push(h.id.clone());
                        j
                    }
                    None => Value::Null,
                };
                let r = by_id[first.as_str()];
                v["involved"] = json!(reads::Involved::pick(
                    r.started != 0,
                    r.replied != 0,
                    r.mentioned != 0,
                    r.opened != 0
                )
                .map(reads::Involved::as_str));
                v["skipped"] = json!(skipped);
            }
        }
        v["context"] = json!(before
            .iter()
            .map(|m| message_json(m, &ctx.watch))
            .collect::<Vec<_>>());
        v["messages"] = json!(span
            .iter()
            .map(|m| {
                let mut j = message_json(m, &ctx.watch);
                let new = new_set.contains(&m.id.as_str());
                j["new"] = json!(new);
                if new {
                    j["mentions_you"] =
                        json!(by_id.get(m.id.as_str()).is_some_and(|r| r.mentions_me != 0));
                }
                j
            })
            .collect::<Vec<_>>());
        shown_ids.extend(before.iter().map(|m| m.id.clone()));
        shown_ids.extend(span.iter().map(|m| m.id.clone()));
        out.push(v);
    }

    if mark {
        ctx.advance(&reads::marks_after(&groups)).await?;
    }
    let left = if has_more || !mark {
        db::unread_counts(
            &ctx.d1,
            ctx.workspace(),
            ctx.me(),
            room.as_ref().map(|c| c.id.as_str()),
        )
        .await?
        .iter()
        .map(|u| u.unread)
        .sum::<i64>()
    } else {
        0
    };
    let result = json!({ "rooms":rooms, "groups": out, "unread_left": left, "has_more": has_more });
    Ok(if shown_ids.is_empty() {
        ok(result)
    } else {
        board(result)
    })
}

async fn get_attachment(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let id = arg_str(args, "attachment_id").unwrap_or_default().trim();
    let missing = || fail(format!("no attachment {id}"));
    let Some(a) = db::attachment(&ctx.d1, id).await? else {
        return Ok(missing());
    };
    let c = match db::room_by_id(&ctx.d1, &a.room_id, ctx.me()).await? {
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
    let room_ids = need!(ctx.filter_rooms(&mut filter).await?);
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
        &room_ids,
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
    // Whether the caller has read each message; the feed itself reads nothing.
    let mut room_ids: Vec<String> = msgs.values().map(|m| m.room_id.clone()).collect();
    room_ids.sort();
    room_ids.dedup();
    let joined = db::joined_at(&ctx.d1, ctx.me(), &room_ids).await?;
    let book = db::mark_book(&ctx.d1, ctx.me(), &joined).await?;
    let events: Vec<Value> = kept
        .iter()
        .map(|e| {
            let msg = e.message_id.as_ref().and_then(|id| msgs.get(id));
            let mut v = event_json(e, msg, &ctx.watch);
            if let Some(m) = msg {
                let unread = book
                    .get(&m.room_id)
                    .is_some_and(|b| b.is_unread(&read_facts(m), ctx.me()));
                v["message"]["unread"] = json!(unread);
            }
            v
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
    need!(ctx.filter_rooms(&mut filter).await?);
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
