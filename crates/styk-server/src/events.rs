//! MCP Events over the Worker (wasm32): `events/list`, `events/poll`, the
//! `events/stream` push stream, and webhook `events/subscribe` with its queue
//! and delivery. The rules (event types, arguments, cursors, TTLs, secrets,
//! wire shapes) live in `styk_core::events`.
//!
//! Decision (push): a stream is held by the Worker itself, bounded to a
//! minute, checking D1 every two seconds and re-checking the token and the
//! operator's admission on every tick; the client reconnects with its cursor,
//! which the draft already requires. No Durable Object: Visti serves its MCP
//! feedback stream the same way on the same account, and the event log is the
//! seam a per-workspace hub would plug into if two seconds ever becomes too slow.
//!
//! Decision (webhook): the queue is a D1 table beside the `create_webhook`
//! one, filled by the write that caused the event before it answers, tried in
//! `wait_until` and retried by the cron. Visibility is checked when an event
//! is queued and again when it is sent, as for webhooks.

use crate::{admit, binding, db};
use futures_util::future::{select, Either};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;
use styk_core::config::{FEED_SCAN, WEBHOOK_PREVIEW_CHARS};
use styk_core::crypto::{ct_eq, random_token};
use styk_core::events::{self as ev, EventsError, Spec};
use styk_core::links::Watch;
use styk_core::mcp::UNTRUSTED_NOTICE;
use styk_core::parts::preview;
use styk_core::time::rfc3339;
use styk_core::{access, feed, legacy, mcp_modern};
use worker::d1::D1Database;
use worker::*;

/// A callback gets this long to answer, verification included.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Why an `events/*` call did not produce a result: an answer for the client,
/// or a failure of Styk's own.
pub enum Fail {
    Rpc(EventsError),
    Worker(Error),
}

impl From<EventsError> for Fail {
    fn from(e: EventsError) -> Self {
        Fail::Rpc(e)
    }
}

impl From<Error> for Fail {
    fn from(e: Error) -> Self {
        Fail::Worker(e)
    }
}

type Out<T> = std::result::Result<T, Fail>;

/// Answer `events/list`, `events/poll`, `events/subscribe` or
/// `events/unsubscribe` with a whole JSON-RPC response.
pub async fn handle(
    env: &Env,
    caller: &db::Caller,
    method: &str,
    id: Value,
    params: &Value,
) -> Result<Value> {
    let out = match method {
        "events/list" => Ok(json!({ "events": ev::catalog() })),
        "events/poll" => poll(env, caller, params).await,
        "events/subscribe" => subscribe(env, caller, params).await,
        "events/unsubscribe" => unsubscribe(env, caller, params).await,
        _ => Err(Fail::Rpc(EventsError::invalid("not an events method"))),
    };
    match out {
        Ok(v) => Ok(styk_core::mcp::result(id, v)),
        Err(Fail::Rpc(e)) => Ok(e.response(id)),
        Err(Fail::Worker(e)) => Err(e),
    }
}

// ---- subscriptions against the board ----

/// A subscription whose room names were checked against what the agent
/// can read: an unreadable room reports exactly like a missing one.
struct Sub {
    spec: Spec,
    room_ids: Vec<String>,
}

async fn resolve(d1: &D1Database, caller: &db::Caller, params: &Value) -> Out<Sub> {
    let mut spec = ev::parse(params)?;
    if spec.legacy {
        console_log!(
            "legacy: @{} in {} subscribed to {} the old way",
            caller.handle,
            caller.workspace_slug,
            spec.wire
        );
    }
    let mut ids = Vec::new();
    let mut names = Vec::new();
    for raw in &spec.filter.rooms {
        match db::room_by_name(d1, &caller.workspace_id, raw, &caller.agent_id).await? {
            Some(c) if access::can_read(&c.view()) => {
                ids.push(c.id);
                names.push(c.name);
            }
            _ => return Err(EventsError::invalid(access::not_found(raw)).into()),
        }
    }
    spec.filter.rooms = names;
    Ok(Sub {
        spec,
        room_ids: ids,
    })
}

fn keep(spec: &Spec, e: &db::EventRow, agent_id: &str) -> bool {
    feed::matches(&spec.filter, &e.facts(agent_id))
        && ev::wants(spec, &e.kind, e.root_id.as_deref())
}

struct Batch {
    kept: Vec<db::EventRow>,
    /// Position after everything scanned, kept or not.
    next: i64,
    has_more: bool,
}

