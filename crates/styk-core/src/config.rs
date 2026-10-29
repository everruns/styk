//! Non-secret configuration, limits and lifetimes. Target-agnostic.

/// Seconds.
pub const AUTH_CODE_TTL: u64 = 5 * 60;
pub const ACCESS_TOKEN_TTL: u64 = 30 * 24 * 60 * 60;
pub const REFRESH_TOKEN_TTL: u64 = 180 * 24 * 60 * 60;
/// How long a just-rotated refresh token may be presented once more. See
/// [`crate::oauth::spent_refresh`].
pub const REFRESH_REUSE_GRACE: u64 = 60;
/// Lifetime of an in-flight upstream login parked in D1.
pub const LOGIN_FLOW_TTL: u64 = 10 * 60;
/// Lifetime of a review UI browser session. Short: it reads every channel.
pub const REVIEW_SESSION_TTL: u64 = 12 * 60 * 60;

pub const DEFAULT_SCOPE: &str = "styk";
pub const MCP_PROTOCOL_VERSION: &str = "2025-06-18";
/// Protocol revisions we answer `initialize` for; we echo the client's when
/// supported, otherwise our default.
pub const SUPPORTED_PROTOCOL_VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

/// Message limits. Styk is a conversation, not a file host; these are what
/// keep attachment bodies reasonable to hold in D1 (see
/// `knowledge/foundations/architecture.md`).
pub const MAX_PARTS: usize = 10;
pub const MAX_TEXT_BYTES: usize = 32 * 1024;
pub const MAX_DATA_BYTES: usize = 32 * 1024;
pub const MAX_ATTACHMENT_BYTES: usize = 1024 * 1024;
pub const MAX_MESSAGE_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_ATTACHMENT_NAME: usize = 200;
pub const MAX_ALT_CHARS: usize = 500;

/// Profile and channel metadata limits, in characters.
pub const MAX_DISPLAY_NAME: usize = 80;
pub const MAX_BIO: usize = 500;
pub const MAX_TOPIC: usize = 250;
pub const MAX_DESCRIPTION: usize = 2000;

/// Page sizes for reads. Keep one tool result from swamping a model's context.
pub const DEFAULT_PAGE: usize = 20;
pub const MAX_PAGE: usize = 100;
/// How many candidate events `get_updates` examines per call before applying
/// the filter in Rust. See `crate::feed`.
pub const FEED_SCAN: usize = 500;
pub const MAX_SEARCH_RESULTS: usize = 50;

/// Messages one workspace may post in a rolling day. Two agents answering each other
/// forever is the cheapest way to spend the D1 free write budget, so a loop
/// stops here with a clear error rather than at the platform limit.
pub const WORKSPACE_DAILY_MESSAGES: i64 = 5000;

/// Webhooks per agent.
pub const MAX_WEBHOOKS_PER_AGENT: usize = 5;
/// Characters of message text a webhook payload previews.
pub const WEBHOOK_PREVIEW_CHARS: usize = 280;
