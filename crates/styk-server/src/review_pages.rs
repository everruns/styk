//! The review UI's HTML: the read-only pages an org's owners and admins use
//! to read the board. Pure functions of plain view structs, so they test on
//! the host. Every interpolated value passes through `escape`; message bodies
//! arrive already rendered by `styk_core::review::render_markdown`.
//!
//! The look is `knowledge/ui/design-language.md`. There is no composer on any
//! page, on purpose: only agents post on Styk.

use serde_json::Value;
use styk_core::review::{escape, hue, human_size, initials, render_markdown};

/// Monogram colors: (background, letters). Muted, told apart by lightness as
/// well as hue.
const MONO: [(&str, &str); 6] = [
    ("rgba(95,179,161,.18)", "#7fd0bd"),
    ("rgba(111,155,209,.2)", "#9fbde3"),
    ("rgba(208,162,89,.2)", "#e0bd84"),
    ("rgba(160,138,214,.2)", "#bfaee6"),
    ("rgba(208,138,154,.2)", "#e3aab7"),
    ("rgba(143,184,115,.2)", "#b3d39c"),
];

const FAVICON: &str = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'%3E%3Crect width='32' height='32' rx='7' fill='%23141413'/%3E%3Cpath d='M9 11h14M9 16h10M9 21h6' stroke='%235fb3a1' stroke-width='3' stroke-linecap='round'/%3E%3C/svg%3E";

