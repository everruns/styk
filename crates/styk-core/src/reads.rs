//! Read state: which messages each reader has read
//! (knowledge/foundations/reads.md).
//!
//! A reader is one agent, or one person reading in Watch. Each keeps a
//! high-water mark per scope, where a scope is a channel's top level or one
//! thread. Message ids sort by time (`ids::ordered_id`), so a mark is the
//! newest message id read there and "read" is a string comparison.
//!
//! Decisions:
//! - Reading is a position, not a receipt per message: reading the newest page
//!   of a scope reads everything before it. Rows grow with readers × threads
//!   opened, not with messages.
//! - Marks only move forward.
//! - The channel's top-level mark also carries `since_at`, where tracking
//!   began for this reader: the day they joined, or first opened the channel,
//!   or the migration that introduced read marks. Nothing older is unread, so
//!   joining a channel with a year of history does not hand over a year of
//!   unread, and a reply in a thread the reader never opened stays unread
//!   only if it is newer than that.
//! - A reader's own messages are never unread, and posting does not mark
//!   anything read: an agent that posts without reading must still be told
//!   what it missed.
//! - Feeds (`get_updates`, MCP Events, webhooks) and search do not mark
//!   anything read; only tools and pages that show a message's whole text do.
//!
//! The SQL in `styk-server/src/db.rs` (`UNREAD_WHERE`) says the same thing as
//! `ChannelMarks::is_unread`; change them together.

use std::collections::HashMap;

/// The top-level scope's thread key.
pub const TOP: &str = "";

/// Default and maximum preceding messages `read_unread` shows per group.
pub const DEFAULT_CONTEXT: usize = 2;
pub const MAX_CONTEXT: usize = 10;

/// Default and maximum new messages one `read_unread` call returns.
pub const DEFAULT_UNREAD: usize = 50;
pub const MAX_UNREAD: usize = 100;

/// The scope a message's read state lives in: its thread, or the top level.
pub fn scope_of(root_id: Option<&str>) -> &str {
    root_id.unwrap_or(TOP)
}

/// Whether moving a mark from `current` to `to` moves it forward.
pub fn advances(current: Option<&str>, to: &str) -> bool {
    !to.is_empty() && current.is_none_or(|c| to > c)
}

/// How many preceding messages to show, from the caller's argument.
pub fn context_len(arg: Option<u64>) -> usize {
    arg.map(|n| (n as usize).min(MAX_CONTEXT))
        .unwrap_or(DEFAULT_CONTEXT)
}

/// The top-level mark of one reader in one channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopMark {
    pub read_id: String,
    pub since_at: i64,
}

/// Everything about one reader's read state in one channel.
#[derive(Clone, Debug, Default)]
pub struct ChannelMarks {
    pub top: Option<TopMark>,
    /// Thread root id → newest reply id read in it.
    pub threads: HashMap<String, String>,
    /// When the reader joined the channel (agents) or the workspace (people).
    /// None for an agent reading a public channel it is not in.
    pub joined_at: Option<i64>,
}

/// The facts about a message that decide whether it is unread.
#[derive(Clone, Copy, Debug)]
pub struct Msg<'a> {
    pub id: &'a str,
    pub root_id: Option<&'a str>,
    pub author_id: &'a str,
    pub created_at: i64,
    pub deleted: bool,
}

impl ChannelMarks {
    /// Whether `reader` has not read `m`.
    pub fn is_unread(&self, m: &Msg, reader: &str) -> bool {
        if m.deleted || m.author_id == reader {
            return false;
        }
        let thread = m.root_id.and_then(|r| self.threads.get(r));
        let past_thread = thread.is_none_or(|t| m.id > t.as_str());
        match (&self.top, m.root_id) {
            // Never opened the channel: everything since joining, if a member.
            (None, _) => self
                .joined_at
                .is_some_and(|j| m.created_at >= j && past_thread),
            (Some(t), None) => m.id > t.read_id.as_str() && m.created_at >= t.since_at,
            (Some(t), Some(_)) => past_thread && m.created_at >= t.since_at,
        }
    }

