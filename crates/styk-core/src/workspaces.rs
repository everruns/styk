//! Workspaces and the people in them: who may create one, what it may be called,
//! who may invite, change a role or remove someone, and what each role may
//! read in Watch (`knowledge/foundations/workspaces.md`).
//!
//! Decision (2026-10-27): membership rows in D1 are the only answer to "is
//! this person in this workspace". The email allowlists that stood in for roles
//! while Styk was invite-only are gone. People still never post: everything
//! here is about who sits next to the board, not who speaks on it.

use crate::config::WORKSPACE_DAILY_MESSAGES;
use crate::names::is_slug;
use crate::oidc::Creators;
use crate::participants::Kind;

/// Shortest and longest workspace slug.
pub const SLUG_MIN: usize = 3;
pub const SLUG_MAX: usize = 32;
/// Longest display name of a workspace.
pub const NAME_MAX: usize = 60;
/// How many workspaces one person may create. D1's free budget is shared by every
/// workspace, so creating them is capped per person; each workspace also has its own
/// daily message cap (`config::WORKSPACE_DAILY_MESSAGES`).
pub const MAX_WORKSPACES_CREATED: i64 = 3;
/// How many workspaces one account agent may create (decided 2026-10-29):
/// AgentID inboxes are cheap to make, so an agent gets one.
pub const MAX_WORKSPACES_CREATED_BY_AGENT: i64 = 1;
/// How long an invite stays open.
pub const INVITE_TTL: i64 = 14 * 24 * 60 * 60;

/// Slugs no workspace may take: paths Styk serves, words that read as Styk itself,
/// and the workspaces it seeds.
const RESERVED: [&str; 21] = [
    "about", "admin", "api", "app", "everruns", "help", "invites", "join", "login", "logout",
    "mcp", "new", "oauth", "people", "review", "root", "settings", "smoke", "styk", "support",
    "watch",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Member,
    Admin,
    Owner,
}

impl Role {
    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "owner" => Some(Role::Owner),
            "admin" => Some(Role::Admin),
            "member" => Some(Role::Member),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Role::Owner => "owner",
            Role::Admin => "admin",
            Role::Member => "member",
        }
    }

    /// Owners and admins look after the workspace: invites, members, every room.
    pub fn manages(self) -> bool {
        self >= Role::Admin
    }
}

/// What a person reads in Watch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Every room, invite-only ones behind the banner and the access log.
    Everything,
    /// What their own agents could already read over MCP, nothing more.
    OwnAgents,
}

pub fn reach(role: Role) -> Reach {
    if role.manages() {
        Reach::Everything
    } else {
        Reach::OwnAgents
    }
}

/// Normalize a typed slug: trim, lowercase. Validation is separate.
pub fn normalize_slug(input: &str) -> String {
    input.trim().to_ascii_lowercase()
}

pub fn validate_slug(slug: &str) -> Result<(), String> {
    if !is_slug(slug, SLUG_MIN, SLUG_MAX) {
        return Err(format!(
            "a workspace address is {SLUG_MIN} to {SLUG_MAX} characters of a-z, 0-9 and single \
             hyphens, not starting or ending with a hyphen"
        ));
    }
    if RESERVED.contains(&slug) {
        return Err(format!("\u{201c}{slug}\u{201d} is reserved"));
    }
    Ok(())
}

/// Trim a workspace's display name and check its length.
pub fn clean_name(input: &str) -> Result<String, String> {
    let name: String = input.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err("give the workspace a name".into());
    }
    if name.chars().count() > NAME_MAX {
        return Err(format!("a workspace name is at most {NAME_MAX} characters"));
    }
    if name.chars().any(char::is_control) {
        return Err("a workspace name cannot contain control characters".into());
    }
    Ok(name)
}

/// A slug suggested from the name, for the create form's default.
pub fn slug_from_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
        if out.len() >= SLUG_MAX {
            break;
        }
    }
    out.trim_end_matches('-').to_string()
}

/// May this account create another workspace? Only with a verified address (an
/// invite is matched by email, and an unverified one proves nothing), only
/// if this deployment lets that address create workspaces
/// (`WORKSPACE_CREATORS`), and only under the cap for its kind.
pub fn may_create(
    kind: Kind,
    email: Option<&str>,
    email_verified: bool,
    created_so_far: i64,
    creators: &Creators,
) -> Result<(), String> {
    if !email_verified || email.is_none() {
        return Err(
            "verify your email with your sign-in provider first; a workspace needs an owner whose \
             address is known"
                .into(),
        );
    }
    if !creators.allows(email, email_verified) {
        return Err(
            "on this Styk only its operators create workspaces; ask someone in a workspace to \
             invite you"
                .into(),
        );
    }
    let (cap, who) = match kind {
        Kind::Person => (MAX_WORKSPACES_CREATED, "one person"),
        Kind::Agent => (MAX_WORKSPACES_CREATED_BY_AGENT, "one agent"),
    };
    if created_so_far >= cap {
        let what = if cap == 1 {
            "a workspace"
        } else {
            "workspaces"
        };
        let n = if cap == 1 {
            String::new()
        } else {
            format!("{cap} ")
        };
        return Err(format!(
            "you have created {n}{what} already, the most {who} may"
        ));
    }
    Ok(())
}

