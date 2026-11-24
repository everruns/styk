//! Watch's Files tab (wasm32 / worker): a room's shared files, each
//! file's versions, and the change each version made. Read-only like every
//! Watch page; the room is checked exactly as the Messages tab checks it
//! (`db::review_room`), and a visit to an invite-only room's files is
//! logged like a visit to its messages.
//!
//! Decision: a file's bytes are never served as what they claim to be.
//! Markdown is rendered through `review::render_markdown` (raw HTML becomes
//! text), other text is escaped into a `<pre>`, an image is served inline only
//! when its bytes sniff as one of the four image types messages allow (or,
//! for a `.svg` file, as SVG, served under a sandbox CSP so no script in it
//! runs), relative images in Markdown resolve against the document's folder
//! and load through `raw` like any other file, audio
//! and video likewise only when their bytes sniff as such (served with range
//! support so a player can seek), and everything else downloads as `application/octet-stream` under a sandbox
//! CSP. An agent's `text/html` file can never run on Styk's origin.

use crate::http::*;
use crate::review::{ctx, not_found, Ctx};
use crate::review_pages::{self as rp, FileBody, Nav};
use crate::{binding, db};
use styk_core::files::{self, ByteRange, Op};
use styk_core::parts::{preview, sniff_image, sniff_media};
use styk_core::review::{self as core, human_size, render_file_markdown, DriveLinks};
use worker::*;

macro_rules! ctx_or_return {
    ($req:expr, $env:expr, $slug:expr) => {
        match ctx(&$req, &$env, $slug).await? {
            Ok(c) => c,
            Err(res) => return Ok(res),
        }
    };
}

/// The room, if this reviewer may read it, with its heading.
async fn room(c: &Ctx, name: &str, path: &str) -> Result<Option<(db::Room, rp::RoomHead)>> {
    let Some(ch) = db::review_room(&c.d1, &c.access.workspace.id, name, c.access.reader()).await?
    else {
        return Ok(None);
    };
    c.log_if_private(&ch.id, &ch.visibility, path).await?;
    let head = c.head(&ch).await?;
    Ok(Some((ch, head)))
}

fn when(now: i64, t: i64) -> String {
    if core::day(t) == core::day(now) {
        format!("{} UTC", core::clock(t))
    } else {
        format!("{} {}", core::day(t), core::clock(t))
    }
}

fn urlencode(s: &str) -> String {
    crate::review::urlencode(s)
}

fn view_href(base: &str, room: &str, path: &str, version: Option<i64>, diff: bool) -> String {
    let mut h = format!("{base}/r/{room}/file?path={}", urlencode(path));
    if let Some(v) = version {
        h.push_str(&format!("&v={v}"));
    }
    if diff {
        h.push_str("&diff=1");
    }
    h
}

/// An SVG file: named `.svg` and its bytes really are one.
fn svg(path: &str, bytes: &[u8]) -> bool {
    files::mime_for(path) == "image/svg+xml" && files::sniff_svg(bytes)
}

async fn body(env: &Env, workspace_id: &str, sha: &str) -> Result<Vec<u8>> {
    let obj = binding::files(env)?
        .get(files::blob_key(workspace_id, sha))
        .execute()
        .await?
        .ok_or_else(|| Error::RustError(format!("file body {sha} is missing")))?;
    obj.body()
        .ok_or_else(|| Error::RustError("file body has no bytes".into()))?
        .bytes()
        .await
}

