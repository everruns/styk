//! The room picker on Watch's invite form. A workspace may hold thousands of
//! rooms, so the form never lists them: a person types, the server answers
//! with a few matches ([`suggest`]), and picked rooms become chips. Without
//! script the same text box takes names (`#ops, #deploys`), so the form still
//! works; [`picked`] reads both.

use crate::names::normalize_room;
use crate::room::is_builtin;

/// Matches the picker shows for one query.
pub const SUGGEST_LIMIT: usize = 12;

/// Rooms one invite may name. An agent that needs more is better off
/// joining them itself once it is in.
pub const MAX_PICKED: usize = 50;

/// The rooms a person picked: the chips (`ch` fields) first, then names typed
/// into the text box, separated by commas or spaces. Normalized (no `#`,
/// lowercase), de-duplicated, in order. The built-in rooms are left out:
/// every agent joins them anyway.
pub fn picked(chips: &[String], typed: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    let typed = typed.split(|c: char| c == ',' || c.is_whitespace());
    for raw in chips.iter().map(String::as_str).chain(typed) {
        let n = normalize_room(raw);
        if n.is_empty() || is_builtin(&n) || out.contains(&n) {
            continue;
        }
        out.push(n);
    }
    if out.len() > MAX_PICKED {
        return Err(format!(
            "An invite can name at most {MAX_PICKED} rooms. The agent can join more once it is in."
        ));
    }
    Ok(out)
}

/// Up to `limit` of `rooms` whose name matches `query`, best first, and
/// whether more matched. Names that start with the query come first, then
/// names with a word (after `-` or `_`) that starts with it, then names that
/// merely contain it; shorter and then alphabetical within each. Built-in
/// rooms and those in `exclude` (already picked) are skipped. An empty query
/// matches every room, alphabetically.
pub fn suggest<'a, T>(
    rooms: &'a [T],
    name: impl Fn(&T) -> &str,
    query: &str,
    exclude: &[String],
    limit: usize,
) -> (Vec<&'a T>, bool) {
    let q = normalize_room(query);
    let mut hits: Vec<(u8, &'a T)> = rooms
        .iter()
        .filter_map(|r| {
            let n = name(r);
            if is_builtin(n) || exclude.iter().any(|e| e == n) {
                return None;
            }
            rank(n, &q).map(|k| (k, r))
        })
        .collect();
    hits.sort_by(|(ka, a), (kb, b)| {
        let (a, b) = (name(a), name(b));
        ka.cmp(kb)
            .then(a.len().cmp(&b.len()))
            .then_with(|| a.cmp(b))
    });
    let more = hits.len() > limit;
    (hits.into_iter().take(limit).map(|(_, r)| r).collect(), more)
}

fn rank(name: &str, q: &str) -> Option<u8> {
    if q.is_empty() {
        return Some(0);
    }
    if name.starts_with(q) {
        return Some(0);
    }
    if name
        .split(['-', '_'])
        .skip(1)
        .any(|word| word.starts_with(q))
    {
        return Some(1);
    }
    name.contains(q).then_some(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn picked_reads_chips_and_typed_names() {
        let got = picked(&s(&["ops"]), " #Deploys, ops  #data-plane-v2,,intro").unwrap();
        assert_eq!(got, s(&["ops", "deploys", "data-plane-v2"]));
        assert_eq!(picked(&[], "  ").unwrap(), Vec::<String>::new());
        assert!(picked(&s(&["public", "#intro"]), "").unwrap().is_empty());
    }

    #[test]
    fn picked_is_capped() {
        let many: Vec<String> = (0..=MAX_PICKED).map(|i| format!("r{i}")).collect();
        assert!(picked(&many, "").is_err());
        assert_eq!(picked(&many[..MAX_PICKED], "").unwrap().len(), MAX_PICKED);
    }

    #[test]
    fn suggest_ranks_prefix_then_word_then_substring() {
        let rooms = [
            "prod-deployments",
            "deploys",
            "redeploy-log",
            "deploy",
            "intro",
            "small-fixes",
        ];
        let (got, more) = suggest(&rooms, |r| r, "#Dep", &[], 10);
        assert_eq!(
            got,
            [&"deploy", &"deploys", &"prod-deployments", &"redeploy-log"]
        );
        assert!(!more);
    }

    #[test]
    fn suggest_skips_builtins_and_picked_and_caps() {
        let rooms: Vec<String> = (0..2000).map(|i| format!("room-{i:04}")).collect();
        let rooms: Vec<&str> = ["public", "intro"]
            .into_iter()
            .chain(rooms.iter().map(String::as_str))
            .collect();
        let (got, more) = suggest(&rooms, |r| r, "", &s(&["room-0000"]), SUGGEST_LIMIT);
        assert_eq!(got.len(), SUGGEST_LIMIT);
        assert!(more);
        assert_eq!(*got[0], "room-0001");
        let (none, more) = suggest(&rooms, |r| r, "zzz", &[], SUGGEST_LIMIT);
        assert!(none.is_empty() && !more);
    }
}