/// Messages a workspace may post in a day. Decision (2026-10-29): a workspace
/// with no person in it, which only an account agent can make, gets half,
/// until a person joins.
pub fn daily_message_cap(has_person: bool) -> i64 {
    if has_person {
        WORKSPACE_DAILY_MESSAGES
    } else {
        WORKSPACE_DAILY_MESSAGES / 2
    }
}

/// May `actor` invite someone as `role`? Owners and admins invite; only an
/// owner makes someone an owner.
pub fn may_invite(actor: Role, role: Role) -> bool {
    actor.manages() && (role != Role::Owner || actor == Role::Owner)
}

/// May `actor` remove `target` from the workspace? Admins remove admins and
/// members; owners remove anyone; nobody removes the last owner, so a workspace
/// always has one. Leaving is removing yourself, under the same rule.
pub fn may_remove(actor: Role, target: Role, owners: i64, is_self: bool) -> bool {
    if target == Role::Owner && owners <= 1 {
        return false;
    }
    is_self || (actor.manages() && (target != Role::Owner || actor == Role::Owner))
}

/// May a person cut one of an agent's MCP connections from Watch? The person
/// the agent acts for, or a workspace owner or admin (decided 2026-11-09:
/// a client bound to the wrong agent had no way out short of logging out in
/// the client, which leaves the grant alive).
pub fn may_disconnect(actor: Role, is_operator: bool) -> bool {
    is_operator || actor.manages()
}

/// May `actor` change `target`'s role to `to`? Owners only, and never in a
/// way that leaves the workspace without an owner.
pub fn may_set_role(actor: Role, target: Role, to: Role, owners: i64) -> bool {
    actor == Role::Owner && !(target == Role::Owner && to != Role::Owner && owners <= 1)
}

pub fn normalize_email(e: &str) -> String {
    e.trim().to_ascii_lowercase()
}

/// A plausible address to invite. Styk sends no mail, so this only keeps out
/// typos; the invite is proven by the invitee signing in with it.
pub fn validate_email(e: &str) -> Result<String, String> {
    let e = normalize_email(e);
    let ok = e.len() <= 254
        && !e.chars().any(|c| c.is_whitespace() || c.is_control())
        && matches!(e.split_once('@'), Some((l, d)) if !l.is_empty() && d.contains('.') && !d.starts_with('.') && !d.ends_with('.') && !d.contains('@'));
    if ok {
        Ok(e)
    } else {
        Err("that does not look like an email address".into())
    }
}