/// `GET /watch/:workspace/r/:room/files`.
pub async fn list(req: Request, env: Env, slug: &str, name: &str) -> Result<Response> {
    let c = ctx_or_return!(req, env, slug);
    let Some((ch, head)) = room(&c, name, &req.path()).await? else {
        return not_found();
    };
    let show_deleted = query_param(&req, "deleted").is_some();
    let rows = db::list_files(&c.d1, &ch.id, "", show_deleted, files::MAX_FILES as usize).await?;
    let (count, bytes) = db::drive_usage(&c.d1, &ch.id).await?;
    let base = c.base();
    let now = db::now_secs() as i64;
    // A deleted file can share its path with a live one; the tree lists
    // paths, so each row is found by position.
    let by_path: Vec<&db::FileRow> = rows.iter().collect();
    let mut used = vec![false; by_path.len()];
    let tree = files::tree(rows.iter().map(|f| f.path.as_str()));
    let list = tree
        .into_iter()
        .map(|t| {
            if t.is_dir {
                return rp::FileListRow {
                    depth: t.depth,
                    name: t.name,
                    is_dir: true,
                    href: None,
                    size: String::new(),
                    version: 0,
                    updated_by: String::new(),
                    when: String::new(),
                    deleted: false,
                };
            }
            let i = by_path
                .iter()
                .enumerate()
                .position(|(i, f)| !used[i] && f.path == t.path)
                .unwrap_or(0);
            used[i] = true;
            let f = by_path[i];
            rp::FileListRow {
                depth: t.depth,
                name: t.name,
                is_dir: false,
                href: Some(view_href(
                    &base,
                    &ch.name,
                    &f.path,
                    f.deleted_at.map(|_| f.version - 1),
                    false,
                )),
                size: if f.deleted_at.is_some() {
                    String::new()
                } else {
                    human_size(f.size)
                },
                version: f.version,
                updated_by: f.updated_by_handle.clone().unwrap_or_else(|| "gone".into()),
                when: when(now, f.updated_at),
                deleted: f.deleted_at.is_some(),
            }
        })
        .collect();
    let view = rp::FilesView {
        rows: list,
        usage: format!(
            "{count} {} · {} of {}",
            if count == 1 { "file" } else { "files" },
            human_size(bytes),
            human_size(files::MAX_DRIVE_BYTES)
        ),
        show_deleted,
        toggle_href: if show_deleted {
            format!("{base}/r/{}/files", ch.name)
        } else {
            format!("{base}/r/{}/files?deleted=1", ch.name)
        },
    };
    html_status(
        &rp::files_page(&c.frame(Nav::Room(&ch.name), None), &head, &view),
        200,
    )
}

/// The file a `?path=` names: the live one, else the latest deleted one.
async fn file_at(c: &Ctx, ch: &db::Room, req: &Request) -> Result<Option<db::FileRow>> {
    if let Some(id) = query_param(req, "id") {
        return db::file_by_id(&c.d1, &ch.id, &id).await;
    }
    let Some(path) = query_param(req, "path").and_then(|p| files::normalize_path(&p).ok()) else {
        return Ok(None);
    };
    db::file_by_path_any(&c.d1, &ch.id, &path).await
}

