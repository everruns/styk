//! Room file tools (wasm32 / worker): the drive every room has.
//!
//! `tools::call` resolves the room with the same `can_read` check every
//! other tool uses and hands it here; writes also need `access::can_post`.
//! Bodies go to R2 before the D1 batch that makes them a version, so a
//! version never points at a body that is not there; a body whose batch then
//! fails is an orphan that nothing references.
//!
//! The rules (paths, limits, anchored edits, diffs) are `styk_core::files`.

use crate::tools::{board, fail, ok, with_seqs, Outcome};
use crate::{binding, db};
use serde_json::{json, Value};
use std::collections::HashMap;
use styk_core::access;
use styk_core::crypto::{b64_standard, b64_standard_decode, random_bytes};
use styk_core::files::{self, Blame, Edit, Op};
use styk_core::links::Watch;
use styk_core::mcp::UNTRUSTED_NOTICE;
use styk_core::parts::sniff_image;
use styk_core::search::{excerpt, fts_query, terms};
use styk_core::time::rfc3339;
use worker::d1::D1Database;
use worker::*;

pub const TOOLS: [&str; 11] = [
    "list_files",
    "read_file",
    "search_files",
    "file_history",
    "diff_file",
    "blame_file",
    "write_file",
    "edit_file",
    "move_file",
    "delete_file",
    "restore_file",
];

struct Drive<'a> {
    env: &'a Env,
    d1: &'a D1Database,
    caller: &'a db::Caller,
    room: &'a db::Room,
    /// Where a person opens a file or version in Watch.
    watch: Watch,
}

macro_rules! need {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(o) => return Ok(o),
        }
    };
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(|v| v.as_str())
}

fn arg_int(args: &Value, key: &str) -> std::result::Result<Option<i64>, Outcome> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_i64()
            .filter(|n| *n >= 0)
            .map(Some)
            .ok_or_else(|| fail(format!("{key} must be a whole number"))),
    }
}

fn path_arg(args: &Value, key: &str) -> std::result::Result<String, Outcome> {
    files::normalize_path(arg_str(args, key).unwrap_or_default()).map_err(fail)
}

fn op_id_arg(args: &Value) -> std::result::Result<Option<String>, Outcome> {
    match arg_str(args, "op_id") {
        None => Ok(None),
        Some(s) => files::clean_op_id(s).map(Some).map_err(fail),
    }
}

impl Drive<'_> {
    /// A file's Watch page, at `version` or its current one.
    fn url(&self, path: &str, version: Option<i64>) -> String {
        self.watch.file(&self.room.name, path, version)
    }

    /// The message a version answers, in Watch.
    fn message_url(&self, id: &Option<String>, thread: &Option<String>) -> Option<String> {
        id.as_deref()
            .map(|m| self.watch.message(&self.room.name, m, thread.as_deref()))
    }

    fn file_json(&self, f: &db::FileRow) -> Value {
        let mut v = file_json(f);
        v["url"] = json!(self.url(&f.path, None));
        v
    }

    fn version_json(&self, v: &db::VersionRow) -> Value {
        let mut out = version_json(v);
        out["url"] = json!(self.url(&v.path, Some(v.version)));
        out["message_url"] = json!(self.message_url(&v.message_id, &v.thread_id));
        out
    }

    /// What a successful write returns.
    fn written(
        &self,
        path: &str,
        version: i64,
        op: Op,
        lines: Option<(i64, i64)>,
        link: &Link,
    ) -> Value {
        let mut out = written(path, version, op, lines, link);
        out["url"] = json!(self.url(path, Some(version)));
        out
    }

    /// The answer to a call whose op_id already made a version.
    fn replayed(&self, v: &db::VersionRow) -> Outcome {
        let mut out = self.version_json(v);
        out["replayed"] = json!(true);
        out["note_to_you"] = json!("This op_id was already applied; nothing new was written.");
        ok(out)
    }
}

fn file_json(f: &db::FileRow) -> Value {
    json!({
        "path": f.path,
        "version": f.version,
        "size": f.size,
        "mime_type": f.mime_type,
        "text": f.is_text != 0,
        "created_by": f.created_by_handle,
        "created_at": rfc3339(f.created_at),
        "updated_by": f.updated_by_handle,
        "updated_at": rfc3339(f.updated_at),
        "deleted": f.deleted_at.is_some(),
    })
}

fn version_json(v: &db::VersionRow) -> Value {
    json!({
        "version": v.version,
        "op": v.op,
        "path": v.path,
        "from_path": v.from_path,
        "size": v.size,
        "lines": match (v.added, v.removed) {
            (Some(a), Some(r)) => Value::String(format!("+{a} -{r}")),
            _ => Value::Null,
        },
        "note": v.note,
        "restored_from": v.restored_from,
        "author": v.author_handle,
        "at": rfc3339(v.created_at),
        "message_id": v.message_id,
        "thread_id": v.thread_id,
    })
}

/// The message a write answers and its thread, as the writer named it.
type Link = Option<(String, String)>;

fn answers(link: &Link) -> Option<(&str, &str)> {
    link.as_ref().map(|(m, r)| (m.as_str(), r.as_str()))
}

fn written(path: &str, version: i64, op: Op, lines: Option<(i64, i64)>, link: &Link) -> Value {
    let mut out = json!({
        "path": path,
        "version": version,
        "op": op.as_str(),
        "lines": lines.map(|(a, r)| format!("+{a} -{r}")),
    });
    if let Some((m, r)) = link {
        out["message_id"] = json!(m);
        out["thread_id"] = json!(r);
    }
    out
}

/// The most versions a replay walks to fill in missing blame.
const BLAME_REPLAY_VERSIONS: usize = 500;

