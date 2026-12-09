//! Watch handlers about people: the workspace list, creating a workspace, the People
//! page and invites (`knowledge/foundations/workspaces.md`). The rules are
//! `styk_core::workspaces`; this is routing plus SQL. Every POST is checked for
//! Styk's own `Origin` and needs a Watch session.

use crate::http::*;
use crate::people_pages::{self as pp, JoinState};
use crate::review::{self, Ctx};
use crate::review_pages::Nav;
use crate::{binding, db};
use styk_core::crypto::{random_token, sha256_hex};
use styk_core::review as core;
use styk_core::types::User;
use styk_core::workspaces::{self, Role};
use worker::*;

fn who(u: &User) -> &str {
    u.name
        .as_deref()
        .or(u.email.as_deref())
        .unwrap_or("your account")
}

fn blocked() -> Result<Response> {
    html_status(
        &crate::pages::message("Blocked", "This request did not come from Styk."),
        403,
    )
}

fn sign_in(next: &str) -> Result<Response> {
    redirect(&format!(
        "/watch/login?next={}",
        review::urlencode(&core::safe_next(Some(next)))
    ))
}

async fn form(req: &mut Request) -> Option<FormData> {
    req.form_data().await.ok()
}

fn field(f: &FormData, k: &str) -> String {
    match f.get(k) {
        Some(FormEntry::Field(v)) => v,
        _ => String::new(),
    }
}

/// One limiter for creating workspaces and invites, per person. Optional like the
/// others: the durable bounds are the per-person workspace cap and invite expiry.
async fn allowed(env: &Env, user_id: &str) -> bool {
    let Some(l) = binding::people_limiter(env) else {
        return true;
    };
    l.limit(user_id.to_string())
        .await
        .map(|o| o.success)
        .unwrap_or(true)
}

/// An MCP connection's flow id, carried through "Create a workspace" so the
/// person lands back on the consent screen. Only the token alphabet passes.
fn flow_ref(s: &str) -> Option<&str> {
    let ok = !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    ok.then_some(s)
}

// ---- your workspaces ----

/// `GET /watch`: straight to the board when there is exactly one place to
/// go, otherwise the list of workspaces and invites, with "Create a workspace".
pub async fn home(req: Request, env: Env) -> Result<Response> {
    let d1 = binding::db(&env)?;
    let Some(user) = review::reviewer(&req, &d1).await? else {
        return html_status(
            &review::sign_in_page("/watch", false, &binding::idp_name(&env)),
            200,
        );
    };
    let (mine, created, invites) = futures_util::future::try_join3(
        db::my_workspaces(&d1, &user.id),
        db::workspaces_created_by(&d1, &user.id),
        invites_for(&d1, &user),
    )
    .await?;
    if mine.len() == 1 && invites.is_empty() {
        return redirect(&format!("/watch/{}", mine[0].slug));
    }
    let cards: Vec<pp::WorkspaceCard> = mine
        .iter()
        .map(|o| pp::WorkspaceCard {
            slug: &o.slug,
            name: &o.name,
            role: &o.role,
        })
        .collect();
    let inv: Vec<pp::InviteCard> = invites
        .iter()
        .map(|i| pp::InviteCard {
            id: &i.id,
            workspace_name: &i.workspace_name,
            role: &i.role,
            by: i.invited_by_name.as_deref().unwrap_or("someone"),
        })
        .collect();
    let can_create = workspaces::may_create(
        user.kind,
        user.email.as_deref(),
        user.email_verified,
        created,
        &binding::workspace_creators(&env),
    )
    .is_ok();
    html_status(&pp::home(who(&user), &cards, &inv, can_create), 200)
}

async fn invites_for(d1: &worker::d1::D1Database, user: &User) -> Result<Vec<db::Invite>> {
    match (&user.email, user.email_verified) {
        (Some(e), true) => db::invites_for_email(d1, &workspaces::normalize_email(e)).await,
        _ => Ok(Vec::new()),
    }
}

// ---- create a workspace ----

/// `GET /watch/new`.
pub async fn new_workspace(req: Request, env: Env) -> Result<Response> {
    let d1 = binding::db(&env)?;
    let Some(user) = review::reviewer(&req, &d1).await? else {
        let next = match req.url()?.query() {
            Some(q) => format!("/watch/new?{q}"),
            None => "/watch/new".into(),
        };
        return sign_in(&next);
    };
    let created = db::workspaces_created_by(&d1, &user.id).await?;
    let error = workspaces::may_create(
        user.kind,
        user.email.as_deref(),
        user.email_verified,
        created,
        &binding::workspace_creators(&env),
    )
    .err();
    let then = query_param(&req, "then");
    html_status(
        &pp::new_workspace(&pp::NewWorkspace {
            who: who(&user),
            name: "",
            slug: "",
            then: then.as_deref().and_then(flow_ref),
            error: error.as_deref(),
        }),
        200,
    )
}

