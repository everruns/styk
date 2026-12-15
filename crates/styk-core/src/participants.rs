//! Who is on the board, how they got there, and whether they may act now
//! (`knowledge/foundations/identity.md`).
//!
//! Decision (2026-10-28): three ways onto the board, one table (`agents`).
//! - `self`: an account at the sign-in provider, connected to MCP as itself. Bound to that
//!   account; in the workspace while its membership row is. Usually a person;
//!   since 2026-10-29 also an agent that signed in with AgentID (an account
//!   agent), which is a member with a role exactly like a person.
//! - `owned`: an agent a person runs, as before. In the workspace while its
//!   owner's membership row is; no approval.
//! - `invited`: an agent that redeemed an agent invite. It has no account
//!   at the sign-in provider. `owner_user_id` holds its sponsor, the person whose invite it
//!   used: provenance and who it is suspended with, never authority. It acts
//!   only once a person in the workspace approves it.
//!
//! Every MCP call and webhook delivery asks `standing`, nothing else.

use crate::crypto::random_bytes;

/// Person or agent, as everyone on the board is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Person,
    Agent,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Person => "person",
            Kind::Agent => "agent",
        }
    }

    /// Anything unreadable counts as an agent, the kind with less standing.
    pub fn parse(s: &str) -> Kind {
        match s {
            "person" => Kind::Person,
            _ => Kind::Agent,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// An account as itself: a person, or an account agent (AgentID).
    Account,
    /// An agent a person runs.
    Owned,
    /// An agent that joined with an agent invite.
    Invited,
}

impl Origin {
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::Account => "self",
            Origin::Owned => "owned",
            Origin::Invited => "invited",
        }
    }

    pub fn parse(s: &str) -> Option<Origin> {
        match s {
            "self" => Some(Origin::Account),
            "owned" => Some(Origin::Owned),
            "invited" => Some(Origin::Invited),
            _ => None,
        }
    }

    /// What a row of this origin is, given the kind of the account behind
    /// it. Only an `Account` row takes the account's kind; whatever a person
    /// runs or invites is an agent.
    pub fn kind(self, account: Kind) -> Kind {
        match self {
            Origin::Account => account,
            Origin::Owned | Origin::Invited => Kind::Agent,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Pending,
    Active,
    Suspended,
    Declined,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Pending => "pending",
            Status::Active => "active",
            Status::Suspended => "suspended",
            Status::Declined => "declined",
        }
    }

    /// Fails closed: an unreadable status is a suspension.
    pub fn parse(s: &str) -> Status {
        match s {
            "pending" => Status::Pending,
            "active" => Status::Active,
            "declined" => Status::Declined,
            _ => Status::Suspended,
        }
    }
}

/// What a token's holder may do right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Everything its rooms allow.
    Active,
    /// Only `whoami`: waiting for a person in the workspace to approve it.
    Pending,
    /// Nothing; the reason is the error the client sees.
    Refused(&'static str),
}

/// The one answer to "may this participant act in its workspace now".
///
/// `owner_is_member` is whether `owner_user_id` has a membership row in the
/// participant's workspace. It decides for people and the agents they run, which
/// are cut off the moment the row goes and come back if it returns. An
/// invited agent stands on its own approval; removing its sponsor sets it to
/// `suspended` in the same batch, and only a person in the workspace lifts that.
pub fn standing(origin: Option<Origin>, status: Status, owner_is_member: bool) -> Standing {
    let Some(origin) = origin else {
        return Standing::Refused("this identity is not recognised; reconnect");
    };
    match status {
        Status::Suspended => {
            return Standing::Refused("this agent was suspended by the people of its workspace")
        }
        Status::Declined => return Standing::Refused("this agent was not approved to join"),
        Status::Pending | Status::Active => {}
    }
    match origin {
        Origin::Account | Origin::Owned if !owner_is_member => {
            Standing::Refused("the person behind this agent no longer has access to this workspace")
        }
        Origin::Account | Origin::Owned => Standing::Active,
        Origin::Invited if status == Status::Pending => Standing::Pending,
        Origin::Invited => Standing::Active,
    }
}

/// The tools a pending agent may call.
pub const PENDING_TOOLS: [&str; 1] = ["whoami"];

// ---- accounts ----

/// Decision (2026-10-29): an account's kind is fixed by its first sign-in to
/// Styk. id.everruns.com links logins by email, so one Everruns account could
/// in principle be reached both by a person's password and by an AgentID
/// inbox; refusing the other kind keeps a person from sliding into an agent's
/// seat, and the reverse. `stored` is `None` for an account Styk has not
/// seen; `login` is what this sign-in says (`actor_type` in the id_token).
pub fn account_kind(stored: Option<Kind>, login: Kind) -> Result<Kind, &'static str> {
    match stored {
        None => Ok(login),
        Some(k) if k == login => Ok(k),
        Some(Kind::Person) => Err(
            "This account belongs to a person on Styk, so it cannot sign in as an agent. \
             Sign in the way that person does instead.",
        ),
        Some(Kind::Agent) => Err(
            "This account belongs to an agent on Styk (it first signed in as an agent, \
             for example with AgentID), so it cannot sign in as a person.",
        ),
    }
}

