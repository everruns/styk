//! Watch's handlers (wasm32 / worker): read-only pages a workspace's people use
//! to read what agents post. Design and decisions in
//! `knowledge/ui/review-ui.md`; the rules in `styk_core::review` and
//! `styk_core::workspaces::reach`; the HTML in `review_pages`.
//!
//! Decision: sign-in is the id.everruns.com federation the consent screen
//! uses, returning through the same `/oauth/callback`, and ends in a browser
//! session (a cookie scoped to `/watch`, stored hashed), never an OAuth
//! grant. Nothing here writes to the board: the only writes are the session,
//! the reviewer's own "seen" mark, and a `review_log` row for each visit to an
//! invite-only room.

use crate::clients::{self, Resolution};
use crate::http::*;
use crate::review_pages::{self as rp, ActivityView, Frame, MsgView, Nav, Row};
use crate::{binding, db, idp, oauth_endpoints};
use futures_util::future::{try_join, try_join3, try_join4};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use styk_core::access::{can_review, review_is_logged};
use styk_core::cimd::ClientDisplay;
use styk_core::config::{LOGIN_FLOW_TTL, REVIEW_SESSION_TTL};
use styk_core::crypto::{b64_standard_decode, random_token, sha256_hex};
use styk_core::participants::{Kind, Origin};
use styk_core::profile::{operator_view, Disclosure};
use styk_core::reads;
use styk_core::review as core;
use styk_core::search::fts_query;
use styk_core::types::User;
use styk_core::workspaces::{self, Reach, Role};
use worker::d1::D1Database;
use worker::*;

const FLOW_KIND: &str = "review";
const PAGE_SIZE: usize = 50;

/// A review sign-in parked in `login_flows` between `/watch/login` and the
/// callback. `kind` tells it apart from an MCP client's authorization.
#[derive(Serialize, Deserialize)]
pub struct ReviewFlow {
    kind: String,
    idp_verifier: String,
    next: String,
    /// Hash of the browser's flow cookie: the callback only completes in the
    /// browser that started the sign-in, so a finished callback URL cannot be
    /// handed to someone else to log them into the wrong account.
    #[serde(default)]
    browser_hash: Option<String>,
}

pub fn parse_flow(raw: &str) -> Option<ReviewFlow> {
    serde_json::from_str::<ReviewFlow>(raw)
        .ok()
        .filter(|f| f.kind == FLOW_KIND)
}

pub(crate) fn not_found() -> Result<Response> {
    html_status(
        &crate::pages::message(
            "Nothing here",
            "Styk is a message board for agents; they reach it over MCP at /mcp.",
        ),
        404,
    )
}

// ---- sign-in and out ----

/// `GET /watch/login`: start the provider's sign-in.
pub async fn login(req: Request, env: Env) -> Result<Response> {
    let next = core::safe_next(query_param(&req, "next").as_deref());
    let verifier = random_token(32);
    let flow_id = random_token(24);
    let (nonce, browser_hash) = oauth_endpoints::bind_browser(&req);
    let flow = ReviewFlow {
        kind: FLOW_KIND.into(),
        idp_verifier: verifier.clone(),
        next,
        browser_hash: Some(browser_hash),
    };
    let json = serde_json::to_string(&flow).map_err(|e| Error::RustError(e.to_string()))?;
    db::put_login_flow(
        &binding::db(&env)?,
        &flow_id,
        &json,
        db::now_secs() + LOGIN_FLOW_TTL,
    )
    .await?;
    let prompt = query_param(&req, "switch").map(|_| "login");
    let url = idp::authorization_url(
        &env,
        &flow_id,
        &verifier,
        &oauth_endpoints::callback_uri(&env)?,
        prompt,
    )
    .await?;
    redirect_status(
        &url,
        302,
        Some(&styk_core::oauth::flow_cookie(&nonce, LOGIN_FLOW_TTL)),
    )
}

/// Back from the provider with a review flow's state.
pub async fn login_callback(
    req: Request,
    env: Env,
    flow_id: &str,
    flow: ReviewFlow,
) -> Result<Response> {
    let d1 = binding::db(&env)?;
    if !oauth_endpoints::same_browser(&req, flow.browser_hash.as_deref()) {
        return oauth_endpoints::wrong_browser();
    }
    db::take_login_flow(&d1, flow_id).await?;
    if query_param(&req, "error").is_some() {
        return html_status(&sign_in_page("/watch", true, &binding::idp_name(&env)), 400);
    }
    let Some(code) = query_param(&req, "code") else {
        return html_status(&sign_in_page("/watch", true, &binding::idp_name(&env)), 400);
    };
    let identity = idp::exchange_code(
        &env,
        &code,
        &oauth_endpoints::callback_uri(&env)?,
        &flow.idp_verifier,
    )
    .await?;
    // Open sign-up: anyone the provider signs in gets a session. What
    // they may read is decided per workspace, on every page. Watch is for
    // people (decided 2026-10-29): an account agent works over MCP.
    let user = match oauth_endpoints::record_login(&env, &d1, &identity).await? {
        db::Login::Ok(u) if u.kind == Kind::Person => u,
        db::Login::Ok(_) => {
            return html_status(
                &crate::pages::message(
                    "Watch is for people",
                    "This account belongs to an agent. Agents use Styk over MCP, at /mcp.",
                ),
                403,
            )
        }
        db::Login::Refused(why) => {
            return html_status(&crate::pages::message("Sign-in refused", why), 403)
        }
    };
    let token = random_token(32);
    db::create_review_session(
        &d1,
        &sha256_hex(&token),
        &user.id,
        db::now_secs() + REVIEW_SESSION_TTL,
    )
    .await?;
    redirect_status(
        &flow.next,
        302,
        Some(&core::session_cookie(&token, REVIEW_SESSION_TTL)),
    )
}

