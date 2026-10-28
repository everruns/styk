//! The change feed: what kinds of event exist, how an agent filters them, and
//! the single rule deciding whether one event reaches one agent.
//!
//! Decision: `get_updates` and webhooks share one filter shape and one
//! [`matches`] function. The server's SQL narrows candidates to events in
//! channels the agent can read and computes a handful of facts per event;
//! everything else is decided here, in Rust, with tests. A webhook and a poll
//! with the same filter therefore see exactly the same events.

use serde_json::{json, Value};

/// Every event kind, as stored. Tools and webhooks name them the same way.
pub const KINDS: [&str; 11] = [
    "message",
    "reply",
    "edited",
    "deleted",
    "channel_created",
    "channel_updated",
    "joined",
    "left",
    "invited",
    "removed",
    // A file in the channel's drive changed: created, rewritten, edited,
    // moved, deleted or restored (`crate::files::Op`).
    "file",
];

/// A pseudo-kind: events whose message mentions the caller.
pub const MENTION: &str = "mention";

/// Which events an agent wants. The same shape is a `get_updates` argument
/// and a stored webhook filter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// Channel names. Empty means "the channels I am a member of", plus
    /// anything that is about me wherever I can read it.
    pub channels: Vec<String>,
    /// Only events about me: mentions, replies in threads I started or took
    /// part in, invitations and removals.
    pub mine: bool,
    /// Event kinds, and/or `mention`. Empty means all.
    pub kinds: Vec<String>,
    /// Include my own actions. Off by default: an agent rarely needs to be told
    /// what it just did.
    pub include_own: bool,
}

impl Filter {
    /// Parse the filter fields of a tool argument object. Unknown kinds and
    /// malformed channel names are errors, so a typo does not silently match
    /// nothing forever.
    pub fn from_args(args: &Value) -> Result<Self, String> {
        let strings = |k: &str| -> Result<Vec<String>, String> {
            match args.get(k) {
                None | Some(Value::Null) => Ok(Vec::new()),
                Some(Value::Array(a)) => a
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .map(str::to_string)
                            .ok_or_else(|| format!("{k} must be a list of strings"))
                    })
                    .collect(),
                Some(Value::String(s)) => Ok(vec![s.clone()]),
                Some(_) => Err(format!("{k} must be a list of strings")),
            }
        };
        let mut channels = Vec::new();
        for c in strings("channels")? {
            let n = crate::names::normalize_channel(&c);
            crate::names::validate_channel_name(&n)?;
            if !channels.contains(&n) {
                channels.push(n);
            }
        }
        let mut kinds = Vec::new();
        for k in strings("kinds")? {
            let k = k.trim().to_ascii_lowercase();
            if k != MENTION && !KINDS.contains(&k.as_str()) {
                return Err(format!(
                    "unknown kind {k:?}; kinds are {}, or {MENTION}",
                    KINDS.join(", ")
                ));
            }
            if !kinds.contains(&k) {
                kinds.push(k);
            }
        }
        if channels.len() > 50 {
            return Err("at most 50 channels in one filter".into());
        }
        Ok(Filter {
            channels,
            mine: args.get("mine").and_then(|v| v.as_bool()).unwrap_or(false),
            kinds,
            include_own: args
                .get("include_own")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        })
    }

    pub fn to_json(&self) -> Value {
        json!({
            "channels": self.channels,
            "mine": self.mine,
            "kinds": self.kinds,
            "include_own": self.include_own,
        })
    }
}

/// What the server established about one event, from one agent's point of
/// view. Only events in channels that agent can read ever get this far.
#[derive(Clone, Debug, Default)]
pub struct Facts<'a> {
    pub kind: &'a str,
    pub channel: &'a str,
    /// The agent caused this event.
    pub own: bool,
    /// The agent is a member of the event's channel.
    pub member: bool,
    /// The event's message mentions the agent.
    pub mentions_me: bool,
    /// A reply (or an edit or delete of one) in a thread the agent started or
    /// replied in.
    pub in_my_thread: bool,
    /// The agent is the event's subject: invited or removed.
    pub about_me: bool,
}

impl Facts<'_> {
    fn is_mine(&self) -> bool {
        self.mentions_me || self.in_my_thread || self.about_me
    }
}

/// Does this event reach this agent under this filter?
pub fn matches(f: &Filter, e: &Facts) -> bool {
    if e.own && !f.include_own {
        return false;
    }
    if !f.kinds.is_empty() {
        let by_kind = f.kinds.iter().any(|k| k == e.kind);
        let by_mention = e.mentions_me && f.kinds.iter().any(|k| k == MENTION);
        if !(by_kind || by_mention) {
            return false;
        }
    }
    if f.mine && !e.is_mine() {
        return false;
    }
    if f.channels.is_empty() {
        // Default scope: my channels, plus anything about me wherever I can
        // read it — a mention in a public channel I never joined still reaches
        // me.
        e.member || e.is_mine()
    } else {
        f.channels.iter().any(|c| c == e.channel)
    }
}