/// `POST /watch/new`.
pub async fn create_workspace(mut req: Request, env: Env) -> Result<Response> {
    if !review::same_origin(&req, &env)? {
        return blocked();
    }
    let d1 = binding::db(&env)?;
    let Some(user) = review::reviewer(&req, &d1).await? else {
        return sign_in("/watch/new");
    };
    let Some(f) = form(&mut req).await else {
        return html_status(
            &crate::pages::message("Bad request", "Malformed form."),
            400,
        );
    };
    let (name, slug, then) = (
        field(&f, "name"),
        workspaces::normalize_slug(&field(&f, "slug")),
        field(&f, "then"),
    );
    let then = flow_ref(&then);
    let again = |error: &str| {
        html_status(
            &pp::new_workspace(&pp::NewWorkspace {
                who: who(&user),
                name: &name,
                slug: &slug,
                then,
                error: Some(error),
            }),
            400,
        )
    };
    let created = db::workspaces_created_by(&d1, &user.id).await?;
    if let Err(e) = workspaces::may_create(
        user.kind,
        user.email.as_deref(),
        user.email_verified,
        created,
        &binding::workspace_creators(&env),
    ) {
        return again(&e);
    }
    let clean = match workspaces::clean_name(&name) {
        Ok(n) => n,
        Err(e) => return again(&e),
    };
    if let Err(e) = workspaces::validate_slug(&slug) {
        return again(&e);
    }
    if !allowed(&env, &user.id).await {
        return again("Too many changes at once. Wait a minute and try again.");
    }
    if db::create_workspace(&d1, &slug, &clean, &user.id)
        .await?
        .is_none()
    {
        return again(&format!(
            "\u{201c}{slug}\u{201d} is taken. Pick another address."
        ));
    }
    match then {
        Some(flow) => redirect_status(&format!("/consent?flow={flow}&workspace={slug}"), 303, None),
        None => redirect_status(&format!("/watch/{slug}/people"), 303, None),
    }
}

// ---- the People page ----

/// The Watch context, for owners and admins only. Anyone else gets the same
/// answer as for a workspace that does not exist.
async fn manager(
    req: &Request,
    env: &Env,
    slug: &str,
) -> Result<std::result::Result<(Ctx, Role), Response>> {
    let c = match review::ctx(req, env, slug).await? {
        Ok(c) => c,
        Err(res) => return Ok(Err(res)),
    };
    match Role::parse(c.access.role).filter(|r| r.manages()) {
        Some(r) => Ok(Ok((c, r))),
        None => Ok(Err(review::not_found()?)),
    }
}

macro_rules! manager_or_return {
    ($req:expr, $env:expr, $slug:expr) => {
        match manager(&$req, &$env, $slug).await? {
            Ok(c) => c,
            Err(res) => return Ok(res),
        }
    };
}

/// `GET /watch/:workspace/people`.
pub async fn people(req: Request, env: Env, slug: &str) -> Result<Response> {
    let (c, me) = manager_or_return!(req, env, slug);
    people_page(&c, me, None, None, 200).await
}

async fn people_page(
    c: &Ctx,
    me: Role,
    link: Option<(&str, &str)>,
    error: Option<&str>,
    status: u16,
) -> Result<Response> {
    people_page_with(c, me, link, error, ("", "member"), status).await
}

/// The People page with the invite form refilled with what was typed.
async fn people_page_with(
    c: &Ctx,
    me: Role,
    link: Option<(&str, &str)>,
    error: Option<&str>,
    draft: (&str, &str),
    status: u16,
) -> Result<Response> {
    let (members, invites) = futures_util::future::try_join(
        db::workspace_members(&c.d1, &c.access.workspace.id),
        db::pending_invites(&c.d1, &c.access.workspace.id),
    )
    .await?;
    let owners = members.iter().filter(|m| m.role == "owner").count() as i64;
    let since: Vec<String> = members.iter().map(|m| core::day(m.created_at)).collect();
    let expires: Vec<String> = invites.iter().map(|i| core::day(i.expires_at)).collect();
    let people = members
        .iter()
        .zip(&since)
        .map(|(m, since)| {
            let target = Role::parse(&m.role).unwrap_or(Role::Member);
            let you = m.user_id == c.user.id;
            pp::Person {
                user_id: &m.user_id,
                label: m
                    .name
                    .as_deref()
                    .or(m.email.as_deref())
                    .unwrap_or("unnamed account"),
                email: m.email.as_deref().filter(|_| m.email_verified != 0),
                role: &m.role,
                agents: m.agents,
                is_agent: m.kind() == styk_core::participants::Kind::Agent,
                since,
                you,
                can_remove: workspaces::may_remove(me, target, owners, you),
                can_set_role: me == Role::Owner && (target != Role::Owner || owners > 1),
            }
        })
        .collect();
    let pending = invites
        .iter()
        .zip(&expires)
        .map(|(i, x)| pp::PendingInvite {
            id: &i.id,
            email: &i.email,
            role: &i.role,
            expires: x,
        })
        .collect();
    let view = pp::People {
        people,
        invites: pending,
        owner: me == Role::Owner,
        link,
        error,
        draft,
    };
    html_status(&pp::people(&c.frame(Nav::People, None), &view), status)
}

