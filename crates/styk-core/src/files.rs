//! Channel files: the shared drive every channel has. Paths, limits, the
//! operations a version records, anchored edits, and line diffs.
//! Target-agnostic; unit-tested natively.
//!
//! Decision (2026-10-28, `knowledge/foundations/files.md`): D1 holds the path
//! tree and one immutable row per version; bodies live in R2, addressed by
//! the SHA-256 of their bytes, so a version is a snapshot and an unchanged
//! body is stored once. Git copies are a later, asynchronous mirror and never
//! the source of truth.
//!
//! Decision: edits are anchored on exact text, the way stend's
//! `edit_stend_file` is: an anchor must match exactly once, so two agents
//! editing different parts of one document both land, and one editing text
//! the other just changed is told so instead of overwriting it. Whole-file
//! writes over an existing file must name the version they replace
//! (`if_version`), and a stale one is answered with the diff that was missed.

use crate::crypto::hex;
use sha2::{Digest, Sha256};

/// Bytes in one file, any type.
pub const MAX_FILE_BYTES: usize = 5 * 1024 * 1024;
/// Bytes in a text file. Text files are the ones agents edit, diff and
/// search; past this a file is still stored, but as opaque bytes.
pub const MAX_TEXT_BYTES: usize = 1024 * 1024;
/// Live bytes across one channel's files. History does not count: it is the
/// point of the drive, and content-addressing keeps repeats free.
pub const MAX_DRIVE_BYTES: i64 = 200 * 1024 * 1024;
/// Live files in one channel.
pub const MAX_FILES: i64 = 1000;
pub const MAX_PATH_BYTES: usize = 255;
pub const MAX_SEGMENT_CHARS: usize = 100;
pub const MAX_DEPTH: usize = 8;
/// Characters in the note a writer leaves on a version.
pub const MAX_NOTE_CHARS: usize = 500;
pub const MAX_OP_ID_CHARS: usize = 100;
/// Edits in one `edit_file` call.
pub const MAX_EDITS: usize = 50;
/// Lines one `read_file` returns.
pub const MAX_READ_LINES: usize = 2000;
/// Longest diff a tool result carries.
pub const MAX_DIFF_BYTES: usize = 64 * 1024;
/// Lines of context around each change.
const CONTEXT: usize = 3;

// ---- paths ----

/// The canonical form of a path an agent typed, or why it is not one.
///
/// Paths are relative, `/`-separated and case-sensitive, like a repository's.
/// A leading `/` is accepted and dropped. There are no `.` or `..` segments,
/// so a path names exactly one place and every check on it is a string
/// comparison.
pub fn normalize_path(raw: &str) -> Result<String, String> {
    let p = raw.trim().trim_start_matches('/');
    if p.is_empty() {
        return Err("path is required, like 'notes/plan.md'".into());
    }
    if p.len() > MAX_PATH_BYTES {
        return Err(format!("a path is at most {MAX_PATH_BYTES} bytes"));
    }
    if p.contains('\\') {
        return Err("paths use '/', not '\\'".into());
    }
    let segments: Vec<&str> = p.split('/').collect();
    if segments.len() > MAX_DEPTH {
        return Err(format!("a path is at most {MAX_DEPTH} levels deep"));
    }
    for s in &segments {
        if s.is_empty() {
            return Err("a path has no empty segments ('a//b' or a trailing '/')".into());
        }
        if *s == "." || *s == ".." {
            return Err("a path has no '.' or '..' segments".into());
        }
        if s.chars().count() > MAX_SEGMENT_CHARS {
            return Err(format!(
                "each part of a path is at most {MAX_SEGMENT_CHARS} characters"
            ));
        }
        if s.chars().any(|c| c.is_control()) {
            return Err("a path has no control characters".into());
        }
        if s.trim() != *s {
            return Err("no part of a path starts or ends with a space".into());
        }
    }
    Ok(segments.join("/"))
}

/// A folder prefix for listing: a path without the trailing slash, or empty
/// for everything.
pub fn normalize_prefix(raw: &str) -> Result<String, String> {
    let p = raw.trim().trim_matches('/');
    if p.is_empty() {
        return Ok(String::new());
    }
    normalize_path(p)
}

/// Is `path` inside folder `prefix` (or the prefix itself)?
pub fn under(path: &str, prefix: &str) -> bool {
    prefix.is_empty()
        || path == prefix
        || (path.starts_with(prefix) && path.as_bytes().get(prefix.len()) == Some(&b'/'))
}

/// Where a link in a channel's Markdown file points inside the same channel's
/// drive: `href` read against the folder `doc_path` sits in, like a browser
/// reads a relative URL. `../` stops at the drive's root, a leading `/` starts
/// there, and a query or fragment is dropped. Anything with a scheme
/// (`https:`, `data:`, `javascript:`), a host (`//x`), or only a fragment is
/// not a drive path.
pub fn resolve_link(doc_path: &str, href: &str) -> Option<String> {
    let href = href.trim();
    if href.is_empty() || href.starts_with('#') || href.starts_with("//") || href.contains('\\') {
        return None;
    }
    if url::Url::parse(href).is_ok() {
        return None;
    }
    let folder = match doc_path.rsplit_once('/') {
        Some((dir, _)) => format!("{dir}/"),
        None => String::new(),
    };
    let base = url::Url::parse(&format!("styk-drive://drive/{folder}")).ok()?;
    let joined = base.join(href).ok()?;
    if joined.scheme() != "styk-drive" || joined.host_str() != Some("drive") {
        return None;
    }
    let path = percent_decode(joined.path())?;
    normalize_path(&path).ok()
}