/// The same bounded scan as `get_updates`: readable events after `start`,
/// filtered in Rust.
async fn scan(
    d1: &D1Database,
    caller: &db::Caller,
    sub: &Sub,
    start: i64,
    limit: usize,
) -> Result<Batch> {
    let candidates = db::feed_candidates(
        d1,
        &caller.workspace_id,
        &caller.agent_id,
        start,
        &sub.room_ids,
        FEED_SCAN,
    )
    .await?;
    let mut has_more = candidates.len() >= FEED_SCAN;
    let mut kept = Vec::new();
    let mut next = start;
    for e in candidates {
        if kept.len() >= limit {
            has_more = true;
            break;
        }
        next = e.seq;
        if keep(&sub.spec, &e, &caller.agent_id) {
            kept.push(e);
        }
    }
    Ok(Batch {
        kept,
        next,
        has_more,
    })
}

/// The payload: the event and a preview of its message, never attachments
/// or whole texts. The agent reads the rest over MCP, where access is checked
/// again.
fn data(
    workspace: &str,
    handle: &str,
    e: &db::EventRow,
    msg: Option<&db::Message>,
    w: &Watch,
    legacy: bool,
) -> Value {
    let message = msg.map(|m| {
        let deleted = m.deleted_at.is_some();
        json!({
            "id": m.id,
            "author": m.author_handle,
            "deleted": deleted,
            "url": w.message(&m.room_name, &m.id, m.root_id.as_deref()),
            "preview": if deleted { String::new() } else { preview(&m.plain_text, WEBHOOK_PREVIEW_CHARS) },
        })
    });
    let mut v = json!({
        "workspace": workspace,
        "agent": handle,
        "kind": e.kind,
        "room": e.room_name,
        "actor": e.actor_handle,
        "subject": e.subject_handle,
        "mentions_you": e.mentions_me != 0,
        "direct": styk_core::direct::is_name(&e.room_name),
        "with": styk_core::direct::other(&e.room_name, handle),
        "reply_to": e.root_id,
        "message": message,
        "file": e.file_json(w),
        "detail": e.detail_json(),
        "url": e.url(w),
        "notice": UNTRUSTED_NOTICE,
    });
    if legacy {
        legacy::mirror(&mut v);
    }
    v
}

/// Occurrences for a batch. Push and webhook carry a cursor on each event;
/// poll carries one for the whole response.
async fn occurrences(
    env: &Env,
    d1: &D1Database,
    caller: &db::Caller,
    spec: &Spec,
    kept: &[db::EventRow],
    with_cursor: bool,
) -> Result<Vec<Value>> {
    let w = binding::watch(env, &caller.workspace_slug)?;
    let ids: Vec<String> = kept.iter().filter_map(|e| e.message_id.clone()).collect();
    let msgs: HashMap<String, db::Message> = db::messages_by_ids(d1, &ids)
        .await?
        .into_iter()
        .map(|m| (m.id.clone(), m))
        .collect();
    Ok(kept
        .iter()
        .map(|e| {
            let msg = e.message_id.as_ref().and_then(|id| msgs.get(id));
            ev::occurrence(
                spec.wire,
                e.seq,
                &rfc3339(e.created_at),
                data(
                    &caller.workspace_slug,
                    &caller.handle,
                    e,
                    msg,
                    &w,
                    spec.legacy,
                ),
                with_cursor.then_some(e.seq),
            )
        })
        .collect())
}

/// Where a replay starts for this request, and whether `maxAgeMs` skipped
/// anything. `None` cursor means now.
async fn start_at(d1: &D1Database, workspace_id: &str, params: &Value) -> Out<(i64, bool)> {
    let cursor = ev::parse_cursor(params)?;
    let max_age = ev::parse_max_age(params)?;
    let head = db::head_seq(d1, workspace_id).await?;
    let floor = match (cursor, max_age) {
        (Some(_), Some(age)) => {
            db::last_seq_before(d1, workspace_id, db::now_secs() as i64 - age).await?
        }
        _ => None,
    };
    Ok(ev::replay_start(cursor, floor, head))
}

// ---- poll ----

