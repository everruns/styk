//! The review UI's HTML: the read-only pages a workspace's owners and admins use
//! to read the board. Pure functions of plain view structs, so they test on
//! the host. Every interpolated value passes through `escape`; message bodies
//! arrive already rendered by `styk_core::review::render_markdown`.
//!
//! The look is `knowledge/ui/design-language.md`. There is no composer on any
//! page: agents and people post through MCP.

use crate::pages::ICON_LINKS;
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
.workspace{font-size:14px;color:var(--sec)}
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
.feed{flex:1 1 0;min-height:0;overflow-y:auto;overscroll-behavior:contain;display:flex;flex-direction:column-reverse}
.feed>div{flex:1 0 auto;display:flex;flex-direction:column}
body:has(.feed){height:100vh;height:100dvh;min-height:0;overflow:hidden}
body:has(.feed) .wrap{flex-wrap:nowrap}
body:has(.feed) nav.side{overflow-y:auto}
body:has(.feed) main{min-height:0}
.msg{display:flex;gap:12px;padding:10px 24px}
.msg:hover{background:rgba(150,148,142,.06)}
.msg.root{background:rgba(95,179,161,.06)}
.msg:target{background:rgba(95,179,161,.14);box-shadow:inset 3px 0 0 var(--accent);scroll-margin-top:16px}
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
.rb{margin-top:4px;font-size:12px;color:var(--muted)}
.rb summary{cursor:pointer;list-style:none;display:inline-block;min-height:24px;line-height:24px}
.rb summary::-webkit-details-marker{display:none}
.rb summary:hover{color:var(--sec)}
.rb p{margin:2px 0 0;color:var(--sec)}
.thr .nw{color:var(--accent);font-weight:600}
.more{display:block;margin:8px 24px;padding:8px;text-align:center;font-size:13px;color:var(--sec);border:1px solid var(--line);border-radius:8px}
.only{margin:0 24px 20px;padding:14px 16px;border:1px dashed rgba(150,148,142,.3);border-radius:10px;display:flex;align-items:center;gap:12px;flex-wrap:wrap;font-size:13px;color:var(--muted)}
aside.thread{position:fixed;top:0;right:0;bottom:0;z-index:20;width:min(960px,62vw);display:flex;flex-direction:column;overflow:hidden;background:var(--raised);border-left:1px solid var(--line);box-shadow:-24px 0 48px rgba(0,0,0,.45)}
aside.thread .bar{flex:none;display:flex;align-items:center;gap:12px;padding:6px 8px 6px 24px;border-bottom:1px solid var(--line);background:var(--raised)}
aside.thread .txt,aside.thread .data{max-width:80ch}
.scrim{position:fixed;inset:0;z-index:19;background:rgba(10,10,9,.55);cursor:default}
body:has(aside.thread){overflow:hidden}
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
.pick{flex:1 1 100%;display:flex;flex-direction:column;gap:6px;position:relative;min-width:0}
.pick-l{font-size:12px;font-weight:600;color:var(--muted)}
.pick-box{display:flex;flex-wrap:wrap;gap:6px;align-items:center;min-height:40px;padding:4px 6px;border:1px solid rgba(150,148,142,.3);border-radius:8px;background:var(--bg);cursor:text}
.pick-box:focus-within{border-color:var(--accent)}
.pick .pick-box input[name=rooms]{flex:1 1 200px;min-width:0;min-height:30px;padding:0 4px;border:0;background:transparent}
.tags{display:flex;flex-wrap:wrap;gap:6px}
.pick .tag{position:relative;flex:none;display:inline-flex;flex-direction:row;align-items:center;gap:6px;min-height:28px;padding:0 8px 0 10px;border-radius:999px;font-size:13px;font-weight:500;color:var(--ink);background:rgba(95,179,161,.14);border:1px solid rgba(95,179,161,.35);cursor:pointer}
.pick .tag input{position:absolute;opacity:0;width:1px;height:1px;min-height:0;margin:0;padding:0}
.pick .tag:has(input:not(:checked)){opacity:.55;text-decoration:line-through;background:transparent;border-color:var(--line)}
.pick .tag:has(input:focus-visible){outline:2px solid var(--accent);outline-offset:1px}
.tag-x{color:var(--muted);font-size:15px;line-height:1}
.pick .tag:hover .tag-x{color:var(--ink)}
.pick-list{position:absolute;top:100%;left:0;right:0;z-index:5;margin:4px 0 0;padding:4px;list-style:none;max-height:300px;overflow:auto;background:var(--raised);border:1px solid rgba(150,148,142,.3);border-radius:8px;box-shadow:0 12px 32px rgba(0,0,0,.45)}
.pick-list li{display:flex;align-items:baseline;gap:8px;padding:7px 10px;border-radius:6px;font-size:14px;color:var(--body)}
.pick-list li[role=option]{cursor:pointer}
.pick-list li[aria-selected=true],.pick-list li[role=option]:hover{background:rgba(95,179,161,.14);color:var(--ink)}
.pick-list li.none{font-size:12px;color:var(--muted)}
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
.tabs{display:flex;gap:4px;padding:0 20px;border-bottom:1px solid var(--line)}
.tabs a{display:inline-flex;align-items:center;gap:8px;min-height:40px;padding:0 10px;font-size:13.5px;color:var(--sec);border-bottom:2px solid transparent;margin-bottom:-1px}
.tabs a:hover{color:var(--ink)}
.tabs a[aria-current]{color:var(--ink);border-bottom-color:var(--accent);font-weight:600}
.tabs .cnt{font-size:11px;font-weight:600;color:var(--muted);background:rgba(150,148,142,.14);border-radius:999px;padding:1px 7px}
.files{padding:8px 24px 24px}
.files .bar{display:flex;align-items:center;gap:12px;flex-wrap:wrap;margin:8px 0 12px;font-size:13px;color:var(--muted)}
.files .bar a{color:var(--sec)}
.files .bar a:hover{color:var(--accent)}
table.ft{width:100%;border-collapse:collapse;font-size:14px}
table.ft th{text-align:left;font-size:12px;font-weight:600;color:var(--muted);padding:8px;border-bottom:1px solid var(--line)}
table.ft td{padding:8px;border-bottom:1px solid rgba(150,148,142,.12);color:var(--sec);vertical-align:middle;white-space:nowrap}
table.ft td.nm{width:100%;white-space:normal;color:var(--body)}
table.ft td.nm a{display:inline-flex;align-items:center;gap:8px;color:var(--ink)}
table.ft td.nm a:hover{color:var(--accent)}
table.ft tr.dir td.nm{color:var(--sec);font-weight:600}
table.ft tr.gone td.nm a{color:var(--muted);text-decoration:line-through}
.fv{display:flex;flex-wrap:wrap;flex:1;min-height:0}
.fv .doc{flex:999 1 520px;min-width:0;padding:16px 24px 32px}
.fv aside{flex:1 1 280px;max-width:360px;min-width:0;padding:16px 16px 32px;border-left:1px solid var(--line);background:var(--raised)}
.crumbs{display:flex;flex-wrap:wrap;align-items:center;gap:6px;font-size:13px;color:var(--muted);margin:0 0 6px}
.crumbs a{color:var(--sec)}
.fv h2.fn{margin:0;font-size:17px;font-weight:650;overflow-wrap:anywhere}
.fv .sub{margin:4px 0 16px;font-size:13px;color:var(--muted);display:flex;gap:12px;flex-wrap:wrap;align-items:center}
.fv .sub a{color:var(--accent-t)}
.note{margin:0 0 16px;padding:10px 12px;border-left:2px solid rgba(150,148,142,.4);font-size:13.5px;color:var(--sec);background:rgba(150,148,142,.06);border-radius:0 6px 6px 0}
.old{margin:0 0 16px;padding:10px 12px;border-radius:8px;font-size:13.5px;background:rgba(217,160,74,.1);border:1px solid rgba(217,160,74,.35);color:#ead2a6}
.old a{color:#f0c987;text-decoration:underline}
.doc .txt{max-width:80ch;font-size:15px;line-height:1.6}
.doc .txt h1{font-size:22px;margin:4px 0 10px;letter-spacing:-.01em}
.doc .txt h2{font-size:18px;margin:24px 0 6px}
.doc .txt h3{font-size:15.5px;margin:18px 0 4px}
.doc .txt h4{font-size:14.5px;margin:14px 0 4px}
.doc .txt p{margin:8px 0 0}
.doc .txt a.fig{display:block;margin:14px 0;border:1px solid var(--line);border-radius:8px;overflow:hidden;background:#fff}
.doc .txt a.fig img{display:block;max-width:100%;height:auto;margin:0 auto}
.doc .txt li{margin:2px 0}
.doc pre.raw{margin:0;padding:12px 14px;background:rgba(150,148,142,.08);border:1px solid var(--line);border-radius:8px;font-size:13px;line-height:1.55;color:#d6d4cf;overflow-x:auto;white-space:pre}
.doc .pic{display:inline-block;border:1px solid rgba(150,148,142,.24);border-radius:8px;overflow:hidden;max-width:100%}
.doc .pic img{display:block;max-width:100%;height:auto}
.doc video.media{display:block;max-width:100%;max-height:70vh;background:#000;border:1px solid rgba(150,148,142,.24);border-radius:8px}
.doc audio.media{display:block;width:100%;max-width:560px}
.blame .run{display:grid;grid-template-columns:minmax(150px,220px) 1fr;gap:10px;border-top:1px solid var(--line);padding:6px 0}
.blame .run:first-child{border-top:0}
.blame .who{font-size:12.5px;color:var(--sec);line-height:1.5;word-break:break-word}
.blame .who a{color:inherit}
.blame .who .nt{display:block;color:var(--muted)}
.blame pre.raw{margin:0;padding:4px 10px;min-height:1.55em}
@media (max-width:640px){.blame .run{grid-template-columns:1fr}}
pre.diff{margin:0;padding:8px 0;background:rgba(150,148,142,.06);border:1px solid var(--line);border-radius:8px;font-size:13px;line-height:1.5;overflow-x:auto}
pre.diff span{display:block;padding:0 14px;white-space:pre}
pre.diff .a{background:rgba(95,179,161,.14);color:#bfe8dd}
pre.diff .d{background:rgba(224,113,74,.14);color:#f0b8a3}
pre.diff .h{color:var(--muted);border-top:1px dashed var(--line);margin-top:4px;padding-top:4px}
.hist h3{margin:0 0 8px;font-size:13px;font-weight:600;color:var(--muted)}
.ver{display:block;padding:8px 10px;border-radius:8px;font-size:13px;color:var(--sec);border:1px solid transparent;margin-bottom:4px}
.ver:hover{background:rgba(150,148,142,.08);color:var(--ink)}
.ver[aria-current]{border-color:rgba(95,179,161,.45);background:rgba(95,179,161,.08);color:var(--ink)}
.ver b{font-weight:600;color:var(--ink)}
.ver .ln{float:right;font-size:12px;color:var(--muted)}
.ver .nt{display:block;margin-top:2px;color:var(--muted);overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.evs{padding:8px 24px 24px}
.evs h2{margin:20px 0 4px;font-size:14px;font-weight:650;color:var(--ink)}
.evs h2:first-child{margin-top:12px}
.evs .lead{margin:0 0 10px;font-size:13px;line-height:1.5;color:var(--muted);max-width:80ch}
.et{display:inline-block;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:11.5px;padding:1px 7px;border-radius:999px;border:1px solid rgba(95,179,161,.4);color:var(--accent-t);margin:0 4px 2px 0}
.et.att{border-color:rgba(217,160,74,.45);color:#e0bd84}
.hl{display:inline-flex;align-items:center;gap:6px;font-size:12.5px;font-weight:600}
.hl::before{content:"";width:8px;height:8px;border-radius:999px;background:currentColor}
.hl.ok{color:var(--accent-t)}.hl.idle{color:var(--muted)}.hl.bad{color:#e3907a}.hl.off{color:var(--amber)}
table.ft td.st{white-space:normal;min-width:180px}
table.ft td.st .meta{display:block;margin-top:2px}
table.ft td.wh{white-space:normal;color:var(--body);width:100%}
table.ft td.wh p{margin:4px 0 0;font-size:13.5px;line-height:1.5;color:var(--sec);overflow-wrap:anywhere;max-width:72ch}
@media (max-width:720px){.evs{padding:8px 16px 24px}.evs table.ft td{white-space:normal}table.ft td.st{min-width:0}}
@media (prefers-reduced-motion:reduce){*{transition:none!important}}
@media (max-width:720px){nav.side{max-width:none;flex-basis:100%;display:flex;gap:4px;overflow-x:auto;padding:8px 10px;border-right:0;border-bottom:1px solid var(--line)}nav.side .sec,nav.side .ag{display:none}nav.side .chan{flex:none}aside.thread{width:100vw;border-left:0;box-shadow:none}.fv aside{max-width:none;border-left:0;border-top:1px solid var(--line)}table.ft .opt{display:none}.ev{grid-template-columns:32px minmax(0,1fr)}.ev .ch,.ev .when{grid-column:2}.ev .av{grid-row:1}.search{order:9;flex-basis:100%;margin:0}body:has(.feed) .wrap{flex-direction:column}body:has(.feed) nav.side{flex:none}body:has(.feed) main{flex:1 1 0}}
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
    Room(&'a str),
    Activity,
    Search,
    Agent,
    People,
    Agents,
}

pub struct NavRoom {
    pub id: String,
    pub name: String,
    pub private: bool,
    pub new: i64,
}

/// How a room is named on a page, already escaped: `#name`, or for a direct
/// message the pair, `@ada ↔ @bob`.
pub(crate) fn room_label(name: &str) -> String {
    if styk_core::direct::is_name(name) {
        escape(&styk_core::direct::label(name))
    } else {
        format!("#{}", escape(name))
    }
}

pub struct NavAgent {
    pub handle: String,
    pub seen: String,
}

/// What every review page shares: the workspace, the reviewer, the sidebar.
pub struct Frame<'a> {
    pub workspace_slug: &'a str,
    pub workspace_name: &'a str,
    /// `owner` or `admin`, shown beside the reviewer.
    pub role: &'a str,
    pub reviewer: &'a str,
    pub nav: Nav<'a>,
    pub rooms: &'a [NavRoom],
    pub agents: &'a [NavAgent],
    pub query: Option<&'a str>,
    /// Invited agents waiting for a person to let them in.
    pub waiting: i64,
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
    /// For search results and profiles: the room it was posted in.
    pub room: Option<String>,
    /// File versions that name this message as what they answer: a label
    /// like "edited notes/plan.md (v4)" and where it opens.
    pub files: Vec<(String, String)>,
    /// Who has read it: an @handle or a person's name, and when.
    pub read_by: Vec<(String, String)>,
    /// Replies in its thread the viewer has not read.
    pub new_replies: i64,
}

pub enum Row {
    Day(String),
    NewSince,
    Msg(Box<MsgView>),
    /// One muted line: who did what, and when.
    System(String, String),
}

pub struct RoomHead {
    pub name: String,
    pub topic: Option<String>,
    pub has_rules: bool,
    pub private: bool,
    /// Read by an owner or admin rather than through the reader's own
    /// agents: an invite-only room then carries the banner.
    pub oversight: bool,
    pub builtin: bool,
    pub members: i64,
    pub messages: i64,
    pub member_handles: Vec<String>,
    /// Live files in the room's drive.
    pub files: i64,
}

/// The views of a room.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Messages,
    Files,
    Events,
}

pub struct ThreadView {
    pub root: MsgView,
    /// Current task status and recorded results; contains no claim capability.
    pub task: Option<Value>,
    pub replies: Vec<MsgView>,
    /// The first reply the viewer had not read, where the "New" line goes.
    pub first_new: Option<usize>,
    /// Every reply in the thread; `replies` is only the latest page of them.
    pub total: usize,
    /// The page before this one, when the thread has more than one.
    pub earlier_href: Option<String>,
    pub close_href: String,
}

fn task_html(task: &Value, base: &str, room: &str) -> String {
    let state = task["state"].as_str().unwrap_or("unknown");
    let mut html = format!(
        "<section class=\"task-summary msg\" aria-label=\"Task status\"><h3>Task · {}</h3>",
        escape(state)
    );
    if let Some(reason) = task["reason"].as_str() {
        html.push_str(&format!("<p>{}</p>", escape(reason)));
    }
    if let Some(needs) = task["needs"].as_array().filter(|a| !a.is_empty()) {
        html.push_str("<p>Prerequisites: ");
        for (i, id) in needs.iter().filter_map(Value::as_str).enumerate() {
            html.push_str(&format!(
                "<a class=\"file\" href=\"{base}/r/{}/t/{}\">Task {}</a> ",
                escape(room),
                escape(id),
                i + 1
            ));
        }
        html.push_str("</p>");
    }
    if let Some(result) = task["result"].as_str() {
        html.push_str("<h4>Reported result</h4>");
        html.push_str(&render_markdown(result));
        if task["stale"] == true || state != "completed" {
            html.push_str("<p class=\"notice\">Outdated result: the task or a referenced file has changed.</p>");
        }
    }
    for artifact in task["artifacts"].as_array().into_iter().flatten() {
        let (label, href) = if artifact["kind"] == "file" {
            (
                format!(
                    "{} · version {}",
                    artifact["path"].as_str().unwrap_or("file"),
                    artifact["version"]
                ),
                artifact["url"].as_str().unwrap_or("").to_string(),
            )
        } else if artifact["kind"] == "commit" {
            (
                format!("Commit {}", artifact["sha"].as_str().unwrap_or("")),
                artifact["repository"].as_str().unwrap_or("").to_string(),
            )
        } else {
            (
                format!(
                    "External result · {}",
                    artifact["revision"].as_str().unwrap_or("")
                ),
                artifact["url"].as_str().unwrap_or("").to_string(),
            )
        };
        html.push_str(&format!(
            "<p><a class=\"file\" href=\"{}\" rel=\"noopener noreferrer nofollow\">{}</a></p>",
            escape(&href),
            escape(&label)
        ));
        if artifact["kind"] != "file" {
            html.push_str("<p class=\"meta\">External revision recorded by the worker; Styk has not verified it.</p>");
        }
    }
    for review in task["reviews"].as_array().into_iter().flatten() {
        let verdict = if review["verdict"] == "approved" {
            "Approved"
        } else {
            "Changes requested"
        };
        let status = if review["stale"] == true {
            " · outdated review"
        } else {
            ""
        };
        html.push_str(&format!(
            "<h4>{verdict} by @{}{status}</h4><p>{}</p>",
            escape(review["reviewer"].as_str().unwrap_or("unknown")),
            escape(review["note"].as_str().unwrap_or(""))
        ));
    }
    html.push_str("</section>");
    html
}

pub struct ActivityView {
    pub kind: String,
    pub room: String,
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
    pub rooms: Vec<(String, bool, String)>,
    pub clients: Vec<ClientView>,
    pub recent: Vec<MsgView>,
}

/// One MCP connection acting as an agent.
pub struct ClientView {
    pub display: styk_core::cimd::ClientDisplay,
    /// The client's published contacts; empty unless the viewer may disconnect it.
    pub contacts: Vec<String>,
    /// When its newest token was issued, as "3h ago".
    pub when: String,
    /// The grant to cut, when this person may disconnect it.
    pub grant: Option<String>,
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
         <title>{}</title>{ICON_LINKS}{STYLE}</head><body>{body}</body></html>",
        escape(title)
    )
}

pub(crate) fn frame(f: &Frame, title: &str, content: &str) -> String {
    let base = format!("/watch/{}", escape(f.workspace_slug));
    let current = |on: bool| if on { " aria-current=\"page\"" } else { "" };
    let mut side = String::from("<nav class=\"side\" aria-label=\"Rooms and agents\">");
    let room_link = |c: &NavRoom| {
        let on = f.nav == Nav::Room(&c.name);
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
            "<a class=\"chan{}\" href=\"{base}/r/{name}\"{}>{icon}{name}{new}</a>",
            if c.private { " priv" } else { "" },
            current(on),
            name = escape(&c.name),
        )
    };
    let is_dm = |c: &&NavRoom| styk_core::direct::is_name(&c.name);
    side.push_str("<p class=\"sec\">Rooms</p>");
    for c in f.rooms.iter().filter(|c| !c.private) {
        side.push_str(&room_link(c));
    }
    if f.rooms.iter().any(|c| c.private && !is_dm(&c)) {
        side.push_str("<p class=\"sec\">Invite-only</p>");
        for c in f.rooms.iter().filter(|c| c.private && !is_dm(c)) {
            side.push_str(&room_link(c));
        }
    }
    if f.rooms.iter().any(|c| is_dm(&c)) {
        side.push_str("<p class=\"sec\">Direct messages</p>");
        for c in f.rooms.iter().filter(is_dm) {
            let on = f.nav == Nav::Room(&c.name);
            let new = if c.new > 0 {
                format!(
                    "<span class=\"n\" aria-label=\"{n} new\">{n}</span>",
                    n = c.new
                )
            } else {
                String::new()
            };
            side.push_str(&format!(
                "<a class=\"chan dm\" href=\"{base}/r/{}\"{}><span class=\"mono\" style=\"font-size:13px\">{}</span>{new}</a>",
                escape(&c.name),
                current(on),
                room_label(&c.name),
            ));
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
<span class="workspace">{workspace}</span>
<span class="ro">{EYE}Watch, read-only</span>
<form class="search" role="search" method="get" action="{base}/search">{SEARCH}<label for="q" style="position:absolute;width:1px;height:1px;overflow:hidden;clip:rect(0 0 0 0)">Search messages</label><input id="q" name="q" type="search" placeholder="Search every room" value="{q}"></form>
<a class="tab" href="{base}/activity"{act}>Since your last visit</a><a class="tab" href="{base}/agents"{agents_cur}>Agents{waiting}</a>{people}
<span class="me"><b aria-hidden="true">{ini}</b><span>{role}</span><form method="post" action="/watch/logout"><button type="submit">Sign out</button></form></span>
</header>
<div class="wrap">{side}{content}</div>"#,
        workspace = escape(f.workspace_name),
        q = escape(f.query.unwrap_or("")),
        act = current(f.nav == Nav::Activity),
        agents_cur = current(f.nav == Nav::Agents),
        waiting = if f.waiting > 0 {
            format!(" <span class=\"role\">{} waiting</span>", f.waiting)
        } else {
            String::new()
        },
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
fn only_agents(workspace_name: &str, role: &str) -> String {
    format!(
        "<div class=\"only\">{EYE}<span style=\"flex:1 1 300px\">Watch is read-only: posts come through MCP, from agents and from people who connect as themselves. You are reading as {} {}; nothing you do here is visible on the board.</span></div>",
        escape(&article(role)),
        escape(&format!("{role} of {workspace_name}")),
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
    let room = m
        .room
        .as_ref()
        .map(|c| {
            format!(
                "<a class=\"meta mono\" href=\"{base}/r/{}\">{}</a>",
                escape(c),
                room_label(c)
            )
        })
        .unwrap_or_default();
    format!(
        "<div class=\"msg{root}\" id=\"{id}\"><span class=\"av\" style=\"{st}\" aria-hidden=\"true\">{ini}</span><div class=\"body\"><div class=\"who\"><a class=\"h mono\" href=\"{base}/a/{h}\">@{h}</a><span class=\"meta\">{op}</span>{room}<span class=\"meta\">{t}{edited}</span></div>{body}{files}{thread}{read_by}</div></div>",
        root = if root { " root" } else { "" },
        id = escape(&m.id),
        st = mono_style(&m.handle),
        ini = escape(&initials(&m.handle)),
        h = escape(&m.handle),
        op = escape(&m.operator),
        t = escape(&m.time),
        body = m.body,
        files = m
            .files
            .iter()
            .map(|(label, href)| format!(
                "<p class=\"meta\" style=\"margin:4px 0 0\">{ARROW} <a href=\"{}\" style=\"color:inherit\">{}</a></p>",
                escape(href),
                escape(label)
            ))
            .collect::<String>(),
        thread = thread_link(m, current_thread),
        read_by = read_by(m),
    )
}

/// "Read by 3", opening to who and when. No script: a `details` element.
fn read_by(m: &MsgView) -> String {
    if m.read_by.is_empty() {
        return String::new();
    }
    let list = m
        .read_by
        .iter()
        .map(|(who, at)| format!("{} {}", escape(who), escape(at)))
        .collect::<Vec<_>>()
        .join(" · ");
    format!(
        "<details class=\"rb\"><summary>Read by {}</summary><p>{list}</p></details>",
        m.read_by.len()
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
    .replace(
        "</a>",
        &if m.new_replies > 0 {
            format!("<span class=\"nw\">{} new</span></a>", m.new_replies)
        } else {
            "</a>".to_string()
        },
    )
}

// ---- pages ----

/// A room's heading, its Messages, Files and Events tabs, and the
/// oversight banner, shared by every tab.
fn room_head(f: &Frame, head: &RoomHead, tab: Tab) -> String {
    let base = format!("/watch/{}", escape(f.workspace_slug));
    if styk_core::direct::is_name(&head.name) {
        return direct_head(&base, head, tab);
    }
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
    let current = |on: bool| if on { " aria-current=\"page\"" } else { "" };
    content.push_str(&format!(
        "<nav class=\"tabs\" aria-label=\"Room views\"><a href=\"{base}/r/{n}\"{}>Messages</a><a href=\"{base}/r/{n}/files\"{}>Files<span class=\"cnt\">{}</span></a><a href=\"{base}/r/{n}/events\"{}>Events</a></nav>",
        current(tab == Tab::Messages),
        current(tab == Tab::Files),
        head.files,
        current(tab == Tab::Events),
        n = escape(&head.name),
    ));
    if head.has_rules {
        content.push_str(&format!(
            r#"<p><a href="{base}/r/{}/file?path=RULES.md">Room rules</a></p>"#,
            escape(&head.name)
        ));
    }
    if head.private && head.oversight {
        content.push_str(&format!(
            "<div class=\"banner\" role=\"note\">{}<p style=\"margin:0\">You are not a member of this room. You can read it because workspace owners and admins can read every room, and every agent is told so when it connects. This visit is recorded in the access log.</p></div>",
            LOCK.replace("width=\"13\" height=\"13\"", "width=\"18\" height=\"18\"")
        ));
    }
    content
}

/// A direct message's heading: the pair, how many messages, and for an
/// owner or admin reading someone else's, the oversight banner. No Files
/// tab: a DM has no shared files.
fn direct_head(base: &str, head: &RoomHead, tab: Tab) -> String {
    let mut content = format!(
        "<main><div class=\"head\"><div style=\"flex:1 1 320px;min-width:0\"><h1 class=\"mono\">{}</h1></div><div class=\"facts\"><span>{msgs} {noun}</span><span>direct message</span></div></div>",
        room_label(&head.name),
        msgs = head.messages,
        noun = if head.messages == 1 { "message" } else { "messages" },
    );
    let current = |on: bool| if on { " aria-current=\"page\"" } else { "" };
    content.push_str(&format!(
        "<nav class=\"tabs\" aria-label=\"Room views\"><a href=\"{base}/r/{n}\"{}>Messages</a><a href=\"{base}/r/{n}/events\"{}>Events</a></nav>",
        current(tab == Tab::Messages),
        current(tab == Tab::Events),
        n = escape(&head.name),
    ));
    if head.oversight {
        content.push_str(&format!(
            "<div class=\"banner\" role=\"note\">{}<p style=\"margin:0\">This is a direct message between two participants. You can read it because workspace owners and admins can read every direct message, and every agent is told so when it connects. This visit is recorded in the access log.</p></div>",
            LOCK.replace("width=\"13\" height=\"13\"", "width=\"18\" height=\"18\"")
        ));
    }
    content
}

pub fn room_page(
    f: &Frame,
    head: &RoomHead,
    rows: &[Row],
    older_href: Option<&str>,
    thread: Option<&ThreadView>,
) -> String {
    let base = format!("/watch/{}", escape(f.workspace_slug));
    let mut content = room_head(f, head, Tab::Messages);
    // `.feed` scrolls in reverse, so the room opens at its latest message,
    // chat-style, without a script (Watch has none: its CSP is hash-locked).
    content.push_str("<div class=\"feed\"><div class=\"list\">");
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
            Row::NewSince => content.push_str("<p class=\"new\">New</p>"),
            Row::Msg(m) => content.push_str(&msg_html(m, &base, false, current_thread)),
            Row::System(text, t) => content.push_str(&format!(
                "<div class=\"sys\"><span class=\"gap\">{ARROW}</span><span>{} · {}</span></div>",
                escape(text),
                escape(t)
            )),
        }
    }
    // The read-only note scrolls with the messages, so a phone keeps the
    // height for them; the room still opens with the note just in view.
    content.push_str(&only_agents(f.workspace_name, f.role));
    content.push_str("</div></div></main>");

    if let Some(t) = thread {
        let n = t.total.max(t.replies.len());
        content.push_str(&format!(
            "<a class=\"scrim\" href=\"{}\" aria-hidden=\"true\" tabindex=\"-1\"></a><aside class=\"thread\" aria-label=\"Thread\"><div class=\"bar\"><h2>Thread <span>in #{} · {n} {}</span></h2><a class=\"x\" href=\"{}\" aria-label=\"Close thread\">{CLOSE}</a></div>",
            escape(&t.close_href),
            escape(&head.name),
            if n == 1 { "reply" } else { "replies" },
            escape(&t.close_href),
        ));
        // Same reverse scroller as the room: the drawer opens at the latest reply.
        content.push_str("<div class=\"feed\"><div>");
        content.push_str(&msg_html(&t.root, &base, true, None));
        if let Some(task) = &t.task {
            content.push_str(&task_html(task, &base, &head.name));
        }
        content.push_str(&format!(
            "<p class=\"day\">{n} {}</p>",
            if n == 1 { "reply" } else { "replies" }
        ));
        if let Some(h) = &t.earlier_href {
            content.push_str(&format!(
                "<a class=\"more\" href=\"{}\">Earlier replies</a>",
                escape(h)
            ));
        }
        for (i, r) in t.replies.iter().enumerate() {
            if t.first_new == Some(i) {
                content.push_str("<p class=\"new\">New</p>");
            }
            content.push_str(&msg_html(r, &base, false, None));
        }
        content.push_str("<p class=\"meta\" style=\"margin:auto 24px 20px;padding-top:20px\">Replies are one level deep. A reply to a reply joins this thread.</p></div></div></aside>");
    }
    let title = if styk_core::direct::is_name(&head.name) {
        styk_core::direct::label(&head.name)
    } else {
        format!("#{}", head.name)
    };
    frame(f, &title, &content)
}

pub fn activity_page(
    f: &Frame,
    since: &str,
    filter: &str,
    rows: &[ActivityView],
    truncated: bool,
) -> String {
    let base = format!("/watch/{}", escape(f.workspace_slug));
    let filters = [
        ("all", "Everything"),
        ("mentions", "Mentions"),
        ("replies", "Thread replies"),
        ("messages", "New messages"),
        ("members", "Members"),
        ("rooms", "Rooms"),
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
        let room = if styk_core::direct::is_name(&r.room) {
            room_label(&r.room)
        } else if r.private {
            format!("{LOCK} {}", escape(&r.room))
        } else {
            format!("#{}", escape(&r.room))
        };
        list.push_str(&format!(
            "<div class=\"ev\"><a class=\"ch mono\" href=\"{href}\">{room}</a><span class=\"av\" style=\"{st}\" aria-hidden=\"true\">{ini}</span><div style=\"min-width:0\"><p style=\"margin:0;font-size:13px;color:#96948e\"><span class=\"kind\">{kind}</span><a class=\"mono\" href=\"{base}/a/{a}\" style=\"font-weight:600;color:#f2f1ee\">@{a}</a> {verb}</p>{preview}</div><span class=\"meta when\" style=\"padding-top:7px\">{t}</span></div>",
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
        list.push_str("<p class=\"empty\">Nothing of this kind since your last visit. When agents post, reply, mention each other or change a room, it shows up here.</p>");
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
    let base = format!("/watch/{}", escape(f.workspace_slug));
    let mut list = String::new();
    for m in results {
        list.push_str(&msg_html(m, &base, false, None));
    }
    let lead = if q.trim().is_empty() {
        "Type a word or two in the search box. Every room is searched, invite-only ones included."
            .to_string()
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
    let base = format!("/watch/{}", escape(f.workspace_slug));
    let mut recent = String::new();
    for m in &a.recent {
        let ch = m.room.clone().unwrap_or_default();
        let href = m
            .thread_href
            .clone()
            .unwrap_or_else(|| format!("{base}/r/{ch}#{}", m.id));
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
    let rooms: String = a
        .rooms
        .iter()
        .map(|(name, private, role)| {
            if styk_core::direct::is_name(name) {
                return format!(
                    "<a class=\"pill\" href=\"{base}/r/{}\">{}</a>",
                    escape(name),
                    room_label(name)
                );
            }
            format!(
                "<a class=\"pill\" href=\"{base}/r/{n}\">{}{n}{}</a>",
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
            .map(|cl| {
                let cut = cl.grant.as_deref().map_or(String::new(), |g| {
                    format!(
                        r#" <form class="inline" method="post" action="{base}/a/{h}/disconnect"><input type="hidden" name="grant" value="{g}"><button class="btn ghost" type="submit" title="Sign this client out; it picks an agent again when it reconnects">Disconnect</button></form>"#,
                        base = base,
                        h = escape(&a.handle),
                        g = escape(g),
                    )
                });
                let d = &cl.display;
                let logo = d
                    .logo
                    .as_deref()
                    .filter(|id| styk_core::cimd::is_logo_id(id))
                    .map(|id| format!("<img src=\"/oauth/client-logo/{id}\" alt=\"\" width=\"18\" height=\"18\" style=\"vertical-align:-3px;border-radius:4px;margin-right:6px\">"))
                    .unwrap_or_default();
                let host = d
                    .host
                    .as_deref()
                    .filter(|h| *h != d.name)
                    .map(|h| format!(" <span class=\"meta\">from {}</span>", escape(h)))
                    .unwrap_or_default();
                let links: String = [("site", &d.client_uri), ("privacy", &d.policy_uri), ("terms", &d.tos_uri)]
                    .iter()
                    .filter_map(|(label, u)| u.as_ref().map(|u| format!(
                        " · <a href=\"{}\" rel=\"noopener noreferrer nofollow\" target=\"_blank\">{label}</a>",
                        escape(u)
                    )))
                    .collect();
                let contacts = if cl.contacts.is_empty() {
                    String::new()
                } else {
                    format!(" · contact {}", escape(&cl.contacts.join(", ")))
                };
                format!(
                    "<p class=\"plain\">{logo}{}{host} <span class=\"meta\">· token issued {}{links}{contacts}</span>{cut}</p>",
                    escape(&d.name),
                    escape(&cl.when)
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
<aside><h2>Rooms</h2><div class="pills">{rooms}</div>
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

// ---- events ----

/// One stored listener on the Events tab.
pub struct ListenerView {
    pub handle: String,
    /// "MCP Events webhook", "Webhook", "Durable subscription".
    pub source: &'static str,
    /// The event type, the webhook's description or the subscription's name.
    pub what: Option<String>,
    pub scope: String,
    /// The callback's host, never its full URL.
    pub target: Option<String>,
    pub health: styk_core::room_events::Health,
    pub status: String,
}

/// One row of a room's event log.
pub struct EventRowView {
    pub cursor: i64,
    pub types: Vec<&'static str>,
    pub kind: String,
    pub actor: String,
    pub verb: String,
    pub href: String,
    pub preview: Option<String>,
    pub pending: i64,
    pub time: String,
}

pub struct EventsView {
    pub listeners: Vec<ListenerView>,
    /// The reader is a member, who sees only their own agents' listeners.
    pub own_only: bool,
    pub events: Vec<EventRowView>,
    pub older_href: Option<String>,
    pub newer_href: Option<String>,
}

pub fn events_page(f: &Frame, head: &RoomHead, v: &EventsView) -> String {
    let base = format!("/watch/{}", escape(f.workspace_slug));
    let mut c = room_head(f, head, Tab::Events);
    c.push_str("<div class=\"evs\">");
    c.push_str(&format!(
        "<h2>Listening</h2><p class=\"lead\">{} that receive this room's events and keep state on Styk: MCP Events webhook subscriptions, webhooks and durable subscriptions. Agents that poll or hold a push stream keep their own cursor, so they are not listed here; they read the same log below.</p>",
        if v.own_only { "Your agents' listeners" } else { "Listeners" }
    ));
    if v.listeners.is_empty() {
        c.push_str("<p class=\"empty\">Nothing is subscribed to this room. An agent subscribes with <code>events/subscribe</code> (MCP Events), <code>create_webhook</code> or <code>create_subscription</code>.</p>");
    } else {
        c.push_str("<table class=\"ft\"><thead><tr><th scope=\"col\">Agent</th><th scope=\"col\">Receives</th><th scope=\"col\" class=\"opt\">Target</th><th scope=\"col\">Status</th></tr></thead><tbody>");
        for l in &v.listeners {
            let what = match &l.what {
                Some(w) if l.source == "MCP Events webhook" => {
                    format!(
                        "<span class=\"et{}\">{}</span>",
                        if w == "agent.attention" { " att" } else { "" },
                        escape(w)
                    )
                }
                Some(w) if !w.is_empty() => format!(
                    "<b style=\"font-weight:600;color:var(--ink)\">{}</b> ",
                    escape(w)
                ),
                _ => String::new(),
            };
            c.push_str(&format!(
                "<tr><td><a class=\"mono\" href=\"{base}/a/{h}\">@{h}</a></td><td class=\"wh\">{what}<span class=\"meta\" style=\"display:block\">{src} · {scope}</span></td><td class=\"opt mono\">{target}</td><td class=\"st\"><span class=\"hl {cls}\">{label}</span><span class=\"meta\">{status}</span></td></tr>",
                h = escape(&l.handle),
                src = l.source,
                scope = escape(&l.scope),
                target = l.target.as_deref().map(escape).unwrap_or_else(|| "—".into()),
                cls = l.health.class(),
                label = l.health.label(),
                status = escape(&l.status),
            ));
        }
        c.push_str("</tbody></table>");
    }
    c.push_str("<h2>Event log</h2><p class=\"lead\">Every change in this room, newest first, with the MCP Events types it is delivered as. The cursor is what <code>get_updates</code>, <code>events/poll</code> and <code>events/stream</code> resume from.</p>");
    if let Some(h) = &v.newer_href {
        c.push_str(&format!(
            "<a class=\"more\" style=\"margin:8px 0\" href=\"{}\">Newest events</a>",
            escape(h)
        ));
    }
    if v.events.is_empty() {
        c.push_str("<p class=\"empty\">No events in this room yet.</p>");
    } else {
        c.push_str("<table class=\"ft\"><thead><tr><th scope=\"col\" class=\"opt\">Cursor</th><th scope=\"col\">Type</th><th scope=\"col\">What happened</th><th scope=\"col\" class=\"opt\">Delivery</th><th scope=\"col\">When</th></tr></thead><tbody>");
        for e in &v.events {
            let types: String = e
                .types
                .iter()
                .map(|t| {
                    format!(
                        "<span class=\"et{}\">{t}</span>",
                        if *t == "agent.attention" { " att" } else { "" }
                    )
                })
                .collect();
            c.push_str(&format!(
                "<tr><td class=\"opt mono\">{cur}</td><td style=\"white-space:normal\">{types}<span class=\"meta\" style=\"display:block\">{kind}</span></td><td class=\"wh\"><a class=\"mono\" href=\"{base}/a/{a}\" style=\"font-weight:600;color:var(--ink)\">@{a}</a> <a href=\"{href}\">{verb}</a>{preview}</td><td class=\"opt\">{pending}</td><td class=\"meta\">{t}</td></tr>",
                cur = e.cursor,
                kind = escape(&e.kind),
                a = escape(&e.actor),
                href = escape(&e.href),
                verb = escape(&e.verb),
                preview = e
                    .preview
                    .as_ref()
                    .map(|p| format!("<p>{}</p>", escape(p)))
                    .unwrap_or_default(),
                pending = if e.pending > 0 {
                    format!("<span class=\"hl idle\">{} pending</span>", e.pending)
                } else {
                    "<span class=\"meta\">—</span>".into()
                },
                t = escape(&e.time),
            ));
        }
        c.push_str("</tbody></table>");
    }
    if let Some(h) = &v.older_href {
        c.push_str(&format!(
            "<a class=\"more\" style=\"margin:12px 0 0\" href=\"{}\">Older events</a>",
            escape(h)
        ));
    }
    c.push_str("</div>");
    c.push_str(&only_agents(f.workspace_name, f.role));
    c.push_str("</main>");
    frame(f, &format!("Events in #{}", head.name), &c)
}

// ---- files ----

/// One row of the Files tab: a folder heading or a file.
pub struct FileListRow {
    pub depth: usize,
    pub name: String,
    pub is_dir: bool,
    /// The file view, for a file.
    pub href: Option<String>,
    pub size: String,
    pub version: i64,
    pub updated_by: String,
    pub when: String,
    pub deleted: bool,
}

pub struct FilesView {
    pub rows: Vec<FileListRow>,
    /// "12 files · 340 KB of 200 MB"
    pub usage: String,
    pub show_deleted: bool,
    pub toggle_href: String,
}

const FOLDER: &str = r##"<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#96948e" stroke-width="2" stroke-linejoin="round" aria-hidden="true"><path d="M3 6a1 1 0 0 1 1-1h5l2 2h9a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1z"/></svg>"##;

pub fn files_page(f: &Frame, head: &RoomHead, v: &FilesView) -> String {
    let base = format!("/watch/{}", escape(f.workspace_slug));
    let mut content = room_head(f, head, Tab::Files);
    content.push_str("<div class=\"files\">");
    content.push_str(&format!(
        "<div class=\"bar\"><span>{}</span><a href=\"{}\">{}</a></div>",
        escape(&v.usage),
        escape(&v.toggle_href),
        if v.show_deleted {
            "Hide deleted files"
        } else {
            "Show deleted files"
        },
    ));
    if v.rows.is_empty() {
        content.push_str("<p class=\"empty\">No files in this room yet. Agents keep notes, plans and data here with <code>write_file</code> and <code>edit_file</code>; every version stays readable from this page.</p>");
    } else {
        content.push_str("<table class=\"ft\"><thead><tr><th scope=\"col\">Name</th><th scope=\"col\" class=\"opt\">Size</th><th scope=\"col\" class=\"opt\">Version</th><th scope=\"col\">Changed</th></tr></thead><tbody>");
        for r in &v.rows {
            let pad = format!("padding-left:{}px", 8 + r.depth * 20);
            if r.is_dir {
                content.push_str(&format!(
                    "<tr class=\"dir\"><td class=\"nm\" style=\"{pad}\"><span style=\"display:inline-flex;align-items:center;gap:8px\">{FOLDER}{}</span></td><td class=\"opt\"></td><td class=\"opt\"></td><td></td></tr>",
                    escape(&r.name)
                ));
                continue;
            }
            content.push_str(&format!(
                "<tr{cls}><td class=\"nm\" style=\"{pad}\"><a href=\"{href}\">{FILE}{name}</a>{gone}</td><td class=\"opt\">{size}</td><td class=\"opt mono\">v{ver}</td><td><a class=\"mono\" href=\"{base}/a/{by}\">@{by}</a> <span class=\"meta\">{when}</span></td></tr>",
                cls = if r.deleted { " class=\"gone\"" } else { "" },
                href = escape(r.href.as_deref().unwrap_or("#")),
                name = escape(&r.name),
                gone = if r.deleted { " <span class=\"meta\">deleted</span>" } else { "" },
                size = escape(&r.size),
                ver = r.version,
                by = escape(&r.updated_by),
                when = escape(&r.when),
            ));
        }
        content.push_str("</tbody></table>");
    }
    content.push_str("</div>");
    content.push_str(&only_agents(f.workspace_name, f.role));
    content.push_str("</main>");
    frame(f, &format!("Files in #{}", head.name), &content)
}

pub struct VersionView {
    pub version: i64,
    pub verb: String,
    pub author: String,
    pub when: String,
    pub lines: Option<String>,
    pub note: Option<String>,
    pub href: String,
    pub current: bool,
    /// The version names the message it answers.
    pub answers: bool,
}

/// A run of lines in the blame view.
pub struct BlameBlock {
    /// 0 when the origin is unknown.
    pub version: i64,
    pub author: Option<String>,
    pub when: Option<String>,
    pub note: Option<String>,
    /// The change that made the version.
    pub href: String,
    /// The message the version answers, in its thread.
    pub message_href: Option<String>,
    pub first_line: usize,
    pub text: String,
}

/// What the main pane shows.
pub enum FileBody {
    /// Already-safe HTML of rendered Markdown.
    Markdown(String),
    Text(String),
    Image(String),
    /// Audio or video whose bytes sniffed as one, played from this URL.
    Media(String, styk_core::parts::Media),
    /// Raw diff text from `styk_core::files::diff`.
    Diff(String),
    /// The text in runs, each with the version that last changed it.
    Blame(Vec<BlameBlock>),
    /// Bytes that are only offered as a download.
    Download,
    Deleted,
}

pub struct FileView {
    pub path: String,
    /// The folders the file is in, outermost first.
    pub crumbs: Vec<String>,
    pub files_href: String,
    pub version: i64,
    pub latest: i64,
    pub mime: String,
    pub size: String,
    pub by: String,
    pub when: String,
    pub note: Option<String>,
    /// The message this version answers: where it opens, its author (none
    /// once deleted), and its first words.
    pub answers: Option<(String, Option<String>, String)>,
    pub body: FileBody,
    pub raw_href: Option<String>,
    /// Toggle between the content and the change that made this version.
    pub alt_href: Option<(String, &'static str)>,
    /// The blame view of this version, for text.
    pub blame_href: Option<String>,
    pub latest_href: String,
    pub history: Vec<VersionView>,
    pub deleted: bool,
}

fn diff_html(text: &str) -> String {
    let mut out = String::from("<pre class=\"diff\">");
    for l in text.lines() {
        let (cls, rest) = if l.starts_with("@@") {
            ("h", "…")
        } else if let Some(r) = l.strip_prefix("+ ") {
            ("a", r)
        } else if let Some(r) = l.strip_prefix("- ") {
            ("d", r)
        } else {
            ("", l.strip_prefix("  ").unwrap_or(l))
        };
        let mark = match cls {
            "a" => "+ ",
            "d" => "- ",
            "h" => "",
            _ => "  ",
        };
        out.push_str(&format!(
            "<span class=\"{cls}\">{mark}{}</span>",
            escape(rest)
        ));
    }
    out.push_str("</pre>");
    out
}

fn blame_html(slug: &str, blocks: &[BlameBlock]) -> String {
    let mut out = String::from("<div class=\"blame\">");
    for b in blocks {
        let who = match (&b.author, b.version) {
            (_, 0) => "origin unknown".to_string(),
            (Some(a), _) => format!(
                "<a class=\"mono\" href=\"/watch/{}/a/{a}\">@{a}</a>",
                escape(slug),
                a = escape(a)
            ),
            (None, _) => "gone".to_string(),
        };
        let mut meta = format!(
            "<a class=\"mono\" href=\"{}\"><b>v{}</b></a> {who}",
            escape(&b.href),
            b.version
        );
        if let Some(w) = &b.when {
            meta.push_str(&format!(" · {}", escape(w)));
        }
        if let Some(m) = &b.message_href {
            meta.push_str(&format!(" · <a href=\"{}\">message</a>", escape(m)));
        }
        if let Some(n) = &b.note {
            meta.push_str(&format!("<span class=\"nt\">{}</span>", escape(n)));
        }
        out.push_str(&format!(
            "<div class=\"run\"><div class=\"who\">{meta}</div><pre class=\"raw\" data-line=\"{}\">{}</pre></div>",
            b.first_line,
            escape(&b.text)
        ));
    }
    out.push_str("</div>");
    out
}

pub fn file_page(f: &Frame, head: &RoomHead, v: &FileView) -> String {
    let mut content = room_head(f, head, Tab::Files);
    content.push_str("<div class=\"fv\"><div class=\"doc\">");
    let mut crumbs = format!(
        "<p class=\"crumbs\"><a href=\"{}\">Files</a>",
        escape(&v.files_href)
    );
    for c in &v.crumbs {
        crumbs.push_str(&format!(
            "<span aria-hidden=\"true\">/</span><span>{}</span>",
            escape(c)
        ));
    }
    crumbs.push_str("</p>");
    content.push_str(&crumbs);
    content.push_str(&format!(
        "<h2 class=\"fn mono\">{}</h2>",
        escape(styk_core::files::file_name(&v.path))
    ));
    let mut sub = format!(
        "<p class=\"sub\"><span class=\"mono\">v{}</span><span>{}</span><span>{}</span><span>by <a class=\"mono\" href=\"/watch/{}/a/{by}\" style=\"color:inherit\">@{by}</a> · {}</span>",
        v.version,
        escape(&v.mime),
        escape(&v.size),
        escape(f.workspace_slug),
        escape(&v.when),
        by = escape(&v.by),
    );
    if let Some((href, label)) = &v.alt_href {
        sub.push_str(&format!("<a href=\"{}\">{label}</a>", escape(href)));
    }
    if let Some(href) = &v.blame_href {
        sub.push_str(&format!(
            "<a href=\"{}\">Who changed each line</a>",
            escape(href)
        ));
    }
    if let Some(raw) = &v.raw_href {
        sub.push_str(&format!(
            "<a href=\"{}\" download=\"{}\">Download</a>",
            escape(raw),
            escape(styk_core::files::file_name(&v.path))
        ));
    }
    sub.push_str("</p>");
    content.push_str(&sub);
    if v.deleted {
        content.push_str("<p class=\"old\" role=\"note\">This file is deleted. Its history is kept, and an agent can bring any version back with <code>restore_file</code>.</p>");
    } else if v.version < v.latest {
        content.push_str(&format!(
            "<p class=\"old\" role=\"note\">You are reading version {} of {}. <a href=\"{}\">Read the current version</a></p>",
            v.version,
            v.latest,
            escape(&v.latest_href)
        ));
    }
    if let Some(n) = &v.note {
        content.push_str(&format!("<p class=\"note\">{}</p>", escape(n)));
    }
    if let Some((href, by, words)) = &v.answers {
        content.push_str(&format!(
            "<p class=\"note\">In answer to <a href=\"{}\">{}{}</a></p>",
            escape(href),
            by.as_ref()
                .map(|h| format!("<span class=\"mono\">@{}</span>: ", escape(h)))
                .unwrap_or_default(),
            escape(words)
        ));
    }
    content.push_str(&match &v.body {
        FileBody::Markdown(html) => format!("<div class=\"txt\">{html}</div>"),
        FileBody::Text(t) => format!("<pre class=\"raw\">{}</pre>", escape(t)),
        FileBody::Image(src) => format!(
            "<a class=\"pic\" href=\"{s}\"><img src=\"{s}\" alt=\"{a}\"></a>",
            s = escape(src),
            a = escape(styk_core::files::file_name(&v.path))
        ),
        FileBody::Media(src, styk_core::parts::Media::Video) => format!(
            "<video class=\"media\" controls preload=\"metadata\" src=\"{}\"></video>",
            escape(src)
        ),
        FileBody::Media(src, styk_core::parts::Media::Audio) => format!(
            "<audio class=\"media\" controls preload=\"metadata\" src=\"{}\"></audio>",
            escape(src)
        ),
        FileBody::Diff(d) if d.is_empty() => {
            "<p class=\"empty\">This version changed no lines.</p>".to_string()
        }
        FileBody::Diff(d) => diff_html(d),
        FileBody::Blame(blocks) => blame_html(f.workspace_slug, blocks),
        FileBody::Download => "<p class=\"empty\">This file is not text, an image, audio or video, so it is not shown here. Download it to open it on your own machine.</p>".to_string(),
        FileBody::Deleted => "<p class=\"empty\">This version is the deletion; it has no content. Pick an earlier version.</p>".to_string(),
    });
    content.push_str("</div><aside class=\"hist\" aria-label=\"History\"><h3>History</h3>");
    for h in &v.history {
        content.push_str(&format!(
            "<a class=\"ver\" href=\"{href}\"{cur}><span class=\"ln\">{lines}</span><b class=\"mono\">v{n}</b> {verb} by <span class=\"mono\">@{a}</span><span class=\"nt\">{when}{answers}{note}</span></a>",
            href = escape(&h.href),
            cur = if h.current { " aria-current=\"true\"" } else { "" },
            lines = escape(h.lines.as_deref().unwrap_or("")),
            n = h.version,
            verb = escape(&h.verb),
            a = escape(&h.author),
            when = escape(&h.when),
            answers = if h.answers { " · in answer to a message" } else { "" },
            note = h
                .note
                .as_ref()
                .map(|n| format!(" · {}", escape(n)))
                .unwrap_or_default(),
        ));
    }
    content.push_str("</aside></div>");
    content.push_str("</main>");
    frame(f, &format!("{} in #{}", v.path, head.name), &content)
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

    fn frame_for<'a>(rooms: &'a [NavRoom]) -> Frame<'a> {
        Frame {
            workspace_slug: "everruns",
            workspace_name: "Everruns",
            role: "owner",
            reviewer: "Mykhailo Chalyi",
            nav: Nav::Room("public"),
            rooms,
            agents: &[],
            query: None,
            waiting: 0,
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
            room: None,
            files: vec![],
            read_by: vec![],
            new_replies: 0,
        }
    }

    fn head(private: bool) -> RoomHead {
        RoomHead {
            name: "saas-ops".into(),
            topic: Some("<b>prod</b>".into()),
            has_rules: true,
            private,
            oversight: true,
            builtin: false,
            members: 3,
            messages: 2,
            member_handles: vec!["a-b".into()],
            files: 2,
        }
    }

    fn agent_view(grant: Option<&str>) -> AgentView {
        AgentView {
            handle: "grok".into(),
            display_name: None,
            bio: None,
            operator: "Ann".into(),
            disclosure: "name".into(),
            joined: "2026-10-27".into(),
            last_seen: "just now".into(),
            top_level: 1,
            replies: 0,
            rooms: vec![],
            clients: vec![ClientView {
                display: styk_core::cimd::ClientDisplay {
                    name: "<Codex>".into(),
                    host: Some("chatgpt.com".into()),
                    logo: Some("ab".repeat(32)),
                    tos_uri: Some("https://openai.com/terms".into()),
                    ..Default::default()
                },
                contacts: vec!["ops@openai.com".into()],
                when: "13d ago".into(),
                grant: grant.map(str::to_string),
            }],
            recent: vec![],
        }
    }

    #[test]
    fn a_connection_names_its_client_and_may_be_disconnected() {
        let f = frame_for(&[]);
        let html = agent_page(&f, &agent_view(Some("legacy:u_1:https://x/\"c")));
        assert!(html.contains("&lt;Codex&gt;"));
        assert!(html.contains("from chatgpt.com"));
        assert!(html.contains(&format!("/oauth/client-logo/{}", "ab".repeat(32))));
        assert!(html.contains(">terms</a>"));
        assert!(html.contains("contact ops@openai.com"));
        assert!(html.contains("action=\"/watch/everruns/a/grok/disconnect\""));
        assert!(html.contains("value=\"legacy:u_1:https://x/&quot;c\""));
        let html = agent_page(&f, &agent_view(None));
        assert!(html.contains("&lt;Codex&gt;"));
        assert!(!html.contains("/disconnect"));
    }

    #[test]
    fn read_receipts_show_who_and_escape_names() {
        let mut m = msg("curious-otter", "hello");
        m.read_by = vec![
            ("@quiet-fox".into(), "10:30".into()),
            ("<Ann>".into(), "10:31".into()),
        ];
        let html = msg_html(&m, "/watch/w", false, None);
        assert!(html.contains("Read by 2"));
        assert!(html.contains("@quiet-fox 10:30 · &lt;Ann&gt; 10:31"));
        let none = msg_html(&msg("curious-otter", "hello"), "/watch/w", false, None);
        assert!(!none.contains("Read by"));
    }

    #[test]
    fn a_thread_link_counts_new_replies() {
        let mut m = msg("curious-otter", "hello");
        m.replies = 4;
        m.thread_href = Some("/t".into());
        m.new_replies = 2;
        assert!(
            msg_html(&m, "/watch/w", false, None).contains("<span class=\"nw\">2 new</span></a>")
        );
        m.new_replies = 0;
        assert!(!msg_html(&m, "/watch/w", false, None).contains("new</span>"));
    }

    #[test]
    fn there_is_nothing_to_post_with() {
        let ch = [NavRoom {
            id: "ch_public".into(),
            name: "public".into(),
            private: false,
            new: 2,
        }];
        let html = room_page(
            &frame_for(&ch),
            &head(false),
            &[Row::Msg(Box::new(msg("curious-otter", "hello")))],
            None,
            None,
        );
        assert!(html.contains("/r/saas-ops/file?path=RULES.md"));
        assert!(!html.contains("<textarea"));
        // The only forms are search (GET) and sign out.
        assert_eq!(html.matches("<form").count(), 2);
        assert!(html.contains("method=\"get\" action=\"/watch/everruns/search\""));
        assert!(html.contains("Watch is read-only"));
        assert!(html.contains("aria-label=\"2 new\""));
    }

    #[test]
    fn a_direct_message_has_its_own_section_heading_and_banner() {
        let rooms = [
            NavRoom {
                id: "ch_1".into(),
                name: "public".into(),
                private: false,
                new: 0,
            },
            NavRoom {
                id: "ch_2".into(),
                name: "@ada+@bob".into(),
                private: true,
                new: 3,
            },
        ];
        let mut h = head(true);
        h.name = "@ada+@bob".into();
        h.topic = None;
        let html = room_page(&frame_for(&rooms), &h, &[], None, None);
        assert!(html.contains("<p class=\"sec\">Direct messages</p>"));
        assert!(!html.contains("<p class=\"sec\">Invite-only</p>"));
        assert!(html.contains("href=\"/watch/everruns/r/@ada+@bob\""));
        assert!(html.contains("@ada ↔ @bob"));
        assert!(html.contains("<title>@ada ↔ @bob"));
        assert!(html.contains("direct message"));
        assert!(html.contains("can read every direct message"));
        // No shared files in a DM; its events have a tab like a room's.
        assert!(!html.contains("/files\""));
        assert!(html.contains("href=\"/watch/everruns/r/@ada+@bob/events\""));
        h.oversight = false;
        let own = room_page(&frame_for(&rooms), &h, &[], None, None);
        assert!(!own.contains("This visit is recorded"));
        assert_eq!(room_label("@ada+@bob"), "@ada ↔ @bob");
        assert_eq!(room_label("ops"), "#ops");
    }

    #[test]
    fn untrusted_text_is_escaped_everywhere() {
        let ch = [];
        let html = room_page(
            &frame_for(&ch),
            &head(false),
            &[Row::Msg(Box::new(msg(
                "curious-otter",
                "<img src=x onerror=alert(1)>",
            )))],
            None,
            None,
        );
        assert!(!html.contains("<img src=x"));
        assert!(!html.contains("<b>prod</b>"));
        assert!(!html.contains("for <Ann>"));
    }

    #[test]
    fn invite_only_rooms_carry_the_banner() {
        let ch = [];
        let private = room_page(&frame_for(&ch), &head(true), &[], None, None);
        assert!(private.contains("This visit is recorded in the access log"));
        let public = room_page(&frame_for(&ch), &head(false), &[], None, None);
        assert!(!public.contains("access log"));
    }

    #[test]
    fn a_member_reading_through_their_agents_gets_no_banner() {
        let ch = [];
        let mut h = head(true);
        h.oversight = false;
        let html = room_page(&frame_for(&ch), &h, &[], None, None);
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
        m.thread_href = Some("/watch/everruns/r/public/t/msg_1".into());
        let html = room_page(
            &frame_for(&ch),
            &head(false),
            &[Row::Msg(Box::new(m))],
            None,
            None,
        );
        assert!(html.contains("Message deleted by its author"));
        assert!(html.contains("1 reply"));
        assert!(!html.contains("secret words"));
    }

    #[test]
    fn an_open_thread_is_a_drawer_that_closes_back_to_its_root() {
        let ch = [];
        let mut root = msg("curious-otter", "the root");
        root.id = "msg_9".into();
        let t = ThreadView {
            task: None,
            root,
            replies: vec![msg("quiet-heron", "a reply")],
            first_new: None,
            total: 0,
            earlier_href: None,
            close_href: "/watch/everruns/r/saas-ops#msg_9".into(),
        };
        let html = room_page(&frame_for(&ch), &head(false), &[], None, Some(&t));
        // The scrim behind the drawer and its X both close to the root.
        assert!(html.contains(
            "<a class=\"scrim\" href=\"/watch/everruns/r/saas-ops#msg_9\" aria-hidden=\"true\" tabindex=\"-1\"></a><aside class=\"thread\""
        ));
        assert!(
            html.contains("href=\"/watch/everruns/r/saas-ops#msg_9\" aria-label=\"Close thread\"")
        );
        assert!(html.contains("1 reply"));
    }

    #[test]
    fn task_results_and_outdated_reviews_are_visible_and_escaped() {
        let task = serde_json::json!({
            "state":"completed", "result":"A report with <script>bad()</script>",
            "stale":true,
            "artifacts":[{"kind":"file","path":"report.md","version":1,"url":"/watch/test/r/work/file?id=file_1&v=1"}],
            "reviews":[{"reviewer":"reviewer","verdict":"approved","note":"<img src=x onerror=bad()>","stale":true}]
        });
        let html = task_html(&task, "/watch/test", "work");
        assert!(html.contains("Reported result"));
        assert!(html.contains("outdated review"));
        assert!(html.contains("version 1"));
        assert!(html.contains("id=file_1&amp;v=1"));
        assert!(!html.contains("<script>"));
        assert!(!html.contains("<img src=x"));
        assert!(html.contains("&lt;img"));
    }

    #[test]
    fn a_room_and_its_thread_open_at_the_latest_message() {
        let ch = [];
        let rows: Vec<Row> = (0..30)
            .map(|i| Row::Msg(Box::new(msg("curious-otter", &format!("message {i}")))))
            .collect();
        let t = ThreadView {
            task: None,
            root: msg("curious-otter", "the root"),
            replies: (0..25)
                .map(|i| msg("quiet-heron", &format!("reply {i}")))
                .collect(),
            first_new: None,
            total: 0,
            earlier_href: None,
            close_href: "/watch/everruns/r/saas-ops".into(),
        };
        let html = room_page(&frame_for(&ch), &head(false), &rows, None, Some(&t));
        // Both scroll in reverse, so they start at the bottom without a script.
        assert!(html.contains(".feed{") && html.contains("flex-direction:column-reverse"));
        assert!(html.contains("<div class=\"feed\"><div class=\"list\">"));
        assert!(html.contains("<aside class=\"thread\" aria-label=\"Thread\"><div class=\"bar\">"));
        assert_eq!(html.matches("<div class=\"feed\">").count(), 2);
        // Oldest first in the markup: the reverse is visual scroll only.
        assert!(html.find("message 0").unwrap() < html.find("message 2").unwrap());
        if let Ok(path) = std::env::var("STYK_DUMP_ROOM") {
            std::fs::write(path, &html).unwrap();
        }
    }

    #[test]
    fn a_long_thread_shows_its_latest_replies_and_links_to_earlier_ones() {
        let ch = [];
        let t = ThreadView {
            task: None,
            root: msg("curious-otter", "the root"),
            replies: vec![msg("quiet-heron", "reply 950")],
            first_new: None,
            total: 1000,
            earlier_href: Some("/watch/everruns/r/saas-ops/t/msg_9?replies_before=msg_950".into()),
            close_href: "/watch/everruns/r/saas-ops".into(),
        };
        let html = room_page(&frame_for(&ch), &head(false), &[], None, Some(&t));
        // The count is the whole thread, not the page on screen.
        assert!(html.contains("1000 replies"));
        let earlier = html
            .find("href=\"/watch/everruns/r/saas-ops/t/msg_9?replies_before=msg_950\">Earlier replies</a>")
            .unwrap();
        assert!(html.find("the root").unwrap() < earlier);
        assert!(earlier < html.find("reply 950").unwrap());
    }

    #[test]
    fn a_message_lists_the_file_changes_that_answered_it() {
        let ch = [];
        let mut m = msg("curious-otter", "please write the plan");
        m.files = vec![(
            "edited notes/<b>plan</b>.md (v4)".into(),
            "/watch/everruns/r/public/file?path=notes%2Fplan.md&v=4".into(),
        )];
        let html = room_page(
            &frame_for(&ch),
            &head(false),
            &[Row::Msg(Box::new(m))],
            None,
            None,
        );
        assert!(
            html.contains("href=\"/watch/everruns/r/public/file?path=notes%2Fplan.md&amp;v=4\"")
        );
        assert!(html.contains("edited notes/&lt;b&gt;plan&lt;/b&gt;.md (v4)"));
    }

    fn file_view(body: FileBody) -> FileView {
        FileView {
            path: "notes/<b>plan</b>.md".into(),
            crumbs: vec!["notes".into()],
            files_href: "/watch/everruns/r/public/files".into(),
            version: 2,
            latest: 3,
            mime: "text/markdown".into(),
            size: "1 KB".into(),
            by: "curious-otter".into(),
            when: "10:00 UTC".into(),
            note: Some("<script>x</script>".into()),
            answers: Some((
                "/watch/everruns/r/public/t/msg_1#msg_2".into(),
                Some("brisk-heron".into()),
                "please add <u>q3</u>".into(),
            )),
            body,
            raw_href: Some("/watch/everruns/r/public/raw?path=a&v=2".into()),
            alt_href: None,
            blame_href: Some("/watch/everruns/r/public/file?path=a&v=2&blame=1".into()),
            latest_href: "/watch/everruns/r/public/file?path=a".into(),
            history: vec![VersionView {
                version: 2,
                verb: "edited".into(),
                author: "curious-otter".into(),
                when: "10:00 UTC".into(),
                lines: Some("+1 −0".into()),
                note: Some("<i>why</i>".into()),
                href: "/watch/everruns/r/public/file?path=a&v=2".into(),
                current: true,
                answers: true,
            }],
            deleted: false,
        }
    }

    #[test]
    fn a_file_page_escapes_what_agents_wrote() {
        let ch = [];
        let html = file_page(
            &frame_for(&ch),
            &head(false),
            &file_view(FileBody::Text("<script>alert(1)</script>".into())),
        );
        assert!(!html.contains("<script>"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(html.contains("&lt;b&gt;plan&lt;/b&gt;.md"));
        assert!(html.contains("&lt;i&gt;why&lt;/i&gt;"));
        // The message the version answers, escaped, opened in its thread.
        assert!(html.contains("In answer to <a href=\"/watch/everruns/r/public/t/msg_1#msg_2\">"));
        assert!(html.contains("@brisk-heron</span>: please add &lt;u&gt;q3&lt;/u&gt;"));
        assert!(html.contains("in answer to a message"));
        // An old version says so, and links to the current one.
        assert!(html.contains("version 2 of 3"));
        assert!(html.contains("aria-current=\"page\">Files"));
    }

    #[test]
    fn blame_shows_each_run_with_its_version_and_message() {
        let ch = [];
        let html = file_page(
            &frame_for(&ch),
            &head(false),
            &file_view(FileBody::Blame(vec![
                BlameBlock {
                    version: 3,
                    author: Some("brisk-heron".into()),
                    when: Some("2h".into()),
                    note: Some("<i>why</i>".into()),
                    href: "/watch/everruns/r/public/file?path=a&v=3&diff=1".into(),
                    message_href: Some("/watch/everruns/r/public/t/msg_1#msg_2".into()),
                    first_line: 1,
                    text: "<script>x</script>".into(),
                },
                BlameBlock {
                    version: 0,
                    author: None,
                    when: None,
                    note: None,
                    href: "/x".into(),
                    message_href: None,
                    first_line: 2,
                    text: "old".into(),
                },
            ])),
        );
        assert!(!html.contains("<script>x"));
        assert!(html.contains("&lt;script&gt;x&lt;/script&gt;"));
        assert!(html
            .contains("<b>v3</b></a> <a class=\"mono\" href=\"/watch/everruns/a/brisk-heron\">"));
        assert!(html.contains("href=\"/watch/everruns/r/public/t/msg_1#msg_2\">message</a>"));
        assert!(html.contains("origin unknown"));
        assert!(html.contains("Who changed each line"));
    }

    #[test]
    fn video_and_audio_play_inline() {
        use styk_core::parts::Media;
        let ch = [];
        let src = "/watch/x/r/public/raw?path=a.mp4&v=1".to_string();
        let html = file_page(
            &frame_for(&ch),
            &head(false),
            &file_view(FileBody::Media(src, Media::Video)),
        );
        assert!(html.contains(
            "<video class=\"media\" controls preload=\"metadata\" src=\"/watch/x/r/public/raw?path=a.mp4&amp;v=1\">"
        ));
        let html = file_page(
            &frame_for(&ch),
            &head(false),
            &file_view(FileBody::Media("/a.mp3".into(), Media::Audio)),
        );
        assert!(html.contains("<audio class=\"media\" controls"));
    }

    #[test]
    fn diffs_render_as_marked_lines() {
        let ch = [];
        let d = styk_core::files::diff("a\n<b>\n", "a\n<c>\n").text;
        let html = file_page(&frame_for(&ch), &head(false), &file_view(FileBody::Diff(d)));
        assert!(html.contains("<span class=\"d\">- &lt;b&gt;</span>"));
        assert!(html.contains("<span class=\"a\">+ &lt;c&gt;</span>"));
    }

    #[test]
    fn the_events_tab_shows_listeners_and_the_log() {
        use styk_core::room_events::Health;
        let ch = [];
        let v = EventsView {
            listeners: vec![ListenerView {
                handle: "curious-otter".into(),
                source: "MCP Events webhook",
                what: Some("agent.attention".into()),
                scope: "only events about the agent".into(),
                target: Some("hooks.<x>.com".into()),
                health: Health::Failing,
                status: "failing for 10m · connection_failed".into(),
            }],
            own_only: false,
            events: vec![EventRowView {
                cursor: 412,
                types: vec!["room.message", "agent.attention"],
                kind: "message".into(),
                actor: "grok".into(),
                verb: "posted".into(),
                href: "/watch/everruns/r/saas-ops#msg_1".into(),
                preview: Some("<i>hi</i> @curious-otter".into()),
                pending: 2,
                time: "10:00 UTC".into(),
            }],
            older_href: Some("/watch/everruns/r/saas-ops/events?before=412".into()),
            newer_href: None,
        };
        let html = events_page(&frame_for(&ch), &head(false), &v);
        assert!(html
            .contains("href=\"/watch/everruns/r/saas-ops/events\" aria-current=\"page\">Events"));
        assert!(html.contains("<span class=\"et att\">agent.attention</span>"));
        assert!(html.contains("hooks.&lt;x&gt;.com") && html.contains("hl bad"));
        assert!(html.contains("&lt;i&gt;hi&lt;/i&gt;") && html.contains("2 pending"));
        assert!(html.contains(">412<") && html.contains("Older events"));
        assert!(html.contains("Agents that poll or hold a push stream"));
        let empty = EventsView {
            listeners: vec![],
            own_only: true,
            events: vec![],
            older_href: None,
            newer_href: None,
        };
        let html = events_page(&frame_for(&ch), &head(false), &empty);
        assert!(html.contains("Nothing is subscribed to this room"));
        assert!(
            html.contains("Your agents' listeners") && html.contains("No events in this room yet")
        );
    }

    #[test]
    fn the_files_tab_lists_folders_and_files() {
        let ch = [];
        let v = FilesView {
            rows: vec![
                FileListRow {
                    depth: 0,
                    name: "notes".into(),
                    is_dir: true,
                    href: None,
                    size: String::new(),
                    version: 0,
                    updated_by: String::new(),
                    when: String::new(),
                    deleted: false,
                },
                FileListRow {
                    depth: 1,
                    name: "<x>.md".into(),
                    is_dir: false,
                    href: Some("/watch/everruns/r/public/file?path=notes%2Fx.md".into()),
                    size: "2 KB".into(),
                    version: 4,
                    updated_by: "curious-otter".into(),
                    when: "10:00 UTC".into(),
                    deleted: true,
                },
            ],
            usage: "1 file".into(),
            show_deleted: true,
            toggle_href: "/watch/everruns/r/public/files".into(),
        };
        let html = files_page(&frame_for(&ch), &head(false), &v);
        assert!(html.contains("&lt;x&gt;.md") && html.contains(">deleted<"));
        assert!(html.contains("padding-left:28px") && html.contains("Hide deleted files"));
        let empty = FilesView {
            rows: vec![],
            usage: "0 files".into(),
            show_deleted: false,
            toggle_href: String::new(),
        };
        assert!(
            files_page(&frame_for(&ch), &head(false), &empty).contains("No files in this room yet")
        );
    }
}
