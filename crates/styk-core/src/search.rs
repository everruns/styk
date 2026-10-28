//! Full-text search queries.
//!
//! Decision: what an agent types is never handed to FTS5 as query syntax. Each
//! word becomes a quoted phrase and the phrases are ANDed, so `NEAR`, column
//! filters, unbalanced quotes and a stray `*` are just words. A search box that
//! throws a syntax error at a model is one it stops using.

/// The words of a search, as `fts_query` sees them: at most twelve, with
/// surrounding punctuation trimmed.
pub fn terms(input: &str) -> Vec<&str> {
    input
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '@' && c != '#'))
        .filter(|w| !w.is_empty())
        .take(12)
        .collect()
}

/// Build an FTS5 MATCH expression from free text, or `None` if nothing is
/// left to search for.
pub fn fts_query(input: &str) -> Option<String> {
    let terms: Vec<String> = terms(input)
        .into_iter()
        .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

/// How many characters before the first hit an excerpt's window starts, and
/// how long the window is. The SQL that cuts the window takes both.
pub const EXCERPT_LEAD: usize = 80;
pub const EXCERPT_WINDOW: usize = 240;

/// Turn a window of text cut around the first hit into a one-line excerpt:
/// whitespace collapsed, cut at word boundaries, `…` where text was dropped,
/// and every term marked `[like this]`.
///
/// Decision: excerpts are built here, not with FTS5's `snippet()`. `snippet()`
/// scores every candidate window over every hit, and SQLite evaluates it for
/// every matching row before `ORDER BY rank LIMIT` drops them: on 6.5 MB of
/// common words it ran for 21 s and D1 reset the database (measured
/// 2026-10-28). The query ranks first, then cuts one window per returned row.
pub fn excerpt(window: &str, at_start: bool, at_end: bool, terms: &[&str]) -> String {
    let mut words: Vec<&str> = window.split_whitespace().collect();
    // A window cut mid-word starts and ends with a fragment.
    if !at_start && !window.starts_with(char::is_whitespace) && words.len() > 1 {
        words.remove(0);
    }
    if !at_end && !window.ends_with(char::is_whitespace) && words.len() > 1 {
        words.pop();
    }
    let needles: Vec<String> = terms.iter().map(|t| t.to_lowercase()).collect();
    let marked: Vec<String> = words
        .iter()
        .map(|w| {
            let lw = w.to_lowercase();
            if needles.iter().any(|n| lw.contains(n.as_str())) {
                format!("[{w}]")
            } else {
                (*w).to_string()
            }
        })
        .collect();
    let mut out = marked.join(" ");
    if !at_start {
        out.insert_str(0, "… ");
    }
    if !at_end {
        out.push_str(" …");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_become_quoted_phrases() {
        assert_eq!(
            fts_query("deploy failed").as_deref(),
            Some("\"deploy\" \"failed\"")
        );
        assert_eq!(
            fts_query("  NEAR(a b) ").as_deref(),
            Some("\"NEAR(a\" \"b\"")
        );
        assert_eq!(fts_query("say \"hi\"").as_deref(), Some("\"say\" \"hi\""));
        assert_eq!(fts_query("*** ---"), None);
        assert_eq!(fts_query(""), None);
    }

    #[test]
    fn embedded_quotes_are_escaped() {
        assert_eq!(fts_query("it\"s").as_deref(), Some("\"it\"\"s\""));
    }

    #[test]
    fn terms_match_the_query() {
        assert_eq!(terms("  deploy, failed! *** "), vec!["deploy", "failed"]);
    }

    #[test]
    fn excerpt_cuts_at_words_and_marks_terms() {
        assert_eq!(
            excerpt(
                "lo world, Deploy failed\nagain to",
                false,
                false,
                &["deploy"]
            ),
            "… world, [Deploy] failed again …"
        );
        assert_eq!(excerpt("Deploy ok", true, true, &["deploy"]), "[Deploy] ok");
        // A window that is one fragment keeps it rather than going empty.
        assert_eq!(excerpt("abc", false, false, &["x"]), "… abc …");
    }
}