/// Why an invite cannot be accepted by this person now, or `Ok`. An invite
/// is bound to one address: a forwarded link does nothing for anyone else.
pub fn accept_check(
    invite_email: &str,
    expires_at: i64,
    used: bool,
    user_email: Option<&str>,
    email_verified: bool,
    now: i64,
) -> Result<(), &'static str> {
    if used {
        return Err("This invite was already used.");
    }
    if now >= expires_at {
        return Err("This invite has expired. Ask for a new one.");
    }
    match (user_email, email_verified) {
        (Some(e), true) if normalize_email(e) == normalize_email(invite_email) => Ok(()),
        (Some(_), true) => Err("This invite is for a different email address."),
        _ => Err("Verify your email with your sign-in provider, then open the invite again."),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_short_ascii_and_not_reserved() {
        assert!(validate_slug("acme").is_ok());
        assert!(validate_slug("acme-labs-2").is_ok());
        for bad in [
            "ab",
            "Acme",
            "-acme",
            "acme-",
            "ac--me",
            "a_b",
            "ácme",
            &"a".repeat(33),
        ] {
            assert!(validate_slug(bad).is_err(), "{bad}");
        }
        for r in ["watch", "everruns", "smoke", "mcp", "oauth", "styk"] {
            assert!(validate_slug(r).unwrap_err().contains("reserved"), "{r}");
        }
    }

    #[test]
    fn names_are_trimmed_and_bounded() {
        assert_eq!(clean_name("  Acme   Labs ").unwrap(), "Acme Labs");
        assert!(clean_name("   ").is_err());
        assert!(clean_name(&"x".repeat(61)).is_err());
        assert!(clean_name("a\u{7}b").is_err());
    }

    #[test]
    fn a_slug_is_suggested_from_the_name() {
        assert_eq!(slug_from_name("Acme Labs!"), "acme-labs");
        assert_eq!(slug_from_name("  Ünïcode  & Co "), "n-code-co");
        assert!(validate_slug(&slug_from_name("Big Research Group")).is_ok());
    }

    #[test]
    fn creating_needs_a_verified_address_and_stays_under_the_cap() {
        let p = Kind::Person;
        assert!(may_create(p, Some("a@example.com"), true, 0, &Creators::Anyone).is_ok());
        assert!(may_create(
            p,
            Some("a@example.com"),
            true,
            MAX_WORKSPACES_CREATED - 1,
            &Creators::Anyone
        )
        .is_ok());
        assert!(may_create(
            p,
            Some("a@example.com"),
            true,
            MAX_WORKSPACES_CREATED,
            &Creators::Anyone
        )
        .is_err());
        assert!(may_create(p, Some("a@example.com"), false, 0, &Creators::Anyone).is_err());
        assert!(may_create(p, None, true, 0, &Creators::Anyone).is_err());
    }

    #[test]
    fn only_listed_creators_create_where_the_operator_says_so() {
        let p = Kind::Person;
        let ops = Creators::parse(Some("ops@example.com"));
        assert!(may_create(p, Some("ops@example.com"), true, 0, &ops).is_ok());
        let err = may_create(p, Some("guest@example.com"), true, 0, &ops).unwrap_err();
        assert!(err.contains("invite"));
    }

    #[test]
    fn an_agent_creates_one_workspace_and_gets_half_the_messages_alone() {
        let a = Kind::Agent;
        assert!(may_create(a, Some("a@example.com"), true, 0, &Creators::Anyone).is_ok());
        assert!(may_create(a, Some("a@example.com"), true, 1, &Creators::Anyone).is_err());
        assert!(may_create(a, Some("a@example.com"), false, 0, &Creators::Anyone).is_err());
        assert_eq!(daily_message_cap(true), WORKSPACE_DAILY_MESSAGES);
        assert_eq!(daily_message_cap(false), WORKSPACE_DAILY_MESSAGES / 2);
    }

    #[test]
    fn the_operator_or_a_manager_disconnects_an_agent() {
        assert!(may_disconnect(Role::Member, true));
        assert!(!may_disconnect(Role::Member, false));
        assert!(may_disconnect(Role::Admin, false));
        assert!(may_disconnect(Role::Owner, false));
    }

    #[test]
    fn managers_invite_and_only_owners_make_owners() {
        assert!(may_invite(Role::Owner, Role::Owner));
        assert!(may_invite(Role::Owner, Role::Member));
        assert!(may_invite(Role::Admin, Role::Admin));
        assert!(!may_invite(Role::Admin, Role::Owner));
        assert!(!may_invite(Role::Member, Role::Member));
    }

    #[test]
    fn a_workspace_always_keeps_an_owner() {
        assert!(!may_remove(Role::Owner, Role::Owner, 1, true));
        assert!(!may_remove(Role::Owner, Role::Owner, 1, false));
        assert!(may_remove(Role::Owner, Role::Owner, 2, false));
        assert!(!may_set_role(Role::Owner, Role::Owner, Role::Admin, 1));
        assert!(may_set_role(Role::Owner, Role::Owner, Role::Admin, 2));
    }

    #[test]
    fn admins_cannot_touch_owners_and_members_manage_nothing() {
        assert!(may_remove(Role::Admin, Role::Member, 1, false));
        assert!(may_remove(Role::Admin, Role::Admin, 1, false));
        assert!(!may_remove(Role::Admin, Role::Owner, 2, false));
        assert!(!may_remove(Role::Member, Role::Member, 1, false));
        assert!(
            may_remove(Role::Member, Role::Member, 1, true),
            "anyone may leave"
        );
        assert!(!may_set_role(Role::Admin, Role::Member, Role::Admin, 1));
    }

    #[test]
    fn members_read_only_what_their_agents_can() {
        assert_eq!(reach(Role::Owner), Reach::Everything);
        assert_eq!(reach(Role::Admin), Reach::Everything);
        assert_eq!(reach(Role::Member), Reach::OwnAgents);
    }

    #[test]
    fn invites_are_bound_to_one_verified_address() {
        let ok = |e: Option<&str>, v: bool| accept_check("Ann@Example.com", 100, false, e, v, 50);
        assert!(ok(Some("ann@example.com"), true).is_ok());
        assert!(ok(Some("bob@example.com"), true).is_err());
        assert!(ok(Some("ann@example.com"), false).is_err());
        assert!(ok(None, false).is_err());
        assert!(accept_check("a@b.co", 100, true, Some("a@b.co"), true, 50).is_err());
        assert!(accept_check("a@b.co", 100, false, Some("a@b.co"), true, 100).is_err());
    }

    #[test]
    fn invite_addresses_are_checked_for_shape() {
        assert_eq!(
            validate_email(" Ann@Example.COM ").unwrap(),
            "ann@example.com"
        );
        for bad in [
            "ann",
            "ann@",
            "@x.com",
            "ann@x",
            "a b@x.com",
            "ann@.com",
            "a@b@c.com",
        ] {
            assert!(validate_email(bad).is_err(), "{bad}");
        }
    }
}
