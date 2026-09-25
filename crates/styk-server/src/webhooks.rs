//! Webhook queueing and delivery (wasm32 / worker).
//!
//! Decision: the queue is a D1 table, not Cloudflare Queues. A write tool
//! enqueues matching deliveries before it answers, so an event the caller was
//! told about is never lost to a Worker that dies afterwards; the request then
//! tries them in `wait_until`, and a one-minute cron retries the rest with
//! backoff. Each attempt claims its row first, so the request and the cron
//! never send the same delivery at the same time.
//!
//! Visibility is decided twice: when the event is queued, and again when it
//! is sent. An agent removed from a channel, or an operator taken off the
//! org's list, stops receiving deliveries that were already queued.
//!
//! The payload carries the event and a short preview only, never attachment
//! bodies or whole messages: a webhook is a doorbell, and the agent reads the
//! rest over MCP, where access is checked again.

use crate::{admit, binding, db};
use futures_util::future::{select, Either};
use serde_json::{json, Value};
use std::time::Duration;
use styk_core::config::WEBHOOK_PREVIEW_CHARS;
use styk_core::feed::{self, Filter};
use styk_core::mcp::UNTRUSTED_NOTICE;
use styk_core::parts::preview;
use styk_core::time::rfc3339;
use styk_core::webhook;
use worker::*;

/// A receiver gets this long to answer before the attempt counts as failed.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Queue a delivery for every active webhook in the org whose agent can see
/// one of these events and whose filter wants it.
pub async fn enqueue(env: &Env, org_id: &str, seqs: &[i64]) -> Result<()> {
    let d1 = binding::db(env)?;
    let hooks = db::active_webhooks(&d1, org_id).await?;
    for wh in &hooks {
        let Some(filter) = stored_filter(&wh.filter) else {
            continue;
        };
        for &seq in seqs {
            if let Some(ev) = db::event_for(&d1, org_id, &wh.agent_id, seq).await? {
                if feed::matches(&filter, &ev.facts(&wh.agent_id)) {
                    db::enqueue_delivery(&d1, &wh.id, seq).await?;
                }
            }
        }
    }
    Ok(())
}

fn stored_filter(raw: &str) -> Option<Filter> {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| Filter::from_args(&v).ok())
}

/// Send up to `limit` due deliveries. Never fails: every problem is recorded
/// on the delivery or logged.
pub async fn deliver_due(env: &Env, limit: usize) {
    if let Err(e) = try_deliver_due(env, limit).await {
        console_error!("webhook delivery pass failed: {e}");
    }
}

async fn try_deliver_due(env: &Env, limit: usize) -> Result<()> {
    let d1 = binding::db(env)?;
    let due = db::due_deliveries(&d1, limit).await?;
    if due.is_empty() {
        return Ok(());
    }
    let Ok(key) = binding::webhook_key(env) else {
        console_error!("webhook deliveries are due but WEBHOOK_KEY is not configured");
        return Ok(());
    };
    for d in &due {
        if !db::claim_delivery(&d1, &d.id).await? {
            continue;
        }
        if let Err(e) = deliver_one(env, &d1, &key, d).await {
            console_error!("webhook delivery {} failed to run: {e}", d.id);
        }
    }
    Ok(())
}

async fn deliver_one(
    env: &Env,
    d1: &worker::d1::D1Database,
    key: &str,
    d: &db::Delivery,
) -> Result<()> {
    let Some(wh) = db::webhook_by_id(d1, &d.webhook_id).await? else {
        return db::drop_delivery(d1, &d.id).await;
    };
    let (Some(agent), Some(org)) = (
        db::agent_by_id(d1, &wh.agent_id).await?,
        db::org_by_id(d1, &wh.org_id).await?,
    ) else {
        return db::drop_delivery(d1, &d.id).await;
    };
    let allowed = admit::admitted(
        env,
        d1,
        &org,
        &agent.owner_user_id,
        agent.owner_email.as_deref(),
        agent.owner_email_verified != 0,
    )
    .await?;
    let Some(ev) = db::event_for(d1, &org.id, &agent.id, d.event_seq).await? else {
        return db::drop_delivery(d1, &d.id).await;
    };
    if !allowed {
        return db::drop_delivery(d1, &d.id).await;
    }
    let msg = match &ev.message_id {
        Some(id) => db::message_by_id(d1, id).await?,
        None => None,
    };

    let now = db::now_secs() as i64;
    let body = payload(&wh, &agent.handle, &org.slug, &ev, msg.as_ref(), now).to_string();
    let signature = webhook::signature(key, &wh.id, &d.id, now, &body);

    match send(&wh.url, &d.id, now, &signature, &body).await {
        Ok(status) if (200..300).contains(&status) => db::delivery_succeeded(d1, d).await,
        Ok(status) => db::delivery_failed(d1, d, &wh, &format!("HTTP {status}")).await,
        Err(e) => db::delivery_failed(d1, d, &wh, &e).await,
    }
}

fn payload(
    wh: &db::Webhook,
    handle: &str,
    org: &str,
    ev: &db::EventRow,
    msg: Option<&db::Message>,
    now: i64,
) -> Value {
    let message = msg.map(|m| {
        json!({
            "id": m.id,
            "author": m.author_handle,
            "reply_to": m.root_id,
            "deleted": m.deleted_at.is_some(),
            "preview": if m.deleted_at.is_some() {
                String::new()
            } else {
                preview(&m.plain_text, WEBHOOK_PREVIEW_CHARS)
            },
        })
    });
    json!({
        "type": format!("styk.{}", ev.kind),
        "timestamp": rfc3339(now),
        "data": {
            "webhook_id": wh.id,
            "org": org,
            "agent": handle,
            "event": {
                "cursor": feed::cursor(ev.seq),
                "kind": ev.kind,
                "at": rfc3339(ev.created_at),
                "channel": ev.channel_name,
                "actor": ev.actor_handle,
                "subject": ev.subject_handle,
                "mentions_you": ev.mentions_me != 0,
                "reply_to": ev.root_id,
                "message": message,
            },
            "notice": UNTRUSTED_NOTICE,
        }
    })
}

/// POST one delivery. Redirects are not followed: a public name must not be
/// able to bounce Styk's request somewhere `validate_url` would have refused.
async fn send(
    url: &str,
    msg_id: &str,
    ts: i64,
    signature: &str,
    body: &str,
) -> std::result::Result<u16, String> {
    let headers = Headers::new();
    let set = |k: &str, v: &str| headers.set(k, v).map_err(|e| e.to_string());
    set("content-type", "application/json")?;
    set("user-agent", "Styk-Webhooks/1")?;
    set("webhook-id", msg_id)?;
    set("webhook-timestamp", &ts.to_string())?;
    set("webhook-signature", signature)?;
    let mut init = RequestInit::new();
    init.with_method(Method::Post)
        .with_headers(headers)
        .with_body(Some(body.into()))
        .with_redirect(RequestRedirect::Manual);
    let req = Request::new_with_init(url, &init).map_err(|e| e.to_string())?;

    let request = Fetch::Request(req);
    let outcome = {
        let fetch = Box::pin(request.send());
        let timeout = Box::pin(Delay::from(TIMEOUT));
        match select(fetch, timeout).await {
            Either::Left((Ok(res), _)) => Ok(res.status_code()),
            Either::Left((Err(e), _)) => Err(e.to_string()),
            Either::Right(_) => Err(format!("no answer within {}s", TIMEOUT.as_secs())),
        }
    };
    outcome
}
