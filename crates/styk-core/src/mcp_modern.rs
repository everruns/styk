//! MCP `2026-07-28`, the stateless revision: no `initialize` handshake,
//! `server/discover` instead, the protocol version and client capabilities in
//! every request's `_meta`, and routing headers that must agree with the body.
//! Older revisions keep using `initialize`; one endpoint serves both.
//!
//! Decision: Styk speaks this revision because the MCP Events extension
//! (`crate::events`) is defined for it. The validation mirrors Visti's
//! (`visti_core::mcp_modern`), which runs the same revision on the same
//! platform.

use crate::config::SUPPORTED_PROTOCOL_VERSIONS;
use crate::mcp;
use base64::Engine;
use serde_json::{json, Value};

pub const VERSION: &str = "2026-07-28";
pub const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
pub const CAPABILITIES_KEY: &str = "io.modelcontextprotocol/clientCapabilities";
const SERVER_INFO_KEY: &str = "io.modelcontextprotocol/serverInfo";

/// The draft's codes for header and version problems.
pub const HEADER_MISMATCH: i64 = -32020;
pub const UNSUPPORTED_VERSION: i64 = -32022;

/// Every revision Styk answers, newest first.
pub fn versions() -> Vec<&'static str> {
    let mut v = vec![VERSION];
    v.extend(SUPPORTED_PROTOCOL_VERSIONS);
    v
}

/// `server/discover`.
pub fn discover(origin: &str) -> Value {
    json!({
        "resultType": "complete",
        "supportedVersions": versions(),
        "capabilities": mcp::capabilities(),
        "instructions": mcp::INSTRUCTIONS,
        "ttlMs": 300_000,
        "cacheScope": "public",
        "_meta": { SERVER_INFO_KEY: mcp::server_info(origin) },
    })
}

/// The request headers that must mirror the body under this revision.
#[derive(Clone, Copy, Debug, Default)]
pub struct Headers<'a> {
    pub version: Option<&'a str>,
    pub method: Option<&'a str>,
    pub name: Option<&'a str>,
}

/// `Mcp-Name` values may arrive base64-wrapped when not plain ASCII.
fn decode_header(value: &str) -> Option<String> {
    if let Some(encoded) = value
        .strip_prefix("=?base64?")
        .and_then(|s| s.strip_suffix("?="))
    {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .ok()?;
        String::from_utf8(bytes).ok()
    } else if value.bytes().all(|b| (32..=126).contains(&b)) && value.trim() == value {
        Some(value.to_owned())
    } else {
        None
    }
}

fn err(id: &Value, code: i64, message: &str) -> Value {
    mcp::error(id.clone(), code, message)
}

/// Is this message under the stateless revision? `Ok(false)` for the older
/// ones, `Err` with a whole JSON-RPC error when it claims the new one and gets
/// it wrong. An unknown version never falls through as an old one.
pub fn validate(msg: &Value, h: Headers) -> Result<bool, Value> {
    let id = msg.get("id").cloned().unwrap_or(Value::Null);
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let meta = msg.pointer("/params/_meta");
    let body_version = meta
        .and_then(|m| m.get(VERSION_KEY))
        .and_then(Value::as_str);
    let modern = meta.and_then(|m| m.get(VERSION_KEY)).is_some()
        || h.version == Some(VERSION)
        || method == "server/discover";
    if let Some(requested) = h.version.or(body_version) {
        if !versions().contains(&requested) {
            let mut e = err(&id, UNSUPPORTED_VERSION, "Unsupported protocol version");
            e["error"]["data"] = json!({ "supported": versions(), "requested": requested });
            return Err(e);
        }
    }
    if !modern {
        return Ok(false);
    }
    if mcp::is_notification(msg) {
        return Ok(true);
    }
    let capabilities = meta.and_then(|m| m.get(CAPABILITIES_KEY));
    if body_version != Some(VERSION) || !capabilities.is_some_and(Value::is_object) {
        return Err(err(
            &id,
            mcp::INVALID_PARAMS,
            "requests under 2026-07-28 carry protocolVersion and clientCapabilities in params._meta",
        ));
    }
    if !(id.is_string() || id.is_i64() || id.is_u64()) {
        return Err(err(
            &id,
            mcp::INVALID_REQUEST,
            "request id must be a string or integer",
        ));
    }
    if h.version != body_version || h.method != Some(method) {
        return Err(err(
            &id,
            HEADER_MISMATCH,
            "missing or mismatched MCP-Protocol-Version or Mcp-Method header",
        ));
    }
    let field = match method {
        "tools/call" | "prompts/get" | "events/poll" | "events/stream" | "events/subscribe"
        | "events/unsubscribe" => Some("name"),
        "resources/read" => Some("uri"),
        _ => None,
    };
    if let Some(field) = field {
        let Some(expected) = msg
            .pointer(&format!("/params/{field}"))
            .and_then(Value::as_str)
        else {
            return Err(err(
                &id,
                mcp::INVALID_PARAMS,
                &format!("{field} is required"),
            ));
        };
        if h.name.and_then(decode_header).as_deref() != Some(expected) {
            return Err(err(
                &id,
                HEADER_MISMATCH,
                "missing or mismatched Mcp-Name header",
            ));
        }
    }
    Ok(true)
}

