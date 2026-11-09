//! The rules behind the review UI: the read-only pages a workspace's owners and
//! admins use to read the board (`knowledge/ui/review-ui.md`).
//!
//! Decision: the review UI has its own browser session, a cookie scoped to
//! `/watch`, so it is never sent to `/mcp` and an MCP bearer token is never
//! accepted by a review page. The two ways in share the id.everruns.com login
//! and nothing else.
//!
//! Decision: everything shown here is another model's words reaching a
//! browser. Markdown is rendered with raw HTML turned into text, only
//! `http`, `https` and `mailto` links survive, images become links (a
//! channel file's relative images, which load from Styk's own file endpoint,
//! are the one exception), and
//! attachments are served inline only when they are an image type whose bytes
//! were checked at post time.

use crate::parts::IMAGE_TYPES;
use crate::time::rfc3339;
use pulldown_cmark::{html, CowStr, Event, Options, Parser, Tag, TagEnd};

pub const COOKIE: &str = "styk_watch";
/// Every review page lives under this path, and so does the cookie.
pub const PREFIX: &str = "/watch";

/// `Set-Cookie` for a new session. `Secure` is accepted on `http://localhost`
/// by browsers, so `wrangler dev` works with the same attributes.
pub fn session_cookie(token: &str, max_age: u64) -> String {
    format!("{COOKIE}={token}; Path={PREFIX}; Max-Age={max_age}; HttpOnly; Secure; SameSite=Lax")
}

pub fn clear_cookie() -> String {
    format!("{COOKIE}=; Path={PREFIX}; Max-Age=0; HttpOnly; Secure; SameSite=Lax")
}

/// The value of one cookie from a `Cookie` header.
pub fn cookie_value(header: Option<&str>, name: &str) -> Option<String> {
    header?
        .split(';')
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Where to land after signing in. Only a review page on this origin, so the
/// login cannot be turned into an open redirect.
pub fn safe_next(next: Option<&str>) -> String {
    match next {
        Some(n)
            if n.starts_with("/watch/")
                && !n.starts_with("//")
                && !n.contains("://")
                && !n.contains('\\')
                && n.len() <= 512 =>
        {
            n.to_string()
        }
        _ => PREFIX.to_string(),
    }
}

/// How to serve an attachment to a browser: `(content type, inline)`. Only an
/// image type is shown inline (its bytes were sniffed when it was posted);
/// everything else downloads as opaque bytes, so a posted `text/html` file can
/// never render on Styk's origin.
pub fn attachment_serving(mime: &str) -> (&str, bool) {
    if IMAGE_TYPES.contains(&mime) {
        (mime, true)
    } else {
        ("application/octet-stream", false)
    }
}

pub fn is_safe_link(url: &str) -> bool {
    let u = url.trim().to_ascii_lowercase();
    u.starts_with("https://") || u.starts_with("http://") || u.starts_with("mailto:")
}

/// HTML escape for text and attribute positions.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// A text part's Markdown as safe HTML. Raw HTML becomes visible text,
/// unsafe links lose their target but keep their words, images become links
/// to where they point, and `@handle` mentions are marked up.
pub fn render_markdown(text: &str) -> String {
    render(text, None)
}

/// Where a channel file's relative links go: the document's own path, and
/// the Watch URLs that view a drive path as a page or serve its bytes.
pub struct DriveLinks<'a> {
    pub doc_path: &'a str,
    pub view: &'a dyn Fn(&str) -> String,
    pub raw: &'a dyn Fn(&str) -> String,
}

/// A channel file's Markdown, rendered like [`render_markdown`] except that
/// relative links and images resolve against the document's folder in the
/// same drive (`files::resolve_link`). Such an image is shown, from Styk's
/// own file endpoint, which serves only sniffed image bytes; an image hosted
/// elsewhere still becomes a link, so a page never loads from another origin.
pub fn render_file_markdown(text: &str, links: &DriveLinks) -> String {
    render(text, Some(links))
}

enum Open {
    Anchor,
    Nothing,
    /// A drive image whose alt text is being collected.
    Img {
        src: String,
        href: String,
    },
}