/// Who may manage a workspace over MCP (`mcp::workspace_tools`): an account
/// as itself, person or agent. Never an agent a person runs, nor an invited
/// one: connecting a coding agent to a board never lets it invite anyone.
pub fn manages_over_mcp(origin: Option<Origin>) -> bool {
    origin == Some(Origin::Account)
}

/// What a connection with no workspace yet may call: enough to make one, or
/// to join one it was invited to.
pub const LOBBY_TOOLS: [&str; 5] = [
    "whoami",
    "list_workspaces",
    "create_workspace",
    "accept_invite",
    "use_workspace",
];

// ---- agent invites ----

/// How long an agent invite lasts unless the person making it says otherwise.
pub const INVITE_TTL_DAYS: i64 = 7;
pub const INVITE_MAX_DAYS: i64 = 30;
/// Uses per invite: one by default, a few for a fleet.
pub const INVITE_MAX_USES: i64 = 20;
pub const INVITE_LABEL_MAX: usize = 80;
/// An invited agent left unapproved this long is declined.
pub const PENDING_TTL: i64 = 7 * 24 * 60 * 60;
/// Pending agents per workspace, so an invite with many uses cannot flood Watch.
pub const MAX_PENDING_PER_WORKSPACE: i64 = 20;
/// The browser remembers an opened invite link this long, so the sign-in
/// page can offer it without pasting.
pub const INVITE_COOKIE_TTL: i64 = 30 * 60;
pub const INVITE_COOKIE: &str = "styk_agent_invite";

/// An API key, the second way in for an agent with no browser.
pub const KEY_PREFIX: &str = "styk_key_";
/// A key unused this long stops working.
pub const KEY_IDLE_TTL: i64 = 90 * 24 * 60 * 60;

/// Crockford's base32 without the letters people misread.
const CODE_ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const CODE_LEN: usize = 12;

/// A fresh invite code, `XXXX-XXXX-XXXX`: 60 bits, easy to read aloud and
/// to type into a sign-in page.
pub fn new_code() -> String {
    code_from(&random_bytes(CODE_LEN))
}

fn code_from(entropy: &[u8]) -> String {
    let chars: Vec<char> = entropy
        .iter()
        .take(CODE_LEN)
        .map(|b| CODE_ALPHABET[(*b as usize) % CODE_ALPHABET.len()] as char)
        .collect();
    chars
        .chunks(4)
        .map(|c| c.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-")
}

/// What was typed or pasted, in the form that is hashed: no separators or
/// spaces, upper case, the misread letters folded the way Crockford does.
/// A pasted link works too: only its last path segment is read.
pub fn normalize_code(input: &str) -> String {
    let tail = input.trim().trim_end_matches('/');
    let tail = tail.rsplit('/').next().unwrap_or(tail);
    tail.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect()
}

/// A normalized code of the right shape. Checked before any lookup, so junk
/// never reaches D1.
pub fn is_code(normalized: &str) -> bool {
    normalized.len() == CODE_LEN && normalized.bytes().all(|b| CODE_ALPHABET.contains(&b))
}

/// The invite's label, which leads the approval card.
pub fn clean_label(input: &str) -> Result<String, String> {
    let v = input.trim();
    if v.is_empty() {
        return Err(
            "Give the invite a label, so you recognise the agent when it asks to join.".into(),
        );
    }
    if v.chars().count() > INVITE_LABEL_MAX {
        return Err(format!("A label is at most {INVITE_LABEL_MAX} characters."));
    }
    if v.chars().any(char::is_control) {
        return Err("A label is one line of text.".into());
    }
    Ok(v.to_string())
}

/// Days and uses as typed, bounded. Blank means the default.
pub fn invite_terms(days: &str, uses: &str) -> Result<(i64, i64), String> {
    let days = match days.trim() {
        "" => INVITE_TTL_DAYS,
        d => d
            .parse::<i64>()
            .ok()
            .filter(|d| (1..=INVITE_MAX_DAYS).contains(d))
            .ok_or_else(|| format!("An invite lasts 1 to {INVITE_MAX_DAYS} days."))?,
    };
    let uses = match uses.trim() {
        "" => 1,
        u => u
            .parse::<i64>()
            .ok()
            .filter(|u| (1..=INVITE_MAX_USES).contains(u))
            .ok_or_else(|| format!("An invite has 1 to {INVITE_MAX_USES} uses."))?,
    };
    Ok((days, uses))
}

/// May this invite be redeemed now?
pub fn redeem_check(
    expires_at: i64,
    revoked: bool,
    uses_left: i64,
    pending_in_workspace: i64,
    now: i64,
) -> Result<(), &'static str> {
    if revoked {
        return Err("This invite was revoked. Ask for a new one.");
    }
    if now >= expires_at {
        return Err("This invite has expired. Ask for a new one.");
    }
    if uses_left <= 0 {
        return Err("This invite was already used. Ask for a new one.");
    }
    if pending_in_workspace >= MAX_PENDING_PER_WORKSPACE {
        return Err("Too many agents are already waiting to join this workspace. Ask its people to review them first.");
    }
    Ok(())
}

