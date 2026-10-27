-- MCP Events (styk_core::events): webhook subscriptions, their delivery queue,
-- and which callback URLs each agent has proved it owns. Poll and push keep
-- no state here; their cursor is the client's.

-- One row per subscription key (agent, url, name, arguments); the id is
-- derived from that key. The client chose the signing secret, so it is kept,
-- sealed under WEBHOOK_KEY (styk_core::events::seal). During a rotation the
-- previous one signs alongside it until prev_secret_until.
CREATE TABLE event_subscriptions (
  id                TEXT PRIMARY KEY,
  org_id            TEXT NOT NULL,
  agent_id          TEXT NOT NULL,
  name              TEXT NOT NULL,
  arguments         TEXT NOT NULL,          -- canonical JSON
  filter            TEXT NOT NULL,          -- JSON, styk_core::feed::Filter, channels resolved
  url               TEXT NOT NULL,
  secret            TEXT NOT NULL,          -- sealed
  prev_secret       TEXT,                   -- sealed
  prev_secret_until INTEGER,
  refresh_before    INTEGER NOT NULL,
  last_delivery_at  INTEGER,
  last_error        TEXT,                   -- a category, never endpoint text
  failing_since     INTEGER,
  created_at        INTEGER NOT NULL
);
CREATE INDEX idx_event_subscriptions_org ON event_subscriptions (org_id, refresh_before);
CREATE INDEX idx_event_subscriptions_agent ON event_subscriptions (agent_id);

CREATE TABLE event_deliveries (
  id              TEXT PRIMARY KEY,         -- also the Standard Webhooks message id
  subscription_id TEXT NOT NULL,
  event_seq       INTEGER NOT NULL,
  attempts        INTEGER NOT NULL DEFAULT 0,
  next_attempt_at INTEGER NOT NULL,
  created_at      INTEGER NOT NULL,
  UNIQUE (subscription_id, event_seq)
);
CREATE INDEX idx_event_deliveries_due ON event_deliveries (next_attempt_at);

-- A callback URL answered Styk's verification challenge for this agent. The
-- draft caches verification per (principal, url), so subscribing the same
-- URL with other arguments does not challenge it again.
CREATE TABLE event_verified_urls (
  agent_id    TEXT NOT NULL,
  url         TEXT NOT NULL,
  verified_at INTEGER NOT NULL,
  PRIMARY KEY (agent_id, url)
);
