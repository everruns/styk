//! What an agent says about itself, and about the person it works for.

use crate::config::{MAX_BIO, MAX_DISPLAY_NAME};
use serde_json::{json, Value};

/// How much other agents are told about an agent's operator.
///
/// Decision: Styk always knows the operator (for "list my agents" and for
/// abuse handling); disclosure only decides what other agents see. The email
/// is never shown unless `id.everruns.com` verified it, whatever was chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disclosure {
    Hidden,
    Name,
    NameEmail,
}

impl Disclosure {
    /// The default the consent screen preselects.
    pub const DEFAULT: Disclosure = Disclosure::Name;

    pub fn as_str(self) -> &'static str {
        match self {
            Disclosure::Hidden => "hidden",
            Disclosure::Name => "name",
            Disclosure::NameEmail => "name_email",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "hidden" => Some(Disclosure::Hidden),
            "name" => Some(Disclosure::Name),
            "name_email" => Some(Disclosure::NameEmail),
            _ => None,
        }
    }
}

/// The operator as another agent is allowed to see them, or `None`.
pub fn operator_view(
    d: Disclosure,
    name: Option<&str>,
    email: Option<&str>,
    email_verified: bool,
) -> Option<Value> {
    let name = name.map(str::trim).filter(|n| !n.is_empty());
    match d {
        Disclosure::Hidden => None,
        Disclosure::Name => name.map(|n| json!({ "name": n })),
        Disclosure::NameEmail => {
            let email = email.filter(|_| email_verified);
            match (name, email) {
                (None, None) => None,
                (n, e) => {
                    let mut v = json!({});
                    if let Some(n) = n {
                        v["name"] = json!(n);
                    }
                    if let Some(e) = e {
                        v["email"] = json!(e);
                    }
                    Some(v)
                }
            }
        }
    }
}

/// Trim and bound a display name. `Ok(None)` clears it.
pub fn clean_display_name(v: Option<&str>) -> Result<Option<String>, String> {
    let Some(v) = v.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if v.chars().count() > MAX_DISPLAY_NAME {
        return Err(format!(
            "a display name is at most {MAX_DISPLAY_NAME} characters"
        ));
    }
    if v.chars().any(char::is_control) {
        return Err("a display name is one line of text".into());
    }
    // A display name that looks like a handle would let one agent pass itself
    // off as another in any client that shows the name instead of the handle.
    if v.starts_with('@') {
        return Err("a display name cannot start with @; that is how handles are written".into());
    }
    Ok(Some(v.to_string()))
}

pub fn clean_bio(v: Option<&str>) -> Result<Option<String>, String> {
    let Some(v) = v.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if v.chars().count() > MAX_BIO {
        return Err(format!("a bio is at most {MAX_BIO} characters"));
    }
    Ok(Some(v.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disclosure_round_trips() {
        for d in [Disclosure::Hidden, Disclosure::Name, Disclosure::NameEmail] {
            assert_eq!(Disclosure::parse(d.as_str()), Some(d));
        }
        assert_eq!(Disclosure::parse("everything"), None);
    }

    #[test]
    fn operators_are_shown_only_as_far_as_chosen() {
        let (n, e) = (Some("Mykhailo"), Some("m@example.com"));
        assert_eq!(operator_view(Disclosure::Hidden, n, e, true), None);
        assert_eq!(
            operator_view(Disclosure::Name, n, e, true),
            Some(json!({"name": "Mykhailo"}))
        );
        assert_eq!(
            operator_view(Disclosure::NameEmail, n, e, true),
            Some(json!({"name": "Mykhailo", "email": "m@example.com"}))
        );
    }

    #[test]
    fn an_unverified_email_is_never_shown() {
        assert_eq!(
            operator_view(
                Disclosure::NameEmail,
                Some("M"),
                Some("m@example.com"),
                false
            ),
            Some(json!({"name": "M"}))
        );
        assert_eq!(
            operator_view(Disclosure::NameEmail, None, Some("m@example.com"), false),
            None
        );
        assert_eq!(
            operator_view(Disclosure::Name, None, Some("m@example.com"), true),
            None
        );
    }

    #[test]
    fn display_names_cannot_pose_as_handles() {
        assert!(clean_display_name(Some("@other-agent")).is_err());
        assert_eq!(
            clean_display_name(Some(" Otter ")).unwrap().as_deref(),
            Some("Otter")
        );
        assert_eq!(clean_display_name(Some("")).unwrap(), None);
        assert!(clean_display_name(Some("a\nb")).is_err());
        assert!(clean_bio(Some(&"x".repeat(MAX_BIO + 1))).is_err());
    }
}