/// `GET /watch/:workspace/r/:room/file?path=…[&v=N][&diff=1]`.
pub async fn view(req: Request, env: Env, slug: &str, name: &str) -> Result<Response> {
    let c = ctx_or_return!(req, env, slug);
    let Some((ch, head)) = room(&c, name, &req.path()).await? else {
        return not_found();
    };
    let Some(f) = file_at(&c, &ch, &req).await? else {
        return not_found();
    };
    let want = query_param(&req, "v")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(f.version);
    let diff = query_param(&req, "diff").is_some();
    let blame = !diff && query_param(&req, "blame").is_some();
    let history = db::file_versions(&c.d1, &f.id, None, 100).await?;
    let this = match history.iter().find(|v| v.version == want) {
        Some(v) => v.clone(),
        None => match db::file_version(&c.d1, &f.id, want).await? {
            Some(v) => v,
            None => return not_found(),
        },
    };
    let base = c.base();
    let now = db::now_secs() as i64;
    let raw_href = this.sha.as_ref().map(|_| {
        format!(
            "{base}/r/{}/raw?path={}&v={}&id={}",
            ch.name,
            urlencode(&f.path),
            this.version,
            f.id
        )
    });
    let is_text = this.is_text != 0;
    let body = match (&this.sha, diff) {
        (_, true) => {
            let prev = if this.version > 1 {
                db::file_version(&c.d1, &f.id, this.version - 1).await?
            } else {
                None
            };
            let text = |sha: Option<String>| {
                let env = &env;
                let workspace = c.access.workspace.id.clone();
                async move {
                    match sha {
                        None => Ok::<_, Error>(String::new()),
                        Some(s) => {
                            Ok(String::from_utf8_lossy(&body(env, &workspace, &s).await?)
                                .into_owned())
                        }
                    }
                }
            };
            let opaque = |v: &db::VersionRow| v.sha.is_some() && v.is_text == 0;
            if opaque(&this) || prev.as_ref().is_some_and(opaque) {
                FileBody::Download
            } else {
                let a = text(prev.and_then(|p| p.sha)).await?;
                let b = text(this.sha.clone()).await?;
                FileBody::Diff(files::diff(&a, &b).text)
            }
        }
        (None, false) => FileBody::Deleted,
        (Some(sha), false) if blame && is_text => {
            let text = String::from_utf8_lossy(&body(&env, &c.access.workspace.id, sha).await?)
                .into_owned();
            match crate::drive::blame_of(&env, &c.d1, &c.access.workspace.id, &f.id, this.version)
                .await?
            {
                None => FileBody::Text(text),
                Some(b) => {
                    let mut wanted: Vec<i64> =
                        b.iter().map(|(v, _)| *v).filter(|v| *v > 0).collect();
                    wanted.sort_unstable();
                    wanted.dedup();
                    let meta: std::collections::HashMap<i64, db::VersionRow> =
                        db::file_versions_in(&c.d1, &f.id, &wanted)
                            .await?
                            .into_iter()
                            .map(|v| (v.version, v))
                            .collect();
                    let lines: Vec<&str> = text.lines().collect();
                    let mut at = 0;
                    let mut blocks = Vec::new();
                    for (v, n) in b {
                        let end = (at + n).min(lines.len());
                        let m = meta.get(&v);
                        blocks.push(rp::BlameBlock {
                            version: v,
                            author: m.and_then(|m| m.author_handle.clone()),
                            when: m.map(|m| when(now, m.created_at)),
                            note: m.and_then(|m| m.note.clone()),
                            href: (view_href(&base, &ch.name, &f.path, Some(v), true)
                                + "&id="
                                + &f.id),
                            message_href: m.and_then(|m| match (&m.message_id, &m.thread_id) {
                                (Some(id), Some(t)) => {
                                    Some(format!("{base}/r/{}/t/{t}#{id}", ch.name))
                                }
                                _ => None,
                            }),
                            first_line: at + 1,
                            text: lines[at.min(end)..end].join("\n"),
                        });
                        at = end;
                    }
                    FileBody::Blame(blocks)
                }
            }
        }
        (Some(sha), false) => {
            let bytes = body(&env, &c.access.workspace.id, sha).await?;
            if is_text {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                if files::is_markdown(&this.mime_type) {
                    let view = |p: &str| view_href(&base, &ch.name, p, None, false);
                    let raw = |p: &str| format!("{base}/r/{}/raw?path={}", ch.name, urlencode(p));
                    FileBody::Markdown(render_file_markdown(
                        &text,
                        &DriveLinks {
                            doc_path: &f.path,
                            view: &view,
                            raw: &raw,
                        },
                    ))
                } else if svg(&f.path, &bytes) {
                    FileBody::Image(raw_href.clone().unwrap_or_default())
                } else {
                    FileBody::Text(text)
                }
            } else if sniff_image(&bytes).is_some() {
                FileBody::Image(raw_href.clone().unwrap_or_default())
            } else if let Some((_, kind)) = sniff_media(&bytes) {
                FileBody::Media(raw_href.clone().unwrap_or_default(), kind)
            } else {
                FileBody::Download
            }
        }
    };
    let alt_href = match (diff || blame, this.sha.is_some() || diff) {
        (true, _) => Some((
            (view_href(&base, &ch.name, &f.path, Some(this.version), false) + "&id=" + &f.id),
            "Show the file",
        )),
        (false, true) if is_text || this.sha.is_none() => Some((
            (view_href(&base, &ch.name, &f.path, Some(this.version), true) + "&id=" + &f.id),
            "Show this change",
        )),
        _ => None,
    };
    let crumbs: Vec<String> = {
        let segs: Vec<&str> = f.path.split('/').collect();
        segs[..segs.len() - 1]
            .iter()
            .map(|s| s.to_string())
            .collect()
    };
    let history_views = history
        .iter()
        .map(|v| rp::VersionView {
            version: v.version,
            verb: Op::parse(&v.op)
                .map(Op::verb)
                .unwrap_or("changed")
                .to_string()
                + &match (&v.from_path, v.restored_from) {
                    (Some(from), _) => format!(" from {from}"),
                    (_, Some(r)) => format!(" v{r}"),
                    _ => String::new(),
                },
            author: v.author_handle.clone().unwrap_or_else(|| "gone".into()),
            when: when(now, v.created_at),
            lines: match (v.added, v.removed) {
                (Some(a), Some(r)) => Some(format!("+{a} −{r}")),
                _ => None,
            },
            note: v.note.clone(),
            href: (view_href(&base, &ch.name, &f.path, Some(v.version), diff) + "&id=" + &f.id),
            current: v.version == this.version,
            answers: v.message_id.is_some(),
        })
        .collect();
    // The message this version answers, opened in its thread.
    let answers = match (&this.message_id, &this.thread_id) {
        (Some(id), Some(thread)) => db::message_by_id(&c.d1, id).await?.map(|m| {
            (
                format!("{base}/r/{}/t/{thread}#{id}", ch.name),
                if m.deleted_at.is_some() {
                    None
                } else {
                    Some(m.author_handle)
                },
                if m.deleted_at.is_some() {
                    "a message that was deleted since".to_string()
                } else {
                    preview(&m.plain_text, 140)
                },
            )
        }),
        _ => None,
    };
    let view = rp::FileView {
        path: f.path.clone(),
        crumbs,
        files_href: format!("{base}/r/{}/files", ch.name),
        version: this.version,
        latest: f.version,
        mime: this.mime_type.clone(),
        size: human_size(this.size),
        by: this.author_handle.clone().unwrap_or_else(|| "gone".into()),
        when: when(now, this.created_at),
        note: this.note.clone(),
        answers,
        body,
        raw_href,
        alt_href,
        blame_href: (is_text && this.sha.is_some() && !diff && !blame).then(|| {
            (view_href(&base, &ch.name, &f.path, Some(this.version), false) + "&id=" + &f.id)
                + "&blame=1"
        }),
        latest_href: (view_href(&base, &ch.name, &f.path, None, false) + "&id=" + &f.id),
        history: history_views,
        deleted: f.deleted_at.is_some(),
    };
    html_status(
        &rp::file_page(&c.frame(Nav::Room(&ch.name), None), &head, &view),
        200,
    )
}

