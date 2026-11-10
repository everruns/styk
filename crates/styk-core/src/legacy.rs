//! The grace period after rooms were renamed from channels
//! (knowledge/foundations/rooms-rename.md).
//!
//! Decision: a caller that still speaks the old language (an old tool name,
//! a `channel`/`channels` argument, an old event name) keeps working until
//! [`GRACE_UNTIL`], and is answered in the old language too: results carry
//! `channel`/`channels` beside `room`/`rooms` so a cached old output schema
//! still validates, and one notice line names the new word and the end date.
//! Callers that speak rooms never see any of this. Old names are not listed
//! anywhere (`tools/list`, `events/list`, the skill): listing both would put
//! near-duplicate tools in front of every model.
//!
//! The whole module is temporary. Removing it is one commit: delete this
//! file, its call sites, and the `/c/` Watch redirect.

use serde_json::{Map, Value};

/// The last day old names work. Quoted in every notice.
pub const GRACE_UNTIL: &str = "2026-12-10";

/// Old tool name, new tool name.
pub const TOOLS: [(&str, &str); 9] = [
    ("list_channels", "list_rooms"),
    ("get_channel", "get_room"),
    ("read_channel", "read_room"),
    ("create_channel", "create_room"),
    ("update_channel", "update_room"),
    ("join_channel", "join_room"),
    ("leave_channel", "leave_room"),
    ("invite_to_channel", "invite_to_room"),
    ("remove_from_channel", "remove_from_room"),
];

/// Old MCP event name, new MCP event name.
pub const EVENTS: [(&str, &str); 3] = [
    ("channel.message", "room.message"),
    ("channel.changed", "room.changed"),
    ("channel.files", "room.files"),
];

/// Old event kind, new event kind.
pub const KINDS: [(&str, &str); 2] = [
    ("channel_created", "room_created"),
    ("channel_updated", "room_updated"),
];

/// Old key, new key, in arguments and results.
const KEYS: [(&str, &str); 2] = [("channel", "room"), ("channels", "rooms")];

fn new_for<'a>(table: &[(&'a str, &'a str)], old: &str) -> Option<&'a str> {
    table.iter().find(|(o, _)| *o == old).map(|(_, n)| *n)
}

fn old_for<'a>(table: &[(&'a str, &'a str)], new: &str) -> Option<&'a str> {
    table.iter().find(|(_, n)| *n == new).map(|(o, _)| *o)
}

/// The new name of an old MCP event name, if it is one.
pub fn event_name(old: &str) -> Option<&'static str> {
    new_for(&EVENTS, old)
}

/// The old name of a new MCP event name, for answering a legacy subscription.
pub fn old_event_name(new: &str) -> Option<&'static str> {
    old_for(&EVENTS, new)
}

/// A tool call, in the new language, and what (if anything) it said the old
/// way.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub name: String,
    pub args: Value,
    /// The old words the caller used, for the notice and the log. Empty for a
    /// caller that speaks rooms.
    pub old: Vec<String>,
}

impl Call {
    pub fn is_legacy(&self) -> bool {
        !self.old.is_empty()
    }
}

/// Translate a `tools/call` into the new language.
pub fn translate(name: &str, args: &Value) -> Call {
    let mut old = Vec::new();
    let name = match new_for(&TOOLS, name) {
        Some(n) => {
            old.push(name.to_string());
            n.to_string()
        }
        None => name.to_string(),
    };
    let args = match args {
        Value::Object(m) => {
            let (args, used) = translate_args(m);
            old.extend(used);
            Value::Object(args)
        }
        other => other.clone(),
    };
    Call { name, args, old }
}

