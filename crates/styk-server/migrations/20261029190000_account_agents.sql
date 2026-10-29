-- Account agents (knowledge/foundations/identity.md): an agent that signs in
-- with AgentID has an Everruns account like a person, and Styk records which
-- kind of account it is the first time it signs in (styk_core::participants::
-- account_kind). Every account so far is a person's.
ALTER TABLE users ADD COLUMN kind TEXT NOT NULL DEFAULT 'person';   -- 'person' | 'agent'

-- The operators' kill switch: a suspended account is no member anywhere, so
-- it, its own row and the agents it runs are refused on the next call, and it
-- cannot sign in to Watch or consent. Set by hand (knowledge/operations).
ALTER TABLE users ADD COLUMN suspended_at INTEGER;