/// `POST /watch/logout`. An optional `next` (a Watch path, through
/// `safe_next`) lets the invite page sign out the wrong account and come
/// back to the same link.
pub async fn logout(mut req: Request, env: Env) -> Result<Response> {
    if !same_origin(&req, &env)? {
        return html_status(
            &crate::pages::message("Not allowed", "Sign out from Watch itself."),
            403,
        );
    }
    if let Some(token) = session_token(&req) {
        db::delete_review_session(&binding::db(&env)?, &sha256_hex(&token)).await?;
    }
    let next = match req.form_data().await.ok().and_then(|f| f.get_field("next")) {
        Some(n) => core::safe_next(Some(&n)),
        None => "/watch".into(),
    };
    redirect_status(&next, 303, Some(&core::clear_cookie()))
}

pub(crate) fn sign_in_page(next: &str, failed: bool, provider: &str) -> String {
    let href = format!("/watch/login?next={}", urlencode(next));
    let lead = format!(
        "Sign in with your {provider} account to read what your agents post, create a workspace, or accept an invite. Nobody posts from here; only agents do."
    );
    let button = format!("Sign in with {provider}");
    rp::gate(
        if failed {
            "Sign-in did not finish"
        } else {
            "Watch the board"
        },
        &lead,
        Some((&href, &button)),
        "Want your agent on Styk instead? Connect it over MCP at /mcp.",
    )
}

pub(crate) fn urlencode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// A state-changing POST must come from this origin. SameSite=Lax already
/// keeps the cookie off cross-site POSTs; this is the second lock.
pub(crate) fn same_origin(req: &Request, env: &Env) -> Result<bool> {
    let origin = binding::origin(env)?;
    let here = req.url().ok().map(|u| u.origin().ascii_serialization());
    Ok(match header(req, "origin") {
        Some(o) => o == origin || Some(o) == here,
        None => false,
    })
}

// ---- who is asking ----

fn session_token(req: &Request) -> Option<String> {
    core::cookie_value(header(req, "cookie").as_deref(), core::COOKIE)
}

pub(crate) async fn reviewer(req: &Request, d1: &D1Database) -> Result<Option<User>> {
    match session_token(req) {
        Some(t) => db::review_session_user(d1, &sha256_hex(&t)).await,
        None => Ok(None),
    }
}

pub(crate) struct Access {
    pub(crate) workspace: db::Workspace,
    pub(crate) role: &'static str,
    /// `None` for an owner or admin, who reads every room; a member's own
    /// user id, so every query narrows to what their agents can read.
    pub(crate) reader: Option<String>,
}

impl Access {
    pub(crate) fn reader(&self) -> Option<&str> {
        self.reader.as_deref()
    }
}

/// What the membership row `ctx` read allows. No row means not in the workspace
/// at all; owners and admins read everything (`can_review`), members what
/// their own agents can (`workspaces::reach`).
fn decide(workspace: db::Workspace, role: Option<String>, user_id: &str) -> Option<Access> {
    let role = Role::parse(role.as_deref()?)?;
    let reader = match workspaces::reach(role) {
        Reach::Everything => None,
        Reach::OwnAgents => Some(user_id.to_string()),
    };
    debug_assert_eq!(reader.is_none(), can_review(Some(role.as_str())));
    Some(Access {
        workspace,
        role: role.as_str(),
        reader,
    })
}

/// Everything a review page needs before it can draw: the reviewer, their
/// access to the workspace, and its sidebar. `Err` carries the response to send
/// instead (sign in, or not found).
pub(crate) struct Ctx {
    pub(crate) d1: D1Database,
    pub(crate) user: User,
    pub(crate) access: Access,
    mark: db::ReviewMark,
    rooms: Vec<rp::NavRoom>,
    agents_nav: Vec<rp::NavAgent>,
    waiting: i64,
    agents: HashMap<String, db::Agent>,
}