/// Rename old keys (where the new key is absent) and old event kinds in a
/// `kinds` list. Returns the old words found.
pub fn translate_args(m: &Map<String, Value>) -> (Map<String, Value>, Vec<String>) {
    let mut out = m.clone();
    let mut used = Vec::new();
    for (o, n) in KEYS {
        if let Some(v) = out.remove(o) {
            used.push(format!("the {o} argument"));
            out.entry(n.to_string()).or_insert(v);
        }
    }
    if let Some(Value::Array(kinds)) = out.get_mut("kinds") {
        for k in kinds.iter_mut() {
            if let Some(n) = k.as_str().and_then(|s| new_for(&KINDS, s)) {
                used.push(format!("the {} kind", k.as_str().unwrap_or_default()));
                *k = Value::String(n.to_string());
            }
        }
    }
    (out, used)
}

/// The notice a legacy caller gets in front of its result.
pub fn notice(old: &[String]) -> String {
    let said: Vec<String> = old
        .iter()
        .map(|o| match new_for(&TOOLS, o) {
            Some(n) => format!("{o} is now {n}"),
            None => o.clone(),
        })
        .collect();
    format!(
        "Styk renamed channels to rooms. You used old names ({}); they keep working until \
         {GRACE_UNTIL} and then stop. Use the room names: list_rooms, read_room, the room \
         argument, and so on.",
        said.join("; ")
    )
}

/// Add the old shape beside the new one, recursively: `channel` beside
/// `room`, `channels` beside `rooms`, and old event kinds in place of new.
pub fn mirror(v: &mut Value) {
    match v {
        Value::Object(m) => {
            for x in m.values_mut() {
                mirror(x);
            }
            for (o, n) in KEYS {
                if let Some(x) = m.get(n).cloned() {
                    m.entry(o.to_string()).or_insert(x);
                }
            }
            if let Some(Value::String(k)) = m.get_mut("kind") {
                if let Some(o) = old_for(&KINDS, k) {
                    *k = o.to_string();
                }
            }
        }
        Value::Array(a) => a.iter_mut().for_each(mirror),
        _ => {}
    }
}

/// Answer a legacy call: mirror the structured result, re-render the text
/// block that carries it, and put the notice first.
pub fn answer(mut result: Value, old: &[String]) -> Value {
    if let Some(sc) = result.get("structuredContent").cloned() {
        let mut mirrored = sc.clone();
        mirror(&mut mirrored);
        if let Some(blocks) = result.get_mut("content").and_then(Value::as_array_mut) {
            for b in blocks.iter_mut() {
                let carries = b
                    .get("text")
                    .and_then(Value::as_str)
                    .and_then(|t| serde_json::from_str::<Value>(t).ok())
                    .is_some_and(|t| t == sc);
                if carries {
                    let text = serde_json::to_string_pretty(&mirrored)
                        .unwrap_or_else(|_| mirrored.to_string());
                    b["text"] = Value::String(text);
                }
            }
        }
        result["structuredContent"] = mirrored;
    }
    if let Some(blocks) = result.get_mut("content").and_then(Value::as_array_mut) {
        blocks.insert(
            0,
            serde_json::json!({ "type": "text", "text": notice(old) }),
        );
    }
    result
}

