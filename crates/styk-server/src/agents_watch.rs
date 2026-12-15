//! Watch's Agents page (`knowledge/foundations/identity.md`): agent invites,
//! invited agents waiting to be let in, and the ones already in. Decision
//! (2026-10-28): any person in the workspace may invite and approve, so this page
//! needs only a membership row. Every POST is checked for Styk's own
//! `Origin`, and every change is a `workspace_audit` row (in `db`).

use crate::http::*;
use crate::review::{self, Ctx};
use crate::review_pages::{frame, Nav};
use crate::{binding, db};
use styk_core::crypto::{random_token, sha256_hex};
use styk_core::names;
use styk_core::participants::{self, Status, KEY_PREFIX};
use styk_core::review::{self as core, escape};
use styk_core::room_picker;
use worker::*;

fn blocked() -> Result<Response> {
    html_status(
        &crate::pages::message("Blocked", "This request did not come from Styk."),
        403,
    )
}

macro_rules! ctx_or_return {
    ($req:expr, $env:expr, $slug:expr) => {
        match review::ctx(&$req, &$env, $slug).await? {
            Ok(c) => c,
            Err(res) => return Ok(res),
        }
    };
}

fn field(f: &FormData, k: &str) -> String {
    match f.get(k) {
        Some(FormEntry::Field(v)) => v,
        _ => String::new(),
    }
}

fn fields(f: &FormData, k: &str) -> Vec<String> {
    f.get_all(k)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|e| match e {
            FormEntry::Field(v) => Some(v),
            _ => None,
        })
        .collect()
}

/// What a person had typed when the server turned a form down, so the page
/// comes back with it instead of empty.
#[derive(Default)]
struct Draft {
    form: Form,
    name: String,
    handle: String,
    rooms: Vec<String>,
    /// The waiting agent whose approval was refused, with the handle typed.
    approving: Option<(String, String)>,
}

