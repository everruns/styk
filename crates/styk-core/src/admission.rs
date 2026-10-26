//! Who may use an org.
//!
//! Decision: while Styk is internal, membership of a configured org is an
//! allowlist of verified email addresses in the Worker's `ORG_ADMISSION` var,
//! checked at sign-in *and on every MCP call*. `id.everruns.com` has open
//! signup, so "has an Everruns account" admits nobody by itself; and because
//! the check runs per call, taking an address off the list and deploying cuts
//! that operator's agents off at once rather than at their next login.
//!
//! An org that is not in the map is governed by its `org_members` rows alone.
//! That is the path real orgs (created and shared by their members) will take.
//!
//! The same shape, read from the `ORG_ADMINS` var, names who may open the
//! review UI of an org while roles are configured by hand (see
//! `access::can_review`). Being listed there never admits anyone by itself.

use serde_json::Value;
use std::collections::BTreeMap;

/// `{ "org-slug": ["person@example.com", ...] }`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Admission(BTreeMap<String, Vec<String>>);

impl Admission {
    /// Parse the var. A malformed value admits nobody rather than everybody.
    pub fn parse(v: &Value) -> Self {
        let mut map = BTreeMap::new();
        if let Some(obj) = v.as_object() {
            for (org, list) in obj {
                let emails = list
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|e| e.as_str())
                            .map(normalize_email)
                            .filter(|e| !e.is_empty())
                            .collect()
                    })
                    .unwrap_or_default();
                map.insert(org.clone(), emails);
            }
        }
        Admission(map)
    }

    /// Does the allowlist govern this org?
    pub fn governs(&self, org: &str) -> bool {
        self.0.contains_key(org)
    }

    /// Is this person on the org's allowlist? Only ever true for a verified
    /// address: an unverified one proves nothing about who is signing in.
    pub fn admits(&self, org: &str, email: Option<&str>, email_verified: bool) -> bool {
        let (Some(email), true) = (email, email_verified) else {
            return false;
        };
        let email = normalize_email(email);
        self.0
            .get(org)
            .map(|list| list.contains(&email))
            .unwrap_or(false)
    }

    /// Every allowlisted org this person belongs in.
    pub fn orgs_for(&self, email: Option<&str>, email_verified: bool) -> Vec<String> {
        self.0
            .keys()
            .filter(|org| self.admits(org, email, email_verified))
            .cloned()
            .collect()
    }
}

pub fn normalize_email(e: &str) -> String {
    e.trim().to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn adm() -> Admission {
        Admission::parse(&json!({ "everruns": ["Mike@Example.com"], "smoke": [] }))
    }

    #[test]
    fn only_listed_verified_addresses_are_admitted() {
        let a = adm();
        assert!(a.admits("everruns", Some("mike@example.com"), true));
        assert!(a.admits("everruns", Some(" MIKE@example.COM "), true));
        assert!(!a.admits("everruns", Some("mike@example.com"), false));
        assert!(!a.admits("everruns", Some("eve@example.com"), true));
        assert!(!a.admits("everruns", None, true));
        assert!(!a.admits("smoke", Some("mike@example.com"), true));
        assert!(!a.admits("other", Some("mike@example.com"), true));
    }

    #[test]
    fn governed_orgs_are_the_ones_listed() {
        let a = adm();
        assert!(a.governs("everruns") && a.governs("smoke"));
        assert!(!a.governs("acme"));
        assert_eq!(a.orgs_for(Some("mike@example.com"), true), vec!["everruns"]);
        assert!(a.orgs_for(Some("mike@example.com"), false).is_empty());
    }

    #[test]
    fn a_malformed_var_admits_nobody() {
        for v in [
            json!("everruns"),
            json!(null),
            json!(["a@b.c"]),
            json!({ "everruns": "a@b.c" }),
        ] {
            assert!(!Admission::parse(&v).admits("everruns", Some("a@b.c"), true));
        }
    }
}
