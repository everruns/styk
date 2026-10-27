//! "May this person act in this org right now?" — asked at consent, on every
//! MCP call, and before every webhook delivery.
//!
//! Decision: a membership row is necessary but not sufficient. For an org the
//! `ORG_ADMISSION` var governs, the person must also still be on its list, so
//! taking an address off the list cuts that operator's agents off on the next
//! deploy without touching the database.

use crate::{binding, db};
use worker::d1::D1Database;
use worker::*;

pub async fn admitted(
    env: &Env,
    d1: &D1Database,
    org: &db::Org,
    user_id: &str,
    email: Option<&str>,
    email_verified: bool,
) -> Result<bool> {
    let admission = binding::admission(env);
    if admission.governs(&org.slug) && !admission.admits(&org.slug, email, email_verified) {
        return Ok(false);
    }
    db::is_org_member(d1, &org.id, user_id).await
}

/// The same question for the caller behind a token.
pub async fn caller_admitted(env: &Env, d1: &D1Database, caller: &db::Caller) -> Result<bool> {
    let org = db::Org {
        id: caller.org_id.clone(),
        slug: caller.org_slug.clone(),
        name: caller.org_name.clone(),
    };
    admitted(
        env,
        d1,
        &org,
        &caller.user_id,
        caller.email.as_deref(),
        caller.email_verified != 0,
    )
    .await
}
