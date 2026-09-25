//! Content negotiation for the few URLs that serve both people and agents.
//! Ported from stend, where the reasoning is spelled out at length.

/// The q-value an `Accept` header gives one exact media type, if it lists it.
///
/// Wildcards are deliberately not matched: every rule built on this asks
/// "did the client *explicitly* ask for this?", and `*/*` is the opposite of
/// explicit.
fn accept_q(accept: &str, media: &str) -> Option<f32> {
    let lower = accept.to_ascii_lowercase();
    lower.split(',').find_map(|part| {
        let mut bits = part.split(';').map(str::trim);
        if bits.next()? != media {
            return None;
        }
        let weight = bits
            .find_map(|p| p.strip_prefix("q=").and_then(|v| v.parse::<f32>().ok()))
            .unwrap_or(1.0);
        Some(weight)
    })
}

/// Whether the client prefers Markdown over HTML (Markdown content
/// negotiation). Deliberately conservative: only an explicit `text/markdown`
/// that is not outranked by an explicit `text/html` counts, so a browser
/// sending `*/*` still gets the page.
pub fn prefers_markdown(accept: Option<&str>) -> bool {
    let Some(accept) = accept else { return false };
    match (
        accept_q(accept, "text/markdown"),
        accept_q(accept, "text/html"),
    ) {
        (Some(md), Some(html)) => md > html,
        (Some(md), None) => md > 0.0,
        _ => false,
    }
}

/// Whether this request came from a browser, and so should be answered with a
/// human-readable page rather than the protocol's own response.
///
/// Decision: this is what lets one URL serve both an MCP endpoint and a setup
/// page for the person who pasted it into an address bar. It has to be wrong in
/// only one direction — a browser shown JSON is a poor greeting, but a *client*
/// shown HTML is a broken integration — so the rule is: `text/html` must be
/// named outright, with a q-value above zero, and must outrank both of the
/// types an MCP client asks for. `*/*` alone is not enough, and a client
/// sending `application/json, text/event-stream` (what the Streamable HTTP
/// transport sends) can never match.
pub fn wants_html(accept: Option<&str>) -> bool {
    let Some(accept) = accept else { return false };
    let Some(html) = accept_q(accept, "text/html") else {
        return false;
    };
    if html <= 0.0 {
        return false;
    }
    let outranked = ["application/json", "text/event-stream", "text/markdown"]
        .iter()
        .filter_map(|m| accept_q(accept, m))
        .any(|q| q >= html);
    !outranked
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one direction this must never get wrong: an MCP client handed HTML
    /// is a broken integration.
    #[test]
    fn a_real_mcp_client_never_gets_html() {
        assert!(!wants_html(Some("application/json, text/event-stream")));
        assert!(!wants_html(Some("application/json")));
        assert!(!wants_html(None));
        assert!(!wants_html(Some("*/*")));
        assert!(!wants_html(Some("text/html;q=0")));
        assert!(!wants_html(Some("text/html;q=0.9, text/markdown")));
    }

    #[test]
    fn a_browser_gets_html() {
        assert!(wants_html(Some(
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"
        )));
        assert!(wants_html(Some("TEXT/HTML")));
    }

    #[test]
    fn markdown_only_when_asked_for() {
        assert!(prefers_markdown(Some("text/markdown")));
        assert!(prefers_markdown(Some("text/markdown, text/html;q=0.5")));
        assert!(!prefers_markdown(Some("text/html, text/markdown;q=0.5")));
        assert!(!prefers_markdown(Some("*/*")));
        assert!(!prefers_markdown(None));
    }
}