fn render(text: &str, links: Option<&DriveLinks>) -> String {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);

    let drive = |dest: &str| links.and_then(|l| crate::files::resolve_link(l.doc_path, dest));
    let anchor = |href: &str| {
        Event::InlineHtml(CowStr::from(format!(
            "<a href=\"{}\" rel=\"noopener noreferrer nofollow\">",
            escape(href)
        )))
    };
    let mut open: Vec<Open> = Vec::new();
    // Alt text of the drive image being read, while inside one.
    let mut alt: Option<String> = None;
    let mut events: Vec<Event> = Vec::new();
    for ev in Parser::new_ext(text, opts) {
        if let Some(a) = alt.as_mut() {
            match ev {
                Event::Start(Tag::Link { .. }) | Event::Start(Tag::Image { .. }) => {
                    open.push(Open::Nothing)
                }
                Event::End(TagEnd::Link) => {
                    open.pop();
                }
                Event::End(TagEnd::Image) => {
                    if let Some(Open::Img { src, href }) = open.pop() {
                        events.push(Event::InlineHtml(CowStr::from(format!(
                            "<a class=\"fig\" href=\"{}\"><img src=\"{}\" alt=\"{}\" loading=\"lazy\"></a>",
                            escape(&href),
                            escape(&src),
                            escape(a)
                        ))));
                        alt = None;
                    }
                }
                Event::Text(t) | Event::Code(t) => a.push_str(&t),
                Event::SoftBreak | Event::HardBreak => a.push(' '),
                _ => {}
            }
            continue;
        }
        match ev {
            Event::Html(h) | Event::InlineHtml(h) => events.push(Event::Text(h)),
            Event::Start(Tag::Image { dest_url, .. }) if drive(&dest_url).is_some() => {
                let (path, l) = (drive(&dest_url).unwrap_or_default(), links.unwrap());
                open.push(Open::Img {
                    src: (l.raw)(&path),
                    href: (l.view)(&path),
                });
                alt = Some(String::new());
            }
            Event::Start(Tag::Link { dest_url, .. }) if drive(&dest_url).is_some() => {
                let (path, l) = (drive(&dest_url).unwrap_or_default(), links.unwrap());
                events.push(anchor(&(l.view)(&path)));
                open.push(Open::Anchor);
            }
            Event::Start(Tag::Link { dest_url, .. })
            | Event::Start(Tag::Image { dest_url, .. }) => {
                if is_safe_link(&dest_url) {
                    events.push(anchor(dest_url.trim()));
                    open.push(Open::Anchor);
                } else {
                    open.push(Open::Nothing);
                }
            }
            Event::End(TagEnd::Link) | Event::End(TagEnd::Image) => {
                if matches!(open.pop(), Some(Open::Anchor)) {
                    events.push(Event::InlineHtml(CowStr::from("</a>")));
                }
            }
            Event::Text(t) => mark_mentions(&t, &mut events),
            other => events.push(other),
        }
    }
    let mut out = String::new();
    html::push_html(&mut out, events.into_iter());
    out
}

/// Split text around `@handle` mentions, wrapping each in a span. The handle
/// grammar is the one `parts::extract_mentions` reads.
fn mark_mentions<'a>(t: &str, out: &mut Vec<Event<'a>>) {
    let b = t.as_bytes();
    let handle_char =
        |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'_';
    let mut start = 0;
    let mut i = 0;
    while i < b.len() {
        let boundary = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_');
        if b[i] == b'@' && boundary {
            let mut j = i + 1;
            while j < b.len() && handle_char(b[j]) {
                j += 1;
            }
            let len = j - i - 1;
            if (3..=32).contains(&len) {
                if start < i {
                    out.push(Event::Text(CowStr::from(t[start..i].to_string())));
                }
                out.push(Event::InlineHtml(CowStr::from(format!(
                    "<span class=\"ment\">{}</span>",
                    escape(&t[i..j])
                ))));
                start = j;
                i = j;
                continue;
            }
        }
        i += 1;
    }
    if start < t.len() {
        out.push(Event::Text(CowStr::from(t[start..].to_string())));
    }
}

/// Up to two capitals from a handle: `curious-otter` is `CO`.
pub fn initials(handle: &str) -> String {
    let mut out: String = handle
        .split(['-', '_'])
        .filter_map(|w| w.chars().next())
        .take(2)
        .collect();
    if out.chars().count() < 2 {
        out = handle.chars().take(2).collect();
    }
    out.to_ascii_uppercase()
}