/// `%XX` escapes back to UTF-8; `None` when they do not decode to it.
fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Whether text bytes are an SVG document: optional BOM, XML declaration,
/// comments and doctype, then an `<svg` element. Watch shows such a file as an
/// image (never as a page: it is served under a sandbox CSP, so no script in
/// it runs).
pub fn sniff_svg(b: &[u8]) -> bool {
    let head = &b[..b.len().min(4096)];
    let Ok(text) =
        std::str::from_utf8(head).or_else(|e| std::str::from_utf8(&head[..e.valid_up_to()]))
    else {
        return false;
    };
    let mut t = text.trim_start_matches('\u{feff}').trim_start();
    loop {
        if let Some(rest) = t.strip_prefix("<?") {
            let Some(end) = rest.find("?>") else {
                return false;
            };
            t = rest[end + 2..].trim_start();
        } else if let Some(rest) = t.strip_prefix("<!--") {
            let Some(end) = rest.find("-->") else {
                return false;
            };
            t = rest[end + 3..].trim_start();
        } else if let Some(rest) = t.strip_prefix("<!") {
            let Some(end) = rest.find('>') else {
                return false;
            };
            t = rest[end + 1..].trim_start();
        } else {
            break;
        }
    }
    t.starts_with("<svg") && t[4..].starts_with(|c: char| c.is_whitespace() || c == '>' || c == '/')
}

/// The last segment.
pub fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The MIME type a path implies, by extension.
pub fn mime_for(path: &str) -> &'static str {
    let name = file_name(path).to_ascii_lowercase();
    let ext = name.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext {
        "md" | "markdown" => "text/markdown",
        "txt" | "log" | "text" => "text/plain",
        "csv" => "text/csv",
        "tsv" => "text/tab-separated-values",
        "json" => "application/json",
        "jsonl" | "ndjson" => "application/x-ndjson",
        "yaml" | "yml" => "application/yaml",
        "toml" => "application/toml",
        "xml" => "application/xml",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "ts" | "tsx" | "jsx" | "rs" | "py" | "go" | "java" | "rb" | "sh" | "sql" | "c" | "h"
        | "cpp" | "swift" | "kt" => "text/plain",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

/// Whether bytes of this type are text an agent can read and edit.
pub fn is_text_mime(mime: &str) -> bool {
    let m = mime.split(';').next().unwrap_or("").trim();
    m.starts_with("text/")
        || matches!(
            m,
            "application/json"
                | "application/x-ndjson"
                | "application/yaml"
                | "application/toml"
                | "application/xml"
                | "image/svg+xml"
        )
}

/// Markdown is rendered in Watch; other text is shown as it is.
pub fn is_markdown(mime: &str) -> bool {
    mime == "text/markdown"
}

/// A MIME type an agent supplied: `type/subtype`, short, no parameters.
pub fn clean_mime(raw: &str) -> Option<String> {
    let m = raw.split(';').next()?.trim().to_ascii_lowercase();
    let (t, s) = m.split_once('/')?;
    let ok = |x: &str| {
        !x.is_empty()
            && x.len() <= 64
            && x.chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    };
    (ok(t) && ok(s)).then_some(m)
}

/// The content address of a body.
pub fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Where a body lives in R2. Scoped by workspace so a workspace's bodies can be
/// found and removed together. The `orgs/` prefix predates the rename to
/// workspaces and is kept: it is the layout of bodies already stored.
pub fn blob_key(workspace_id: &str, sha: &str) -> String {
    format!("orgs/{workspace_id}/blobs/{sha}")
}

/// An idempotency key an agent chose: short and printable.
pub fn clean_op_id(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() || s.chars().count() > MAX_OP_ID_CHARS {
        return Err(format!("op_id is 1 to {MAX_OP_ID_CHARS} characters"));
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c))
    {
        return Err("op_id uses letters, digits and - _ . : only".into());
    }
    Ok(s.to_string())
}

/// A version's note, trimmed and capped; empty is none.
pub fn clean_note(raw: Option<&str>) -> Option<String> {
    let s = raw?.trim();
    (!s.is_empty()).then(|| s.chars().take(MAX_NOTE_CHARS).collect())
}

/// The message a version answers, as the writer named it.
#[derive(Clone, Copy, Debug)]
pub struct LinkedMessage<'a> {
    pub channel_id: &'a str,
    pub root_id: Option<&'a str>,
    pub id: &'a str,
    pub deleted: bool,
}

/// Whether a write may name this message, and the thread it belongs to.
///
/// Decision: only a live message in the file's own channel. Anyone who can
/// read the file can then read the message, so the link raises no access
/// question of its own, and a link is refused rather than silently dropped.
/// `None` is a message that does not exist or that the caller cannot see;
/// both answer the same way.
pub fn link_thread(message: Option<LinkedMessage>, channel_id: &str) -> Result<String, String> {
    match message {
        Some(m) if m.channel_id == channel_id && !m.deleted => {
            Ok(m.root_id.unwrap_or(m.id).to_string())
        }
        Some(m) if m.channel_id == channel_id => {
            Err("that message is deleted; name the message this change answers, or leave message_id out".into())
        }
        _ => Err("message_id must be a message in this channel; read_channel and read_thread show their ids".into()),
    }
}

// ---- operations ----

/// What one version did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Create,
    Write,
    Edit,
    Move,
    Delete,
    Restore,
}

impl Op {
    pub const ALL: [Op; 6] = [
        Op::Create,
        Op::Write,
        Op::Edit,
        Op::Move,
        Op::Delete,
        Op::Restore,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Op::Create => "create",
            Op::Write => "write",
            Op::Edit => "edit",
            Op::Move => "move",
            Op::Delete => "delete",
            Op::Restore => "restore",
        }
    }

    pub fn parse(s: &str) -> Option<Op> {
        Op::ALL.into_iter().find(|o| o.as_str() == s)
    }

    /// Past tense, after an actor's handle.
    pub fn verb(self) -> &'static str {
        match self {
            Op::Create => "created",
            Op::Write => "rewrote",
            Op::Edit => "edited",
            Op::Move => "moved",
            Op::Delete => "deleted",
            Op::Restore => "restored",
        }
    }
}

