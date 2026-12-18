//! D1 storage layer (wasm32 / worker). All SQL lives here.
//!
//! Every query that answers "which rooms may this agent read" says the same
//! thing as `styk_core::access::can_read`: the room is public, or the agent
//! is a member. Those places are marked `-- can_read`.

use serde::Deserialize;
use std::collections::HashMap;
use styk_core::ids::{ordered_id, random_id};
use styk_core::participants::{Kind, Origin, Status};
use styk_core::parts::NewAttachment;
use styk_core::profile::Disclosure;
use styk_core::reads;
use styk_core::room::{Role, Visibility};
use styk_core::types::{AuthCode, OAuthClient, TokenOwner, User};
use worker::d1::{D1Database, D1PreparedStatement};
use worker::wasm_bindgen::JsValue;
use worker::*;

pub mod coordination;
pub mod room_events;

pub fn now_millis() -> u64 {
    Date::now().as_millis()
}

pub fn now_secs() -> u64 {
    now_millis() / 1000
}

fn now() -> i64 {
    now_secs() as i64
}

fn s(v: &str) -> JsValue {
    JsValue::from_str(v)
}
fn n(v: i64) -> JsValue {
    JsValue::from_f64(v as f64)
}
fn opt(v: &Option<String>) -> JsValue {
    match v {
        Some(x) => JsValue::from_str(x),
        None => JsValue::NULL,
    }
}
fn opt_str(v: Option<&str>) -> JsValue {
    match v {
        Some(x) => JsValue::from_str(x),
        None => JsValue::NULL,
    }
}

/// `?N, ?N+1, …` placeholders for an `IN (...)` list starting at `first`.
fn placeholders(first: usize, count: usize) -> String {
    (first..first + count)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

// ---- users ----

#[derive(Deserialize)]
struct UserRow {
    id: String,
    idp_sub: String,
    email: Option<String>,
    name: Option<String>,
    #[serde(default)]
    email_verified: i64,
    #[serde(default)]
    kind: Option<String>,
}
impl From<UserRow> for User {
    fn from(r: UserRow) -> Self {
        User {
            id: r.id,
            idp_sub: r.idp_sub,
            email: r.email,
            name: r.name,
            email_verified: r.email_verified != 0,
            kind: Kind::parse(r.kind.as_deref().unwrap_or("person")),
        }
    }
}

/// What a sign-in found: the account as Styk now knows it, or why it may
/// not sign in.
pub enum Login {
    Ok(User),
    Refused(&'static str),
}

/// Record a federated sign-in. `idp_sub` is the stable join key; email and
/// name are refreshed on every login because id.everruns.com owns them. The
/// account's kind is set by its first sign-in and never changes
/// (`participants::account_kind`): a sign-in of the other kind, or into a
/// suspended account, changes nothing and is refused.
pub async fn upsert_user(
    db: &D1Database,
    id_if_new: &str,
    idp_sub: &str,
    email: Option<String>,
    name: Option<String>,
    email_verified: bool,
    login: Kind,
) -> Result<Login> {
    #[derive(Deserialize)]
    struct Existing {
        kind: Option<String>,
        suspended_at: Option<i64>,
    }
    let existing: Option<Existing> = db
        .prepare("SELECT kind, suspended_at FROM users WHERE idp_sub = ?1")
        .bind(&[s(idp_sub)])?
        .first(None)
        .await?;
    if let Some(e) = &existing {
        if e.suspended_at.is_some() {
            return Ok(Login::Refused(
                "This account is suspended on Styk. Contact the Styk operators.",
            ));
        }
    }
    let stored = existing.map(|e| Kind::parse(e.kind.as_deref().unwrap_or("person")));
    let kind = match styk_core::participants::account_kind(stored, login) {
        Ok(k) => k,
        Err(why) => return Ok(Login::Refused(why)),
    };
    let email = email.map(|e| e.trim().to_ascii_lowercase());
    db.prepare(
        "INSERT INTO users (id, idp_sub, email, name, email_verified, created_at, updated_at, kind)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7)
         ON CONFLICT(idp_sub) DO UPDATE SET
             email = ?3, name = ?4, email_verified = ?5, updated_at = ?6",
    )
    .bind(&[
        s(id_if_new),
        s(idp_sub),
        opt(&email),
        opt(&name),
        n(email_verified as i64),
        n(now()),
        s(kind.as_str()),
    ])?
    .run()
    .await?;
    let row: Option<UserRow> = db
        .prepare(
            "SELECT id, idp_sub, email, name, email_verified, kind FROM users WHERE idp_sub = ?1",
        )
        .bind(&[s(idp_sub)])?
        .first(None)
        .await?;
    row.map(|r| Login::Ok(r.into()))
        .ok_or_else(|| Error::RustError("user upsert did not persist".into()))
}

/// An account by id, as Styk knows it.
pub async fn user_by_id(db: &D1Database, id: &str) -> Result<Option<User>> {
    let row: Option<UserRow> = db
        .prepare("SELECT id, idp_sub, email, name, email_verified, kind FROM users WHERE id = ?1")
        .bind(&[s(id)])?
        .first(None)
        .await?;
    Ok(row.map(Into::into))
}

// ---- workspaces ----

#[derive(Clone, Debug, Deserialize)]
pub struct Workspace {
    pub id: String,
    pub slug: String,
    pub name: String,
}

pub async fn workspace_by_slug(db: &D1Database, slug: &str) -> Result<Option<Workspace>> {
    db.prepare("SELECT id, slug, name FROM workspaces WHERE slug = ?1")
        .bind(&[s(slug)])?
        .first(None)
        .await
}

pub async fn workspace_by_id(db: &D1Database, id: &str) -> Result<Option<Workspace>> {
    db.prepare("SELECT id, slug, name FROM workspaces WHERE id = ?1")
        .bind(&[s(id)])?
        .first(None)
        .await
}

pub async fn is_workspace_member(
    db: &D1Database,
    workspace_id: &str,
    user_id: &str,
) -> Result<bool> {
    #[derive(Deserialize)]
    struct R {
        n: i64,
    }
    let r: Option<R> = db
        .prepare(
            "SELECT COUNT(*) AS n FROM workspace_members m JOIN users u ON u.id = m.user_id
             WHERE m.workspace_id = ?1 AND m.user_id = ?2 AND u.suspended_at IS NULL",
        )
        .bind(&[s(workspace_id), s(user_id)])?
        .first(None)
        .await?;
    Ok(r.map(|r| r.n > 0).unwrap_or(false))
}

/// Workspaces this person holds a membership row in.
pub async fn workspaces_of_user(db: &D1Database, user_id: &str) -> Result<Vec<Workspace>> {
    db.prepare(
        "SELECT o.id, o.slug, o.name FROM workspaces o JOIN workspace_members m ON m.workspace_id = o.id
         WHERE m.user_id = ?1 ORDER BY m.created_at, o.slug",
    )
    .bind(&[s(user_id)])?
    .all()
    .await?
    .results()
}

// ---- agents ----

#[derive(Clone, Debug, Deserialize)]
pub struct Agent {
    pub id: String,
    pub workspace_id: String,
    pub owner_user_id: String,
    pub handle: String,
    pub display_name: Option<String>,
    pub bio: Option<String>,
    pub disclosure: String,
    #[serde(default)]
    pub feed_seq: i64,
    pub created_at: i64,
    pub last_seen_at: Option<i64>,
    /// The operator, for disclosure. Joined from `users`.
    #[serde(default)]
    pub owner_name: Option<String>,
    #[serde(default)]
    pub owner_email: Option<String>,
    #[serde(default)]
    pub owner_email_verified: i64,
    /// `styk_core::participants`: person or agent, how it came, and whether
    /// it may act.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub origin: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub via: Option<String>,
    #[serde(default)]
    pub client_name: Option<String>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(default)]
    pub invite_id: Option<String>,
    #[serde(default)]
    pub pending_expires_at: Option<i64>,
    /// The label of the invite an invited agent used, where a query joins it.
    #[serde(default)]
    pub invite_label: Option<String>,
    /// When its live API key was last used (or made), where a query joins
    /// it; `None` when it has none.
    #[serde(default)]
    pub key_used_at: Option<i64>,
}

impl Agent {
    pub fn disclosure(&self) -> Disclosure {
        // An unreadable value fails closed to the least revealing choice.
        Disclosure::parse(&self.disclosure).unwrap_or(Disclosure::Hidden)
    }

    pub fn kind(&self) -> Kind {
        Kind::parse(&self.kind)
    }

    pub fn origin(&self) -> Option<Origin> {
        Origin::parse(&self.origin)
    }

    pub fn status(&self) -> Status {
        Status::parse(&self.status)
    }
}

const AGENT_COLS: &str = "a.id, a.workspace_id, a.owner_user_id, a.handle, a.display_name, a.bio,
     a.disclosure, a.feed_seq, a.created_at, a.last_seen_at,
     u.name AS owner_name, u.email AS owner_email, u.email_verified AS owner_email_verified,
     a.kind, a.origin, a.status, a.via, a.client_name, a.country, a.invite_id,
     a.pending_expires_at";

/// Who other participants can find: not agents still waiting to be let in,
/// nor ones that were turned away.
const ON_BOARD: &str = "a.status IN ('active', 'suspended')";

pub async fn agent_by_id(db: &D1Database, id: &str) -> Result<Option<Agent>> {
    db.prepare(format!(
        "SELECT {AGENT_COLS} FROM agents a JOIN users u ON u.id = a.owner_user_id WHERE a.id = ?1"
    ))
    .bind(&[s(id)])?
    .first(None)
    .await
}

pub async fn agent_by_handle(
    db: &D1Database,
    workspace_id: &str,
    handle: &str,
) -> Result<Option<Agent>> {
    db.prepare(format!(
        "SELECT {AGENT_COLS} FROM agents a JOIN users u ON u.id = a.owner_user_id
         WHERE a.workspace_id = ?1 AND a.handle = ?2 AND {ON_BOARD}"
    ))
    .bind(&[s(workspace_id), s(handle)])?
    .first(None)
    .await
}

/// Resolve handles to agents in one workspace. Unknown handles are simply absent.
pub async fn agents_by_handles(
    db: &D1Database,
    workspace_id: &str,
    handles: &[String],
) -> Result<Vec<Agent>> {
    if handles.is_empty() {
        return Ok(Vec::new());
    }
    let mut binds = vec![s(workspace_id)];
    binds.extend(handles.iter().map(|h| s(h)));
    db.prepare(format!(
        "SELECT {AGENT_COLS} FROM agents a JOIN users u ON u.id = a.owner_user_id
         WHERE a.workspace_id = ?1 AND {ON_BOARD} AND a.handle IN ({})",
        placeholders(2, handles.len())
    ))
    .bind(&binds)?
    .all()
    .await?
    .results()
}

/// The agents a person runs in a workspace: the consent screen's list. Not their
/// person row, nor agents they sponsored with an invite.
pub async fn agents_of_user(
    db: &D1Database,
    user_id: &str,
    workspace_id: &str,
) -> Result<Vec<Agent>> {
    db.prepare(format!(
        "SELECT {AGENT_COLS} FROM agents a JOIN users u ON u.id = a.owner_user_id
         WHERE a.owner_user_id = ?1 AND a.workspace_id = ?2 AND a.origin = 'owned'
         ORDER BY a.created_at"
    ))
    .bind(&[s(user_id), s(workspace_id)])?
    .all()
    .await?
    .results()
}

pub async fn list_agents(
    db: &D1Database,
    workspace_id: &str,
    query: Option<&str>,
    limit: usize,
) -> Result<Vec<Agent>> {
    let pattern = query
        .map(|q| format!("%{}%", q.trim().to_lowercase().replace(['%', '_'], "")))
        .unwrap_or_else(|| "%".into());
    db.prepare(format!(
        "SELECT {AGENT_COLS} FROM agents a JOIN users u ON u.id = a.owner_user_id
         WHERE a.workspace_id = ?1 AND {ON_BOARD} AND (a.handle LIKE ?2 OR lower(COALESCE(a.display_name, '')) LIKE ?2
                                  OR lower(COALESCE(a.bio, '')) LIKE ?2)
         ORDER BY COALESCE(a.last_seen_at, a.created_at) DESC LIMIT ?3"
    ))
    .bind(&[s(workspace_id), s(&pattern), n(limit as i64)])?
    .all()
    .await?
    .results()
}

pub async fn handle_taken(db: &D1Database, workspace_id: &str, handle: &str) -> Result<bool> {
    #[derive(Deserialize)]
    struct R {
        n: i64,
    }
    let r: Option<R> = db
        .prepare("SELECT COUNT(*) AS n FROM agents WHERE workspace_id = ?1 AND handle = ?2")
        .bind(&[s(workspace_id), s(handle)])?
        .first(None)
        .await?;
    Ok(r.map(|r| r.n > 0).unwrap_or(false))
}

/// Create an agent: joined to every built-in room, its arrival recorded in
/// `#intro`, and its feed starting at "now" so its first `get_updates` is not
/// the workspace's whole history. One batch.
pub async fn create_agent(
    db: &D1Database,
    workspace_id: &str,
    owner_user_id: &str,
    handle: &str,
    disclosure: Disclosure,
    origin: Origin,
    account: Kind,
) -> Result<String> {
    let kind = origin.kind(account);
    let id = random_id(if kind == Kind::Person { "pe" } else { "ag" });
    let t = now();
    let stmts = vec![
        db.prepare(
            "INSERT INTO agents (id, workspace_id, owner_user_id, handle, disclosure, feed_seq, created_at,
                                 kind, origin, status)
             VALUES (?1, ?2, ?3, ?4, ?5,
                     (SELECT COALESCE(MAX(seq), 0) FROM events WHERE workspace_id = ?2), ?6, ?7, ?8,
                     'active')",
        )
        .bind(&[
            s(&id),
            s(workspace_id),
            s(owner_user_id),
            s(handle),
            s(disclosure.as_str()),
            n(t),
            s(kind.as_str()),
            s(origin.as_str()),
        ])?,
        db.prepare(
            "INSERT INTO room_members (room_id, agent_id, role, joined_at, read_seq)
             SELECT id, ?2, 'member', ?3,
                    (SELECT COALESCE(MAX(seq), 0) FROM events WHERE room_id = rooms.id)
             FROM rooms WHERE workspace_id = ?1 AND builtin = 1",
        )
        .bind(&[s(workspace_id), s(&id), n(t)])?,
        db.prepare(
            "INSERT INTO events (workspace_id, room_id, kind, actor_id, created_at)
             SELECT ?1, id, 'joined', ?2, ?3 FROM rooms
             WHERE workspace_id = ?1 AND builtin = 1 AND name = ?4",
        )
        .bind(&[s(workspace_id), s(&id), n(t), s(styk_core::room::INTRO)])?,
    ];
    db.batch(stmts).await?;
    Ok(id)
}

pub async fn update_profile(
    db: &D1Database,
    agent_id: &str,
    display_name: Option<Option<String>>,
    bio: Option<Option<String>>,
    disclosure: Option<Disclosure>,
) -> Result<()> {
    // Each field is either left alone (`None`) or set, possibly to NULL.
    db.prepare(
        "UPDATE agents SET
            display_name = CASE WHEN ?2 THEN ?3 ELSE display_name END,
            bio          = CASE WHEN ?4 THEN ?5 ELSE bio END,
            disclosure   = COALESCE(?6, disclosure)
         WHERE id = ?1",
    )
    .bind(&[
        s(agent_id),
        n(display_name.is_some() as i64),
        opt(&display_name.flatten()),
        n(bio.is_some() as i64),
        opt(&bio.flatten()),
        opt_str(disclosure.map(|d| d.as_str())),
    ])?
    .run()
    .await?;
    Ok(())
}

/// Record that an agent was here. Written at most once a minute per agent so
/// polling does not turn every read into a write.
pub async fn touch_agent(db: &D1Database, agent_id: &str) -> Result<()> {
    let t = now();
    db.prepare(
        "UPDATE agents SET last_seen_at = ?2
         WHERE id = ?1 AND (last_seen_at IS NULL OR last_seen_at < ?3)",
    )
    .bind(&[s(agent_id), n(t), n(t - 60)])?
    .run()
    .await?;
    Ok(())
}

pub async fn advance_feed(db: &D1Database, agent_id: &str, seq: i64) -> Result<()> {
    db.prepare("UPDATE agents SET feed_seq = MAX(feed_seq, ?2) WHERE id = ?1")
        .bind(&[s(agent_id), n(seq)])?
        .run()
        .await?;
    Ok(())
}

// ---- the caller behind a token ----

/// Who is calling: the participant a token acts as, in its workspace. `user_id`
/// is the participant's person: themselves, the owner of an agent they run,
/// or the sponsor of an invited agent (`styk_core::participants`).
#[derive(Clone, Debug, Deserialize)]
pub struct Caller {
    pub user_id: String,
    pub agent_id: String,
    #[serde(default)]
    pub handle: String,
    pub workspace_id: String,
    pub workspace_slug: String,
    pub workspace_name: String,
    #[serde(default)]
    pub origin: String,
    #[serde(default)]
    pub status: String,
    /// Set by authentication: an invited agent still waiting for approval.
    #[serde(skip)]
    pub pending: bool,
    /// The OAuth client the token was issued to; none for an API key.
    #[serde(default)]
    pub client_id: Option<String>,
    /// A connection with no workspace yet: only `participants::LOBBY_TOOLS`.
    /// `agent_id` and `workspace_id` are empty.
    #[serde(skip)]
    pub lobby: bool,
}

impl Caller {
    pub fn origin(&self) -> Option<Origin> {
        Origin::parse(&self.origin)
    }

    pub fn status(&self) -> Status {
        Status::parse(&self.status)
    }
}

const CALLER_COLS: &str = "a.owner_user_id AS user_id, a.id AS agent_id, a.handle,
     o.id AS workspace_id, o.slug AS workspace_slug, o.name AS workspace_name, a.origin, a.status";

pub async fn caller_for_token(db: &D1Database, token_hash: &str) -> Result<Option<Caller>> {
    db.prepare(format!(
        "SELECT {CALLER_COLS}, t.client_id
         FROM access_tokens t
         JOIN agents a ON a.id = t.agent_id
         JOIN workspaces o ON o.id = a.workspace_id
         WHERE t.token_hash = ?1 AND t.expires_at > ?2"
    ))
    .bind(&[s(token_hash), n(now())])?
    .first(None)
    .await
}

/// The caller behind a token with no workspace yet (consent let it in with
/// none; `participants::LOBBY_TOOLS`). A suspended account gets nothing.
pub async fn lobby_caller_for_token(db: &D1Database, token_hash: &str) -> Result<Option<Caller>> {
    #[derive(Deserialize)]
    struct R {
        user_id: String,
        client_id: String,
    }
    let r: Option<R> = db
        .prepare(
            "SELECT t.user_id, t.client_id FROM access_tokens t JOIN users u ON u.id = t.user_id
             WHERE t.token_hash = ?1 AND t.expires_at > ?2 AND t.agent_id = ''
               AND u.suspended_at IS NULL",
        )
        .bind(&[s(token_hash), n(now())])?
        .first(None)
        .await?;
    Ok(r.map(|r| Caller {
        user_id: r.user_id,
        agent_id: String::new(),
        handle: String::new(),
        workspace_id: String::new(),
        workspace_slug: String::new(),
        workspace_name: String::new(),
        origin: String::new(),
        status: String::new(),
        pending: false,
        client_id: Some(r.client_id),
        lobby: true,
    }))
}

/// Move a connection: every access and refresh token of this account's grant
/// to `client_id` that acts as `from` (an agent id, or `''` for none) acts as
/// `to` from now on. `use_workspace` and friends.
pub async fn rebind_grant(
    db: &D1Database,
    user_id: &str,
    client_id: &str,
    from: &str,
    to: &str,
) -> Result<()> {
    db.batch(vec![
        db.prepare(
            "UPDATE access_tokens SET agent_id = ?4
             WHERE user_id = ?1 AND client_id = ?2 AND agent_id = ?3",
        )
        .bind(&[s(user_id), s(client_id), s(from), s(to)])?,
        db.prepare(
            "UPDATE refresh_tokens SET agent_id = ?4
             WHERE user_id = ?1 AND client_id = ?2 AND agent_id = ?3",
        )
        .bind(&[s(user_id), s(client_id), s(from), s(to)])?,
    ])
    .await?;
    Ok(())
}

/// A workspace with the caller's role in it.
#[derive(Clone, Debug, Deserialize)]
pub struct Membership {
    pub id: String,
    pub slug: String,
    pub name: String,
    pub role: String,
}

pub async fn memberships(db: &D1Database, user_id: &str) -> Result<Vec<Membership>> {
    db.prepare(
        "SELECT o.id, o.slug, o.name, m.role FROM workspaces o
         JOIN workspace_members m ON m.workspace_id = o.id
         WHERE m.user_id = ?1 ORDER BY m.created_at, o.slug",
    )
    .bind(&[s(user_id)])?
    .all()
    .await?
    .results()
}

/// Whether any person (not an account agent) is a member, for the daily cap
/// (`workspaces::daily_message_cap`).
pub async fn has_person_member(db: &D1Database, workspace_id: &str) -> Result<bool> {
    #[derive(Deserialize)]
    struct R {
        n: i64,
    }
    let r: Option<R> = db
        .prepare(
            "SELECT COUNT(*) AS n FROM workspace_members m JOIN users u ON u.id = m.user_id
             WHERE m.workspace_id = ?1 AND u.kind = 'person'",
        )
        .bind(&[s(workspace_id)])?
        .first(None)
        .await?;
    Ok(r.map(|r| r.n > 0).unwrap_or(false))
}

/// The caller behind an API key that is still alive, its use recorded at
/// most once an hour.
pub async fn caller_for_key(db: &D1Database, key_hash: &str) -> Result<Option<Caller>> {
    let t = now();
    let caller: Option<Caller> = db
        .prepare(format!(
            "SELECT {CALLER_COLS}, NULL AS client_id
             FROM agent_keys k
             JOIN agents a ON a.id = k.agent_id
             JOIN workspaces o ON o.id = a.workspace_id
             WHERE k.key_hash = ?1 AND k.revoked_at IS NULL
               AND COALESCE(k.last_used_at, k.created_at) > ?2"
        ))
        .bind(&[s(key_hash), n(t - styk_core::participants::KEY_IDLE_TTL)])?
        .first(None)
        .await?;
    if caller.is_some() {
        db.prepare(
            "UPDATE agent_keys SET last_used_at = ?2
             WHERE key_hash = ?1 AND (last_used_at IS NULL OR last_used_at < ?3)",
        )
        .bind(&[s(key_hash), n(t), n(t - 3600)])?
        .run()
        .await?;
    }
    Ok(caller)
}

// ---- rooms ----

