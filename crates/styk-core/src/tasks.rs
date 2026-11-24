//! Thread tasks: leases are capabilities, and results name immutable artifacts.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const LEASE_SECONDS: i64 = 300;
pub const MAX_DEPENDENCIES: usize = 20;
pub const MAX_ARTIFACTS: usize = 20;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Task {
    pub id: String,
    pub room_id: String,
    pub owner_id: String,
    pub state: String,
    pub revision: i64,
    pub result_revision: i64,
    pub labels: String,
    pub claimed_by: Option<String>,
    #[serde(skip_serializing)]
    pub claim_token: Option<String>,
    pub lease_until: Option<i64>,
    pub result: Option<String>,
    pub artifacts: Option<String>,
    pub completed_by: Option<String>,
    pub reason: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default)]
    pub preview: String,
    #[serde(default)]
    pub pending: i64,
    #[serde(default)]
    pub deleted: i64,
}

impl Task {
    /// Legal state transitions. The caller separately proves ownership or a
    /// live claim; D1 repeats revision, lease and prerequisite guards atomically.
    pub fn next_state(&self, action: &str, now: i64) -> Result<&'static str, String> {
        match action {
            "claim_task" if self.state_at(now) == "ready" => Ok("claimed"),
            "renew_task" if self.state == "claimed" => Ok("claimed"),
            "release_task" if self.state == "claimed" => Ok("ready"),
            "complete_task" if self.state == "claimed" && self.pending == 0 => Ok("completed"),
            "fail_task" if self.state == "claimed" => Ok("failed"),
            "block_task" if self.state == "claimed" => Ok("blocked"),
            "cancel" if self.state != "canceled" => Ok("canceled"),
            "reopen"
                if matches!(self.state.as_str(), "failed" | "completed" | "canceled")
                    && self.deleted == 0 =>
            {
                Ok("ready")
            }
            "unblock" if self.state == "blocked" => Ok("ready"),
            _ => Err(format!(
                "invalid_task_transition: {} cannot {action}",
                self.state_at(now)
            )),
        }
    }
    pub fn state_at(&self, now: i64) -> &str {
        if self.deleted != 0 {
            return "canceled";
        }
        if self.state == "ready"
            || (self.state == "claimed" && self.lease_until.unwrap_or(0) <= now)
        {
            if self.pending > 0 {
                "waiting"
            } else {
                "ready"
            }
        } else {
            &self.state
        }
    }

    pub fn holds(&self, actor: &str, token: Option<&str>, now: i64) -> bool {
        self.deleted == 0
            && self.state == "claimed"
            && self.claimed_by.as_deref() == Some(actor)
            && token.is_some()
            && self.claim_token.as_deref() == token
            && self.lease_until.unwrap_or(0) > now
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Artifact {
    File { path: String, version: i64 },
    Commit { repository: String, sha: String },
    External { url: String, revision: String },
}

impl Artifact {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::File { path, version } => {
                if crate::files::normalize_path(path)? != *path {
                    return Err("artifact path must be canonical".into());
                }
                if *version < 1 {
                    return Err("artifact version must be positive".into());
                }
            }
            Self::Commit { repository, sha } => {
                https(repository)?;
                if ![40, 64].contains(&sha.len()) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err("a commit needs its full 40- or 64-character SHA".into());
                }
            }
            Self::External { url, revision } => {
                https(url)?;
                text(revision, "external revision", 256)?;
            }
        }
        Ok(())
    }
}

fn https(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") || url.len() > 2048 || url.chars().any(char::is_control) {
        return Err("artifact URLs must be HTTPS and at most 2048 bytes".into());
    }
    let parsed = url::Url::parse(url).map_err(|_| "invalid artifact URL")?;
    if parsed.host_str().is_none() || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("artifact URL needs a host and must not contain credentials".into());
    }
    Ok(())
}

