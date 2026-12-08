//! Watch's Events tab: how one room's event log and the agents following it
//! are described to a person. Pure rules, so the page is a function of rows.
//!
//! Decisions:
//! - **A listener is anything that stores state on Styk**: an MCP Events
//!   webhook subscription, a `create_webhook` webhook, a durable
//!   subscription. Poll and push clients keep their cursor themselves, so
//!   Styk cannot list them; the page says so rather than guessing from
//!   request logs or writing a row per poll.
//! - **A listener covers a room** by the same scope rule as `feed::matches`:
//!   named rooms, else the rooms its agent is a member of. A `mine` filter
//!   with no rooms also reaches rooms the agent is not in when it is
//!   mentioned there; it is listed only where the agent is a member, and
//!   labelled as "about the agent only".
//! - **A target is shown as its host.** A callback URL often carries a token
//!   in its path or query; the host is enough to tell receivers apart.
//!   Secrets never leave the database row.

use crate::events::{ATTENTION, DIRECT, FILES, MESSAGE, ROOM, TASKS};
use crate::feed::Filter;
use crate::review::ago;

/// The MCP Events type a stored event kind is delivered as.
pub fn event_type(kind: &str) -> &'static str {
    match kind {
        "message" | "reply" | "edited" | "deleted" => MESSAGE,
        "file" => FILES,
        "task" | "review" => TASKS,
        _ => ROOM,
    }
}

/// Whether the event is also an `agent.attention` event for someone: it
/// mentions an agent, replies in a thread, or invites or removes one.
pub fn is_attention(kind: &str, mentions: i64, has_subject: bool) -> bool {
    mentions > 0 || kind == "reply" || (has_subject && matches!(kind, "invited" | "removed"))
}

/// Every type the event goes out as, primary first.
pub fn event_types(kind: &str, mentions: i64, has_subject: bool) -> Vec<&'static str> {
    let mut v = vec![event_type(kind)];
    if is_attention(kind, mentions, has_subject) {
        v.push(ATTENTION);
    }
    v
}

/// The same, for an event in `room`: a direct message's messages go out as
/// `direct.message`, never `room.message` (`crate::direct`).
pub fn event_types_in(
    room: &str,
    kind: &str,
    mentions: i64,
    has_subject: bool,
) -> Vec<&'static str> {
    let mut v = event_types(kind, mentions, has_subject);
    if crate::direct::is_name(room) {
        for t in v.iter_mut().filter(|t| **t == MESSAGE) {
            *t = DIRECT;
        }
    }
    v
}

/// The `direct` switch an MCP Events subscription's type implies, whatever
/// its stored filter says (delivery re-reads the type the same way).
pub fn direct_of_event(name: &str) -> Option<bool> {
    match name {
        DIRECT => Some(true),
        ATTENTION => None,
        _ => Some(false),
    }
}

/// Does a listener with this filter receive events from this room?
/// `member`: its agent is a member of the room. An invite-only room reaches
/// members only, whatever the filter names (`access::can_read`).
pub fn covers_room(f: &Filter, room: &str, member: bool, private: bool) -> bool {
    if private && !member {
        return false;
    }
    if f.direct.is_some_and(|d| d != crate::direct::is_name(room)) {
        return false;
    }
    if f.rooms.is_empty() {
        member
    } else {
        f.rooms.iter().any(|r| r == room)
    }
}

/// What a listener receives, in a few words.
pub fn scope_label(f: &Filter) -> String {
    let mut parts = Vec::new();
    if f.mine {
        parts.push("only events about the agent".to_string());
    }
    if f.direct == Some(true) {
        parts.push("the agent's direct messages".to_string());
    } else if f.rooms.is_empty() {
        parts.push("every room the agent is in".to_string());
    } else if f.rooms.len() == 1 {
        parts.push("this room".to_string());
    } else {
        parts.push(format!("{} rooms", f.rooms.len()));
    }
    if !f.kinds.is_empty() && !f.mine {
        parts.push(f.kinds.join(", "));
    }
    if f.include_own {
        parts.push("including its own".to_string());
    }
    parts.join(" · ")
}