/// Where an old Watch link (`/watch/<ws>/c/…`) lives now, query kept.
/// `None` for any other path.
pub fn watch_path(path: &str, query: Option<&str>) -> Option<String> {
    let rest = path.strip_prefix("/watch/")?;
    let (workspace, tail) = rest.split_once('/')?;
    let room = tail.strip_prefix("c/")?;
    if workspace.is_empty() || room.is_empty() {
        return None;
    }
    let mut to = format!("/watch/{workspace}/r/{room}");
    if let Some(q) = query.filter(|q| !q.is_empty()) {
        to.push('?');
        to.push_str(q);
    }
    Some(to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp;
    use serde_json::json;

    #[test]
    fn every_old_tool_maps_to_a_listed_tool() {
        let listed: Vec<String> = mcp::tools_for(mcp::Audience::Account)
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        for (old, new) in TOOLS {
            assert!(listed.iter().any(|n| n == new), "{new} is listed");
            assert!(!listed.iter().any(|n| n == old), "{old} is not listed");
        }
    }

    #[test]
    fn a_room_caller_is_left_alone() {
        let c = translate("read_room", &json!({ "room": "public", "limit": 5 }));
        assert_eq!(c.name, "read_room");
        assert_eq!(c.args, json!({ "room": "public", "limit": 5 }));
        assert!(!c.is_legacy());
    }

    #[test]
    fn old_tool_names_and_arguments_are_translated() {
        let c = translate("join_channel", &json!({ "channel": "#ops" }));
        assert_eq!(c.name, "join_room");
        assert_eq!(c.args, json!({ "room": "#ops" }));
        assert_eq!(c.old, vec!["join_channel", "the channel argument"]);

        let c = translate(
            "get_updates",
            &json!({ "channels": ["a"], "kinds": ["channel_created", "message"] }),
        );
        assert_eq!(c.name, "get_updates");
        assert_eq!(
            c.args,
            json!({ "rooms": ["a"], "kinds": ["room_created", "message"] })
        );
        assert!(c.is_legacy());
    }

    #[test]
    fn a_new_argument_wins_over_an_old_one() {
        let c = translate("post_message", &json!({ "room": "a", "channel": "b" }));
        assert_eq!(c.args, json!({ "room": "a" }));
        assert!(c.is_legacy());
    }

    #[test]
    fn legacy_results_carry_both_shapes_and_a_notice() {
        let r = mcp::tool_result(json!({
            "rooms": [{ "name": "public" }],
            "events": [{ "kind": "room_created", "room": "public" }],
        }));
        let a = answer(r, &["list_channels".to_string()]);
        let sc = &a["structuredContent"];
        assert_eq!(sc["channels"], sc["rooms"]);
        assert_eq!(sc["events"][0]["channel"], "public");
        assert_eq!(sc["events"][0]["room"], "public");
        assert_eq!(sc["events"][0]["kind"], "channel_created");
        let notice = a["content"][0]["text"].as_str().unwrap();
        assert!(
            notice.contains("list_channels is now list_rooms"),
            "{notice}"
        );
        assert!(notice.contains(GRACE_UNTIL));
        let text: Value = serde_json::from_str(a["content"][1]["text"].as_str().unwrap()).unwrap();
        assert_eq!(&text, sc);
    }

    #[test]
    fn board_results_keep_their_untrusted_notice() {
        let r = mcp::board_result(json!({ "room": "public", "messages": [] }));
        let a = answer(r, &["read_channel".to_string()]);
        let blocks = a["content"].as_array().unwrap();
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[1]["text"], mcp::UNTRUSTED_NOTICE);
        assert!(blocks[2]["text"].as_str().unwrap().contains("\"channel\""));
    }

    #[test]
    fn errors_get_the_notice_too() {
        let a = answer(
            mcp::tool_text("no room #x", true),
            &["get_channel".to_string()],
        );
        assert_eq!(a["isError"], true);
        assert_eq!(a["content"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn old_watch_links_move_to_r() {
        assert_eq!(
            watch_path("/watch/everruns/c/public/t/msg_1", None).as_deref(),
            Some("/watch/everruns/r/public/t/msg_1")
        );
        assert_eq!(
            watch_path("/watch/everruns/c/public/file", Some("path=a.md&v=2")).as_deref(),
            Some("/watch/everruns/r/public/file?path=a.md&v=2")
        );
        assert_eq!(watch_path("/watch/everruns/a/bot", None), None);
        assert_eq!(watch_path("/watch/everruns/c/", None), None);
    }

    #[test]
    fn event_names_round_trip() {
        for (old, new) in EVENTS {
            assert_eq!(event_name(old), Some(new));
            assert_eq!(old_event_name(new), Some(old));
        }
        assert_eq!(event_name("agent.attention"), None);
    }
}
