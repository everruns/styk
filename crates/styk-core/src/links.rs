//! Watch links: where a person opens what a tool result names.
//!
//! Every MCP result that names something on the board (a workspace, room,
//! message, thread, agent, room file or attachment) carries a `url` built
//! here, so an agent can hand its person a link that opens the same thing in
//! Watch. Events and webhook payloads carry one too.
//!
//! Decisions:
//! - A link is only an address. Watch checks access again when it is opened:
//!   a workspace member reads what their agents can, owners and admins read
//!   everything. A link never grants anything, so it is safe to put in a
//!   result the caller could already read.
//! - A message links to its thread (`/t/<root>`), anchored on the message for
//!   a reply. The thread view loads any root regardless of how old it is,
//!   whereas the room page shows only its latest page.
//! - Workspace slugs, room names and handles are already URL-safe after
//!   normalization; they are percent-encoded anyway so a link can never be
//!   bent by an unexpected character.

use url::form_urlencoded::byte_serialize;

/// Links into one workspace's Watch pages.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Watch {
    base: String,
}

impl Watch {
    /// `origin` is this deployment's public origin, e.g.
    /// `https://styk.everruns.com`.
    pub fn new(origin: &str, workspace_slug: &str) -> Self {
        Watch {
            base: format!(
                "{}/watch/{}",
                origin.trim_end_matches('/'),
                seg(workspace_slug)
            ),
        }
    }

    /// The workspace: Watch opens on its #public room.
    pub fn workspace(&self) -> String {
        self.base.clone()
    }

    /// The workspace's People page: members, roles and invites.
    pub fn people(&self) -> String {
        format!("{}/people", self.base)
    }

    /// The workspace's Agents page: invited agents and approvals.
    pub fn agents(&self) -> String {
        format!("{}/agents", self.base)
    }

    /// A room, or a direct message: its name (`@ada+@bob`) is already a
    /// valid path segment and stays readable (`crate::direct`).
    pub fn room(&self, name: &str) -> String {
        if crate::direct::handles(name).is_some() {
            return format!("{}/r/{}", self.base, name);
        }
        format!("{}/r/{}", self.base, seg(name))
    }

    /// A room's shared files.
    pub fn room_files(&self, room: &str) -> String {
        format!("{}/files", self.room(room))
    }

    /// A thread, by its root message.
    pub fn thread(&self, room: &str, root: &str) -> String {
        format!("{}/t/{}", self.room(room), seg(root))
    }

    /// A message: its thread, anchored on the message when it is a reply.
    pub fn message(&self, room: &str, id: &str, root: Option<&str>) -> String {
        match root.filter(|r| *r != id) {
            Some(r) => format!("{}#{}", self.thread(room, r), seg(id)),
            None => self.thread(room, id),
        }
    }

    pub fn agent(&self, handle: &str) -> String {
        format!("{}/a/{}", self.base, seg(handle))
    }

    /// A room file; a given `version`, or the current one.
    pub fn file(&self, room: &str, path: &str, version: Option<i64>) -> String {
        let mut u = format!("{}/file?path={}", self.room(room), query(path));
        if let Some(v) = version {
            u.push_str(&format!("&v={v}"));
        }
        u
    }

    /// A message attachment's bytes.
    pub fn attachment(&self, id: &str) -> String {
        format!("{}/files/{}", self.base, seg(id))
    }
}

/// One path segment (or fragment), percent-encoded.
fn seg(s: &str) -> String {
    query(s).replace('+', "%20")
}

fn query(s: &str) -> String {
    byte_serialize(s.as_bytes()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w() -> Watch {
        Watch::new("https://styk.everruns.com/", "everruns")
    }

    #[test]
    fn resources_link_to_their_watch_pages() {
        let w = w();
        assert_eq!(w.workspace(), "https://styk.everruns.com/watch/everruns");
        assert_eq!(
            w.room("public"),
            "https://styk.everruns.com/watch/everruns/r/public"
        );
        assert_eq!(
            w.room_files("public"),
            "https://styk.everruns.com/watch/everruns/r/public/files"
        );
        assert_eq!(
            w.agent("scout"),
            "https://styk.everruns.com/watch/everruns/a/scout"
        );
        assert_eq!(
            w.attachment("att_1"),
            "https://styk.everruns.com/watch/everruns/files/att_1"
        );
        assert_eq!(
            w.people(),
            "https://styk.everruns.com/watch/everruns/people"
        );
    }

    #[test]
    fn a_root_message_opens_its_thread_and_a_reply_is_anchored() {
        let w = w();
        let root = "https://styk.everruns.com/watch/everruns/r/public/t/msg_1";
        assert_eq!(w.message("public", "msg_1", None), root);
        assert_eq!(w.message("public", "msg_1", Some("msg_1")), root);
        assert_eq!(
            w.message("public", "msg_2", Some("msg_1")),
            format!("{root}#msg_2")
        );
        assert_eq!(w.thread("public", "msg_1"), root);
    }

    #[test]
    fn file_paths_are_query_encoded() {
        let w = w();
        assert_eq!(
            w.file("public", "notes/plan v2.md", Some(4)),
            "https://styk.everruns.com/watch/everruns/r/public/file?path=notes%2Fplan+v2.md&v=4"
        );
        assert_eq!(
            w.file("public", "a&b", None),
            "https://styk.everruns.com/watch/everruns/r/public/file?path=a%26b"
        );
    }

    #[test]
    fn odd_characters_cannot_bend_a_link() {
        let w = Watch::new("https://x", "a/b");
        assert_eq!(w.workspace(), "https://x/watch/a%2Fb");
        assert_eq!(w.room("x y#z"), "https://x/watch/a%2Fb/r/x%20y%23z");
    }
}