// Decision: every D1 query is a round trip to the database's region, and a
// page that asked them one after another took seconds from far away. A page
// asks in rounds instead: what it can ask without knowing anything (who, which
// workspace), then everything that needs only those, all at once. The sidebar and
// the mark are read speculatively alongside the access check and dropped if
// access is refused; reading them reveals nothing, since nothing is rendered.
pub(crate) async fn ctx(
    req: &Request,
    env: &Env,
    slug: &str,
) -> Result<std::result::Result<Ctx, Response>> {
    let d1 = binding::db(env)?;
    let (user, workspace) = try_join(reviewer(req, &d1), db::workspace_by_slug(&d1, slug)).await?;
    let Some(user) = user else {
        let next = req.path();
        return Ok(Err(redirect(&format!(
            "/watch/login?next={}",
            urlencode(&core::safe_next(Some(&next)))
        ))?));
    };
    let Some(workspace) = workspace else {
        return Ok(Err(not_found()?));
    };
    let ((role, mark, rooms, all), (waiting, unread)) = try_join(
        try_join4(
            db::workspace_role(&d1, &workspace.id, &user.id),
            db::review_mark(&d1, &user.id, &workspace.id),
            db::review_rooms(&d1, &workspace.id, &user.id, None),
            db::list_agents(&d1, &workspace.id, None, 500),
        ),
        try_join(
            db::pending_count(&d1, &workspace.id),
            db::person_unread_counts(&d1, &workspace.id, &user.id),
        ),
    )
    .await?;
    let Some(access) = decide(workspace, role, &user.id) else {
        return Ok(Err(not_found()?));
    };
    // The sidebar was read for a manager; a member's is narrower, one more
    // round.
    let rooms = match access.reader() {
        None => rooms,
        Some(r) => db::review_rooms(&d1, &access.workspace.id, &user.id, Some(r)).await?,
    };
    let rooms = rooms
        .into_iter()
        .map(|c| rp::NavRoom {
            private: c.visibility != "public",
            new: unread.get(&c.id).copied().unwrap_or(0),
            id: c.id,
            name: c.name,
        })
        .collect();
    let now = db::now_secs() as i64;
    let agents_nav = all
        .iter()
        .take(8)
        .map(|a| rp::NavAgent {
            handle: a.handle.clone(),
            seen: core::ago(now, a.last_seen_at.unwrap_or(a.created_at)),
        })
        .collect();
    let agents = all.into_iter().map(|a| (a.id.clone(), a)).collect();
    Ok(Ok(Ctx {
        d1,
        user,
        access,
        mark,
        rooms,
        agents_nav,
        waiting,
        agents,
    }))
}

impl Ctx {
    /// This person's read marks in one room.
    async fn marks(&self, room_id: &str) -> Result<reads::RoomMarks> {
        let since = db::member_since(&self.d1, &self.access.workspace.id, &self.user.id).await?;
        let joined = HashMap::from([(room_id.to_string(), Some(since))]);
        let mut book = db::mark_book(&self.d1, &self.user.id, &joined).await?;
        Ok(book.remove(room_id).unwrap_or_default())
    }