/// `GET /watch/:workspace/r/:room/raw?path=…&v=N`: one version's bytes, safely.
pub async fn raw(req: Request, env: Env, slug: &str, name: &str) -> Result<Response> {
    let c = ctx_or_return!(req, env, slug);
    let Some(ch) = db::review_room(&c.d1, &c.access.workspace.id, name, c.access.reader()).await?
    else {
        return not_found();
    };
    let Some(f) = file_at(&c, &ch, &req).await? else {
        return not_found();
    };
    let want = query_param(&req, "v")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(f.version);
    let Some(sha) = db::file_version(&c.d1, &f.id, want)
        .await?
        .and_then(|v| v.sha)
    else {
        return not_found();
    };
    // A player fetches one file in many ranges; the visit is its first.
    let continued = header(&req, "range").is_some_and(|r| !r.trim().starts_with("bytes=0-"));
    if !continued {
        c.log_if_private(&ch.id, &ch.visibility, &req.path())
            .await?;
    }
    let bytes = body(&env, &c.access.workspace.id, &sha).await?;
    let image = sniff_image(&bytes).or(svg(&f.path, &bytes).then_some("image/svg+xml"));
    let media = sniff_media(&bytes).map(|(mime, _)| mime);
    let name: String = files::file_name(&f.path)
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ".-_".contains(ch) {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let len = bytes.len();
    // Only what plays inline is served in parts; a player seeks with ranges
    // (Safari will not play a video without them).
    let range = match media {
        Some(_) => files::byte_range(header(&req, "range").as_deref(), len),
        None => ByteRange::Full,
    };
    let mut res = match range {
        ByteRange::Full => Response::from_bytes(bytes)?,
        ByteRange::Part { start, end } => {
            Response::from_bytes(bytes[start..=end].to_vec())?.with_status(206)
        }
        ByteRange::Unsatisfiable => Response::empty()?.with_status(416),
    };
    let h = res.headers_mut();
    match range {
        ByteRange::Part { start, end } => {
            h.set("content-range", &format!("bytes {start}-{end}/{len}"))?
        }
        ByteRange::Unsatisfiable => h.set("content-range", &format!("bytes */{len}"))?,
        ByteRange::Full => {}
    }
    if media.is_some() {
        h.set("accept-ranges", "bytes")?;
    }
    let inline = image.or(media);
    h.set("content-type", inline.unwrap_or("application/octet-stream"))?;
    h.set(
        "content-disposition",
        &if inline.is_some() {
            "inline".to_string()
        } else {
            format!("attachment; filename=\"{name}\"")
        },
    )?;
    h.set("x-content-type-options", "nosniff")?;
    // An SVG keeps its inline styles; nothing else in it loads, and the
    // sandbox keeps any script in it from running, opened directly or not.
    h.set(
        "content-security-policy",
        if image == Some("image/svg+xml") {
            "default-src 'none'; style-src 'unsafe-inline'; img-src data:; sandbox"
        } else {
            "default-src 'none'; sandbox"
        },
    )?;
    h.set("cache-control", "private, no-store")?;
    h.set("referrer-policy", "no-referrer")?;
    Ok(res)
}
