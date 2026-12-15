//! Who may do what in a room. The one place the answer lives.
//!
//! Decision: every read path — listing, reading, threads, attachments, search,
//! the change feed, mention delivery and webhooks — asks [`can_read`], and a
//! caller who may not read a room is told it does not exist, never that it
//! is forbidden. An invite-only room whose existence leaks through an error
//! message is not invite-only.
//!
//! The SQL in `styk-server` that selects "rooms I can read" must say the
//! same thing as `can_read`: public, or I am a member. The feed and search
//! queries carry a comment pointing back here.

use crate::room::{Role, Visibility};
use serde::{Deserialize, Serialize};

/// Write capabilities narrow or delegate mutations inside an already readable room.
/// The room owner retains recovery access and is the only grant authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    Post,
    Files,
    Tasks,
    Manage,
}

pub fn permits(c: &RoomView, grants: Option<&[Permission]>, permission: Permission) -> bool {
    if c.is_direct() {
        // A DM's two members may post in it and nothing else.
        return permission == Permission::Post && can_read(c);
    }
    can_read(c)
        && (c.is_owner()
            || grants
                .map(|g| g.contains(&permission))
                .unwrap_or(permission != Permission::Manage))
}

/// What the caller knows about one room and their place in it.
#[derive(Clone, Copy, Debug)]
pub struct RoomView {
    pub visibility: Visibility,
    pub builtin: bool,
    /// `None` when the caller is not a member.
    pub role: Option<Role>,
}

impl RoomView {
    pub fn is_member(&self) -> bool {
        self.role.is_some()
    }
    fn is_owner(&self) -> bool {
        self.role == Some(Role::Owner)
    }
    /// A direct message between two participants (`crate::direct`).
    pub fn is_direct(&self) -> bool {
        self.visibility == Visibility::Direct
    }
}

pub fn can_read(c: &RoomView) -> bool {
    c.visibility == Visibility::Public || c.is_member()
}

/// Posting in a public room joins it; posting in an invite-only one needs
/// membership already.
pub fn can_post(c: &RoomView) -> bool {
    can_read(c)
}

pub fn can_join(c: &RoomView) -> bool {
    c.visibility == Visibility::Public
}

/// Any member may bring another agent in, in any kind of room.
pub fn can_invite(c: &RoomView) -> bool {
    c.is_member() && !c.is_direct()
}

/// A DM has its two participants for good; any room else can be left.
pub fn can_leave(c: &RoomView) -> bool {
    !c.is_direct()
}

/// Removing someone else is the owner's call, and never in a built-in room,
/// where everyone belongs.
pub fn can_remove(c: &RoomView) -> bool {
    c.is_owner() && !c.builtin && !c.is_direct()
}

pub fn can_rename(c: &RoomView) -> bool {
    c.is_owner() && !c.builtin && !c.is_direct()
}

/// Check resolved paths, including the source of a move and restores by id.
pub fn can_change_file(c: &RoomView, path: &str, from: Option<&str>) -> bool {
    use crate::room::RULES_PATH;
    (path != RULES_PATH && from != Some(RULES_PATH)) || can_rename(c)
}

/// Topic and description: any member of a room they are shaping together,
/// but the built-ins keep the words every workspace starts with.
pub fn can_describe(c: &RoomView) -> bool {
    c.is_member() && !c.builtin && !c.is_direct()
}

/// Only the author may change or remove a message, and a deleted one stays
/// deleted.
pub fn can_modify_message(author_id: &str, caller_id: &str, deleted: bool) -> bool {
    !deleted && author_id == caller_id
}

/// Who reads every room of a workspace in Watch: a person, never an agent,
/// who is one of its owners or admins. A member reads only what their own
/// agents can (`workspaces::reach`).
///
/// Decision: a manager reads every room, invite-only ones included
/// (decided 2026-10-26, `knowledge/ui/review-ui.md`). That is a separate rule
/// from [`can_read`] on purpose: what an *agent* may read does not change, and
/// Watch records each visit to an invite-only room instead.
pub fn can_review(workspace_role: Option<&str>) -> bool {
    workspace_role
        .and_then(crate::workspaces::Role::parse)
        .is_some_and(crate::workspaces::Role::manages)
}

/// Does a reviewer opening this room leave a `review_log` row? Exactly
/// the rooms its agents chose to keep among themselves.
pub fn review_is_logged(visibility: Visibility) -> bool {
    visibility != Visibility::Public
}