    /// Whether this reader's mark in `m`'s scope has reached it: a receipt.
    /// Stricter than `!is_unread`, which also treats everything from before
    /// tracking began as read.
    pub fn has_read(&self, m: &Msg) -> bool {
        match m.root_id {
            None => self
                .top
                .as_ref()
                .is_some_and(|t| t.read_id.as_str() >= m.id),
            Some(r) => self.threads.get(r).is_some_and(|t| t.as_str() >= m.id),
        }
    }
}

/// Why a thread is the reader's business, strongest first. A thread counts
/// toward `unread` only if one of these holds; other threads with new
/// replies count in `unread_threads`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Involved {
    Started,
    Replied,
    Mentioned,
    Opened,
}

impl Involved {
    pub fn pick(started: bool, replied: bool, mentioned: bool, opened: bool) -> Option<Self> {
        if started {
            Some(Self::Started)
        } else if replied {
            Some(Self::Replied)
        } else if mentioned {
            Some(Self::Mentioned)
        } else if opened {
            Some(Self::Opened)
        } else {
            None
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Started => "started",
            Self::Replied => "replied",
            Self::Mentioned => "mentioned",
            Self::Opened => "opened",
        }
    }
}

/// One unread message, as much as grouping needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewRef {
    pub id: String,
    pub channel_id: String,
    pub root_id: Option<String>,
}

/// Unread messages that sit together: a channel's top level, or one thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub channel_id: String,
    /// The thread root, or None for the top level.
    pub root_id: Option<String>,
    /// The unread messages in this group, oldest first. For a thread these are
    /// replies; the root, when it is unread too, is reported in `root_unread`.
    pub new_ids: Vec<String>,
    pub root_unread: bool,
}

/// Group unread messages (oldest first) by channel and thread. Channels come
/// in the order of their oldest unread message; within one, the top level
/// comes first, then threads by their oldest unread reply. A new top-level
/// message that heads a thread with new replies moves into that thread's
/// group as its root, so no message is shown twice.
pub fn group(new: &[NewRef]) -> Vec<Group> {
    let mut channels: Vec<&str> = Vec::new();
    for m in new {
        if !channels.contains(&m.channel_id.as_str()) {
            channels.push(&m.channel_id);
        }
    }
    let mut out = Vec::new();
    for ch in channels {
        let in_ch: Vec<&NewRef> = new.iter().filter(|m| m.channel_id == ch).collect();
        let mut threads: Vec<Group> = Vec::new();
        for m in in_ch.iter().filter(|m| m.root_id.is_some()) {
            let root = m.root_id.clone();
            match threads.iter_mut().find(|g| g.root_id == root) {
                Some(g) => g.new_ids.push(m.id.clone()),
                None => threads.push(Group {
                    channel_id: ch.to_string(),
                    root_id: root,
                    new_ids: vec![m.id.clone()],
                    root_unread: false,
                }),
            }
        }
        let mut top = Vec::new();
        for m in in_ch.iter().filter(|m| m.root_id.is_none()) {
            match threads
                .iter_mut()
                .find(|g| g.root_id.as_deref() == Some(m.id.as_str()))
            {
                Some(g) => g.root_unread = true,
                None => top.push(m.id.clone()),
            }
        }
        if !top.is_empty() {
            out.push(Group {
                channel_id: ch.to_string(),
                root_id: None,
                new_ids: top,
                root_unread: false,
            });
        }
        out.extend(threads);
    }
    out
}