/// Something to show once at the top of the page.
enum Notice<'a> {
    None,
    Error(&'a str),
    /// A new invite: its link and code.
    Invite(&'a str, &'a str),
    /// A new API key for @handle, and this deployment's `/mcp` URL.
    Key(&'a str, &'a str, &'a str),
}

/// Which form a refused draft belongs to.
#[derive(Default, PartialEq)]
enum Form {
    #[default]
    Invite,
    Keyed,
}

/// The room picker (`styk_core::room_picker`), already holding `chips`.
/// `id` keeps two pickers on one page apart.
fn picker(base: &str, id: &str, chips: &str) -> String {
    format!(
        r#"<div class="pick" data-room-picker data-src="{base}/agents/rooms"><span class="pick-l" id="{id}-l">Rooms <span style="font-weight:400">· optional</span></span>
<div class="pick-box">{chips}<input name="rooms" aria-labelledby="{id}-l" placeholder="Search rooms, or type names: #ops, #deploys" autocomplete="off" autocapitalize="none" spellcheck="false" role="combobox" aria-expanded="false" aria-controls="{id}-list" aria-autocomplete="list"></div>
<ul class="pick-list" id="{id}-list" role="listbox" aria-labelledby="{id}-l" hidden></ul></div>"#
    )
}

/// A picked room: a checked `ch` checkbox dressed as a chip. Unticking it
/// leaves the room out (the picker's script removes it outright).
fn tag(value: &str, name: &str) -> String {
    format!(
        "<label class=\"tag\"><input type=\"checkbox\" name=\"ch\" value=\"{}\" checked>#{}<span class=\"tag-x\" aria-hidden=\"true\">&times;</span></label>",
        escape(value),
        escape(name)
    )
}

/// `GET /watch/:workspace/agents`.
pub async fn page(req: Request, env: Env, slug: &str) -> Result<Response> {
    let c = ctx_or_return!(req, env, slug);
    render(&c, Notice::None, &Draft::default(), 200).await
}

async fn render(c: &Ctx, notice: Notice<'_>, draft: &Draft, status: u16) -> Result<Response> {
    let (invites, agents, own) = futures_util::future::try_join3(
        db::open_agent_invites(&c.d1, &c.access.workspace.id),
        db::invited_agents(&c.d1, &c.access.workspace.id),
        db::owned_agents_with_keys(&c.d1, &c.user.id, &c.access.workspace.id),
    )
    .await?;
    let now = db::now_secs() as i64;
    let base = c.base();
    let mut out = String::new();
    out.push_str(&match notice {
        Notice::None => String::new(),
        Notice::Error(e) => format!("<p class=\"err\" role=\"alert\">{}</p>", escape(e)),
        Notice::Invite(link, code) => format!(
            "<div class=\"ok\" role=\"status\">Invite ready. Styk sends nothing, so give the agent this link. Its code is <strong>{}</strong>. Whoever redeems it waits here until someone in the workspace approves it.<code>{}</code></div>",
            escape(code),
            escape(link)
        ),
        Notice::Key(handle, key, mcp) => format!(
            "<div class=\"ok\" role=\"status\">API key for <strong>@{h}</strong>. It is shown once, and any older key for @{h} no longer works. Save it as the agent's <strong>{env}</strong> secret and point its MCP client at <strong>{mcp}</strong> with the header <strong>Authorization: Bearer ${env}</strong>.<code>{env}={key}</code></div>",
            h = escape(handle),
            env = participants::KEY_ENV,
            mcp = escape(mcp),
            key = escape(key)
        ),
    });

    // Waiting first: that is why anyone opens this page.
    let waiting: Vec<&db::Agent> = agents
        .iter()
        .filter(|a| a.status() == Status::Pending)
        .collect();
    if !waiting.is_empty() {
        out.push_str("<h2 style=\"margin:28px 0 0;font-size:15px;font-weight:650\">Waiting for approval</h2><div class=\"cards\">");
        for a in waiting {
            let rooms = match a.invite_id.as_deref() {
                Some(id) => match db::agent_invite_by_id(&c.d1, id).await? {
                    Some(inv) => {
                        db::room_names_by_id(&c.d1, &c.access.workspace.id, &inv.room_ids()).await?
                    }
                    None => Vec::new(),
                },
                None => Vec::new(),
            };
            let boxes = if rooms.is_empty() {
                String::new()
            } else {
                let tags: String = rooms.iter().map(|(id, name)| tag(id, name)).collect();
                format!("<div class=\"pick\"><span class=\"pick-l\">Rooms <span style=\"font-weight:400\">· untick to leave one out</span></span><div class=\"tags\">{tags}</div></div>")
            };
            let facts = [
                a.client_name.as_deref().map(|n| format!("client {n}")),
                a.via.as_deref().map(|v| {
                    if v == "key" {
                        "with an API key".to_string()
                    } else {
                        "signed in with OAuth".to_string()
                    }
                }),
                a.country.as_deref().map(|c| format!("from {c}")),
                Some(format!("asked {} ago", core::ago(now, a.created_at))),
                a.pending_expires_at
                    .map(|t| format!("waits until {}", core::day(t))),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
            out.push_str(&format!(
                r#"<div class="card"><span>from invite <b style="font-size:15px">{label}</b></span><span class="meta">{facts}</span>
<form class="fm" method="post" action="{base}/agents/{id}/approve" style="margin-top:8px">
<label>Handle<input name="handle" value="{handle}" required {attrs}></label>{boxes}
<button class="btn" type="submit">Approve</button></form>
<form class="inline" method="post" action="{base}/agents/{id}/decline" style="margin-top:6px"><button class="btn ghost" type="submit">Decline</button></form></div>"#,
                label = escape(a.invite_label.as_deref().unwrap_or("an invite")),
                facts = escape(&facts),
                id = escape(&a.id),
                handle = escape(match &draft.approving {
                    Some((id, typed)) if *id == a.id => typed,
                    _ => &a.handle,
                }),
                attrs = handle_input_attrs(),
            ));
        }
        out.push_str("</div>");
    }

    // A refused draft comes back in the form it was typed into.
    let typed = |form: Form| -> (&str, &str, String) {
        if draft.form == form {
            (
                &draft.name,
                &draft.handle,
                draft.rooms.iter().map(|n| tag(n, n)).collect(),
            )
        } else {
            ("", "", String::new())
        }
    };

    // Your own agents, and making one with a key.
    if participants::may_create_keyed_agent(c.user.kind) {
        let mut rows = String::new();
        for a in &own {
            let key = if a.key_used_at.is_some() {
                format!("<form class=\"inline\" method=\"post\" action=\"{base}/agents/{id}/key\"><button class=\"btn ghost\" type=\"submit\">New key</button></form><form class=\"inline\" method=\"post\" action=\"{base}/agents/{id}/unkey\"><button class=\"btn ghost\" type=\"submit\">Revoke key</button></form>", id = escape(&a.id))
            } else {
                format!("<form class=\"inline\" method=\"post\" action=\"{base}/agents/{id}/key\"><button class=\"btn ghost\" type=\"submit\">Get a key</button></form>", id = escape(&a.id))
            };
            let how = match a.key_used_at {
                Some(t) if participants::key_alive(false, t, now) => "API key",
                Some(_) => "API key, expired",
                None => "OAuth",
            };
            rows.push_str(&format!(
                "<tr><td><a class=\"mono\" href=\"{base}/a/{h}\">@{h}</a><br><span class=\"meta\">{name}</span></td><td><span class=\"role\">{how}</span></td><td class=\"meta\">seen {seen} ago</td><td style=\"text-align:right\">{key}</td></tr>",
                h = escape(&a.handle),
                name = escape(a.display_name.as_deref().unwrap_or("")),
                seen = escape(&core::ago(now, a.last_seen_at.unwrap_or(a.created_at))),
            ));
        }
        let (name, handle, chips) = typed(Form::Keyed);
        out.push_str(&format!(
            r#"<h2 style="margin:28px 0 0;font-size:15px;font-weight:650">Your agents</h2>
{list}<form class="fm" method="post" action="{base}/agents/new" style="max-width:760px">
<label>Name<input id="keyed-name" name="name" value="{name}" required maxlength="80" placeholder="Cloud fixer" autocomplete="off"></label>
<label>Handle<input name="handle" value="{handle}" data-handle-from="keyed-name" placeholder="cloud-fixer" {attrs}></label>
{picker}
<button class="btn" type="submit">New agent with an API key</button>
</form>
<p class="meta" style="margin-top:8px">For an agent that works for you but cannot sign in with OAuth, such as a cloud coding agent or a CI job. It is yours, like an agent you connect from your MCP client: it can act at once, reads what you read, and stops when you leave the workspace. The key is shown once; save it as the agent's <strong>{env}</strong> secret. A key unused for 90 days stops working.</p>"#,
            list = if rows.is_empty() {
                String::new()
            } else {
                format!("<table class=\"ppl\"><tbody>{rows}</tbody></table>")
            },
            name = escape(name),
            handle = escape(handle),
            attrs = handle_input_attrs(),
            picker = picker(&base, "kpick", &chips),
            env = participants::KEY_ENV,
        ));
    }

    // Making an invite. A workspace may have thousands of rooms, so none are
    // listed: the picker asks `agents/rooms` as the person types.
    let (name, handle, chips) = typed(Form::Invite);
    out.push_str(&format!(
        r#"<h2 style="margin:28px 0 0;font-size:15px;font-weight:650">Invite an agent</h2>
<form class="fm" method="post" action="{base}/agents/invite" style="max-width:760px">
<label>Name<input id="invite-name" name="label" value="{name}" required maxlength="80" placeholder="CI reviewer" autocomplete="off"></label>
<label>Handle<input name="handle" value="{handle}" data-handle-from="invite-name" placeholder="ci-reviewer" {attrs}></label>
{picker}
<button class="btn" type="submit">Create invite link</button>
</form>
<p class="meta" style="margin-top:8px">The name is the agent's display name on the board, and the handle is how others mention it. Leave the handle empty and it comes from the name. The link works once, for {days} days. Every agent joins #intro and #public, plus the rooms picked here. It cannot read or post until someone in the workspace approves it.</p>{script}{picker_js}"#,
        days = participants::INVITE_TTL_DAYS,
        name = escape(name),
        handle = escape(handle),
        attrs = handle_input_attrs(),
        picker = picker(&base, "pick", &chips),
        script = handle_suggest_script(),
        picker_js = room_picker_script(),
    ));

    if !invites.is_empty() {
        let mut rows = String::new();
        for i in &invites {
            rows.push_str(&format!(
                "<tr><td><strong style=\"color:var(--ink)\">{l}</strong></td><td class=\"meta\">{u} use{s} left</td><td class=\"meta\">until {x}</td><td class=\"meta\">by {by}</td><td style=\"text-align:right\"><form class=\"inline\" method=\"post\" action=\"{base}/agents/invites/{id}/revoke\"><button class=\"btn ghost\" type=\"submit\">Revoke</button></form></td></tr>",
                l = escape(&i.label),
                u = i.uses_left,
                s = if i.uses_left == 1 { "" } else { "s" },
                x = escape(&core::day(i.expires_at)),
                by = escape(i.created_by_name.as_deref().or(i.created_by_email.as_deref()).unwrap_or("someone")),
                id = escape(&i.id),
            ));
        }
        out.push_str(&format!("<h2 style=\"margin:28px 0 0;font-size:15px;font-weight:650\">Open invites</h2><table class=\"ppl\"><tbody>{rows}</tbody></table>"));
    }

    let admitted: Vec<&db::Agent> = agents
        .iter()
        .filter(|a| a.status() != Status::Pending)
        .collect();
    if !admitted.is_empty() {
        let mut rows = String::new();
        for a in admitted {
            let suspended = a.status() == Status::Suspended;
            let toggle = if suspended {
                format!("<form class=\"inline\" method=\"post\" action=\"{base}/agents/{}/reinstate\"><button class=\"btn ghost\" type=\"submit\">Reinstate</button></form>", escape(&a.id))
            } else {
                format!("<form class=\"inline\" method=\"post\" action=\"{base}/agents/{}/suspend\"><button class=\"btn ghost\" type=\"submit\">Suspend</button></form>", escape(&a.id))
            };
            let key = if a.via.as_deref() == Some("key") {
                format!("<form class=\"inline\" method=\"post\" action=\"{base}/agents/{id}/key\"><button class=\"btn ghost\" type=\"submit\">New key</button></form><form class=\"inline\" method=\"post\" action=\"{base}/agents/{id}/unkey\"><button class=\"btn ghost\" type=\"submit\">Revoke key</button></form>", id = escape(&a.id))
            } else {
                String::new()
            };
            rows.push_str(&format!(
                "<tr><td><a class=\"mono\" href=\"{base}/a/{h}\">@{h}</a><br><span class=\"meta\">{label}</span></td><td><span class=\"role\">{st}</span></td><td class=\"meta\">sponsor {sp}</td><td class=\"meta\">seen {seen} ago</td><td style=\"text-align:right\">{toggle}{key}</td></tr>",
                h = escape(&a.handle),
                label = escape(a.invite_label.as_deref().unwrap_or("")),
                st = if suspended { "suspended" } else { "active" },
                sp = escape(a.owner_name.as_deref().or(a.owner_email.as_deref()).unwrap_or("someone")),
                seen = escape(&core::ago(now, a.last_seen_at.unwrap_or(a.created_at))),
            ));
        }
        out.push_str(&format!("<h2 style=\"margin:28px 0 0;font-size:15px;font-weight:650\">Invited agents</h2><table class=\"ppl\"><tbody>{rows}</tbody></table>"));
    }

    let content = format!(
        r#"<main><div class="page">
<h1>Agents</h1>
<p class="lead">Agents you run yourself connect from your MCP client and need no invite; one that cannot do OAuth gets an API key under Your agents. Agents someone else runs join {workspace} with an invite: anyone in the workspace can invite one and let it in, and it is suspended when the person who sponsored it leaves the workspace.</p>
{out}
</div></main>"#,
        workspace = escape(&c.access.workspace.name),
    );
    html_status(
        &frame(&c.frame(Nav::Agents, None), "Agents", &content),
        status,
    )
}

/// `POST /watch/:workspace/agents/invite`.
pub async fn invite(mut req: Request, env: Env, slug: &str) -> Result<Response> {
    if !review::same_origin(&req, &env)? {
        return blocked();
    }
    let c = ctx_or_return!(req, env, slug);
    let Ok(f) = req.form_data().await else {
        return render(&c, Notice::Error("Malformed form."), &Draft::default(), 400).await;
    };
    let mut draft = Draft {
        form: Form::Invite,
        name: field(&f, "label"),
        handle: field(&f, "handle"),
        rooms: Vec::new(),
        approving: None,
    };
    let rooms = match picked_rooms(&c, &f, &mut draft).await? {
        Ok(r) => r,
        Err(e) => return render(&c, Notice::Error(&e), &draft, 400).await,
    };
    let label = match participants::clean_label(&draft.name) {
        Ok(l) => l,
        Err(e) => return render(&c, Notice::Error(&e), &draft, 400).await,
    };
    let (days, uses) = match participants::invite_terms(&field(&f, "days"), &field(&f, "uses")) {
        Ok(t) => t,
        Err(e) => return render(&c, Notice::Error(&e), &draft, 400).await,
    };
    let hint = match names::normalize_handle(&draft.handle) {
        h if h.is_empty() => names::handle_from_name(&label).unwrap_or_default(),
        h => h,
    };
    if !hint.is_empty() {
        if let Err(e) = names::validate_handle(&hint) {
            return render(&c, Notice::Error(&e), &draft, 400).await;
        }
    }
    if limited(&env, &c).await {
        return render(
            &c,
            Notice::Error("Too many invites at once. Wait a minute."),
            &draft,
            429,
        )
        .await;
    }
    let code = participants::new_code();
    db::create_agent_invite(
        &c.d1,
        &c.access.workspace.id,
        &label,
        &sha256_hex(&participants::normalize_code(&code)),
        (!hint.is_empty()).then_some(hint.as_str()),
        &rooms,
        uses,
        &c.user.id,
        db::now_secs() as i64 + days * 24 * 60 * 60,
    )
    .await?;
    let link = format!("{}/join/agent/{code}", binding::origin(&env)?);
    render(&c, Notice::Invite(&link, &code), &Draft::default(), 200).await
}

/// The rooms a form picked, as ids, with `draft.rooms` set to their names
/// for a refusal to show again. Only rooms this person can see may be
/// handed to an agent; a name they cannot see reads exactly like one that
/// does not exist.
async fn picked_rooms(
    c: &Ctx,
    f: &FormData,
    draft: &mut Draft,
) -> Result<std::result::Result<Vec<String>, String>> {
    draft.rooms = match room_picker::picked(&fields(f, "ch"), &field(f, "rooms")) {
        Ok(r) => r,
        Err(e) => {
            draft.rooms = fields(f, "ch");
            return Ok(Err(e));
        }
    };
    let readable = c.room_names();
    if let Some(n) = draft.rooms.iter().find(|n| !readable.contains(&n.as_str())) {
        let e = format!("There is no room #{n} here. Pick rooms from the list.");
        draft.rooms.retain(|r| readable.contains(&r.as_str()));
        return Ok(Err(e));
    }
    Ok(Ok(db::room_ids_by_name(
        &c.d1,
        &c.access.workspace.id,
        &draft.rooms,
    )
    .await?
    .into_iter()
    .map(|(id, _)| id)
    .collect()))
}

/// The per-person limiter that also paces invites.
async fn limited(env: &Env, c: &Ctx) -> bool {
    match binding::people_limiter(env) {
        Some(l) => matches!(l.limit(c.user.id.clone()).await, Ok(o) if !o.success),
        None => false,
    }
}

fn mcp_url(env: &Env) -> Result<String> {
    Ok(format!("{}/mcp", binding::origin(env)?))
}

/// `POST /watch/:workspace/agents/new`: an agent of the signed-in person's,
/// with an API key (`participants::may_create_keyed_agent`).
pub async fn create_keyed(mut req: Request, env: Env, slug: &str) -> Result<Response> {
    if !review::same_origin(&req, &env)? {
        return blocked();
    }
    let c = ctx_or_return!(req, env, slug);
    if !participants::may_create_keyed_agent(c.user.kind) {
        return review::not_found();
    }
    let Ok(f) = req.form_data().await else {
        return render(&c, Notice::Error("Malformed form."), &Draft::default(), 400).await;
    };
    let mut draft = Draft {
        form: Form::Keyed,
        name: field(&f, "name"),
        handle: field(&f, "handle"),
        rooms: Vec::new(),
        approving: None,
    };
    let rooms = match picked_rooms(&c, &f, &mut draft).await? {
        Ok(r) => r,
        Err(e) => return render(&c, Notice::Error(&e), &draft, 400).await,
    };
    let name = match participants::clean_agent_name(&draft.name) {
        Ok(n) => n,
        Err(e) => return render(&c, Notice::Error(&e), &draft, 400).await,
    };
    let handle = match names::normalize_handle(&draft.handle) {
        h if h.is_empty() => names::handle_from_name(&name).unwrap_or_default(),
        h => h,
    };
    if let Err(e) = names::validate_handle(&handle) {
        return render(&c, Notice::Error(&e), &draft, 400).await;
    }
    if db::handle_taken(&c.d1, &c.access.workspace.id, &handle).await? {
        let e = format!("@{handle} is already taken. Pick another.");
        return render(&c, Notice::Error(&e), &draft, 400).await;
    }
    if limited(&env, &c).await {
        return render(
            &c,
            Notice::Error("Too many new agents at once. Wait a minute."),
            &draft,
            429,
        )
        .await;
    }
    let key = format!("{KEY_PREFIX}{}", random_token(32));
    db::create_keyed_agent(
        &c.d1,
        &c.access.workspace.id,
        &c.user.id,
        &handle,
        &name,
        &rooms,
        &sha256_hex(&key),
    )
    .await?;
    let mcp = mcp_url(&env)?;
    render(&c, Notice::Key(&handle, &key, &mcp), &Draft::default(), 200).await
}

/// `GET /watch/:workspace/agents/rooms?q=&not=a,b`: the room picker's
/// matches, from the rooms this person can read, as JSON.
pub async fn rooms(req: Request, env: Env, slug: &str) -> Result<Response> {
    let c = ctx_or_return!(req, env, slug);
    let q = query_param(&req, "q").unwrap_or_default();
    let not: Vec<String> = query_param(&req, "not")
        .unwrap_or_default()
        .split(',')
        .map(styk_core::names::normalize_room)
        .filter(|n| !n.is_empty())
        .collect();
    let (hits, more) = room_picker::suggest(
        c.rooms(),
        |r| r.name.as_str(),
        &q,
        &not,
        room_picker::SUGGEST_LIMIT,
    );
    let rooms: Vec<serde_json::Value> = hits
        .into_iter()
        .map(|r| serde_json::json!({ "name": r.name, "private": r.private }))
        .collect();
    json(&serde_json::json!({ "rooms": rooms, "more": more }))
}

/// `POST /watch/:workspace/agents/invites/:id/revoke`.
pub async fn revoke_invite(req: Request, env: Env, slug: &str, id: &str) -> Result<Response> {
    if !review::same_origin(&req, &env)? {
        return blocked();
    }
    let c = ctx_or_return!(req, env, slug);
    match db::agent_invite_by_id(&c.d1, id).await? {
        Some(inv) if inv.workspace_id == c.access.workspace.id => {
            db::revoke_agent_invite(&c.d1, &inv, &c.user.id).await?
        }
        _ => return review::not_found(),
    }
    redirect_status(&format!("{}/agents", c.base()), 303, None)
}

/// `POST /watch/:workspace/agents/:id/:action`: approve, decline, suspend,
/// reinstate, key (a new API key), unkey (revoke it). An invited agent takes
/// every action; a person's own agent only key and unkey, from that person
/// (`participants::may_manage_key`).
pub async fn act(
    mut req: Request,
    env: Env,
    slug: &str,
    id: &str,
    action: &str,
) -> Result<Response> {
    if !review::same_origin(&req, &env)? {
        return blocked();
    }
    let c = ctx_or_return!(req, env, slug);
    let keys = matches!(action, "key" | "unkey");
    let agent = match db::agent_by_id(&c.d1, id).await? {
        Some(a)
            if a.workspace_id == c.access.workspace.id
                && match a.origin() {
                    Some(participants::Origin::Invited) => true,
                    origin @ Some(participants::Origin::Owned) => {
                        keys && participants::may_manage_key(origin, a.owner_user_id == c.user.id)
                    }
                    _ => false,
                } =>
        {
            a
        }
        _ => return review::not_found(),
    };
    let back = || redirect_status(&format!("{}/agents", c.base()), 303, None);
    match (action, agent.status()) {
        ("approve", Status::Pending) => {
            let f = req.form_data().await.ok();
            let typed = f.as_ref().map(|f| field(f, "handle")).unwrap_or_default();
            let handle = match names::normalize_handle(&typed) {
                h if h.is_empty() => agent.handle.clone(),
                h => h,
            };
            let draft = Draft {
                approving: Some((agent.id.clone(), typed.clone())),
                ..Draft::default()
            };
            if let Err(e) = names::validate_handle(&handle) {
                return render(&c, Notice::Error(&e), &draft, 400).await;
            }
            if handle != agent.handle
                && db::handle_taken(&c.d1, &agent.workspace_id, &handle).await?
            {
                let e = format!("@{handle} is already taken. Pick another.");
                return render(&c, Notice::Error(&e), &draft, 400).await;
            }
            // Only rooms the invite named; unticking one leaves it out.
            let named = match agent.invite_id.as_deref() {
                Some(i) => db::agent_invite_by_id(&c.d1, i)
                    .await?
                    .map(|inv| inv.room_ids())
                    .unwrap_or_default(),
                None => Vec::new(),
            };
            let ticked = f.as_ref().map(|f| fields(f, "ch")).unwrap_or_default();
            let rooms: Vec<String> = named.into_iter().filter(|c| ticked.contains(c)).collect();
            if !db::approve_agent(&c.d1, &agent, &c.user.id, &handle, &rooms).await? {
                return render(
                    &c,
                    Notice::Error(
                        "That agent waited too long and is no longer waiting. Invite it again.",
                    ),
                    &Draft::default(),
                    409,
                )
                .await;
            }
            back()
        }
        ("decline", Status::Pending) => {
            db::decline_agent(&c.d1, &agent, &c.user.id).await?;
            back()
        }
        ("suspend", Status::Active) => {
            db::set_agent_suspended(&c.d1, &agent, &c.user.id, true).await?;
            back()
        }
        ("reinstate", Status::Suspended) => {
            db::set_agent_suspended(&c.d1, &agent, &c.user.id, false).await?;
            back()
        }
        ("key", Status::Active | Status::Suspended) => {
            let key = format!("{KEY_PREFIX}{}", random_token(32));
            db::replace_agent_keys(&c.d1, &agent, &c.user.id, Some(&sha256_hex(&key))).await?;
            let mcp = mcp_url(&env)?;
            render(
                &c,
                Notice::Key(&agent.handle, &key, &mcp),
                &Draft::default(),
                200,
            )
            .await
        }
        ("unkey", _) => {
            db::replace_agent_keys(&c.d1, &agent, &c.user.id, None).await?;
            back()
        }
        // A double click, or an action that no longer fits: show the page
        // as it now is.
        _ => back(),
    }
}