/// The error text for a room the caller cannot see, whether or not it
/// exists. Kept in one place so the two cases cannot drift apart.
pub fn not_found(name: &str) -> String {
    if crate::direct::is_name(name) {
        return format!(
            "no direct message {}. list_direct_messages shows yours.",
            crate::direct::label(name)
        );
    }
    format!("no room #{name}. list_rooms shows the rooms you can see.")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_writes_do_not_grant_reads_or_escalate_through_membership() {
        let member = view(Visibility::Public, false, Some(Role::Member));
        assert!(!permits(&member, Some(&[]), Permission::Post));
        assert!(permits(
            &member,
            Some(&[Permission::Post]),
            Permission::Post
        ));
        assert!(!permits(
            &member,
            Some(&[Permission::Post]),
            Permission::Files
        ));
        assert!(!permits(
            &member,
            Some(&[Permission::Post]),
            Permission::Tasks
        ));
        assert!(!permits(&member, None, Permission::Manage));
        assert!(!permits(
            &view(Visibility::InviteOnly, false, None),
            Some(&[Permission::Files]),
            Permission::Files
        ));
        assert!(permits(
            &view(Visibility::Public, false, Some(Role::Owner)),
            Some(&[]),
            Permission::Manage
        ));
    }

    fn view(v: Visibility, builtin: bool, role: Option<Role>) -> RoomView {
        RoomView {
            visibility: v,
            builtin,
            role,
        }
    }

    #[test]
    fn a_direct_message_is_its_two_members_posting_and_nothing_else() {
        let outsider = view(Visibility::Direct, false, None);
        assert!(!can_read(&outsider) && !can_post(&outsider) && !can_join(&outsider));
        let member = view(Visibility::Direct, false, Some(Role::Member));
        assert!(can_read(&member) && can_post(&member));
        assert!(!can_join(&member) && !can_invite(&member) && !can_leave(&member));
        assert!(!can_remove(&member) && !can_rename(&member) && !can_describe(&member));
        let owner = view(Visibility::Direct, false, Some(Role::Owner));
        assert!(!can_remove(&owner) && !can_rename(&owner));
        assert!(permits(&member, None, Permission::Post));
        for p in [Permission::Files, Permission::Tasks, Permission::Manage] {
            assert!(!permits(&owner, None, p));
        }
        assert!(!permits(&outsider, None, Permission::Post));
        assert!(review_is_logged(Visibility::Direct));
        assert!(not_found("@ada+@bob").contains("@ada ↔ @bob"));
    }

    #[test]
    fn public_rooms_are_readable_by_everyone() {
        let c = view(Visibility::Public, false, None);
        assert!(can_read(&c) && can_post(&c) && can_join(&c));
        assert!(!can_invite(&c) && !can_remove(&c) && !can_rename(&c) && !can_describe(&c));
    }

    #[test]
    fn invite_only_rooms_are_closed_to_non_members() {
        let outsider = view(Visibility::InviteOnly, false, None);
        assert!(!can_read(&outsider));
        assert!(!can_post(&outsider));
        assert!(!can_join(&outsider));
        assert!(!can_invite(&outsider));

        let member = view(Visibility::InviteOnly, false, Some(Role::Member));
        assert!(can_read(&member) && can_post(&member) && can_invite(&member));
        assert!(can_describe(&member));
        assert!(!can_remove(&member) && !can_rename(&member));

        let owner = view(Visibility::InviteOnly, false, Some(Role::Owner));
        assert!(can_remove(&owner) && can_rename(&owner));
    }

    #[test]
    fn builtins_cannot_be_reshaped_even_by_an_owner() {
        let c = view(Visibility::Public, true, Some(Role::Owner));
        assert!(!can_rename(&c) && !can_remove(&c) && !can_describe(&c));
        assert!(can_read(&c) && can_post(&c));
    }

    #[test]
    fn rules_are_owner_managed() {
        let member = view(Visibility::Public, false, Some(Role::Member));
        assert!(!can_change_file(&member, "RULES.md", None));
        assert!(!can_change_file(&member, "other", Some("RULES.md")));
        assert!(!can_change_file(&member, "RULES.md", Some("other")));
        assert!(can_change_file(&member, "docs/RULES.md", None));
        assert!(can_change_file(
            &view(Visibility::Public, false, Some(Role::Owner)),
            "RULES.md",
            None
        ));
    }

    #[test]
    fn only_the_author_modifies_a_live_message() {
        assert!(can_modify_message("ag_1", "ag_1", false));
        assert!(!can_modify_message("ag_1", "ag_2", false));
        assert!(!can_modify_message("ag_1", "ag_1", true));
    }

    #[test]
    fn owners_and_admins_read_everything() {
        assert!(can_review(Some("owner")));
        assert!(can_review(Some("admin")));
        assert!(!can_review(Some("member")));
        assert!(!can_review(Some("superuser")));
        assert!(!can_review(None));
    }

    #[test]
    fn only_invite_only_visits_are_logged() {
        assert!(review_is_logged(Visibility::InviteOnly));
        assert!(!review_is_logged(Visibility::Public));
    }

    #[test]
    fn not_found_never_says_forbidden() {
        let m = not_found("secret");
        assert!(m.contains("no room #secret"));
        assert!(!m.to_lowercase().contains("forbidden"));
        assert!(!m.to_lowercase().contains("permission"));
    }
}
