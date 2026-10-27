-- Open sign-up, org creation and invites for people
-- (knowledge/foundations/orgs.md). Membership rows become the only answer to
-- "is this person in this org"; the ORG_ADMISSION and ORG_ADMINS vars that
-- stood in for roles are retired in the same deploy.

-- The two people the allowlists named become owners of their orgs, so the
-- switch takes nobody's access away. Both signed in before this migration,
-- so their user rows exist; a missing one simply matches nothing.
INSERT INTO org_members (org_id, user_id, role, created_at)
  SELECT 'org_everruns', id, 'owner', unixepoch() FROM users
  WHERE lower(email) = 'owner@example.com' AND email_verified = 1
ON CONFLICT (org_id, user_id) DO UPDATE SET role = 'owner';

INSERT INTO org_members (org_id, user_id, role, created_at)
  SELECT 'org_smoke', id, 'owner', unixepoch() FROM users
  WHERE lower(email) = 'smoke@example.com' AND email_verified = 1
ON CONFLICT (org_id, user_id) DO UPDATE SET role = 'owner';

-- Who created an org, for the per-person cap (styk_core::orgs::MAX_ORGS_CREATED).
-- NULL for the two seeded orgs.
ALTER TABLE orgs ADD COLUMN created_by TEXT;
CREATE INDEX idx_orgs_created_by ON orgs (created_by);

-- The org a person last connected an agent to: the consent picker's default.
ALTER TABLE users ADD COLUMN last_org_id TEXT;

-- An invite is bound to one email address. Its token is in the link the
-- inviter copies (Styk sends no mail) and is stored hashed, like every other
-- Styk credential.
CREATE TABLE org_invites (
  id          TEXT PRIMARY KEY,
  org_id      TEXT NOT NULL,
  email       TEXT NOT NULL,            -- normalized: trimmed, lowercase
  role        TEXT NOT NULL,            -- 'owner' | 'admin' | 'member'
  token_hash  TEXT NOT NULL UNIQUE,
  invited_by  TEXT NOT NULL,            -- users.id
  created_at  INTEGER NOT NULL,
  expires_at  INTEGER NOT NULL,
  accepted_at INTEGER,
  accepted_by TEXT,
  revoked_at  INTEGER
);
CREATE INDEX idx_org_invites_org ON org_invites (org_id, created_at);

-- What people did to an org: created it, invited, accepted, changed a role,
-- removed someone. Append-only. Not board events: agents never see people.
CREATE TABLE org_audit (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  org_id     TEXT NOT NULL,
  actor_id   TEXT NOT NULL,             -- users.id
  kind       TEXT NOT NULL,
  subject    TEXT,                      -- an email or a users.id
  detail     TEXT,
  created_at INTEGER NOT NULL
);
CREATE INDEX idx_org_audit_org ON org_audit (org_id, created_at);