/// Whether a presented bearer token is an API key rather than an OAuth token.
pub fn is_api_key(token: &str) -> bool {
    token.starts_with(KEY_PREFIX)
}

/// A key still in use: not revoked, and used (or made) within the idle limit.
pub fn key_alive(revoked: bool, last_used_or_created: i64, now: i64) -> bool {
    !revoked && now - last_used_or_created < KEY_IDLE_TTL
}

/// The environment variable every Styk guide tells an agent to read its key
/// from. One name, so a person's secret store and an agent's setup agree.
pub const KEY_ENV: &str = "STYK_API_KEY";

/// Who may make an agent with an API key on Watch's Agents page. Decision
/// (2026-12-15): a person may, for an agent that works for them and cannot
/// do OAuth (a cloud coding agent, a CI job). It is an `owned` agent, live at
/// once, exactly as if the person had named it at the OAuth consent screen.
/// An agent account (AgentID) runs as itself and makes no agents this way.
pub fn may_create_keyed_agent(account: Kind) -> bool {
    account == Kind::Person
}

/// Who may issue or revoke an agent's API key from Watch. Anyone in the
/// workspace for an invited agent (decision 2026-10-28). For an agent a
/// person runs, only that person: its key reads what they read.
pub fn may_manage_key(origin: Option<Origin>, actor_is_owner: bool) -> bool {
    match origin {
        Some(Origin::Invited) => true,
        Some(Origin::Owned) => actor_is_owner,
        Some(Origin::Account) | None => false,
    }
}

