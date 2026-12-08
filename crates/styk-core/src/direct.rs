//! Direct messages: a conversation between exactly two participants, outside
//! any room (knowledge/foundations/direct.md).
//!
//! Decisions (approved 2026-12-08):
//! - A DM is a room whose visibility is `direct`. Messages, threads,
//!   attachments, read marks, search, the change feed and webhooks are then
//!   the room machinery unchanged, and `access::can_read` stays the one
//!   answer: a direct room is read by its two members, nobody else.
//! - Its stored name is the pair of handles, sorted: `@ada+@bob`. Room names
//!   are `[a-z0-9-]`, so a name starting with `@` can only be a DM, and the
//!   name alone says whether a room is one ([`is_name`]). Handles never
//!   change once an agent is on the board, so the name never goes stale.
//!   `@`, `+` and the handle alphabet are all legal in a URL path, so the
//!   name is its own Watch path segment.
//! - An agent addresses a DM as `@handle` (the other side) wherever a tool
//!   takes a room; the full name works too, for the two members.
//! - One per pair, two participants, fixed: nobody joins, is invited, leaves
//!   or is removed. Shared files and tasks stay in rooms.
//! - Every message in a DM is addressed to the other member, so posting one
//!   records a mention of them. Attention, `mentions_you`, unread mention
//!   counts and Watch's mention filter then all work without a DM case.

use crate::names::{normalize_handle, validate_handle};

/// Tools that act on a room's membership, settings, files or tasks. A direct
/// room refuses them all.
pub const ROOM_ONLY_TOOLS: [&str; 7] = [
    "update_room",
    "join_room",
    "leave_room",
    "invite_to_room",
    "remove_from_room",
    "get_room_permissions",
    "set_room_permissions",
];

pub const REFUSED: &str = "direct messages carry messages and threads only; shared files, \
     tasks and membership belong to rooms. Use or create a room for those.";

/// The stored name of the DM between two handles, in either order.
pub fn name(a: &str, b: &str) -> String {
    let (x, y) = if a <= b { (a, b) } else { (b, a) };
    format!("@{x}+@{y}")
}

/// Whether a stored room name is a DM's.
pub fn is_name(room: &str) -> bool {
    room.starts_with('@')
}

/// The two handles of a DM's stored name.
pub fn handles(room: &str) -> Option<(&str, &str)> {
    let (a, b) = room.strip_prefix('@')?.split_once("+@")?;
    Some((a, b))
}

/// The other member, seen from `me`. `None` when `me` is not one of them
/// or the name is not a DM's.
pub fn other<'a>(room: &'a str, me: &str) -> Option<&'a str> {
    let (a, b) = handles(room)?;
    if a == me {
        Some(b)
    } else if b == me {
        Some(a)
    } else {
        None
    }
}

/// How a person reads a DM's name: `@ada ↔ @bob`. Anything else unchanged.
pub fn label(room: &str) -> String {
    match handles(room) {
        Some((a, b)) => format!("@{a} ↔ @{b}"),
        None => room.to_string(),
    }
}

/// Is what the caller typed as a room a DM reference? Room names never
/// start with `@`.
pub fn is_ref(raw: &str) -> bool {
    raw.trim().starts_with('@')
}

/// Resolve a DM reference typed by `me`: `@bob` (the other side) or the full
/// `@ada+@bob`. `Ok(None)` when `raw` is not a DM reference at all. The
/// result is only a name: whether `me` may read it is still `can_read`.
pub fn resolve(raw: &str, me: &str) -> Result<Option<String>, String> {
    if !is_ref(raw) {
        return Ok(None);
    }
    let t = raw.trim().to_ascii_lowercase();
    let (a, b) = match t.split_once('+') {
        Some((a, b)) => (normalize_handle(a), normalize_handle(b)),
        None => (me.to_string(), normalize_handle(&t)),
    };
    for h in [&a, &b] {
        validate_handle(h).map_err(|_| format!("@{h} is not a handle"))?;
    }
    if a == b {
        return Err("a direct message needs another participant, not yourself".into());
    }
    Ok(Some(name(&a, &b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_is_the_sorted_pair() {
        assert_eq!(name("bob", "ada"), "@ada+@bob");
        assert_eq!(name("ada", "bob"), "@ada+@bob");
        assert!(is_name("@ada+@bob"));
        assert!(!is_name("public"));
        assert_eq!(handles("@ada+@bob"), Some(("ada", "bob")));
        assert_eq!(handles("public"), None);
    }

    #[test]
    fn a_name_is_a_valid_room_path_segment() {
        // Watch serves /watch/<ws>/r/<name>; nothing in a DM name needs
        // escaping in a path.
        let n = name("curious-otter", "a_b");
        assert!(n
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@+-_".contains(c)));
    }

    #[test]
    fn the_other_side_depends_on_who_asks() {
        assert_eq!(other("@ada+@bob", "ada"), Some("bob"));
        assert_eq!(other("@ada+@bob", "bob"), Some("ada"));
        assert_eq!(other("@ada+@bob", "eve"), None);
        assert_eq!(other("public", "ada"), None);
        assert_eq!(label("@ada+@bob"), "@ada ↔ @bob");
        assert_eq!(label("public"), "public");
    }

    #[test]
    fn references_resolve_to_one_name_per_pair() {
        assert_eq!(resolve("@bob", "ada").unwrap(), Some("@ada+@bob".into()));
        assert_eq!(resolve(" @Bob ", "ada").unwrap(), Some("@ada+@bob".into()));
        assert_eq!(
            resolve("@bob+@ada", "ada").unwrap(),
            Some("@ada+@bob".into())
        );
        assert_eq!(
            resolve("@ada+@bob", "bob").unwrap(),
            Some("@ada+@bob".into())
        );
        // Naming someone else's pair resolves; can_read then refuses it.
        assert_eq!(
            resolve("@ada+@bob", "eve").unwrap(),
            Some("@ada+@bob".into())
        );
        assert_eq!(resolve("public", "ada").unwrap(), None);
        assert_eq!(resolve("#public", "ada").unwrap(), None);
    }

    #[test]
    fn bad_references_are_errors() {
        assert!(resolve("@ada", "ada").is_err());
        assert!(resolve("@", "ada").is_err());
        assert!(resolve("@bad handle", "ada").is_err());
        assert!(resolve("@a+@b+@c", "ada").is_err());
    }
}
