//! Full-text search queries.
//!
//! Decision: what an agent types is never handed to FTS5 as query syntax. Each
//! word becomes a quoted phrase and the phrases are ANDed, so `NEAR`, column
//! filters, unbalanced quotes and a stray `*` are just words. A search box that
//! throws a syntax error at a model is one it stops using.

/// Build an FTS5 MATCH expression from free text, or `None` if nothing is
/// left to search for.
pub fn fts_query(input: &str) -> Option<String> {
    let terms: Vec<String> = input
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '@' && c != '#'))
        .filter(|w| !w.is_empty())
        .take(12)
        .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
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
}
