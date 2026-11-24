//! Atomic task mutations and independent consumer checkpoints in D1.
use super::*;
use serde_json::{json, Value};
use styk_core::access::{self, Permission};
use styk_core::tasks::Task;

pub const TASK_UPDATE: &str = include_str!("task_update.sql");
const TASK_SELECT: &str = "SELECT t.*, substr(m.plain_text,1,280) AS preview,
  (m.deleted_at IS NOT NULL) AS deleted,
  (SELECT COUNT(*) FROM task_dependencies d JOIN tasks p ON p.id = d.needs_id
    JOIN messages pm ON pm.id = p.id
    WHERE d.task_id = t.id AND (p.state <> 'completed' OR pm.deleted_at IS NOT NULL)) AS pending
  FROM tasks t JOIN messages m ON m.id = t.id";

pub async fn task(db: &D1Database, id: &str) -> Result<Option<Task>> {
    db.prepare(format!("{TASK_SELECT} WHERE t.id = ?1"))
        .bind(&[s(id)])?
        .first(None)
        .await
}

pub async fn tasks(
    db: &D1Database,
    room: &str,
    after: Option<&str>,
    limit: usize,
) -> Result<Vec<Task>> {
    db.prepare(format!(
        "{TASK_SELECT} WHERE t.room_id = ?1 AND (?2 IS NULL OR t.id > ?2) ORDER BY t.id LIMIT ?3"
    ))
    .bind(&[s(room), opt_str(after), n(limit as i64)])?
    .all()
    .await?
    .results()
}