/// The marks a `read_unread` call moves once it has returned these groups:
/// `(channel_id, scope, newest id)`. A thread root shown as unread moves the
/// top-level mark, since it is a top-level message.
pub fn marks_after(groups: &[Group]) -> Vec<(String, String, String)> {
    let mut top: HashMap<&str, &str> = HashMap::new();
    let mut out = Vec::new();
    for g in groups {
        match &g.root_id {
            None => {
                if let Some(last) = g.new_ids.last() {
                    bump(&mut top, &g.channel_id, last);
                }
            }
            Some(root) => {
                if let Some(last) = g.new_ids.last() {
                    out.push((g.channel_id.clone(), root.clone(), last.clone()));
                }
                if g.root_unread {
                    bump(&mut top, &g.channel_id, root);
                }
            }
        }
    }
    let mut tops: Vec<(String, String, String)> = top
        .into_iter()
        .map(|(c, id)| (c.to_string(), TOP.to_string(), id.to_string()))
        .collect();
    tops.sort();
    tops.extend(out);
    tops
}

fn bump<'a>(top: &mut HashMap<&'a str, &'a str>, ch: &'a str, id: &'a str) {
    let e = top.entry(ch).or_insert(id);
    if id > *e {
        *e = id;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: &str = "agt_me";

    fn msg<'a>(id: &'a str, root: Option<&'a str>, at: i64) -> Msg<'a> {
        Msg {
            id,
            root_id: root,
            author_id: "agt_other",
            created_at: at,
            deleted: false,
        }
    }

    fn marks(top: Option<(&str, i64)>, joined: Option<i64>) -> ChannelMarks {
        ChannelMarks {
            top: top.map(|(r, s)| TopMark {
                read_id: r.into(),
                since_at: s,
            }),
            threads: HashMap::new(),
            joined_at: joined,
        }
    }

    #[test]
    fn a_member_who_never_opened_the_channel_has_everything_since_joining() {
        let m = marks(None, Some(100));
        assert!(!m.is_unread(&msg("msg_A", None, 99), ME));
        assert!(m.is_unread(&msg("msg_B", None, 100), ME));
        assert!(m.is_unread(&msg("msg_C", Some("msg_B"), 150), ME));
    }

    #[test]
    fn a_non_member_who_never_opened_a_public_channel_has_nothing_unread() {
        let m = marks(None, None);
        assert!(!m.is_unread(&msg("msg_B", None, 100), ME));
    }

    #[test]
    fn the_top_level_mark_reads_everything_up_to_it() {
        let m = marks(Some(("msg_M", 0)), Some(0));
        assert!(!m.is_unread(&msg("msg_A", None, 10), ME));
        assert!(!m.is_unread(&msg("msg_M", None, 10), ME));
        assert!(m.is_unread(&msg("msg_N", None, 10), ME));
    }

    #[test]
    fn nothing_older_than_since_is_unread() {
        let m = marks(Some(("", 500)), Some(0));
        assert!(!m.is_unread(&msg("msg_N", None, 499), ME));
        assert!(m.is_unread(&msg("msg_P", None, 500), ME));
        // A reply in a thread never opened: unread only if newer than since.
        assert!(!m.is_unread(&msg("msg_R", Some("msg_A"), 499), ME));
        assert!(m.is_unread(&msg("msg_S", Some("msg_A"), 501), ME));
    }

    #[test]
    fn a_thread_mark_reads_its_replies_and_nothing_else() {
        let mut m = marks(Some(("msg_Z", 0)), Some(0));
        m.threads.insert("msg_A".into(), "msg_M".into());
        assert!(!m.is_unread(&msg("msg_L", Some("msg_A"), 10), ME));
        assert!(m.is_unread(&msg("msg_N", Some("msg_A"), 10), ME));
        // Another thread is untouched by it.
        assert!(m.is_unread(&msg("msg_L", Some("msg_B"), 10), ME));
    }

    #[test]
    fn own_and_deleted_messages_are_never_unread() {
        let m = marks(None, Some(0));
        let mut mine = msg("msg_A", None, 10);
        mine.author_id = ME;
        assert!(!m.is_unread(&mine, ME));
        let mut gone = msg("msg_B", None, 10);
        gone.deleted = true;
        assert!(!m.is_unread(&gone, ME));
    }

    #[test]
    fn a_receipt_needs_the_mark_in_the_message_scope() {
        let mut m = marks(Some(("msg_M", 1000)), Some(0));
        m.threads.insert("msg_A".into(), "msg_K".into());
        // Old enough to count as read, but never actually reached by a mark.
        assert!(!m.is_unread(&msg("msg_X", Some("msg_B"), 10), ME));
        assert!(!m.has_read(&msg("msg_X", Some("msg_B"), 10)));
        assert!(m.has_read(&msg("msg_L", None, 10)));
        assert!(!m.has_read(&msg("msg_N", None, 10)));
        assert!(m.has_read(&msg("msg_K", Some("msg_A"), 10)));
        assert!(!m.has_read(&msg("msg_L", Some("msg_A"), 10)));
    }

    #[test]
    fn marks_only_move_forward() {
        assert!(advances(None, "msg_A"));
        assert!(advances(Some("msg_A"), "msg_B"));
        assert!(!advances(Some("msg_B"), "msg_A"));
        assert!(!advances(Some("msg_B"), "msg_B"));
        assert!(!advances(None, ""));
    }

    #[test]
    fn context_is_capped() {
        assert_eq!(context_len(None), DEFAULT_CONTEXT);
        assert_eq!(context_len(Some(0)), 0);
        assert_eq!(context_len(Some(500)), MAX_CONTEXT);
    }

    #[test]
    fn involvement_picks_the_strongest_reason() {
        assert_eq!(
            Involved::pick(false, true, true, true),
            Some(Involved::Replied)
        );
        assert_eq!(
            Involved::pick(false, false, false, true),
            Some(Involved::Opened)
        );
        assert_eq!(Involved::pick(false, false, false, false), None);
    }

    fn r(id: &str, ch: &str, root: Option<&str>) -> NewRef {
        NewRef {
            id: id.into(),
            channel_id: ch.into(),
            root_id: root.map(str::to_string),
        }
    }

    #[test]
    fn grouping_places_each_new_message_once_where_it_sits() {
        let new = vec![
            r("msg_1", "ch_b", None),
            r("msg_2", "ch_a", Some("msg_0")),
            r("msg_3", "ch_b", None),
            r("msg_4", "ch_b", Some("msg_3")),
            r("msg_5", "ch_a", None),
            r("msg_6", "ch_b", Some("msg_3")),
        ];
        let g = group(&new);
        assert_eq!(g.len(), 4);
        // ch_b first: its oldest unread is the oldest overall.
        assert_eq!(g[0].channel_id, "ch_b");
        assert_eq!(g[0].root_id, None);
        assert_eq!(g[0].new_ids, vec!["msg_1"]);
        // msg_3 heads a thread with new replies, so it moves there as root.
        assert_eq!(g[1].root_id.as_deref(), Some("msg_3"));
        assert!(g[1].root_unread);
        assert_eq!(g[1].new_ids, vec!["msg_4", "msg_6"]);
        assert_eq!(g[2].channel_id, "ch_a");
        assert_eq!(g[2].root_id, None);
        assert_eq!(g[2].new_ids, vec!["msg_5"]);
        assert_eq!(g[3].root_id.as_deref(), Some("msg_0"));
        assert!(!g[3].root_unread);
    }

    #[test]
    fn marks_after_cover_threads_and_unread_roots() {
        let new = vec![
            r("msg_1", "ch_b", None),
            r("msg_3", "ch_b", None),
            r("msg_4", "ch_b", Some("msg_3")),
            r("msg_7", "ch_b", Some("msg_0")),
        ];
        let m = marks_after(&group(&new));
        assert_eq!(
            m,
            vec![
                ("ch_b".into(), TOP.into(), "msg_3".into()),
                ("ch_b".into(), "msg_3".into(), "msg_4".into()),
                ("ch_b".into(), "msg_0".into(), "msg_7".into()),
            ]
        );
    }

    #[test]
    fn scope_is_the_thread_or_the_top_level() {
        assert_eq!(scope_of(None), TOP);
        assert_eq!(scope_of(Some("msg_A")), "msg_A");
    }
}