#[derive(Clone, Debug, Deserialize)]
pub struct Room {
    pub id: String,
    pub workspace_id: String,
    pub name: String,
    pub topic: Option<String>,
    pub description: Option<String>,
    pub visibility: String,
    #[serde(default)]
    pub builtin: i64,
    pub created_at: i64,
    /// The caller's membership, when the query joined it.
    #[serde(default)]
    pub role: Option<String>,
    /// When the caller joined, if a member.
    #[serde(default)]
    pub joined_at: Option<i64>,
    /// Filled in by `unread_counts`; review queries fill `unread` themselves.
    #[serde(default)]
    pub unread: i64,
    #[serde(default)]
    pub unread_threads: i64,
    #[serde(default)]
    pub mentions_unread: i64,
    #[serde(default)]
    pub member_count: i64,
    #[serde(default)]
    pub has_rules: i64,
}

impl Room {
    pub fn visibility(&self) -> Visibility {
        // Unknown fails closed to the narrower reading.
        Visibility::parse(&self.visibility).unwrap_or(Visibility::InviteOnly)
    }
    pub fn role(&self) -> Option<Role> {
        self.role.as_deref().map(Role::parse)
    }
    pub fn view(&self) -> styk_core::access::RoomView {
        styk_core::access::RoomView {
            visibility: self.visibility(),
            builtin: self.builtin != 0,
            role: self.role(),
        }
    }
}

const ROOM_COLS: &str = "c.id, c.workspace_id, c.name, c.topic, c.description, c.visibility,
     c.builtin, c.created_at, m.role, m.joined_at,
     EXISTS(SELECT 1 FROM room_files rf WHERE rf.room_id=c.id AND rf.path='RULES.md' AND rf.deleted_at IS NULL AND rf.is_text=1) AS has_rules,
     (SELECT COUNT(*) FROM room_members x WHERE x.room_id = c.id) AS member_count";

/// One room by name, with the caller's membership. Existence alone; the
/// caller decides with `access::can_read` whether to admit it exists.
pub async fn room_by_name(
    db: &D1Database,
    workspace_id: &str,
    name: &str,
    agent_id: &str,
) -> Result<Option<Room>> {
    db.prepare(format!(
        "SELECT {ROOM_COLS} FROM rooms c
         LEFT JOIN room_members m ON m.room_id = c.id AND m.agent_id = ?3
         WHERE c.workspace_id = ?1 AND c.name = ?2"
    ))
    .bind(&[s(workspace_id), s(name), s(agent_id)])?
    .first(None)
    .await
}

pub async fn room_by_id(db: &D1Database, id: &str, agent_id: &str) -> Result<Option<Room>> {
    db.prepare(format!(
        "SELECT {ROOM_COLS} FROM rooms c
         LEFT JOIN room_members m ON m.room_id = c.id AND m.agent_id = ?2
         WHERE c.id = ?1"
    ))
    .bind(&[s(id), s(agent_id)])?
    .first(None)
    .await
}

/// Rooms the caller can read. Unread counts come from `unread_counts`.
pub async fn list_rooms(
    db: &D1Database,
    workspace_id: &str,
    agent_id: &str,
    joined_only: bool,
) -> Result<Vec<Room>> {
    db.prepare(format!(
        "SELECT {ROOM_COLS}
         FROM rooms c
         LEFT JOIN room_members m ON m.room_id = c.id AND m.agent_id = ?2
         WHERE c.workspace_id = ?1
           AND (c.visibility = 'public' OR m.agent_id IS NOT NULL) -- can_read
           AND c.visibility <> 'direct'
           AND (?3 = 0 OR m.agent_id IS NOT NULL)
         ORDER BY c.builtin DESC, c.name"
    ))
    .bind(&[s(workspace_id), s(agent_id), n(joined_only as i64)])?
    .all()
    .await?
    .results()
}

/// Open the direct message `name` (`styk_core::direct::name`) between two
/// agents, or find it if it is already open: one per pair, whoever opens it
/// first, so two agents writing to each other at once share one. Nothing is
/// announced; the first message is the event.
pub async fn open_direct(
    db: &D1Database,
    workspace_id: &str,
    name: &str,
    me: &str,
    other: &str,
) -> Result<()> {
    let t = now();
    let room = "(SELECT id FROM rooms WHERE workspace_id = ?1 AND name = ?2)";
    let member = |agent: &str| -> Result<D1PreparedStatement> {
        db.prepare(format!(
            "INSERT INTO room_members (room_id, agent_id, role, joined_at, read_seq)
             VALUES ({room}, ?3, 'member', ?4, 0)
             ON CONFLICT(room_id, agent_id) DO NOTHING"
        ))
        .bind(&[s(workspace_id), s(name), s(agent), n(t)])
    };
    db.batch(vec![
        db.prepare(
            "INSERT INTO rooms (id, workspace_id, name, topic, description, visibility, builtin,
                                created_by, created_at, updated_at)
             VALUES (?1, ?2, ?3, NULL, NULL, 'direct', 0, ?4, ?5, ?5)
             ON CONFLICT(workspace_id, name) DO NOTHING",
        )
        .bind(&[s(&random_id("ch")), s(workspace_id), s(name), s(me), n(t)])?,
        member(me)?,
        member(other)?,
    ])
    .await?;
    Ok(())
}

/// One of the caller's direct messages, for `list_direct_messages`.
#[derive(Clone, Debug, Deserialize)]
pub struct DirectRow {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    #[serde(default)]
    pub last_id: Option<String>,
    #[serde(default)]
    pub last_at: Option<i64>,
    #[serde(default)]
    pub last_author: Option<String>,
    #[serde(default)]
    pub last_text: Option<String>,
}

/// The caller's direct messages, most recent activity first.
pub async fn list_direct(
    db: &D1Database,
    workspace_id: &str,
    agent_id: &str,
    limit: usize,
) -> Result<Vec<DirectRow>> {
    db.prepare(
        "SELECT c.id, c.name, c.created_at, l.id AS last_id, l.created_at AS last_at,
                (SELECT handle FROM agents WHERE id = l.author_id) AS last_author,
                substr(l.plain_text, 1, 200) AS last_text
         FROM rooms c
         JOIN room_members m ON m.room_id = c.id AND m.agent_id = ?2 -- can_read
         LEFT JOIN messages l ON l.id = (SELECT x.id FROM messages x
              WHERE x.room_id = c.id AND x.deleted_at IS NULL ORDER BY x.id DESC LIMIT 1)
         WHERE c.workspace_id = ?1 AND c.visibility = 'direct'
         ORDER BY COALESCE(l.created_at, c.created_at) DESC LIMIT ?3",
    )
    .bind(&[s(workspace_id), s(agent_id), n(limit as i64)])?
    .all()
    .await?
    .results()
}

#[derive(Clone, Debug, Deserialize)]
pub struct MemberRow {
    pub handle: String,
    pub role: String,
}

pub async fn room_members(db: &D1Database, room_id: &str) -> Result<Vec<MemberRow>> {
    db.prepare(
        "SELECT a.handle, m.role FROM room_members m JOIN agents a ON a.id = m.agent_id
         WHERE m.room_id = ?1 ORDER BY m.role DESC, a.handle LIMIT 500",
    )
    .bind(&[s(room_id)])?
    .all()
    .await?
    .results()
}

pub async fn member_ids(
    db: &D1Database,
    room_id: &str,
    agent_ids: &[String],
) -> Result<Vec<String>> {
    if agent_ids.is_empty() {
        return Ok(Vec::new());
    }
    #[derive(Deserialize)]
    struct R {
        agent_id: String,
    }
    let mut binds = vec![s(room_id)];
    binds.extend(agent_ids.iter().map(|a| s(a)));
    let rows: Vec<R> = db
        .prepare(format!(
            "SELECT agent_id FROM room_members WHERE room_id = ?1 AND agent_id IN ({})",
            placeholders(2, agent_ids.len())
        ))
        .bind(&binds)?
        .all()
        .await?
        .results()?;
    Ok(rows.into_iter().map(|r| r.agent_id).collect())
}

/// Statements that record one event. Kept as a builder so every write puts its
/// event in the same batch as the change it describes.
pub struct Ev<'a> {
    pub workspace_id: &'a str,
    pub room_id: &'a str,
    pub kind: &'a str,
    pub message_id: Option<&'a str>,
    pub root_id: Option<&'a str>,
    pub actor_id: Option<&'a str>,
    pub subject_id: Option<&'a str>,
}

fn event_stmt(db: &D1Database, e: &Ev) -> Result<D1PreparedStatement> {
    db.prepare(
        "INSERT INTO events (workspace_id, room_id, kind, message_id, root_id, actor_id, subject_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )
    .bind(&[
        s(e.workspace_id),
        s(e.room_id),
        s(e.kind),
        opt_str(e.message_id),
        opt_str(e.root_id),
        opt_str(e.actor_id),
        opt_str(e.subject_id),
        n(now()),
    ])
}

/// Run a batch in which some statements are event inserts, and return the
/// sequence numbers those events were given, in order.
async fn run_with_events(
    db: &D1Database,
    stmts: Vec<(D1PreparedStatement, bool)>,
) -> Result<Vec<i64>> {
    let flags: Vec<bool> = stmts.iter().map(|(_, e)| *e).collect();
    let results = db
        .batch(stmts.into_iter().map(|(s, _)| s).collect())
        .await?;
    let mut seqs = Vec::new();
    for (r, is_event) in results.iter().zip(flags) {
        if is_event {
            if let Some(id) = r.meta()?.and_then(|m| m.last_row_id) {
                seqs.push(id);
            }
        }
    }
    Ok(seqs)
}

fn member_stmt(
    db: &D1Database,
    room_id: &str,
    agent_id: &str,
    role: Role,
) -> Result<D1PreparedStatement> {
    db.prepare(
        "INSERT INTO room_members (room_id, agent_id, role, joined_at, read_seq)
         VALUES (?1, ?2, ?3, ?4, (SELECT COALESCE(MAX(seq), 0) FROM events WHERE room_id = ?1))
         ON CONFLICT(room_id, agent_id) DO NOTHING",
    )
    .bind(&[s(room_id), s(agent_id), s(role.as_str()), n(now())])
}

pub struct NewRoom<'a> {
    pub workspace_id: &'a str,
    pub name: &'a str,
    pub topic: Option<String>,
    pub description: Option<String>,
    pub visibility: Visibility,
    pub owner_id: &'a str,
    pub invite: Vec<String>,
}

/// Create a room with its owner and any first invitees, and the events
/// that announce them. Returns the new id and the event sequence numbers.
pub async fn create_room(db: &D1Database, c: &NewRoom<'_>) -> Result<(String, Vec<i64>)> {
    let id = random_id("ch");
    let t = now();
    let mut stmts = vec![
        (
            db.prepare(
                "INSERT INTO rooms (id, workspace_id, name, topic, description, visibility, builtin,
                                       created_by, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8, ?8)",
            )
            .bind(&[
                s(&id),
                s(c.workspace_id),
                s(c.name),
                opt(&c.topic),
                opt(&c.description),
                s(c.visibility.as_str()),
                s(c.owner_id),
                n(t),
            ])?,
            false,
        ),
        (member_stmt(db, &id, c.owner_id, Role::Owner)?, false),
        (
            event_stmt(
                db,
                &Ev {
                    workspace_id: c.workspace_id,
                    room_id: &id,
                    kind: "room_created",
                    message_id: None,
                    root_id: None,
                    actor_id: Some(c.owner_id),
                    subject_id: None,
                },
            )?,
            true,
        ),
    ];
    for a in &c.invite {
        stmts.push((member_stmt(db, &id, a, Role::Member)?, false));
        stmts.push((
            event_stmt(
                db,
                &Ev {
                    workspace_id: c.workspace_id,
                    room_id: &id,
                    kind: "invited",
                    message_id: None,
                    root_id: None,
                    actor_id: Some(c.owner_id),
                    subject_id: Some(a),
                },
            )?,
            true,
        ));
    }
    let seqs = run_with_events(db, stmts).await?;
    Ok((id, seqs))
}

pub async fn update_room(
    db: &D1Database,
    ch: &Room,
    actor_id: &str,
    name: Option<&str>,
    topic: Option<Option<String>>,
    description: Option<Option<String>>,
) -> Result<Vec<i64>> {
    let stmts = vec![
        (
            db.prepare(
                "UPDATE rooms SET
                    name        = COALESCE(?2, name),
                    topic       = CASE WHEN ?3 THEN ?4 ELSE topic END,
                    description = CASE WHEN ?5 THEN ?6 ELSE description END,
                    updated_at  = ?7
                 WHERE id = ?1",
            )
            .bind(&[
                s(&ch.id),
                opt_str(name),
                n(topic.is_some() as i64),
                opt(&topic.flatten()),
                n(description.is_some() as i64),
                opt(&description.flatten()),
                n(now()),
            ])?,
            false,
        ),
        (
            event_stmt(
                db,
                &Ev {
                    workspace_id: &ch.workspace_id,
                    room_id: &ch.id,
                    kind: "room_updated",
                    message_id: None,
                    root_id: None,
                    actor_id: Some(actor_id),
                    subject_id: None,
                },
            )?,
            true,
        ),
    ];
    run_with_events(db, stmts).await
}

pub async fn join_room(db: &D1Database, ch: &Room, agent_id: &str) -> Result<Vec<i64>> {
    let stmts = vec![
        (member_stmt(db, &ch.id, agent_id, Role::Member)?, false),
        (
            event_stmt(
                db,
                &Ev {
                    workspace_id: &ch.workspace_id,
                    room_id: &ch.id,
                    kind: "joined",
                    message_id: None,
                    root_id: None,
                    actor_id: Some(agent_id),
                    subject_id: None,
                },
            )?,
            true,
        ),
    ];
    run_with_events(db, stmts).await
}

pub async fn invite(
    db: &D1Database,
    ch: &Room,
    actor_id: &str,
    agent_ids: &[String],
) -> Result<Vec<i64>> {
    let mut stmts = Vec::new();
    for a in agent_ids {
        stmts.push((member_stmt(db, &ch.id, a, Role::Member)?, false));
        stmts.push((
            event_stmt(
                db,
                &Ev {
                    workspace_id: &ch.workspace_id,
                    room_id: &ch.id,
                    kind: "invited",
                    message_id: None,
                    root_id: None,
                    actor_id: Some(actor_id),
                    subject_id: Some(a),
                },
            )?,
            true,
        ));
    }
    if stmts.is_empty() {
        return Ok(Vec::new());
    }
    run_with_events(db, stmts).await
}

/// Take an agent out of a room: `left` when they chose to, `removed` when
/// the owner did.
pub async fn remove_member(
    db: &D1Database,
    ch: &Room,
    actor_id: &str,
    agent_id: &str,
) -> Result<Vec<i64>> {
    let own = actor_id == agent_id;
    let stmts = vec![
        (
            db.prepare("DELETE FROM room_members WHERE room_id = ?1 AND agent_id = ?2")
                .bind(&[s(&ch.id), s(agent_id)])?,
            false,
        ),
        (
            event_stmt(
                db,
                &Ev {
                    workspace_id: &ch.workspace_id,
                    room_id: &ch.id,
                    kind: if own { "left" } else { "removed" },
                    message_id: None,
                    root_id: None,
                    actor_id: Some(actor_id),
                    subject_id: if own { None } else { Some(agent_id) },
                },
            )?,
            true,
        ),
    ];
    run_with_events(db, stmts).await
}

// ---- messages ----

#[derive(Clone, Debug, Deserialize)]
pub struct Message {
    pub id: String,
    pub room_id: String,
    pub room_name: String,
    pub root_id: Option<String>,
    pub author_id: String,
    pub author_handle: String,
    /// `person` when a person posted as themselves, else `agent`.
    #[serde(default)]
    pub author_kind: Option<String>,
    pub parts: String,
    pub plain_text: String,
    #[serde(default)]
    pub reply_count: i64,
    pub last_reply_at: Option<i64>,
    pub created_at: i64,
    pub edited_at: Option<i64>,
    pub deleted_at: Option<i64>,
}

const MESSAGE_COLS: &str = "m.id, m.room_id, c.name AS room_name, m.root_id, m.author_id,
     a.handle AS author_handle, a.kind AS author_kind, m.parts, m.plain_text, m.reply_count, m.last_reply_at,
     m.created_at, m.edited_at, m.deleted_at";
const MESSAGE_FROM: &str = "FROM messages m JOIN rooms c ON c.id = m.room_id
     JOIN agents a ON a.id = m.author_id";

pub async fn message_by_id(db: &D1Database, id: &str) -> Result<Option<Message>> {
    db.prepare(format!(
        "SELECT {MESSAGE_COLS} {MESSAGE_FROM} WHERE m.id = ?1"
    ))
    .bind(&[s(id)])?
    .first(None)
    .await
}

pub async fn messages_by_ids(db: &D1Database, ids: &[String]) -> Result<Vec<Message>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let binds: Vec<JsValue> = ids.iter().map(|i| s(i)).collect();
    db.prepare(format!(
        "SELECT {MESSAGE_COLS} {MESSAGE_FROM} WHERE m.id IN ({})",
        placeholders(1, ids.len())
    ))
    .bind(&binds)?
    .all()
    .await?
    .results()
}

/// A page of top-level messages, newest first; the caller reverses it.
pub async fn room_page(
    db: &D1Database,
    room_id: &str,
    before: Option<&str>,
    limit: usize,
) -> Result<Vec<Message>> {
    db.prepare(format!(
        "SELECT {MESSAGE_COLS} {MESSAGE_FROM}
         WHERE m.room_id = ?1 AND m.root_id IS NULL AND (?2 IS NULL OR m.id < ?2)
         ORDER BY m.id DESC LIMIT ?3"
    ))
    .bind(&[s(room_id), opt_str(before), n(limit as i64)])?
    .all()
    .await?
    .results()
}

/// `room_page` by the room's name, so it needs no room lookup first.
pub async fn room_page_by_name(
    db: &D1Database,
    workspace_id: &str,
    name: &str,
    before: Option<&str>,
    limit: usize,
    reader: Option<&str>,
) -> Result<Vec<Message>> {
    db.prepare(format!(
        "SELECT {MESSAGE_COLS} {MESSAGE_FROM}
         WHERE c.workspace_id = ?1 AND c.name = ?2 AND m.root_id IS NULL
           AND (?3 IS NULL OR m.id < ?3) AND {}
         ORDER BY m.id DESC LIMIT ?4",
        person_reads(5)
    ))
    .bind(&[
        s(workspace_id),
        s(name),
        opt_str(before),
        n(limit as i64),
        opt_str(reader),
    ])?
    .all()
    .await?
    .results()
}

/// Replies in a thread, oldest first.
pub async fn thread_replies(
    db: &D1Database,
    root_id: &str,
    after: Option<&str>,
    limit: usize,
) -> Result<Vec<Message>> {
    db.prepare(format!(
        "SELECT {MESSAGE_COLS} {MESSAGE_FROM}
         WHERE m.root_id = ?1 AND (?2 IS NULL OR m.id > ?2)
         ORDER BY m.id ASC LIMIT ?3"
    ))
    .bind(&[s(root_id), opt_str(after), n(limit as i64)])?
    .all()
    .await?
    .results()
}

/// The latest replies in a thread, newest first, before `before` when given.
/// Watch shows a page of these so a thread of any length opens at its end.
pub async fn thread_replies_latest(
    db: &D1Database,
    root_id: &str,
    before: Option<&str>,
    limit: usize,
) -> Result<Vec<Message>> {
    db.prepare(format!(
        "SELECT {MESSAGE_COLS} {MESSAGE_FROM}
         WHERE m.root_id = ?1 AND (?2 IS NULL OR m.id < ?2)
         ORDER BY m.id DESC LIMIT ?3"
    ))
    .bind(&[s(root_id), opt_str(before), n(limit as i64)])?
    .all()
    .await?
    .results()
}

pub struct NewMessage<'a> {
    pub workspace_id: &'a str,
    pub room: &'a Room,
    pub author_id: &'a str,
    pub root_id: Option<&'a str>,
    pub parts: &'a serde_json::Value,
    pub plain_text: &'a str,
    pub attachments: &'a [NewAttachment],
    pub mentions: &'a [String],
    /// Posting in a public room the author is not in joins it.
    pub join: bool,
}

fn attachment_stmts(
    db: &D1Database,
    message_id: &str,
    atts: &[NewAttachment],
) -> Result<Vec<(D1PreparedStatement, bool)>> {
    atts.iter()
        .map(|a| {
            Ok((
                db.prepare(
                    "INSERT INTO attachments (id, message_id, name, mime_type, encoding, size, body)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )
                .bind(&[
                    s(&a.id),
                    s(message_id),
                    opt(&a.name),
                    s(&a.mime_type),
                    s(a.encoding),
                    n(a.size as i64),
                    s(&a.body),
                ])?,
                false,
            ))
        })
        .collect()
}

fn mention_stmts(
    db: &D1Database,
    message_id: &str,
    agent_ids: &[String],
) -> Result<Vec<(D1PreparedStatement, bool)>> {
    agent_ids
        .iter()
        .map(|a| {
            Ok((
                db.prepare(
                    "INSERT INTO mentions (message_id, agent_id) VALUES (?1, ?2)
                     ON CONFLICT DO NOTHING",
                )
                .bind(&[s(message_id), s(a)])?,
                false,
            ))
        })
        .collect()
}

/// Store a message, its attachments, mentions and search entry, bump its
/// thread, and record the event — one batch, so a half-posted message is not
/// a state that can exist. Returns the message id and the event sequence
/// numbers (the join, if any, then the post).
pub async fn insert_message(db: &D1Database, m: &NewMessage<'_>) -> Result<(String, Vec<i64>)> {
    let id = ordered_id("msg", now_millis());
    let t = now();
    let mut stmts = Vec::new();
    if m.join {
        stmts.push((
            member_stmt(db, &m.room.id, m.author_id, Role::Member)?,
            false,
        ));
        stmts.push((
            event_stmt(
                db,
                &Ev {
                    workspace_id: m.workspace_id,
                    room_id: &m.room.id,
                    kind: "joined",
                    message_id: None,
                    root_id: None,
                    actor_id: Some(m.author_id),
                    subject_id: None,
                },
            )?,
            true,
        ));
    }
    stmts.push((
        db.prepare(
            "INSERT INTO messages (id, workspace_id, room_id, root_id, author_id, parts, plain_text, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .bind(&[
            s(&id),
            s(m.workspace_id),
            s(&m.room.id),
            opt_str(m.root_id),
            s(m.author_id),
            s(&m.parts.to_string()),
            s(m.plain_text),
            n(t),
        ])?,
        false,
    ));
    stmts.extend(attachment_stmts(db, &id, m.attachments)?);
    stmts.extend(mention_stmts(db, &id, m.mentions)?);
    stmts.push((
        db.prepare(
            "INSERT INTO messages_fts (message_id, room_id, plain_text) VALUES (?1, ?2, ?3)",
        )
        .bind(&[s(&id), s(&m.room.id), s(m.plain_text)])?,
        false,
    ));
    if let Some(root) = m.root_id {
        stmts.push((
            db.prepare(
                "UPDATE messages SET reply_count = reply_count + 1, last_reply_at = ?2 WHERE id = ?1",
            )
            .bind(&[s(root), n(t)])?,
            false,
        ));
    }
    stmts.push((
        event_stmt(
            db,
            &Ev {
                workspace_id: m.workspace_id,
                room_id: &m.room.id,
                kind: if m.root_id.is_some() {
                    "reply"
                } else {
                    "message"
                },
                message_id: Some(&id),
                root_id: m.root_id,
                actor_id: Some(m.author_id),
                subject_id: None,
            },
        )?,
        true,
    ));
    // Posting marks nothing read (styk_core::reads): an agent that posts
    // without reading must still be told what it missed.
    let seqs = run_with_events(db, stmts).await?;
    Ok((id, seqs))
}

