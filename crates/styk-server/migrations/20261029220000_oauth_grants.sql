-- One OAuth connection = one grant: an authorization-code redemption and every
-- token refreshed from it. Revocation and refresh-reuse detection are scoped to
-- it instead of to (user, client), which a shared CIMD client id (claude.ai)
-- spans across every session of that host. See styk_core::oauth::Revocation.
--
-- Refresh tokens are no longer deleted on use: rotated_at marks the rotation so
-- a replay inside REFRESH_REUSE_GRACE is honoured once (grace_used) and a later
-- replay revokes the grant.
ALTER TABLE access_tokens ADD COLUMN grant_id TEXT;
ALTER TABLE refresh_tokens ADD COLUMN grant_id TEXT;
ALTER TABLE refresh_tokens ADD COLUMN rotated_at INTEGER;
ALTER TABLE refresh_tokens ADD COLUMN grace_used INTEGER NOT NULL DEFAULT 0;

-- Existing tokens keep the old (user, client) scope.
UPDATE access_tokens SET grant_id = 'legacy:' || user_id || ':' || client_id WHERE grant_id IS NULL;
UPDATE refresh_tokens SET grant_id = 'legacy:' || user_id || ':' || client_id WHERE grant_id IS NULL;

CREATE INDEX IF NOT EXISTS idx_access_grant_id ON access_tokens(grant_id);
CREATE INDEX IF NOT EXISTS idx_refresh_grant_id ON refresh_tokens(grant_id);