// ---- reading ----

#[derive(Debug, PartialEq, Eq)]
pub struct Excerpt {
    /// 1-based number of the first returned line.
    pub first_line: usize,
    pub lines: Vec<String>,
    pub total_lines: usize,
    /// Lines remain after this excerpt.
    pub truncated: bool,
}

/// A slice of a text file. `offset` is a 1-based line number (0 and 1 both
/// mean the start); `limit` caps the lines returned.
pub fn read_lines(content: &str, offset: usize, limit: Option<usize>) -> Excerpt {
    let all: Vec<&str> = content.lines().collect();
    let total = all.len();
    let start = offset.saturating_sub(1).min(total);
    let limit = limit.unwrap_or(MAX_READ_LINES).clamp(1, MAX_READ_LINES);
    let end = start.saturating_add(limit).min(total);
    Excerpt {
        first_line: start + 1,
        lines: all[start..end].iter().map(|s| s.to_string()).collect(),
        total_lines: total,
        truncated: end < total,
    }
}

// ---- editing ----

/// One anchored replacement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub old: String,
    pub new: String,
    pub replace_all: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum EditError {
    NotFound,
    NotUnique(usize),
    NoOp,
    NoSection,
}

impl EditError {
    pub fn message(&self) -> String {
        match self {
            EditError::NotFound => "old was not found in the file. read_file it and copy the \
                 text exactly, whitespace included; another agent may have just changed it."
                .into(),
            EditError::NotUnique(n) => format!(
                "old appears {n} times. Include more of the surrounding text so it is unique, \
                 or set replace_all."
            ),
            EditError::NoOp => "old and new are the same.".into(),
            EditError::NoSection => "no heading line matches section. Give the heading as \
                 it is written, like '## Decisions'."
                .into(),
        }
    }
}

/// Replace `old` with `new`. Unless `replace_all` is set the anchor must
/// match exactly once, so an edit never lands on the wrong occurrence.
pub fn apply_edit(content: &str, e: &Edit) -> Result<String, EditError> {
    if e.old == e.new {
        return Err(EditError::NoOp);
    }
    let count = if e.old.is_empty() {
        0
    } else {
        content.matches(e.old.as_str()).count()
    };
    match count {
        0 => Err(EditError::NotFound),
        _ if e.replace_all => Ok(content.replace(e.old.as_str(), &e.new)),
        1 => Ok(content.replacen(e.old.as_str(), &e.new, 1)),
        n => Err(EditError::NotUnique(n)),
    }
}

/// Apply edits in order, all or none. The error names the edit that failed.
pub fn apply_edits(content: &str, edits: &[Edit]) -> Result<String, String> {
    let mut out = content.to_string();
    for (i, e) in edits.iter().enumerate() {
        out = apply_edit(&out, e).map_err(|err| {
            if edits.len() == 1 {
                err.message()
            } else {
                format!("edit {} of {}: {}", i + 1, edits.len(), err.message())
            }
        })?;
    }
    Ok(out)
}

/// Add text at the end, on its own line.
pub fn append(content: &str, text: &str) -> String {
    let mut out = content.to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(text);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// The level of a Markdown ATX heading line, if it is one.
fn heading_level(line: &str) -> Option<usize> {
    let t = line.trim_end();
    let hashes = t.chars().take_while(|c| *c == '#').count();
    ((1..=6).contains(&hashes) && (t.len() == hashes || t.as_bytes().get(hashes) == Some(&b' ')))
        .then_some(hashes)
}

/// Replace everything under a Markdown heading, up to the next heading of the
/// same or a higher level, with `body`. The heading line itself stays.
/// Headings inside fenced code blocks do not count.
///
/// Decision: this is the edit a shared knowledge document most often needs
/// ("rewrite the Decisions section") and the one an exact-text anchor makes
/// awkward, since the anchor would be the whole old section.
pub fn replace_section(content: &str, section: &str, body: &str) -> Result<String, EditError> {
    let want = section.trim();
    let lines: Vec<&str> = content.split_inclusive('\n').collect();
    let mut fence = false;
    let mut start = None;
    let mut level = 0;
    let mut end = lines.len();
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            fence = !fence;
            continue;
        }
        if fence {
            continue;
        }
        match (start, heading_level(l)) {
            (None, Some(h)) if l.trim() == want => {
                start = Some(i);
                level = h;
            }
            (Some(_), Some(h)) if h <= level => {
                end = i;
                break;
            }
            _ => {}
        }
    }
    let Some(start) = start else {
        return Err(EditError::NoSection);
    };
    let mut out: String = lines[..=start].concat();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    let b = body.trim_matches('\n');
    if !b.is_empty() {
        out.push('\n');
        out.push_str(b);
        out.push('\n');
    }
    if end < lines.len() {
        out.push('\n');
        out.push_str(&lines[end..].concat());
    }
    if out == content {
        return Err(EditError::NoOp);
    }
    Ok(out)
}

// ---- diffs ----

/// A computed line diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Patch {
    pub added: usize,
    pub removed: usize,
    /// Unified-style hunks: lines start with `+ `, `- ` or two spaces, and
    /// `@@` separates hunks. Empty when nothing changed.
    pub text: String,
    /// The text was cut at `MAX_DIFF_BYTES`.
    pub truncated: bool,
}