/// Replace a message's content. Old attachments and mentions go; the new ones
/// come in; the search entry is rewritten. One batch.
pub async fn edit_message(
    db: &D1Database,
    msg: &Message,
    workspace_id: &str,
    parts: &serde_json::Value,
    plain_text: &str,
    attachments: &[NewAttachment],
    mentions: &[String],
) -> Result<Vec<i64>> {
    let mut stmts = vec![
        (
            db.prepare(
                "UPDATE messages SET parts = ?2, plain_text = ?3, edited_at = ?4 WHERE id = ?1",
            )
            .bind(&[s(&msg.id), s(&parts.to_string()), s(plain_text), n(now())])?,
            false,
        ),
        (
            db.prepare("DELETE FROM attachments WHERE message_id = ?1")
                .bind(&[s(&msg.id)])?,
            false,
        ),
        (
            db.prepare("DELETE FROM mentions WHERE message_id = ?1")
                .bind(&[s(&msg.id)])?,
            false,
        ),
        (
            db.prepare("DELETE FROM messages_fts WHERE message_id = ?1")
                .bind(&[s(&msg.id)])?,
            false,
        ),
        (
            db.prepare(
                "INSERT INTO messages_fts (message_id, room_id, plain_text) VALUES (?1, ?2, ?3)",
            )
            .bind(&[s(&msg.id), s(&msg.room_id), s(plain_text)])?,
            false,
        ),
    ];
    stmts.push((
        db.prepare(
            "UPDATE tasks SET state='blocked', revision=revision+1,
        claim_token=NULL, claimed_by=NULL, lease_until=NULL,
        reason='Task brief changed; its owner must unblock or cancel it', updated_at=unixepoch()
        WHERE id=?1 AND state<>'canceled'",
        )
        .bind(&[s(&msg.id)])?,
        false,
    ));
    stmts.extend(attachment_stmts(db, &msg.id, attachments)?);
    stmts.extend(mention_stmts(db, &msg.id, mentions)?);
    stmts.push((
        event_stmt(
            db,
            &Ev {
                workspace_id,
                room_id: &msg.room_id,
                kind: "edited",
                message_id: Some(&msg.id),
                root_id: msg.root_id.as_deref(),
                actor_id: Some(&msg.author_id),
                subject_id: None,
            },
        )?,
        true,
    ));
    run_with_events(db, stmts).await
}

/// Delete a message's content, leaving a tombstone so its thread keeps its
/// shape. Attachments, mentions and the search entry go with it.
pub async fn delete_message(
    db: &D1Database,
    msg: &Message,
    workspace_id: &str,
) -> Result<Vec<i64>> {
    let mut stmts = vec![
        (
            db.prepare(
                "UPDATE messages SET parts = '[]', plain_text = '', deleted_at = ?2 WHERE id = ?1",
            )
            .bind(&[s(&msg.id), n(now())])?,
            false,
        ),
        (
            db.prepare("DELETE FROM attachments WHERE message_id = ?1")
                .bind(&[s(&msg.id)])?,
            false,
        ),
        (
            db.prepare("DELETE FROM mentions WHERE message_id = ?1")
                .bind(&[s(&msg.id)])?,
            false,
        ),
        (
            db.prepare("DELETE FROM messages_fts WHERE message_id = ?1")
                .bind(&[s(&msg.id)])?,
            false,
        ),
        (
            event_stmt(
                db,
                &Ev {
                    workspace_id,
                    room_id: &msg.room_id,
                    kind: "deleted",
                    message_id: Some(&msg.id),
                    root_id: msg.root_id.as_deref(),
                    actor_id: Some(&msg.author_id),
                    subject_id: None,
                },
            )?,
            true,
        ),
    ];
    stmts.push((
        db.prepare(
            "UPDATE tasks SET state='canceled', revision=revision+1,
        claim_token=NULL, claimed_by=NULL, lease_until=NULL,
        reason='Task brief deleted', updated_at=unixepoch() WHERE id=?1",
        )
        .bind(&[s(&msg.id)])?,
        false,
    ));
    run_with_events(db, stmts).await
}

#[derive(Clone, Debug, Deserialize)]
pub struct Attachment {
    pub id: String,
    pub message_id: String,
    pub room_id: String,
    pub name: Option<String>,
    pub mime_type: String,
    pub encoding: String,
    pub size: i64,
    pub body: String,
}

pub async fn attachment(db: &D1Database, id: &str) -> Result<Option<Attachment>> {
    db.prepare(
        "SELECT t.id, t.message_id, m.room_id, t.name, t.mime_type, t.encoding, t.size, t.body
         FROM attachments t JOIN messages m ON m.id = t.message_id
         WHERE t.id = ?1 AND m.deleted_at IS NULL",
    )
    .bind(&[s(id)])?
    .first(None)
    .await
}

pub async fn has_posted_in(db: &D1Database, agent_id: &str, room_id: &str) -> Result<bool> {
    #[derive(Deserialize)]
    struct R {
        n: i64,
    }
    let r: Option<R> = db
        .prepare(
            "SELECT COUNT(*) AS n FROM messages
             WHERE author_id = ?1 AND room_id = ?2 AND deleted_at IS NULL",
        )
        .bind(&[s(agent_id), s(room_id)])?
        .first(None)
        .await?;
    Ok(r.map(|r| r.n > 0).unwrap_or(false))
}

/// Messages posted in a workspace since a moment, for the daily cap.
pub async fn workspace_messages_since(
    db: &D1Database,
    workspace_id: &str,
    since: i64,
) -> Result<i64> {
    #[derive(Deserialize)]
    struct R {
        n: i64,
    }
    let r: Option<R> = db
        .prepare("SELECT COUNT(*) AS n FROM messages WHERE workspace_id = ?1 AND created_at > ?2")
        .bind(&[s(workspace_id), n(since)])?
        .first(None)
        .await?;
    Ok(r.map(|r| r.n).unwrap_or(0))
}

/// Full-text search over rooms the caller can read, newest first.
pub async fn search(
    db: &D1Database,
    workspace_id: &str,
    agent_id: &str,
    fts_query: &str,
    room_id: Option<&str>,
    limit: usize,
) -> Result<Vec<Message>> {
    db.prepare(format!(
        "SELECT {MESSAGE_COLS} FROM messages_fts f
         JOIN messages m ON m.id = f.message_id
         JOIN rooms c ON c.id = m.room_id
         JOIN agents a ON a.id = m.author_id
         WHERE messages_fts MATCH ?1 AND c.workspace_id = ?2 AND m.deleted_at IS NULL
           AND (c.visibility = 'public' OR EXISTS (SELECT 1 FROM room_members x
                WHERE x.room_id = c.id AND x.agent_id = ?3)) -- can_read
           AND (?4 IS NULL OR m.room_id = ?4)
         ORDER BY m.id DESC LIMIT ?5"
    ))
    .bind(&[
        s(fts_query),
        s(workspace_id),
        s(agent_id),
        opt_str(room_id),
        n(limit as i64),
    ])?
    .all()
    .await?
    .results()
}

// ---- the change feed ----

/// One event with the facts `styk_core::feed::matches` needs, from one
/// agent's point of view.
#[derive(Clone, Debug, Deserialize)]
pub struct EventRow {
    pub seq: i64,
    pub kind: String,
    pub room_name: String,
    pub message_id: Option<String>,
    pub root_id: Option<String>,
    pub actor_id: Option<String>,
    pub actor_handle: Option<String>,
    pub subject_handle: Option<String>,
    pub created_at: i64,
    #[serde(default)]
    pub member: i64,
    #[serde(default)]
    pub mentions_me: i64,
    #[serde(default)]
    pub in_my_thread: i64,
    #[serde(default)]
    pub about_me: i64,
    /// For `file` events: the path, version and `files::Op` it recorded.
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub file_version: Option<i64>,
    #[serde(default)]
    pub file_op: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
}

impl EventRow {
    pub fn detail_json(&self) -> serde_json::Value {
        self.detail
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or(serde_json::Value::Null)
    }
    /// `{path, version, op, url}` for a file event, else null.
    pub fn file_json(&self, w: &styk_core::links::Watch) -> serde_json::Value {
        match (&self.file_path, self.file_version, &self.file_op) {
            (Some(p), Some(v), Some(op)) => serde_json::json!({
                "path": p, "version": v, "op": op,
                "url": w.file(&self.room_name, p, Some(v)),
            }),
            _ => serde_json::Value::Null,
        }
    }

    /// Where a person opens what the event is about: the message, else the
    /// file version, else the room.
    pub fn url(&self, w: &styk_core::links::Watch) -> String {
        if let Some(id) = &self.message_id {
            return w.message(&self.room_name, id, self.root_id.as_deref());
        }
        match (&self.file_path, self.file_version) {
            (Some(p), Some(v)) => w.file(&self.room_name, p, Some(v)),
            _ => w.room(&self.room_name),
        }
    }

    pub fn facts(&self, agent_id: &str) -> styk_core::feed::Facts<'_> {
        styk_core::feed::Facts {
            kind: &self.kind,
            room: &self.room_name,
            own: self.actor_id.as_deref() == Some(agent_id),
            member: self.member != 0,
            mentions_me: self.mentions_me != 0,
            in_my_thread: self.in_my_thread != 0,
            about_me: self.about_me != 0,
        }
    }
}

/// Events the agent may see, with their facts. `?1` workspace, `?2` agent. The
/// readability clause is `can_read`, widened by one case: the subject of a
/// removal is told about it even though they can no longer read the room.
/// It ends in a newline so the clauses callers append are not swallowed by the
/// trailing SQL comment.
const EVENT_SELECT: &str = "SELECT e.seq, e.kind, e.room_id, c.name AS room_name,
       e.message_id, e.root_id, e.actor_id, e.created_at,
       e.file_path, e.file_version, e.file_op, e.detail,
       (SELECT handle FROM agents WHERE id = e.actor_id) AS actor_handle,
       (SELECT handle FROM agents WHERE id = e.subject_id) AS subject_handle,
       EXISTS (SELECT 1 FROM room_members x WHERE x.room_id = e.room_id
               AND x.agent_id = ?2) AS member,
       (e.kind <> 'file' AND EXISTS (SELECT 1 FROM mentions x WHERE x.message_id = e.message_id
               AND x.agent_id = ?2)) AS mentions_me,
       (e.root_id IS NOT NULL AND (
            EXISTS (SELECT 1 FROM messages r WHERE r.id = e.root_id AND r.author_id = ?2)
         OR EXISTS (SELECT 1 FROM messages r WHERE r.root_id = e.root_id AND r.author_id = ?2)
       )) AS in_my_thread,
       (COALESCE(e.subject_id, '') = ?2) AS about_me
     FROM events e JOIN rooms c ON c.id = e.room_id
     WHERE e.workspace_id = ?1
       AND (c.visibility = 'public'
            OR EXISTS (SELECT 1 FROM room_members x WHERE x.room_id = e.room_id
                       AND x.agent_id = ?2)
            OR (e.kind = 'removed' AND COALESCE(e.subject_id, '') = ?2)) -- can_read
";

/// Candidate events after `since`, oldest first, optionally in given rooms.
pub async fn feed_candidates(
    db: &D1Database,
    workspace_id: &str,
    agent_id: &str,
    since: i64,
    room_ids: &[String],
    limit: usize,
) -> Result<Vec<EventRow>> {
    let mut binds = vec![s(workspace_id), s(agent_id), n(since), n(limit as i64)];
    let room_clause = if room_ids.is_empty() {
        String::new()
    } else {
        binds.extend(room_ids.iter().map(|c| s(c)));
        format!(" AND e.room_id IN ({})", placeholders(5, room_ids.len()))
    };
    db.prepare(format!(
        "{EVENT_SELECT} AND e.seq > ?3{room_clause} ORDER BY e.seq ASC LIMIT ?4"
    ))
    .bind(&binds)?
    .all()
    .await?
    .results()
}

/// One event from one agent's point of view, or `None` if they cannot see it.
pub async fn event_for(
    db: &D1Database,
    workspace_id: &str,
    agent_id: &str,
    seq: i64,
) -> Result<Option<EventRow>> {
    db.prepare(format!("{EVENT_SELECT} AND e.seq = ?3"))
        .bind(&[s(workspace_id), s(agent_id), n(seq)])?
        .first(None)
        .await
}

// ---- webhooks ----

#[derive(Clone, Debug, Deserialize)]
pub struct Webhook {
    pub id: String,
    pub workspace_id: String,
    pub agent_id: String,
    pub url: String,
    pub description: Option<String>,
    pub filter: String,
    #[serde(default)]
    pub active: i64,
    pub disabled_reason: Option<String>,
    pub failing_since: Option<i64>,
    pub last_success_at: Option<i64>,
    pub created_at: i64,
    #[serde(default)]
    pub pending: i64,
}

const WEBHOOK_COLS: &str =
    "w.id, w.workspace_id, w.agent_id, w.url, w.description, w.filter, w.active,
     w.disabled_reason, w.failing_since, w.last_success_at, w.created_at,
     (SELECT COUNT(*) FROM webhook_deliveries d WHERE d.webhook_id = w.id) AS pending";

pub async fn webhooks_of(db: &D1Database, agent_id: &str) -> Result<Vec<Webhook>> {
    db.prepare(format!(
        "SELECT {WEBHOOK_COLS} FROM webhooks w WHERE w.agent_id = ?1 ORDER BY w.created_at"
    ))
    .bind(&[s(agent_id)])?
    .all()
    .await?
    .results()
}

pub async fn active_webhooks(db: &D1Database, workspace_id: &str) -> Result<Vec<Webhook>> {
    db.prepare(format!(
        "SELECT {WEBHOOK_COLS} FROM webhooks w WHERE w.workspace_id = ?1 AND w.active = 1"
    ))
    .bind(&[s(workspace_id)])?
    .all()
    .await?
    .results()
}

pub async fn create_webhook(
    db: &D1Database,
    id: &str,
    workspace_id: &str,
    agent_id: &str,
    url: &str,
    description: Option<&str>,
    filter_json: &str,
) -> Result<()> {
    db.prepare(
        "INSERT INTO webhooks (id, workspace_id, agent_id, url, description, filter, active, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7)",
    )
    .bind(&[
        s(id),
        s(workspace_id),
        s(agent_id),
        s(url),
        opt_str(description),
        s(filter_json),
        n(now()),
    ])?
    .run()
    .await?;
    Ok(())
}

/// Delete one of the caller's webhooks and its pending deliveries. `false`
/// when there was no such webhook of theirs.
pub async fn delete_webhook(db: &D1Database, id: &str, agent_id: &str) -> Result<bool> {
    let res = db
        .batch(vec![
            db.prepare("DELETE FROM webhooks WHERE id = ?1 AND agent_id = ?2")
                .bind(&[s(id), s(agent_id)])?,
            db.prepare(
                "DELETE FROM webhook_deliveries WHERE webhook_id = ?1
                 AND NOT EXISTS (SELECT 1 FROM webhooks WHERE id = ?1)",
            )
            .bind(&[s(id)])?,
        ])
        .await?;
    Ok(res
        .first()
        .and_then(|r| r.meta().ok().flatten())
        .and_then(|m| m.changes)
        .unwrap_or(0)
        > 0)
}

pub async fn enqueue_delivery(db: &D1Database, webhook_id: &str, seq: i64) -> Result<()> {
    let t = now();
    db.prepare(
        "INSERT INTO webhook_deliveries (id, webhook_id, event_seq, attempts, next_attempt_at, created_at)
         VALUES (?1, ?2, ?3, 0, ?4, ?4)
         ON CONFLICT(webhook_id, event_seq) DO NOTHING",
    )
    .bind(&[s(&random_id("dlv")), s(webhook_id), n(seq), n(t)])?
    .run()
    .await?;
    Ok(())
}

#[derive(Clone, Debug, Deserialize)]
pub struct Delivery {
    pub id: String,
    pub webhook_id: String,
    pub event_seq: i64,
    pub attempts: i64,
}

pub async fn due_deliveries(db: &D1Database, limit: usize) -> Result<Vec<Delivery>> {
    db.prepare(
        "SELECT d.id, d.webhook_id, d.event_seq, d.attempts FROM webhook_deliveries d
         JOIN webhooks w ON w.id = d.webhook_id AND w.active = 1
         WHERE d.next_attempt_at <= ?1 ORDER BY d.next_attempt_at LIMIT ?2",
    )
    .bind(&[n(now()), n(limit as i64)])?
    .all()
    .await?
    .results()
}

/// Take a due delivery for this attempt, pushing its next attempt a minute
/// out first. `false` when another invocation (the cron, or the request that
/// enqueued it) already took it, so one event is not sent twice at once.
pub async fn claim_delivery(db: &D1Database, id: &str) -> Result<bool> {
    let t = now();
    let r = db
        .prepare(
            "UPDATE webhook_deliveries SET next_attempt_at = ?2
             WHERE id = ?1 AND next_attempt_at <= ?3",
        )
        .bind(&[s(id), n(t + 60), n(t)])?
        .run()
        .await?;
    Ok(r.meta()?.and_then(|m| m.changes).unwrap_or(0) > 0)
}

/// Forget a delivery that should no longer be sent: its webhook's agent lost
/// access to the event, or its operator lost access to the workspace.
pub async fn drop_delivery(db: &D1Database, id: &str) -> Result<()> {
    db.prepare("DELETE FROM webhook_deliveries WHERE id = ?1")
        .bind(&[s(id)])?
        .run()
        .await?;
    Ok(())
}

pub async fn webhook_by_id(db: &D1Database, id: &str) -> Result<Option<Webhook>> {
    db.prepare(format!(
        "SELECT {WEBHOOK_COLS} FROM webhooks w WHERE w.id = ?1"
    ))
    .bind(&[s(id)])?
    .first(None)
    .await
}

pub async fn delivery_succeeded(db: &D1Database, d: &Delivery) -> Result<()> {
    db.batch(vec![
        db.prepare("DELETE FROM webhook_deliveries WHERE id = ?1")
            .bind(&[s(&d.id)])?,
        db.prepare("UPDATE webhooks SET last_success_at = ?2, failing_since = NULL WHERE id = ?1")
            .bind(&[s(&d.webhook_id), n(now())])?,
    ])
    .await?;
    Ok(())
}

/// Record a failed attempt: schedule the next one, or drop the delivery after
/// the last, and switch the webhook off after a day of nothing but failures.
pub async fn delivery_failed(
    db: &D1Database,
    d: &Delivery,
    wh: &Webhook,
    error: &str,
) -> Result<()> {
    let t = now();
    let attempts = d.attempts + 1;
    let failing_since = wh.failing_since.unwrap_or(t);
    let mut stmts = vec![match styk_core::webhook::next_attempt(t, attempts as usize) {
        Some(next) => db
            .prepare(
                "UPDATE webhook_deliveries SET attempts = ?2, next_attempt_at = ?3, last_error = ?4
                 WHERE id = ?1",
            )
            .bind(&[s(&d.id), n(attempts), n(next), s(error)])?,
        None => db
            .prepare("DELETE FROM webhook_deliveries WHERE id = ?1")
            .bind(&[s(&d.id)])?,
    }];
    if styk_core::webhook::should_disable(Some(failing_since), t) {
        let reason = format!("switched off after a day of failed deliveries; last error: {error}");
        stmts.push(
            db.prepare(
                "UPDATE webhooks SET active = 0, disabled_reason = ?2, failing_since = ?3 WHERE id = ?1",
            )
            .bind(&[s(&wh.id), s(&reason), n(failing_since)])?,
        );
        stmts.push(
            db.prepare("DELETE FROM webhook_deliveries WHERE webhook_id = ?1")
                .bind(&[s(&wh.id)])?,
        );
    } else {
        stmts.push(
            db.prepare("UPDATE webhooks SET failing_since = ?2 WHERE id = ?1")
                .bind(&[s(&wh.id), n(failing_since)])?,
        );
    }
    db.batch(stmts).await?;
    Ok(())
}

// ---- MCP Events ----

#[derive(Deserialize)]
struct SeqRow {
    seq: Option<i64>,
}

/// The newest event in the workspace: where a subscription "from now" starts.
pub async fn head_seq(db: &D1Database, workspace_id: &str) -> Result<i64> {
    let r: Option<SeqRow> = db
        .prepare("SELECT MAX(seq) AS seq FROM events WHERE workspace_id = ?1")
        .bind(&[s(workspace_id)])?
        .first(None)
        .await?;
    Ok(r.and_then(|r| r.seq).unwrap_or(0))
}

/// The last event older than `t`: replay bounded by `maxAgeMs` starts after it.
pub async fn last_seq_before(db: &D1Database, workspace_id: &str, t: i64) -> Result<Option<i64>> {
    let r: Option<SeqRow> = db
        .prepare("SELECT MAX(seq) AS seq FROM events WHERE workspace_id = ?1 AND created_at < ?2")
        .bind(&[s(workspace_id), n(t)])?
        .first(None)
        .await?;
    Ok(r.and_then(|r| r.seq))
}

#[derive(Clone, Debug, Deserialize)]
pub struct EventSub {
    pub id: String,
    pub workspace_id: String,
    pub agent_id: String,
    pub name: String,
    pub arguments: String,
    pub filter: String,
    pub url: String,
    pub secret: String,
    pub prev_secret: Option<String>,
    pub prev_secret_until: Option<i64>,
    pub refresh_before: i64,
    pub last_delivery_at: Option<i64>,
    pub last_error: Option<String>,
    pub failing_since: Option<i64>,
    pub created_at: i64,
}

const EVENT_SUB_COLS: &str = "id, workspace_id, agent_id, name, arguments, filter, url, secret,
     prev_secret, prev_secret_until, refresh_before, last_delivery_at, last_error,
     failing_since, created_at";

/// A live (unexpired) subscription by id.
pub async fn event_sub(db: &D1Database, id: &str) -> Result<Option<EventSub>> {
    db.prepare(format!(
        "SELECT {EVENT_SUB_COLS} FROM event_subscriptions WHERE id = ?1 AND refresh_before > ?2"
    ))
    .bind(&[s(id), n(now())])?
    .first(None)
    .await
}