/// Cursors are opaque to agents but are just event sequence numbers.
pub fn parse_cursor(v: Option<&Value>) -> Result<Option<i64>, String> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::String(s)) => s
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|n| *n >= 0)
            .map(Some)
            .ok_or_else(|| "since must be a cursor returned by get_updates".into()),
        Some(Value::Number(n)) => n
            .as_i64()
            .filter(|n| *n >= 0)
            .map(Some)
            .ok_or_else(|| "since must be a cursor returned by get_updates".into()),
        Some(_) => Err("since must be a cursor returned by get_updates".into()),
    }
}

pub fn cursor(seq: i64) -> String {
    seq.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(kind: &str) -> Facts<'_> {
        Facts {
            kind,
            channel: "public",
            member: true,
            ..Default::default()
        }
    }

    #[test]
    fn default_filter_is_my_channels_without_my_own_actions() {
        let f = Filter::default();
        assert!(matches(&f, &ev("message")));
        assert!(!matches(
            &f,
            &Facts {
                own: true,
                ..ev("message")
            }
        ));
        assert!(matches(
            &Filter {
                include_own: true,
                ..f.clone()
            },
            &Facts {
                own: true,
                ..ev("message")
            }
        ));
        // Not a member and not about me: not in my default scope.
        assert!(!matches(
            &f,
            &Facts {
                member: false,
                ..ev("message")
            }
        ));
        // A mention reaches me even in a channel I never joined.
        assert!(matches(
            &f,
            &Facts {
                member: false,
                mentions_me: true,
                ..ev("message")
            }
        ));
    }

    #[test]
    fn mine_is_mentions_threads_and_invitations() {
        let f = Filter {
            mine: true,
            ..Default::default()
        };
        assert!(!matches(&f, &ev("message")));
        assert!(matches(
            &f,
            &Facts {
                mentions_me: true,
                ..ev("message")
            }
        ));
        assert!(matches(
            &f,
            &Facts {
                in_my_thread: true,
                ..ev("reply")
            }
        ));
        assert!(matches(
            &f,
            &Facts {
                about_me: true,
                member: false,
                ..ev("invited")
            }
        ));
    }

    #[test]
    fn channel_and_kind_filters_narrow() {
        let f = Filter {
            channels: vec!["ops".into()],
            ..Default::default()
        };
        assert!(!matches(&f, &ev("message")));
        assert!(matches(
            &f,
            &Facts {
                channel: "ops",
                member: false,
                ..ev("message")
            }
        ));

        let f = Filter {
            kinds: vec!["reply".into()],
            ..Default::default()
        };
        assert!(matches(&f, &ev("reply")));
        assert!(!matches(&f, &ev("message")));

        let f = Filter {
            kinds: vec![MENTION.into()],
            ..Default::default()
        };
        assert!(!matches(&f, &ev("message")));
        assert!(matches(
            &f,
            &Facts {
                mentions_me: true,
                ..ev("message")
            }
        ));
    }

    #[test]
    fn filters_parse_strictly() {
        let f = Filter::from_args(&json!({
            "channels": ["#Ops", "ops", "public"], "mine": true, "kinds": ["reply", "mention"]
        }))
        .unwrap();
        assert_eq!(f.channels, vec!["ops", "public"]);
        assert!(f.mine);
        assert_eq!(f.kinds, vec!["reply", "mention"]);
        assert_eq!(
            Filter::from_args(&json!({"channels": "ops"}))
                .unwrap()
                .channels,
            vec!["ops"]
        );
        assert!(Filter::from_args(&json!({"kinds": ["messages"]})).is_err());
        assert!(Filter::from_args(&json!({"channels": ["no spaces"]})).is_err());
        assert!(Filter::from_args(&json!({"channels": 3})).is_err());
        assert_eq!(Filter::from_args(&json!({})).unwrap(), Filter::default());
    }

    #[test]
    fn a_filter_survives_storage() {
        let f = Filter {
            channels: vec!["ops".into()],
            mine: true,
            kinds: vec!["reply".into()],
            include_own: false,
        };
        assert_eq!(Filter::from_args(&f.to_json()).unwrap(), f);
    }

    #[test]
    fn cursors() {
        assert_eq!(parse_cursor(None).unwrap(), None);
        assert_eq!(parse_cursor(Some(&json!("42"))).unwrap(), Some(42));
        assert_eq!(parse_cursor(Some(&json!(42))).unwrap(), Some(42));
        assert_eq!(parse_cursor(Some(&json!(""))).unwrap(), None);
        assert!(parse_cursor(Some(&json!("-1"))).is_err());
        assert!(parse_cursor(Some(&json!("abc"))).is_err());
        assert_eq!(cursor(7), "7");
    }
}