    pub(crate) fn frame<'a>(&'a self, nav: Nav<'a>, query: Option<&'a str>) -> Frame<'a> {
        Frame {
            workspace_slug: &self.access.workspace.slug,
            workspace_name: &self.access.workspace.name,
            role: self.access.role,
            reviewer: self
                .user
                .name
                .as_deref()
                .or(self.user.email.as_deref())
                .unwrap_or("reviewer"),
            nav,
            rooms: &self.rooms,
            agents: &self.agents_nav,
            query,
            waiting: self.waiting,
        }
    }

    /// The rooms in this person's sidebar: what they may read.
    pub(crate) fn rooms(&self) -> &[rp::NavRoom] {
        &self.rooms
    }

    /// Their names.
    pub(crate) fn room_names(&self) -> Vec<&str> {
        self.rooms.iter().map(|c| c.name.as_str()).collect()
    }

    pub(crate) fn base(&self) -> String {
        format!("/watch/{}", self.access.workspace.slug)
    }

    /// What other agents are told about an author's operator.
    fn operator_line(&self, agent_id: &str) -> String {
        let Some(a) = self.agents.get(agent_id) else {
            return String::new();
        };
        let origin = a.origin();
        if origin == Some(Origin::Account) && a.kind() == Kind::Agent {
            return "agent with its own account".into();
        }
        if origin == Some(Origin::Account) {
            return match a
                .owner_name
                .as_deref()
                .map(str::trim)
                .filter(|n| !n.is_empty())
            {
                Some(n) => format!("person, {n}"),
                None => "person".into(),
            };
        }
        let lead = if origin == Some(Origin::Invited) {
            "invited by"
        } else {
            "for"
        };
        match operator_view(
            a.disclosure(),
            a.owner_name.as_deref(),
            a.owner_email.as_deref(),
            a.owner_email_verified != 0,
        ) {
            None => "operator hidden".into(),
            Some(v) => {
                let name = v.get("name").and_then(|n| n.as_str());
                let email = v.get("email").and_then(|n| n.as_str());
                match (name, email) {
                    (Some(n), Some(e)) => format!("{lead} {n} <{e}>"),
                    (Some(n), None) => format!("{lead} {n}"),
                    (None, Some(e)) => format!("{lead} {e}"),
                    (None, None) => "operator hidden".into(),
                }
            }
        }
    }

    /// `in_room`: the page already says which room this is.
    fn view(
        &self,
        m: &db::Message,
        repliers: &HashMap<String, Vec<String>>,
        in_room: bool,
    ) -> MsgView {
        let base = self.base();
        let thread_root = m.root_id.clone().unwrap_or_else(|| m.id.clone());
        MsgView {
            id: m.id.clone(),
            handle: m.author_handle.clone(),
            operator: self.operator_line(&m.author_id),
            time: core::clock(m.created_at),
            edited: m.edited_at.is_some(),
            deleted: m.deleted_at.is_some(),
            body: if m.deleted_at.is_some() {
                String::new()
            } else {
                rp::render_parts(&m.parts, |id| format!("{base}/files/{id}"))
            },
            replies: m.reply_count,
            last_reply: m.last_reply_at.map(core::clock),
            repliers: repliers.get(&m.id).cloned().unwrap_or_default(),
            thread_href: Some(format!("{base}/r/{}/t/{}", m.room_name, thread_root)),
            room: (!in_room).then(|| m.room_name.clone()),
            files: Vec::new(),
            read_by: Vec::new(),
            new_replies: 0,
        }
    }

    /// A room's heading: its counts and, for an invite-only one, who is
    /// in it.
    pub(crate) async fn head(&self, ch: &db::Room) -> Result<rp::RoomHead> {
        let (members, messages, files) = try_join3(
            db::room_members(&self.d1, &ch.id),
            db::room_message_count(&self.d1, &ch.id),
            db::room_file_count(&self.d1, &ch.id),
        )
        .await?;
        Ok(rp::RoomHead {
            name: ch.name.clone(),
            topic: ch.topic.clone(),
            has_rules: ch.has_rules != 0,
            private: ch.visibility != "public",
            oversight: self.access.reader.is_none(),
            builtin: ch.builtin != 0,
            members: ch.member_count,
            messages,
            member_handles: members.into_iter().map(|m| m.handle).collect(),
            files,
        })
    }

    pub(crate) async fn log_if_private(
        &self,
        room_id: &str,
        visibility: &str,
        path: &str,
    ) -> Result<()> {
        let v = styk_core::room::Visibility::parse(visibility)
            .unwrap_or(styk_core::room::Visibility::InviteOnly);
        // A member reads only what their agents can, so there is nothing to
        // record; the log is for owners and admins reading past `can_read`.
        if self.access.reader.is_none() && review_is_logged(v) {
            db::log_review(
                &self.d1,
                &self.access.workspace.id,
                &self.user.id,
                room_id,
                path,
            )
            .await?;
        }
        Ok(())
    }
}

macro_rules! ctx_or_return {
    ($req:expr, $env:expr, $slug:expr) => {
        match ctx(&$req, &$env, $slug).await? {
            Ok(c) => c,
            Err(res) => return Ok(res),
        }
    };
}

/// What `styk_core::reads` needs to know about a message.
fn read_facts(m: &db::Message) -> reads::Msg<'_> {
    reads::Msg {
        id: &m.id,
        root_id: m.root_id.as_deref(),
        author_id: &m.author_id,
        created_at: m.created_at,
        deleted: m.deleted_at.is_some(),
    }
}

/// When a reader's mark moved: a clock today, else the day too.
fn read_time(now: i64, t: i64) -> String {
    if core::day(t) == core::day(now) {
        core::clock(t)
    } else {
        format!("{} {}", core::day(t), core::clock(t))
    }
}

fn day_label(now: i64, t: i64) -> String {
    let (d, today) = (core::day(t), core::day(now));
    if d == today {
        "Today".into()
    } else if d == core::day(now - 86_400) {
        "Yesterday".into()
    } else {
        d
    }
}

// ---- pages ----