async fn poll(env: &Env, caller: &db::Caller, params: &Value) -> Out<Value> {
    let d1 = binding::db(env)?;
    let sub = resolve(&d1, caller, params).await?;
    let max = ev::parse_max_events(params)?;
    let starts_now = ev::parse_cursor(params)?.is_none();
    let (start, truncated) = start_at(&d1, &caller.workspace_id, params).await?;
    if starts_now {
        return Ok(json!({
            "events": [],
            "cursor": ev::cursor(start),
            "truncated": false,
            "hasMore": false,
            "nextPollMs": ev::NEXT_POLL_MS,
        }));
    }
    let batch = scan(&d1, caller, &sub, start, max).await?;
    let events = occurrences(env, &d1, caller, &sub.spec, &batch.kept, false).await?;
    Ok(json!({
        "events": events,
        "cursor": ev::cursor(batch.next),
        "truncated": truncated,
        "hasMore": batch.has_more,
        "nextPollMs": ev::NEXT_POLL_MS,
    }))
}

// ---- push ----

struct Stream {
    env: Env,
    caller: db::Caller,
    token_hash: String,
    sub: Sub,
    id: Value,
    cursor: i64,
    truncated: bool,
    tick: u32,
    done: bool,
}

/// Answer `events/stream`: a JSON-RPC error straight away when the
/// subscription is invalid, otherwise an SSE stream of notifications.
pub async fn stream(
    env: Env,
    caller: db::Caller,
    token_hash: String,
    id: Value,
    params: &Value,
) -> Result<Response> {
    let d1 = binding::db(&env)?;
    let opened = async {
        let sub = resolve(&d1, &caller, params).await?;
        let (start, truncated) = start_at(&d1, &caller.workspace_id, params).await?;
        Ok::<_, Fail>((sub, start, truncated))
    }
    .await;
    let (sub, cursor, truncated) = match opened {
        Ok(v) => v,
        Err(Fail::Rpc(e)) => {
            let origin = binding::origin(&env)?;
            return crate::http::json(&mcp_modern::response(&origin, e.response(id)));
        }
        Err(Fail::Worker(e)) => return Err(e),
    };
    let state = Stream {
        env,
        caller,
        token_hash,
        sub,
        id,
        cursor,
        truncated,
        tick: 0,
        done: false,
    };
    let body = futures_util::stream::try_unfold(state, |mut st| async move {
        if st.done {
            return Ok::<_, Error>(None);
        }
        let chunk = match tick(&mut st).await {
            Ok(c) => c,
            // A failed read is not the end of the subscription: report it on
            // the stream and try again next tick.
            Err(e) => {
                console_error!("events stream tick failed: {e}");
                ev::sse(&ev::notification(
                    "notifications/events/error",
                    json!({ "error": { "code": -32603, "message": "InternalError" } }),
                    &st.id,
                ))
            }
        };
        st.tick += 1;
        Ok(Some((chunk.into_bytes(), st)))
    });
    let headers = Headers::new();
    headers.set("content-type", "text/event-stream")?;
    headers.set("cache-control", "no-store")?;
    Ok(Response::from_stream(body)?.with_headers(headers))
}

/// One tick of a push stream: what to send now.
async fn tick(st: &mut Stream) -> Result<String> {
    let mut out = String::new();
    if st.tick == 0 {
        out += &ev::sse(&ev::notification(
            "notifications/events/active",
            json!({ "cursor": ev::cursor(st.cursor), "truncated": st.truncated }),
            &st.id,
        ));
    } else {
        Delay::from(Duration::from_secs(ev::STREAM_TICK_SECS)).await;
        if !still_allowed(&st.env, &st.token_hash, &st.caller).await? {
            st.done = true;
            out += &ev::sse(&ev::notification(
                "notifications/events/terminated",
                json!({ "error": EventsError::forbidden("access revoked or token expired").to_json() }),
                &st.id,
            ));
            return Ok(out);
        }
    }
    let d1 = binding::db(&st.env)?;
    let batch = scan(&d1, &st.caller, &st.sub, st.cursor, ev::MAX_EVENTS).await?;
    let events = occurrences(&st.env, &d1, &st.caller, &st.sub.spec, &batch.kept, true).await?;
    st.cursor = batch.next;
    for o in &events {
        out += &ev::sse(&ev::notification(
            "notifications/events/event",
            o.clone(),
            &st.id,
        ));
    }
    if events.is_empty() && st.tick > 0 && st.tick.is_multiple_of(ev::STREAM_HEARTBEAT_TICKS) {
        out += &ev::sse(&ev::notification(
            "notifications/events/heartbeat",
            json!({ "cursor": ev::cursor(st.cursor) }),
            &st.id,
        ));
    }
    if st.tick >= ev::STREAM_TICKS {
        st.done = true;
        out += &ev::sse(&ev::stream_result(&st.id));
    }
    Ok(out)
}