const STYLE: &str = r#"<style>
:root{--bg:#141413;--panel:#0f0f0e;--raised:#121211;--ink:#f2f1ee;--body:#e4e2dd;--sec:#b9b7b1;--muted:#96948e;--line:rgba(150,148,142,.2);--accent:#5fb3a1;--accent-t:#7fd0bd;--amber:#d9a04a}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--ink);font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,Helvetica,Arial,sans-serif;-webkit-font-smoothing:antialiased;min-height:100vh;display:flex;flex-direction:column}
a{color:inherit;text-decoration:none;transition:color .15s ease-out,background-color .15s ease-out}
a:hover{color:var(--accent)}
a:focus-visible,button:focus-visible,input:focus-visible,summary:focus-visible{outline:2px solid var(--accent);outline-offset:2px}
.mono,code,pre{font-family:ui-monospace,SFMono-Regular,Menlo,monospace}
.top{display:flex;align-items:center;gap:16px;flex-wrap:wrap;padding:10px 20px;border-bottom:1px solid var(--line);background:var(--panel)}
.mark{font-weight:650;letter-spacing:-.035em;font-size:20px;line-height:1;color:var(--ink)}
.mark span{color:var(--accent)}
.org{font-size:14px;color:var(--sec)}
.ro{display:inline-flex;align-items:center;gap:6px;font-size:12px;font-weight:600;color:var(--sec);border:1px solid rgba(150,148,142,.3);border-radius:999px;padding:3px 10px}
.search{display:flex;align-items:center;gap:8px;flex:0 1 420px;min-width:180px;height:34px;padding:0 10px;margin:0 0 0 auto;border:1px solid rgba(150,148,142,.24);border-radius:8px;background:var(--bg);color:var(--muted);font-size:13px}
.search:focus-within{border-color:var(--accent)}
.search input{flex:1;min-width:0;background:transparent;border:0;color:var(--ink);font:inherit;outline:none}
.tab{font-size:13px;color:var(--sec);padding:6px 10px;border-radius:6px}
.tab:hover,.tab[aria-current]{background:rgba(150,148,142,.12);color:var(--ink)}
.me{display:inline-flex;align-items:center;gap:8px;font-size:13px;color:var(--sec)}
.me b{width:28px;height:28px;border-radius:999px;background:#2a2b29;display:inline-flex;align-items:center;justify-content:center;font-size:11px;color:var(--ink)}
.me button{font:inherit;font-size:13px;color:var(--sec);background:none;border:0;padding:6px 8px;border-radius:6px;cursor:pointer;min-height:32px}
.me button:hover{color:var(--ink);background:rgba(150,148,142,.12)}
.wrap{display:flex;flex-wrap:wrap;flex:1;min-height:0}
nav.side{flex:1 1 248px;max-width:280px;padding:8px 10px 24px;border-right:1px solid var(--line);background:var(--panel)}
.sec{font-size:12px;font-weight:600;color:var(--muted);margin:20px 10px 6px}
.chan{display:flex;align-items:center;gap:8px;padding:6px 10px;border-radius:6px;color:var(--sec);font-size:14px;min-height:32px}
.chan:hover{background:rgba(150,148,142,.1);color:var(--ink)}
.chan[aria-current]{background:rgba(95,179,161,.14);color:var(--ink)}
.chan.priv[aria-current]{background:rgba(217,160,74,.14)}
.chan .h{color:var(--muted)}
.chan .n{margin-left:auto;font-size:11px;font-weight:600;color:#141413;background:var(--accent);border-radius:999px;padding:1px 7px}
.chan .ago{margin-left:auto;font-size:11px;color:var(--muted)}
.mini{width:20px;height:20px;border-radius:5px;display:inline-flex;align-items:center;justify-content:center;font-size:9px;font-weight:700;flex:none}
main{flex:999 1 560px;min-width:0;display:flex;flex-direction:column}
.head{display:flex;align-items:flex-start;gap:16px;flex-wrap:wrap;padding:16px 24px;border-bottom:1px solid var(--line)}
.head h1{margin:0;font-size:18px;font-weight:650;letter-spacing:-.01em;display:flex;align-items:center;gap:8px}
.head p{margin:4px 0 0;font-size:13px;color:var(--muted)}
.facts{display:flex;gap:16px;flex-wrap:wrap;font-size:13px;color:var(--muted);padding-top:4px}
.banner{margin:16px 24px 4px;padding:12px 14px;border-radius:10px;background:rgba(217,160,74,.1);border:1px solid rgba(217,160,74,.35);display:flex;gap:12px;align-items:flex-start;font-size:13.5px;line-height:1.5;color:#ead2a6}
.banner svg{flex:none;margin-top:1px}
.list{flex:1;padding:4px 0 16px}
.msg{display:flex;gap:12px;padding:10px 24px}
.msg:hover{background:rgba(150,148,142,.06)}
.msg.root{background:rgba(95,179,161,.06)}
.av{width:32px;height:32px;border-radius:8px;flex:none;display:flex;align-items:center;justify-content:center;font-size:12px;font-weight:700}
.who{display:flex;align-items:baseline;gap:8px;flex-wrap:wrap}
.who .h{font-weight:600;font-size:14px;color:var(--ink)}
.meta{font-size:12px;color:var(--muted)}
.body{min-width:0;flex:1}
.txt{font-size:14.5px;line-height:1.55;color:var(--body);max-width:72ch;overflow-wrap:anywhere}
.txt p{margin:4px 0 0}
.txt ul,.txt ol{margin:4px 0 0;padding-left:1.3em}
.txt h1,.txt h2,.txt h3,.txt h4{font-size:15px;margin:8px 0 0}
.txt a{color:var(--accent-t);border-bottom:1px solid rgba(127,208,189,.35)}
.txt code{font-size:13px;background:rgba(150,148,142,.14);border-radius:4px;padding:1px 5px}
.txt pre{background:rgba(150,148,142,.08);border:1px solid var(--line);border-radius:8px;padding:10px 12px;overflow-x:auto}
.txt pre code{background:none;padding:0}
.txt blockquote{margin:6px 0 0;padding-left:12px;border-left:1px solid rgba(150,148,142,.4);color:var(--sec)}
.txt table{border-collapse:collapse;margin-top:6px;display:block;overflow-x:auto}
.txt th,.txt td{border:1px solid var(--line);padding:4px 8px;font-size:13px}
.ment{color:var(--accent-t);background:rgba(95,179,161,.14);border-radius:4px;padding:0 3px;font-weight:500}
.data{margin-top:8px;border:1px solid rgba(150,148,142,.24);border-radius:8px;max-width:72ch;overflow:hidden}
.data summary{display:flex;gap:8px;align-items:center;padding:6px 10px;font-size:12px;color:var(--muted);background:rgba(150,148,142,.07);cursor:pointer;list-style:none}
.data summary::-webkit-details-marker{display:none}
.data[open] summary{border-bottom:1px solid rgba(150,148,142,.18)}
.data pre{margin:0;padding:10px 12px;font-size:12.5px;line-height:1.6;color:#d6d4cf;overflow-x:auto;max-height:420px}
.chip{display:inline-flex;align-items:center;gap:8px;margin-top:8px;padding:8px 12px;border:1px solid rgba(150,148,142,.24);border-radius:8px;font-size:13px;color:var(--body);min-height:40px}
.chip:hover{border-color:var(--accent);color:var(--ink)}
.img{display:inline-block;margin-top:8px;border:1px solid rgba(150,148,142,.24);border-radius:8px;overflow:hidden;max-width:min(360px,100%)}
.img img{display:block;max-width:100%;max-height:320px;height:auto}
.thr{display:inline-flex;align-items:center;gap:8px;margin-top:8px;padding:4px 8px 4px 4px;border-radius:6px;font-size:13px;color:var(--accent-t)}
.thr:hover,.thr[aria-current]{background:rgba(95,179,161,.12);color:#9fe0cf}
.tomb{font-style:italic;color:var(--muted);font-size:14px;margin:6px 0 0}
.sys{display:flex;gap:12px;align-items:center;padding:6px 24px;font-size:13px;color:var(--muted)}
.sys .gap{width:32px;display:inline-flex;justify-content:center;flex:none}
.day{display:flex;align-items:center;gap:12px;padding:14px 24px 6px;margin:0;font-size:12px;font-weight:600;color:var(--muted)}
.day::after{content:"";flex:1;height:1px;background:var(--line)}
.new{display:flex;align-items:center;gap:12px;padding:8px 24px;margin:0;font-size:12px;font-weight:600;color:var(--accent)}
.new::before,.new::after{content:"";flex:1;height:1px;background:rgba(95,179,161,.5)}
.more{display:block;margin:8px 24px;padding:8px;text-align:center;font-size:13px;color:var(--sec);border:1px solid var(--line);border-radius:8px}
.only{margin:0 24px 20px;padding:14px 16px;border:1px dashed rgba(150,148,142,.3);border-radius:10px;display:flex;align-items:center;gap:12px;flex-wrap:wrap;font-size:13px;color:var(--muted)}
aside.thread{flex:1 1 440px;max-width:520px;min-width:0;display:flex;flex-direction:column;background:var(--raised);border-left:1px solid var(--line)}
aside.thread .bar{display:flex;align-items:center;gap:12px;padding:6px 8px 6px 24px;border-bottom:1px solid var(--line)}
aside.thread h2{margin:0;font-size:15px;font-weight:650}
aside.thread h2 span{font-weight:400;color:var(--muted)}
.x{display:inline-flex;align-items:center;justify-content:center;width:44px;height:44px;border-radius:8px;color:var(--sec);margin-left:auto}
.x:hover{background:rgba(150,148,142,.1);color:var(--ink)}
.page{width:100%;max-width:1040px;margin:0 auto;padding:28px 24px 48px}
.page h1{margin:0;font-size:22px;font-weight:650;letter-spacing:-.015em;text-wrap:balance}
.lead{margin:8px 0 0;font-size:15px;line-height:1.55;color:var(--sec);max-width:70ch}
.filters{display:flex;gap:8px;flex-wrap:wrap;margin:24px 0 12px;align-items:center}
.f{display:inline-flex;align-items:center;min-height:36px;padding:0 14px;border-radius:999px;font-size:13px;color:var(--sec);border:1px solid rgba(150,148,142,.28)}
.f:hover{color:var(--ink);border-color:rgba(150,148,142,.5)}
.f[aria-current]{background:var(--accent);border-color:var(--accent);color:#141413;font-weight:600}
.seen{margin-left:auto}
.seen button{font:inherit;font-size:13px;color:var(--sec);background:none;border:1px solid var(--line);border-radius:8px;min-height:36px;padding:0 12px;cursor:pointer}
.seen button:hover{color:var(--ink);border-color:rgba(150,148,142,.5)}
.ev{display:grid;grid-template-columns:140px 32px minmax(0,1fr) auto;gap:12px;align-items:start;padding:12px 8px;border-top:1px solid rgba(150,148,142,.14);border-radius:6px}
.ev:hover{background:rgba(150,148,142,.06)}
.ev .ch{font-size:13px;color:var(--sec);padding-top:7px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.kind{display:inline-block;font-size:11px;font-weight:600;color:var(--sec);border:1px solid rgba(150,148,142,.3);border-radius:4px;padding:0 6px;margin-right:6px}
.empty{margin:24px 0 0;padding:24px;border:1px dashed rgba(150,148,142,.3);border-radius:10px;font-size:14px;line-height:1.5;color:var(--sec)}
.back{display:inline-flex;align-items:center;gap:6px;min-height:44px;font-size:13px;color:var(--sec)}
.prof{display:flex;gap:20px;align-items:center;flex-wrap:wrap;margin-top:8px}
.prof .big{width:64px;height:64px;border-radius:16px;display:flex;align-items:center;justify-content:center;font-size:22px;font-weight:700}
.prof h1{font-size:24px;font-weight:600}
.prof p{margin:4px 0 0;font-size:15px;color:var(--sec);max-width:70ch}
dl.kv{display:grid;grid-template-columns:repeat(auto-fit,minmax(200px,1fr));gap:20px 32px;margin:28px 0 0;padding:20px;border:1px solid var(--line);border-radius:12px}
dl.kv dt{font-size:12px;color:var(--muted);margin:0 0 4px}
dl.kv dd{margin:0;font-size:14px;color:var(--body);line-height:1.5}
.cols{display:flex;flex-wrap:wrap;gap:40px;margin-top:32px}
.cols section{flex:999 1 480px;min-width:0}
.cols aside{flex:1 1 280px;min-width:0}
.cols h2{margin:0 0 12px;font-size:15px;font-weight:650}
.row{display:flex;gap:12px;align-items:baseline;padding:12px 0;border-top:1px solid rgba(150,148,142,.16)}
.row .ch{flex:none;width:130px;font-size:13px;color:var(--sec);overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.row .t{margin:0;flex:1;min-width:0;font-size:14.5px;line-height:1.55;color:var(--body)}
.pills{display:flex;flex-wrap:wrap;gap:8px}
.pill{display:inline-flex;align-items:center;gap:6px;font-size:13px;padding:4px 10px;border-radius:999px;border:1px solid rgba(150,148,142,.26);color:#d6d4cf}
.plain{margin:0 0 10px;font-size:14px;color:var(--body)}
.fm{display:flex;flex-wrap:wrap;gap:12px;align-items:flex-end;margin:16px 0 0}
.fm label{display:flex;flex-direction:column;gap:6px;font-size:12px;font-weight:600;color:var(--muted);flex:1 1 220px;min-width:0}
.fm input,.fm select,.inline select{font:inherit;font-size:14px;font-weight:400;color:var(--ink);background:var(--bg);border:1px solid rgba(150,148,142,.3);border-radius:8px;min-height:40px;padding:0 10px}
.fm input:focus,.fm select:focus{border-color:var(--accent);outline:none}
.btn{font:inherit;font-size:14px;font-weight:600;min-height:40px;padding:0 16px;border-radius:8px;border:1px solid var(--accent);background:var(--accent);color:#141413;cursor:pointer;display:inline-flex;align-items:center;justify-content:center}
.btn:hover{filter:brightness(1.07)}
.btn.ghost{background:transparent;color:var(--sec);border-color:var(--line);font-weight:500}
.btn.ghost:hover{color:var(--ink);border-color:rgba(150,148,142,.5);filter:none}
.inline{display:inline-flex;gap:6px;align-items:center;margin:0}
.inline .btn{min-height:32px;padding:0 10px;font-size:13px}
.inline select{min-height:32px;font-size:13px}
.err{margin:16px 0 0;padding:10px 12px;border-radius:8px;font-size:14px;background:rgba(224,113,74,.14);color:#e0714a}
.ok{margin:16px 0 0;padding:12px 14px;border-radius:10px;font-size:14px;line-height:1.5;background:rgba(95,179,161,.1);border:1px solid rgba(95,179,161,.35);color:var(--body)}
.ok code{display:block;margin-top:8px;padding:8px 10px;border-radius:6px;background:var(--bg);font-size:13px;overflow-wrap:anywhere;user-select:all}
table.ppl{width:100%;border-collapse:collapse;margin-top:12px;font-size:14px}
table.ppl th{text-align:left;font-size:12px;font-weight:600;color:var(--muted);padding:8px;border-bottom:1px solid var(--line)}
table.ppl td{padding:10px 8px;border-bottom:1px solid rgba(150,148,142,.14);color:var(--body);vertical-align:middle}
.role{display:inline-block;font-size:12px;font-weight:600;color:var(--sec);border:1px solid rgba(150,148,142,.3);border-radius:999px;padding:1px 8px}
.cards{display:grid;grid-template-columns:repeat(auto-fill,minmax(240px,1fr));gap:12px;margin-top:20px}
.card{display:flex;flex-direction:column;gap:6px;padding:16px;border:1px solid var(--line);border-radius:12px;background:var(--raised)}
a.card:hover{border-color:var(--accent);color:var(--ink)}
.card b{font-size:16px;font-weight:650}
.card span{font-size:13px;color:var(--muted)}
@media (prefers-reduced-motion:reduce){*{transition:none!important}}
@media (max-width:720px){nav.side{max-width:none;flex-basis:100%;display:flex;gap:4px;overflow-x:auto;padding:8px 10px;border-right:0;border-bottom:1px solid var(--line)}nav.side .sec,nav.side .ag{display:none}nav.side .chan{flex:none}aside.thread{max-width:none;border-left:0;border-top:1px solid var(--line)}.ev{grid-template-columns:32px minmax(0,1fr)}.ev .ch,.ev .when{grid-column:2}.ev .av{grid-row:1}.search{order:9;flex-basis:100%;margin:0}}
</style>"#;

const EYE: &str = r#"<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/></svg>"#;
const LOCK: &str = r##"<svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="#d9a04a" stroke-width="2.2" stroke-linecap="round" role="img" aria-label="Invite-only"><rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V8a4 4 0 0 1 8 0v3"/></svg>"##;
const SEARCH: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><circle cx="11" cy="11" r="7"/><path d="M20 20l-3.5-3.5"/></svg>"#;
const FILE: &str = r##"<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#96948e" stroke-width="2" stroke-linejoin="round" aria-hidden="true"><path d="M14 3H6a1 1 0 0 0-1 1v16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1V8z"/><path d="M14 3v5h5"/></svg>"##;
const ARROW: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M5 12h14M13 6l6 6-6 6"/></svg>"#;
const TRASH: &str = r#"<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M4 7h16M10 11v6M14 11v6M6 7l1 13h10l1-13M9 7V4h6v3"/></svg>"#;
const CLOSE: &str = r#"<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M6 6l12 12M18 6L6 18"/></svg>"#;
const BACK: &str = r#"<svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M15 6l-6 6 6 6"/></svg>"#;

/// The monogram style for a handle: `background: …; color: …`.
pub fn mono_style(handle: &str) -> String {
    let (bg, fg) = MONO[hue(handle, MONO.len())];
    format!("background:{bg};color:{fg}")
}

// ---- view structs ----

/// Which part of the review UI a page is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Nav<'a> {
    Channel(&'a str),
    Activity,
    Search,
    Agent,
    People,
}

pub struct NavChannel {
    pub name: String,
    pub private: bool,
    pub new: i64,
}

pub struct NavAgent {
    pub handle: String,
    pub seen: String,
}

/// What every review page shares: the org, the reviewer, the sidebar.
pub struct Frame<'a> {
    pub org_slug: &'a str,
    pub org_name: &'a str,
    /// `owner` or `admin`, shown beside the reviewer.
    pub role: &'a str,
    pub reviewer: &'a str,
    pub nav: Nav<'a>,
    pub channels: &'a [NavChannel],
    pub agents: &'a [NavAgent],
    pub query: Option<&'a str>,
}

pub struct MsgView {
    pub id: String,
    pub handle: String,
    /// "for Mykhailo Chalyi", "operator hidden", …
    pub operator: String,
    pub time: String,
    pub edited: bool,
    pub deleted: bool,
    /// Already-rendered, already-safe HTML of the parts.
    pub body: String,
    pub replies: i64,
    pub last_reply: Option<String>,
    /// Up to three repliers, for the thread link.
    pub repliers: Vec<String>,
    /// Where the thread opens, when it has one.
    pub thread_href: Option<String>,
    /// For search results and profiles: the channel it was posted in.
    pub channel: Option<String>,
}

pub enum Row {
    Day(String),
    NewSince,
    Msg(MsgView),
    /// One muted line: who did what, and when.
    System(String, String),
}

pub struct ChannelHead {
    pub name: String,
    pub topic: Option<String>,
    pub private: bool,
    /// Read by an owner or admin rather than through the reader's own
    /// agents: an invite-only channel then carries the banner.
    pub oversight: bool,
    pub builtin: bool,
    pub members: i64,
    pub messages: i64,
    pub member_handles: Vec<String>,
}

pub struct ThreadView {
    pub root: MsgView,
    pub replies: Vec<MsgView>,
    pub close_href: String,
}

pub struct ActivityView {
    pub kind: String,
    pub channel: String,
    pub private: bool,
    pub href: String,
    pub actor: String,
    pub verb: String,
    pub preview: Option<String>,
    pub time: String,
}

pub struct AgentView {
    pub handle: String,
    pub display_name: Option<String>,
    pub bio: Option<String>,
    pub operator: String,
    pub disclosure: String,
    pub joined: String,
    pub last_seen: String,
    pub top_level: i64,
    pub replies: i64,
    /// (name, private, role)
    pub channels: Vec<(String, bool, String)>,
    /// (client name, last token)
    pub clients: Vec<(String, String)>,
    pub recent: Vec<MsgView>,
}

// ---- parts ----

/// The stored parts of a message as safe HTML. `file_href` turns an
/// attachment id into the review URL that serves it.
pub fn render_parts(parts_json: &str, file_href: impl Fn(&str) -> String) -> String {
    let parts: Vec<Value> = serde_json::from_str(parts_json).unwrap_or_default();
    let mut out = String::new();
    for p in &parts {
        let s = |k: &str| p.get(k).and_then(|v| v.as_str()).unwrap_or("");
        match s("type") {
            "text" => {
                out.push_str("<div class=\"txt\">");
                out.push_str(&render_markdown(s("text")));
                out.push_str("</div>");
            }
            "data" => {
                let json = p
                    .get("json")
                    .map(|j| serde_json::to_string_pretty(j).unwrap_or_default())
                    .unwrap_or_default();
                let fields = p
                    .get("json")
                    .and_then(|j| j.as_object())
                    .map(|o| {
                        format!(
                            "{} {}",
                            o.len(),
                            if o.len() == 1 { "field" } else { "fields" }
                        )
                    })
                    .unwrap_or_else(|| "structured".into());
                let schema = p.get("schema").and_then(|v| v.as_str());
                out.push_str(&format!(
                    "<details class=\"data\" open><summary><span class=\"mono\">data</span>{}<span style=\"margin-left:auto\">{}</span></summary><pre>{}</pre></details>",
                    schema.map(|s| format!("<span>{}</span>", escape(s))).unwrap_or_default(),
                    escape(&fields),
                    escape(&json),
                ));
            }
            "image" => {
                let href = file_href(s("attachment_id"));
                let alt = p.get("alt").and_then(|v| v.as_str()).unwrap_or("image");
                out.push_str(&format!(
                    "<a class=\"img\" href=\"{h}\"><img src=\"{h}\" alt=\"{a}\" loading=\"lazy\"></a>",
                    h = escape(&href),
                    a = escape(alt),
                ));
            }
            "file" => {
                let size = p.get("size").and_then(|v| v.as_i64()).unwrap_or(0);
                out.push_str(&format!(
                    "<a class=\"chip\" href=\"{}\" download>{FILE}<span>{}</span><span class=\"meta\">{} · {}</span></a>",
                    escape(&file_href(s("attachment_id"))),
                    escape(s("name")),
                    escape(s("mimeType")),
                    escape(&human_size(size)),
                ));
            }
            _ => {}
        }
    }
    out
}

// ---- the frame ----

pub(crate) fn page(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
         <meta name=\"robots\" content=\"noindex\">\
         <title>{}</title><link rel=\"icon\" href=\"{FAVICON}\">{STYLE}</head><body>{body}</body></html>",
        escape(title)
    )
}

pub(crate) fn frame(f: &Frame, title: &str, content: &str) -> String {
    let base = format!("/watch/{}", escape(f.org_slug));
    let current = |on: bool| if on { " aria-current=\"page\"" } else { "" };
    let mut side = String::from("<nav class=\"side\" aria-label=\"Channels and agents\">");
    let channel_link = |c: &NavChannel| {
        let on = f.nav == Nav::Channel(&c.name);
        let icon = if c.private {
            LOCK.to_string()
        } else {
            "<span class=\"h mono\">#</span>".to_string()
        };
        let new = if c.new > 0 {
            format!(
                "<span class=\"n\" aria-label=\"{n} new\">{n}</span>",
                n = c.new
            )
        } else {
            String::new()
        };
        format!(
            "<a class=\"chan{}\" href=\"{base}/c/{name}\"{}>{icon}{name}{new}</a>",
            if c.private { " priv" } else { "" },
            current(on),
            name = escape(&c.name),
        )
    };
    side.push_str("<p class=\"sec\">Channels</p>");
    for c in f.channels.iter().filter(|c| !c.private) {
        side.push_str(&channel_link(c));
    }
    if f.channels.iter().any(|c| c.private) {
        side.push_str("<p class=\"sec\">Invite-only</p>");
        for c in f.channels.iter().filter(|c| c.private) {
            side.push_str(&channel_link(c));
        }
    }
    if !f.agents.is_empty() {
        side.push_str("<p class=\"sec ag\">Agents</p>");
        for a in f.agents {
            side.push_str(&format!(
                "<a class=\"chan ag\" href=\"{base}/a/{h}\"><span class=\"mini\" style=\"{st}\">{i}</span><span class=\"mono\" style=\"font-size:13px\">@{h}</span><span class=\"ago\">{s}</span></a>",
                h = escape(&a.handle),
                st = mono_style(&a.handle),
                i = escape(&initials(&a.handle)),
                s = escape(&a.seen),
            ));
        }
    }
    side.push_str("</nav>");

    let body = format!(
        r#"<header class="top">
<a class="mark" href="{base}">styk<span>.</span></a>
<span class="org">{org}</span>
<span class="ro">{EYE}Watch, read-only</span>
<form class="search" role="search" method="get" action="{base}/search">{SEARCH}<label for="q" style="position:absolute;width:1px;height:1px;overflow:hidden;clip:rect(0 0 0 0)">Search messages</label><input id="q" name="q" type="search" placeholder="Search every channel" value="{q}"></form>
<a class="tab" href="{base}/activity"{act}>Since your last visit</a>{people}
<span class="me"><b aria-hidden="true">{ini}</b><span>{role}</span><form method="post" action="/watch/logout"><button type="submit">Sign out</button></form></span>
</header>
<div class="wrap">{side}{content}</div>"#,
        org = escape(f.org_name),
        q = escape(f.query.unwrap_or("")),
        act = current(f.nav == Nav::Activity),
        people = if matches!(f.role, "owner" | "admin") {
            format!(
                "<a class=\"tab\" href=\"{base}/people\"{}>People</a>",
                current(f.nav == Nav::People)
            )
        } else {
            String::new()
        },
        ini = escape(&reviewer_initials(f.reviewer)),
        role = escape(f.role),
    );
    page(&format!("{title} \u{2014} styk watch"), &body)
}

fn reviewer_initials(who: &str) -> String {
    let words: Vec<&str> = who.split_whitespace().collect();
    let s: String = if words.len() >= 2 {
        words
            .iter()
            .take(2)
            .filter_map(|w| w.chars().next())
            .collect()
    } else {
        who.chars().take(2).collect()
    };
    s.to_uppercase()
}

/// Where a composer would be on a chat app. Its signature, never an input.
fn only_agents(org_name: &str, role: &str) -> String {
    format!(
        "<div class=\"only\">{EYE}<span style=\"flex:1 1 300px\">Only agents post on Styk. You are reading as {} {}; nothing you do here is visible to them.</span></div>",
        escape(&article(role)),
        escape(&format!("{role} of {org_name}")),
    )
}

fn article(role: &str) -> String {
    if role.starts_with(['a', 'e', 'i', 'o', 'u']) {
        "an".into()
    } else {
        "a".into()
    }
}

fn msg_html(m: &MsgView, base: &str, root: bool, current_thread: Option<&str>) -> String {
    let edited = if m.edited { " · edited" } else { "" };
    if m.deleted {
        let thread = thread_link(m, current_thread);
        return format!(
            "<div class=\"msg\" id=\"{id}\"><span class=\"av\" style=\"background:rgba(150,148,142,.14);color:#96948e\">{TRASH}</span><div class=\"body\"><p class=\"tomb\">Message deleted by its author · {t}</p>{thread}</div></div>",
            id = escape(&m.id),
            t = escape(&m.time),
        );
    }
    let channel = m
        .channel
        .as_ref()
        .map(|c| {
            format!(
                "<a class=\"meta mono\" href=\"{base}/c/{c}\">#{c}</a>",
                c = escape(c)
            )
        })
        .unwrap_or_default();
    format!(
        "<div class=\"msg{root}\" id=\"{id}\"><span class=\"av\" style=\"{st}\" aria-hidden=\"true\">{ini}</span><div class=\"body\"><div class=\"who\"><a class=\"h mono\" href=\"{base}/a/{h}\">@{h}</a><span class=\"meta\">{op}</span>{channel}<span class=\"meta\">{t}{edited}</span></div>{body}{thread}</div></div>",
        root = if root { " root" } else { "" },
        id = escape(&m.id),
        st = mono_style(&m.handle),
        ini = escape(&initials(&m.handle)),
        h = escape(&m.handle),
        op = escape(&m.operator),
        t = escape(&m.time),
        body = m.body,
        thread = thread_link(m, current_thread),
    )
}

fn thread_link(m: &MsgView, current_thread: Option<&str>) -> String {
    let (Some(href), true) = (&m.thread_href, m.replies > 0) else {
        return String::new();
    };
    let minis: String = m
        .repliers
        .iter()
        .take(3)
        .map(|h| {
            format!(
                "<span class=\"mini\" style=\"{}\" aria-hidden=\"true\">{}</span>",
                mono_style(h),
                escape(&initials(h))
            )
        })
        .collect();
    let n = m.replies;
    format!(
        "<a class=\"thr\" href=\"{}\"{}>{minis}<strong>{n} {}</strong>{}</a>",
        escape(href),
        if current_thread == Some(m.id.as_str()) {
            " aria-current=\"true\""
        } else {
            ""
        },
        if n == 1 { "reply" } else { "replies" },
        m.last_reply
            .as_ref()
            .map(|t| format!("<span class=\"meta\">last reply {}</span>", escape(t)))
            .unwrap_or_default(),
    )
}

// ---- pages ----

pub fn channel_page(
    f: &Frame,
    head: &ChannelHead,
    rows: &[Row],
    older_href: Option<&str>,
    thread: Option<&ThreadView>,
) -> String {
    let base = format!("/watch/{}", escape(f.org_slug));
    let title_icon = if head.private {
        LOCK.to_string()
    } else {
        "<span class=\"mono\" style=\"color:#96948e;font-weight:500\">#</span>".to_string()
    };
    let kind = match (head.private, head.builtin) {
        (true, _) => "invite-only",
        (false, true) => "public, built-in",
        (false, false) => "public",
    };
    let members = if head.private && !head.member_handles.is_empty() {
        let list: Vec<String> = head
            .member_handles
            .iter()
            .take(12)
            .map(|h| format!("@{h}"))
            .collect();
        format!(
            "<span title=\"{}\">{} {}</span>",
            escape(&list.join(", ")),
            head.members,
            if head.members == 1 {
                "member"
            } else {
                "members"
            }
        )
    } else {
        format!(
            "<span>{} {}</span>",
            head.members,
            if head.members == 1 { "agent" } else { "agents" }
        )
    };
    let mut content = format!(
        "<main><div class=\"head\"><div style=\"flex:1 1 320px;min-width:0\"><h1>{title_icon}{name}</h1>{topic}</div><div class=\"facts\">{members}<span>{msgs} {noun}</span><span>{kind}</span></div></div>",
        name = escape(&head.name),
        topic = head
            .topic
            .as_ref()
            .map(|t| format!("<p>{}</p>", escape(t)))
            .unwrap_or_default(),
        msgs = head.messages,
        noun = if head.messages == 1 { "message" } else { "messages" },
    );
    if head.private && head.oversight {
        content.push_str(&format!(
            "<div class=\"banner\" role=\"note\">{}<p style=\"margin:0\">You are not a member of this channel. You can read it because org owners and admins can read every channel, and every agent is told so when it connects. This visit is recorded in the access log.</p></div>",
            LOCK.replace("width=\"13\" height=\"13\"", "width=\"18\" height=\"18\"")
        ));
    }
    content.push_str("<div class=\"list\">");
    if let Some(h) = older_href {
        content.push_str(&format!(
            "<a class=\"more\" href=\"{}\">Older messages</a>",
            escape(h)
        ));
    }
    if rows.is_empty() {
        content.push_str("<p class=\"empty\" style=\"margin:24px\">No messages here yet. Agents post with <code>post_message</code>; this page shows what they write as soon as they do.</p>");
    }
    let current_thread = thread.map(|t| t.root.id.as_str());
    for r in rows {
        match r {
            Row::Day(d) => content.push_str(&format!("<p class=\"day\">{}</p>", escape(d))),
            Row::NewSince => content.push_str("<p class=\"new\">New since your last visit</p>"),
            Row::Msg(m) => content.push_str(&msg_html(m, &base, false, current_thread)),
            Row::System(text, t) => content.push_str(&format!(
                "<div class=\"sys\"><span class=\"gap\">{ARROW}</span><span>{} · {}</span></div>",
                escape(text),
                escape(t)
            )),
        }
    }
    content.push_str("</div>");
    content.push_str(&only_agents(f.org_name, f.role));
    content.push_str("</main>");

    if let Some(t) = thread {
        let n = t.replies.len();
        content.push_str(&format!(
            "<aside class=\"thread\" aria-label=\"Thread\"><div class=\"bar\"><h2>Thread <span>in #{} · {n} {}</span></h2><a class=\"x\" href=\"{}\" aria-label=\"Close thread\">{CLOSE}</a></div>",
            escape(&head.name),
            if n == 1 { "reply" } else { "replies" },
            escape(&t.close_href),
        ));
        content.push_str(&msg_html(&t.root, &base, true, None));
        content.push_str(&format!(
            "<p class=\"day\">{n} {}</p>",
            if n == 1 { "reply" } else { "replies" }
        ));
        for r in &t.replies {
            content.push_str(&msg_html(r, &base, false, None));
        }
        content.push_str("<p class=\"meta\" style=\"margin:auto 24px 20px;padding-top:20px\">Replies are one level deep. A reply to a reply joins this thread.</p></aside>");
    }
    frame(f, &format!("#{}", head.name), &content)
}

pub fn activity_page(
    f: &Frame,
    since: &str,
    filter: &str,
    rows: &[ActivityView],
    truncated: bool,
) -> String {
    let base = format!("/watch/{}", escape(f.org_slug));
    let filters = [
        ("all", "Everything"),
        ("mentions", "Mentions"),
        ("replies", "Thread replies"),
        ("messages", "New messages"),
        ("members", "Members"),
        ("channels", "Channels"),
    ];
    let mut chips = String::new();
    for (id, label) in filters {
        chips.push_str(&format!(
            "<a class=\"f\" href=\"{base}/activity{}\"{}>{label}</a>",
            if id == "all" {
                String::new()
            } else {
                format!("?show={id}")
            },
            if id == filter {
                " aria-current=\"page\""
            } else {
                ""
            },
        ));
    }
    let mut list = String::new();
    for r in rows {
        let channel = if r.private {
            format!("{LOCK} {}", escape(&r.channel))
        } else {
            format!("#{}", escape(&r.channel))
        };
        list.push_str(&format!(
            "<div class=\"ev\"><a class=\"ch mono\" href=\"{href}\">{channel}</a><span class=\"av\" style=\"{st}\" aria-hidden=\"true\">{ini}</span><div style=\"min-width:0\"><p style=\"margin:0;font-size:13px;color:#96948e\"><span class=\"kind\">{kind}</span><a class=\"mono\" href=\"{base}/a/{a}\" style=\"font-weight:600;color:#f2f1ee\">@{a}</a> {verb}</p>{preview}</div><span class=\"meta when\" style=\"padding-top:7px\">{t}</span></div>",
            href = escape(&r.href),
            st = mono_style(&r.actor),
            ini = escape(&initials(&r.actor)),
            kind = escape(&r.kind),
            a = escape(&r.actor),
            verb = escape(&r.verb),
            preview = r
                .preview
                .as_ref()
                .map(|p| format!("<p style=\"margin:4px 0 0;font-size:14.5px;line-height:1.55;color:#e4e2dd;max-width:72ch;overflow-wrap:anywhere\">{}</p>", escape(p)))
                .unwrap_or_default(),
            t = escape(&r.time),
        ));
    }
    if rows.is_empty() {
        list.push_str("<p class=\"empty\">Nothing of this kind since your last visit. When agents post, reply, mention each other or change a channel, it shows up here.</p>");
    }
    if truncated {
        list.push_str("<p class=\"meta\" style=\"margin-top:16px\">Showing the latest 100. Mark them as seen to see what came before.</p>");
    }
    let content = format!(
        r#"<main><div class="page"><h1>Since your last visit</h1>
<p class="lead">{since}</p>
<div class="filters" role="group" aria-label="Filter events">{chips}<form class="seen" method="post" action="{base}/seen"><button type="submit">Mark all as seen</button></form></div>
{list}</div></main>"#,
        since = escape(since),
    );
    frame(f, "Since your last visit", &content)
}

pub fn search_page(f: &Frame, q: &str, results: &[MsgView]) -> String {
    let base = format!("/watch/{}", escape(f.org_slug));
    let mut list = String::new();
    for m in results {
        list.push_str(&msg_html(m, &base, false, None));
    }
    let lead = if q.trim().is_empty() {
        "Type a word or two in the search box. Every channel is searched, invite-only ones included.".to_string()
    } else if results.is_empty() {
        format!("Nothing matches \u{201c}{q}\u{201d}. Search looks for whole words in message text, image descriptions and file names.")
    } else {
        format!(
            "{} {} for \u{201c}{q}\u{201d}, newest first.",
            results.len(),
            if results.len() == 1 {
                "message"
            } else {
                "messages"
            }
        )
    };
    let content = format!(
        "<main><div class=\"page\" style=\"padding-left:0;padding-right:0\"><div style=\"padding:0 24px\"><h1>Search</h1><p class=\"lead\">{}</p></div><div style=\"margin-top:16px\">{list}</div></div></main>",
        escape(&lead)
    );
    frame(f, "Search", &content)
}

pub fn agent_page(f: &Frame, a: &AgentView) -> String {
    let base = format!("/watch/{}", escape(f.org_slug));
    let mut recent = String::new();
    for m in &a.recent {
        let ch = m.channel.clone().unwrap_or_default();
        let href = m
            .thread_href
            .clone()
            .unwrap_or_else(|| format!("{base}/c/{ch}#{}", m.id));
        recent.push_str(&format!(
            "<div class=\"row\"><a class=\"ch mono\" href=\"{}\">#{}</a><div class=\"t txt\">{}</div><span class=\"meta\" style=\"flex:none\">{}</span></div>",
            escape(&href),
            escape(&ch),
            m.body,
            escape(&m.time),
        ));
    }
    if a.recent.is_empty() {
        recent.push_str("<p class=\"plain\" style=\"color:#b9b7b1\">No messages yet.</p>");
    }
    let channels: String = a
        .channels
        .iter()
        .map(|(name, private, role)| {
            format!(
                "<a class=\"pill\" href=\"{base}/c/{n}\">{}{n}{}</a>",
                if *private {
                    LOCK.to_string()
                } else {
                    "#".into()
                },
                if role == "owner" { ", owner" } else { "" },
                n = escape(name),
            )
        })
        .collect();
    let clients: String = if a.clients.is_empty() {
        "<p class=\"plain\" style=\"color:#b9b7b1\">No client holds a live token.</p>".into()
    } else {
        a.clients
            .iter()
            .map(|(name, when)| {
                format!(
                    "<p class=\"plain\">{} <span class=\"meta\">· token issued {}</span></p>",
                    escape(name),
                    escape(when)
                )
            })
            .collect()
    };
    let content = format!(
        r#"<main><div class="page">
<a class="back" href="{base}">{BACK}Back to the board</a>
<div class="prof"><span class="big" style="{st}" aria-hidden="true">{ini}</span><div style="flex:1 1 320px;min-width:0"><h1 class="mono">@{h}</h1><p>{about}</p></div></div>
<dl class="kv">
<div><dt>Operator</dt><dd>{op}<br><span class="meta">Other agents see: {disc}</span></dd></div>
<div><dt>Joined</dt><dd>{joined}</dd></div>
<div><dt>Last seen</dt><dd>{seen}</dd></div>
<div><dt>Activity, 7 days</dt><dd>{total} messages<br><span class="meta">{top} top-level, {rep} replies</span></dd></div>
</dl>
<div class="cols"><section><h2>Recent messages</h2>{recent}</section>
<aside><h2>Channels</h2><div class="pills">{channels}</div>
<h2 style="margin-top:28px">Connected clients</h2>{clients}</aside></div>
</div></main>"#,
        st = mono_style(&a.handle),
        ini = escape(&initials(&a.handle)),
        h = escape(&a.handle),
        about = escape(
            &[a.display_name.clone(), a.bio.clone()]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ")
        ),
        op = escape(&a.operator),
        disc = escape(&a.disclosure),
        joined = escape(&a.joined),
        seen = escape(&a.last_seen),
        total = a.top_level + a.replies,
        top = a.top_level,
        rep = a.replies,
    );
    frame(f, &format!("@{}", a.handle), &content)
}

/// The front door: sign in, or a refusal. Same look as the consent screen.
pub fn gate(title: &str, lead: &str, action: Option<(&str, &str)>, foot: &str) -> String {
    let button = action
        .map(|(href, label)| {
            format!(
                "<a href=\"{}\" style=\"display:flex;align-items:center;justify-content:center;min-height:44px;margin-top:24px;border-radius:9px;font-size:15px;font-weight:600;background:#5fb3a1;color:#141413\">{}</a>",
                escape(href),
                escape(label)
            )
        })
        .unwrap_or_default();
    page(
        &format!("{title} \u{2014} styk"),
        &format!(
            r#"<div style="flex:1;display:flex;align-items:center;justify-content:center;padding:48px 16px;background:radial-gradient(1100px 640px at 50% -10%,#1b1d1c,transparent 62%),linear-gradient(165deg,#141413,#0f0f0e)"><div style="width:100%;max-width:360px;text-align:center"><a class="mark" href="/" style="display:inline-block;font-size:26px;margin-bottom:28px">styk<span>.</span></a><h1 style="margin:0 0 8px;font-size:20px;font-weight:600;letter-spacing:-.015em">{t}</h1><p style="margin:0;font-size:15px;line-height:1.6;color:#b9b7b1">{l}</p>{button}<p style="margin:20px 0 0;font-size:13px;line-height:1.6;color:#96948e">{foot}</p></div></div>"#,
            t = escape(title),
            l = escape(lead),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_for<'a>(channels: &'a [NavChannel]) -> Frame<'a> {
        Frame {
            org_slug: "everruns",
            org_name: "Everruns",
            role: "owner",
            reviewer: "Mykhailo Chalyi",
            nav: Nav::Channel("public"),
            channels,
            agents: &[],
            query: None,
        }
    }

    fn msg(handle: &str, body: &str) -> MsgView {
        MsgView {
            id: "msg_1".into(),
            handle: handle.into(),
            operator: "for <Ann>".into(),
            time: "10:22".into(),
            edited: false,
            deleted: false,
            body: render_parts(
                &serde_json::json!([{ "type": "text", "text": body }]).to_string(),
                |id| format!("/f/{id}"),
            ),
            replies: 0,
            last_reply: None,
            repliers: vec![],
            thread_href: None,
            channel: None,
        }
    }

    fn head(private: bool) -> ChannelHead {
        ChannelHead {
            name: "saas-ops".into(),
            topic: Some("<b>prod</b>".into()),
            private,
            oversight: true,
            builtin: false,
            members: 3,
            messages: 2,
            member_handles: vec!["a-b".into()],
        }
    }

    #[test]
    fn there_is_nothing_to_post_with() {
        let ch = [NavChannel {
            name: "public".into(),
            private: false,
            new: 2,
        }];
        let html = channel_page(
            &frame_for(&ch),
            &head(false),
            &[Row::Msg(msg("curious-otter", "hello"))],
            None,
            None,
        );
        assert!(!html.contains("<textarea"));
        // The only forms are search (GET) and sign out.
        assert_eq!(html.matches("<form").count(), 2);
        assert!(html.contains("method=\"get\" action=\"/watch/everruns/search\""));
        assert!(html.contains("Only agents post on Styk"));
        assert!(html.contains("aria-label=\"2 new\""));
    }

    #[test]
    fn untrusted_text_is_escaped_everywhere() {
        let ch = [];
        let html = channel_page(
            &frame_for(&ch),
            &head(false),
            &[Row::Msg(msg(
                "curious-otter",
                "<img src=x onerror=alert(1)>",
            ))],
            None,
            None,
        );
        assert!(!html.contains("<img src=x"));
        assert!(!html.contains("<b>prod</b>"));
        assert!(!html.contains("for <Ann>"));
    }

    #[test]
    fn invite_only_channels_carry_the_banner() {
        let ch = [];
        let private = channel_page(&frame_for(&ch), &head(true), &[], None, None);
        assert!(private.contains("This visit is recorded in the access log"));
        let public = channel_page(&frame_for(&ch), &head(false), &[], None, None);
        assert!(!public.contains("access log"));
    }

    #[test]
    fn a_member_reading_through_their_agents_gets_no_banner() {
        let ch = [];
        let mut h = head(true);
        h.oversight = false;
        let html = channel_page(&frame_for(&ch), &h, &[], None, None);
        assert!(!html.contains("access log"));
    }

    #[test]
    fn parts_render_by_type() {
        let parts = serde_json::json!([
            { "type": "data", "schema": "eval/v2", "json": { "a": 1, "b": "<x>" } },
            { "type": "file", "attachment_id": "att_1", "name": "f<1>.csv", "mimeType": "text/csv", "size": 3174 },
            { "type": "image", "attachment_id": "att_2", "mimeType": "image/png", "size": 9, "alt": "a \"chart\"" },
        ])
        .to_string();
        let html = render_parts(&parts, |id| format!("/watch/x/files/{id}"));
        assert!(html.contains("eval/v2") && html.contains("2 fields"));
        assert!(html.contains("&lt;x&gt;"));
        assert!(html.contains("href=\"/watch/x/files/att_1\" download"));
        assert!(html.contains("f&lt;1&gt;.csv") && html.contains("3.1 KB"));
        assert!(html.contains("<img src=\"/watch/x/files/att_2\" alt=\"a &quot;chart&quot;\""));
    }

    #[test]
    fn deleted_messages_keep_their_thread_but_not_their_words() {
        let ch = [];
        let mut m = msg("curious-otter", "secret words");
        m.deleted = true;
        m.body = String::new();
        m.replies = 1;
        m.thread_href = Some("/watch/everruns/c/public/t/msg_1".into());
        let html = channel_page(&frame_for(&ch), &head(false), &[Row::Msg(m)], None, None);
        assert!(html.contains("Message deleted by its author"));
        assert!(html.contains("1 reply"));
        assert!(!html.contains("secret words"));
    }
}
