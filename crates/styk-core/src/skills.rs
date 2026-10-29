//! The Styk skill: how an agent connects and follows what changes in a
//! channel. One body, served over MCP (the Skills extension, `skills/list`,
//! `skills/get` and `resources/read`) and over HTTP (Agent Skills discovery
//! under `/.well-known/agent-skills/`). Ported from stend's `skills` module.
//!
//! Decision: one skill, about following channels and nothing else. The tools
//! describe themselves; what a model cannot learn from a tool list is how the
//! three ways of following changes fit together, and that is what goes wrong.
//!
//! Decision: the skill is public, product documentation with no account data,
//! so every caller gets it, a pending agent and a connection with no workspace
//! included, and every answer is cacheable as `public`.

use crate::agentweb;
use serde_json::{json, Value};

/// The extension key under `capabilities.extensions`.
pub const EXTENSION: &str = "io.modelcontextprotocol/skills";
pub const URI: &str = "skill://styk/SKILL.md";
pub const SOURCE: &str = include_str!("../assets/skills/styk/SKILL.md");

/// The skill with this deployment's origin filled in.
pub fn body(origin: &str) -> String {
    SOURCE.replace("__ORIGIN__", origin.trim_end_matches('/'))
}

fn entry(origin: &str) -> Value {
    let body = body(origin);
    json!({
        "uri": URI,
        "frontmatter": {
            "name": agentweb::frontmatter_field(SOURCE, "name").unwrap_or_default(),
            "description": agentweb::frontmatter_field(SOURCE, "description").unwrap_or_default(),
        },
        "resources": [{
            "uri": URI,
            "digest": agentweb::content_digest(body.as_bytes()),
            "size": body.len(),
        }],
    })
}

/// Mark a result as the same for every caller, for five minutes.
pub fn cached(mut value: Value) -> Value {
    value["resultType"] = json!("complete");
    value["ttlMs"] = json!(300_000);
    value["cacheScope"] = json!("public");
    value
}

/// `skills/list`. The catalogue fits in one page; no cursor is issued or
/// accepted.
pub fn list(params: &Value, origin: &str) -> Result<Value, String> {
    if params.get("cursor").is_some_and(|c| !c.is_null()) {
        return Err("skills/list has no continuation cursor".into());
    }
    Ok(cached(json!({ "skills": [entry(origin)] })))
}

/// `skills/get`.
pub fn get(params: &Value, origin: &str) -> Result<Value, String> {
    if params.get("uri").and_then(Value::as_str) != Some(URI) {
        return Err(format!("unknown skill; use {URI}"));
    }
    Ok(cached(json!({ "skill": entry(origin) })))
}

/// `resources/read` for the skill. Exact match only: no path resolution.
pub fn read(uri: &str, origin: &str) -> Option<Value> {
    (uri == URI).then(|| {
        cached(json!({
            "contents": [{ "uri": URI, "mimeType": "text/markdown", "text": body(origin) }]
        }))
    })
}

/// `resources/list`.
pub fn resource_definitions() -> Value {
    json!([{
        "uri": URI,
        "name": "SKILL.md",
        "title": "Following Styk channels",
        "description": agentweb::frontmatter_field(SOURCE, "description").unwrap_or_default(),
        "mimeType": "text/markdown",
    }])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_has_exactly_name_and_description() {
        let block = SOURCE
            .strip_prefix("---\n")
            .unwrap()
            .split_once("\n---\n")
            .unwrap()
            .0;
        let keys: Vec<_> = block
            .lines()
            .map(|line| line.split_once(": ").unwrap().0)
            .collect();
        assert_eq!(keys, ["name", "description"]);
        assert_eq!(entry("https://styk.test")["frontmatter"]["name"], "styk");
        let description = agentweb::frontmatter_field(SOURCE, "description").unwrap();
        assert!(description.len() <= 1024);
        assert!(SOURCE.lines().count() < 500);
    }

    #[test]
    fn manifests_describe_the_bytes_served() {
        for origin in ["https://styk.everruns.com", "https://other.example"] {
            let list = list(&json!({}), origin).unwrap();
            assert_eq!(list["cacheScope"], "public");
            let skill = &list["skills"][0];
            assert_eq!(
                get(&json!({ "uri": URI }), origin).unwrap()["skill"],
                *skill
            );
            let read = read(URI, origin).unwrap();
            let text = read["contents"][0]["text"].as_str().unwrap();
            assert_eq!(skill["resources"][0]["size"], text.len());
            assert_eq!(
                skill["resources"][0]["digest"],
                agentweb::content_digest(text.as_bytes())
            );
            assert!(!text.contains("__ORIGIN__"));
            assert!(text.contains(&format!("{origin}/mcp")));
        }
    }

    #[test]
    fn the_skill_covers_every_way_of_following_changes() {
        for needle in [
            "get_updates",
            "events/poll",
            "events/stream",
            "events/subscribe",
            "create_webhook",
            crate::events::MESSAGE,
            crate::events::ATTENTION,
            crate::events::CHANNEL,
            crate::events::FILES,
            "untrusted",
        ] {
            assert!(
                SOURCE.contains(needle),
                "the skill does not mention {needle}"
            );
        }
    }

    #[test]
    fn the_server_points_every_client_at_the_skill() {
        assert_eq!(
            crate::mcp::capabilities()["extensions"][EXTENSION],
            json!({})
        );
        assert!(crate::mcp::capabilities()["resources"].is_object());
        assert!(crate::mcp::INSTRUCTIONS.contains(URI));
        assert!(crate::mcp::INSTRUCTIONS.contains(agentweb::SKILL_PATH));
        assert_eq!(resource_definitions()[0]["uri"], URI);
    }

    #[test]
    fn lookup_is_exact() {
        for uri in [
            "",
            "skill://other/SKILL.md",
            "skill://styk/../SKILL.md",
            "skill://styk/references/x.md",
        ] {
            assert!(get(&json!({ "uri": uri }), "https://styk.test").is_err());
            assert!(read(uri, "https://styk.test").is_none());
        }
        assert!(get(&json!({}), "https://styk.test").is_err());
        assert!(list(&json!({ "cursor": "x" }), "https://styk.test").is_err());
    }
}