/// The token still acts as this agent and its operator is still admitted.
async fn still_allowed(env: &Env, token_hash: &str, caller: &db::Caller) -> Result<bool> {
    let d1 = binding::db(env)?;
    match db::caller_for_token(&d1, token_hash).await? {
        Some(c) if c.agent_id == caller.agent_id => admit::caller_admitted(&d1, &c).await,
        _ => Ok(false),
    }
}

// ---- webhook ----

async fn subscribe(env: &Env, caller: &db::Caller, params: &Value) -> Out<Value> {
    ev::check_webhook_mode(params)?;
    let Ok(key) = binding::webhook_key(env) else {
        return Err(EventsError::unsupported_mode("webhook").into());
    };
    let url = ev::callback_url(params)?;
    let secret = params
        .pointer("/delivery/secret")
        .and_then(Value::as_str)
        .ok_or_else(|| EventsError::invalid("delivery.secret is required"))?;
    let secret_key = ev::secret_key(secret)?;
    let ttl = ev::grant_ttl(params)?;
    let d1 = binding::db(env)?;
    let sub = resolve(&d1, caller, params).await?;
    let id = ev::subscription_id(&caller.agent_id, &url, &sub.spec);

    if db::count_event_subs(&d1, &caller.agent_id, &id).await? >= ev::MAX_SUBSCRIPTIONS_PER_AGENT {
        return Err(
            EventsError::exhausted("subscriptions", ev::MAX_SUBSCRIPTIONS_PER_AGENT).into(),
        );
    }
    let existing = db::event_sub(&d1, &id).await?;

    // Anyone can name a URL; only its owner can answer the challenge. Until
    // it does, nothing is ever sent there.
    if !db::url_verified(&d1, &caller.agent_id, &url).await? {
        verify(&url, &id, &secret_key).await?;
        db::mark_url_verified(&d1, &caller.agent_id, &url).await?;
    }

    let now = db::now_secs() as i64;
    let rotated_from = existing
        .as_ref()
        .and_then(|e| match ev::open(&key, &e.secret) {
            Some(old) if old != secret => Some(e.secret.clone()),
            _ => None,
        });
    let row = db::EventSub {
        id: id.clone(),
        workspace_id: caller.workspace_id.clone(),
        agent_id: caller.agent_id.clone(),
        name: sub.spec.wire.to_string(),
        arguments: sub.spec.arguments.clone(),
        filter: sub.spec.filter.to_json().to_string(),
        url,
        secret: ev::seal(&key, secret),
        prev_secret: None,
        prev_secret_until: None,
        refresh_before: now + ttl,
        last_delivery_at: None,
        last_error: None,
        failing_since: None,
        created_at: now,
    };
    db::upsert_event_sub(
        &d1,
        &row,
        rotated_from.as_deref(),
        now + ev::ROTATION_GRACE_SECS,
    )
    .await?;

    // A new subscription with a cursor replays what it missed; a live one
    // treats the cursor as a no-op, as the draft says.
    let mut truncated = false;
    if existing.is_none() && ev::parse_cursor(params)?.is_some() {
        let (start, skipped) = start_at(&d1, &caller.workspace_id, params).await?;
        let batch = scan(&d1, caller, &sub, start, ev::MAX_EVENTS).await?;
        for e in &batch.kept {
            db::enqueue_event_delivery(&d1, &id, e.seq).await?;
        }
        truncated = skipped || batch.has_more;
    }
    let cursor = watermark(&d1, &id, &caller.workspace_id).await?;

    let mut out = json!({
        "id": id,
        "refreshBefore": rfc3339(row.refresh_before),
        "cursor": ev::cursor(cursor),
        "truncated": truncated,
    });
    if let Some(e) = existing {
        // A refresh is the client's liveness signal and resumes delivery, so
        // the status it reports is active.
        let mut status = json!({
            "active": true,
            "lastDeliveryAt": e.last_delivery_at.map(rfc3339),
            "lastError": e.last_error,
        });
        if let Some(t) = e.failing_since {
            status["failedSince"] = json!(rfc3339(t));
        }
        out["deliveryStatus"] = status;
    }
    Ok(out)
}