/// One event describing a committed operation, only if that operation won.
fn task_event(
    db: &D1Database,
    t: &Task,
    actor: &str,
    op: &str,
    kind: &str,
    detail: &Value,
) -> Result<D1PreparedStatement> {
    db.prepare("INSERT INTO events (workspace_id, room_id, kind, message_id, root_id, actor_id, subject_id, created_at, detail)
      SELECT m.workspace_id, t.room_id, ?4, t.id, t.id, NULLIF(?2,''), t.owner_id, unixepoch(), ?5
      FROM tasks t JOIN messages m ON m.id = t.id WHERE t.id = ?1 AND t.last_op = ?3")
        .bind(&[s(&t.id), s(actor), s(op), s(kind), s(&detail.to_string())])
}

async fn guarded(
    db: &D1Database,
    stmts: Vec<D1PreparedStatement>,
    event_index: usize,
) -> Result<(bool, Vec<i64>)> {
    let results = db.batch(stmts).await?;
    let changed = results[0].meta()?.and_then(|m| m.changes).unwrap_or(0) > 0;
    let seq = results[event_index]
        .meta()?
        .filter(|m| m.changes.unwrap_or(0) > 0)
        .and_then(|m| m.last_row_id);
    Ok((changed, seq.into_iter().collect()))
}

pub async fn create_task(
    db: &D1Database,
    t: &Task,
    needs: &[String],
    op: &str,
) -> Result<(bool, Vec<i64>)> {
    let needs_json = serde_json::to_string(needs).unwrap_or_default();
    let insert = db.prepare("INSERT INTO tasks (id, room_id, owner_id, labels, created_at, updated_at, last_op)
      SELECT m.id, m.room_id, m.author_id, ?4, unixepoch(), unixepoch(), ?5 FROM messages m
      WHERE m.id = ?1 AND m.room_id = ?2 AND m.author_id = ?3 AND m.root_id IS NULL AND m.deleted_at IS NULL
        AND NOT EXISTS (SELECT 1 FROM tasks WHERE id = ?1)
        AND NOT EXISTS (SELECT 1 FROM json_each(?6) d WHERE NOT EXISTS (
          SELECT 1 FROM tasks p JOIN messages pm ON pm.id = p.id
          WHERE p.id = d.value AND p.room_id = ?2 AND pm.deleted_at IS NULL))")
        .bind(&[s(&t.id), s(&t.room_id), s(&t.owner_id), s(&t.labels), s(op), s(&needs_json)])?;
    let deps = db
        .prepare(
            "INSERT INTO task_dependencies (task_id, needs_id)
      SELECT t.id, j.value FROM tasks t, json_each(?3) j WHERE t.id = ?1 AND t.last_op = ?2",
        )
        .bind(&[s(&t.id), s(op), s(&needs_json)])?;
    guarded(
        db,
        vec![
            insert,
            deps,
            task_event(
                db,
                t,
                &t.owner_id,
                op,
                "task",
                &json!({"task_id":t.id,"action":"created"}),
            )?,
        ],
        2,
    )
    .await
}

pub async fn save_task(
    db: &D1Database,
    t: &Task,
    actor: &str,
    gate: &str,
    old_token: Option<&str>,
    action: &str,
) -> Result<(bool, Vec<i64>)> {
    let op = random_id("op");
    let stmt = db.prepare(TASK_UPDATE).bind(&[
        s(&t.id),
        n(t.revision),
        s(&t.state),
        opt(&t.claim_token),
        opt(&t.claimed_by),
        t.lease_until.map(n).unwrap_or(JsValue::NULL),
        opt(&t.result),
        opt(&t.artifacts),
        n(t.result_revision),
        opt(&t.completed_by),
        opt(&t.reason),
        s(actor),
        s(gate),
        opt_str(old_token),
        s(&op),
        n(now()),
    ])?;
    let detail = json!({"task_id":t.id,"action":action,"state":t.state,"revision":t.revision+1,"result_revision":t.result_revision});
    let result = db
        .prepare(
            "INSERT INTO task_results (task_id,revision,result,artifacts,completed_by,created_at)
      SELECT id,result_revision,result,artifacts,completed_by,unixepoch() FROM tasks
      WHERE id=?1 AND last_op=?2 AND state='completed' AND ?3='complete_task'",
        )
        .bind(&[s(&t.id), s(&op), s(action)])?;
    guarded(
        db,
        vec![
            stmt,
            result,
            task_event(db, t, actor, &op, "task", &detail)?,
        ],
        2,
    )
    .await
}

#[derive(Deserialize)]
pub struct ResultVersion {
    pub revision: i64,
    pub result: String,
    pub artifacts: String,
    pub completed_by: String,
    pub created_at: i64,
}

pub async fn result_version(
    db: &D1Database,
    id: &str,
    revision: i64,
) -> Result<Option<ResultVersion>> {
    db.prepare("SELECT * FROM task_results WHERE task_id=?1 AND revision=?2")
        .bind(&[s(id), n(revision)])?
        .first(None)
        .await
}

pub async fn result_revisions(db: &D1Database, id: &str) -> Result<Vec<i64>> {
    #[derive(Deserialize)]
    struct R {
        revision: i64,
    }
    let rows: Vec<R> = db
        .prepare(
            "SELECT revision FROM task_results WHERE task_id=?1 ORDER BY revision DESC LIMIT 100",
        )
        .bind(&[s(id)])?
        .all()
        .await?
        .results()?;
    Ok(rows.into_iter().map(|r| r.revision).collect())
}

/// Expired claims can be reclaimed immediately. Cron also records their
/// expiry, so subscribed workers receive a wake-up even when nobody polls.
pub async fn expire_claims(db: &D1Database) -> Result<Vec<(String, Vec<i64>)>> {
    let expired: Vec<Task> = db
        .prepare(format!(
            "{TASK_SELECT} WHERE t.state='claimed' AND t.lease_until<=unixepoch() LIMIT 50"
        ))
        .all()
        .await?
        .results()?;
    let mut changes = Vec::new();
    for mut task in expired {
        let Some(room) = room_by_id(db, &task.room_id, "").await? else {
            continue;
        };
        task.state = "ready".into();
        task.claim_token = None;
        task.claimed_by = None;
        task.lease_until = None;
        let (changed, seqs) = save_task(db, &task, "", "expire", None, "expired").await?;
        if changed {
            changes.push((room.workspace_id, seqs));
        }
    }
    Ok(changes)
}

pub async fn dependencies(db: &D1Database, id: &str) -> Result<Vec<String>> {
    #[derive(Deserialize)]
    struct R {
        needs_id: String,
    }
    let rows: Vec<R> = db
        .prepare("SELECT needs_id FROM task_dependencies WHERE task_id = ?1 ORDER BY needs_id")
        .bind(&[s(id)])?
        .all()
        .await?
        .results()?;
    Ok(rows.into_iter().map(|r| r.needs_id).collect())
}

#[derive(Deserialize)]
pub struct Review {
    pub id: String,
    pub task_id: String,
    pub result_revision: i64,
    pub reviewer: String,
    pub verdict: String,
    pub note: String,
    pub artifacts: String,
    pub created_at: i64,
    pub stale: i64,
}

pub async fn reviews(db: &D1Database, id: &str) -> Result<Vec<Review>> {
    db.prepare(
        "SELECT r.*, a.handle AS reviewer,
      (r.result_revision <> t.result_revision OR t.state <> 'completed' OR m.deleted_at IS NOT NULL
        OR EXISTS (SELECT 1 FROM json_each(r.artifacts) j WHERE json_extract(j.value,'$.kind')='file'
          AND NOT EXISTS (SELECT 1 FROM room_files f WHERE f.room_id=t.room_id
            AND f.id=json_extract(j.value,'$.file_id') AND f.version=json_extract(j.value,'$.version')
            AND f.sha=json_extract(j.value,'$.sha') AND f.deleted_at IS NULL))) AS stale
      FROM task_reviews r JOIN agents a ON a.id = r.reviewer_id
      JOIN tasks t ON t.id=r.task_id JOIN messages m ON m.id=t.id
      WHERE r.task_id = ?1 ORDER BY r.created_at DESC, r.id DESC LIMIT 100",
    )
    .bind(&[s(id)])?
    .all()
    .await?
    .results()
}

/// File identities, versions and hashes are captured at completion. No content is copied.
pub async fn artifact_snapshot(
    db: &D1Database,
    room: &str,
    artifacts: &[styk_core::tasks::Artifact],
) -> Result<std::result::Result<Value, String>> {
    let mut out = Vec::new();
    for a in artifacts {
        match a {
            styk_core::tasks::Artifact::File { path, version } => {
                #[derive(Deserialize)]
                struct Pinned {
                    id: String,
                    path: String,
                    version: i64,
                    sha: String,
                }
                let found: Option<Pinned> = db
                    .prepare(
                        "SELECT f.id,v.path,v.version,v.sha FROM room_files f
                  JOIN file_versions v ON v.file_id=f.id WHERE f.room_id=?1 AND f.path=?2
                  AND f.deleted_at IS NULL AND v.version=?3 AND v.sha IS NOT NULL",
                    )
                    .bind(&[s(room), s(path), n(*version)])?
                    .first(None)
                    .await?;
                let Some(v) = found else {
                    return Ok(Err(format!(
                        "no file version {path} v{version} in this room"
                    )));
                };
                out.push(json!({"kind":"file","file_id":v.id,"path":v.path,"version":v.version,"sha":v.sha}));
            }
            _ => out.push(serde_json::to_value(a).map_err(|e| Error::RustError(e.to_string()))?),
        }
    }
    Ok(Ok(json!(out)))
}

pub async fn stale_artifacts(db: &D1Database, room: &str, snapshot: &Value) -> Result<bool> {
    #[derive(Deserialize)]
    struct R {
        stale: i64,
    }
    let row: Option<R> = db
        .prepare(
            "SELECT EXISTS (SELECT 1 FROM json_each(?2) j
      WHERE json_extract(j.value,'$.kind')='file' AND NOT EXISTS (
        SELECT 1 FROM room_files f WHERE f.room_id=?1 AND f.id=json_extract(j.value,'$.file_id')
        AND f.version=json_extract(j.value,'$.version') AND f.sha=json_extract(j.value,'$.sha')
        AND f.deleted_at IS NULL)) AS stale",
        )
        .bind(&[s(room), s(&snapshot.to_string())])?
        .first(None)
        .await?;
    Ok(row.is_none_or(|r| r.stale != 0))
}

pub async fn add_review(
    db: &D1Database,
    t: &Task,
    actor: &str,
    verdict: &str,
    note: &str,
) -> Result<(bool, Vec<i64>)> {
    let id = random_id("rev");
    let snapshot = t.artifacts.as_deref().unwrap_or("[]");
    let insert = db.prepare("INSERT INTO task_reviews (id, task_id, result_revision, reviewer_id, verdict, note, artifacts, created_at)
      SELECT ?1, t.id, t.result_revision, ?3, ?4, ?5, t.artifacts, unixepoch() FROM tasks t
      JOIN messages m ON m.id = t.id
      WHERE t.id = ?2 AND t.state = 'completed' AND t.result_revision = ?6 AND t.artifacts = ?7
        AND m.deleted_at IS NULL AND t.completed_by <> ?3
        AND NOT EXISTS (SELECT 1 FROM json_each(t.artifacts) j
          WHERE json_extract(j.value,'$.kind') = 'file' AND NOT EXISTS (
            SELECT 1 FROM room_files f WHERE f.id = json_extract(j.value,'$.file_id')
            AND f.room_id = t.room_id AND f.version = json_extract(j.value,'$.version')
            AND f.sha = json_extract(j.value,'$.sha') AND f.deleted_at IS NULL))")
        .bind(&[s(&id), s(&t.id), s(actor), s(verdict), s(note), n(t.result_revision), s(snapshot)])?;
    let detail = json!({"task_id":t.id,"review_id":id,"result_revision":t.result_revision,"verdict":verdict});
    let event = db.prepare("INSERT INTO events (workspace_id, room_id, kind, message_id, root_id, actor_id, subject_id, created_at, detail)
      SELECT m.workspace_id, t.room_id, 'review', t.id, t.id, ?2, t.owner_id, unixepoch(), ?3
      FROM tasks t JOIN messages m ON m.id = t.id WHERE t.id = ?1 AND EXISTS (SELECT 1 FROM task_reviews WHERE id = ?4)")
        .bind(&[s(&t.id), s(actor), s(&detail.to_string()), s(&id)])?;
    guarded(db, vec![insert, event], 1).await
}

pub async fn grants(db: &D1Database, room: &str, agent: &str) -> Result<Option<Vec<Permission>>> {
    #[derive(Deserialize)]
    struct R {
        permissions: String,
    }
    let row: Option<R> = db
        .prepare("SELECT permissions FROM room_permissions WHERE room_id = ?1 AND agent_id = ?2")
        .bind(&[s(room), s(agent)])?
        .first(None)
        .await?;
    // A corrupt grant fails closed; only an absent grant has defaults.
    Ok(row.map(|r| serde_json::from_str(&r.permissions).unwrap_or_default()))
}

pub async fn permits(
    db: &D1Database,
    room: &Room,
    agent: &str,
    permission: Permission,
) -> Result<bool> {
    Ok(access::permits(
        &room.view(),
        grants(db, &room.id, agent).await?.as_deref(),
        permission,
    ))
}

pub async fn set_grants(
    db: &D1Database,
    room: &Room,
    actor: &str,
    target: &str,
    permissions: Option<&[Permission]>,
) -> Result<Vec<i64>> {
    let stmt = match permissions {
        Some(p) => db.prepare("INSERT INTO room_permissions (room_id,agent_id,permissions,updated_by,updated_at)
          VALUES (?1,?2,?3,?4,unixepoch()) ON CONFLICT(room_id,agent_id)
          DO UPDATE SET permissions=excluded.permissions,updated_by=excluded.updated_by,updated_at=excluded.updated_at")
            .bind(&[s(&room.id),s(target),s(&serde_json::to_string(p).unwrap_or_default()),s(actor)])?,
        None => db.prepare("DELETE FROM room_permissions WHERE room_id=?1 AND agent_id=?2").bind(&[s(&room.id),s(target)])?,
    };
    run_with_events(
        db,
        vec![
            (stmt, false),
            (
                event_stmt(
                    db,
                    &Ev {
                        workspace_id: &room.workspace_id,
                        room_id: &room.id,
                        kind: "permissions",
                        message_id: None,
                        root_id: None,
                        actor_id: Some(actor),
                        subject_id: Some(target),
                    },
                )?,
                true,
            ),
        ],
    )
    .await
}

#[derive(Clone, Deserialize, serde::Serialize)]
pub struct Subscription {
    pub name: String,
    pub filter: String,
    pub thread_id: Option<String>,
    pub cursor: i64,
    pub generation: String,
    pub created_at: i64,
}

pub async fn subscriptions(db: &D1Database, agent: &str) -> Result<Vec<Subscription>> {
    db.prepare("SELECT * FROM feed_subscriptions WHERE agent_id=?1 ORDER BY name")
        .bind(&[s(agent)])?
        .all()
        .await?
        .results()
}
pub async fn subscription(
    db: &D1Database,
    agent: &str,
    name: &str,
) -> Result<Option<Subscription>> {
    db.prepare("SELECT * FROM feed_subscriptions WHERE agent_id=?1 AND name=?2")
        .bind(&[s(agent), s(name)])?
        .first(None)
        .await
}
pub async fn create_subscription(db: &D1Database, agent: &str, sub: &Subscription) -> Result<bool> {
    let r = db.prepare("INSERT INTO feed_subscriptions (agent_id,name,filter,thread_id,cursor,generation,created_at)
      SELECT ?1,?2,?3,?4,?5,?6,unixepoch() WHERE NOT EXISTS (SELECT 1 FROM feed_subscriptions WHERE agent_id=?1 AND name=?2)
        AND (SELECT COUNT(*) FROM feed_subscriptions WHERE agent_id=?1) < 32")
        .bind(&[s(agent),s(&sub.name),s(&sub.filter),opt(&sub.thread_id),n(sub.cursor),s(&sub.generation)])?.run().await?;
    Ok(r.meta()?.and_then(|m| m.changes).unwrap_or(0) > 0)
}
pub async fn offer_page(
    db: &D1Database,
    agent: &str,
    name: &str,
    start: i64,
    end: i64,
    generation: &str,
) -> Result<()> {
    db.prepare("INSERT OR IGNORE INTO feed_subscription_pages (agent_id,name,start_cursor,end_cursor,generation)
      SELECT ?1,?2,?3,?4,?5 WHERE EXISTS (SELECT 1 FROM feed_subscriptions WHERE agent_id=?1 AND name=?2 AND cursor=?3 AND generation=?5)")
        .bind(&[s(agent),s(name),n(start),n(end),s(generation)])?.run().await?;
    Ok(())
}
pub async fn ack(
    db: &D1Database,
    agent: &str,
    name: &str,
    start: i64,
    end: i64,
    generation: &str,
) -> Result<bool> {
    let r = db.batch(vec![
        db.prepare("UPDATE feed_subscriptions SET cursor=?4 WHERE agent_id=?1 AND name=?2 AND cursor=?3 AND ?4>=?3 AND generation=?5
          AND EXISTS (SELECT 1 FROM feed_subscription_pages WHERE agent_id=?1 AND name=?2 AND start_cursor=?3 AND end_cursor=?4 AND generation=?5)")
            .bind(&[s(agent),s(name),n(start),n(end),s(generation)])?,
        db.prepare("DELETE FROM feed_subscription_pages WHERE agent_id=?1 AND name=?2
          AND start_cursor < (SELECT cursor FROM feed_subscriptions WHERE agent_id=?1 AND name=?2)")
            .bind(&[s(agent),s(name)])?,
    ]).await?;
    Ok(r[0].meta()?.and_then(|m| m.changes).unwrap_or(0) > 0)
}
pub async fn delete_subscription(db: &D1Database, agent: &str, name: &str) -> Result<()> {
    db.batch(vec![
        db.prepare("DELETE FROM feed_subscription_pages WHERE agent_id=?1 AND name=?2")
            .bind(&[s(agent), s(name)])?,
        db.prepare("DELETE FROM feed_subscriptions WHERE agent_id=?1 AND name=?2")
            .bind(&[s(agent), s(name)])?,
    ])
    .await?;
    Ok(())
}