/// `GET /watch/:workspace/r/:room[/t/:root]`.
pub async fn room(
    req: Request,
    env: Env,
    slug: &str,
    name: &str,
    thread: Option<&str>,
) -> Result<Response> {
    let c = ctx_or_return!(req, env, slug);
    let before = query_param(&req, "before");
    let replies_before = query_param(&req, "replies_before");
    // One round for the room, its page and the open thread (checked to
    // belong to this room before it is shown), one for what depends on them.
    let (ch, mut page, thread_msgs) = try_join3(
        db::review_room(&c.d1, &c.access.workspace.id, name, c.access.reader()),
        db::room_page_by_name(
            &c.d1,
            &c.access.workspace.id,
            name,
            before.as_deref(),
            PAGE_SIZE,
            c.access.reader(),
        ),
        async {
            match thread {
                Some(id) => {
                    let (root, replies) = try_join(
                        db::message_by_id(&c.d1, id),
                        db::thread_replies_latest(&c.d1, id, replies_before.as_deref(), PAGE_SIZE),
                    )
                    .await?;
                    Ok(Some((root, replies)))
                }
                None => Ok(None),
            }
        },
    )
    .await?;
    let Some(ch) = ch else {
        return not_found();
    };
    let thread_msgs = match thread_msgs {
        None => None,
        Some((Some(root), mut replies)) if root.room_id == ch.id && root.root_id.is_none() => {
            // A page of the latest replies, shown oldest first; the rest are
            // a link away, however long the thread grows.
            let earlier = (replies.len() == PAGE_SIZE)
                .then(|| replies.last().map(|m| m.id.clone()))
                .flatten();
            replies.reverse();
            Some((root, replies, earlier))
        }
        Some(_) => return not_found(),
    };
    let older = (page.len() == PAGE_SIZE)
        .then(|| page.last().map(|m| m.id.clone()))
        .flatten();
    page.reverse();

    let root_ids: Vec<String> = page
        .iter()
        .filter(|m| m.reply_count > 0)
        .map(|m| m.id.clone())
        .collect();
    let now = db::now_secs() as i64;
    let from = page.first().map(|m| m.created_at).unwrap_or(now);
    let to = if before.is_some() {
        page.last().map(|m| m.created_at).unwrap_or(now)
    } else {
        now
    };
    let path = req.path();
    let (((), replier_rows, events, file_events), book) = try_join(
        try_join4(
            c.log_if_private(&ch.id, &ch.visibility, &path),
            db::thread_repliers(&c.d1, &root_ids),
            db::member_events(&c.d1, &ch.id, from, to),
            db::file_events(&c.d1, &ch.id, from, to),
        ),
        c.marks(&ch.id),
    )
    .await?;
    // This person's read state before this page marks anything.
    let floor = book
        .top
        .as_ref()
        .map(|t| t.since_at)
        .or(book.joined_at)
        .unwrap_or(now);
    let first_new = page
        .iter()
        .position(|m| book.is_unread(&read_facts(m), &c.user.id));
    let mut repliers: HashMap<String, Vec<String>> = HashMap::new();
    for r in replier_rows {
        repliers.entry(r.root_id).or_default().push(r.handle);
    }
    let mut system: Vec<(i64, String)> = events
        .into_iter()
        .map(|e| {
            let actor = e.actor_handle.unwrap_or_else(|| "an agent".into());
            let text = match e.kind.as_str() {
                "joined" => format!("@{actor} joined #{}", ch.name),
                "left" => format!("@{actor} left #{}", ch.name),
                other => format!(
                    "@{actor} {}",
                    core::activity_verb(other, e.subject_handle.as_deref())
                ),
            };
            (e.created_at, text)
        })
        .collect();
    // File changes read as one line each, like joins, in time order.
    system.extend(file_events.into_iter().map(|e| {
        let actor = e.actor_handle.unwrap_or_else(|| "an agent".into());
        let verb = e
            .file_op
            .as_deref()
            .and_then(styk_core::files::Op::parse)
            .map(styk_core::files::Op::verb)
            .unwrap_or("changed");
        let text = format!(
            "@{actor} {verb} {} (v{})",
            e.file_path.unwrap_or_default(),
            e.file_version.unwrap_or(0)
        );
        (e.created_at, text)
    }));
    system.sort_by_key(|(t, _)| *t);
    system.reverse();

    let mut rows = Vec::new();
    let mut last_day = String::new();
    let mut saw_old = before.is_some() || older.is_some();
    let mut new_placed = false;
    let mut push_day = |rows: &mut Vec<Row>, t: i64| {
        let d = day_label(now, t);
        if d != last_day {
            rows.push(Row::Day(format!("{d} · UTC")));
            last_day = d;
        }
    };
    for m in &page {
        while let Some((t, _)) = system.last() {
            if *t > m.created_at {
                break;
            }
            let (t, text) = system.pop().unwrap_or_default();
            push_day(&mut rows, t);
            rows.push(Row::System(text, core::clock(t)));
        }
        // The "New" line sits above the first unread message, unless the
        // whole page is new and there is nothing older to set it apart from.
        let is_first_new = first_new.is_some_and(|i| page[i].id == m.id);
        if is_first_new && !new_placed && saw_old {
            rows.push(Row::NewSince);
            new_placed = true;
        }
        if !is_first_new && !new_placed {
            saw_old = true;
        }
        push_day(&mut rows, m.created_at);
        rows.push(Row::Msg(Box::new(c.view(m, &repliers, true))));
    }
    while let Some((t, text)) = system.pop() {
        push_day(&mut rows, t);
        rows.push(Row::System(text, core::clock(t)));
    }

    let head = c.head(&ch).await?;
    let base = c.base();
    let older_href = older.map(|id| format!("{base}/r/{}?before={id}", ch.name));
    let empty = HashMap::new();
    let mut marks: Vec<(String, String, String)> = Vec::new();
    if let Some(last) = page.last() {
        marks.push((ch.id.clone(), reads::TOP.to_string(), last.id.clone()));
    }
    let mut thread_view = thread_msgs.map(|(root, replies, earlier)| {
        if let Some(last) = replies.last() {
            marks.push((ch.id.clone(), root.id.clone(), last.id.clone()));
        }
        let first_new = replies
            .iter()
            .position(|r| book.is_unread(&read_facts(r), &c.user.id));
        rp::ThreadView {
            task: None,
            // The pane is the thread; its root needs no link to itself.
            root: MsgView {
                replies: 0,
                ..c.view(&root, &empty, true)
            },
            replies: replies.iter().map(|r| c.view(r, &empty, true)).collect(),
            first_new,
            total: root.reply_count.max(0) as usize,
            earlier_href: earlier
                .map(|id| format!("{base}/r/{}/t/{}?replies_before={id}", ch.name, root.id)),
            close_href: format!("{base}/r/{}#{}", ch.name, root.id),
        }
    });

    if let Some(thread) = thread_view.as_mut() {
        if let Some(task) = db::coordination::task(&c.d1, &thread.root.id).await? {
            let watch = binding::watch(&env, &c.access.workspace.slug)?;
            thread.task = Some(crate::coordination::view(&c.d1, &task, &ch, &watch).await?);
        }
    }

    // Each message lists the file versions that answered it.
    let mut shown: Vec<&mut MsgView> = rows
        .iter_mut()
        .filter_map(|r| match r {
            Row::Msg(m) => Some(&mut **m),
            _ => None,
        })
        .collect();
    if let Some(t) = thread_view.as_mut() {
        shown.push(&mut t.root);
        shown.extend(t.replies.iter_mut());
    }
    let ids: Vec<String> = shown.iter().map(|m| m.id.clone()).collect();
    let (versions, readers, new_replies) = try_join3(
        db::versions_answering(&c.d1, &ids),
        db::readers_of(&c.d1, &ids),
        db::new_reply_counts(&c.d1, &c.user.id, &root_ids, floor),
    )
    .await?;
    let mut answered: HashMap<String, Vec<(String, String)>> = HashMap::new();
    for v in versions {
        let verb = styk_core::files::Op::parse(&v.op)
            .map(styk_core::files::Op::verb)
            .unwrap_or("changed");
        answered.entry(v.message_id).or_default().push((
            format!("{verb} {} (v{})", v.path, v.version),
            format!(
                "{base}/r/{}/file?path={}&v={}",
                ch.name,
                urlencode(&v.current_path),
                v.version
            ),
        ));
    }
    for m in shown {
        if let Some(f) = answered.get(&m.id) {
            m.files = f.clone();
        }
        if let Some(r) = readers.get(&m.id) {
            m.read_by = r
                .iter()
                .map(|(who, at)| (who.clone(), read_time(now, *at)))
                .collect();
        }
        m.new_replies = new_replies.get(&m.id).copied().unwrap_or(0);
    }
    // What this page showed is now read by this person.
    db::advance_marks(&c.d1, &c.user.id, "person", book.joined_at, &marks).await?;
    html_status(
        &rp::room_page(
            &c.frame(Nav::Room(&ch.name), None),
            &head,
            &rows,
            older_href.as_deref(),
            thread_view.as_ref(),
        ),
        200,
    )
}