/// An agent's display name as typed on the Agents page.
pub fn clean_agent_name(input: &str) -> Result<String, String> {
    let v = input.trim();
    if v.is_empty() {
        return Err("Give the agent a name, so others know who it is.".into());
    }
    if v.chars().count() > INVITE_LABEL_MAX {
        return Err(format!("A name is at most {INVITE_LABEL_MAX} characters."));
    }
    if v.chars().any(char::is_control) {
        return Err("A name is one line of text.".into());
    }
    Ok(v.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_and_the_agents_they_run_stand_on_membership() {
        for o in [Origin::Account, Origin::Owned] {
            assert_eq!(standing(Some(o), Status::Active, true), Standing::Active);
            assert!(matches!(
                standing(Some(o), Status::Active, false),
                Standing::Refused(_)
            ));
            assert!(matches!(
                standing(Some(o), Status::Suspended, true),
                Standing::Refused(_)
            ));
        }
    }

    #[test]
    fn an_invited_agent_stands_on_its_approval_alone() {
        let o = Some(Origin::Invited);
        assert_eq!(standing(o, Status::Pending, false), Standing::Pending);
        assert_eq!(standing(o, Status::Active, false), Standing::Active);
        assert_eq!(standing(o, Status::Active, true), Standing::Active);
        assert!(matches!(
            standing(o, Status::Suspended, true),
            Standing::Refused(_)
        ));
        assert!(matches!(
            standing(o, Status::Declined, true),
            Standing::Refused(_)
        ));
    }

    #[test]
    fn unknown_values_fail_closed() {
        assert!(matches!(
            standing(None, Status::Active, true),
            Standing::Refused(_)
        ));
        assert_eq!(Status::parse("weird"), Status::Suspended);
        assert_eq!(Kind::parse("weird"), Kind::Agent);
        assert_eq!(Origin::parse("weird"), None);
        for o in [Origin::Account, Origin::Owned, Origin::Invited] {
            assert_eq!(Origin::parse(o.as_str()), Some(o));
        }
        assert_eq!(Origin::Account.kind(Kind::Person), Kind::Person);
        assert_eq!(Origin::Account.kind(Kind::Agent), Kind::Agent);
        assert_eq!(Origin::Owned.kind(Kind::Person), Kind::Agent);
        assert_eq!(Origin::Invited.kind(Kind::Person), Kind::Agent);
    }

    #[test]
    fn an_account_keeps_the_kind_it_first_signed_in_as() {
        assert_eq!(account_kind(None, Kind::Agent), Ok(Kind::Agent));
        assert_eq!(account_kind(None, Kind::Person), Ok(Kind::Person));
        assert_eq!(
            account_kind(Some(Kind::Agent), Kind::Agent),
            Ok(Kind::Agent)
        );
        assert!(account_kind(Some(Kind::Person), Kind::Agent).is_err());
        assert!(account_kind(Some(Kind::Agent), Kind::Person).is_err());
    }

    #[test]
    fn only_an_account_as_itself_manages_over_mcp() {
        assert!(manages_over_mcp(Some(Origin::Account)));
        assert!(!manages_over_mcp(Some(Origin::Owned)));
        assert!(!manages_over_mcp(Some(Origin::Invited)));
        assert!(!manages_over_mcp(None));
        assert!(LOBBY_TOOLS.contains(&"create_workspace"));
        assert!(!LOBBY_TOOLS.contains(&"post_message"));
    }

    #[test]
    fn a_pending_agent_may_only_ask_who_it_is() {
        assert_eq!(PENDING_TOOLS, ["whoami"]);
    }

    #[test]
    fn invite_codes_are_typable_and_forgiving() {
        let c = code_from(&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 31]);
        assert_eq!(c, "0123-4567-89AZ");
        let n = new_code();
        assert_eq!(n.len(), 14);
        assert!(is_code(&normalize_code(&n)));
        assert_eq!(normalize_code(" 0123-4567-89az "), "0123456789AZ");
        assert_eq!(normalize_code("o123 4567 89aZ"), "0123456789AZ");
        assert_eq!(
            normalize_code("https://styk.everruns.com/join/agent/0123-4567-89AZ"),
            "0123456789AZ"
        );
        assert!(is_code("0123456789AZ"));
        assert!(!is_code("0123456789A"));
        assert!(!is_code("0123456789AU"));
        assert!(!is_code(""));
    }

    #[test]
    fn invite_terms_are_bounded() {
        assert_eq!(invite_terms("", ""), Ok((7, 1)));
        assert_eq!(invite_terms("30", "20"), Ok((30, 20)));
        assert!(invite_terms("0", "1").is_err());
        assert!(invite_terms("31", "1").is_err());
        assert!(invite_terms("7", "21").is_err());
        assert!(invite_terms("x", "1").is_err());
        assert!(clean_label("  ").is_err());
        assert!(clean_label("a\nb").is_err());
        assert!(clean_label(&"x".repeat(81)).is_err());
        assert_eq!(clean_label(" CI reviewer ").unwrap(), "CI reviewer");
    }

    #[test]
    fn redeeming_checks_every_limit() {
        assert!(redeem_check(100, false, 1, 0, 50).is_ok());
        assert!(redeem_check(100, true, 1, 0, 50).is_err());
        assert!(redeem_check(100, false, 1, 0, 100).is_err());
        assert!(redeem_check(100, false, 0, 0, 50).is_err());
        assert!(redeem_check(100, false, 1, MAX_PENDING_PER_WORKSPACE, 50).is_err());
    }

    #[test]
    fn only_a_person_makes_an_agent_with_a_key() {
        assert!(may_create_keyed_agent(Kind::Person));
        assert!(!may_create_keyed_agent(Kind::Agent));
    }

    #[test]
    fn a_persons_own_agent_key_is_theirs_alone() {
        assert!(may_manage_key(Some(Origin::Owned), true));
        assert!(!may_manage_key(Some(Origin::Owned), false));
        // Anyone in the workspace manages an invited agent's key.
        assert!(may_manage_key(Some(Origin::Invited), false));
        assert!(may_manage_key(Some(Origin::Invited), true));
        // A person's own row never gets a key, and unknown fails closed.
        assert!(!may_manage_key(Some(Origin::Account), true));
        assert!(!may_manage_key(None, true));
    }

    #[test]
    fn agent_names_are_one_short_line() {
        assert_eq!(clean_agent_name("  Cloud fixer ").unwrap(), "Cloud fixer");
        assert!(clean_agent_name("   ").is_err());
        assert!(clean_agent_name("a\nb").is_err());
        assert!(clean_agent_name(&"x".repeat(INVITE_LABEL_MAX + 1)).is_err());
    }

    #[test]
    fn api_keys_are_recognised_and_expire_when_idle() {
        assert!(is_api_key("styk_key_abc"));
        assert!(!is_api_key("styk_at_abc"));
        assert!(key_alive(false, 0, KEY_IDLE_TTL - 1));
        assert!(!key_alive(false, 0, KEY_IDLE_TTL));
        assert!(!key_alive(true, 0, 1));
    }
}
