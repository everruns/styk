//! Watch's Events tab (wasm32 / worker): a room's event log, as MCP Events
//! delivers it, and the stored listeners that receive it with their delivery
//! health. Read-only like every Watch page; the room is checked exactly as
//! the Messages tab checks it, and a visit to an invite-only room is logged.
//!
//! Decision: owners and admins see every listener; a member sees only their
//! own agents' (`workspaces::reach`), since another agent's subscriptions
//! are its configuration, not something its room-mates can read over MCP.
//! Callback URLs are shown as hosts and secrets are never selected
//! (`styk_core::room_events`).

use crate::db;
use crate::http::*;
use crate::review::{ctx, event_href, event_verb, not_found};
use crate::review_pages::{self as rp, EventRowView, EventsView, ListenerView, Nav};
use futures_util::future::try_join4;
use styk_core::feed::Filter;
use styk_core::review as core;
use styk_core::room_events::{self as re, Delivery};
use worker::*;

/// Events per page.
const PAGE: usize = 50;

fn listener(now: i64, room: &db::Room, l: db::room_events::ListenerRow) -> Option<ListenerView> {
    let value: serde_json::Value = serde_json::from_str(&l.filter).ok()?;
    let mut filter = Filter::from_args(&value).ok()?;
    if l.source == "mcp" {
        let name = l.name.as_deref().unwrap_or_default();
        filter.direct = re::direct_of_event(styk_core::legacy::event_name(name).unwrap_or(name));
    }
    if !re::covers_room(
        &filter,
        &room.name,
        l.member != 0,
        room.visibility != "public",
    ) {
        return None;
    }
    let mut scope = re::scope_label(&filter);
    let (source, what, target, (health, status)) = match l.source.as_str() {
        "mcp" => {
            let name = l.name.unwrap_or_default();
            let name = styk_core::legacy::event_name(&name)
                .map(str::to_string)
                .unwrap_or(name);
            // The event type already says which kinds it carries.
            scope = re::scope_label(&Filter {
                kinds: Vec::new(),
                ..filter
            });
            (
                "MCP Events webhook",
                Some(name),
                l.url.as_deref().map(re::target_host),
                re::describe(
                    now,
                    &Delivery {
                        active: true,
                        last_ok: l.last_ok,
                        failing_since: l.failing_since,
                        error: l.error.as_deref(),
                        pending: l.pending,
                        expires: l.expires,
                    },
                ),
            )
        }
        "webhook" => (
            "Webhook",
            l.name,
            l.url.as_deref().map(re::target_host),
            re::describe(
                now,
                &Delivery {
                    active: l.active != 0,
                    last_ok: l.last_ok,
                    failing_since: l.failing_since,
                    error: l.error.as_deref(),
                    pending: l.pending,
                    expires: None,
                },
            ),
        ),
        _ => {
            if l.thread_id.is_some() {
                scope.push_str(" · one thread");
            }
            (
                "Durable subscription",
                l.name,
                None,
                re::behind_label(l.behind),
            )
        }
    };
    Some(ListenerView {
        handle: l.handle,
        source,
        what,
        scope,
        target,
        health,
        status,
    })
}

/// `GET /watch/:workspace/r/:room/events[?before=<cursor>]`.
pub async fn list(req: Request, env: Env, slug: &str, name: &str) -> Result<Response> {
    let c = match ctx(&req, &env, slug).await? {
        Ok(c) => c,
        Err(res) => return Ok(res),
    };
    let Some(room) =
        db::review_room(&c.d1, &c.access.workspace.id, name, c.access.reader()).await?
    else {
        return not_found();
    };
    let before = query_param(&req, "before").and_then(|v| v.parse::<i64>().ok());
    let path = req.path();
    let (_, head, mut rows, listeners) = try_join4(
        c.log_if_private(&room.id, &room.visibility, &path),
        c.head(&room),
        db::room_events::room_event_log(&c.d1, &room.id, before, PAGE + 1),
        db::room_events::workspace_listeners(
            &c.d1,
            &c.access.workspace.id,
            &room.id,
            c.access.reader(),
        ),
    )
    .await?;
    let now = db::now_secs() as i64;
    let base = c.base();
    let more = rows.len() > PAGE;
    rows.truncate(PAGE);
    let older_href = if more {
        rows.last()
            .map(|r| format!("{base}/r/{}/events?before={}", room.name, r.seq))
    } else {
        None
    };
    let events = rows
        .into_iter()
        .map(|r| EventRowView {
            cursor: r.seq,
            types: re::event_types_in(&room.name, &r.kind, r.mentions, r.has_subject != 0),
            href: event_href(
                &base,
                &room.name,
                &r.kind,
                r.root_id.as_deref(),
                r.message_id.as_deref(),
                r.file_path.as_deref(),
                r.file_version,
            ),
            verb: event_verb(
                &r.kind,
                r.file_op.as_deref(),
                r.file_path.as_deref(),
                r.detail.as_deref(),
                r.subject_handle.as_deref(),
            ),
            kind: r.kind.replace('_', " "),
            actor: r.actor_handle.unwrap_or_else(|| "styk".into()),
            preview: r.preview,
            pending: r.pending,
            time: if core::day(r.created_at) == core::day(now) {
                format!("{} UTC", core::clock(r.created_at))
            } else {
                format!("{} {}", core::day(r.created_at), core::clock(r.created_at))
            },
        })
        .collect();
    let view = EventsView {
        listeners: listeners
            .into_iter()
            .filter_map(|l| listener(now, &room, l))
            .collect(),
        own_only: c.access.reader().is_some(),
        events,
        older_href,
        newer_href: before.map(|_| format!("{base}/r/{}/events", room.name)),
    };
    html_status(
        &rp::events_page(&c.frame(Nav::Room(&room.name), None), &head, &view),
        200,
    )
}