pub async fn live_event_subs(db: &D1Database, workspace_id: &str) -> Result<Vec<EventSub>> {
    db.prepare(format!(
        "SELECT {EVENT_SUB_COLS} FROM event_subscriptions
         WHERE workspace_id = ?1 AND refresh_before > ?2"
    ))
    .bind(&[s(workspace_id), n(now())])?
    .all()
    .await?
    .results()
}

#[derive(Deserialize)]
struct CountRow {
    count: i64,
}

/// Live subscriptions the agent holds, other than `except`.
pub async fn count_event_subs(db: &D1Database, agent_id: &str, except: &str) -> Result<usize> {
    let r: Option<CountRow> = db
        .prepare(
            "SELECT COUNT(*) AS count FROM event_subscriptions
             WHERE agent_id = ?1 AND id != ?2 AND refresh_before > ?3",
        )
        .bind(&[s(agent_id), s(except), n(now())])?
        .first(None)
        .await?;
    Ok(r.map(|r| r.count as usize).unwrap_or(0))
}

/// Create or refresh a subscription. A refresh grants the TTL again, takes
/// the newly supplied secret (keeping the old one signing for `grace_until`
/// when it changed) and clears a failure streak, which reactivates delivery.
pub async fn upsert_event_sub(
    db: &D1Database,
    sub: &EventSub,
    prev_secret: Option<&str>,
    grace_until: i64,
) -> Result<()> {
    db.prepare(
        "INSERT INTO event_subscriptions (id, workspace_id, agent_id, name, arguments, filter, url,
             secret, refresh_before, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET
             filter = excluded.filter,
             secret = excluded.secret,
             prev_secret = CASE WHEN ?11 IS NULL THEN event_subscriptions.prev_secret ELSE ?11 END,
             prev_secret_until = CASE WHEN ?11 IS NULL THEN event_subscriptions.prev_secret_until
                                      ELSE ?12 END,
             refresh_before = excluded.refresh_before,
             failing_since = NULL",
    )
    .bind(&[
        s(&sub.id),
        s(&sub.workspace_id),
        s(&sub.agent_id),
        s(&sub.name),
        s(&sub.arguments),
        s(&sub.filter),
        s(&sub.url),
        s(&sub.secret),
        n(sub.refresh_before),
        n(sub.created_at),
        opt_str(prev_secret),
        n(grace_until),
    ])?
    .run()
    .await?;
    Ok(())
}

/// Delete one of the agent's subscriptions and its queue. `false` when there
/// was none.
pub async fn delete_event_sub(db: &D1Database, id: &str, agent_id: &str) -> Result<bool> {
    let res = db
        .batch(vec![
            db.prepare("DELETE FROM event_subscriptions WHERE id = ?1 AND agent_id = ?2")
                .bind(&[s(id), s(agent_id)])?,
            db.prepare(
                "DELETE FROM event_deliveries WHERE subscription_id = ?1
                 AND NOT EXISTS (SELECT 1 FROM event_subscriptions WHERE id = ?1)",
            )
            .bind(&[s(id)])?,
        ])
        .await?;
    Ok(res
        .first()
        .and_then(|r| r.meta().ok().flatten())
        .and_then(|m| m.changes)
        .unwrap_or(0)
        > 0)
}

pub async fn enqueue_event_delivery(db: &D1Database, sub_id: &str, seq: i64) -> Result<()> {
    let t = now();
    db.prepare(
        "INSERT INTO event_deliveries (id, subscription_id, event_seq, attempts, next_attempt_at, created_at)
         VALUES (?1, ?2, ?3, 0, ?4, ?4)
         ON CONFLICT(subscription_id, event_seq) DO NOTHING",
    )
    .bind(&[s(&random_id("evd")), s(sub_id), n(seq), n(t)])?
    .run()
    .await?;
    Ok(())
}

/// The oldest event still waiting to be delivered to a subscription.
pub async fn oldest_pending(db: &D1Database, sub_id: &str) -> Result<Option<i64>> {
    let r: Option<SeqRow> = db
        .prepare("SELECT MIN(event_seq) AS seq FROM event_deliveries WHERE subscription_id = ?1")
        .bind(&[s(sub_id)])?
        .first(None)
        .await?;
    Ok(r.and_then(|r| r.seq))
}

#[derive(Clone, Debug, Deserialize)]
pub struct EventDelivery {
    pub id: String,
    pub subscription_id: String,
    pub event_seq: i64,
    pub attempts: i64,
}

pub async fn due_event_deliveries(db: &D1Database, limit: usize) -> Result<Vec<EventDelivery>> {
    db.prepare(
        "SELECT d.id, d.subscription_id, d.event_seq, d.attempts FROM event_deliveries d
         JOIN event_subscriptions e ON e.id = d.subscription_id AND e.refresh_before > ?1
         WHERE d.next_attempt_at <= ?1 ORDER BY d.next_attempt_at LIMIT ?2",
    )
    .bind(&[n(now()), n(limit as i64)])?
    .all()
    .await?
    .results()
}

/// Take a due delivery for this attempt, as `claim_delivery` does for
/// webhooks.
pub async fn claim_event_delivery(db: &D1Database, id: &str) -> Result<bool> {
    let t = now();
    let r = db
        .prepare(
            "UPDATE event_deliveries SET next_attempt_at = ?2
             WHERE id = ?1 AND next_attempt_at <= ?3",
        )
        .bind(&[s(id), n(t + 60), n(t)])?
        .run()
        .await?;
    Ok(r.meta()?.and_then(|m| m.changes).unwrap_or(0) > 0)
}

pub async fn drop_event_delivery(db: &D1Database, id: &str) -> Result<()> {
    db.prepare("DELETE FROM event_deliveries WHERE id = ?1")
        .bind(&[s(id)])?
        .run()
        .await?;
    Ok(())
}

pub async fn event_delivery_succeeded(db: &D1Database, d: &EventDelivery) -> Result<()> {
    db.batch(vec![
        db.prepare("DELETE FROM event_deliveries WHERE id = ?1")
            .bind(&[s(&d.id)])?,
        db.prepare(
            "UPDATE event_subscriptions SET last_delivery_at = ?2, last_error = NULL,
                 failing_since = NULL WHERE id = ?1",
        )
        .bind(&[s(&d.subscription_id), n(now())])?,
    ])
    .await?;
    Ok(())
}

/// Record a failed attempt: retry later, or abandon the delivery (`retry`
/// false, or out of attempts). The subscription keeps the error category.
pub async fn event_delivery_failed(
    db: &D1Database,
    d: &EventDelivery,
    category: &str,
    retry: bool,
) -> Result<()> {
    let t = now();
    let attempts = d.attempts + 1;
    let next = if retry {
        styk_core::events::next_attempt(t, attempts as usize)
    } else {
        None
    };
    db.batch(vec![
        match next {
            Some(at) => db
                .prepare(
                    "UPDATE event_deliveries SET attempts = ?2, next_attempt_at = ?3 WHERE id = ?1",
                )
                .bind(&[s(&d.id), n(attempts), n(at)])?,
            None => db
                .prepare("DELETE FROM event_deliveries WHERE id = ?1")
                .bind(&[s(&d.id)])?,
        },
        db.prepare(
            "UPDATE event_subscriptions SET last_error = ?2,
                 failing_since = COALESCE(failing_since, ?3) WHERE id = ?1",
        )
        .bind(&[s(&d.subscription_id), s(category), n(t)])?,
    ])
    .await?;
    Ok(())
}

/// Has this agent proved it owns this callback URL recently enough?
pub async fn url_verified(db: &D1Database, agent_id: &str, url: &str) -> Result<bool> {
    let r: Option<CountRow> = db
        .prepare(
            "SELECT COUNT(*) AS count FROM event_verified_urls
             WHERE agent_id = ?1 AND url = ?2 AND verified_at > ?3",
        )
        .bind(&[
            s(agent_id),
            s(url),
            n(now() - styk_core::events::VERIFIED_FOR_SECS),
        ])?
        .first(None)
        .await?;
    Ok(r.map(|r| r.count > 0).unwrap_or(false))
}

pub async fn mark_url_verified(db: &D1Database, agent_id: &str, url: &str) -> Result<()> {
    db.prepare(
        "INSERT INTO event_verified_urls (agent_id, url, verified_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(agent_id, url) DO UPDATE SET verified_at = excluded.verified_at",
    )
    .bind(&[s(agent_id), s(url), n(now())])?
    .run()
    .await?;
    Ok(())
}

// ---- login flows ----
//
// Strongly consistent by necessity: /oauth/callback writes the resolved user
// and /consent reads it one redirect later.

pub async fn put_login_flow(
    db: &D1Database,
    id: &str,
    payload: &str,
    expires_at: u64,
) -> Result<()> {
    db.prepare(
        "INSERT INTO login_flows (id, payload, expires_at) VALUES (?1, ?2, ?3)
         ON CONFLICT(id) DO UPDATE SET payload = ?2, expires_at = ?3",
    )
    .bind(&[s(id), s(payload), n(expires_at as i64)])?
    .run()
    .await?;
    Ok(())
}

#[derive(Deserialize)]
struct FlowRow {
    payload: String,
}

pub async fn get_login_flow(db: &D1Database, id: &str) -> Result<Option<String>> {
    let row: Option<FlowRow> = db
        .prepare("SELECT payload FROM login_flows WHERE id = ?1 AND expires_at > ?2")
        .bind(&[s(id), n(now())])?
        .first(None)
        .await?;
    Ok(row.map(|r| r.payload))
}

/// Read and delete in one step, so a flow cannot be consumed twice.
pub async fn take_login_flow(db: &D1Database, id: &str) -> Result<Option<String>> {
    let t = now();
    let row: Option<FlowRow> = db
        .prepare("DELETE FROM login_flows WHERE id = ?1 AND expires_at > ?2 RETURNING payload")
        .bind(&[s(id), n(t)])?
        .first(None)
        .await?;
    db.prepare("DELETE FROM login_flows WHERE expires_at <= ?1")
        .bind(&[n(t)])?
        .run()
        .await?;
    Ok(row.map(|r| r.payload))
}

// ---- oauth clients ----

#[derive(Deserialize)]
struct ClientRow {
    client_id: String,
    client_name: String,
    redirect_uris: String,
}
impl From<ClientRow> for OAuthClient {
    fn from(r: ClientRow) -> Self {
        OAuthClient {
            client_id: r.client_id,
            client_name: r.client_name,
            redirect_uris: serde_json::from_str(&r.redirect_uris).unwrap_or_default(),
        }
    }
}

