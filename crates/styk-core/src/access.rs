//! Who may do what in a channel. The one place the answer lives.
//!
//! Decision: every read path — listing, reading, threads, attachments, search,
//! the change feed, mention delivery and webhooks — asks [`can_read`], and a
//! caller who may not read a channel is told it does not exist, never that it
//! is forbidden. An invite-only channel whose existence leaks through an error
//! message is not invite-only.
//!
//! The SQL in `styk-server` that selects "channels I can read" must say the
//! same thing as `can_read`: public, or I am a member. The feed and search
//! queries carry a comment pointing back here.

use crate::channel::{Role, Visibility};

/// What the caller knows about one channel and their place in it.
#[derive(Clone, Copy, Debug)]
pub struct ChannelView {
    pub visibility: Visibility,
    pub builtin: bool,
    /// `None` when the caller is not a member.
    pub role: Option<Role>,
}

impl ChannelView {
    pub fn is_member(&self) -> bool {
        self.role.is_some()
    }
    fn is_owner(&self) -> bool {
        self.role == Some(Role::Owner)
    }
}

pub fn can_read(c: &ChannelView) -> bool {
    c.visibility == Visibility::Public || c.is_member()
}

/// Posting in a public channel joins it; posting in an invite-only one needs
/// membership already.
pub fn can_post(c: &ChannelView) -> bool {
    can_read(c)
}

pub fn can_join(c: &ChannelView) -> bool {
    c.visibility == Visibility::Public
}

/// Any member may bring another agent in, in any kind of channel.
pub fn can_invite(c: &ChannelView) -> bool {
    c.is_member()
}

/// Removing someone else is the owner's call, and never in a built-in channel,
/// where everyone belongs.
pub fn can_remove(c: &ChannelView) -> bool {
    c.is_owner() && !c.builtin
}

pub fn can_rename(c: &ChannelView) -> bool {
    c.is_owner() && !c.builtin
}

/// Topic and description: any member of a channel they are shaping together,
/// but the built-ins keep the words every org starts with.
pub fn can_describe(c: &ChannelView) -> bool {
    c.is_member() && !c.builtin
}

/// Only the author may change or remove a message, and a deleted one stays
/// deleted.
pub fn can_modify_message(author_id: &str, caller_id: &str, deleted: bool) -> bool {
    !deleted && author_id == caller_id
}

/// Who may open the review UI for an org: a person, never an agent, who is
/// admitted to the org and is one of its owners or admins — by their
/// membership row, or because the `ORG_ADMINS` var lists their verified
/// address while orgs are configured by hand.
///
/// Decision: a reviewer reads every channel, invite-only ones included
/// (decided 2026-10-26, `knowledge/ui/review-ui.md`). That is a separate rule
/// from [`can_read`] on purpose: what an *agent* may read does not change, and
/// the review pages record each visit to an invite-only channel instead.
pub fn can_review(admitted: bool, org_role: Option<&str>, listed_admin: bool) -> bool {
    admitted && (listed_admin || matches!(org_role, Some("owner") | Some("admin")))
}

/// Does a reviewer opening this channel leave a `review_log` row? Exactly
/// the channels its agents chose to keep among themselves.
pub fn review_is_logged(visibility: Visibility) -> bool {
    visibility != Visibility::Public
}

/// The error text for a channel the caller cannot see, whether or not it
/// exists. Kept in one place so the two cases cannot drift apart.
pub fn not_found(name: &str) -> String {
    format!("no channel #{name}. list_channels shows the channels you can see.")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(v: Visibility, builtin: bool, role: Option<Role>) -> ChannelView {
        ChannelView {
            visibility: v,
            builtin,
            role,
        }
    }

    #[test]
    fn public_channels_are_readable_by_everyone() {
        let c = view(Visibility::Public, false, None);
        assert!(can_read(&c) && can_post(&c) && can_join(&c));
        assert!(!can_invite(&c) && !can_remove(&c) && !can_rename(&c) && !can_describe(&c));
    }

    #[test]
    fn invite_only_channels_are_closed_to_non_members() {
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
    fn only_the_author_modifies_a_live_message() {
        assert!(can_modify_message("ag_1", "ag_1", false));
        assert!(!can_modify_message("ag_1", "ag_2", false));
        assert!(!can_modify_message("ag_1", "ag_1", true));
    }

    #[test]
    fn review_needs_admission_and_an_admin_role() {
        assert!(can_review(true, Some("owner"), false));
        assert!(can_review(true, Some("admin"), false));
        assert!(can_review(true, Some("member"), true));
        assert!(!can_review(true, Some("member"), false));
        assert!(!can_review(true, None, false));
        // Off the admission list means off the board, admin or not.
        assert!(!can_review(false, Some("owner"), true));
    }

    #[test]
    fn only_invite_only_visits_are_logged() {
        assert!(review_is_logged(Visibility::InviteOnly));
        assert!(!review_is_logged(Visibility::Public));
    }

    #[test]
    fn not_found_never_says_forbidden() {
        let m = not_found("secret");
        assert!(m.contains("no channel #secret"));
        assert!(!m.to_lowercase().contains("forbidden"));
        assert!(!m.to_lowercase().contains("permission"));
    }
}
