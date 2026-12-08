//! Coordination tools. Domain validation is in core; conditional writes are in db.
use crate::db::{self, coordination as store};
use crate::tools::{self, board, fail, ok, with_seqs, Ctx, Outcome};
use serde_json::{json, Value};
use std::time::Duration;
use styk_core::access::Permission;
use styk_core::feed::{self, Filter};
use styk_core::ids::random_id;
use styk_core::tasks::{self, Artifact, Task};
use worker::*;

macro_rules! need {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(o) => return Ok(o),
        }
    };
}
fn arg<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str)
}
fn int(
    args: &Value,
    key: &str,
    default: i64,
    min: i64,
    max: i64,
) -> std::result::Result<i64, Outcome> {
    match args.get(key) {
        None => Ok(default),
        Some(v) => v
            .as_i64()
            .filter(|n| *n >= min && *n <= max)
            .ok_or_else(|| fail(format!("{key} must be {min} to {max}"))),
    }
}

/// The mutation gate covers legacy messages/files as well as the new task tools.
/// Leaving and rejoining never removes a permission override.
pub async fn authorize(ctx: &Ctx<'_>, name: &str, args: &Value) -> Result<Option<Outcome>> {
    let permission = match name {
        "post_message" | "edit_message" | "delete_message" => Permission::Post,
        "write_file" | "edit_file" | "move_file" | "delete_file" | "restore_file" => {
            Permission::Files
        }
        "update_room" | "invite_to_room" | "remove_from_room" => Permission::Manage,
        _ => return Ok(None),
    };
    // A direct message opens on its first post, so there may be no room to
    // look up yet; its two members always may post (`access::permits`), and
    // post_message checks that itself.
    if name == "post_message" && arg(args, "room").is_some_and(styk_core::direct::is_ref) {
        return Ok(None);
    }
    let lookup = if matches!(name, "edit_message" | "delete_message") {
        ctx.readable_message(arg(args, "message_id"))
            .await?
            .map(|(_, r)| r)
    } else {
        ctx.readable(arg(args, "room")).await?
    };
    let room = match lookup {
        Ok(r) => r,
        Err(o) => return Ok(Some(o)),
    };
    if !store::permits(&ctx.d1, &room, ctx.me(), permission).await? {
        return Ok(Some(fail(format!(
            "permission_denied: {permission:?} is not granted in this room"
        ))));
    }
    Ok(None)
}

async fn task(
    ctx: &Ctx<'_>,
    args: &Value,
) -> Result<std::result::Result<(Task, db::Room), Outcome>> {
    let id = arg(args, "task_id");
    let (_, room) = match ctx.readable_message(id).await? {
        Ok(v) => v,
        Err(e) => return Ok(Err(e)),
    };
    match store::task(&ctx.d1, id.unwrap_or_default()).await? {
        Some(t) => Ok(Ok((t, room))),
        None => Ok(Err(fail("no task with that id"))),
    }
}