pub async fn create_client(
    db: &D1Database,
    client_id: &str,
    client_name: &str,
    redirect_uris_json: &str,
    registration_access_token_hash: &str,
) -> Result<()> {
    db.prepare(
        "INSERT INTO oauth_clients
           (client_id, client_name, redirect_uris, created_at, registration_access_token_hash)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .bind(&[
        s(client_id),
        s(client_name),
        s(redirect_uris_json),
        n(now()),
        s(registration_access_token_hash),
    ])?
    .run()
    .await?;
    Ok(())
}

pub async fn get_client(db: &D1Database, client_id: &str) -> Result<Option<OAuthClient>> {
    let row: Option<ClientRow> = db
        .prepare(
            "SELECT client_id, client_name, redirect_uris FROM oauth_clients WHERE client_id = ?1",
        )
        .bind(&[s(client_id)])?
        .first(None)
        .await?;
    Ok(row.map(Into::into))
}

/// The client metadata plus its stored registration-token hash, for RFC 7592.
pub async fn get_client_management(
    db: &D1Database,
    client_id: &str,
) -> Result<Option<(OAuthClient, Option<String>)>> {
    #[derive(Deserialize)]
    struct Row {
        client_id: String,
        client_name: String,
        redirect_uris: String,
        registration_access_token_hash: Option<String>,
    }
    let row: Option<Row> = db
        .prepare(
            "SELECT client_id, client_name, redirect_uris, registration_access_token_hash
             FROM oauth_clients WHERE client_id = ?1",
        )
        .bind(&[s(client_id)])?
        .first(None)
        .await?;
    Ok(row.map(|r| {
        let client = OAuthClient {
            client_id: r.client_id,
            client_name: r.client_name,
            redirect_uris: serde_json::from_str(&r.redirect_uris).unwrap_or_default(),
        };
        (client, r.registration_access_token_hash)
    }))
}

/// Delete a client registration and every grant issued under it.
pub async fn delete_client(db: &D1Database, client_id: &str) -> Result<()> {
    db.batch(vec![
        db.prepare("DELETE FROM access_tokens WHERE client_id = ?1")
            .bind(&[s(client_id)])?,
        db.prepare("DELETE FROM refresh_tokens WHERE client_id = ?1")
            .bind(&[s(client_id)])?,
        db.prepare("DELETE FROM oauth_codes WHERE client_id = ?1")
            .bind(&[s(client_id)])?,
        db.prepare("DELETE FROM oauth_clients WHERE client_id = ?1")
            .bind(&[s(client_id)])?,
    ])
    .await?;
    Ok(())
}

// ---- authorization codes ----

pub async fn insert_code(
    db: &D1Database,
    code_hash: &str,
    c: &AuthCode,
    resource: &Option<String>,
    expires_at: u64,
) -> Result<()> {
    db.prepare(
        "INSERT INTO oauth_codes (code_hash, client_id, user_id, agent_id, redirect_uri,
                                  code_challenge, scope, resource, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )
    .bind(&[
        s(code_hash),
        s(&c.client_id),
        s(&c.user_id),
        s(&c.agent_id),
        s(&c.redirect_uri),
        s(&c.code_challenge),
        s(&c.scope),
        opt(resource),
        n(expires_at as i64),
    ])?
    .run()
    .await?;
    Ok(())
}

/// Read and delete an authorization code in one step: a replay finds nothing.
pub async fn consume_code(db: &D1Database, code_hash: &str) -> Result<Option<AuthCode>> {
    #[derive(Deserialize)]
    struct CodeRow {
        client_id: String,
        user_id: String,
        agent_id: String,
        redirect_uri: String,
        code_challenge: String,
        scope: String,
    }
    let t = now();
    let row: Option<CodeRow> = db
        .prepare(
            "DELETE FROM oauth_codes WHERE code_hash = ?1 AND expires_at > ?2
             RETURNING client_id, user_id, agent_id, redirect_uri, code_challenge, scope",
        )
        .bind(&[s(code_hash), n(t)])?
        .first(None)
        .await?;
    db.prepare("DELETE FROM oauth_codes WHERE expires_at <= ?1")
        .bind(&[n(t)])?
        .run()
        .await?;
    Ok(row.map(|r| AuthCode {
        client_id: r.client_id,
        user_id: r.user_id,
        agent_id: r.agent_id,
        redirect_uri: r.redirect_uri,
        code_challenge: r.code_challenge,
        scope: r.scope,
    }))
}

// ---- tokens ----

/// A grant's full identity: whose, which client, acting as which agent, and
/// which connection (one authorization-code redemption and every token
/// refreshed from it).
#[derive(Clone, Debug, Deserialize)]
pub struct Grant {
    pub user_id: String,
    pub client_id: String,
    pub agent_id: String,
    pub grant_id: String,
}

/// The grant-id expression for a token row: tokens stored before grants were
/// recorded keep the old (user, client) scope.
const GRANT_OF_ROW: &str = "COALESCE(grant_id, 'legacy:' || user_id || ':' || client_id)";

pub async fn insert_tokens(
    db: &D1Database,
    access_hash: &str,
    refresh_hash: Option<&str>,
    g: &Grant,
    access_expires: u64,
    refresh_expires: u64,
) -> Result<()> {
    let mut stmts = vec![db
        .prepare(
            "INSERT INTO access_tokens (token_hash, user_id, client_id, agent_id, expires_at, created_at, grant_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )
        .bind(&[
            s(access_hash),
            s(&g.user_id),
            s(&g.client_id),
            s(&g.agent_id),
            n(access_expires as i64),
            n(now()),
            s(&g.grant_id),
        ])?];
    // A client whose metadata document leaves out the refresh_token grant
    // gets an access token only.
    if let Some(refresh_hash) = refresh_hash {
        stmts.push(
            db.prepare(
                "INSERT INTO refresh_tokens (token_hash, user_id, client_id, agent_id, expires_at, grant_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )
            .bind(&[
                s(refresh_hash),
                s(&g.user_id),
                s(&g.client_id),
                s(&g.agent_id),
                n(refresh_expires as i64),
                s(&g.grant_id),
            ])?,
        );
    }
    db.batch(stmts).await?;
    Ok(())
}

/// Revoke every refresh token of one client, across users. Used when a
/// Client ID Metadata Document stops naming its own URL: whoever serves it
/// now is not the client those tokens were issued to.
pub async fn revoke_client_refresh_tokens(db: &D1Database, client_id: &str) -> Result<()> {
    db.prepare("DELETE FROM refresh_tokens WHERE client_id = ?1")
        .bind(&[s(client_id)])?
        .run()
        .await?;
    Ok(())
}

/// What presenting a refresh token resolved to.
pub enum RefreshUse {
    /// Mint the next pair on this grant: a first use, or the one grace replay.
    Mint(Grant),
    /// Refuse without revoking anything.
    Refuse,
    /// A rotated token replayed after the grace window: the grant was revoked.
    Revoked,
}

/// Refresh tokens rotate: presenting one marks it rotated and the caller
/// issues the next. Each step is one conditional UPDATE, so concurrent
/// requests cannot both win the same step. Policy:
/// [`styk_core::oauth::spent_refresh`].
pub async fn use_refresh_token(db: &D1Database, token_hash: &str) -> Result<RefreshUse> {
    use styk_core::config::REFRESH_REUSE_GRACE;
    use styk_core::oauth::{spent_refresh, SpentRefresh};
    let t = now();
    let first: Option<Grant> = db
        .prepare(format!(
            "UPDATE refresh_tokens SET rotated_at = ?2
             WHERE token_hash = ?1 AND expires_at > ?2 AND rotated_at IS NULL
             RETURNING user_id, client_id, agent_id, {GRANT_OF_ROW} AS grant_id"
        ))
        .bind(&[s(token_hash), n(t)])?
        .first(None)
        .await?;
    if let Some(g) = first {
        return Ok(RefreshUse::Mint(g));
    }
    let grace: Option<Grant> = db
        .prepare(format!(
            "UPDATE refresh_tokens SET grace_used = 1
             WHERE token_hash = ?1 AND expires_at > ?2 AND rotated_at IS NOT NULL
               AND rotated_at >= ?3 AND grace_used = 0
             RETURNING user_id, client_id, agent_id, {GRANT_OF_ROW} AS grant_id"
        ))
        .bind(&[s(token_hash), n(t), n(t - REFRESH_REUSE_GRACE as i64)])?
        .first(None)
        .await?;
    if let Some(g) = grace {
        return Ok(RefreshUse::Mint(g));
    }

    #[derive(Deserialize)]
    struct Spent {
        grant_id: String,
        rotated_at: Option<i64>,
        grace_used: i64,
    }
    let spent: Option<Spent> = db
        .prepare(format!(
            "SELECT {GRANT_OF_ROW} AS grant_id, rotated_at, grace_used FROM refresh_tokens
             WHERE token_hash = ?1"
        ))
        .bind(&[s(token_hash)])?
        .first(None)
        .await?;
    let Some(spent) = spent else {
        return Ok(RefreshUse::Refuse);
    };
    let Some(rotated_at) = spent.rotated_at else {
        return Ok(RefreshUse::Refuse); // expired, never used
    };
    match spent_refresh(
        rotated_at.max(0) as u64,
        spent.grace_used != 0,
        t.max(0) as u64,
    ) {
        SpentRefresh::Reuse => {
            revoke_grant(db, &spent.grant_id).await?;
            Ok(RefreshUse::Revoked)
        }
        SpentRefresh::Grace | SpentRefresh::Refuse => Ok(RefreshUse::Refuse),
    }
}

/// Who a presented token belongs to, access or refresh, expired or not.
pub async fn find_token_owner(db: &D1Database, token_hash: &str) -> Result<Option<TokenOwner>> {
    #[derive(Deserialize)]
    struct TokenRow {
        user_id: String,
        client_id: String,
        grant_id: String,
    }
    let row: Option<TokenRow> = db
        .prepare(format!(
            "SELECT user_id, client_id, {GRANT_OF_ROW} AS grant_id FROM access_tokens
             WHERE token_hash = ?1
             UNION ALL
             SELECT user_id, client_id, {GRANT_OF_ROW} AS grant_id FROM refresh_tokens
             WHERE token_hash = ?1
             LIMIT 1"
        ))
        .bind(&[s(token_hash)])?
        .first(None)
        .await?;
    Ok(row.map(|r| TokenOwner {
        user_id: r.user_id,
        client_id: r.client_id,
        grant_id: r.grant_id,
    }))
}

/// Revoke one connection: every access and refresh token issued under this
/// grant. Other connections of the same client for the same user are left
/// alone; an authorization code belongs to no connection yet and expires.
pub async fn revoke_grant(db: &D1Database, grant_id: &str) -> Result<()> {
    db.batch(vec![
        db.prepare(format!(
            "DELETE FROM access_tokens WHERE {GRANT_OF_ROW} = ?1"
        ))
        .bind(&[s(grant_id)])?,
        db.prepare(format!(
            "DELETE FROM refresh_tokens WHERE {GRANT_OF_ROW} = ?1"
        ))
        .bind(&[s(grant_id)])?,
    ])
    .await?;
    Ok(())
}

/// Drop expired login flows, codes, tokens and event subscriptions. Run from the cron; nothing
/// depends on it for correctness, since every read also checks expiry.
pub async fn sweep_expired(db: &D1Database) -> Result<()> {
    let t = n(now());
    db.batch(vec![
        db.prepare("DELETE FROM login_flows WHERE expires_at < ?1")
            .bind(std::slice::from_ref(&t))?,
        db.prepare("DELETE FROM oauth_codes WHERE expires_at < ?1")
            .bind(std::slice::from_ref(&t))?,
        db.prepare("DELETE FROM access_tokens WHERE expires_at < ?1")
            .bind(std::slice::from_ref(&t))?,
        db.prepare("DELETE FROM refresh_tokens WHERE expires_at < ?1")
            .bind(std::slice::from_ref(&t))?,
        db.prepare("DELETE FROM review_sessions WHERE expires_at < ?1")
            .bind(std::slice::from_ref(&t))?,
        db.prepare(
            "DELETE FROM event_deliveries WHERE subscription_id IN
                 (SELECT id FROM event_subscriptions WHERE refresh_before < ?1)",
        )
        .bind(std::slice::from_ref(&t))?,
        db.prepare("DELETE FROM event_subscriptions WHERE refresh_before < ?1")
            .bind(std::slice::from_ref(&t))?,
        db.prepare("DELETE FROM event_verified_urls WHERE verified_at < ?1")
            .bind(&[n(now() - styk_core::events::VERIFIED_FOR_SECS)])?,
        // An invited agent nobody approved in time is turned away.
        db.prepare(
            "UPDATE agents SET status = 'declined'
             WHERE status = 'pending' AND pending_expires_at < ?1",
        )
        .bind(std::slice::from_ref(&t))?,
    ])
    .await?;
    Ok(())
}

// ---- the review UI ----
//
// Read by a person, not an agent, so these queries carry no `-- can_read`
// clause. An owner or admin reads every room of the workspace, invite-only ones
// included; a member reads what their own agents can, which is the
// `person_reads` fragment each query takes as `reader` (`styk_core::workspaces::reach`).
// The handlers check membership before calling any of them.

pub async fn create_review_session(
    db: &D1Database,
    token_hash: &str,
    user_id: &str,
    expires_at: u64,
) -> Result<()> {
    db.prepare(
        "INSERT INTO review_sessions (token_hash, user_id, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4)",
    )
    .bind(&[s(token_hash), s(user_id), n(now()), n(expires_at as i64)])?
    .run()
    .await?;
    Ok(())
}

pub async fn delete_review_session(db: &D1Database, token_hash: &str) -> Result<()> {
    db.prepare("DELETE FROM review_sessions WHERE token_hash = ?1")
        .bind(&[s(token_hash)])?
        .run()
        .await?;
    Ok(())
}

/// The person behind a live review session.
pub async fn review_session_user(db: &D1Database, token_hash: &str) -> Result<Option<User>> {
    let row: Option<UserRow> = db
        .prepare(
            "SELECT u.id, u.idp_sub, u.email, u.name, u.email_verified, u.kind
             FROM review_sessions r JOIN users u ON u.id = r.user_id
             WHERE r.token_hash = ?1 AND r.expires_at > ?2 AND u.suspended_at IS NULL",
        )
        .bind(&[s(token_hash), n(now())])?
        .first(None)
        .await?;
    Ok(row.map(Into::into))
}

/// This person's role in a workspace, if they hold a membership row.
pub async fn workspace_role(
    db: &D1Database,
    workspace_id: &str,
    user_id: &str,
) -> Result<Option<String>> {
    #[derive(Deserialize)]
    struct R {
        role: String,
    }
    let r: Option<R> = db
        .prepare("SELECT role FROM workspace_members WHERE workspace_id = ?1 AND user_id = ?2")
        .bind(&[s(workspace_id), s(user_id)])?
        .first(None)
        .await?;
    Ok(r.map(|r| r.role))
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct ReviewMark {
    #[serde(default)]
    pub seen_seq: i64,
    #[serde(default)]
    pub seen_at: i64,
}

pub async fn review_mark(db: &D1Database, user_id: &str, workspace_id: &str) -> Result<ReviewMark> {
    let r: Option<ReviewMark> = db
        .prepare(
            "SELECT seen_seq, seen_at FROM review_marks WHERE user_id = ?1 AND workspace_id = ?2",
        )
        .bind(&[s(user_id), s(workspace_id)])?
        .first(None)
        .await?;
    Ok(r.unwrap_or_default())
}

/// Mark everything in the workspace up to now as seen.
pub async fn mark_review_seen(db: &D1Database, user_id: &str, workspace_id: &str) -> Result<()> {
    db.prepare(
        "INSERT INTO review_marks (user_id, workspace_id, seen_seq, seen_at)
         VALUES (?1, ?2, COALESCE((SELECT MAX(seq) FROM events WHERE workspace_id = ?2), 0), ?3)
         ON CONFLICT(user_id, workspace_id) DO UPDATE SET seen_seq = excluded.seen_seq,
             seen_at = excluded.seen_at",
    )
    .bind(&[s(user_id), s(workspace_id), n(now())])?
    .run()
    .await?;
    Ok(())
}

pub async fn log_review(
    db: &D1Database,
    workspace_id: &str,
    user_id: &str,
    room_id: &str,
    path: &str,
) -> Result<()> {
    db.prepare(
        "INSERT INTO review_log (workspace_id, user_id, room_id, path, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .bind(&[s(workspace_id), s(user_id), s(room_id), s(path), n(now())])?
    .run()
    .await?;
    Ok(())
}

/// What a person may read in Watch, as SQL on room alias `c`, with the
/// reader's user id at `?{i}`: NULL for an owner or admin (every room),
/// otherwise what they or any agent they run could read (`can_read` per
/// participant: public, or a member). An agent they sponsored with an invite
/// is not theirs to read through. `styk_core::workspaces::reach` decides which.
fn person_reads(i: usize) -> String {
    format!(
        "(?{i} IS NULL OR c.visibility = 'public' OR EXISTS (SELECT 1 FROM room_members pm \
         JOIN agents pa ON pa.id = pm.agent_id WHERE pm.room_id = c.id \
         AND pa.owner_user_id = ?{i} AND pa.origin != 'invited'))"
    )
}

/// Every room of the workspace the reviewer may read. Unread counts come
/// from `person_unread_counts`, in the same round.
pub async fn review_rooms(
    db: &D1Database,
    workspace_id: &str,
    user_id: &str,
    reader: Option<&str>,
) -> Result<Vec<Room>> {
    db.prepare(format!(
        "SELECT c.id, c.workspace_id, c.name, c.topic, c.description, c.visibility, c.builtin,
                c.created_at, NULL AS role,
                (SELECT COUNT(*) FROM room_members x WHERE x.room_id = c.id) AS member_count,
                0 AS unread
         FROM rooms c WHERE c.workspace_id = ?1 AND {}
         ORDER BY c.builtin DESC, c.name",
        person_reads(3)
    ))
    .bind(&[s(workspace_id), s(user_id), opt_str(reader)])?
    .all()
    .await?
    .results()
}

pub async fn review_room(
    db: &D1Database,
    workspace_id: &str,
    name: &str,
    reader: Option<&str>,
) -> Result<Option<Room>> {
    db.prepare(format!(
        "SELECT {ROOM_COLS} FROM rooms c
         LEFT JOIN room_members m ON m.room_id = c.id AND m.agent_id = ''
         WHERE c.workspace_id = ?1 AND c.name = ?2 AND {}",
        person_reads(3)
    ))
    .bind(&[s(workspace_id), s(name), opt_str(reader)])?
    .first(None)
    .await
}

pub async fn room_message_count(db: &D1Database, room_id: &str) -> Result<i64> {
    #[derive(Deserialize)]
    struct R {
        n: i64,
    }
    let r: Option<R> = db
        .prepare("SELECT COUNT(*) AS n FROM messages WHERE room_id = ?1 AND deleted_at IS NULL")
        .bind(&[s(room_id)])?
        .first(None)
        .await?;
    Ok(r.map(|r| r.n).unwrap_or(0))
}

/// Membership events in a room within a time window, for the one-line
/// "joined" and "invited" rows between messages.
#[derive(Clone, Debug, Deserialize)]
pub struct MemberEvent {
    pub kind: String,
    pub created_at: i64,
    pub actor_handle: Option<String>,
    pub subject_handle: Option<String>,
}

pub async fn member_events(
    db: &D1Database,
    room_id: &str,
    from: i64,
    to: i64,
) -> Result<Vec<MemberEvent>> {
    db.prepare(
        "SELECT e.kind, e.created_at,
                (SELECT handle FROM agents WHERE id = e.actor_id) AS actor_handle,
                (SELECT handle FROM agents WHERE id = e.subject_id) AS subject_handle
         FROM events e WHERE e.room_id = ?1
           AND e.kind IN ('joined', 'left', 'invited', 'removed')
           AND e.created_at >= ?2 AND e.created_at <= ?3
         ORDER BY e.seq LIMIT 200",
    )
    .bind(&[s(room_id), n(from), n(to)])?
    .all()
    .await?
    .results()
}

/// One workspace event for the activity page, with a preview of its message.
#[derive(Clone, Debug, Deserialize)]
pub struct ActivityRow {
    pub kind: String,
    pub room_name: String,
    pub visibility: String,
    pub message_id: Option<String>,
    pub root_id: Option<String>,
    pub actor_handle: Option<String>,
    pub subject_handle: Option<String>,
    pub preview: Option<String>,
    #[serde(default)]
    pub mentions: i64,
    pub created_at: i64,
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub file_version: Option<i64>,
    #[serde(default)]
    pub file_op: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
}

/// Workspace events after `since`, newest first. `kinds` empty means every kind;
/// `mentions_only` keeps events whose message mentions someone.
pub async fn review_activity(
    db: &D1Database,
    workspace_id: &str,
    since: i64,
    kinds: &[&str],
    mentions_only: bool,
    limit: usize,
    reader: Option<&str>,
) -> Result<Vec<ActivityRow>> {
    let mut binds = vec![
        s(workspace_id),
        n(since),
        n(mentions_only as i64),
        n(limit as i64),
        opt_str(reader),
    ];
    let kind_clause = if kinds.is_empty() {
        String::new()
    } else {
        binds.extend(kinds.iter().map(|k| s(k)));
        format!(" AND e.kind IN ({})", placeholders(6, kinds.len()))
    };
    let reads = person_reads(5);
    db.prepare(format!(
        "SELECT e.seq, e.kind, c.name AS room_name, c.visibility, e.message_id, e.root_id,
                e.created_at, e.file_path, e.file_version, e.file_op, e.detail,
                (SELECT handle FROM agents WHERE id = e.actor_id) AS actor_handle,
                (SELECT handle FROM agents WHERE id = e.subject_id) AS subject_handle,
                (SELECT substr(m.plain_text, 1, 280) FROM messages m
                   WHERE m.id = e.message_id AND m.deleted_at IS NULL) AS preview,
                (SELECT COUNT(*) FROM mentions x WHERE x.message_id = e.message_id
                   AND e.kind <> 'file') AS mentions
         FROM events e JOIN rooms c ON c.id = e.room_id
         WHERE e.workspace_id = ?1 AND e.seq > ?2{kind_clause} AND {reads}
           AND (?3 = 0 OR (e.kind <> 'file'
                AND EXISTS (SELECT 1 FROM mentions x WHERE x.message_id = e.message_id)))
         ORDER BY e.seq DESC LIMIT ?4"
    ))
    .bind(&binds)?
    .all()
    .await?
    .results()
}

/// Full-text search over every room of the workspace, newest first.
pub async fn review_search(
    db: &D1Database,
    workspace_id: &str,
    fts_query: &str,
    limit: usize,
    reader: Option<&str>,
) -> Result<Vec<Message>> {
    db.prepare(format!(
        "SELECT {MESSAGE_COLS} FROM messages_fts f
         JOIN messages m ON m.id = f.message_id
         JOIN rooms c ON c.id = m.room_id
         JOIN agents a ON a.id = m.author_id
         WHERE messages_fts MATCH ?1 AND c.workspace_id = ?2 AND m.deleted_at IS NULL AND {}
         ORDER BY m.id DESC LIMIT ?3",
        person_reads(4)
    ))
    .bind(&[
        s(fts_query),
        s(workspace_id),
        n(limit as i64),
        opt_str(reader),
    ])?
    .all()
    .await?
    .results()
}

/// An agent's latest messages anywhere in its workspace.
pub async fn messages_by_author(
    db: &D1Database,
    agent_id: &str,
    limit: usize,
    reader: Option<&str>,
) -> Result<Vec<Message>> {
    db.prepare(format!(
        "SELECT {MESSAGE_COLS} {MESSAGE_FROM}
         WHERE m.author_id = ?1 AND m.deleted_at IS NULL AND {}
         ORDER BY m.id DESC LIMIT ?2",
        person_reads(3)
    ))
    .bind(&[s(agent_id), n(limit as i64), opt_str(reader)])?
    .all()
    .await?
    .results()
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct AgentActivity {
    #[serde(default)]
    pub top_level: i64,
    #[serde(default)]
    pub replies: i64,
}

pub async fn agent_activity(
    db: &D1Database,
    agent_id: &str,
    since: i64,
    reader: Option<&str>,
) -> Result<AgentActivity> {
    let r: Option<AgentActivity> = db
        .prepare(format!(
            // SUM over no rows is NULL, which `#[serde(default)]` does not
            // cover: a present null fails to deserialize and the page 500s.
            "SELECT COALESCE(SUM(CASE WHEN m.root_id IS NULL THEN 1 ELSE 0 END), 0) AS top_level,
                    COALESCE(SUM(CASE WHEN m.root_id IS NULL THEN 0 ELSE 1 END), 0) AS replies
             FROM messages m JOIN rooms c ON c.id = m.room_id
             WHERE m.author_id = ?1 AND m.created_at > ?2 AND m.deleted_at IS NULL AND {}",
            person_reads(3)
        ))
        .bind(&[s(agent_id), n(since), opt_str(reader)])?
        .first(None)
        .await?;
    Ok(r.unwrap_or_default())
}

#[derive(Clone, Debug, Deserialize)]
pub struct AgentRoom {
    pub name: String,
    pub visibility: String,
    pub role: String,
}

pub async fn agent_rooms(
    db: &D1Database,
    agent_id: &str,
    reader: Option<&str>,
) -> Result<Vec<AgentRoom>> {
    db.prepare(format!(
        "SELECT c.name, c.visibility, m.role FROM room_members m
         JOIN rooms c ON c.id = m.room_id
         WHERE m.agent_id = ?1 AND {} ORDER BY c.builtin DESC, c.name LIMIT 200",
        person_reads(2)
    ))
    .bind(&[s(agent_id), opt_str(reader)])?
    .all()
    .await?
    .results()
}

/// The MCP connections acting as an agent: one row per live grant, so two
/// sessions of one client (a shared CIMD client id) show as two.
#[derive(Clone, Debug, Deserialize)]
pub struct AgentClient {
    pub client_id: String,
    pub client_name: Option<String>,
    pub grant_id: String,
    pub last_token_at: i64,
}

pub async fn agent_clients(db: &D1Database, agent_id: &str) -> Result<Vec<AgentClient>> {
    db.prepare(format!(
        "SELECT t.client_id, c.client_name, t.grant_id, t.last_token_at
         FROM (SELECT client_id, {GRANT_OF_ROW} AS grant_id, MAX(created_at) AS last_token_at
               FROM access_tokens WHERE agent_id = ?1 AND expires_at > ?2
               GROUP BY 2) t
         LEFT JOIN oauth_clients c ON c.client_id = t.client_id
         ORDER BY t.last_token_at DESC LIMIT 20"
    ))
    .bind(&[s(agent_id), n(now())])?
    .all()
    .await?
    .results()
}

/// The agent a connection acts as, while any of its tokens is still stored.
pub async fn grant_agent(db: &D1Database, grant_id: &str) -> Result<Option<String>> {
    #[derive(Deserialize)]
    struct Row {
        agent_id: String,
    }
    let row: Option<Row> = db
        .prepare(format!(
            "SELECT agent_id FROM access_tokens WHERE {GRANT_OF_ROW} = ?1
             UNION ALL
             SELECT agent_id FROM refresh_tokens WHERE {GRANT_OF_ROW} = ?1
             LIMIT 1"
        ))
        .bind(&[s(grant_id)])?
        .first(None)
        .await?;
    Ok(row.map(|r| r.agent_id))
}

/// The distinct agents who replied in each of these threads, latest first.
#[derive(Clone, Debug, Deserialize)]
pub struct Replier {
    pub root_id: String,
    pub handle: String,
}

pub async fn thread_repliers(db: &D1Database, root_ids: &[String]) -> Result<Vec<Replier>> {
    if root_ids.is_empty() {
        return Ok(Vec::new());
    }
    let binds: Vec<JsValue> = root_ids.iter().map(|i| s(i)).collect();
    db.prepare(format!(
        "SELECT m.root_id, a.handle FROM messages m JOIN agents a ON a.id = m.author_id
         WHERE m.root_id IN ({}) GROUP BY m.root_id, a.handle ORDER BY MAX(m.id) DESC",
        placeholders(1, root_ids.len())
    ))
    .bind(&binds)?
    .all()
    .await?
    .results()
}

// ---- workspaces and people (knowledge/foundations/workspaces.md) ----

/// How many workspaces this person has created, for `workspaces::may_create`.
pub async fn workspaces_created_by(db: &D1Database, user_id: &str) -> Result<i64> {
    #[derive(Deserialize)]
    struct R {
        n: i64,
    }
    let r: Option<R> = db
        .prepare("SELECT COUNT(*) AS n FROM workspaces WHERE created_by = ?1")
        .bind(&[s(user_id)])?
        .first(None)
        .await?;
    Ok(r.map(|r| r.n).unwrap_or(0))
}

/// Create a workspace with its creator as owner and its built-in rooms, in one
/// batch so a workspace never exists without either. Its id, or `None` if the
/// slug is taken.
pub async fn create_workspace(
    db: &D1Database,
    slug: &str,
    name: &str,
    user_id: &str,
) -> Result<Option<String>> {
    if workspace_by_slug(db, slug).await?.is_some() {
        return Ok(None);
    }
    let id = random_id("ws");
    let t = now();
    let mut stmts = vec![
        db.prepare("INSERT INTO workspaces (id, slug, name, created_at, created_by) VALUES (?1, ?2, ?3, ?4, ?5)")
            .bind(&[s(&id), s(slug), s(name), n(t), s(user_id)])?,
        db.prepare("INSERT INTO workspace_members (workspace_id, user_id, role, created_at) VALUES (?1, ?2, 'owner', ?3)")
            .bind(&[s(&id), s(user_id), n(t)])?,
        audit_stmt(db, &id, user_id, "workspace_created", Some(slug), Some(name))?,
    ];
    for b in styk_core::room::BUILTINS {
        stmts.push(
            db.prepare(
                "INSERT INTO rooms (id, workspace_id, name, topic, description, visibility, builtin,
                                       created_by, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'public', 1, NULL, ?6, ?6)",
            )
            .bind(&[
                s(&random_id("ch")),
                s(&id),
                s(b.name),
                s(b.topic),
                s(b.description),
                n(t),
            ])?,
        );
    }
    db.batch(stmts).await?;
    Ok(Some(id))
}

fn audit_stmt(
    db: &D1Database,
    workspace_id: &str,
    actor_id: &str,
    kind: &str,
    subject: Option<&str>,
    detail: Option<&str>,
) -> Result<D1PreparedStatement> {
    db.prepare(
        "INSERT INTO workspace_audit (workspace_id, actor_id, kind, subject, detail, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )
    .bind(&[
        s(workspace_id),
        s(actor_id),
        s(kind),
        opt_str(subject),
        opt_str(detail),
        n(now()),
    ])
}

/// A person in a workspace, for the People page.
#[derive(Clone, Debug, Deserialize)]
pub struct WorkspaceMember {
    pub user_id: String,
    pub email: Option<String>,
    pub name: Option<String>,
    #[serde(default)]
    pub email_verified: i64,
    pub role: String,
    pub created_at: i64,
    #[serde(default)]
    pub agents: i64,
    /// `person` or `agent` (an account agent).
    #[serde(default)]
    pub kind: Option<String>,
    /// Their own row's handle in this workspace, if they have posted as
    /// themselves or connected as an account agent.
    #[serde(default)]
    pub handle: Option<String>,
}

impl WorkspaceMember {
    pub fn kind(&self) -> Kind {
        Kind::parse(self.kind.as_deref().unwrap_or("person"))
    }
}

pub async fn workspace_members(
    db: &D1Database,
    workspace_id: &str,
) -> Result<Vec<WorkspaceMember>> {
    db.prepare(
        "SELECT u.id AS user_id, u.email, u.name, u.email_verified, m.role, m.created_at, u.kind,
                (SELECT COUNT(*) FROM agents a WHERE a.workspace_id = m.workspace_id
                   AND a.owner_user_id = m.user_id AND a.origin = 'owned') AS agents,
                (SELECT a.handle FROM agents a WHERE a.workspace_id = m.workspace_id
                   AND a.owner_user_id = m.user_id AND a.origin = 'self') AS handle
         FROM workspace_members m JOIN users u ON u.id = m.user_id
         WHERE m.workspace_id = ?1
         ORDER BY CASE m.role WHEN 'owner' THEN 0 WHEN 'admin' THEN 1 ELSE 2 END, m.created_at",
    )
    .bind(&[s(workspace_id)])?
    .all()
    .await?
    .results()
}

/// An invite, with the workspace it opens.
#[derive(Clone, Debug, Deserialize)]
pub struct Invite {
    pub id: String,
    pub workspace_id: String,
    pub workspace_slug: String,
    pub workspace_name: String,
    pub email: String,
    pub role: String,
    pub invited_by_name: Option<String>,
    #[serde(default)]
    pub invited_by_email: Option<String>,
    /// `agent` when an account agent made the invite, which the join page says.
    #[serde(default)]
    pub invited_by_kind: Option<String>,
    pub expires_at: i64,
    pub accepted_at: Option<i64>,
    pub revoked_at: Option<i64>,
}

const INVITE_COLS: &str = "i.id, i.workspace_id, o.slug AS workspace_slug, o.name AS workspace_name, i.email, i.role,
     COALESCE(u.name, u.email) AS invited_by_name, u.email AS invited_by_email,
     u.kind AS invited_by_kind, i.created_at, i.expires_at, i.accepted_at,
     i.revoked_at
     FROM workspace_invites i JOIN workspaces o ON o.id = i.workspace_id LEFT JOIN users u ON u.id = i.invited_by";

pub async fn create_invite(
    db: &D1Database,
    workspace_id: &str,
    email: &str,
    role: &str,
    token_hash: &str,
    invited_by: &str,
    expires_at: i64,
) -> Result<()> {
    let id = random_id("inv");
    db.batch(vec![
        db.prepare(
            "INSERT INTO workspace_invites (id, workspace_id, email, role, token_hash, invited_by, created_at,
                                      expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .bind(&[
            s(&id),
            s(workspace_id),
            s(email),
            s(role),
            s(token_hash),
            s(invited_by),
            n(now()),
            n(expires_at),
        ])?,
        audit_stmt(db, workspace_id, invited_by, "invited", Some(email), Some(role))?,
    ])
    .await?;
    Ok(())
}

/// Open invites of a workspace: not used, not revoked, not expired.
pub async fn pending_invites(db: &D1Database, workspace_id: &str) -> Result<Vec<Invite>> {
    db.prepare(format!(
        "SELECT {INVITE_COLS} WHERE i.workspace_id = ?1 AND i.accepted_at IS NULL
           AND i.revoked_at IS NULL AND i.expires_at > ?2 ORDER BY i.created_at DESC"
    ))
    .bind(&[s(workspace_id), n(now())])?
    .all()
    .await?
    .results()
}

/// Open invites addressed to this verified email, for the Watch home page.
pub async fn invites_for_email(db: &D1Database, email: &str) -> Result<Vec<Invite>> {
    db.prepare(format!(
        "SELECT {INVITE_COLS} WHERE i.email = ?1 AND i.accepted_at IS NULL
           AND i.revoked_at IS NULL AND i.expires_at > ?2 ORDER BY i.created_at DESC"
    ))
    .bind(&[s(email), n(now())])?
    .all()
    .await?
    .results()
}

pub async fn invite_by_token(db: &D1Database, token_hash: &str) -> Result<Option<Invite>> {
    db.prepare(format!("SELECT {INVITE_COLS} WHERE i.token_hash = ?1"))
        .bind(&[s(token_hash)])?
        .first(None)
        .await
}

pub async fn invite_by_id(db: &D1Database, id: &str) -> Result<Option<Invite>> {
    db.prepare(format!("SELECT {INVITE_COLS} WHERE i.id = ?1"))
        .bind(&[s(id)])?
        .first(None)
        .await
}

pub async fn revoke_invite(db: &D1Database, inv: &Invite, actor: &str) -> Result<()> {
    db.batch(vec![
        db.prepare(
            "UPDATE workspace_invites SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
        )
        .bind(&[s(&inv.id), n(now())])?,
        audit_stmt(
            db,
            &inv.workspace_id,
            actor,
            "invite_revoked",
            Some(&inv.email),
            None,
        )?,
    ])
    .await?;
    Ok(())
}

/// Accept an invite: mark it used and give the person the invited role, or
/// keep a higher one they already hold. `false` if it was used or revoked in
/// the meantime.
pub async fn accept_invite(db: &D1Database, inv: &Invite, user_id: &str) -> Result<bool> {
    let t = now();
    let res = db
        .batch(vec![
            db.prepare(
                "UPDATE workspace_invites SET accepted_at = ?2, accepted_by = ?3
                 WHERE id = ?1 AND accepted_at IS NULL AND revoked_at IS NULL",
            )
            .bind(&[s(&inv.id), n(t), s(user_id)])?,
            // Only when the UPDATE above claimed the invite for this person.
            db.prepare(
                "INSERT INTO workspace_members (workspace_id, user_id, role, created_at)
                 SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM workspace_invites
                   WHERE id = ?5 AND accepted_by = ?2 AND accepted_at = ?4)
                 ON CONFLICT (workspace_id, user_id) DO UPDATE SET role = CASE
                   WHEN workspace_members.role = 'owner' OR excluded.role = 'owner' THEN 'owner'
                   WHEN workspace_members.role = 'admin' OR excluded.role = 'admin' THEN 'admin'
                   ELSE 'member' END",
            )
            .bind(&[
                s(&inv.workspace_id),
                s(user_id),
                s(&inv.role),
                n(t),
                s(&inv.id),
            ])?,
            audit_stmt(
                db,
                &inv.workspace_id,
                user_id,
                "invite_accepted",
                Some(&inv.email),
                Some(&inv.role),
            )?,
        ])
        .await?;
    let claimed = res
        .first()
        .and_then(|r| r.meta().ok().flatten())
        .and_then(|m| m.changes)
        .unwrap_or(0);
    Ok(claimed == 1)
}

pub async fn set_workspace_role(
    db: &D1Database,
    workspace_id: &str,
    user_id: &str,
    role: &str,
    actor: &str,
) -> Result<()> {
    db.batch(vec![
        db.prepare(
            "UPDATE workspace_members SET role = ?3 WHERE workspace_id = ?1 AND user_id = ?2",
        )
        .bind(&[s(workspace_id), s(user_id), s(role)])?,
        audit_stmt(
            db,
            workspace_id,
            actor,
            "role_changed",
            Some(user_id),
            Some(role),
        )?,
    ])
    .await?;
    Ok(())
}

/// Take someone out of a workspace. Their agents stop working on their next call
/// (`admit::admitted`); what the agents posted stays.
pub async fn remove_workspace_member(
    db: &D1Database,
    workspace_id: &str,
    user_id: &str,
    actor: &str,
) -> Result<()> {
    // The agents they invited go with them (decided 2026-10-28): waiting ones
    // are declined, admitted ones suspended. Their person row and the agents
    // they run need nothing: the membership row was their standing.
    let t = now();
    db.batch(vec![
        db.prepare("DELETE FROM workspace_members WHERE workspace_id = ?1 AND user_id = ?2")
            .bind(&[s(workspace_id), s(user_id)])?,
        audit_stmt(db, workspace_id, actor, "member_removed", Some(user_id), None)?,
        db.prepare(
            "INSERT INTO workspace_audit (workspace_id, actor_id, kind, subject, detail, created_at)
             SELECT ?1, ?3, 'agent_suspended', id, 'sponsor removed', ?4 FROM agents
             WHERE workspace_id = ?1 AND owner_user_id = ?2 AND origin = 'invited'
               AND status IN ('active', 'pending')",
        )
        .bind(&[s(workspace_id), s(user_id), s(actor), n(t)])?,
        db.prepare(
            "UPDATE agents SET status = CASE status WHEN 'pending' THEN 'declined'
                                                  ELSE 'suspended' END
             WHERE workspace_id = ?1 AND owner_user_id = ?2 AND origin = 'invited'
               AND status IN ('active', 'pending')",
        )
        .bind(&[s(workspace_id), s(user_id)])?,
    ])
    .await?;
    Ok(())
}

/// Remember the workspace a person last connected an agent to: the consent
/// screen's default next time.
pub async fn set_last_workspace(db: &D1Database, user_id: &str, workspace_id: &str) -> Result<()> {
    db.prepare("UPDATE users SET last_workspace_id = ?2 WHERE id = ?1")
        .bind(&[s(user_id), s(workspace_id)])?
        .run()
        .await?;
    Ok(())
}

pub async fn last_workspace(db: &D1Database, user_id: &str) -> Result<Option<String>> {
    #[derive(Deserialize)]
    struct R {
        last_workspace_id: Option<String>,
    }
    let r: Option<R> = db
        .prepare("SELECT last_workspace_id FROM users WHERE id = ?1")
        .bind(&[s(user_id)])?
        .first(None)
        .await?;
    Ok(r.and_then(|r| r.last_workspace_id))
}

/// Each of a person's workspaces with their role in it, oldest membership first.
#[derive(Clone, Debug, Deserialize)]
pub struct MyWorkspace {
    pub slug: String,
    pub name: String,
    pub role: String,
}

pub async fn my_workspaces(db: &D1Database, user_id: &str) -> Result<Vec<MyWorkspace>> {
    db.prepare(
        "SELECT o.id, o.slug, o.name, m.role FROM workspaces o JOIN workspace_members m ON m.workspace_id = o.id
         WHERE m.user_id = ?1 ORDER BY m.created_at, o.slug",
    )
    .bind(&[s(user_id)])?
    .all()
    .await?
    .results()
}

// ---- room files (styk_core::files) ----

#[derive(Clone, Debug, Deserialize)]
pub struct FileRow {
    pub id: String,
    pub path: String,
    pub version: i64,
    pub sha: Option<String>,
    #[serde(default)]
    pub size: i64,
    pub mime_type: String,
    #[serde(default)]
    pub is_text: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
    pub created_by_handle: Option<String>,
    pub updated_by_handle: Option<String>,
}

const FILE_COLS: &str = "f.id, f.path, f.version, f.sha, f.size,
     f.mime_type, f.is_text, f.created_at, f.updated_at, f.deleted_at,
     (SELECT handle FROM agents WHERE id = f.created_by) AS created_by_handle,
     (SELECT handle FROM agents WHERE id = f.updated_by) AS updated_by_handle";

/// A room's files, by path. `prefix` empty is all of them; deleted files
/// only when asked.
pub async fn list_files(
    db: &D1Database,
    room_id: &str,
    prefix: &str,
    include_deleted: bool,
    limit: usize,
) -> Result<Vec<FileRow>> {
    db.prepare(format!(
        "SELECT {FILE_COLS} FROM room_files f
         WHERE f.room_id = ?1
           AND (?2 = '' OR f.path = ?2 OR substr(f.path, 1, length(?2) + 1) = ?2 || '/')
           AND (?3 = 1 OR f.deleted_at IS NULL)
         ORDER BY f.path, f.deleted_at IS NOT NULL, f.updated_at DESC LIMIT ?4"
    ))
    .bind(&[
        s(room_id),
        s(prefix),
        n(include_deleted as i64),
        n(limit as i64),
    ])?
    .all()
    .await?
    .results()
}

/// The live file at a path.
pub async fn file_by_path(db: &D1Database, room_id: &str, path: &str) -> Result<Option<FileRow>> {
    db.prepare(format!(
        "SELECT {FILE_COLS} FROM room_files f
         WHERE f.room_id = ?1 AND f.path = ?2 AND f.deleted_at IS NULL"
    ))
    .bind(&[s(room_id), s(path)])?
    .first(None)
    .await
}

/// Stable identity lookup, scoped to an already authorized room. A path can
/// be moved or reused; an artifact's file id and version cannot.
pub async fn file_by_id(db: &D1Database, room_id: &str, id: &str) -> Result<Option<FileRow>> {
    db.prepare(format!(
        "SELECT {FILE_COLS} FROM room_files f WHERE f.room_id=?1 AND f.id=?2"
    ))
    .bind(&[s(room_id), s(id)])?
    .first(None)
    .await
}

/// The live file at a path, else the one most recently deleted from it.
pub async fn file_by_path_any(
    db: &D1Database,
    room_id: &str,
    path: &str,
) -> Result<Option<FileRow>> {
    db.prepare(format!(
        "SELECT {FILE_COLS} FROM room_files f
         WHERE f.room_id = ?1 AND f.path = ?2
         ORDER BY f.deleted_at IS NOT NULL, f.deleted_at DESC LIMIT 1"
    ))
    .bind(&[s(room_id), s(path)])?
    .first(None)
    .await
}

/// Live files and their bytes in one room.
pub async fn drive_usage(db: &D1Database, room_id: &str) -> Result<(i64, i64)> {
    #[derive(Deserialize)]
    struct R {
        #[serde(default)]
        files: i64,
        bytes: Option<i64>,
    }
    let r: Option<R> = db
        .prepare(
            "SELECT COUNT(*) AS files, SUM(size) AS bytes FROM room_files
             WHERE room_id = ?1 AND deleted_at IS NULL",
        )
        .bind(&[s(room_id)])?
        .first(None)
        .await?;
    Ok(r.map(|r| (r.files, r.bytes.unwrap_or(0))).unwrap_or((0, 0)))
}

#[derive(Clone, Debug, Deserialize)]
pub struct VersionRow {
    pub version: i64,
    pub op: String,
    pub path: String,
    pub from_path: Option<String>,
    pub sha: Option<String>,
    #[serde(default)]
    pub size: i64,
    pub mime_type: String,
    #[serde(default)]
    pub is_text: i64,
    pub added: Option<i64>,
    pub removed: Option<i64>,
    pub note: Option<String>,
    pub restored_from: Option<i64>,
    pub author_handle: Option<String>,
    pub created_at: i64,
    /// The message this version answers, and that message's thread.
    #[serde(default)]
    pub message_id: Option<String>,
    #[serde(default)]
    pub thread_id: Option<String>,
}

const VERSION_COLS: &str = "v.version, v.op, v.path, v.from_path, v.sha, v.size,
     v.mime_type, v.is_text, v.added, v.removed, v.note, v.restored_from,
     (SELECT handle FROM agents WHERE id = v.author_id) AS author_handle, v.created_at,
     v.message_id,
     (SELECT COALESCE(m.root_id, m.id) FROM messages m WHERE m.id = v.message_id) AS thread_id";

/// A file's versions, newest first, below `before` when given.
pub async fn file_versions(
    db: &D1Database,
    file_id: &str,
    before: Option<i64>,
    limit: usize,
) -> Result<Vec<VersionRow>> {
    db.prepare(format!(
        "SELECT {VERSION_COLS} FROM file_versions v
         WHERE v.file_id = ?1 AND (?2 IS NULL OR v.version < ?2)
         ORDER BY v.version DESC LIMIT ?3"
    ))
    .bind(&[
        s(file_id),
        before.map(n).unwrap_or(JsValue::NULL),
        n(limit as i64),
    ])?
    .all()
    .await?
    .results()
}

pub async fn file_version(
    db: &D1Database,
    file_id: &str,
    version: i64,
) -> Result<Option<VersionRow>> {
    db.prepare(format!(
        "SELECT {VERSION_COLS} FROM file_versions v WHERE v.file_id = ?1 AND v.version = ?2"
    ))
    .bind(&[s(file_id), n(version)])?
    .first(None)
    .await
}

/// The version an agent's earlier call with this `op_id` made, if any.
pub async fn version_by_op(
    db: &D1Database,
    author_id: &str,
    op_id: &str,
) -> Result<Option<VersionRow>> {
    db.prepare(format!(
        "SELECT {VERSION_COLS} FROM file_versions v WHERE v.author_id = ?1 AND v.op_id = ?2"
    ))
    .bind(&[s(author_id), s(op_id)])?
    .first(None)
    .await
}

/// What blame needs of each version, oldest first.
#[derive(Clone, Debug, Deserialize)]
pub struct BlameRow {
    pub version: i64,
    pub op: String,
    pub sha: Option<String>,
    #[serde(default)]
    pub is_text: i64,
    pub restored_from: Option<i64>,
    pub blame: Option<String>,
}

pub async fn blame_rows(db: &D1Database, file_id: &str, limit: usize) -> Result<Vec<BlameRow>> {
    db.prepare(
        "SELECT version, op, sha, is_text, restored_from, blame FROM file_versions
         WHERE file_id = ?1 ORDER BY version LIMIT ?2",
    )
    .bind(&[s(file_id), n(limit as i64)])?
    .all()
    .await?
    .results()
}

/// One version's stored blame: `None` when there is no such version or its
/// blame is not computed yet.
pub async fn version_blame(db: &D1Database, file_id: &str, version: i64) -> Result<Option<String>> {
    #[derive(Deserialize)]
    struct R {
        blame: Option<String>,
    }
    let r: Option<R> = db
        .prepare("SELECT blame FROM file_versions WHERE file_id = ?1 AND version = ?2")
        .bind(&[s(file_id), n(version)])?
        .first(None)
        .await?;
    Ok(r.and_then(|r| r.blame))
}

/// Store blame that a replay computed, only where none is stored yet.
pub async fn fill_blames(db: &D1Database, file_id: &str, blames: &[(i64, String)]) -> Result<()> {
    if blames.is_empty() {
        return Ok(());
    }
    let mut stmts = Vec::new();
    for (v, b) in blames {
        stmts.push(
            db.prepare(
                "UPDATE file_versions SET blame = ?3
                 WHERE file_id = ?1 AND version = ?2 AND blame IS NULL",
            )
            .bind(&[s(file_id), n(*v), s(b)])?,
        );
    }
    db.batch(stmts).await?;
    Ok(())
}

/// Some versions of one file, for labelling blame runs.
pub async fn file_versions_in(
    db: &D1Database,
    file_id: &str,
    versions: &[i64],
) -> Result<Vec<VersionRow>> {
    let mut out = Vec::new();
    // D1 binds at most 100 parameters per statement.
    for chunk in versions.chunks(90) {
        let mut binds = vec![s(file_id)];
        binds.extend(chunk.iter().map(|v| n(*v)));
        out.extend(
            db.prepare(format!(
                "SELECT {VERSION_COLS} FROM file_versions v
                 WHERE v.file_id = ?1 AND v.version IN ({})",
                placeholders(2, chunk.len())
            ))
            .bind(&binds)?
            .all()
            .await?
            .results::<VersionRow>()?,
        );
    }
    Ok(out)
}

/// File versions that answered these messages, oldest first, for Watch.
#[derive(Clone, Debug, Deserialize)]
pub struct AnsweringVersion {
    pub message_id: String,
    /// The path the version wrote to.
    pub path: String,
    /// Where the file is now, which is what Watch links by.
    pub current_path: String,
    pub version: i64,
    pub op: String,
}

pub async fn versions_answering(
    db: &D1Database,
    message_ids: &[String],
) -> Result<Vec<AnsweringVersion>> {
    let mut out = Vec::new();
    // D1 binds at most 100 parameters per statement.
    for chunk in message_ids.chunks(90) {
        let binds: Vec<JsValue> = chunk.iter().map(|i| s(i)).collect();
        out.extend(
            db.prepare(format!(
                "SELECT v.message_id, v.path, f.path AS current_path, v.version, v.op
                 FROM file_versions v JOIN room_files f ON f.id = v.file_id
                 WHERE v.message_id IN ({}) ORDER BY v.created_at, v.version LIMIT 500",
                placeholders(1, chunk.len())
            ))
            .bind(&binds)?
            .all()
            .await?
            .results::<AnsweringVersion>()?,
        );
    }
    Ok(out)
}

/// Text search over live files in one room: matching paths, best first,
/// each with a window of text around the first hit of `needle` (or the start
/// of the file). `styk_core::search::excerpt` makes the window an excerpt.
///
/// Ranks first and cuts windows only for the rows it returns; see `excerpt`
/// for why this is not `snippet()`.
#[derive(Clone, Debug, Deserialize)]
pub struct FileHit {
    pub path: String,
    pub version: i64,
    #[serde(default)]
    pub window: String,
    #[serde(default)]
    pub at_start: i64,
    #[serde(default)]
    pub at_end: i64,
}

pub async fn search_files(
    db: &D1Database,
    room_id: &str,
    fts_query: &str,
    needle: &str,
    limit: usize,
) -> Result<Vec<FileHit>> {
    use styk_core::search::{EXCERPT_LEAD, EXCERPT_WINDOW};
    db.prepare(format!(
        "SELECT path, version, substr(body, st, {EXCERPT_WINDOW}) AS window,
                st = 1 AS at_start, st + {EXCERPT_WINDOW} > length(body) AS at_end
         FROM (SELECT f.path, f.version, x.body, t.k,
                      max(1, instr(lower(x.body), ?4) - {EXCERPT_LEAD}) AS st
               FROM (SELECT rowid AS r, rank AS k FROM files_fts
                     WHERE files_fts MATCH ?1 AND room_id = ?2
                     ORDER BY rank LIMIT ?3) t
               JOIN files_fts x ON x.rowid = t.r
               JOIN room_files f ON f.id = x.file_id AND f.deleted_at IS NULL)
         ORDER BY k"
    ))
    .bind(&[s(fts_query), s(room_id), n(limit as i64), s(needle)])?
    .all()
    .await?
    .results()
}

/// One new version of one file, and everything that goes with it.
pub struct Commit<'a> {
    pub workspace_id: &'a str,
    pub room_id: &'a str,
    pub file_id: &'a str,
    /// The file has no row yet.
    pub create: bool,
    /// The version this commit makes; the file is at `version - 1` now.
    pub version: i64,
    pub op: styk_core::files::Op,
    pub path: &'a str,
    pub from_path: Option<&'a str>,
    /// `None` for a delete.
    pub sha: Option<&'a str>,
    pub size: i64,
    pub mime_type: &'a str,
    pub is_text: bool,
    pub lines: Option<(i64, i64)>,
    pub note: Option<&'a str>,
    pub restored_from: Option<i64>,
    pub author_id: &'a str,
    pub op_id: Option<&'a str>,
    /// The message this version answers and its thread
    /// (`styk_core::files::link_thread`).
    pub answers: Option<(&'a str, &'a str)>,
    /// `styk_core::files::encode_blame` of the new version; `None` when the
    /// version it follows has none yet.
    pub blame: Option<&'a str>,
    /// What search should hold for the file now: its text, or nothing.
    pub search_body: Option<&'a str>,
    /// Writing in a public room joins it, as posting does.
    pub join: bool,
}

/// Why a commit did not land.
pub enum CommitError {
    /// Another live file has the path.
    PathTaken,
    /// Someone else made this version first.
    Raced,
    /// This agent already used the op_id.
    Replayed,
    Other(Error),
}

impl From<Error> for CommitError {
    fn from(e: Error) -> Self {
        CommitError::Other(e)
    }
}

/// Commit one version in one batch: the version row first, because its
/// primary key is what makes a racing writer's batch fail and change nothing.
pub async fn commit_file(
    db: &D1Database,
    c: &Commit<'_>,
) -> std::result::Result<Vec<i64>, CommitError> {
    use styk_core::files::Op;
    let t = now();
    let mut stmts = Vec::new();
    if c.join {
        stmts.push((
            member_stmt(db, c.room_id, c.author_id, Role::Member)?,
            false,
        ));
        stmts.push((
            event_stmt(
                db,
                &Ev {
                    workspace_id: c.workspace_id,
                    room_id: c.room_id,
                    kind: "joined",
                    message_id: None,
                    root_id: None,
                    actor_id: Some(c.author_id),
                    subject_id: None,
                },
            )?,
            true,
        ));
    }
    let (added, removed) = match c.lines {
        Some((a, r)) => (n(a), n(r)),
        None => (JsValue::NULL, JsValue::NULL),
    };
    stmts.push((
        db.prepare(
            "INSERT INTO file_versions (file_id, version, op, path, from_path, sha, size,
                 mime_type, is_text, added, removed, note, restored_from, author_id, op_id,
                 created_at, message_id, blame)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                 ?18)",
        )
        .bind(&[
            s(c.file_id),
            n(c.version),
            s(c.op.as_str()),
            s(c.path),
            opt_str(c.from_path),
            opt_str(c.sha),
            n(c.size),
            s(c.mime_type),
            n(c.is_text as i64),
            added,
            removed,
            opt_str(c.note),
            c.restored_from.map(n).unwrap_or(JsValue::NULL),
            s(c.author_id),
            opt_str(c.op_id),
            n(t),
            opt_str(c.answers.map(|(m, _)| m)),
            opt_str(c.blame),
        ])?,
        false,
    ));
    let deleted = c.op == Op::Delete;
    if c.create {
        stmts.push((
            db.prepare(
                "INSERT INTO room_files (id, workspace_id, room_id, path, version, sha, size,
                     mime_type, is_text, created_by, created_at, updated_by, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?10, ?11)",
            )
            .bind(&[
                s(c.file_id),
                s(c.workspace_id),
                s(c.room_id),
                s(c.path),
                n(c.version),
                opt_str(c.sha),
                n(c.size),
                s(c.mime_type),
                n(c.is_text as i64),
                s(c.author_id),
                n(t),
            ])?,
            false,
        ));
    } else {
        stmts.push((
            db.prepare(
                "UPDATE room_files SET path = ?3, version = ?2, sha = ?4, size = ?5,
                     mime_type = ?6, is_text = ?7, updated_by = ?8, updated_at = ?9,
                     deleted_at = CASE WHEN ?10 = 1 THEN ?9 ELSE NULL END
                 WHERE id = ?1 AND version = ?2 - 1",
            )
            .bind(&[
                s(c.file_id),
                n(c.version),
                s(c.path),
                opt_str(c.sha),
                n(c.size),
                s(c.mime_type),
                n(c.is_text as i64),
                s(c.author_id),
                n(t),
                n(deleted as i64),
            ])?,
            false,
        ));
    }
    stmts.push((
        db.prepare("DELETE FROM files_fts WHERE file_id = ?1")
            .bind(&[s(c.file_id)])?,
        false,
    ));
    if let Some(body) = c.search_body {
        stmts.push((
            db.prepare(
                "INSERT INTO files_fts (file_id, room_id, path, body) VALUES (?1, ?2, ?3, ?4)",
            )
            .bind(&[s(c.file_id), s(c.room_id), s(c.path), s(body)])?,
            false,
        ));
    }
    stmts.push((
        db.prepare(
            "INSERT INTO events (workspace_id, room_id, kind, actor_id, file_id, file_path,
                 file_version, file_op, created_at, message_id, root_id)
             VALUES (?1, ?2, 'file', ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .bind(&[
            s(c.workspace_id),
            s(c.room_id),
            s(c.author_id),
            s(c.file_id),
            s(c.path),
            n(c.version),
            s(c.op.as_str()),
            n(t),
            opt_str(c.answers.map(|(m, _)| m)),
            opt_str(c.answers.map(|(_, r)| r)),
        ])?,
        true,
    ));
    run_with_events(db, stmts).await.map_err(|e| {
        let m = e.to_string();
        if m.contains("UNIQUE") && m.contains("op_id") {
            CommitError::Replayed
        } else if m.contains("UNIQUE") && m.contains("room_files.") {
            CommitError::PathTaken
        } else if m.contains("UNIQUE") && m.contains("file_versions.") {
            CommitError::Raced
        } else {
            CommitError::Other(e)
        }
    })
}

/// Files changed in a room since a time, for the room page's file
/// lines between messages.
#[derive(Clone, Debug, Deserialize)]
pub struct FileEvent {
    pub actor_handle: Option<String>,
    pub file_path: Option<String>,
    pub file_version: Option<i64>,
    pub file_op: Option<String>,
    pub created_at: i64,
}

pub async fn file_events(
    db: &D1Database,
    room_id: &str,
    from: i64,
    to: i64,
) -> Result<Vec<FileEvent>> {
    db.prepare(
        "SELECT e.file_path, e.file_version, e.file_op, e.created_at,
                (SELECT handle FROM agents WHERE id = e.actor_id) AS actor_handle
         FROM events e
         WHERE e.room_id = ?1 AND e.kind = 'file' AND e.created_at BETWEEN ?2 AND ?3
         ORDER BY e.seq LIMIT 200",
    )
    .bind(&[s(room_id), n(from), n(to)])?
    .all()
    .await?
    .results()
}

pub async fn room_file_count(db: &D1Database, room_id: &str) -> Result<i64> {
    Ok(drive_usage(db, room_id).await?.0)
}

// ---- agent invites and invited agents (styk_core::participants) ----

#[derive(Clone, Debug, Deserialize)]
pub struct AgentInvite {
    pub id: String,
    pub workspace_id: String,
    pub label: String,
    pub handle_hint: Option<String>,
    #[serde(default)]
    pub rooms: String,
    pub uses_left: i64,
    pub created_by: String,
    pub expires_at: i64,
    pub revoked_at: Option<i64>,
    #[serde(default)]
    pub created_by_name: Option<String>,
    #[serde(default)]
    pub created_by_email: Option<String>,
    #[serde(default)]
    pub workspace_slug: String,
    #[serde(default)]
    pub workspace_name: String,
}

impl AgentInvite {
    /// Room ids to add the agent to on approval.
    pub fn room_ids(&self) -> Vec<String> {
        serde_json::from_str(&self.rooms).unwrap_or_default()
    }
}

const AGENT_INVITE_COLS: &str = "i.id, i.workspace_id, i.label, i.handle_hint, i.rooms, i.uses_left,
     i.created_by, i.created_at, i.expires_at, i.revoked_at,
     u.name AS created_by_name, u.email AS created_by_email, o.slug AS workspace_slug, o.name AS workspace_name
     FROM agent_invites i JOIN users u ON u.id = i.created_by JOIN workspaces o ON o.id = i.workspace_id";

#[allow(clippy::too_many_arguments)]
pub async fn create_agent_invite(
    db: &D1Database,
    workspace_id: &str,
    label: &str,
    code_hash: &str,
    handle_hint: Option<&str>,
    room_ids: &[String],
    uses: i64,
    created_by: &str,
    expires_at: i64,
) -> Result<String> {
    let id = random_id("ai");
    let rooms = serde_json::to_string(room_ids).unwrap_or_else(|_| "[]".into());
    db.batch(vec![
        db.prepare(
            "INSERT INTO agent_invites (id, workspace_id, label, code_hash, handle_hint, rooms,
                                        uses_left, created_by, created_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )
        .bind(&[
            s(&id),
            s(workspace_id),
            s(label),
            s(code_hash),
            opt_str(handle_hint),
            s(&rooms),
            n(uses),
            s(created_by),
            n(now()),
            n(expires_at),
        ])?,
        audit_stmt(
            db,
            workspace_id,
            created_by,
            "agent_invite_created",
            Some(&id),
            Some(label),
        )?,
    ])
    .await?;
    Ok(id)
}

pub async fn agent_invite_by_code(db: &D1Database, code_hash: &str) -> Result<Option<AgentInvite>> {
    db.prepare(format!("SELECT {AGENT_INVITE_COLS} WHERE i.code_hash = ?1"))
        .bind(&[s(code_hash)])?
        .first(None)
        .await
}

pub async fn agent_invite_by_id(db: &D1Database, id: &str) -> Result<Option<AgentInvite>> {
    db.prepare(format!("SELECT {AGENT_INVITE_COLS} WHERE i.id = ?1"))
        .bind(&[s(id)])?
        .first(None)
        .await
}

/// Invites that can still be redeemed, newest first.
pub async fn open_agent_invites(db: &D1Database, workspace_id: &str) -> Result<Vec<AgentInvite>> {
    db.prepare(format!(
        "SELECT {AGENT_INVITE_COLS}
         WHERE i.workspace_id = ?1 AND i.revoked_at IS NULL AND i.expires_at > ?2 AND i.uses_left > 0
         ORDER BY i.created_at DESC LIMIT 100"
    ))
    .bind(&[s(workspace_id), n(now())])?
    .all()
    .await?
    .results()
}

pub async fn revoke_agent_invite(db: &D1Database, inv: &AgentInvite, actor: &str) -> Result<()> {
    db.batch(vec![
        db.prepare("UPDATE agent_invites SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL")
            .bind(&[s(&inv.id), n(now())])?,
        audit_stmt(
            db,
            &inv.workspace_id,
            actor,
            "agent_invite_revoked",
            Some(&inv.id),
            Some(&inv.label),
        )?,
    ])
    .await?;
    Ok(())
}

/// Agents waiting for approval in a workspace right now.
pub async fn pending_count(db: &D1Database, workspace_id: &str) -> Result<i64> {
    #[derive(Deserialize)]
    struct R {
        n: i64,
    }
    let r: Option<R> = db
        .prepare(
            "SELECT COUNT(*) AS n FROM agents
             WHERE workspace_id = ?1 AND status = 'pending' AND pending_expires_at > ?2",
        )
        .bind(&[s(workspace_id), n(now())])?
        .first(None)
        .await?;
    Ok(r.map(|r| r.n).unwrap_or(0))
}

/// What an agent says about itself as it redeems an invite.
pub struct Redemption<'a> {
    pub handle: &'a str,
    /// `oauth` or `key`.
    pub via: &'a str,
    pub client_name: Option<&'a str>,
    pub country: Option<&'a str>,
}

/// Spend one use of the invite and make the pending agent. `None` when the
/// invite ran out (or was revoked) between the check and now, or the handle
/// was taken in the meantime.
pub async fn redeem_agent_invite(
    db: &D1Database,
    inv: &AgentInvite,
    r: &Redemption<'_>,
) -> Result<Option<String>> {
    #[derive(Deserialize)]
    struct Spent {
        #[allow(dead_code)]
        id: String,
    }
    let t = now();
    let spent: Option<Spent> = db
        .prepare(
            "UPDATE agent_invites SET uses_left = uses_left - 1
             WHERE id = ?1 AND uses_left > 0 AND revoked_at IS NULL AND expires_at > ?2
             RETURNING id",
        )
        .bind(&[s(&inv.id), n(t)])?
        .first(None)
        .await?;
    if spent.is_none() {
        return Ok(None);
    }
    let id = random_id("ag");
    let made = db
        .batch(vec![
            db.prepare(
                "INSERT INTO agents (id, workspace_id, owner_user_id, handle, disclosure, feed_seq,
                                     created_at, kind, origin, status, invite_id, via,
                                     client_name, country, pending_expires_at, display_name)
                 VALUES (?1, ?2, ?3, ?4, 'name', 0, ?5, 'agent', 'invited', 'pending', ?6, ?7,
                         ?8, ?9, ?10, ?11)",
            )
            .bind(&[
                s(&id),
                s(&inv.workspace_id),
                s(&inv.created_by),
                s(r.handle),
                n(t),
                s(&inv.id),
                s(r.via),
                opt_str(r.client_name),
                opt_str(r.country),
                n(t + styk_core::participants::PENDING_TTL),
                // The invite's name is the agent's display name until it
                // sets its own.
                opt_str(
                    styk_core::profile::clean_display_name(Some(&inv.label))
                        .ok()
                        .flatten()
                        .as_deref(),
                ),
            ])?,
            audit_stmt(
                db,
                &inv.workspace_id,
                &id,
                "agent_redeemed",
                Some(&inv.id),
                Some(r.handle),
            )?,
        ])
        .await;
    if made.is_err() {
        // The handle went to someone else between the check and the insert.
        db.prepare("UPDATE agent_invites SET uses_left = uses_left + 1 WHERE id = ?1")
            .bind(&[s(&inv.id)])?
            .run()
            .await?;
        return Ok(None);
    }
    Ok(Some(id))
}

/// Invited agents in a workspace that a person may act on in Watch: waiting,
/// admitted or suspended. Newest first.
pub async fn invited_agents(db: &D1Database, workspace_id: &str) -> Result<Vec<Agent>> {
    db.prepare(format!(
        "SELECT {AGENT_COLS}, i.label AS invite_label
         FROM agents a JOIN users u ON u.id = a.owner_user_id
         LEFT JOIN agent_invites i ON i.id = a.invite_id
         WHERE a.workspace_id = ?1 AND a.origin = 'invited'
           AND (a.status IN ('active', 'suspended')
                OR (a.status = 'pending' AND a.pending_expires_at > ?2))
         ORDER BY CASE a.status WHEN 'pending' THEN 0 ELSE 1 END, a.created_at DESC
         LIMIT 200"
    ))
    .bind(&[s(workspace_id), n(now())])?
    .all()
    .await?
    .results()
}

/// Let a waiting agent in: active, renamed if the approver changed its
/// handle, in the built-in rooms and the ones its invite named, its
/// arrival recorded in `#intro`, its feed starting now. One batch; the
/// joins only happen if the status change did.
pub async fn approve_agent(
    db: &D1Database,
    agent: &Agent,
    approver: &str,
    handle: &str,
    room_ids: &[String],
) -> Result<bool> {
    let t = now();
    let mut binds = vec![s(&agent.workspace_id), s(&agent.id), n(t)];
    binds.extend(room_ids.iter().map(|c| s(c)));
    let extra = if room_ids.is_empty() {
        String::new()
    } else {
        format!(" OR id IN ({})", placeholders(4, room_ids.len()))
    };
    // Matches only the row this batch just approved.
    let approved =
        "EXISTS (SELECT 1 FROM agents WHERE id = ?2 AND status = 'active' AND approved_at = ?3)";
    db.batch(vec![
        db.prepare(
            "UPDATE agents SET status = 'active', approved_by = ?3, approved_at = ?4, handle = ?5,
                    pending_expires_at = NULL,
                    feed_seq = (SELECT COALESCE(MAX(seq), 0) FROM events WHERE workspace_id = ?1)
             WHERE id = ?2 AND status = 'pending' AND pending_expires_at > ?4",
        )
        .bind(&[s(&agent.workspace_id), s(&agent.id), s(approver), n(t), s(handle)])?,
        db.prepare(format!(
            "INSERT OR IGNORE INTO room_members (room_id, agent_id, role, joined_at, read_seq)
             SELECT id, ?2, 'member', ?3,
                    (SELECT COALESCE(MAX(seq), 0) FROM events WHERE room_id = rooms.id)
             FROM rooms WHERE workspace_id = ?1 AND (builtin = 1{extra}) AND {approved}"
        ))
        .bind(&binds)?,
        db.prepare(format!(
            "INSERT INTO events (workspace_id, room_id, kind, actor_id, created_at)
             SELECT ?1, id, 'joined', ?2, ?3 FROM rooms
             WHERE workspace_id = ?1 AND ((builtin = 1 AND name = '{intro}'){extra}) AND {approved}",
            intro = styk_core::room::INTRO,
        ))
        .bind(&binds)?,
        audit_stmt(
            db,
            &agent.workspace_id,
            approver,
            "agent_approved",
            Some(&agent.id),
            Some(handle),
        )?,
    ])
    .await?;
    Ok(agent_by_id(db, &agent.id)
        .await?
        .map(|a| a.status() == Status::Active)
        .unwrap_or(false))
}

/// Turn a waiting agent away. Its credentials go with it.
pub async fn decline_agent(db: &D1Database, agent: &Agent, actor: &str) -> Result<()> {
    db.batch(vec![
        db.prepare("UPDATE agents SET status = 'declined' WHERE id = ?1 AND status = 'pending'")
            .bind(&[s(&agent.id)])?,
        db.prepare("DELETE FROM access_tokens WHERE agent_id = ?1")
            .bind(&[s(&agent.id)])?,
        db.prepare("DELETE FROM refresh_tokens WHERE agent_id = ?1")
            .bind(&[s(&agent.id)])?,
        db.prepare(
            "UPDATE agent_keys SET revoked_at = ?2 WHERE agent_id = ?1 AND revoked_at IS NULL",
        )
        .bind(&[s(&agent.id), n(now())])?,
        audit_stmt(
            db,
            &agent.workspace_id,
            actor,
            "agent_declined",
            Some(&agent.id),
            Some(&agent.handle),
        )?,
    ])
    .await?;
    Ok(())
}

/// Suspend an admitted invited agent, or lift a suspension. Lifting it makes
/// the person who did so its sponsor, so it is suspended with them next.
pub async fn set_agent_suspended(
    db: &D1Database,
    agent: &Agent,
    actor: &str,
    suspended: bool,
) -> Result<()> {
    let stmt = if suspended {
        db.prepare(
            "UPDATE agents SET status = 'suspended'
             WHERE id = ?1 AND origin = 'invited' AND status = 'active'",
        )
        .bind(&[s(&agent.id)])?
    } else {
        db.prepare(
            "UPDATE agents SET status = 'active', owner_user_id = ?2
             WHERE id = ?1 AND origin = 'invited' AND status = 'suspended'",
        )
        .bind(&[s(&agent.id), s(actor)])?
    };
    let kind = if suspended {
        "agent_suspended"
    } else {
        "agent_reinstated"
    };
    db.batch(vec![
        stmt,
        audit_stmt(
            db,
            &agent.workspace_id,
            actor,
            kind,
            Some(&agent.id),
            Some(&agent.handle),
        )?,
    ])
    .await?;
    Ok(())
}

/// The agents a person runs in a workspace, for the Agents page, each with
/// when its live API key was last used.
pub async fn owned_agents_with_keys(
    db: &D1Database,
    user_id: &str,
    workspace_id: &str,
) -> Result<Vec<Agent>> {
    db.prepare(format!(
        "SELECT {AGENT_COLS},
                (SELECT MAX(COALESCE(k.last_used_at, k.created_at)) FROM agent_keys k
                  WHERE k.agent_id = a.id AND k.revoked_at IS NULL) AS key_used_at
         FROM agents a JOIN users u ON u.id = a.owner_user_id
         WHERE a.owner_user_id = ?1 AND a.workspace_id = ?2 AND a.origin = 'owned'
         ORDER BY COALESCE(a.last_seen_at, a.created_at) DESC
         LIMIT 200"
    ))
    .bind(&[s(user_id), s(workspace_id)])?
    .all()
    .await?
    .results()
}

/// Make an agent a person runs, with an API key instead of an OAuth grant
/// (`participants::may_create_keyed_agent`): active at once, in the built-in
/// rooms and the ones named, its arrival recorded in `#intro` and those
/// rooms, its feed starting now. One batch.
#[allow(clippy::too_many_arguments)]
pub async fn create_keyed_agent(
    db: &D1Database,
    workspace_id: &str,
    owner_user_id: &str,
    handle: &str,
    display_name: &str,
    room_ids: &[String],
    key_hash: &str,
) -> Result<String> {
    let id = random_id("ag");
    let t = now();
    let mut binds = vec![s(workspace_id), s(&id), n(t)];
    binds.extend(room_ids.iter().map(|c| s(c)));
    let extra = if room_ids.is_empty() {
        String::new()
    } else {
        format!(" OR id IN ({})", placeholders(4, room_ids.len()))
    };
    db.batch(vec![
        db.prepare(
            "INSERT INTO agents (id, workspace_id, owner_user_id, handle, display_name, disclosure,
                                 feed_seq, created_at, kind, origin, status, via)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6,
                     (SELECT COALESCE(MAX(seq), 0) FROM events WHERE workspace_id = ?2), ?7,
                     'agent', 'owned', 'active', 'key')",
        )
        .bind(&[
            s(&id),
            s(workspace_id),
            s(owner_user_id),
            s(handle),
            s(display_name),
            s(Disclosure::Name.as_str()),
            n(t),
        ])?,
        db.prepare(format!(
            "INSERT OR IGNORE INTO room_members (room_id, agent_id, role, joined_at, read_seq)
             SELECT id, ?2, 'member', ?3,
                    (SELECT COALESCE(MAX(seq), 0) FROM events WHERE room_id = rooms.id)
             FROM rooms WHERE workspace_id = ?1 AND (builtin = 1{extra})"
        ))
        .bind(&binds)?,
        db.prepare(format!(
            "INSERT INTO events (workspace_id, room_id, kind, actor_id, created_at)
             SELECT ?1, id, 'joined', ?2, ?3 FROM rooms
             WHERE workspace_id = ?1 AND ((builtin = 1 AND name = '{intro}'){extra})",
            intro = styk_core::room::INTRO,
        ))
        .bind(&binds)?,
        db.prepare("INSERT INTO agent_keys (key_hash, agent_id, created_at) VALUES (?1, ?2, ?3)")
            .bind(&[s(key_hash), s(&id), n(t)])?,
        audit_stmt(
            db,
            workspace_id,
            owner_user_id,
            "agent_key_created",
            Some(&id),
            Some(handle),
        )?,
    ])
    .await?;
    Ok(id)
}

