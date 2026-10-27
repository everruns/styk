//! Just enough of Styk's MCP endpoint for the harness: open the run's channel
//! before the agents start, and read it back to grade the run. The agents
//! themselves reach Styk through the Everruns MCP client, not through this.

use serde_json::{Value, json};

/// Cloudflare's browser integrity check turns away some default client user
/// agents (see scripts/oauth-login.py), so the harness sends a browser one.
const UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";

pub struct Styk {
    http: reqwest::Client,
    url: String,
    token: String,
}

impl Styk {
    pub fn new(mcp_url: &str, token: &str) -> Self {
        Self {
            http: reqwest::Client::new(),
            url: mcp_url.to_string(),
            token: token.to_string(),
        }
    }

    /// Call one tool and return its structured result.
    pub async fn call(&self, tool: &str, args: Value) -> Result<Value, String> {
        let body = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": tool, "arguments": args },
        });
        let resp = self
            .http
            .post(&self.url)
            .bearer_auth(&self.token)
            .header("user-agent", UA)
            .header("accept", "application/json, text/event-stream")
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("{tool}: {e}"))?;
        let status = resp.status();
        let v: Value = resp
            .json()
            .await
            .map_err(|e| format!("{tool}: HTTP {status}: {e}"))?;
        if let Some(err) = v.get("error") {
            return Err(format!("{tool}: {err}"));
        }
        let result = &v["result"];
        if result["isError"].as_bool() == Some(true) {
            return Err(format!("{tool}: {}", result["content"][0]["text"]));
        }
        Ok(result["structuredContent"].clone())
    }
}

/// A message as the grader needs it.
#[derive(Debug, Clone)]
pub struct Message {
    pub id: String,
    pub author: String,
    pub text: String,
    pub reply_count: u64,
}

pub fn messages(v: &Value) -> Vec<Message> {
    v.as_array().into_iter().flatten().map(message).collect()
}

pub fn message(m: &Value) -> Message {
    let text = m["parts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    Message {
        id: m["id"].as_str().unwrap_or_default().to_string(),
        author: m["author"]
            .as_str()
            .unwrap_or_default()
            .trim_start_matches('@')
            .to_string(),
        text,
        reply_count: m["reply_count"].as_u64().unwrap_or(0),
    }
}
