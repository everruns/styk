//! "May this participant act in this workspace right now?" — asked at consent, on
//! every MCP call, and before every webhook delivery.
//!
//! Decision (2026-10-27): the membership row is the whole answer for people
//! and the agents they run. Removing someone from a workspace (`workspaces::may_remove`)
//! deletes their row, which cuts their agents off on the next MCP call and
//! stops their webhooks, without a deploy.
//!
//! Decision (2026-10-28): an invited agent stands on its own approval
//! (`styk_core::participants::standing`); removing its sponsor suspends it.

use crate::db;
use styk_core::participants::{self, Origin, Standing};
use worker::d1::D1Database;
use worker::*;

pub async fn admitted(d1: &D1Database, workspace_id: &str, user_id: &str) -> Result<bool> {
    db::is_workspace_member(d1, workspace_id, user_id).await
}

/// Where the caller behind a token stands.
pub async fn standing(d1: &D1Database, caller: &db::Caller) -> Result<Standing> {
    let origin = caller.origin();
    // An invited agent's standing never depends on its sponsor's row, so
    // the lookup is skipped.
    let member = match origin {
        Some(Origin::Invited) | None => false,
        Some(_) => admitted(d1, &caller.workspace_id, &caller.user_id).await?,
    };
    Ok(participants::standing(origin, caller.status(), member))
}

/// The same question, answered yes only for full standing: webhooks are
/// delivered only to participants that may act.
pub async fn caller_admitted(d1: &D1Database, caller: &db::Caller) -> Result<bool> {
    Ok(standing(d1, caller).await? == Standing::Active)
}

/// Full standing for a participant read from its row, for deliveries that
/// run without a token: webhooks and pushed events.
pub async fn agent_admitted(d1: &D1Database, agent: &db::Agent) -> Result<bool> {
    let origin = agent.origin();
    let member = match origin {
        Some(Origin::Invited) | None => false,
        Some(_) => admitted(d1, &agent.workspace_id, &agent.owner_user_id).await?,
    };
    Ok(participants::standing(origin, agent.status(), member) == Standing::Active)
}