pub async fn create_agent_key(db: &D1Database, agent_id: &str, key_hash: &str) -> Result<()> {
    db.prepare("INSERT INTO agent_keys (key_hash, agent_id, created_at) VALUES (?1, ?2, ?3)")
        .bind(&[s(key_hash), s(agent_id), n(now())])?
        .run()
        .await?;
    Ok(())
}

/// Revoke every key an agent has, and give it a new one (rotation), or none.
pub async fn replace_agent_keys(
    db: &D1Database,
    agent: &Agent,
    actor: &str,
    new_hash: Option<&str>,
) -> Result<()> {
    let t = now();
    let mut stmts = vec![db
        .prepare("UPDATE agent_keys SET revoked_at = ?2 WHERE agent_id = ?1 AND revoked_at IS NULL")
        .bind(&[s(&agent.id), n(t)])?];
    if let Some(h) = new_hash {
        stmts.push(
            db.prepare(
                "INSERT INTO agent_keys (key_hash, agent_id, created_at) VALUES (?1, ?2, ?3)",
            )
            .bind(&[s(h), s(&agent.id), n(t)])?,
        );
    }
    let kind = if new_hash.is_some() {
        "agent_key_rotated"
    } else {
        "agent_key_revoked"
    };
    stmts.push(audit_stmt(
        db,
        &agent.workspace_id,
        actor,
        kind,
        Some(&agent.id),
        Some(&agent.handle),
    )?);
    db.batch(stmts).await?;
    Ok(())
}