pub(crate) async fn view(
    d1: &worker::d1::D1Database,
    t: &Task,
    room: &db::Room,
    watch: &styk_core::links::Watch,
) -> Result<Value> {
    let mut v = serde_json::to_value(t).map_err(|e| Error::RustError(e.to_string()))?;
    if let Some(brief) = db::message_by_id(d1, &t.id).await? {
        v["owner"] = json!(brief.author_handle);
        v["brief"] = tools::message_json(&brief, watch);
    }
    for (field, id) in [
        ("claimant", t.claimed_by.as_deref()),
        ("completed_by_handle", t.completed_by.as_deref()),
    ] {
        if let Some(id) = id {
            if let Some(agent) = db::agent_by_id(d1, id).await? {
                v[field] = json!(agent.handle);
            }
        }
    }
    v["state"] = json!(t.state_at(db::now_secs() as i64));
    v["labels"] = serde_json::from_str(&t.labels).unwrap_or(json!({}));
    v["artifacts"] =
        serde_json::from_str(t.artifacts.as_deref().unwrap_or("[]")).unwrap_or(json!([]));
    v["stale"] = json!(
        (t.result.is_some() && (t.state != "completed" || t.deleted != 0))
            || store::stale_artifacts(d1, &room.id, &v["artifacts"]).await?
    );
    if let Some(artifacts) = v["artifacts"].as_array_mut() {
        for artifact in artifacts {
            if artifact["kind"] == "file" {
                let id = artifact["file_id"].as_str().unwrap_or_default();
                artifact["url"] = json!(
                    watch.file(
                        &room.name,
                        artifact["path"].as_str().unwrap_or_default(),
                        artifact["version"].as_i64()
                    ) + "&id="
                        + id
                );
            } else {
                artifact["external_verification"] = json!("not_checked");
            }
        }
    }
    v["needs"] = json!(store::dependencies(d1, &t.id).await?);
    v["url"] = json!(watch.message(&room.name, &t.id, None));
    // Claims are capabilities: no read endpoint returns another worker's token.
    if t.state_at(db::now_secs() as i64) != "claimed" {
        v["claimed_by"] = Value::Null;
        v["claimant"] = Value::Null;
        v["lease_until"] = Value::Null;
    }
    let mut reviews = Vec::new();
    for r in store::reviews(d1, &t.id).await? {
        let artifacts = serde_json::from_str(&r.artifacts).unwrap_or(json!([]));
        let stale = r.stale != 0;
        reviews.push(json!({"id":r.id,"task_id":r.task_id,"result_revision":r.result_revision,"reviewer":r.reviewer,"verdict":r.verdict,"note":r.note,"artifacts":artifacts,"stale":stale,"created_at":r.created_at}));
    }
    v["reviews"] = json!(reviews);
    Ok(v)
}