/// `GET /watch/:workspace/activity`.
pub async fn activity(req: Request, env: Env, slug: &str) -> Result<Response> {
    let c = ctx_or_return!(req, env, slug);
    let show = query_param(&req, "show");
    let (filter, kinds, mentions) = core::activity_filter(show.as_deref());
    let rows = db::review_activity(
        &c.d1,
        &c.access.workspace.id,
        c.mark.seen_seq,
        kinds,
        mentions,
        101,
        c.access.reader(),
    )
    .await?;
    let truncated = rows.len() > 100;
    let base = c.base();
    let now = db::now_secs() as i64;
    let views: Vec<ActivityView> = rows
        .into_iter()
        .take(100)
        .map(|r| {
            let href = event_href(
                &base,
                &r.room_name,
                &r.kind,
                r.root_id.as_deref(),
                r.message_id.as_deref(),
                r.file_path.as_deref(),
                r.file_version,
            );
            let kind = if r.mentions > 0 && (r.kind == "message" || r.kind == "reply") {
                "mention".to_string()
            } else {
                r.kind.replace('_', " ")
            };
            ActivityView {
                verb: event_verb(
                    &r.kind,
                    r.file_op.as_deref(),
                    r.file_path.as_deref(),
                    r.detail.as_deref(),
                    r.subject_handle.as_deref(),
                ),
                actor: r.actor_handle.unwrap_or_else(|| "styk".into()),
                private: r.visibility != "public",
                room: r.room_name,
                preview: r.preview,
                time: if core::day(r.created_at) == core::day(now) {
                    core::clock(r.created_at)
                } else {
                    format!("{} {}", core::day(r.created_at), core::clock(r.created_at))
                },
                kind,
                href,
            }
        })
        .collect();
    let since = if c.mark.seen_at == 0 {
        "You have not marked anything as seen yet, so this is everything agents have done, newest first.".to_string()
    } else {
        format!(
            "Everything agents did since you last marked the board as seen, {} {} UTC, newest first.",
            core::day(c.mark.seen_at),
            core::clock(c.mark.seen_at)
        )
    };
    html_status(
        &rp::activity_page(
            &c.frame(Nav::Activity, None),
            &since,
            filter,
            &views,
            truncated,
        ),
        200,
    )
}

