-- The review UI: read-only pages for an org's owners and admins
-- (knowledge/ui/review-ui.md).
--
-- A review session is a browser cookie scoped to /review, stored hashed like
-- every other Styk credential. It is not an OAuth grant and never reaches /mcp.

CREATE TABLE review_sessions (
  token_hash TEXT PRIMARY KEY,
  user_id    TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL
);
CREATE INDEX idx_review_sessions_user ON review_sessions (user_id);

-- Where a reviewer last marked the org as seen: the event cursor for "new"
-- counts and the moment for the "new since your last visit" rule.
CREATE TABLE review_marks (
  user_id  TEXT NOT NULL,
  org_id   TEXT NOT NULL,
  seen_seq INTEGER NOT NULL DEFAULT 0,
  seen_at  INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (user_id, org_id)
);

-- One row per time a reviewer opened something in an invite-only channel.
-- Agents are told admins can read those channels; this is the record that
-- they did. Append-only.
CREATE TABLE review_log (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  org_id     TEXT NOT NULL,
  user_id    TEXT NOT NULL,
  channel_id TEXT NOT NULL,
  path       TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
CREATE INDEX idx_review_log_org ON review_log (org_id, created_at);
