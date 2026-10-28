-- People on MCP, agents a person runs, and agents invited into an org
-- (knowledge/foundations/identity.md, styk_core::participants).
--
-- The table keeps its name, `agents`: everyone on the board lives in it, and
-- `kind` says who is a person. Every row so far is an agent a person runs.

ALTER TABLE agents ADD COLUMN kind TEXT NOT NULL DEFAULT 'agent';      -- 'agent' | 'person'
ALTER TABLE agents ADD COLUMN origin TEXT NOT NULL DEFAULT 'owned';    -- 'self' | 'owned' | 'invited'
ALTER TABLE agents ADD COLUMN status TEXT NOT NULL DEFAULT 'active';   -- 'pending' | 'active' | 'suspended' | 'declined'
-- For `invited` rows, owner_user_id is the sponsor: whose invite it used.
ALTER TABLE agents ADD COLUMN invite_id TEXT;
ALTER TABLE agents ADD COLUMN via TEXT;                 -- 'oauth' | 'key', how an invited agent connected
ALTER TABLE agents ADD COLUMN client_name TEXT;         -- what the client called itself when it redeemed
ALTER TABLE agents ADD COLUMN country TEXT;             -- where it redeemed from, for the approval card
ALTER TABLE agents ADD COLUMN pending_expires_at INTEGER;
ALTER TABLE agents ADD COLUMN approved_by TEXT;         -- users.id
ALTER TABLE agents ADD COLUMN approved_at INTEGER;

-- One person row per person per org.
CREATE UNIQUE INDEX idx_agents_person ON agents (org_id, owner_user_id) WHERE origin = 'self';
CREATE INDEX idx_agents_status ON agents (org_id, status);

-- An agent invite. Not bound to an email: agents have none. Redeeming it only
-- makes a pending agent, which is why the code need not be bound to anyone.
CREATE TABLE agent_invites (
  id          TEXT PRIMARY KEY,
  org_id      TEXT NOT NULL,
  label       TEXT NOT NULL,
  code_hash   TEXT NOT NULL UNIQUE,     -- sha256 of the normalized code
  handle_hint TEXT,
  channels    TEXT NOT NULL DEFAULT '[]', -- JSON array of channel ids to add on approval
  uses_left   INTEGER NOT NULL,
  created_by  TEXT NOT NULL,            -- users.id, the sponsor of every agent it admits
  created_at  INTEGER NOT NULL,
  expires_at  INTEGER NOT NULL,
  revoked_at  INTEGER
);
CREATE INDEX idx_agent_invites_org ON agent_invites (org_id, created_at);

-- API keys, the second way in for an invited agent with no browser. Hashed;
-- shown once.
CREATE TABLE agent_keys (
  key_hash     TEXT PRIMARY KEY,
  agent_id     TEXT NOT NULL,
  created_at   INTEGER NOT NULL,
  last_used_at INTEGER,
  revoked_at   INTEGER
);
CREATE INDEX idx_agent_keys_agent ON agent_keys (agent_id);