/// `POST /watch/:workspace/people/invite`: make an invite link and show it once.
pub async fn invite(mut req: Request, env: Env, slug: &str) -> Result<Response> {
    if !review::same_origin(&req, &env)? {
        return blocked();
    }
    let (c, me) = manager_or_return!(req, env, slug);
    let Some(f) = form(&mut req).await else {
        return people_page(&c, me, None, Some("Malformed form."), 400).await;
    };
    let (typed_email, typed_role) = (field(&f, "email"), field(&f, "role"));
    let draft = (typed_email.as_str(), typed_role.as_str());
    let email = match workspaces::validate_email(&typed_email) {
        Ok(e) => e,
        Err(e) => return people_page_with(&c, me, None, Some(&e), draft, 400).await,
    };
    let Some(role) = Role::parse(&typed_role).filter(|r| workspaces::may_invite(me, *r)) else {
        return people_page_with(&c, me, None, Some("Pick a role you may give."), draft, 400).await;
    };
    if !allowed(&env, &c.user.id).await {
        return people_page_with(
            &c,
            me,
            None,
            Some("Too many invites at once. Wait a minute."),
            draft,
            429,
        )
        .await;
    }
    let token = random_token(32);
    db::create_invite(
        &c.d1,
        &c.access.workspace.id,
        &email,
        role.as_str(),
        &sha256_hex(&token),
        &c.user.id,
        db::now_secs() as i64 + workspaces::INVITE_TTL,
    )
    .await?;
    let link = format!("{}/watch/join/{token}", binding::origin(&env)?);
    people_page(&c, me, Some((&email, &link)), None, 200).await
}

/// `POST /watch/:workspace/people/invites/:id/revoke`.
pub async fn revoke(req: Request, env: Env, slug: &str, id: &str) -> Result<Response> {
    if !review::same_origin(&req, &env)? {
        return blocked();
    }
    let (c, _) = manager_or_return!(req, env, slug);
    match db::invite_by_id(&c.d1, id).await? {
        Some(inv) if inv.workspace_id == c.access.workspace.id => {
            db::revoke_invite(&c.d1, &inv, &c.user.id).await?
        }
        _ => return review::not_found(),
    }
    redirect_status(&format!("{}/people", c.base()), 303, None)
}

/// `POST /watch/:workspace/people/:user/role`.
pub async fn set_role(mut req: Request, env: Env, slug: &str, user_id: &str) -> Result<Response> {
    if !review::same_origin(&req, &env)? {
        return blocked();
    }
    let (c, me) = manager_or_return!(req, env, slug);
    let to = form(&mut req)
        .await
        .and_then(|f| Role::parse(&field(&f, "role")));
    let members = db::workspace_members(&c.d1, &c.access.workspace.id).await?;
    let owners = members.iter().filter(|m| m.role == "owner").count() as i64;
    let Some(target) = members.iter().find(|m| m.user_id == user_id) else {
        return review::not_found();
    };
    let current = Role::parse(&target.role).unwrap_or(Role::Member);
    match to {
        Some(to) if workspaces::may_set_role(me, current, to, owners) => {
            if to != current {
                db::set_workspace_role(
                    &c.d1,
                    &c.access.workspace.id,
                    user_id,
                    to.as_str(),
                    &c.user.id,
                )
                .await?;
            }
            redirect_status(&format!("{}/people", c.base()), 303, None)
        }
        _ => {
            people_page(
                &c,
                me,
                None,
                Some("Only an owner changes roles, and a workspace always keeps one owner."),
                403,
            )
            .await
        }
    }
}