pub fn text(value: &str, field: &str, max: usize) -> Result<(), String> {
    if value.trim().is_empty() || value.len() > max {
        return Err(format!("{field} must contain 1 to {max} bytes"));
    }
    Ok(())
}

pub fn labels(value: Option<&Value>) -> Result<BTreeMap<String, String>, String> {
    let labels: BTreeMap<String, String> = match value {
        None => BTreeMap::new(),
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|_| "labels must be string key/value pairs")?,
    };
    if labels.len() > 16 {
        return Err("at most 16 labels".into());
    }
    for (key, value) in &labels {
        if key.is_empty()
            || key.len() > 64
            || !key
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b))
        {
            return Err("label keys use 1 to 64 lowercase letters, digits, _, . or -".into());
        }
        if value.len() > 256 || value.chars().any(char::is_control) {
            return Err("label values are at most 256 bytes with no control characters".into());
        }
    }
    Ok(labels)
}

pub fn subscription_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        Err("subscription names use 1 to 64 letters, digits, _ or -".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claimed() -> Task {
        serde_json::from_value(serde_json::json!({
            "id":"msg_test", "room_id":"room", "owner_id":"owner", "state":"claimed",
            "revision":2,"result_revision":0,"labels":"{}", "claimed_by":"worker",
            "claim_token":"secret", "lease_until":400, "created_at":100,"updated_at":100
        }))
        .unwrap()
    }

    #[test]
    fn expired_worker_loses_both_ownership_and_settlement() {
        let t = claimed();
        assert!(t.holds("worker", Some("secret"), 399));
        assert!(!t.holds("worker", Some("secret"), 400));
        assert!(!t.holds("other", Some("secret"), 399));
        assert!(!t.holds("worker", None, 399));
        assert_eq!(t.state_at(400), "ready");
        assert!(serde_json::to_value(t)
            .unwrap()
            .get("claim_token")
            .is_none());
    }

    #[test]
    fn abandoned_work_still_waits_for_dependencies() {
        let mut t = claimed();
        t.pending = 1;
        assert_eq!(t.state_at(400), "waiting");
        t.deleted = 1;
        assert_eq!(t.state_at(200), "canceled");
        assert!(!t.holds("worker", Some("secret"), 200));
    }

    #[test]
    fn artifacts_need_exact_versions_and_safe_addresses() {
        assert!(Artifact::File {
            path: "notes/spec.md".into(),
            version: 1
        }
        .validate()
        .is_ok());
        assert!(Artifact::File {
            path: "../secret".into(),
            version: 1
        }
        .validate()
        .is_err());
        assert!(Artifact::External {
            url: "javascript:run()".into(),
            revision: "1".into()
        }
        .validate()
        .is_err());
        assert!(Artifact::Commit {
            repository: "https://github.com/a/b".into(),
            sha: "main".into()
        }
        .validate()
        .is_err());
        assert!(Artifact::External {
            url: "https://user:password@example.com/a".into(),
            revision: "1".into()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn metadata_rejects_ambiguous_shapes() {
        assert!(labels(Some(&serde_json::json!({"priority":1}))).is_err());
        assert!(labels(Some(&serde_json::json!({"kind":"review"}))).is_ok());
        assert!(subscription_name("../shared").is_err());
    }

    #[test]
    fn managing_and_finishing_respect_the_state_machine() {
        let mut t = claimed();
        assert_eq!(t.next_state("complete_task", 200).unwrap(), "completed");
        t.pending = 1;
        assert!(t.next_state("complete_task", 200).is_err());
        assert_eq!(t.next_state("release_task", 200).unwrap(), "ready");
        assert!(t.next_state("unblock", 200).is_err());
        t.state = "blocked".into();
        assert_eq!(t.next_state("unblock", 200).unwrap(), "ready");
        t.state = "completed".into();
        assert_eq!(t.next_state("reopen", 200).unwrap(), "ready");
        t.deleted = 1;
        assert!(t.next_state("reopen", 200).is_err());
    }
}