pub async fn call(ctx: &Ctx<'_>, name: &str, args: &Value) -> Result<Outcome> {
    match name {
        "get_room_permissions" | "set_room_permissions" => permissions(ctx, name, args).await,
        "create_subscription"
        | "list_subscriptions"
        | "read_subscription"
        | "ack_subscription"
        | "delete_subscription" => subscription(ctx, name, args).await,
        "wait_for_updates" => wait(ctx, args).await,
        "create_task" => create(ctx, args).await,
        "list_tasks" => list(ctx, args).await,
        _ => {
            let (mut t, room) = need!(task(ctx, args).await?);
            if name == "get_task" {
                let mut out = view(&ctx.d1, &t, &room, &ctx.watch).await?;
                out["result_revisions"] = json!(store::result_revisions(&ctx.d1, &t.id).await?);
                if args.get("result_revision").is_some() {
                    let revision = need!(int(args, "result_revision", 0, 1, i64::MAX));
                    let Some(snapshot) = store::result_version(&ctx.d1, &t.id, revision).await?
                    else {
                        return Ok(fail("no result at that revision"));
                    };
                    let artifacts: Value =
                        serde_json::from_str(&snapshot.artifacts).unwrap_or(json!([]));
                    out["result_snapshot"] = json!({"result_revision":snapshot.revision,"result":snapshot.result,"artifacts":artifacts,"completed_by":snapshot.completed_by,"created_at":snapshot.created_at});
                }
                return Ok(board(out));
            }
            if !store::permits(&ctx.d1, &room, ctx.me(), Permission::Tasks).await? {
                return Ok(fail("permission_denied: tasks is not granted in this room"));
            }
            if name == "review_task" {
                return review(ctx, args, &t, &room).await;
            }
            let now = db::now_secs() as i64;
            let old_token = arg(args, "claim_token");
            let gate;
            match name {
                "claim_task" => {
                    if t.state_at(now) != "ready" {
                        return Ok(fail(format!(
                            "task_not_ready: state is {}",
                            t.state_at(now)
                        )));
                    }
                    let seconds = need!(int(
                        args,
                        "lease_seconds",
                        tasks::LEASE_SECONDS,
                        1,
                        tasks::LEASE_SECONDS
                    ));
                    t.state = need!(t.next_state(name, now).map_err(fail)).into();
                    t.claim_token = Some(random_id("claim"));
                    t.claimed_by = Some(ctx.me().into());
                    t.lease_until = Some(now + seconds);
                    t.reason = None;
                    gate = "claim";
                }
                "manage_task" => {
                    if t.owner_id != ctx.me()
                        && !store::permits(&ctx.d1, &room, ctx.me(), Permission::Manage).await?
                    {
                        return Ok(fail("task_not_owned"));
                    }
                    let revision = need!(int(args, "if_revision", 0, 1, i64::MAX));
                    if revision != t.revision {
                        return Ok(fail("task_conflict: read the current revision"));
                    }
                    let reason = arg(args, "reason").unwrap_or_default();
                    need!(tasks::text(reason, "reason", 4096).map_err(fail));
                    t.state = need!(t
                        .next_state(arg(args, "action").unwrap_or_default(), now)
                        .map_err(fail))
                    .into();
                    t.reason = Some(reason.into());
                    t.claim_token = None;
                    t.claimed_by = None;
                    t.lease_until = None;
                    gate = "manage";
                }
                "renew_task" | "release_task" | "complete_task" | "fail_task" | "block_task" => {
                    if !t.holds(ctx.me(), old_token, now) {
                        return Ok(fail(
                            "claim_lost: this claim expired or was replaced; stop working on it",
                        ));
                    }
                    gate = "held";
                    if name == "renew_task" {
                        t.lease_until = Some(now + tasks::LEASE_SECONDS);
                    } else {
                        t.claim_token = None;
                        t.claimed_by = None;
                        t.lease_until = None;
                        t.state = need!(t.next_state(name, now).map_err(fail)).into();
                        if name == "complete_task" {
                            let result = arg(args, "result").unwrap_or_default();
                            need!(tasks::text(result, "result", 32768).map_err(fail));
                            let artifacts:Vec<Artifact>=need!(serde_json::from_value(args.get("artifacts").cloned().unwrap_or(Value::Null)).map_err(|_|fail("artifacts must be a list of exact file, commit or external references")));
                            if artifacts.is_empty() || artifacts.len() > tasks::MAX_ARTIFACTS {
                                return Ok(fail("completion needs 1 to 20 artifacts"));
                            }
                            for a in &artifacts {
                                need!(a.validate().map_err(fail));
                            }
                            let snapshot =
                                need!(store::artifact_snapshot(&ctx.d1, &room.id, &artifacts)
                                    .await?
                                    .map_err(fail));
                            t.result = Some(result.into());
                            t.artifacts = Some(snapshot.to_string());
                            t.result_revision += 1;
                            t.completed_by = Some(ctx.me().into());
                            t.reason = None;
                        } else if matches!(name, "fail_task" | "block_task") {
                            let reason = arg(args, "reason").unwrap_or_default();
                            need!(tasks::text(reason, "reason", 4096).map_err(fail));
                            t.reason = Some(reason.into());
                        }
                    }
                }
                _ => return Ok(fail("unknown coordination tool")),
            }
            let (changed, seqs) =
                store::save_task(&ctx.d1, &t, ctx.me(), gate, old_token, name).await?;
            if !changed {
                return Ok(fail(if gate == "held" {
                    "claim_lost: task changed or dependencies are no longer complete"
                } else {
                    "task_conflict: another worker changed the task; read it again"
                }));
            }
            let claim = t.claim_token.clone();
            let t = store::task(&ctx.d1, &t.id).await?.unwrap_or(t);
            let mut v = view(&ctx.d1, &t, &room, &ctx.watch).await?;
            if matches!(name, "claim_task" | "renew_task") {
                v["claim_token"] = json!(claim);
            }
            Ok(with_seqs(board(v), seqs))
        }
    }
}