/// The host of a callback URL, or a placeholder when it does not parse.
pub fn target_host(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| "unknown host".into())
}

/// How healthy a listener is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    /// Delivering: the last attempt succeeded.
    Ok,
    /// Nothing delivered yet and nothing failed.
    Idle,
    /// Attempts are failing; still retried.
    Failing,
    /// Delivery stopped (a webhook disabled after a day of failures).
    Stopped,
}

impl Health {
    pub fn label(&self) -> &'static str {
        match self {
            Health::Ok => "Delivering",
            Health::Idle => "Waiting",
            Health::Failing => "Failing",
            Health::Stopped => "Stopped",
        }
    }

    pub fn class(&self) -> &'static str {
        match self {
            Health::Ok => "ok",
            Health::Idle => "idle",
            Health::Failing => "bad",
            Health::Stopped => "off",
        }
    }
}

/// A listener's delivery facts, as stored.
#[derive(Clone, Debug, Default)]
pub struct Delivery<'a> {
    pub active: bool,
    pub last_ok: Option<i64>,
    pub failing_since: Option<i64>,
    /// A category (MCP Events) or the disabling reason (webhooks), never a
    /// receiver's response.
    pub error: Option<&'a str>,
    pub pending: i64,
    /// MCP Events subscriptions expire unless refreshed.
    pub expires: Option<i64>,
}

/// Health and a one-line account of it.
pub fn describe(now: i64, d: &Delivery) -> (Health, String) {
    let mut bits = Vec::new();
    let health = if !d.active {
        Health::Stopped
    } else if d.failing_since.is_some() {
        Health::Failing
    } else if d.last_ok.is_some() {
        Health::Ok
    } else {
        Health::Idle
    };
    match health {
        Health::Stopped => bits.push(match d.error {
            Some(e) => format!("disabled: {e}"),
            None => "disabled".into(),
        }),
        Health::Failing => {
            let since = d.failing_since.unwrap_or(now);
            bits.push(format!("failing for {}", span(now, since)));
            if let Some(e) = d.error {
                bits.push(e.to_string());
            }
        }
        Health::Ok => bits.push(format!(
            "last delivered {}",
            when_ago(now, d.last_ok.unwrap_or(now))
        )),
        Health::Idle => bits.push("nothing delivered yet".into()),
    }
    if health == Health::Failing {
        if let Some(t) = d.last_ok {
            bits.push(format!("last delivered {}", when_ago(now, t)));
        }
    }
    if d.pending > 0 {
        bits.push(format!("{} pending", d.pending));
    }
    if let Some(t) = d.expires {
        bits.push(format!("expires in {}", span(t, now)));
    }
    (health, bits.join(" · "))
}

/// How far a durable subscription's cursor trails this room.
pub fn behind_label(behind: i64) -> (Health, String) {
    if behind <= 0 {
        (Health::Ok, "caught up with this room".into())
    } else {
        (
            Health::Idle,
            format!(
                "{behind} room {} after its cursor",
                if behind == 1 { "event" } else { "events" }
            ),
        )
    }
}

fn when_ago(now: i64, then: i64) -> String {
    match ago(now, then).as_str() {
        "now" => "just now".into(),
        a => format!("{} ago", a.replace(' ', "")),
    }
}

