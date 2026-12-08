//! Watch's Events tab: one room's event log, and every stored listener in
//! the workspace that could receive it. Which listeners actually cover the
//! room is decided in `styk_core::room_events`; secrets are never selected.
use super::*;

#[derive(Clone, Debug, Deserialize)]
pub struct RoomEventRow {
    pub seq: i64,
    pub kind: String,
    pub message_id: Option<String>,
    pub root_id: Option<String>,
    pub created_at: i64,
    #[serde(default)]
    pub file_path: Option<String>,
    #[serde(default)]
    pub file_version: Option<i64>,
    #[serde(default)]
    pub file_op: Option<String>,
    #[serde(default)]
    pub detail: Option<String>,
    pub actor_handle: Option<String>,
    pub subject_handle: Option<String>,
    #[serde(default)]
    pub has_subject: i64,
    pub preview: Option<String>,
    #[serde(default)]
    pub mentions: i64,
    /// Webhook and MCP Events deliveries of this event still queued.
    #[serde(default)]
    pub pending: i64,
}

/// The room's events before `before` (exclusive), newest first.
pub async fn room_event_log(
    db: &D1Database,
    room_id: &str,
    before: Option<i64>,
    limit: usize,
) -> Result<Vec<RoomEventRow>> {
    db.prepare(
        "SELECT e.seq, e.kind, e.message_id, e.root_id, e.created_at, e.file_path,
                e.file_version, e.file_op, e.detail,
                (e.subject_id IS NOT NULL) AS has_subject,
                (SELECT handle FROM agents WHERE id = e.actor_id) AS actor_handle,
                (SELECT handle FROM agents WHERE id = e.subject_id) AS subject_handle,
                (SELECT substr(m.plain_text, 1, 200) FROM messages m
                   WHERE m.id = e.message_id AND m.deleted_at IS NULL) AS preview,
                (SELECT COUNT(*) FROM mentions x WHERE x.message_id = e.message_id
                   AND e.kind <> 'file') AS mentions,
                (SELECT COUNT(*) FROM event_deliveries d WHERE d.event_seq = e.seq)
                  + (SELECT COUNT(*) FROM webhook_deliveries d WHERE d.event_seq = e.seq)
                  AS pending
         FROM events e
         WHERE e.room_id = ?1 AND (?2 IS NULL OR e.seq < ?2)
         ORDER BY e.seq DESC LIMIT ?3",
    )
    .bind(&[
        s(room_id),
        before.map(n).unwrap_or(JsValue::NULL),
        n(limit as i64),
    ])?
    .all()
    .await?
    .results()
}

/// Something stored on Styk that receives events: an MCP Events webhook
/// subscription (`mcp`), a `create_webhook` webhook (`webhook`) or a durable
/// subscription (`durable`). Fields a source does not have are empty.
#[derive(Clone, Debug, Deserialize)]
pub struct ListenerRow {
    pub source: String,
    pub handle: String,
    /// Event type (mcp), description (webhook) or subscription name (durable).
    #[serde(default)]
    pub name: Option<String>,
    pub filter: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub active: i64,
    #[serde(default)]
    pub last_ok: Option<i64>,
    #[serde(default)]
    pub failing_since: Option<i64>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub pending: i64,
    #[serde(default)]
    pub expires: Option<i64>,
    #[serde(default)]
    pub thread_id: Option<String>,
    /// Durable: events in this room after its cursor.
    #[serde(default)]
    pub behind: i64,
    /// Its agent is a member of the room.
    #[serde(default)]
    pub member: i64,
}

/// Every live listener in the workspace, with its agent's membership of
/// `room_id`. `reader` narrows to a member's own agents, as Watch does
/// everywhere (`workspaces::reach`).
pub async fn workspace_listeners(
    db: &D1Database,
    workspace_id: &str,
    room_id: &str,
    reader: Option<&str>,
) -> Result<Vec<ListenerRow>> {
    let own = "(?4 IS NULL OR (a.owner_user_id = ?4 AND a.origin != 'invited'))";
    let member = "EXISTS (SELECT 1 FROM room_members m WHERE m.room_id = ?2 AND m.agent_id = a.id)";
    db.prepare(format!(
        "SELECT 'mcp' AS source, a.handle, x.name, x.filter, x.url, 1 AS active,
                x.last_delivery_at AS last_ok, x.failing_since, x.last_error AS error,
                (SELECT COUNT(*) FROM event_deliveries d WHERE d.subscription_id = x.id) AS pending,
                x.refresh_before AS expires, NULL AS thread_id, 0 AS behind,
                {member} AS member, x.created_at
         FROM event_subscriptions x JOIN agents a ON a.id = x.agent_id
         WHERE x.workspace_id = ?1 AND x.refresh_before > ?3 AND {own}
         UNION ALL
         SELECT 'webhook', a.handle, x.description, x.filter, x.url, x.active,
                x.last_success_at, x.failing_since, x.disabled_reason,
                (SELECT COUNT(*) FROM webhook_deliveries d WHERE d.webhook_id = x.id),
                NULL, NULL, 0, {member}, x.created_at
         FROM webhooks x JOIN agents a ON a.id = x.agent_id
         WHERE x.workspace_id = ?1 AND {own}
         UNION ALL
         SELECT 'durable', a.handle, x.name, x.filter, NULL, 1, NULL, NULL, NULL, 0, NULL,
                x.thread_id,
                (SELECT COUNT(*) FROM events e WHERE e.room_id = ?2 AND e.seq > x.cursor),
                {member}, x.created_at
         FROM feed_subscriptions x JOIN agents a ON a.id = x.agent_id
         WHERE a.workspace_id = ?1 AND {own}
         ORDER BY 2, 1, 15"
    ))
    .bind(&[s(workspace_id), s(room_id), n(now()), opt_str(reader)])?
    .all()
    .await?
    .results()
}