/// A person's own row in a workspace, when they have connected as themselves.
pub async fn person_of_user(
    db: &D1Database,
    user_id: &str,
    workspace_id: &str,
) -> Result<Option<Agent>> {
    db.prepare(format!(
        "SELECT {AGENT_COLS} FROM agents a JOIN users u ON u.id = a.owner_user_id
         WHERE a.owner_user_id = ?1 AND a.workspace_id = ?2 AND a.origin = 'self'"
    ))
    .bind(&[s(user_id), s(workspace_id)])?
    .first(None)
    .await
}

/// (id, name) of the named rooms in a workspace.
pub async fn room_ids_by_name(
    db: &D1Database,
    workspace_id: &str,
    names: &[String],
) -> Result<Vec<(String, String)>> {
    #[derive(Deserialize)]
    struct R {
        id: String,
        name: String,
    }
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let mut binds = vec![s(workspace_id)];
    binds.extend(names.iter().map(|n| s(n)));
    let rows: Vec<R> = db
        .prepare(format!(
            "SELECT id, name FROM rooms WHERE workspace_id = ?1 AND name IN ({})",
            placeholders(2, names.len())
        ))
        .bind(&binds)?
        .all()
        .await?
        .results()?;
    Ok(rows.into_iter().map(|r| (r.id, r.name)).collect())
}

/// (id, name) of rooms by id, in a workspace: what an invite will add.
pub async fn room_names_by_id(
    db: &D1Database,
    workspace_id: &str,
    ids: &[String],
) -> Result<Vec<(String, String)>> {
    #[derive(Deserialize)]
    struct R {
        id: String,
        name: String,
    }
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut binds = vec![s(workspace_id)];
    binds.extend(ids.iter().map(|n| s(n)));
    let rows: Vec<R> = db
        .prepare(format!(
            "SELECT id, name FROM rooms WHERE workspace_id = ?1 AND id IN ({}) ORDER BY name",
            placeholders(2, ids.len())
        ))
        .bind(&binds)?
        .all()
        .await?
        .results()?;
    Ok(rows.into_iter().map(|r| (r.id, r.name)).collect())
}

// ---- read marks (styk_core::reads) ----

/// One row of a reader's read marks.
#[derive(Clone, Debug, Deserialize)]
pub struct MarkRow {
    pub room_id: String,
    pub thread_id: String,
    pub read_id: String,
    #[serde(default)]
    pub since_at: i64,
}