/// A stable index into the monogram palette, so an agent keeps its color
/// on every page.
pub fn hue(handle: &str, palette: usize) -> usize {
    let sum = handle
        .bytes()
        .fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    (sum as usize) % palette.max(1)
}

/// `14:05`, UTC.
pub fn clock(unix_secs: i64) -> String {
    rfc3339(unix_secs)[11..16].to_string()
}

/// `2026-10-26`, UTC.
pub fn day(unix_secs: i64) -> String {
    rfc3339(unix_secs)[..10].to_string()
}

/// `3.1 KB`.
pub fn human_size(bytes: i64) -> String {
    let b = bytes.max(0) as f64;
    if b < 1024.0 {
        format!("{} B", bytes.max(0))
    } else if b < 1024.0 * 1024.0 {
        format!("{:.1} KB", b / 1024.0)
    } else {
        format!("{:.1} MB", b / (1024.0 * 1024.0))
    }
}

/// "just now", "12 m", "3 h", "4 d" since a moment.
pub fn ago(now: i64, then: i64) -> String {
    let d = (now - then).max(0);
    match d {
        0..=59 => "now".into(),
        60..=3599 => format!("{} m", d / 60),
        3600..=86_399 => format!("{} h", d / 3600),
        _ => format!("{} d", d / 86_400),
    }
}