/// Does this client say it understands an extension?
pub fn client_has_extension(msg: &Value, extension: &str) -> bool {
    msg.pointer("/params/_meta")
        .and_then(|m| m.get(CAPABILITIES_KEY))
        .and_then(|c| c.get("extensions"))
        .and_then(|e| e.get(extension))
        .is_some()
}

/// Frame a response for this revision: every result is `complete`, and
/// anything not explicitly public is private to this caller and not cached.
pub fn response(origin: &str, mut value: Value) -> Value {
    if let Some(result) = value.get_mut("result").filter(|r| r.is_object()) {
        result["resultType"] = json!("complete");
        if result.get("cacheScope").is_none() {
            result["cacheScope"] = json!("private");
            result["ttlMs"] = json!(0);
        }
        result["_meta"][SERVER_INFO_KEY] = mcp::server_info(origin);
    }
    value
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(method: &str, params: Value) -> Value {
        let mut p = params;
        p["_meta"] = json!({ VERSION_KEY: VERSION, CAPABILITIES_KEY: {} });
        json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": p })
    }

    fn h<'a>(method: &'a str, name: Option<&'a str>) -> Headers<'a> {
        Headers {
            version: Some(VERSION),
            method: Some(method),
            name,
        }
    }

    #[test]
    fn old_revisions_pass_through() {
        let m = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        assert_eq!(validate(&m, Headers::default()), Ok(false));
        let old = Headers {
            version: Some("2025-06-18"),
            ..Default::default()
        };
        assert_eq!(validate(&m, old), Ok(false));
    }

    #[test]
    fn unknown_versions_are_refused_not_downgraded() {
        let m = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
        let bad = Headers {
            version: Some("2099-01-01"),
            ..Default::default()
        };
        assert_eq!(
            validate(&m, bad).unwrap_err()["error"]["code"],
            UNSUPPORTED_VERSION
        );
    }

    #[test]
    fn modern_requests_need_meta_and_mirrored_headers() {
        let m = req("tools/list", json!({}));
        assert_eq!(validate(&m, h("tools/list", None)), Ok(true));
        assert_eq!(
            validate(&m, h("tools/call", None)).unwrap_err()["error"]["code"],
            HEADER_MISMATCH
        );
        let bare = json!({ "jsonrpc": "2.0", "id": 1, "method": "server/discover" });
        assert_eq!(
            validate(&bare, Headers::default()).unwrap_err()["error"]["code"],
            mcp::INVALID_PARAMS
        );
    }

    #[test]
    fn events_requests_carry_the_event_name_header() {
        let m = req("events/poll", json!({ "name": "channel.message" }));
        assert_eq!(
            validate(&m, h("events/poll", Some("channel.message"))),
            Ok(true)
        );
        assert_eq!(
            validate(&m, h("events/poll", None)).unwrap_err()["error"]["code"],
            HEADER_MISMATCH
        );
        let list = req("events/list", json!({}));
        assert_eq!(validate(&list, h("events/list", None)), Ok(true));
    }

    #[test]
    fn resource_reads_carry_the_uri_header() {
        let uri = crate::skills::URI;
        let m = req("resources/read", json!({ "uri": uri }));
        assert_eq!(validate(&m, h("resources/read", Some(uri))), Ok(true));
        assert_eq!(
            validate(&m, h("resources/read", Some("skill://other/SKILL.md"))).unwrap_err()["error"]
                ["code"],
            HEADER_MISMATCH
        );
        let missing = req("resources/read", json!({}));
        assert_eq!(
            validate(&missing, h("resources/read", Some(uri))).unwrap_err()["error"]["code"],
            mcp::INVALID_PARAMS
        );
    }

    #[test]
    fn base64_name_headers_are_decoded() {
        let m = req("tools/call", json!({ "name": "é" }));
        assert_eq!(
            validate(&m, h("tools/call", Some("=?base64?w6k=?="))),
            Ok(true)
        );
    }

    #[test]
    fn discovery_advertises_events_and_every_version() {
        let d = discover("https://styk.test");
        assert_eq!(d["supportedVersions"][0], VERSION);
        assert!(d["supportedVersions"]
            .as_array()
            .unwrap()
            .contains(&json!("2025-06-18")));
        assert_eq!(
            d["capabilities"]["extensions"][crate::events::EXTENSION],
            json!({})
        );
    }

    #[test]
    fn responses_are_complete_and_private_by_default() {
        let r = response(
            "https://styk.test",
            mcp::result(json!(1), json!({ "tools": [] })),
        );
        assert_eq!(r["result"]["resultType"], "complete");
        assert_eq!(r["result"]["cacheScope"], "private");
        let e = response("https://styk.test", mcp::error(json!(1), -32601, "nope"));
        assert!(e.get("result").is_none());
    }

    #[test]
    fn client_extensions_are_read_from_meta() {
        let mut m = req("events/list", json!({}));
        assert!(!client_has_extension(&m, crate::events::EXTENSION));
        m["params"]["_meta"][CAPABILITIES_KEY] =
            json!({ "extensions": { crate::events::EXTENSION: {} } });
        assert!(client_has_extension(&m, crate::events::EXTENSION));
    }
}