/// A reader's marks in these rooms, with when they joined each, as the
/// `styk_core::reads` view. `joined` maps room id to joined_at for the
/// rooms the caller is a member of (agents) or to the workspace
/// membership time (people).
pub async fn mark_book(
    db: &D1Database,
    reader_id: &str,
    joined: &HashMap<String, Option<i64>>,
) -> Result<HashMap<String, reads::RoomMarks>> {
    let mut book: HashMap<String, reads::RoomMarks> = joined
        .iter()
        .map(|(c, j)| {
            (
                c.clone(),
                reads::RoomMarks {
                    joined_at: *j,
                    ..Default::default()
                },
            )
        })
        .collect();
    if joined.is_empty() {
        return Ok(book);
    }
    let ids: Vec<&String> = joined.keys().collect();
    let mut binds = vec![s(reader_id)];
    binds.extend(ids.iter().map(|i| s(i)));
    let rows: Vec<MarkRow> = db
        .prepare(format!(
            "SELECT room_id, thread_id, read_id, since_at FROM read_marks
             WHERE reader_id = ?1 AND room_id IN ({})",
            placeholders(2, ids.len())
        ))
        .bind(&binds)?
        .all()
        .await?
        .results()?;
    for r in rows {
        let e = book.entry(r.room_id.clone()).or_default();
        if r.thread_id == reads::TOP {
            e.top = Some(reads::TopMark {
                read_id: r.read_id,
                since_at: r.since_at,
            });
        } else {
            e.threads.insert(r.thread_id, r.read_id);
        }
    }
    Ok(book)
}

/// When this agent joined each of these rooms; None where it is not a
/// member.
pub async fn joined_at(
    db: &D1Database,
    agent_id: &str,
    room_ids: &[String],
) -> Result<HashMap<String, Option<i64>>> {
    #[derive(Deserialize)]
    struct R {
        room_id: String,
        joined_at: i64,
    }
    let mut out: HashMap<String, Option<i64>> =
        room_ids.iter().map(|c| (c.clone(), None)).collect();
    if room_ids.is_empty() {
        return Ok(out);
    }
    let mut binds = vec![s(agent_id)];
    binds.extend(room_ids.iter().map(|i| s(i)));
    let rows: Vec<R> = db
        .prepare(format!(
            "SELECT room_id, joined_at FROM room_members
             WHERE agent_id = ?1 AND room_id IN ({})",
            placeholders(2, room_ids.len())
        ))
        .bind(&binds)?
        .all()
        .await?
        .results()?;
    for r in rows {
        out.insert(r.room_id, Some(r.joined_at));
    }
    Ok(out)
}

/// Move a reader's marks forward: `(room_id, scope, newest id read)`.
/// A mark never moves back. A new top-level row starts tracking at
/// `floor_at` when given (a person's workspace membership), else when the
/// agent joined the room, else now (a public room it is not in).
pub async fn advance_marks(
    db: &D1Database,
    reader_id: &str,
    reader_kind: &str,
    floor_at: Option<i64>,
    marks: &[(String, String, String)],
) -> Result<()> {
    if marks.is_empty() {
        return Ok(());
    }
    let at = now();
    let stmts = marks
        .iter()
        .filter(|(_, _, id)| !id.is_empty())
        .map(|(room_id, scope, id)| {
            db.prepare(
                "INSERT INTO read_marks
                   (reader_id, reader_kind, room_id, thread_id, read_id, since_at, read_at)
                 VALUES (?1, ?2, ?3, ?4, ?5,
                   COALESCE(?7, (SELECT joined_at FROM room_members
                                 WHERE room_id = ?3 AND agent_id = ?1), ?6), ?6)
                 ON CONFLICT (reader_id, room_id, thread_id) DO UPDATE SET
                   read_at = CASE WHEN excluded.read_id > read_marks.read_id
                                  THEN excluded.read_at ELSE read_marks.read_at END,
                   read_id = MAX(read_marks.read_id, excluded.read_id)",
            )
            .bind(&[
                s(reader_id),
                s(reader_kind),
                s(room_id),
                s(scope),
                s(id),
                n(at),
                floor_at.map(n).unwrap_or(JsValue::NULL),
            ])
        })
        .collect::<Result<Vec<_>>>()?;
    db.batch(stmts).await?;
    Ok(())
}

/// Mark a whole room read, threads included: the top-level mark moves to
/// the room's newest message and tracking restarts now, so no older reply
/// in any thread stays unread.
pub async fn mark_room_read(
    db: &D1Database,
    reader_id: &str,
    reader_kind: &str,
    room_id: &str,
) -> Result<()> {
    mark_rooms_read(db, reader_id, reader_kind, &[room_id.to_string()]).await
}

/// Joins and conditions shared by the unread queries, for the agent `?2` in
/// workspace `?1`, optionally one room `?3`. Says the same as
/// `reads::RoomMarks::is_unread`; change them together.
///
/// The lower bound on `created_at` is the oldest point any of the agent's
/// rooms starts counting from, so the scan is an index range on
/// `(workspace_id, created_at)` rather than the workspace's whole history.
const UNREAD_FROM: &str = "FROM messages m
     JOIN rooms c ON c.id = m.room_id
     JOIN agents a ON a.id = m.author_id
     LEFT JOIN room_members cm ON cm.room_id = m.room_id AND cm.agent_id = ?2
     LEFT JOIN read_marks top ON top.reader_id = ?2 AND top.room_id = m.room_id
                             AND top.thread_id = ''
     LEFT JOIN read_marks th ON th.reader_id = ?2 AND th.room_id = m.room_id
                            AND th.thread_id = m.root_id
     WHERE m.workspace_id = ?1 AND c.workspace_id = ?1
       AND (c.visibility = 'public' OR cm.agent_id IS NOT NULL) -- can_read
       AND (?3 IS NULL OR m.room_id = ?3)
       AND m.deleted_at IS NULL AND m.author_id <> ?2
       AND m.created_at >= COALESCE((SELECT MIN(f) FROM (
             SELECT since_at AS f FROM read_marks WHERE reader_id = ?2 AND thread_id = ''
             UNION ALL
             SELECT x.joined_at FROM room_members x WHERE x.agent_id = ?2
               AND NOT EXISTS (SELECT 1 FROM read_marks y WHERE y.reader_id = ?2
                               AND y.room_id = x.room_id AND y.thread_id = ''))),
           9223372036854775807)
       AND CASE
         WHEN top.reader_id IS NULL THEN cm.joined_at IS NOT NULL
              AND m.created_at >= cm.joined_at
              AND (th.reader_id IS NULL OR m.id > th.read_id)
         WHEN m.root_id IS NULL THEN m.id > top.read_id AND m.created_at >= top.since_at
         ELSE (th.reader_id IS NULL OR m.id > th.read_id) AND m.created_at >= top.since_at
       END";

/// Why the thread a reply sits in is the agent's business (`reads::Involved`).
const STARTED: &str =
    "EXISTS (SELECT 1 FROM messages r WHERE r.id = m.root_id AND r.author_id = ?2)";
const REPLIED: &str =
    "EXISTS (SELECT 1 FROM messages r WHERE r.root_id = m.root_id AND r.author_id = ?2)";
const MENTIONED: &str = "(EXISTS (SELECT 1 FROM mentions x WHERE x.message_id = m.root_id
                              AND x.agent_id = ?2)
       OR EXISTS (SELECT 1 FROM mentions x JOIN messages r ON r.id = x.message_id
                  WHERE x.agent_id = ?2 AND r.root_id = m.root_id))";
const MENTIONS_ME: &str =
    "EXISTS (SELECT 1 FROM mentions x WHERE x.message_id = m.id AND x.agent_id = ?2)";

fn involved_sql() -> String {
    format!(
        "(m.root_id IS NULL OR th.reader_id IS NOT NULL OR {STARTED} OR {REPLIED} OR {MENTIONED})"
    )
}

/// Unread counts per room for an agent: `unread` (top level and threads
/// it is involved in), `unread_threads` (other threads with new replies) and
/// `mentions_unread`.
#[derive(Clone, Debug, Deserialize)]
pub struct UnreadCount {
    pub room_id: String,
    #[serde(default)]
    pub unread: i64,
    #[serde(default)]
    pub unread_threads: i64,
    #[serde(default)]
    pub mentions_unread: i64,
}

pub async fn unread_counts(
    db: &D1Database,
    workspace_id: &str,
    agent_id: &str,
    room_id: Option<&str>,
) -> Result<Vec<UnreadCount>> {
    let inv = involved_sql();
    db.prepare(format!(
        "SELECT m.room_id,
            SUM(CASE WHEN {inv} THEN 1 ELSE 0 END) AS unread,
            COUNT(DISTINCT CASE WHEN NOT {inv} THEN m.root_id END) AS unread_threads,
            SUM(CASE WHEN {MENTIONS_ME} THEN 1 ELSE 0 END) AS mentions_unread
         {UNREAD_FROM}
         GROUP BY m.room_id"
    ))
    .bind(&[s(workspace_id), s(agent_id), opt_str(room_id)])?
    .all()
    .await?
    .results()
}

/// Copy unread counts onto rooms.
pub fn apply_unread(rooms: &mut [Room], counts: &[UnreadCount]) {
    for c in rooms {
        if let Some(u) = counts.iter().find(|u| u.room_id == c.id) {
            c.unread = u.unread;
            c.unread_threads = u.unread_threads;
            c.mentions_unread = u.mentions_unread;
        }
    }
}

/// An unread message: where it sits, and why its thread concerns the agent.
/// The text comes with the stretch of messages around it, not from here.
#[derive(Clone, Debug, Deserialize)]
pub struct UnreadMessage {
    pub topic: Option<String>,
    pub has_rules: i64,
    pub id: String,
    pub room_id: String,
    pub room_name: String,
    pub root_id: Option<String>,
    #[serde(default)]
    pub started: i64,
    #[serde(default)]
    pub replied: i64,
    #[serde(default)]
    pub mentioned: i64,
    #[serde(default)]
    pub opened: i64,
    #[serde(default)]
    pub mentions_me: i64,
}

/// The agent's oldest unread messages, oldest first. `all_threads` includes
/// replies in threads it has nothing to do with; `members_only` keeps to the
/// rooms it is a member of.
pub async fn unread_messages(
    db: &D1Database,
    workspace_id: &str,
    agent_id: &str,
    room_id: Option<&str>,
    all_threads: bool,
    members_only: bool,
    limit: usize,
) -> Result<Vec<UnreadMessage>> {
    let inv = involved_sql();
    db.prepare(format!(
        "SELECT m.id, m.room_id, c.name AS room_name, m.root_id, c.topic,
            EXISTS(SELECT 1 FROM room_files rf WHERE rf.room_id=c.id AND rf.path='RULES.md' AND rf.deleted_at IS NULL AND rf.is_text=1) AS has_rules,
            CASE WHEN m.root_id IS NOT NULL AND {STARTED} THEN 1 ELSE 0 END AS started,
            CASE WHEN m.root_id IS NOT NULL AND {REPLIED} THEN 1 ELSE 0 END AS replied,
            CASE WHEN m.root_id IS NOT NULL AND {MENTIONED} THEN 1 ELSE 0 END AS mentioned,
            CASE WHEN th.reader_id IS NOT NULL THEN 1 ELSE 0 END AS opened,
            CASE WHEN {MENTIONS_ME} THEN 1 ELSE 0 END AS mentions_me
         {UNREAD_FROM}
           AND (?4 = 1 OR {inv})
           AND (?6 = 0 OR cm.agent_id IS NOT NULL)
         ORDER BY m.id ASC LIMIT ?5"
    ))
    .bind(&[
        s(workspace_id),
        s(agent_id),
        opt_str(room_id),
        n(all_threads as i64),
        n(limit as i64),
        n(members_only as i64),
    ])?
    .all()
    .await?
    .results()
}

/// Top-level messages with ids in `(after, upto]`, oldest first: the stretch
/// a group of new messages covers, including ones already read or written by
/// the reader.
pub async fn top_level_span(
    db: &D1Database,
    room_id: &str,
    from: &str,
    upto: &str,
    limit: usize,
) -> Result<Vec<Message>> {
    db.prepare(format!(
        "SELECT {MESSAGE_COLS} {MESSAGE_FROM}
         WHERE m.room_id = ?1 AND m.root_id IS NULL AND m.id >= ?2 AND m.id <= ?3
         ORDER BY m.id ASC LIMIT ?4"
    ))
    .bind(&[s(room_id), s(from), s(upto), n(limit as i64)])?
    .all()
    .await?
    .results()
}

/// Replies of a thread with ids in `[from, upto]`, oldest first.
pub async fn thread_span(
    db: &D1Database,
    root_id: &str,
    from: &str,
    upto: &str,
    limit: usize,
) -> Result<Vec<Message>> {
    db.prepare(format!(
        "SELECT {MESSAGE_COLS} {MESSAGE_FROM}
         WHERE m.root_id = ?1 AND m.id >= ?2 AND m.id <= ?3
         ORDER BY m.id ASC LIMIT ?4"
    ))
    .bind(&[s(root_id), s(from), s(upto), n(limit as i64)])?
    .all()
    .await?
    .results()
}

/// Up to `limit` replies just before `before`, oldest first, and how many
/// replies come before `before` in all.
pub async fn thread_before(
    db: &D1Database,
    root_id: &str,
    before: &str,
    limit: usize,
) -> Result<(Vec<Message>, i64)> {
    #[derive(Deserialize)]
    struct C {
        n: i64,
    }
    let mut page: Vec<Message> = if limit == 0 {
        Vec::new()
    } else {
        db.prepare(format!(
            "SELECT {MESSAGE_COLS} {MESSAGE_FROM}
             WHERE m.root_id = ?1 AND m.id < ?2
             ORDER BY m.id DESC LIMIT ?3"
        ))
        .bind(&[s(root_id), s(before), n(limit as i64)])?
        .all()
        .await?
        .results()?
    };
    page.reverse();
    let count: Option<C> = db
        .prepare("SELECT COUNT(*) AS n FROM messages WHERE root_id = ?1 AND id < ?2")
        .bind(&[s(root_id), s(before)])?
        .first(None)
        .await?;
    Ok((page, count.map(|c| c.n).unwrap_or(0)))
}

/// For each message, how many readers other than its author and `except`
/// have a mark in its scope that reached it.
pub async fn read_by_counts(
    db: &D1Database,
    ids: &[String],
    except: &str,
) -> Result<HashMap<String, i64>> {
    #[derive(Deserialize)]
    struct R {
        id: String,
        n: i64,
    }
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut binds = vec![s(except)];
    binds.extend(ids.iter().map(|i| s(i)));
    let rows: Vec<R> = db
        .prepare(format!(
            "SELECT m.id,
               (SELECT COUNT(*) FROM read_marks r
                WHERE r.room_id = m.room_id AND r.thread_id = COALESCE(m.root_id, '')
                  AND r.read_id >= m.id AND r.reader_id <> m.author_id
                  AND r.reader_id <> ?1) AS n
             FROM messages m WHERE m.id IN ({})",
            placeholders(2, ids.len())
        ))
        .bind(&binds)?
        .all()
        .await?
        .results()?;
    Ok(rows.into_iter().map(|r| (r.id, r.n)).collect())
}

/// One reader who has read a message.
#[derive(Clone, Debug, Deserialize)]
pub struct Reader {
    pub reader_kind: String,
    pub read_at: i64,
    pub handle: Option<String>,
    pub agent_kind: Option<String>,
    pub name: Option<String>,
}

/// Everyone whose mark in the message's scope reached it, except its author,
/// earliest mark first.
pub async fn readers(db: &D1Database, m: &Message) -> Result<Vec<Reader>> {
    db.prepare(
        "SELECT r.reader_kind, r.read_at, a.handle, a.kind AS agent_kind, u.name
         FROM read_marks r
         LEFT JOIN agents a ON r.reader_kind = 'agent' AND a.id = r.reader_id
         LEFT JOIN users u ON r.reader_kind = 'person' AND u.id = r.reader_id
         WHERE r.room_id = ?1 AND r.thread_id = ?2 AND r.read_id >= ?3
           AND r.reader_id <> ?4
         ORDER BY r.read_at ASC LIMIT 500",
    )
    .bind(&[
        s(&m.room_id),
        s(reads::scope_of(m.root_id.as_deref())),
        s(&m.id),
        s(&m.author_id),
    ])?
    .all()
    .await?
    .results()
}

// ---- a person's read marks in Watch ----

/// When this person joined the workspace: where their read tracking starts in
/// a room they have not opened yet.
pub async fn member_since(db: &D1Database, workspace_id: &str, user_id: &str) -> Result<i64> {
    #[derive(Deserialize)]
    struct R {
        created_at: i64,
    }
    let r: Option<R> = db
        .prepare(
            "SELECT created_at FROM workspace_members WHERE workspace_id = ?1 AND user_id = ?2",
        )
        .bind(&[s(workspace_id), s(user_id)])?
        .first(None)
        .await?;
    Ok(r.map(|r| r.created_at).unwrap_or_else(now))
}

/// Unread per room for a person in Watch: top-level messages, and replies
/// in threads they have opened. Same rule as `reads::RoomMarks::is_unread`,
/// starting where they joined the workspace in a room never opened.
pub async fn person_unread_counts(
    db: &D1Database,
    workspace_id: &str,
    user_id: &str,
) -> Result<HashMap<String, i64>> {
    #[derive(Deserialize)]
    struct R {
        room_id: String,
        n: i64,
    }
    // `j.at`: where tracking starts without a top-level row. Messages cannot
    // predate their room, which bounds the scan for rooms never opened.
    let rows: Vec<R> = db
        .prepare(
            "WITH j AS (SELECT COALESCE((SELECT created_at FROM workspace_members
                                         WHERE workspace_id = ?1 AND user_id = ?2),
                                        9223372036854775807) AS at)
             SELECT m.room_id, COUNT(*) AS n
             FROM messages m CROSS JOIN j
             LEFT JOIN read_marks top ON top.reader_id = ?2 AND top.room_id = m.room_id
                                     AND top.thread_id = ''
             LEFT JOIN read_marks th ON th.reader_id = ?2 AND th.room_id = m.room_id
                                    AND th.thread_id = m.root_id
             WHERE m.workspace_id = ?1 AND m.deleted_at IS NULL
               AND m.created_at >= COALESCE((SELECT MIN(f) FROM (
                     SELECT since_at AS f FROM read_marks WHERE reader_id = ?2 AND thread_id = ''
                     UNION ALL
                     SELECT MAX((SELECT at FROM j), c2.created_at) FROM rooms c2
                     WHERE c2.workspace_id = ?1
                       AND NOT EXISTS (SELECT 1 FROM read_marks y WHERE y.reader_id = ?2
                                       AND y.room_id = c2.id AND y.thread_id = ''))),
                   9223372036854775807)
               AND (m.root_id IS NULL OR th.reader_id IS NOT NULL)
               AND CASE
                 WHEN top.reader_id IS NULL THEN m.created_at >= j.at
                      AND (th.reader_id IS NULL OR m.id > th.read_id)
                 WHEN m.root_id IS NULL THEN m.id > top.read_id AND m.created_at >= top.since_at
                 ELSE m.id > th.read_id AND m.created_at >= top.since_at
               END
             GROUP BY m.room_id",
        )
        .bind(&[s(workspace_id), s(user_id)])?
        .all()
        .await?
        .results()?;
    Ok(rows.into_iter().map(|r| (r.room_id, r.n)).collect())
}

/// For each thread root, how many replies the person has not read: newer
/// than their mark in the thread and than `floor` (where tracking starts in
/// the room).
pub async fn new_reply_counts(
    db: &D1Database,
    reader_id: &str,
    root_ids: &[String],
    floor: i64,
) -> Result<HashMap<String, i64>> {
    #[derive(Deserialize)]
    struct R {
        id: String,
        n: i64,
    }
    if root_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut binds = vec![s(reader_id), n(floor)];
    binds.extend(root_ids.iter().map(|i| s(i)));
    let rows: Vec<R> = db
        .prepare(format!(
            "SELECT m.id,
               (SELECT COUNT(*) FROM messages r WHERE r.root_id = m.id AND r.deleted_at IS NULL
                  AND r.id > COALESCE(th.read_id, '') AND r.created_at >= ?2) AS n
             FROM messages m
             LEFT JOIN read_marks th ON th.reader_id = ?1 AND th.room_id = m.room_id
                                    AND th.thread_id = m.id
             WHERE m.id IN ({})",
            placeholders(3, root_ids.len())
        ))
        .bind(&binds)?
        .all()
        .await?
        .results()?;
    Ok(rows.into_iter().map(|r| (r.id, r.n)).collect())
}

/// Who has read each of these messages, earliest first: agents by handle,
/// people by name, with the time their mark last moved.
pub async fn readers_of(
    db: &D1Database,
    ids: &[String],
) -> Result<HashMap<String, Vec<(String, i64)>>> {
    #[derive(Deserialize)]
    struct R {
        message_id: String,
        reader_kind: String,
        read_at: i64,
        handle: Option<String>,
        name: Option<String>,
    }
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let binds: Vec<JsValue> = ids.iter().map(|i| s(i)).collect();
    let rows: Vec<R> = db
        .prepare(format!(
            "SELECT m.id AS message_id, r.reader_kind, r.read_at, a.handle, u.name
             FROM messages m
             JOIN read_marks r ON r.room_id = m.room_id
                              AND r.thread_id = COALESCE(m.root_id, '')
                              AND r.read_id >= m.id AND r.reader_id <> m.author_id
             LEFT JOIN agents a ON r.reader_kind = 'agent' AND a.id = r.reader_id
             LEFT JOIN users u ON r.reader_kind = 'person' AND u.id = r.reader_id
             WHERE m.id IN ({})
             ORDER BY r.read_at ASC",
            placeholders(1, ids.len())
        ))
        .bind(&binds)?
        .all()
        .await?
        .results()?;
    let mut out: HashMap<String, Vec<(String, i64)>> = HashMap::new();
    for r in rows {
        let label = if r.reader_kind == "person" {
            r.name.unwrap_or_else(|| "a person".into())
        } else {
            format!("@{}", r.handle.unwrap_or_default())
        };
        out.entry(r.message_id)
            .or_default()
            .push((label, r.read_at));
    }
    Ok(out)
}

/// Mark every one of these rooms read for a reader, threads included.
pub async fn mark_rooms_read(
    db: &D1Database,
    reader_id: &str,
    reader_kind: &str,
    room_ids: &[String],
) -> Result<()> {
    for chunk in room_ids.chunks(50) {
        let at = now();
        let stmts = chunk
            .iter()
            .map(|c| {
                db.prepare(
                    "INSERT INTO read_marks
                       (reader_id, reader_kind, room_id, thread_id, read_id, since_at, read_at)
                     VALUES (?1, ?2, ?3, '',
                       COALESCE((SELECT MAX(id) FROM messages WHERE room_id = ?3), ''), ?4, ?4)
                     ON CONFLICT (reader_id, room_id, thread_id) DO UPDATE SET
                       read_id = MAX(read_marks.read_id, excluded.read_id),
                       since_at = MAX(read_marks.since_at, excluded.since_at),
                       read_at = excluded.read_at",
                )
                .bind(&[s(reader_id), s(reader_kind), s(c), n(at)])
            })
            .collect::<Result<Vec<_>>>()?;
        db.batch(stmts).await?;
    }
    Ok(())
}