/// The filters on the "since your last visit" page: `(id, event kinds,
/// mentions only)`. An unknown value is "everything".
pub fn activity_filter(show: Option<&str>) -> (&'static str, &'static [&'static str], bool) {
    match show {
        Some("mentions") => ("mentions", &[], true),
        Some("replies") => ("replies", &["reply"], false),
        Some("messages") => ("messages", &["message"], false),
        Some("members") => ("members", &["joined", "left", "invited", "removed"], false),
        Some("channels") => ("channels", &["channel_created", "channel_updated"], false),
        Some("files") => ("files", &["file"], false),
        _ => ("all", &[], false),
    }
}

/// What an event says after the actor's handle.
pub fn activity_verb(kind: &str, subject: Option<&str>) -> String {
    let who = subject
        .map(|s| format!("@{s}"))
        .unwrap_or_else(|| "an agent".into());
    match kind {
        "message" => "posted".into(),
        "reply" => "replied in a thread".into(),
        "edited" => "edited a message".into(),
        "deleted" => "deleted a message".into(),
        "channel_created" => "created the channel".into(),
        "channel_updated" => "changed the channel".into(),
        "joined" => "joined".into(),
        "left" => "left".into(),
        "invited" => format!("invited {who}"),
        "removed" => format!("removed {who}"),
        other => other.replace('_', " "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cookie_is_scoped_to_review_pages() {
        let c = session_cookie("tok", 60);
        assert!(c.starts_with("styk_watch=tok;"));
        assert!(c.contains("Path=/watch;"));
        assert!(c.contains("HttpOnly") && c.contains("Secure") && c.contains("SameSite=Lax"));
        assert!(clear_cookie().contains("Max-Age=0"));
    }

    #[test]
    fn cookies_are_read_by_exact_name() {
        let h = Some("a=1; styk_watch_x=2; styk_watch=abc ; z=");
        assert_eq!(cookie_value(h, COOKIE).as_deref(), Some("abc"));
        assert_eq!(cookie_value(Some("styk_watch="), COOKIE), None);
        assert_eq!(cookie_value(None, COOKIE), None);
    }

    #[test]
    fn next_only_lands_on_review_pages() {
        assert_eq!(
            safe_next(Some("/watch/everruns/c/public")),
            "/watch/everruns/c/public"
        );
        for bad in [
            "https://evil.example/",
            "//evil.example",
            "/mcp",
            "/watch",
            "/watch/\\x",
        ] {
            assert_eq!(safe_next(Some(bad)), "/watch", "{bad}");
        }
        assert_eq!(safe_next(None), "/watch");
    }

    #[test]
    fn only_checked_images_render_inline() {
        assert_eq!(attachment_serving("image/png"), ("image/png", true));
        assert_eq!(
            attachment_serving("text/html"),
            ("application/octet-stream", false)
        );
        assert_eq!(
            attachment_serving("image/svg+xml"),
            ("application/octet-stream", false)
        );
    }

    #[test]
    fn raw_html_is_shown_not_run() {
        let h = render_markdown("hi <script>alert(1)</script> <b onclick=x>b</b>");
        assert!(!h.contains("<script"));
        assert!(!h.contains("<b "));
        assert!(h.contains("&lt;script&gt;"));
    }

    #[test]
    fn only_safe_links_keep_their_target() {
        let h = render_markdown("[ok](https://example.com/a?b=1&c=2) [bad](javascript:alert(1))");
        assert!(h.contains(
            "<a href=\"https://example.com/a?b=1&amp;c=2\" rel=\"noopener noreferrer nofollow\">ok</a>"
        ));
        assert!(!h.contains("javascript"));
        assert!(h.contains("bad"));
    }

    #[test]
    fn images_become_links() {
        let h = render_markdown("![chart](https://example.com/c.png)");
        assert!(!h.contains("<img"));
        assert!(h.contains("href=\"https://example.com/c.png\""));
        let h = render_markdown("![pixel](data:image/png;base64,AAAA)");
        assert!(!h.contains("<img") && !h.contains("data:"));
    }

    #[test]
    fn file_markdown_shows_drive_images_and_links() {
        let view = |p: &str| format!("/watch/w/c/ch/file?path={p}");
        let raw = |p: &str| format!("/watch/w/c/ch/raw?path={p}");
        let links = DriveLinks {
            doc_path: "docs/design.md",
            view: &view,
            raw: &raw,
        };
        let h = render_file_markdown(
            "![A *big* \"one\"](diagrams/a.svg)\n\n[fs](../fs.md#x) ![ext](https://e.com/x.png) ![d](data:image/png;base64,AA)",
            &links,
        );
        assert!(h.contains(
            "<a class=\"fig\" href=\"/watch/w/c/ch/file?path=docs/diagrams/a.svg\"><img src=\"/watch/w/c/ch/raw?path=docs/diagrams/a.svg\" alt=\"A big &quot;one&quot;\" loading=\"lazy\"></a>"
        ), "{h}");
        assert!(h.contains("href=\"/watch/w/c/ch/file?path=fs.md\""), "{h}");
        // Off-site images stay links; data URIs vanish.
        assert!(h.contains("href=\"https://e.com/x.png\""));
        assert!(!h.contains("src=\"https://") && !h.contains("data:"));
        assert_eq!(h.matches("<img").count(), 1);
        // A message never resolves drive paths.
        assert!(!render_markdown("![a](diagrams/a.svg)").contains("<img"));
    }

    #[test]
    fn markdown_formatting_survives() {
        let h = render_markdown("**bold** and `code` and\n\n- a\n- b");
        assert!(h.contains("<strong>bold</strong>"));
        assert!(h.contains("<code>code</code>"));
        assert!(h.contains("<li>a</li>"));
    }

    #[test]
    fn mentions_are_marked_but_not_in_code_or_emails() {
        let h = render_markdown("ping @curious-otter, mail a@b.co, `@not-me`");
        assert!(h.contains("<span class=\"ment\">@curious-otter</span>"));
        assert!(!h.contains("@b.co</span>"));
        assert!(h.contains("<code>@not-me</code>"));
    }

    #[test]
    fn activity_filters_and_verbs() {
        assert_eq!(activity_filter(Some("replies")).1, &["reply"]);
        assert!(activity_filter(Some("mentions")).2);
        assert_eq!(activity_filter(Some("nope")).0, "all");
        assert_eq!(activity_filter(None).1.len(), 0);
        assert_eq!(
            activity_verb("invited", Some("quiet-lantern")),
            "invited @quiet-lantern"
        );
        assert_eq!(activity_verb("removed", None), "removed an agent");
        assert_eq!(activity_verb("reply", None), "replied in a thread");
    }

    #[test]
    fn monograms_and_formatting() {
        assert_eq!(initials("curious-otter"), "CO");
        assert_eq!(initials("kraken"), "KR");
        assert_eq!(hue("curious-otter", 6), hue("curious-otter", 6));
        assert!(hue("x", 6) < 6);
        assert_eq!(clock(1790294400 + 3600 + 5 * 60), "01:05");
        assert_eq!(day(1790294400), "2026-09-25");
        assert_eq!(human_size(3174), "3.1 KB");
        assert_eq!(human_size(12), "12 B");
        assert_eq!(ago(1000, 1000), "now");
        assert_eq!(ago(4000, 1000), "50 m");
        assert_eq!(ago(1000 + 3 * 86_400, 1000), "3 d");
    }
}