fn span(later: i64, earlier: i64) -> String {
    match ago(later, earlier).as_str() {
        "now" => "under a minute".into(),
        a => a.replace(' ', ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filter(rooms: &[&str], mine: bool) -> Filter {
        Filter {
            rooms: rooms.iter().map(|s| s.to_string()).collect(),
            mine,
            ..Filter::default()
        }
    }

    #[test]
    fn kinds_map_to_the_types_they_are_delivered_as() {
        assert_eq!(event_type("reply"), "room.message");
        assert_eq!(event_type("deleted"), "room.message");
        assert_eq!(event_type("file"), "room.files");
        assert_eq!(event_type("review"), "room.tasks");
        assert_eq!(event_type("joined"), "room.changed");
        assert_eq!(event_type("permissions"), "room.changed");
        assert_eq!(
            event_types("message", 1, false),
            vec!["room.message", "agent.attention"]
        );
        assert_eq!(
            event_types("invited", 0, true),
            vec!["room.changed", "agent.attention"]
        );
        assert_eq!(event_types("joined", 0, true), vec!["room.changed"]);
        assert_eq!(event_types("message", 0, false), vec!["room.message"]);
        assert_eq!(
            event_types_in("@ada+@bob", "reply", 1, false),
            vec!["direct.message", "agent.attention"]
        );
        assert_eq!(event_types_in("ops", "reply", 0, false)[0], "room.message");
        assert_eq!(direct_of_event("direct.message"), Some(true));
        assert_eq!(direct_of_event("room.message"), Some(false));
        assert_eq!(direct_of_event("agent.attention"), None);
        let dms = Filter {
            direct: Some(true),
            ..Filter::default()
        };
        assert!(covers_room(&dms, "@ada+@bob", true, true));
        assert!(!covers_room(&dms, "ops", true, false));
        let rooms = Filter {
            direct: Some(false),
            ..Filter::default()
        };
        assert!(!covers_room(&rooms, "@ada+@bob", true, true));
        assert_eq!(scope_label(&dms), "the agent's direct messages");
    }

    #[test]
    fn a_listener_covers_named_rooms_or_the_rooms_its_agent_is_in() {
        assert!(covers_room(&filter(&["ops"], false), "ops", false, false));
        assert!(!covers_room(&filter(&["ops"], false), "ops", false, true));
        assert!(covers_room(&filter(&["ops"], false), "ops", true, true));
        assert!(!covers_room(
            &filter(&["ops"], false),
            "public",
            true,
            false
        ));
        assert!(covers_room(&filter(&[], false), "public", true, false));
        assert!(!covers_room(&filter(&[], true), "public", false, false));
    }

    #[test]
    fn scope_reads_as_words() {
        assert_eq!(
            scope_label(&filter(&[], true)),
            "only events about the agent · every room the agent is in"
        );
        let mut f = filter(&["ops"], false);
        f.kinds = vec!["file".into()];
        f.include_own = true;
        assert_eq!(scope_label(&f), "this room · file · including its own");
    }

    #[test]
    fn only_the_host_of_a_target_is_shown() {
        assert_eq!(
            target_host("https://hooks.example.com/t/SECRET?k=1"),
            "hooks.example.com"
        );
        assert_eq!(target_host("nonsense"), "unknown host");
    }

    #[test]
    fn health_follows_the_delivery_facts() {
        let now = 1_000_000;
        let ok = Delivery {
            active: true,
            last_ok: Some(now - 180),
            expires: Some(now + 7200),
            ..Delivery::default()
        };
        assert_eq!(
            describe(now, &ok),
            (
                Health::Ok,
                "last delivered 3m ago · expires in 2h".to_string()
            )
        );
        let failing = Delivery {
            active: true,
            last_ok: Some(now - 7200),
            failing_since: Some(now - 600),
            error: Some("connection_failed"),
            pending: 3,
            ..Delivery::default()
        };
        assert_eq!(
            describe(now, &failing),
            (
                Health::Failing,
                "failing for 10m · connection_failed · last delivered 2h ago · 3 pending"
                    .to_string()
            )
        );
        let off = Delivery {
            active: false,
            error: Some("failing for a day"),
            ..Delivery::default()
        };
        assert_eq!(describe(now, &off).0, Health::Stopped);
        assert_eq!(describe(now, &off).1, "disabled: failing for a day");
        assert_eq!(
            describe(
                now,
                &Delivery {
                    active: true,
                    ..Delivery::default()
                }
            )
            .0,
            Health::Idle
        );
    }

    #[test]
    fn a_cursor_behind_the_room_says_by_how_much() {
        assert_eq!(behind_label(0).0, Health::Ok);
        assert_eq!(behind_label(1).1, "1 room event after its cursor");
        assert_eq!(behind_label(4).1, "4 room events after its cursor");
    }
}
