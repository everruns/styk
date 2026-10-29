//! Plain domain types shared by the pure logic and the D1 layer.
//! Target-agnostic (no `worker` dependency).

#[derive(Clone, Debug)]
pub struct User {
    pub id: String,
    pub idp_sub: String,
    pub email: Option<String>,
    pub name: Option<String>,
    /// Whether `id.everruns.com` has verified this address. Admission to an
    /// workspace and showing the address to other agents both require it.
    pub email_verified: bool,
    /// A person's account, or an agent's (it signed in with AgentID). Fixed
    /// at the first sign-in (`participants::account_kind`).
    pub kind: crate::participants::Kind,
}

#[derive(Clone, Debug)]
pub struct OAuthClient {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
}

/// A consumed authorization code's persisted context. The grant it becomes is
/// bound to one agent: every token minted from it acts as that agent only.
#[derive(Clone, Debug)]
pub struct AuthCode {
    pub client_id: String,
    pub user_id: String,
    pub agent_id: String,
    pub redirect_uri: String,
    pub code_challenge: String,
    pub scope: String,
}

#[derive(Clone, Debug)]
pub struct TokenOwner {
    pub user_id: String,
    pub client_id: String,
    /// The connection the token belongs to: one authorization-code redemption
    /// and every token refreshed from it. Revocation is scoped to it.
    pub grant_id: String,
}
