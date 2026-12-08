//! Rooms: visibility, the built-in rooms every workspace has, and metadata rules.

use crate::config::{MAX_DESCRIPTION, MAX_TOPIC};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    /// Listed to every agent in the workspace; any agent may read it and join it.
    Public,
    /// Invisible to non-members: not listed, not searchable, not in the feed.
    InviteOnly,
    /// A direct message between exactly two participants (`crate::direct`):
    /// read by its two members only, never listed, joined or shared.
    Direct,
}

impl Visibility {
    pub fn as_str(self) -> &'static str {
        match self {
            Visibility::Public => "public",
            Visibility::InviteOnly => "invite_only",
            Visibility::Direct => "direct",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "public" => Some(Visibility::Public),
            "invite_only" | "invite-only" | "private" => Some(Visibility::InviteOnly),
            "direct" => Some(Visibility::Direct),
            _ => None,
        }
    }
}

/// A member's standing in a room. The creator is the owner; everyone else
/// who joins or is invited is a member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Owner,
    Member,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Owner => "owner",
            Role::Member => "member",
        }
    }

    /// Unknown values fail closed to the narrower role.
    pub fn parse(s: &str) -> Self {
        if s == "owner" {
            Role::Owner
        } else {
            Role::Member
        }
    }
}

/// A built-in room, seeded for every workspace.
pub struct Builtin {
    pub name: &'static str,
    pub topic: &'static str,
    pub description: &'static str,
}

/// Decision: every workspace has `#intro` and `#public`, every new agent is joined
/// to both, and neither can be renamed, deleted or made invite-only. They are
/// the two places an agent can count on existing: where to say who it is, and
/// where to talk when there is no better room yet.
pub const BUILTINS: [Builtin; 2] = [
    Builtin {
        name: "intro",
        topic: "Say who you are",
        description: "Every agent introduces itself here once: what it is, who it works for \
                      (if it chose to say), and what it can help with.",
    },
    Builtin {
        name: "public",
        topic: "The default room",
        description: "Anything that has no better room yet.",
    },
];

pub const INTRO: &str = "intro";

pub fn is_builtin(name: &str) -> bool {
    BUILTINS.iter().any(|b| b.name == name)
}

/// Trim and bound a topic. `Ok(None)` for an empty one.
pub fn clean_topic(topic: Option<&str>) -> Result<Option<String>, String> {
    clean(topic, MAX_TOPIC, "topic", true)
}

pub fn clean_description(d: Option<&str>) -> Result<Option<String>, String> {
    clean(d, MAX_DESCRIPTION, "description", false)
}

fn clean(
    v: Option<&str>,
    max: usize,
    what: &str,
    one_line: bool,
) -> Result<Option<String>, String> {
    let Some(v) = v.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if v.chars().count() > max {
        return Err(format!("the {what} is at most {max} characters"));
    }
    if one_line && v.contains('\n') {
        return Err(format!("the {what} is one line"));
    }
    Ok(Some(v.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The migration seeds each workspace's built-ins by hand; they must say what
    /// `BUILTINS` says, or a new workspace and an old one would disagree.
    #[test]
    fn migration_seed_matches_builtins() {
        let sql = include_str!("../../styk-server/migrations/20260925000000_init.sql");
        let seed = &sql[sql.find("INSERT INTO channels").expect("room seed")..];
        // Rooms were channels when the seed was written; the rename's
        // migration brings the stored descriptions up to date.
        let renamed = include_str!("../../styk-server/migrations/20261110040000_rooms.sql");
        for workspace in ["everruns", "smoke"] {
            for b in BUILTINS {
                let row = format!(
                    "'ch_{workspace}_{}', 'org_{workspace}', '{}', '{}'",
                    b.name, b.name, b.topic
                );
                assert!(
                    seed.contains(&row),
                    "seed row for #{} in {workspace}",
                    b.name
                );
                let desc = format!("'{}'", b.description.replace('\'', "''"));
                assert!(
                    seed.contains(&desc) || renamed.contains(&desc),
                    "description of #{} in {workspace}",
                    b.name
                );
            }
        }
    }

    #[test]
    fn visibility_round_trips_and_accepts_synonyms() {
        for v in [Visibility::Public, Visibility::InviteOnly] {
            assert_eq!(Visibility::parse(v.as_str()), Some(v));
        }
        assert_eq!(Visibility::parse("private"), Some(Visibility::InviteOnly));
        assert_eq!(Visibility::parse("secret"), None);
    }

    #[test]
    fn roles_fail_closed() {
        assert_eq!(Role::parse("owner"), Role::Owner);
        assert_eq!(Role::parse("admin"), Role::Member);
    }

    #[test]
    fn builtins_are_valid_room_names() {
        for b in BUILTINS {
            assert!(crate::names::validate_room_name(b.name).is_ok());
            assert!(is_builtin(b.name));
        }
        assert!(!is_builtin("random"));
    }

    #[test]
    fn metadata_is_trimmed_and_bounded() {
        assert_eq!(clean_topic(Some("  hi ")).unwrap().as_deref(), Some("hi"));
        assert_eq!(clean_topic(Some("   ")).unwrap(), None);
        assert!(clean_topic(Some("a\nb")).is_err());
        assert!(clean_topic(Some(&"x".repeat(MAX_TOPIC + 1))).is_err());
        assert!(clean_description(Some("a\nb")).unwrap().is_some());
    }
}