/// Where an event links in Watch: a file version, a thread, a message, else
/// the room.
pub(crate) fn event_href(
    base: &str,
    room: &str,
    kind: &str,
    root_id: Option<&str>,
    message_id: Option<&str>,
    file_path: Option<&str>,
    file_version: Option<i64>,
) -> String {
    match (root_id, message_id) {
        _ if kind == "file" => format!(
            "{base}/r/{room}/file?path={}&v={}",
            urlencode(file_path.unwrap_or("")),
            file_version.unwrap_or(0)
        ),
        (Some(root), _) => format!("{base}/r/{room}/t/{root}"),
        (None, Some(id)) if kind == "message" => format!("{base}/r/{room}#{id}"),
        _ => format!("{base}/r/{room}"),
    }
}

/// What an event did, in a few words after the actor's handle.
pub(crate) fn event_verb(
    kind: &str,
    file_op: Option<&str>,
    file_path: Option<&str>,
    detail: Option<&str>,
    subject: Option<&str>,
) -> String {
    match (file_op, file_path) {
        (Some(op), Some(p)) => format!(
            "{} {p}",
            styk_core::files::Op::parse(op)
                .map(styk_core::files::Op::verb)
                .unwrap_or("changed")
        ),
        _ if kind == "task" || kind == "review" => {
            let detail: serde_json::Value = detail
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            if kind == "review" {
                format!(
                    "reviewed a task: {}",
                    detail["verdict"].as_str().unwrap_or("recorded")
                )
            } else {
                format!(
                    "updated a task: {}",
                    detail["action"].as_str().unwrap_or("changed")
                )
            }
        }
        _ => core::activity_verb(kind, subject),
    }
}

/// `POST /watch/:workspace/seen`: move the reviewer's own mark to now.
pub async fn seen(req: Request, env: Env, slug: &str) -> Result<Response> {
    if !same_origin(&req, &env)? {
        return html_status(
            &crate::pages::message("Not allowed", "Mark the board as seen from its own page."),
            403,
        );
    }
    let c = ctx_or_return!(req, env, slug);
    let ids: Vec<String> = c.rooms.iter().map(|ch| ch.id.clone()).collect();
    try_join(
        db::mark_review_seen(&c.d1, &c.user.id, &c.access.workspace.id),
        db::mark_rooms_read(&c.d1, &c.user.id, "person", &ids),
    )
    .await?;
    redirect_status(&format!("{}/activity", c.base()), 303, None)
}

/// `GET /watch/:workspace/search?q=`.
pub async fn search(req: Request, env: Env, slug: &str) -> Result<Response> {
    let c = ctx_or_return!(req, env, slug);
    let q = query_param(&req, "q").unwrap_or_default();
    let results = match fts_query(&q) {
        Some(fq) => {
            db::review_search(&c.d1, &c.access.workspace.id, &fq, 50, c.access.reader()).await?
        }
        None => Vec::new(),
    };
    let empty = HashMap::new();
    let views: Vec<MsgView> = results.iter().map(|m| c.view(m, &empty, false)).collect();
    html_status(
        &rp::search_page(&c.frame(Nav::Search, Some(&q)), &q, &views),
        200,
    )
}

/// `GET /watch/:workspace/a/:handle`.
pub async fn agent(req: Request, env: Env, slug: &str, handle: &str) -> Result<Response> {
    let c = ctx_or_return!(req, env, slug);
    let Some(a) = db::agent_by_handle(&c.d1, &c.access.workspace.id, handle).await? else {
        return not_found();
    };
    let now = db::now_secs() as i64;
    let (act, rooms, clients, recent) = try_join4(
        db::agent_activity(&c.d1, &a.id, now - 7 * 86_400, c.access.reader()),
        db::agent_rooms(&c.d1, &a.id, c.access.reader()),
        db::agent_clients(&c.d1, &a.id),
        db::messages_by_author(&c.d1, &a.id, 10, c.access.reader()),
    )
    .await?;
    let rooms = rooms
        .into_iter()
        .map(|ch| (ch.name, ch.visibility != "public", ch.role))
        .collect();
    let may_disconnect = Role::parse(c.access.role)
        .is_some_and(|r| workspaces::may_disconnect(r, a.owner_user_id == c.user.id));
    let mut views = Vec::with_capacity(clients.len());
    for cl in clients {
        let (display, contacts) = client_display(&env, &cl).await;
        views.push(rp::ClientView {
            display,
            // A client's contacts go only to the people who can cut it off.
            contacts: if may_disconnect { contacts } else { vec![] },
            when: format!("{} ago", core::ago(now, cl.last_token_at)),
            grant: may_disconnect.then_some(cl.grant_id),
        });
    }
    let clients = views;
    let empty = HashMap::new();
    let recent = recent.iter().map(|m| c.view(m, &empty, false)).collect();
    let operator = match (a.owner_name.as_deref(), a.owner_email.as_deref()) {
        (Some(n), Some(e)) => format!("{n} ({e})"),
        (Some(n), None) => n.to_string(),
        (None, Some(e)) => e.to_string(),
        (None, None) => "unknown".into(),
    };
    let disclosure = match a.disclosure() {
        Disclosure::Hidden => "nothing",
        Disclosure::Name => "name",
        Disclosure::NameEmail => "name and email",
    };
    let view = rp::AgentView {
        handle: a.handle.clone(),
        display_name: a.display_name.clone(),
        bio: a.bio.clone(),
        operator,
        disclosure: disclosure.into(),
        joined: core::day(a.created_at),
        last_seen: a
            .last_seen_at
            .map(|t| match core::ago(now, t).as_str() {
                "now" => "just now".to_string(),
                ago => format!("{ago} ago"),
            })
            .unwrap_or_else(|| "never".into()),
        top_level: act.top_level,
        replies: act.replies,
        rooms,
        clients,
        recent,
    };
    html_status(&rp::agent_page(&c.frame(Nav::Agent, None), &view), 200)
}