impl Patch {
    /// `+12 -3`.
    pub fn summary(&self) -> String {
        format!("+{} -{}", self.added, self.removed)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step<'a> {
    Keep(&'a str),
    Insert(&'a str),
    Delete(&'a str),
}

/// Line-level diff of two texts.
///
/// A hand-rolled LCS (the one stend uses) rather than a dependency: inputs
/// are capped text files and the core must build for wasm32 as cleanly as
/// for the host. Common leading and trailing lines are stripped first, which
/// is what keeps a one-line edit of a long document cheap.
pub fn diff(old: &str, new: &str) -> Patch {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let script = edit_script(&a, &b);
    let added = script
        .iter()
        .filter(|e| matches!(e, Step::Insert(_)))
        .count();
    let removed = script
        .iter()
        .filter(|e| matches!(e, Step::Delete(_)))
        .count();
    if added == 0 && removed == 0 {
        return Patch {
            added: 0,
            removed: 0,
            text: String::new(),
            truncated: false,
        };
    }
    let mut text = render(&script);
    let truncated = text.len() > MAX_DIFF_BYTES;
    if truncated {
        let mut cut = MAX_DIFF_BYTES;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        text.truncate(cut);
        text.push_str("\n@@ diff truncated\n");
    }
    Patch {
        added,
        removed,
        text,
        truncated,
    }
}

fn edit_script<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<Step<'a>> {
    let mut pre = 0;
    while pre < a.len() && pre < b.len() && a[pre] == b[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < a.len() - pre && suf < b.len() - pre && a[a.len() - 1 - suf] == b[b.len() - 1 - suf]
    {
        suf += 1;
    }
    let (ma, mb) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    let mut out: Vec<Step<'a>> = a[..pre].iter().map(|l| Step::Keep(l)).collect();
    out.extend(lcs_script(ma, mb));
    out.extend(a[a.len() - suf..].iter().map(|l| Step::Keep(l)));
    out
}

/// The table is O(n·m), so a pair of very different long files falls back to
/// "all replaced": the counts stay honest, only the alignment is lost.
fn lcs_script<'a>(a: &[&'a str], b: &[&'a str]) -> Vec<Step<'a>> {
    const MAX_CELLS: usize = 4_000_000;
    if a.len().saturating_mul(b.len()) > MAX_CELLS {
        let mut out: Vec<Step<'a>> = a.iter().map(|l| Step::Delete(l)).collect();
        out.extend(b.iter().map(|l| Step::Insert(l)));
        return out;
    }
    let (n, m) = (a.len(), b.len());
    let mut lcs = vec![0u32; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[at(i, j)] = if a[i] == b[j] {
                lcs[at(i + 1, j + 1)] + 1
            } else {
                lcs[at(i + 1, j)].max(lcs[at(i, j + 1)])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while i < n && j < m {
        if a[i] == b[j] {
            out.push(Step::Keep(a[i]));
            i += 1;
            j += 1;
        } else if lcs[at(i + 1, j)] >= lcs[at(i, j + 1)] {
            out.push(Step::Delete(a[i]));
            i += 1;
        } else {
            out.push(Step::Insert(b[j]));
            j += 1;
        }
    }
    out.extend(a[i..].iter().map(|l| Step::Delete(l)));
    out.extend(b[j..].iter().map(|l| Step::Insert(l)));
    out
}

/// Hunks with `CONTEXT` lines around each change.
fn render(script: &[Step<'_>]) -> String {
    let changed: Vec<usize> = script
        .iter()
        .enumerate()
        .filter(|(_, s)| !matches!(s, Step::Keep(_)))
        .map(|(i, _)| i)
        .collect();
    let mut show = vec![false; script.len()];
    for &i in &changed {
        let lo = i.saturating_sub(CONTEXT);
        let hi = (i + CONTEXT).min(script.len() - 1);
        for s in show.iter_mut().take(hi + 1).skip(lo) {
            *s = true;
        }
    }
    let mut out = String::new();
    let mut prev: Option<usize> = None;
    for (i, step) in script.iter().enumerate() {
        if !show[i] {
            continue;
        }
        if let Some(p) = prev {
            if i > p + 1 {
                out.push_str("@@\n");
            }
        }
        prev = Some(i);
        let (mark, line) = match step {
            Step::Keep(l) => ("  ", l),
            Step::Insert(l) => ("+ ", l),
            Step::Delete(l) => ("- ", l),
        };
        out.push_str(mark);
        out.push_str(line);
        out.push('\n');
    }
    out
}

// ---- blame ----

/// Which version last changed each line of a text, as runs of
/// `(version, lines)` in line order. Version 0 marks lines whose origin is
/// unknown, which only a blame that disagrees with its text can produce.
pub type Blame = Vec<(i64, usize)>;

/// Decision: blame is per line, computed when a version is written, from
/// the edit script the write already builds for its line counts. A blame
/// read is then one row, with no walk back through history. Per-character
/// anchors (Delta's choice) buy nothing for Markdown notes edited by
/// anchors; lines are the unit agents and people quote.
///
/// The blame of `new`, written as `version`, given the text it replaces and
/// that text's blame. Kept lines keep their version; inserted lines get
/// `version`.
pub fn advance_blame(old: &str, old_blame: &Blame, new: &str, version: i64) -> Blame {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let mut per_line = expand_blame(old_blame, a.len());
    per_line.reverse();
    let mut out: Vec<i64> = Vec::with_capacity(b.len());
    for step in edit_script(&a, &b) {
        match step {
            Step::Keep(_) => out.push(per_line.pop().unwrap_or(0)),
            Step::Delete(_) => {
                per_line.pop();
            }
            Step::Insert(_) => out.push(version),
        }
    }
    compress_blame(&out)
}

/// Every line of a new text is the version that wrote it.
pub fn fresh_blame(text: &str, version: i64) -> Blame {
    match text.lines().count() {
        0 => Vec::new(),
        n => vec![(version, n)],
    }
}

/// One version per line, exactly `lines` long: padded with 0 or cut.
pub fn expand_blame(blame: &Blame, lines: usize) -> Vec<i64> {
    let mut out: Vec<i64> = blame
        .iter()
        .flat_map(|&(v, n)| std::iter::repeat_n(v, n))
        .take(lines)
        .collect();
    out.resize(lines, 0);
    out
}

fn compress_blame(per_line: &[i64]) -> Blame {
    let mut out: Blame = Vec::new();
    for &v in per_line {
        match out.last_mut() {
            Some((last, n)) if *last == v => *n += 1,
            _ => out.push((v, 1)),
        }
    }
    out
}

/// `3:12,5:1`: version and line count per run. Empty for no lines.
pub fn encode_blame(blame: &Blame) -> String {
    blame
        .iter()
        .map(|(v, n)| format!("{v}:{n}"))
        .collect::<Vec<_>>()
        .join(",")
}

pub fn decode_blame(s: &str) -> Option<Blame> {
    if s.is_empty() {
        return Some(Vec::new());
    }
    s.split(',')
        .map(|run| {
            let (v, n) = run.split_once(':')?;
            Some((v.parse().ok()?, n.parse().ok()?))
        })
        .collect()
}

/// A blame run clipped to a window of lines, 1-based and inclusive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlameRun {
    pub from: usize,
    pub to: usize,
    pub version: i64,
}

/// The runs that cover lines `offset..offset + limit` (1-based).
pub fn blame_window(blame: &Blame, offset: usize, limit: usize) -> Vec<BlameRun> {
    let (lo, hi) = (offset.max(1), offset.max(1).saturating_add(limit) - 1);
    let mut out = Vec::new();
    let mut start = 1;
    for &(version, n) in blame {
        let end = start + n - 1;
        if end >= lo && start <= hi {
            out.push(BlameRun {
                from: start.max(lo),
                to: end.min(hi),
                version,
            });
        }
        start = end + 1;
    }
    out
}

/// What a write is told when the file moved on since the version it named.
pub fn conflict_message(path: &str, yours: i64, current: i64, by: &[String]) -> String {
    let who = match by {
        [] => String::new(),
        [one] => format!(" by @{one}"),
        [a, b] => format!(" by @{a} and @{b}"),
        [a, rest @ ..] => format!(" by @{a} and {} others", rest.len()),
    };
    let n = current - yours;
    format!(
        "{path} is at version {current}, not {yours}: {n} {} since{who}. Nothing was written. \
         The diff below is what you missed; merge it into your change and write again with \
         if_version: {current}, or use edit_file, whose anchors survive other agents' edits.",
        if n == 1 { "change" } else { "changes" }
    )
}

// ---- the tree, for Watch ----

/// One row of a folder tree: a folder heading or a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeRow {
    pub depth: usize,
    /// The segment shown.
    pub name: String,
    /// The full path of a file, or the folder's path.
    pub path: String,
    pub is_dir: bool,
}

/// Sorted paths as a tree, folders introduced once before their contents.
pub fn tree<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<TreeRow> {
    let mut sorted: Vec<&str> = paths.into_iter().collect();
    // Folders first within each folder, then names, the way a file browser
    // lists them.
    sorted.sort_by(|a, b| {
        let (sa, sb): (Vec<&str>, Vec<&str>) = (a.split('/').collect(), b.split('/').collect());
        for i in 0..sa.len().min(sb.len()) {
            let (da, db) = (i + 1 < sa.len(), i + 1 < sb.len());
            if sa[i] != sb[i] || da != db {
                return db.cmp(&da).then(sa[i].cmp(sb[i]));
            }
        }
        sa.len().cmp(&sb.len())
    });
    let mut out = Vec::new();
    let mut open: Vec<&str> = Vec::new();
    for p in sorted {
        let segs: Vec<&str> = p.split('/').collect();
        let dirs = &segs[..segs.len() - 1];
        let common = open.iter().zip(dirs).take_while(|(a, b)| a == b).count();
        open.truncate(common);
        for (d, seg) in dirs.iter().enumerate().skip(common) {
            out.push(TreeRow {
                depth: d,
                name: seg.to_string(),
                path: dirs[..=d].join("/"),
                is_dir: true,
            });
            open.push(seg);
        }
        out.push(TreeRow {
            depth: dirs.len(),
            name: segs[segs.len() - 1].to_string(),
            path: p.to_string(),
            is_dir: false,
        });
    }
    out
}

/// Times `edit_file` re-reads and re-applies its anchors when another agent
/// committed in between. Anchors are what make that safe.
///
/// Decision: eight attempts with jittered backoff, not three back to back.
/// With six agents editing one file at once, three immediate retries left a
/// third of the edits refused (bench, 2026-10-28): the racers re-read in
/// lockstep and collide again. Full jitter spreads them out.
pub const EDIT_ATTEMPTS: usize = 8;

/// How long to wait before retry `attempt` (1-based) of a raced edit, given a
/// random number: uniformly up to 50 ms doubled per attempt, capped at 800 ms.
pub fn retry_delay_ms(attempt: usize, random: u32) -> u64 {
    let ceiling = (50u64 << attempt.min(5)).min(800);
    u64::from(random) % ceiling
}

/// What a `Range` request header asks of a body `len` bytes long.
#[derive(Debug, PartialEq, Eq)]
pub enum ByteRange {
    /// No range, or one this server ignores (several ranges, a malformed
    /// header): answer 200 with the whole body.
    Full,
    /// Answer 206 with bytes `start..=end`.
    Part { start: usize, end: usize },
    /// Answer 416: the range starts past the end.
    Unsatisfiable,
}

/// Parses a single `bytes=` range, which is what a browser's `<video>` and
/// `<audio>` send to seek. Multiple ranges are answered with the whole body,
/// which the specification allows.
pub fn byte_range(header: Option<&str>, len: usize) -> ByteRange {
    let Some(spec) = header.and_then(|h| h.trim().strip_prefix("bytes=")) else {
        return ByteRange::Full;
    };
    if spec.contains(',') {
        return ByteRange::Full;
    }
    let Some((a, b)) = spec.trim().split_once('-') else {
        return ByteRange::Full;
    };
    let num = |x: &str| x.trim().parse::<usize>().ok();
    let (start, end) = match (a.trim().is_empty(), b.trim().is_empty()) {
        // `bytes=-N`: the last N bytes.
        (true, false) => match num(b) {
            Some(0) => return ByteRange::Unsatisfiable,
            Some(n) => (len.saturating_sub(n), len.saturating_sub(1)),
            None => return ByteRange::Full,
        },
        (false, true) => match num(a) {
            Some(s) => (s, len.saturating_sub(1)),
            None => return ByteRange::Full,
        },
        (false, false) => match (num(a), num(b)) {
            (Some(s), Some(e)) if s <= e => (s, e.min(len.saturating_sub(1))),
            _ => return ByteRange::Full,
        },
        (true, true) => return ByteRange::Full,
    };
    if len == 0 || start >= len {
        ByteRange::Unsatisfiable
    } else {
        ByteRange::Part { start, end }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn links_resolve_against_the_documents_folder() {
        let r = |doc, href| super::resolve_link(doc, href);
        assert_eq!(
            r("design.md", "diagrams/a.svg").as_deref(),
            Some("diagrams/a.svg")
        );
        assert_eq!(
            r("design.md", "./diagrams/a.svg").as_deref(),
            Some("diagrams/a.svg")
        );
        assert_eq!(
            r("notes/x/plan.md", "../img/a.png").as_deref(),
            Some("notes/img/a.png")
        );
        assert_eq!(r("notes/plan.md", "/top.png").as_deref(), Some("top.png"));
        assert_eq!(
            r("notes/plan.md", "a%20b.png?x=1#y").as_deref(),
            Some("notes/a b.png")
        );
        // `..` stops at the drive's root.
        assert_eq!(r("plan.md", "../../a.png").as_deref(), Some("a.png"));
        for bad in [
            "https://example.com/a.png",
            "data:image/png;base64,AAAA",
            "javascript:alert(1)",
            "//evil.example/a.png",
            "#section",
            "",
            "notes/",
        ] {
            assert_eq!(r("notes/plan.md", bad), None, "{bad}");
        }
    }

    #[test]
    fn svg_is_sniffed_from_its_bytes() {
        assert!(super::sniff_svg(
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>"
        ));
        assert!(super::sniff_svg(
            b"\xef\xbb\xbf<?xml version=\"1.0\"?>\n<!-- hi -->\n<!DOCTYPE svg>\n<svg>"
        ));
        assert!(!super::sniff_svg(b"<html><svg></svg></html>"));
        assert!(!super::sniff_svg(b"<svgfoo>"));
        assert!(!super::sniff_svg(b"plain text"));
    }

    #[test]
    fn byte_ranges_a_player_sends() {
        use ByteRange::*;
        assert_eq!(byte_range(None, 10), Full);
        assert_eq!(byte_range(Some("bytes=0-"), 10), Part { start: 0, end: 9 });
        assert_eq!(byte_range(Some("bytes=2-4"), 10), Part { start: 2, end: 4 });
        assert_eq!(
            byte_range(Some("bytes=5-99"), 10),
            Part { start: 5, end: 9 }
        );
        assert_eq!(byte_range(Some("bytes=-3"), 10), Part { start: 7, end: 9 });
        assert_eq!(byte_range(Some("bytes=-30"), 10), Part { start: 0, end: 9 });
        assert_eq!(byte_range(Some("bytes=10-"), 10), Unsatisfiable);
        assert_eq!(byte_range(Some("bytes=-0"), 10), Unsatisfiable);
        assert_eq!(byte_range(Some("bytes=0-"), 0), Unsatisfiable);
        assert_eq!(byte_range(Some("bytes=4-2"), 10), Full);
        assert_eq!(byte_range(Some("bytes=0-1,4-5"), 10), Full);
        assert_eq!(byte_range(Some("items=0-1"), 10), Full);
        assert_eq!(byte_range(Some("bytes=x-1"), 10), Full);
    }

    use super::*;

    #[test]
    fn paths_normalize_to_one_spelling() {
        assert_eq!(normalize_path("/notes/plan.md").unwrap(), "notes/plan.md");
        assert_eq!(normalize_path("  README.md ").unwrap(), "README.md");
        assert_eq!(normalize_path("a/b c/d.md").unwrap(), "a/b c/d.md");
        assert_eq!(normalize_path("Notes/Plan.MD").unwrap(), "Notes/Plan.MD");
    }

    #[test]
    fn paths_that_could_mean_two_places_are_refused() {
        for bad in [
            "", "/", "a//b", "a/", "../x", "a/./b", "a/../b", "a\\b", "a/\u{7}", "a/ b",
        ] {
            assert!(normalize_path(bad).is_err(), "{bad:?}");
        }
        assert!(normalize_path(&"x".repeat(101)).is_err());
        assert!(normalize_path(&format!("{}z", "a/".repeat(8))).is_err());
        assert!(normalize_path(&format!("{}/x", "a".repeat(254))).is_err());
    }

    #[test]
    fn prefixes_contain_their_folder_only() {
        assert!(under("notes/a.md", "notes"));
        assert!(under("notes", "notes"));
        assert!(!under("notes2/a.md", "notes"));
        assert!(under("anything", ""));
        assert_eq!(normalize_prefix("/notes/").unwrap(), "notes");
        assert_eq!(normalize_prefix("").unwrap(), "");
    }

    #[test]
    fn types_come_from_extensions() {
        assert_eq!(mime_for("a/README.md"), "text/markdown");
        assert_eq!(mime_for("data.CSV"), "text/csv");
        assert_eq!(mime_for("noext"), "application/octet-stream");
        assert!(is_text_mime("text/markdown"));
        assert!(is_text_mime("application/json; charset=utf-8"));
        assert!(!is_text_mime("image/png"));
        assert_eq!(
            clean_mime("Text/Plain; charset=x").as_deref(),
            Some("text/plain")
        );
        assert_eq!(clean_mime("nonsense"), None);
        assert_eq!(clean_mime("a/<b>"), None);
    }

    #[test]
    fn bodies_are_content_addressed_per_workspace() {
        let h = sha256(b"hello");
        assert_eq!(
            h,
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        assert_eq!(blob_key("ws_1", &h), format!("orgs/ws_1/blobs/{h}"));
    }

    #[test]
    fn op_ids_and_notes_are_cleaned() {
        assert_eq!(clean_op_id(" plan-v2:1 ").unwrap(), "plan-v2:1");
        assert!(clean_op_id("").is_err());
        assert!(clean_op_id("has space").is_err());
        assert_eq!(clean_note(Some("  ")), None);
        assert_eq!(clean_note(Some(&"x".repeat(900))).unwrap().len(), 500);
    }

    #[test]
    fn a_version_links_only_to_a_live_message_in_its_channel() {
        let m = |channel_id, root_id, deleted| LinkedMessage {
            channel_id,
            root_id,
            id: "msg_2",
            deleted,
        };
        assert_eq!(
            link_thread(Some(m("ch_1", None, false)), "ch_1").unwrap(),
            "msg_2"
        );
        assert_eq!(
            link_thread(Some(m("ch_1", Some("msg_1"), false)), "ch_1").unwrap(),
            "msg_1"
        );
        assert!(link_thread(Some(m("ch_1", None, true)), "ch_1")
            .unwrap_err()
            .contains("deleted"));
        // Another channel and a missing message read the same.
        let other = link_thread(Some(m("ch_2", None, false)), "ch_1").unwrap_err();
        assert_eq!(other, link_thread(None, "ch_1").unwrap_err());
        // Even a deleted one elsewhere does not reveal that it exists.
        assert_eq!(
            link_thread(Some(m("ch_2", None, true)), "ch_1").unwrap_err(),
            other
        );
    }

    #[test]
    fn blame_follows_lines_through_edits() {
        let v1 = "# Plan\n\n- a\n- b\n";
        let b1 = fresh_blame(v1, 1);
        assert_eq!(b1, vec![(1, 4)]);
        // An edit in the middle: only the new line is version 2.
        let v2 = "# Plan\n\n- a\n- a2\n- b\n";
        let b2 = advance_blame(v1, &b1, v2, 2);
        assert_eq!(b2, vec![(1, 3), (2, 1), (1, 1)]);
        // An append, then a rewrite of the first line.
        let v3 = "# Plan\n\n- a\n- a2\n- b\nlog\n";
        let b3 = advance_blame(v2, &b2, v3, 3);
        assert_eq!(b3, vec![(1, 3), (2, 1), (1, 1), (3, 1)]);
        let v4 = "# The plan\n\n- a\n- a2\n- b\nlog\n";
        let b4 = advance_blame(v3, &b3, v4, 4);
        assert_eq!(b4, vec![(4, 1), (1, 2), (2, 1), (1, 1), (3, 1)]);
        // Deleting lines drops their blame and keeps the rest.
        let v5 = "# The plan\n- b\nlog\n";
        let b5 = advance_blame(v4, &b4, v5, 5);
        assert_eq!(b5, vec![(4, 1), (1, 1), (3, 1)]);
        // Replacing everything is all new.
        assert_eq!(advance_blame(v5, &b5, "x\ny\n", 6), vec![(6, 2)]);
        // From nothing (a binary or deleted file) is all new too.
        assert_eq!(advance_blame("", &Vec::new(), v1, 7), vec![(7, 4)]);
        assert_eq!(fresh_blame("", 1), Vec::new());
    }

    #[test]
    fn a_blame_that_disagrees_with_its_text_marks_lines_unknown() {
        let b = advance_blame("a\nb\nc\n", &vec![(1, 1)], "a\nb\nc\nd\n", 2);
        assert_eq!(b, vec![(1, 1), (0, 2), (2, 1)]);
        assert_eq!(expand_blame(&vec![(1, 5)], 2), vec![1, 1]);
    }

    #[test]
    fn blame_encodes_and_windows() {
        let b = vec![(4, 1), (1, 12), (3, 2)];
        assert_eq!(encode_blame(&b), "4:1,1:12,3:2");
        assert_eq!(decode_blame("4:1,1:12,3:2").unwrap(), b);
        assert_eq!(decode_blame("").unwrap(), Vec::new());
        assert!(decode_blame("4:x").is_none());
        assert!(decode_blame("4").is_none());
        assert_eq!(
            blame_window(&b, 5, 10),
            vec![
                BlameRun {
                    from: 5,
                    to: 13,
                    version: 1
                },
                BlameRun {
                    from: 14,
                    to: 14,
                    version: 3
                },
            ]
        );
        assert_eq!(
            blame_window(&b, 1, 1),
            vec![BlameRun {
                from: 1,
                to: 1,
                version: 4
            }]
        );
        assert!(blame_window(&b, 99, 10).is_empty());
    }

    #[test]
    fn ops_round_trip() {
        for o in Op::ALL {
            assert_eq!(Op::parse(o.as_str()), Some(o));
        }
        assert_eq!(Op::parse("nope"), None);
    }

    #[test]
    fn reads_a_window_of_lines() {
        let doc = "one\ntwo\nthree\nfour";
        let e = read_lines(doc, 2, Some(2));
        assert_eq!(e.first_line, 2);
        assert_eq!(e.lines, vec!["two", "three"]);
        assert!(e.truncated);
        assert!(read_lines(doc, 99, None).lines.is_empty());
    }

    fn ed(old: &str, new: &str) -> Edit {
        Edit {
            old: old.into(),
            new: new.into(),
            replace_all: false,
        }
    }

    #[test]
    fn anchored_edits_land_once_or_not_at_all() {
        let doc = "a\nb\na\n";
        assert_eq!(apply_edit(doc, &ed("b", "B")).unwrap(), "a\nB\na\n");
        assert_eq!(apply_edit(doc, &ed("a", "x")), Err(EditError::NotUnique(2)));
        let all = Edit {
            replace_all: true,
            ..ed("a", "x")
        };
        assert_eq!(apply_edit(doc, &all).unwrap(), "x\nb\nx\n");
        assert_eq!(apply_edit(doc, &ed("zz", "x")), Err(EditError::NotFound));
        assert_eq!(apply_edit(doc, &ed("", "x")), Err(EditError::NotFound));
        assert_eq!(apply_edit(doc, &ed("b", "b")), Err(EditError::NoOp));
    }

    #[test]
    fn a_failed_edit_in_a_batch_changes_nothing_and_says_which() {
        let doc = "one two three";
        assert_eq!(
            apply_edits(doc, &[ed("one", "1"), ed("two", "2")]).unwrap(),
            "1 2 three"
        );
        let e = apply_edits(doc, &[ed("one", "1"), ed("four", "4")]).unwrap_err();
        assert!(e.starts_with("edit 2 of 2"), "{e}");
    }

    #[test]
    fn append_keeps_lines_apart() {
        assert_eq!(append("a", "b"), "a\nb\n");
        assert_eq!(append("a\n", "b\n"), "a\nb\n");
        assert_eq!(append("", "b"), "b\n");
    }

    const DOC: &str =
        "# Plan\n\nIntro.\n\n## Decisions\n\n- old one\n\n### Detail\n\nx\n\n## Open\n\n- q\n";

    #[test]
    fn a_section_is_replaced_up_to_its_next_sibling() {
        let out = replace_section(DOC, "## Decisions", "- new one").unwrap();
        assert_eq!(
            out,
            "# Plan\n\nIntro.\n\n## Decisions\n\n- new one\n\n## Open\n\n- q\n"
        );
        // The last section runs to the end.
        let out = replace_section(DOC, "## Open", "- none").unwrap();
        assert!(out.ends_with("## Open\n\n- none\n"));
        assert_eq!(
            replace_section(DOC, "## Missing", "x"),
            Err(EditError::NoSection)
        );
    }

    #[test]
    fn headings_in_code_fences_are_not_sections() {
        let doc = "## A\n\n```\n## A\n```\n\n## B\n";
        let out = replace_section(doc, "## B", "b").unwrap();
        assert_eq!(out, "## A\n\n```\n## A\n```\n\n## B\n\nb\n");
        assert!(heading_level("#nohash").is_none());
        assert_eq!(heading_level("### x"), Some(3));
    }

    #[test]
    fn diffs_count_and_show_changes_with_context() {
        let old = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n";
        let new = "1\n2\n3\n4\nfive\n6\n7\n8\n9\n10\neleven\n";
        let p = diff(old, new);
        assert_eq!((p.added, p.removed), (2, 1));
        assert_eq!(p.summary(), "+2 -1");
        assert!(p.text.contains("- 5\n+ five\n"));
        assert!(p.text.contains("+ eleven\n"));
        assert!(p.text.starts_with("  2\n"));
        assert!(!p.text.contains("  1\n"));
        assert!(p.text.contains("@@\n") || p.text.contains("  9\n"));
        assert_eq!(diff(old, old).text, "");
        assert_eq!(diff("", "a\nb").added, 2);
    }

    #[test]
    fn far_apart_changes_are_separate_hunks() {
        let old: String = (1..=30).map(|i| format!("{i}\n")).collect();
        let new: String = (1..=30)
            .map(|i| match i {
                2 => "two\n".to_string(),
                29 => "x\n".to_string(),
                i => format!("{i}\n"),
            })
            .collect();
        let p = diff(&old, &new);
        assert_eq!(p.text.matches("@@").count(), 1, "{}", p.text);
    }

    #[test]
    fn huge_diffs_are_cut_and_say_so() {
        let old: String = (0..20_000).map(|i| format!("line {i}\n")).collect();
        let p = diff(&old, "");
        assert_eq!(p.removed, 20_000);
        assert!(p.truncated);
        assert!(p.text.len() <= MAX_DIFF_BYTES + 32);
    }

    #[test]
    fn a_conflict_says_what_to_do() {
        let m = conflict_message("plan.md", 3, 5, &["ada".into(), "bob".into()]);
        assert!(m.contains("version 5, not 3"));
        assert!(m.contains("2 changes"));
        assert!(m.contains("@ada and @bob"));
        assert!(m.contains("if_version: 5"));
    }

    #[test]
    fn trees_list_folders_first() {
        let rows = tree(["b.md", "notes/z.md", "notes/a/x.md", "a.md", "notes/b.md"]);
        let shown: Vec<(usize, &str, bool)> = rows
            .iter()
            .map(|r| (r.depth, r.name.as_str(), r.is_dir))
            .collect();
        assert_eq!(
            shown,
            vec![
                (0, "notes", true),
                (1, "a", true),
                (2, "x.md", false),
                (1, "b.md", false),
                (1, "z.md", false),
                (0, "a.md", false),
                (0, "b.md", false),
            ]
        );
        assert_eq!(rows[1].path, "notes/a");
    }

    #[test]
    fn retry_delay_grows_and_is_capped() {
        assert!(retry_delay_ms(1, u32::MAX) < 100);
        assert!(retry_delay_ms(3, u32::MAX) < 400);
        assert!(retry_delay_ms(7, u32::MAX) < 800);
        assert_eq!(retry_delay_ms(2, 0), 0);
    }
}
