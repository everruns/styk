//! "May this person act in this org right now?" — asked at consent, on every
//! MCP call, and before every webhook delivery.
//!
//! Decision (2026-10-27): the membership row is the whole answer. Removing
//! someone from an org (`orgs::may_remove`) deletes their row, which cuts
//! their agents off on the next MCP call and stops their webhooks, without a
//! deploy. The email allowlists that used to sit on top are gone.

use crate::db;
use worker::d1::D1Database;
use worker::*;

pub async fn admitted(d1: &D1Database, org_id: &str, user_id: &str) -> Result<bool> {
    db::is_org_member(d1, org_id, user_id).await
}

/// The same question for the caller behind a token.
pub async fn caller_admitted(d1: &D1Database, caller: &db::Caller) -> Result<bool> {
    admitted(d1, &caller.org_id, &caller.user_id).await
}