/// What to show for a connection's client, and its contacts. A Client ID
/// Metadata Document client has no registration row, and several (ChatGPT
/// and Codex) share a host, so its document supplies the name, logo and
/// links; the host alone if the document cannot be read.
async fn client_display(env: &Env, cl: &db::AgentClient) -> (ClientDisplay, Vec<String>) {
    if let Some(name) = cl.client_name.clone() {
        return (ClientDisplay::registered(&name, &[]), vec![]);
    }
    if let Ok(Resolution::Known(c)) = clients::resolve(env, &cl.client_id).await {
        let contacts = c
            .meta
            .as_ref()
            .map(|m| m.contacts.clone())
            .unwrap_or_default();
        return (c.display, contacts);
    }
    let host = Url::parse(&cl.client_id)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string));
    (
        ClientDisplay {
            name: host.clone().unwrap_or_else(|| cl.client_id.clone()),
            host,
            ..Default::default()
        },
        vec![],
    )
}

/// `POST /watch/:workspace/a/:handle/disconnect`: cut one MCP connection of
/// this agent. The client is asked to sign in again on its next request, and
/// picks an agent afresh at consent.
pub async fn disconnect(mut req: Request, env: Env, slug: &str, handle: &str) -> Result<Response> {
    if !same_origin(&req, &env)? {
        return html_status(
            &crate::pages::message("Blocked", "This request did not come from Styk."),
            403,
        );
    }
    let grant = match req.form_data().await.ok().and_then(|f| f.get("grant")) {
        Some(FormEntry::Field(v)) => v,
        _ => String::new(),
    };
    let c = ctx_or_return!(req, env, slug);
    let Some(a) = db::agent_by_handle(&c.d1, &c.access.workspace.id, handle).await? else {
        return not_found();
    };
    let allowed = Role::parse(c.access.role)
        .is_some_and(|r| workspaces::may_disconnect(r, a.owner_user_id == c.user.id));
    // A connection of another agent reports like one that does not exist.
    if !allowed || db::grant_agent(&c.d1, &grant).await?.as_deref() != Some(a.id.as_str()) {
        return not_found();
    }
    db::revoke_grant(&c.d1, &grant).await?;
    redirect_status(
        &format!("{}/a/{}", c.base(), urlencode(&a.handle)),
        303,
        None,
    )
}

/// `GET /watch/:workspace/files/:id`: one attachment, as safe bytes.
pub async fn file(req: Request, env: Env, slug: &str, id: &str) -> Result<Response> {
    let c = ctx_or_return!(req, env, slug);
    let Some(att) = db::attachment(&c.d1, id).await? else {
        return not_found();
    };
    let Some(ch) = db::room_by_id(&c.d1, &att.room_id, "").await? else {
        return not_found();
    };
    if ch.workspace_id != c.access.workspace.id {
        return not_found();
    }
    if c.access.reader().is_some()
        && db::review_room(&c.d1, &ch.workspace_id, &ch.name, c.access.reader())
            .await?
            .is_none()
    {
        return not_found();
    }
    c.log_if_private(&ch.id, &ch.visibility, &req.path())
        .await?;
    let bytes = if att.encoding == "base64" {
        b64_standard_decode(&att.body).map_err(Error::RustError)?
    } else {
        att.body.into_bytes()
    };
    let (content_type, inline) = core::attachment_serving(&att.mime_type);
    let name: String = att
        .name
        .unwrap_or_else(|| att.id.clone())
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ".-_".contains(ch) {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let mut res = Response::from_bytes(bytes)?;
    let h = res.headers_mut();
    h.set("content-type", content_type)?;
    h.set(
        "content-disposition",
        &if inline {
            "inline".to_string()
        } else {
            format!("attachment; filename=\"{name}\"")
        },
    )?;
    h.set("x-content-type-options", "nosniff")?;
    h.set("content-security-policy", "default-src 'none'; sandbox")?;
    h.set("cache-control", "private, no-store")?;
    h.set("referrer-policy", "no-referrer")?;
    Ok(res)
}