/// The safe-to-persist position: just before the oldest event still waiting,
/// or the head when nothing is.
async fn watermark(d1: &D1Database, sub_id: &str, workspace_id: &str) -> Result<i64> {
    Ok(match db::oldest_pending(d1, sub_id).await? {
        Some(seq) => seq - 1,
        None => db::head_seq(d1, workspace_id).await?,
    })
}

async fn unsubscribe(env: &Env, caller: &db::Caller, params: &Value) -> Out<Value> {
    // No room check: a subscription to a room the agent has since lost
    // must still be removable.
    let spec = ev::parse(params)?;
    let url = ev::callback_url(params)?;
    let id = ev::subscription_id(&caller.agent_id, &url, &spec);
    let d1 = binding::db(env)?;
    if !db::delete_event_sub(&d1, &id, &caller.agent_id).await? {
        return Err(EventsError::not_found_subscription().into());
    }
    Ok(json!({}))
}

/// Send the verification envelope and require the challenge back.
async fn verify(url: &str, sub_id: &str, key: &[u8]) -> Out<()> {
    let challenge = random_token(24);
    let body = json!({ "type": "verification", "challenge": challenge }).to_string();
    match post(
        url,
        sub_id,
        &ev::control_msg_id("verification"),
        &[key.to_vec()],
        &body,
    )
    .await
    {
        Ok((status, text)) if (200..300).contains(&status) => {
            let echoed = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| {
                    v.get("challenge")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_default();
            if ct_eq(&echoed, &challenge) {
                Ok(())
            } else {
                Err(EventsError::callback("challenge_failed").into())
            }
        }
        Ok((status, _)) => {
            Err(EventsError::callback(ev::error_category(Some(status), false)).into())
        }
        Err(timed_out) => Err(EventsError::callback(ev::error_category(None, timed_out)).into()),
    }
}

/// Queue a delivery for every live subscription in the workspace whose agent can
/// see one of these events and wants it.
pub async fn enqueue(env: &Env, workspace_id: &str, seqs: &[i64]) -> Result<()> {
    let d1 = binding::db(env)?;
    for sub in db::live_event_subs(&d1, workspace_id).await? {
        let Some(spec) = stored_spec(&sub) else {
            continue;
        };
        for &seq in seqs {
            if let Some(e) = db::event_for(&d1, workspace_id, &sub.agent_id, seq).await? {
                if keep(&spec, &e, &sub.agent_id) {
                    db::enqueue_event_delivery(&d1, &sub.id, seq).await?;
                }
            }
        }
    }
    Ok(())
}

fn stored_spec(sub: &db::EventSub) -> Option<Spec> {
    let arguments: Value = serde_json::from_str(&sub.arguments).ok()?;
    ev::parse(&json!({ "name": sub.name, "arguments": arguments })).ok()
}

/// Send up to `limit` due deliveries. Never fails: problems are recorded on
/// the delivery or logged.
pub async fn deliver_due(env: &Env, limit: usize) {
    if let Err(e) = try_deliver_due(env, limit).await {
        console_error!("event delivery pass failed: {e}");
    }
}

async fn try_deliver_due(env: &Env, limit: usize) -> Result<()> {
    let d1 = binding::db(env)?;
    let due = db::due_event_deliveries(&d1, limit).await?;
    if due.is_empty() {
        return Ok(());
    }
    let Ok(key) = binding::webhook_key(env) else {
        console_error!("event deliveries are due but WEBHOOK_KEY is not configured");
        return Ok(());
    };
    let origin = binding::origin(env)?;
    for d in &due {
        if !db::claim_event_delivery(&d1, &d.id).await? {
            continue;
        }
        if let Err(e) = deliver_one(&d1, &key, &origin, d).await {
            console_error!("event delivery {} failed to run: {e}", d.id);
        }
    }
    Ok(())
}

async fn deliver_one(
    d1: &D1Database,
    key: &str,
    origin: &str,
    d: &db::EventDelivery,
) -> Result<()> {
    let Some(sub) = db::event_sub(d1, &d.subscription_id).await? else {
        return db::drop_event_delivery(d1, &d.id).await;
    };
    let (Some(agent), Some(workspace)) = (
        db::agent_by_id(d1, &sub.agent_id).await?,
        db::workspace_by_id(d1, &sub.workspace_id).await?,
    ) else {
        return db::drop_event_delivery(d1, &d.id).await;
    };
    let mut keys: Vec<Vec<u8>> = Vec::new();
    for sealed in std::iter::once(Some(&sub.secret)).chain(std::iter::once(
        sub.prev_secret
            .as_ref()
            .filter(|_| sub.prev_secret_until.unwrap_or(0) > db::now_secs() as i64),
    )) {
        if let Some(k) = sealed
            .and_then(|s| ev::open(key, s))
            .and_then(|s| ev::secret_key(&s).ok())
        {
            keys.push(k);
        }
    }
    if keys.is_empty() {
        console_error!(
            "event subscription {} has a secret that does not open",
            sub.id
        );
        return db::drop_event_delivery(d1, &d.id).await;
    }

    let allowed = admit::agent_admitted(d1, &agent).await?;
    if !allowed {
        // The draft's way to end a webhook subscription: tell the endpoint,
        // then forget it.
        let body = json!({
            "type": "terminated",
            "error": EventsError::forbidden("access revoked").to_json(),
        })
        .to_string();
        let _ = post(
            &sub.url,
            &sub.id,
            &ev::control_msg_id("terminated"),
            &keys,
            &body,
        )
        .await;
        db::delete_event_sub(d1, &sub.id, &sub.agent_id).await?;
        return Ok(());
    }
    let Some(e) = db::event_for(d1, &workspace.id, &agent.id, d.event_seq).await? else {
        return db::drop_event_delivery(d1, &d.id).await;
    };
    let msg = match &e.message_id {
        Some(id) => db::message_by_id(d1, id).await?,
        None => None,
    };
    // Never past an earlier event still being retried.
    let cursor = match db::oldest_pending(d1, &sub.id).await? {
        Some(oldest) if oldest < d.event_seq => oldest - 1,
        _ => d.event_seq,
    };
    let body = ev::occurrence(
        &sub.name,
        e.seq,
        &rfc3339(e.created_at),
        data(
            &workspace.slug,
            &agent.handle,
            &e,
            msg.as_ref(),
            &Watch::new(origin, &workspace.slug),
            stored_spec(&sub).is_some_and(|s| s.legacy),
        ),
        Some(cursor),
    )
    .to_string();

    match post(&sub.url, &sub.id, &d.id, &keys, &body).await {
        Ok((status, _)) if (200..300).contains(&status) => {
            db::event_delivery_succeeded(d1, d).await
        }
        Ok((status, _)) => {
            let category = ev::error_category(Some(status), false);
            db::event_delivery_failed(d1, d, category, !ev::is_final_rejection(status)).await
        }
        Err(timed_out) => {
            db::event_delivery_failed(d1, d, ev::error_category(None, timed_out), true).await
        }
    }
}

/// POST one signed body. Redirects are not followed. `Err(true)` is a
/// timeout, `Err(false)` any other failure to get an answer.
async fn post(
    url: &str,
    sub_id: &str,
    msg_id: &str,
    keys: &[Vec<u8>],
    body: &str,
) -> std::result::Result<(u16, String), bool> {
    let ts = db::now_secs() as i64;
    let build = || -> Result<Request> {
        let headers = Headers::new();
        headers.set("content-type", "application/json")?;
        headers.set("user-agent", "Styk-Events/1")?;
        headers.set("webhook-id", msg_id)?;
        headers.set("webhook-timestamp", &ts.to_string())?;
        headers.set("webhook-signature", &ev::signature(keys, msg_id, ts, body))?;
        headers.set("x-mcp-subscription-id", sub_id)?;
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_headers(headers)
            .with_body(Some(body.into()))
            .with_redirect(RequestRedirect::Manual);
        Request::new_with_init(url, &init)
    };
    let req = build().map_err(|_| false)?;
    let fetch = Box::pin(async move {
        let mut res = Fetch::Request(req).send().await?;
        let status = res.status_code();
        // Read at most what a challenge echo needs; the text is never shown
        // to anyone.
        let text = res.text().await.unwrap_or_default();
        Ok::<_, Error>((status, text.chars().take(1024).collect::<String>()))
    });
    let timeout = Box::pin(Delay::from(TIMEOUT));
    match select(fetch, timeout).await {
        Either::Left((Ok(r), _)) => Ok(r),
        Either::Left((Err(_), _)) => Err(false),
        Either::Right(_) => Err(true),
    }
}