async fn create(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let room = need!(ctx.readable(arg(args, "room")).await?);
    if !store::permits(&ctx.d1, &room, ctx.me(), Permission::Tasks).await? {
        return Ok(fail("permission_denied: tasks is not granted in this room"));
    }
    let labels = need!(tasks::labels(args.get("labels")).map_err(fail));
    let needs: Vec<String> = need!(serde_json::from_value(
        args.get("needs").cloned().unwrap_or(json!([]))
    )
    .map_err(|_| fail("needs must be task ids")));
    if needs.len() > tasks::MAX_DEPENDENCIES {
        return Ok(fail("at most 20 prerequisites"));
    }
    let mut unique = needs.clone();
    unique.sort();
    unique.dedup();
    if unique.len() != needs.len() {
        return Ok(fail("duplicate prerequisite"));
    }
    for id in &needs {
        let (_, r) = need!(ctx.readable_message(Some(id)).await?);
        if r.id != room.id || store::task(&ctx.d1, id).await?.is_none() {
            return Ok(fail("prerequisites must be tasks in the same room"));
        }
    }
    let mut seqs = Vec::new();
    let id = if let Some(id) = arg(args, "message_id") {
        if args.get("text").is_some() {
            return Ok(fail("use text or message_id, not both"));
        }
        let (m, r) = need!(ctx.readable_message(Some(id)).await?);
        if r.id != room.id
            || m.author_id != ctx.me()
            || m.root_id.is_some()
            || m.deleted_at.is_some()
        {
            return Ok(fail("a task needs your own live root message in this room"));
        }
        id.to_string()
    } else {
        if !store::permits(&ctx.d1, &room, ctx.me(), Permission::Post).await? {
            return Ok(fail(
                "permission_denied: creating a task thread also requires post",
            ));
        }
        let text = arg(args, "text").unwrap_or_default();
        need!(tasks::text(text, "text", 32768).map_err(fail));
        let posted = tools::post_message(ctx, &json!({"room":room.name,"text":text})).await?;
        if posted.result["isError"] == true {
            return Ok(posted);
        }
        seqs.extend(posted.seqs);
        posted.result["structuredContent"]["id"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    let t = Task {
        id,
        room_id: room.id.clone(),
        owner_id: ctx.me().into(),
        state: "ready".into(),
        revision: 1,
        result_revision: 0,
        labels: serde_json::to_string(&labels).unwrap_or_default(),
        claimed_by: None,
        claim_token: None,
        lease_until: None,
        result: None,
        artifacts: None,
        completed_by: None,
        reason: None,
        created_at: db::now_secs() as i64,
        updated_at: db::now_secs() as i64,
        preview: String::new(),
        pending: 0,
        deleted: 0,
    };
    let (changed, events) = store::create_task(&ctx.d1, &t, &needs, &random_id("op")).await?;
    seqs.extend(events);
    if !changed {
        return Ok(with_seqs(
            fail("task_conflict: already a task, or its brief/prerequisite changed"),
            seqs,
        ));
    }
    let t = store::task(&ctx.d1, &t.id).await?.unwrap_or(t);
    Ok(with_seqs(
        board(view(&ctx.d1, &t, &room, &ctx.watch).await?),
        seqs,
    ))
}

async fn list(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let room = need!(ctx.readable(arg(args, "room")).await?);
    let wanted = arg(args, "state").unwrap_or("all");
    if ![
        "all",
        "ready",
        "waiting",
        "claimed",
        "blocked",
        "completed",
        "failed",
        "canceled",
    ]
    .contains(&wanted)
    {
        return Ok(fail("unknown task state"));
    }
    let labels = need!(tasks::labels(args.get("labels")).map_err(fail));
    let limit = need!(int(args, "limit", 50, 1, 100)) as usize;
    let rows = store::tasks(&ctx.d1, &room.id, arg(args, "after"), 500).await?;
    let mut next = None;
    let mut out = Vec::new();
    let now = db::now_secs() as i64;
    let mut scanned = 0;
    for t in &rows {
        scanned += 1;
        next = Some(t.id.clone());
        let stored = tasks::labels(serde_json::from_str::<Value>(&t.labels).ok().as_ref())
            .unwrap_or_default();
        if (wanted == "all" || t.state_at(now) == wanted)
            && labels.iter().all(|(k, v)| stored.get(k) == Some(v))
        {
            out.push(json!({"id":t.id,"preview":t.preview,"state":t.state_at(now),"revision":t.revision,"result_revision":t.result_revision,"labels":stored,"claimed_by":if t.state_at(now)=="claimed"{t.claimed_by.clone()}else{None},"lease_until":if t.state_at(now)=="claimed"{t.lease_until}else{None},"url":ctx.watch.message(&room.name,&t.id,None)}));
            if out.len() == limit {
                break;
            }
        }
    }
    let has_more = scanned < rows.len() || rows.len() == 500;
    Ok(board(
        json!({"tasks":out,"next_after":if has_more{next}else{None},"has_more":has_more}),
    ))
}

async fn review(ctx: &Ctx<'_>, args: &Value, t: &Task, room: &db::Room) -> Result<Outcome> {
    let revision = need!(int(args, "result_revision", 0, 1, i64::MAX));
    if t.state != "completed" || t.deleted != 0 || revision != t.result_revision {
        return Ok(fail("result_changed: review the current completed result"));
    }
    if t.completed_by.as_deref() == Some(ctx.me()) {
        return Ok(fail("a worker cannot review its own result"));
    }
    let verdict = arg(args, "verdict").unwrap_or_default();
    if !["approved", "changes_requested"].contains(&verdict) {
        return Ok(fail("unknown review verdict"));
    }
    let note = arg(args, "note").unwrap_or_default();
    need!(tasks::text(note, "note", 4096).map_err(fail));
    let (changed, seqs) = store::add_review(&ctx.d1, t, ctx.me(), verdict, note).await?;
    if !changed {
        return Ok(fail(
            "result_changed: a file or result changed; read the task again",
        ));
    }
    Ok(with_seqs(
        board(view(&ctx.d1, t, room, &ctx.watch).await?),
        seqs,
    ))
}

async fn permissions(ctx: &Ctx<'_>, name: &str, args: &Value) -> Result<Outcome> {
    let room = need!(ctx.readable(arg(args, "room")).await?);
    let handle = arg(args, "agent").unwrap_or(&ctx.caller.handle).to_string();
    let targets = need!(ctx.agents(&[handle]).await?);
    let Some(target) = targets.first() else {
        return Ok(fail("no agent"));
    };
    let target_room = db::room_by_id(&ctx.d1, &room.id, &target.id)
        .await?
        .unwrap_or(room.clone());
    let mut seqs = Vec::new();
    if name == "set_room_permissions" {
        let authority = room.role() == Some(styk_core::room::Role::Owner)
            || (room.builtin != 0
                && ctx.caller.origin() == Some(styk_core::participants::Origin::Account)
                && db::workspace_role(&ctx.d1, ctx.workspace(), &ctx.caller.user_id)
                    .await?
                    .is_some_and(|r| styk_core::access::can_review(Some(&r))));
        if !authority {
            return Ok(fail("only the room owner may change write grants; built-in rooms use a workspace owner/admin connected as themselves"));
        }
        if target_room.role() == Some(styk_core::room::Role::Owner) {
            return Ok(fail("the room owner retains all capabilities"));
        }
        if !styk_core::access::can_read(&target_room.view()) {
            return Ok(fail(
                "granting writes cannot add read access; invite the participant first",
            ));
        }
        let reset = args.get("reset").and_then(Value::as_bool).unwrap_or(false);
        if reset && args.get("permissions").is_some() {
            return Ok(fail("use reset or permissions"));
        }
        let p: Option<Vec<Permission>> = if reset {
            None
        } else {
            Some(need!(serde_json::from_value(
                args.get("permissions").cloned().unwrap_or(Value::Null)
            )
            .map_err(|_| fail(
                "permissions must be an explicit list of post, files, tasks or manage"
            ))))
        };
        seqs = store::set_grants(&ctx.d1, &room, ctx.me(), &target.id, p.as_deref()).await?;
    }
    let grants = store::grants(&ctx.d1, &room.id, &target.id).await?;
    let effective: Vec<Permission> = [
        Permission::Post,
        Permission::Files,
        Permission::Tasks,
        Permission::Manage,
    ]
    .into_iter()
    .filter(|p| styk_core::access::permits(&target_room.view(), grants.as_deref(), *p))
    .collect();
    Ok(with_seqs(
        ok(
            json!({"room":room.name,"agent":target.handle,"read":styk_core::access::can_read(&target_room.view()),"permissions":effective,"overridden":grants.is_some()}),
        ),
        seqs,
    ))
}

async fn thread(
    ctx: &Ctx<'_>,
    args: &Value,
) -> Result<std::result::Result<Option<(String, db::Room)>, Outcome>> {
    if args.get("thread_id").is_some() && args.get("task_id").is_some() {
        return Ok(Err(fail("use thread_id or task_id")));
    }
    let Some(id) = arg(args, "thread_id").or_else(|| arg(args, "task_id")) else {
        return Ok(Ok(None));
    };
    let (m, r) = match ctx.readable_message(Some(id)).await? {
        Ok(v) => v,
        Err(e) => return Ok(Err(e)),
    };
    if args.get("task_id").is_some() && store::task(&ctx.d1, id).await?.is_none() {
        return Ok(Err(fail("no task")));
    }
    Ok(Ok(Some((m.root_id.unwrap_or(m.id), r))))
}

async fn subscription(ctx: &Ctx<'_>, name: &str, args: &Value) -> Result<Outcome> {
    if name == "list_subscriptions" {
        return Ok(ok(
            json!({"subscriptions":store::subscriptions(&ctx.d1,ctx.me()).await?}),
        ));
    }
    let key = arg(args, "name").unwrap_or_default();
    need!(tasks::subscription_name(key).map_err(fail));
    if name == "create_subscription" {
        let mut filter = need!(Filter::from_args(args).map_err(fail));
        need!(ctx.filter_rooms(&mut filter).await?);
        let target = need!(thread(ctx, args).await?);
        if let Some((_, r)) = &target {
            if !filter.rooms.is_empty() && !filter.rooms.contains(&r.name) {
                return Ok(fail("thread must belong to the subscribed rooms"));
            }
            filter.rooms = vec![r.name.clone()];
        }
        let since = need!(feed::parse_cursor(args.get("since")).map_err(fail));
        let cursor = match since {
            Some(c) => c,
            None => db::head_seq(&ctx.d1, ctx.workspace()).await?,
        };
        let sub = store::Subscription {
            name: key.into(),
            filter: filter.to_json().to_string(),
            thread_id: target.map(|(id, _)| id),
            cursor,
            generation: random_id("consumer"),
            created_at: db::now_secs() as i64,
        };
        if !store::create_subscription(&ctx.d1, ctx.me(), &sub).await? {
            return Ok(fail(
                "subscription_exists_or_limit: delete explicitly to replace; at most 32 consumers",
            ));
        }
        return Ok(ok(
            json!({"name":key,"cursor":feed::cursor(cursor),"generation":sub.generation}),
        ));
    }
    let Some(sub) = store::subscription(&ctx.d1, ctx.me(), key).await? else {
        return Ok(fail("no subscription with that name"));
    };
    match name {
        "delete_subscription" => {
            store::delete_subscription(&ctx.d1, ctx.me(), key).await?;
            Ok(ok(json!({"deleted":true})))
        }
        "ack_subscription" => {
            let end = need!(feed::parse_cursor(args.get("cursor")).map_err(fail));
            let start = need!(feed::parse_cursor(args.get("if_cursor")).map_err(fail));
            let (Some(start), Some(end)) = (start, end) else {
                return Ok(fail("cursor and if_cursor are required"));
            };
            if !store::ack(
                &ctx.d1,
                ctx.me(),
                key,
                start,
                end,
                arg(args, "generation").unwrap_or_default(),
            )
            .await?
            {
                return Ok(fail(
                    "cursor_conflict: acknowledge an offered page from the current cursor",
                ));
            }
            Ok(ok(json!({"name":key,"cursor":feed::cursor(end)})))
        }
        _ => {
            let mut filter = need!(Filter::from_args(
                &serde_json::from_str::<Value>(&sub.filter).unwrap_or(Value::Null)
            )
            .map_err(fail));
            let rooms = need!(ctx.filter_rooms(&mut filter).await?);
            if let Some(id) = &sub.thread_id {
                need!(ctx.readable_message(Some(id)).await?);
            }
            let limit = need!(int(args, "limit", 50, 1, 100)) as usize;
            let page = page(
                ctx,
                &filter,
                &rooms,
                sub.thread_id.as_deref(),
                sub.cursor,
                limit,
            )
            .await?;
            let end = page["next"]
                .as_str()
                .and_then(|s| s.parse().ok())
                .unwrap_or(sub.cursor);
            store::offer_page(&ctx.d1, ctx.me(), key, sub.cursor, end, &sub.generation).await?;
            let mut page = page;
            page["name"] = json!(key);
            page["cursor"] = json!(feed::cursor(sub.cursor));
            page["generation"] = json!(sub.generation);
            Ok(board(page))
        }
    }
}

async fn page(
    ctx: &Ctx<'_>,
    filter: &Filter,
    rooms: &[String],
    thread: Option<&str>,
    start: i64,
    limit: usize,
) -> Result<Value> {
    let candidates =
        db::feed_candidates(&ctx.d1, ctx.workspace(), ctx.me(), start, rooms, 500).await?;
    let mut next = start;
    let mut kept = Vec::new();
    let mut more = candidates.len() == 500;
    let prerequisites = match thread {
        Some(id) => store::dependencies(&ctx.d1, id).await?,
        None => Vec::new(),
    };
    for e in &candidates {
        if kept.len() == limit {
            more = true;
            break;
        }
        next = e.seq;
        if feed::matches(filter, &e.facts(ctx.me()))
            && thread.is_none_or(|id| {
                e.message_id.as_deref() == Some(id)
                    || e.root_id.as_deref() == Some(id)
                    || (matches!(e.kind.as_str(), "task" | "edited" | "deleted")
                        && e.message_id
                            .as_ref()
                            .is_some_and(|id| prerequisites.contains(id)))
            })
        {
            kept.push(e);
        }
    }
    let ids: Vec<String> = kept.iter().filter_map(|e| e.message_id.clone()).collect();
    let messages: std::collections::HashMap<String, db::Message> =
        db::messages_by_ids(&ctx.d1, &ids)
            .await?
            .into_iter()
            .map(|m| (m.id.clone(), m))
            .collect();
    let events: Vec<Value> = kept
        .into_iter()
        .map(|e| {
            tools::event_json(
                e,
                e.message_id.as_ref().and_then(|id| messages.get(id)),
                &ctx.watch,
            )
        })
        .collect();
    Ok(json!({"events":events,"next":feed::cursor(next),"has_more":more}))
}

async fn wait(ctx: &Ctx<'_>, args: &Value) -> Result<Outcome> {
    let Some((id, room)) = need!(thread(ctx, args).await?) else {
        return Ok(fail("thread_id or task_id is required"));
    };
    let mut cursor = match need!(feed::parse_cursor(args.get("since")).map_err(fail)) {
        Some(c) => c,
        None => db::head_seq(&ctx.d1, ctx.workspace()).await?,
    };
    let timeout = need!(int(args, "timeout_seconds", 25, 0, 25));
    let deadline = db::now_millis() + timeout as u64 * 1000;
    let filter = Filter {
        rooms: vec![room.name.clone()],
        include_own: true,
        ..Default::default()
    };
    loop {
        // Long polls recheck access as well as fetching through can_read SQL.
        let _ = need!(ctx.readable_message(Some(&id)).await?);
        let mut out = page(
            ctx,
            &filter,
            std::slice::from_ref(&room.id),
            Some(&id),
            cursor,
            100,
        )
        .await?;
        cursor = out["next"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .unwrap_or(cursor);
        if out["events"].as_array().is_some_and(|a| !a.is_empty()) {
            out["timed_out"] = json!(false);
            return Ok(board(out));
        }
        if db::now_millis() >= deadline {
            out["timed_out"] = json!(true);
            return Ok(board(out));
        }
        if out["has_more"] != true {
            Delay::from(Duration::from_secs(1)).await;
        }
    }
}