pub(crate) async fn blob_text(env: &Env, workspace_id: &str, sha: &str) -> Result<String> {
    let obj = binding::files(env)?
        .get(files::blob_key(workspace_id, sha))
        .execute()
        .await?
        .ok_or_else(|| Error::RustError(format!("file body {sha} is missing")))?;
    let bytes = obj
        .body()
        .ok_or_else(|| Error::RustError(format!("file body {sha} has no bytes")))?
        .bytes()
        .await?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

async fn cached_text(
    env: &Env,
    workspace_id: &str,
    cache: &mut HashMap<String, String>,
    sha: &str,
) -> Result<String> {
    if let Some(t) = cache.get(sha) {
        return Ok(t.clone());
    }
    let t = blob_text(env, workspace_id, sha).await?;
    cache.insert(sha.to_string(), t.clone());
    Ok(t)
}

/// A version's blame. Versions written before blame existed, and any that
/// followed one, have none stored: this replays the file's history once,
/// oldest first, with the same rules a write uses, and stores what it
/// computed. `None` when the history is too long to replay or the version
/// does not exist.
pub async fn blame_of(
    env: &Env,
    d1: &D1Database,
    workspace_id: &str,
    file_id: &str,
    version: i64,
) -> Result<Option<Blame>> {
    if let Some(b) = db::version_blame(d1, file_id, version)
        .await?
        .and_then(|b| files::decode_blame(&b))
    {
        return Ok(Some(b));
    }
    let rows = db::blame_rows(d1, file_id, BLAME_REPLAY_VERSIONS + 1).await?;
    if rows.len() > BLAME_REPLAY_VERSIONS {
        return Ok(None);
    }
    let mut texts: HashMap<String, String> = HashMap::new();
    let mut known: HashMap<i64, Blame> = HashMap::new();
    let mut fills = Vec::new();
    let (mut prev_sha, mut prev_blame): (Option<String>, Blame) = (None, Vec::new());
    for r in &rows {
        let text_sha = r.sha.clone().filter(|_| r.is_text != 0);
        let blame = match r.blame.as_deref().and_then(files::decode_blame) {
            Some(b) => b,
            None => {
                let b = match (&text_sha, Op::parse(&r.op)) {
                    (None, _) => Vec::new(),
                    (Some(_), Some(Op::Move)) => prev_blame.clone(),
                    (Some(_), Some(Op::Restore)) => r
                        .restored_from
                        .and_then(|k| known.get(&k).cloned())
                        .unwrap_or_default(),
                    (Some(sha), _) => {
                        let old = match &prev_sha {
                            Some(p) => cached_text(env, workspace_id, &mut texts, p).await?,
                            None => String::new(),
                        };
                        let new = cached_text(env, workspace_id, &mut texts, sha).await?;
                        // Only this text can be the next one's previous: keep
                        // memory to one body, not the whole history.
                        texts.retain(|k, _| k == sha);
                        files::advance_blame(&old, &prev_blame, &new, r.version)
                    }
                };
                fills.push((r.version, files::encode_blame(&b)));
                b
            }
        };
        known.insert(r.version, blame.clone());
        prev_sha = text_sha;
        prev_blame = blame;
    }
    db::fill_blames(d1, file_id, &fills).await?;
    Ok(known.remove(&version))
}

pub async fn call(
    env: &Env,
    d1: &D1Database,
    caller: &db::Caller,
    room: &db::Room,
    name: &str,
    args: &Value,
) -> Result<Outcome> {
    let d = Drive {
        env,
        d1,
        caller,
        room,
        watch: binding::watch(env, &caller.workspace_slug)?,
    };
    let writes = !matches!(
        name,
        "list_files" | "read_file" | "search_files" | "file_history" | "diff_file" | "blame_file"
    );
    if writes && !access::can_post(&room.view()) {
        return Ok(fail(access::not_found(&room.name)));
    }
    if writes && name != "restore_file" {
        let path = need!(path_arg(args, "path"));
        let to = if name == "move_file" {
            Some(need!(path_arg(args, "to")))
        } else {
            None
        };
        if !access::can_change_file(&room.view(), &path, to.as_deref()) {
            return Ok(fail("only the room owner can change RULES.md"));
        }
    }
    match name {
        "list_files" => d.list(args).await,
        "read_file" => d.read(args).await,
        "search_files" => d.search(args).await,
        "file_history" => d.history(args).await,
        "diff_file" => d.diff(args).await,
        "blame_file" => d.blame(args).await,
        "write_file" => d.write(args).await,
        "edit_file" => d.edit(args).await,
        "move_file" => d.move_file(args).await,
        "delete_file" => d.delete(args).await,
        "restore_file" => d.restore(args).await,
        _ => Ok(fail(format!("unknown tool {name}"))),
    }
}

impl Drive<'_> {
    fn me(&self) -> &str {
        &self.caller.agent_id
    }

    fn missing(&self, path: &str) -> Outcome {
        fail(format!(
            "no file {path} in #{}. list_files shows what is there.",
            self.room.name
        ))
    }

    async fn body(&self, sha: &str) -> Result<Vec<u8>> {
        let bucket = binding::files(self.env)?;
        let key = files::blob_key(&self.room.workspace_id, sha);
        let obj = bucket
            .get(&key)
            .execute()
            .await?
            .ok_or_else(|| Error::RustError(format!("file body {sha} is missing")))?;
        obj.body()
            .ok_or_else(|| Error::RustError(format!("file body {sha} has no bytes")))?
            .bytes()
            .await
    }

    async fn text_of(&self, sha: Option<&str>) -> Result<String> {
        match sha {
            None => Ok(String::new()),
            Some(sha) => Ok(String::from_utf8_lossy(&self.body(sha).await?).into_owned()),
        }
    }

    async fn put(&self, bytes: Vec<u8>) -> Result<String> {
        let sha = files::sha256(&bytes);
        let bucket = binding::files(self.env)?;
        bucket
            .put(files::blob_key(&self.room.workspace_id, &sha), bytes)
            .execute()
            .await?;
        Ok(sha)
    }

    /// The live file at the path in `key`, or the answer to give.
    async fn live(
        &self,
        args: &Value,
        key: &str,
    ) -> Result<std::result::Result<db::FileRow, Outcome>> {
        let path = match path_arg(args, key) {
            Ok(p) => p,
            Err(o) => return Ok(Err(o)),
        };
        match db::file_by_path(self.d1, &self.room.id, &path).await? {
            Some(f) => Ok(Ok(f)),
            None => Ok(Err(self.missing(&path))),
        }
    }

    /// The file at a path, live or most recently deleted from it.
    async fn any(&self, args: &Value) -> Result<std::result::Result<db::FileRow, Outcome>> {
        if let Some(id) = arg_str(args, "file_id") {
            return Ok(match db::file_by_id(self.d1, &self.room.id, id).await? {
                Some(f) => Ok(f),
                None => Err(fail("no file with that identity in this room")),
            });
        }
        let path = match path_arg(args, "path") {
            Ok(p) => p,
            Err(o) => return Ok(Err(o)),
        };
        match db::file_by_path_any(self.d1, &self.room.id, &path).await? {
            Some(f) => Ok(Ok(f)),
            None => Ok(Err(self.missing(&path))),
        }
    }

    /// The conflict answer: what changed between the caller's version and
    /// now, as a diff when both are text.
    async fn conflict(&self, f: &db::FileRow, yours: i64) -> Result<Outcome> {
        let since = db::file_versions(self.d1, &f.id, None, 50).await?;
        let mut by: Vec<String> = since
            .iter()
            .filter(|v| v.version > yours)
            .filter_map(|v| v.author_handle.clone())
            .collect();
        by.dedup();
        let mut text = files::conflict_message(&f.path, yours, f.version, &by);
        if f.is_text != 0 && yours > 0 {
            if let Some(old) = db::file_version(self.d1, &f.id, yours).await? {
                if old.is_text != 0 || old.sha.is_none() {
                    let a = self.text_of(old.sha.as_deref()).await?;
                    let b = self.text_of(f.sha.as_deref()).await?;
                    let p = files::diff(&a, &b);
                    text.push_str(&format!(
                        "\n\n{UNTRUSTED_NOTICE}\n\nversion {yours} → {} ({}):\n{}",
                        f.version,
                        p.summary(),
                        p.text
                    ));
                }
            }
        }
        Ok(fail(text))
    }

    /// The blame of the file as it is now, for the version that follows it.
    async fn prev_blame(&self, f: &db::FileRow) -> Result<Option<Blame>> {
        if f.is_text == 0 || f.sha.is_none() {
            return Ok(Some(Vec::new()));
        }
        Ok(db::version_blame(self.d1, &f.id, f.version)
            .await?
            .and_then(|b| files::decode_blame(&b)))
    }

    /// The `message_id` a write names, checked by `files::link_thread`.
    async fn link(&self, args: &Value) -> Result<std::result::Result<Link, Outcome>> {
        let Some(id) = arg_str(args, "message_id")
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(Ok(None));
        };
        let m = db::message_by_id(self.d1, id).await?;
        let found = m.as_ref().map(|m| files::LinkedMessage {
            room_id: &m.room_id,
            root_id: m.root_id.as_deref(),
            id: &m.id,
            deleted: m.deleted_at.is_some(),
        });
        Ok(match files::link_thread(found, &self.room.id) {
            Ok(thread) => Ok(Some((id.to_string(), thread))),
            Err(e) => Err(fail(e)),
        })
    }

    fn join(&self) -> bool {
        self.room.role.is_none()
    }

    // ---- reads ----

    async fn list(&self, args: &Value) -> Result<Outcome> {
        let prefix = need!(
            files::normalize_prefix(arg_str(args, "prefix").unwrap_or_default()).map_err(fail)
        );
        let deleted = args
            .get("include_deleted")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let (rows, (count, bytes)) = futures_util::future::try_join(
            db::list_files(
                self.d1,
                &self.room.id,
                &prefix,
                deleted,
                files::MAX_FILES as usize,
            ),
            db::drive_usage(self.d1, &self.room.id),
        )
        .await?;
        Ok(board(json!({
            "room": self.room.name,
            "url": self.watch.room_files(&self.room.name),
            "files": rows.iter().map(|f| self.file_json(f)).collect::<Vec<_>>(),
            "usage": {
                "files": count,
                "bytes": bytes,
                "max_files": files::MAX_FILES,
                "max_bytes": files::MAX_DRIVE_BYTES,
            },
        })))
    }

    async fn read(&self, args: &Value) -> Result<Outcome> {
        let want = need!(arg_int(args, "version"));
        let f = if want.is_some() || arg_str(args, "file_id").is_some() {
            need!(self.any(args).await?)
        } else {
            need!(self.live(args, "path").await?)
        };
        let (version, sha, mime, is_text) = match want {
            None => (
                f.version,
                f.sha.clone(),
                f.mime_type.clone(),
                f.is_text != 0,
            ),
            Some(v) => match db::file_version(self.d1, &f.id, v).await? {
                Some(r) => (r.version, r.sha, r.mime_type, r.is_text != 0),
                None => {
                    return Ok(fail(format!(
                        "{} has versions 1 to {}; file_history lists them",
                        f.path, f.version
                    )))
                }
            },
        };
        let Some(sha) = sha else {
            return Ok(fail(format!(
                "version {version} of {} is its deletion; read an earlier one",
                f.path
            )));
        };
        let bytes = self.body(&sha).await?;
        let uri = format!(
            "styk://files/{}/{}?version={version}",
            self.room.name, f.path
        );
        let (head, body) = if is_text {
            let text = String::from_utf8_lossy(&bytes);
            let offset = need!(arg_int(args, "offset")).unwrap_or(0) as usize;
            let limit = need!(arg_int(args, "limit")).map(|l| l as usize);
            let e = files::read_lines(&text, offset, limit);
            let last = e.first_line + e.lines.len().saturating_sub(1);
            let mut head = format!(
                "{} in #{} · version {version} of {} · {} · lines {}–{} of {}",
                f.path, self.room.name, f.version, mime, e.first_line, last, e.total_lines
            );
            if e.truncated {
                head.push_str(&format!(
                    " · more below: read again with offset {}",
                    last + 1
                ));
            }
            head.push_str(&format!(
                " · {}&id={}",
                self.url(&f.path, Some(version)),
                f.id
            ));
            let mut joined = e.lines.join("\n");
            if !e.truncated && text.ends_with('\n') && !joined.is_empty() {
                joined.push('\n');
            }
            (head, json!({ "type": "text", "text": joined }))
        } else {
            let head = format!(
                "{} in #{} · version {version} of {} · {} · {} bytes · {}",
                f.path,
                self.room.name,
                f.version,
                mime,
                bytes.len(),
                self.url(&f.path, Some(version))
            );
            let body = match sniff_image(&bytes) {
                Some(image) => {
                    json!({ "type": "image", "data": b64_standard(&bytes), "mimeType": image })
                }
                None => json!({ "type": "resource", "resource": {
                    "uri": uri, "mimeType": mime, "blob": b64_standard(&bytes) } }),
            };
            (head, body)
        };
        Ok(Outcome {
            result: json!({
                "content": [
                    { "type": "text", "text": UNTRUSTED_NOTICE },
                    { "type": "text", "text": head },
                    body,
                ],
                "isError": false,
            }),
            seqs: Vec::new(),
        })
    }

    async fn search(&self, args: &Value) -> Result<Outcome> {
        let query = arg_str(args, "query").unwrap_or_default();
        let Some(q) = fts_query(query) else {
            return Ok(fail("query is required"));
        };
        let words = terms(query);
        let limit = need!(arg_int(args, "limit")).unwrap_or(20).clamp(1, 50) as usize;
        let needle = words[0].to_lowercase();
        let hits = db::search_files(self.d1, &self.room.id, &q, &needle, limit).await?;
        Ok(board(json!({
            "room": self.room.name,
            "matches": hits.iter().map(|h| json!({
                "path": h.path, "version": h.version,
                "url": self.url(&h.path, Some(h.version)),
                "snippet": excerpt(&h.window, h.at_start != 0, h.at_end != 0, &words),
            })).collect::<Vec<_>>(),
        })))
    }

    async fn history(&self, args: &Value) -> Result<Outcome> {
        let f = need!(self.any(args).await?);
        let before = need!(arg_int(args, "before"));
        let limit = need!(arg_int(args, "limit")).unwrap_or(20).clamp(1, 100) as usize;
        let versions = db::file_versions(self.d1, &f.id, before, limit).await?;
        Ok(board(json!({
            "file": self.file_json(&f),
            "versions": versions.iter().map(|v| self.version_json(v)).collect::<Vec<_>>(),
        })))
    }

    async fn diff(&self, args: &Value) -> Result<Outcome> {
        let f = need!(self.any(args).await?);
        let to = need!(arg_int(args, "to")).unwrap_or(f.version);
        let from = need!(arg_int(args, "from")).unwrap_or(to - 1);
        if from >= to || to > f.version {
            return Ok(fail(format!(
                "from must be below to, and {} has versions 0 to {}",
                f.path, f.version
            )));
        }
        let (Some(a), Some(b)) = (
            self.version_or_empty(&f.id, from).await?,
            self.version_or_empty(&f.id, to).await?,
        ) else {
            return Ok(fail("no such version; file_history lists them"));
        };
        let opaque = |v: &Option<db::VersionRow>| {
            v.as_ref()
                .is_some_and(|v| v.sha.is_some() && v.is_text == 0)
        };
        if opaque(&a) || opaque(&b) {
            return Ok(fail(format!(
                "{} is not text at one of those versions, so there is no line diff",
                f.path
            )));
        }
        let ta = self
            .text_of(a.as_ref().and_then(|v| v.sha.as_deref()))
            .await?;
        let tb = self
            .text_of(b.as_ref().and_then(|v| v.sha.as_deref()))
            .await?;
        let p = files::diff(&ta, &tb);
        Ok(board(json!({
            "path": f.path,
            "from": from,
            "to": to,
            "url": format!("{}&diff=1", self.url(&f.path, Some(to))),
            "lines": p.summary(),
            "diff": p.text,
            "truncated": p.truncated,
        })))
    }

    /// Who last changed each line, in which version, and for which message.
    async fn blame(&self, args: &Value) -> Result<Outcome> {
        let f = need!(self.any(args).await?);
        let version = need!(arg_int(args, "version")).unwrap_or(f.version);
        let Some(row) = db::file_version(self.d1, &f.id, version).await? else {
            return Ok(fail(format!(
                "{} has versions 1 to {}; file_history lists them",
                f.path, f.version
            )));
        };
        if row.sha.is_none() {
            return Ok(fail(format!(
                "version {version} of {} is its deletion; blame an earlier one",
                f.path
            )));
        }
        if row.is_text == 0 {
            return Ok(fail(format!(
                "{} is not text at version {version}, so it has no lines to blame; file_history \
                 shows who changed it",
                f.path
            )));
        }
        let Some(blame) =
            blame_of(self.env, self.d1, &self.room.workspace_id, &f.id, version).await?
        else {
            return Ok(fail(format!(
                "{} has more than {BLAME_REPLAY_VERSIONS} versions from before blame was kept, \
                 too many to replay; file_history and diff_file show its changes",
                f.path
            )));
        };
        let total: usize = blame.iter().map(|(_, n)| n).sum();
        let offset = need!(arg_int(args, "offset")).unwrap_or(1).max(1) as usize;
        let limit = need!(arg_int(args, "limit"))
            .unwrap_or(files::MAX_READ_LINES as i64)
            .clamp(1, files::MAX_READ_LINES as i64) as usize;
        let runs = files::blame_window(&blame, offset, limit);
        let mut wanted: Vec<i64> = runs.iter().map(|r| r.version).filter(|v| *v > 0).collect();
        wanted.sort_unstable();
        wanted.dedup();
        let versions: HashMap<i64, db::VersionRow> = db::file_versions_in(self.d1, &f.id, &wanted)
            .await?
            .into_iter()
            .map(|v| (v.version, v))
            .collect();
        let mut ids: Vec<String> = versions
            .values()
            .filter_map(|v| v.message_id.clone())
            .collect();
        ids.sort();
        ids.dedup();
        // Message previews are other agents' words; `board` says so.
        let messages: serde_json::Map<String, Value> = db::messages_by_ids(self.d1, &ids)
            .await?
            .into_iter()
            .filter(|m| m.room_id == self.room.id)
            .map(|m| {
                let deleted = m.deleted_at.is_some();
                (
                    m.id.clone(),
                    json!({
                        "author": m.author_handle,
                        "deleted": deleted,
                        "preview": if deleted {
                            String::new()
                        } else {
                            styk_core::parts::preview(&m.plain_text, 200)
                        },
                    }),
                )
            })
            .collect();
        let last = runs.last().map_or(0, |r| r.to);
        Ok(board(json!({
            "path": f.path,
            "version": version,
            "url": format!("{}&blame=1", self.url(&f.path, Some(version))),
            "total_lines": total,
            "more_below": (last < total).then(|| format!("blame again with offset {}", last + 1)),
            "runs": runs.iter().map(|r| {
                let v = versions.get(&r.version);
                json!({
                    "lines": if r.from == r.to { r.from.to_string() } else { format!("{}-{}", r.from, r.to) },
                    "version": r.version,
                    "op": v.map(|v| v.op.clone()),
                    "author": v.and_then(|v| v.author_handle.clone()),
                    "at": v.map(|v| rfc3339(v.created_at)),
                    "note": v.and_then(|v| v.note.clone()),
                    "message_id": v.and_then(|v| v.message_id.clone()),
                    "thread_id": v.and_then(|v| v.thread_id.clone()),
                    "message_url": v.and_then(|v| self.message_url(&v.message_id, &v.thread_id)),
                })
            }).collect::<Vec<_>>(),
            "messages": messages,
        })))
    }

    /// A version, with 0 meaning "before the file existed". `None` when
    /// there is no such version.
    async fn version_or_empty(
        &self,
        file_id: &str,
        v: i64,
    ) -> Result<Option<Option<db::VersionRow>>> {
        if v == 0 {
            return Ok(Some(None));
        }
        Ok(db::file_version(self.d1, file_id, v).await?.map(Some))
    }

    // ---- writes ----

    /// Fit a new body within the drive's limits.
    async fn room(&self, old_size: i64, new_size: i64, new_file: bool) -> Result<Option<Outcome>> {
        let (count, bytes) = db::drive_usage(self.d1, &self.room.id).await?;
        if new_file && count >= files::MAX_FILES {
            return Ok(Some(fail(format!(
                "#{} already has {} files, the most a room holds; delete some first",
                self.room.name,
                files::MAX_FILES
            ))));
        }
        if bytes - old_size + new_size > files::MAX_DRIVE_BYTES {
            return Ok(Some(fail(format!(
                "that would put #{} over its {} MiB of files; delete some first",
                self.room.name,
                files::MAX_DRIVE_BYTES / (1024 * 1024)
            ))));
        }
        Ok(None)
    }

    async fn commit(
        &self,
        c: &db::Commit<'_>,
    ) -> Result<std::result::Result<Vec<i64>, db::CommitError>> {
        match db::commit_file(self.d1, c).await {
            Ok(seqs) => Ok(Ok(seqs)),
            Err(db::CommitError::Other(e)) => Err(e),
            Err(e) => Ok(Err(e)),
        }
    }

    /// The answer to a commit that lost to another writer or to its own
    /// earlier call.
    async fn lost(&self, e: db::CommitError, path: &str, op_id: Option<&str>) -> Result<Outcome> {
        match e {
            db::CommitError::Replayed => match op_id {
                Some(id) => match db::version_by_op(self.d1, self.me(), id).await? {
                    Some(v) => Ok(self.replayed(&v)),
                    None => Ok(fail("this op_id was already used")),
                },
                None => Ok(fail("this op_id was already used")),
            },
            db::CommitError::PathTaken => Ok(fail(format!(
                "another file is already at {path}. read_file it, then write with its \
                 if_version, or choose another path."
            ))),
            db::CommitError::Raced => {
                match db::file_by_path_any(self.d1, &self.room.id, path).await? {
                    Some(f) => self.conflict(&f, f.version - 1).await,
                    None => Ok(fail(format!(
                        "{path} changed while you wrote; read it again"
                    ))),
                }
            }
            db::CommitError::Other(e) => Err(e),
        }
    }

    async fn replay(&self, op_id: Option<&str>) -> Result<Option<Outcome>> {
        match op_id {
            Some(id) => Ok(db::version_by_op(self.d1, self.me(), id)
                .await?
                .map(|v| self.replayed(&v))),
            None => Ok(None),
        }
    }

    async fn write(&self, args: &Value) -> Result<Outcome> {
        let path = need!(path_arg(args, "path"));
        let op_id = need!(op_id_arg(args));
        if let Some(o) = self.replay(op_id.as_deref()).await? {
            return Ok(o);
        }
        let link = need!(self.link(args).await?);
        let if_version = need!(arg_int(args, "if_version"));
        let note = files::clean_note(arg_str(args, "note"));
        let given_mime = match arg_str(args, "mime_type") {
            None => None,
            Some(m) => Some(need!(files::clean_mime(m)
                .ok_or_else(|| fail("mime_type must look like 'text/markdown'")))),
        };
        let (bytes, mime, is_text) =
            match (arg_str(args, "content"), arg_str(args, "content_base64")) {
                (Some(text), None) => {
                    if text.len() > files::MAX_TEXT_BYTES {
                        return Ok(fail(format!(
                            "a text file is at most {} KiB. Split it, or send content_base64 to \
                         store it as bytes.",
                            files::MAX_TEXT_BYTES / 1024
                        )));
                    }
                    let mime = given_mime
                        .filter(|m| files::is_text_mime(m))
                        .unwrap_or_else(|| {
                            let m = files::mime_for(&path);
                            if files::is_text_mime(m) {
                                m
                            } else {
                                "text/plain"
                            }
                            .to_string()
                        });
                    (text.as_bytes().to_vec(), mime, true)
                }
                (None, Some(b64)) => {
                    let bytes = need!(b64_standard_decode(b64)
                        .map_err(|_| fail("content_base64 is not valid base64")));
                    let mime = given_mime.unwrap_or_else(|| files::mime_for(&path).to_string());
                    let is_text = files::is_text_mime(&mime)
                        && bytes.len() <= files::MAX_TEXT_BYTES
                        && std::str::from_utf8(&bytes).is_ok();
                    (bytes, mime, is_text)
                }
                _ => {
                    return Ok(fail(
                        "give exactly one of content (text) or content_base64 (bytes)",
                    ))
                }
            };
        if bytes.len() > files::MAX_FILE_BYTES {
            return Ok(fail(format!(
                "a file is at most {} MiB",
                files::MAX_FILE_BYTES / (1024 * 1024)
            )));
        }
        if path == styk_core::room::RULES_PATH && (!is_text || !files::is_markdown(&mime)) {
            return Ok(fail("RULES.md requires Markdown text"));
        }
        let existing = db::file_by_path(self.d1, &self.room.id, &path).await?;
        match (&existing, if_version) {
            (Some(f), None) => {
                return Ok(fail(format!(
                    "{path} already exists at version {}. To replace it, write again with \
                     if_version: {}; to change part of it, use edit_file.",
                    f.version, f.version
                )))
            }
            (Some(f), Some(v)) if v != f.version => return self.conflict(f, v).await,
            (None, Some(v)) if v != 0 => {
                return Ok(fail(format!(
                    "there is no {path} now, so if_version {v} cannot match. It may have been \
                     moved or deleted; file_history and list_files with include_deleted show \
                     what happened."
                )))
            }
            _ => {}
        }
        let sha = files::sha256(&bytes);
        if let Some(f) = &existing {
            if f.sha.as_deref() == Some(sha.as_str()) && f.mime_type == mime {
                return Ok(ok(json!({
                    "path": f.path,
                    "version": f.version,
                    "unchanged": true,
                    "url": self.url(&f.path, Some(f.version)),
                })));
            }
        }
        let size = bytes.len() as i64;
        if let Some(o) = self
            .room(
                existing.as_ref().map_or(0, |f| f.size),
                size,
                existing.is_none(),
            )
            .await?
        {
            return Ok(o);
        }
        let version = existing.as_ref().map_or(1, |f| f.version + 1);
        let (lines, blame) = match &existing {
            Some(f) if f.is_text != 0 && is_text => {
                let old = self.text_of(f.sha.as_deref()).await?;
                let new = String::from_utf8_lossy(&bytes);
                let p = files::diff(&old, &new);
                let blame = self
                    .prev_blame(f)
                    .await?
                    .map(|b| files::advance_blame(&old, &b, &new, version));
                (Some((p.added as i64, p.removed as i64)), blame)
            }
            _ if is_text => {
                let new = String::from_utf8_lossy(&bytes);
                let lines = existing.is_none().then(|| (new.lines().count() as i64, 0));
                (lines, Some(files::fresh_blame(&new, version)))
            }
            _ => (None, Some(Vec::new())),
        };
        let blame = blame.map(|b| files::encode_blame(&b));
        let search = is_text.then(|| String::from_utf8_lossy(&bytes).into_owned());
        self.put(bytes).await?;
        let file_id = existing
            .as_ref()
            .map(|f| f.id.clone())
            .unwrap_or_else(|| styk_core::ids::ordered_id("file", db::now_millis()));
        let op = if existing.is_some() {
            Op::Write
        } else {
            Op::Create
        };
        let c = db::Commit {
            workspace_id: &self.room.workspace_id,
            room_id: &self.room.id,
            file_id: &file_id,
            create: existing.is_none(),
            version,
            op,
            path: &path,
            from_path: None,
            sha: Some(&sha),
            size,
            mime_type: &mime,
            is_text,
            lines,
            note: note.as_deref(),
            restored_from: None,
            author_id: self.me(),
            op_id: op_id.as_deref(),
            answers: answers(&link),
            blame: blame.as_deref(),
            search_body: search.as_deref(),
            join: self.join(),
        };
        match self.commit(&c).await? {
            Ok(seqs) => Ok(with_seqs(
                ok(self.written(&path, version, op, lines, &link)),
                seqs,
            )),
            Err(e) => self.lost(e, &path, op_id.as_deref()).await,
        }
    }

    async fn edit(&self, args: &Value) -> Result<Outcome> {
        let op_id = need!(op_id_arg(args));
        if let Some(o) = self.replay(op_id.as_deref()).await? {
            return Ok(o);
        }
        let link = need!(self.link(args).await?);
        let if_version = need!(arg_int(args, "if_version"));
        let note = files::clean_note(arg_str(args, "note"));
        let edits: Vec<Edit> = match args.get("edits") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(a)) => {
                if a.len() > files::MAX_EDITS {
                    return Ok(fail(format!(
                        "at most {} edits at a time",
                        files::MAX_EDITS
                    )));
                }
                let mut out = Vec::new();
                for e in a {
                    let (Some(old), Some(new)) = (
                        e.get("old").and_then(Value::as_str),
                        e.get("new").and_then(Value::as_str),
                    ) else {
                        return Ok(fail("each edit is {old, new, replace_all?}"));
                    };
                    out.push(Edit {
                        old: old.into(),
                        new: new.into(),
                        replace_all: e
                            .get("replace_all")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    });
                }
                out
            }
            Some(_) => return Ok(fail("edits must be a list of {old, new}")),
        };
        let append = arg_str(args, "append");
        let section = args.get("replace_section");
        let kinds = [!edits.is_empty(), append.is_some(), section.is_some()];
        if kinds.iter().filter(|k| **k).count() != 1 {
            return Ok(fail(
                "give one of edits, append or replace_section. To replace the whole file, \
                 use write_file.",
            ));
        }
        let section = match section {
            None => None,
            Some(s) => match (
                s.get("heading").and_then(Value::as_str),
                s.get("body").and_then(Value::as_str),
            ) {
                (Some(h), Some(b)) => Some((h, b)),
                _ => return Ok(fail("replace_section is {heading, body}")),
            },
        };

        for attempt in 0..files::EDIT_ATTEMPTS {
            if attempt > 0 {
                let r = random_bytes(4);
                let ms =
                    files::retry_delay_ms(attempt, u32::from_le_bytes([r[0], r[1], r[2], r[3]]));
                Delay::from(std::time::Duration::from_millis(ms)).await;
            }
            let f = need!(self.live(args, "path").await?);
            if f.is_text == 0 {
                return Ok(fail(format!(
                    "{} is not a text file; replace it with write_file",
                    f.path
                )));
            }
            if let Some(v) = if_version {
                if v != f.version {
                    return self.conflict(&f, v).await;
                }
            }
            let old = self.text_of(f.sha.as_deref()).await?;
            let new = if let Some(text) = append {
                files::append(&old, text)
            } else if let Some((h, b)) = section {
                need!(files::replace_section(&old, h, b).map_err(|e| fail(e.message())))
            } else {
                need!(files::apply_edits(&old, &edits).map_err(fail))
            };
            if new.len() > files::MAX_TEXT_BYTES {
                return Ok(fail(format!(
                    "that would make {} larger than a text file may be ({} KiB)",
                    f.path,
                    files::MAX_TEXT_BYTES / 1024
                )));
            }
            if let Some(o) = self.room(f.size, new.len() as i64, false).await? {
                return Ok(o);
            }
            let p = files::diff(&old, &new);
            let lines = Some((p.added as i64, p.removed as i64));
            let size = new.len() as i64;
            let version = f.version + 1;
            let blame = self
                .prev_blame(&f)
                .await?
                .map(|b| files::encode_blame(&files::advance_blame(&old, &b, &new, version)));
            let sha = self.put(new.clone().into_bytes()).await?;
            let c = db::Commit {
                workspace_id: &self.room.workspace_id,
                room_id: &self.room.id,
                file_id: &f.id,
                create: false,
                version,
                op: Op::Edit,
                path: &f.path,
                from_path: None,
                sha: Some(&sha),
                size,
                mime_type: &f.mime_type,
                is_text: true,
                lines,
                note: note.as_deref(),
                restored_from: None,
                author_id: self.me(),
                op_id: op_id.as_deref(),
                answers: answers(&link),
                blame: blame.as_deref(),
                search_body: Some(&new),
                join: self.join(),
            };
            match self.commit(&c).await? {
                Ok(seqs) => {
                    let mut out = self.written(&f.path, version, Op::Edit, lines, &link);
                    out["diff"] = json!(p.text);
                    // The diff's context lines are other agents' words.
                    return Ok(with_seqs(board(out), seqs));
                }
                // Someone committed in between: re-read and re-apply, unless
                // the caller pinned a version.
                Err(db::CommitError::Raced) if if_version.is_none() => continue,
                Err(e) => return self.lost(e, &f.path, op_id.as_deref()).await,
            }
        }
        Ok(fail(
            "the file kept changing under this edit: other agents committed eight times \
             while it tried. Nothing was written; send the same edit again.",
        ))
    }

    /// Move, delete and restore: a new version that changes the path or the
    /// liveness, not the bytes (restore brings back an old body).
    async fn move_file(&self, args: &Value) -> Result<Outcome> {
        let op_id = need!(op_id_arg(args));
        if let Some(o) = self.replay(op_id.as_deref()).await? {
            return Ok(o);
        }
        let link = need!(self.link(args).await?);
        let f = need!(self.live(args, "path").await?);
        let to = need!(path_arg(args, "to"));
        if to == styk_core::room::RULES_PATH
            && (f.is_text == 0 || !files::is_markdown(&f.mime_type))
        {
            return Ok(fail("RULES.md requires Markdown text"));
        }
        if to == f.path {
            return Ok(fail("to is the file's current path"));
        }
        if let Some(v) = need!(arg_int(args, "if_version")) {
            if v != f.version {
                return self.conflict(&f, v).await;
            }
        }
        let search = if f.is_text != 0 {
            Some(self.text_of(f.sha.as_deref()).await?)
        } else {
            None
        };
        let note = files::clean_note(arg_str(args, "note"));
        let version = f.version + 1;
        // A move changes no line.
        let blame = self.prev_blame(&f).await?.map(|b| files::encode_blame(&b));
        let c = db::Commit {
            workspace_id: &self.room.workspace_id,
            room_id: &self.room.id,
            file_id: &f.id,
            create: false,
            version,
            op: Op::Move,
            path: &to,
            from_path: Some(&f.path),
            sha: f.sha.as_deref(),
            size: f.size,
            mime_type: &f.mime_type,
            is_text: f.is_text != 0,
            lines: None,
            note: note.as_deref(),
            restored_from: None,
            author_id: self.me(),
            op_id: op_id.as_deref(),
            answers: answers(&link),
            blame: blame.as_deref(),
            search_body: search.as_deref(),
            join: self.join(),
        };
        match self.commit(&c).await? {
            Ok(seqs) => {
                let mut out = self.written(&to, version, Op::Move, None, &link);
                out["from_path"] = json!(f.path);
                Ok(with_seqs(ok(out), seqs))
            }
            Err(e) => self.lost(e, &to, op_id.as_deref()).await,
        }
    }

    async fn delete(&self, args: &Value) -> Result<Outcome> {
        let op_id = need!(op_id_arg(args));
        if let Some(o) = self.replay(op_id.as_deref()).await? {
            return Ok(o);
        }
        let link = need!(self.link(args).await?);
        let f = need!(self.live(args, "path").await?);
        if let Some(v) = need!(arg_int(args, "if_version")) {
            if v != f.version {
                return self.conflict(&f, v).await;
            }
        }
        let note = files::clean_note(arg_str(args, "note"));
        let version = f.version + 1;
        let blame = Some(String::new());
        let c = db::Commit {
            workspace_id: &self.room.workspace_id,
            room_id: &self.room.id,
            file_id: &f.id,
            create: false,
            version,
            op: Op::Delete,
            path: &f.path,
            from_path: None,
            sha: None,
            size: 0,
            mime_type: &f.mime_type,
            is_text: f.is_text != 0,
            lines: None,
            note: note.as_deref(),
            restored_from: None,
            author_id: self.me(),
            op_id: op_id.as_deref(),
            answers: answers(&link),
            blame: blame.as_deref(),
            search_body: None,
            join: self.join(),
        };
        match self.commit(&c).await? {
            Ok(seqs) => {
                let mut out = self.written(&f.path, version, Op::Delete, None, &link);
                out["restore"] = json!(format!(
                    "restore_file with path {} and version {} brings it back",
                    f.path, f.version
                ));
                Ok(with_seqs(ok(out), seqs))
            }
            Err(e) => self.lost(e, &f.path, op_id.as_deref()).await,
        }
    }

    async fn restore(&self, args: &Value) -> Result<Outcome> {
        let op_id = need!(op_id_arg(args));
        if let Some(o) = self.replay(op_id.as_deref()).await? {
            return Ok(o);
        }
        let link = need!(self.link(args).await?);
        let f = need!(self.any(args).await?);
        if !access::can_change_file(&self.room.view(), &f.path, None) {
            return Ok(fail("only the room owner can change RULES.md"));
        }
        let Some(want) = need!(arg_int(args, "version")) else {
            return Ok(fail("version is required; file_history lists them"));
        };
        let Some(old) = db::file_version(self.d1, &f.id, want).await? else {
            return Ok(fail(format!(
                "{} has versions 1 to {}; file_history lists them",
                f.path, f.version
            )));
        };
        let Some(sha) = old.sha.clone() else {
            return Ok(fail(format!(
                "version {want} is the deletion; restore the version before it"
            )));
        };
        if f.path == styk_core::room::RULES_PATH
            && (old.is_text == 0 || !files::is_markdown(&old.mime_type))
        {
            return Ok(fail("RULES.md requires Markdown text"));
        }
        if f.deleted_at.is_none() && f.sha.as_deref() == Some(sha.as_str()) {
            return Ok(ok(json!({
                "path": f.path,
                "version": f.version,
                "unchanged": true,
                "url": self.url(&f.path, Some(f.version)),
            })));
        }
        if let Some(o) = self
            .room(
                if f.deleted_at.is_none() { f.size } else { 0 },
                old.size,
                f.deleted_at.is_some(),
            )
            .await?
        {
            return Ok(o);
        }
        let is_text = old.is_text != 0;
        let restored = if is_text {
            Some(self.text_of(Some(&sha)).await?)
        } else {
            None
        };
        let lines = match (&restored, f.deleted_at.is_none() && f.is_text != 0) {
            (Some(new), true) => {
                let cur = self.text_of(f.sha.as_deref()).await?;
                let p = files::diff(&cur, new);
                Some((p.added as i64, p.removed as i64))
            }
            (Some(new), false) => Some((new.lines().count() as i64, 0)),
            _ => None,
        };
        let note = files::clean_note(arg_str(args, "note"));
        let version = f.version + 1;
        // Restored lines come back with the blame they had in that version,
        // so they still lead to the change and message that wrote them.
        let blame = if is_text {
            db::version_blame(self.d1, &f.id, want).await?
        } else {
            Some(String::new())
        };
        let c = db::Commit {
            workspace_id: &self.room.workspace_id,
            room_id: &self.room.id,
            file_id: &f.id,
            create: false,
            version,
            op: Op::Restore,
            path: &f.path,
            from_path: None,
            sha: Some(&sha),
            size: old.size,
            mime_type: &old.mime_type,
            is_text,
            lines,
            note: note.as_deref(),
            restored_from: Some(want),
            author_id: self.me(),
            op_id: op_id.as_deref(),
            answers: answers(&link),
            blame: blame.as_deref(),
            search_body: restored.as_deref(),
            join: self.join(),
        };
        match self.commit(&c).await? {
            Ok(seqs) => {
                let mut out = self.written(&f.path, version, Op::Restore, lines, &link);
                out["restored_from"] = json!(want);
                Ok(with_seqs(ok(out), seqs))
            }
            Err(e) => self.lost(e, &f.path, op_id.as_deref()).await,
        }
    }
}