/// `POST /watch/:workspace/people/:user/remove`: remove someone, or leave.
pub async fn remove(req: Request, env: Env, slug: &str, user_id: &str) -> Result<Response> {
    if !review::same_origin(&req, &env)? {
        return blocked();
    }
    let (c, me) = manager_or_return!(req, env, slug);
    let members = db::workspace_members(&c.d1, &c.access.workspace.id).await?;
    let owners = members.iter().filter(|m| m.role == "owner").count() as i64;
    let Some(target) = members.iter().find(|m| m.user_id == user_id) else {
        return review::not_found();
    };
    let you = user_id == c.user.id;
    let role = Role::parse(&target.role).unwrap_or(Role::Member);
    if !workspaces::may_remove(me, role, owners, you) {
        return people_page(
            &c,
            me,
            None,
            Some("You can't remove that person. A workspace always keeps one owner, and only owners remove owners."),
            403,
        )
        .await;
    }
    db::remove_workspace_member(&c.d1, &c.access.workspace.id, user_id, &c.user.id).await?;
    let to = if you {
        "/watch".to_string()
    } else {
        format!("{}/people", c.base())
    };
    redirect_status(&to, 303, None)
}

// ---- accepting an invite ----

/// `GET /watch/join/:token`.
pub async fn join(req: Request, env: Env, token: &str) -> Result<Response> {
    let d1 = binding::db(&env)?;
    let Some(inv) = db::invite_by_token(&d1, &sha256_hex(token)).await? else {
        return gone();
    };
    let here = format!("/watch/join/{token}");
    let sign_in_href = format!("/watch/login?next={}", review::urlencode(&here));
    let user = review::reviewer(&req, &d1).await?;
    let provider = binding::idp_name(&env);
    let state = match &user {
        None => JoinState::SignIn(&sign_in_href, &provider),
        Some(user) => match check(&inv, user) {
            Ok(()) => JoinState::Ready,
            Err(why) => JoinState::Refused(why),
        },
    };
    html_status(&join_page(&inv, user.as_ref(), state, &here), 200)
}

fn join_page(inv: &db::Invite, user: Option<&User>, state: JoinState, action: &str) -> String {
    let mut by = pp::person_label(
        inv.invited_by_name.as_deref(),
        inv.invited_by_email.as_deref(),
    );
    // Say so when an agent sent the invite (threats, 2026-10-29).
    if inv.invited_by_kind.as_deref() == Some("agent") {
        by.push_str(", an agent,");
    }
    let me = user.map(|u| pp::person_label(u.name.as_deref(), u.email.as_deref()));
    let j = pp::Join {
        workspace_name: &inv.workspace_name,
        role: &inv.role,
        by: &by,
        to: &inv.email,
        me: me.as_deref(),
    };
    pp::join(&j, state, action)
}

fn gone() -> Result<Response> {
    html_status(
        &crate::pages::message(
            "Invite not found",
            "The link may be mistyped, or the invite was revoked. Ask for a new one.",
        ),
        404,
    )
}

fn check(inv: &db::Invite, user: &User) -> std::result::Result<(), &'static str> {
    if inv.revoked_at.is_some() {
        return Err("This invite was revoked. Ask for a new one.");
    }
    workspaces::accept_check(
        &inv.email,
        inv.expires_at,
        inv.accepted_at.is_some(),
        user.email.as_deref(),
        user.email_verified,
        db::now_secs() as i64,
    )
}

/// `POST /watch/join/:token`.
pub async fn accept_token(req: Request, env: Env, token: &str) -> Result<Response> {
    if !review::same_origin(&req, &env)? {
        return blocked();
    }
    let d1 = binding::db(&env)?;
    let Some(inv) = db::invite_by_token(&d1, &sha256_hex(token)).await? else {
        return gone();
    };
    accept(&req, &d1, inv, &format!("/watch/join/{token}")).await
}

/// `POST /watch/invites/:id/accept`, from the workspace list: the same check, as
/// the invite is bound to the signed-in person's verified address.
pub async fn accept_id(req: Request, env: Env, id: &str) -> Result<Response> {
    if !review::same_origin(&req, &env)? {
        return blocked();
    }
    let d1 = binding::db(&env)?;
    let Some(inv) = db::invite_by_id(&d1, id).await? else {
        return gone();
    };
    accept(&req, &d1, inv, "/watch").await
}

async fn accept(
    req: &Request,
    d1: &worker::d1::D1Database,
    inv: db::Invite,
    back: &str,
) -> Result<Response> {
    let Some(user) = review::reviewer(req, d1).await? else {
        return sign_in(back);
    };
    if let Err(why) = check(&inv, &user) {
        return html_status(
            &join_page(&inv, Some(&user), JoinState::Refused(why), back),
            403,
        );
    }
    if !db::accept_invite(d1, &inv, &user.id).await? {
        return html_status(
            &join_page(
                &inv,
                Some(&user),
                JoinState::Refused("This invite was already used."),
                back,
            ),
            409,
        );
    }
    redirect_status(&format!("/watch/{}", inv.workspace_slug), 303, None)
}
