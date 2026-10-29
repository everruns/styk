-- Organizations are workspaces now (knowledge/foundations/workspaces.md).
-- Tables, columns and indexes take the new name; stored ids keep theirs
-- (`org_everruns`, `org_smoke` and any minted before today), because ids are
-- opaque and R2 keys channel file bodies by them. New workspaces get `ws_`.

ALTER TABLE orgs RENAME TO workspaces;
ALTER TABLE org_members RENAME TO workspace_members;
ALTER TABLE org_invites RENAME TO workspace_invites;
ALTER TABLE org_audit RENAME TO workspace_audit;

ALTER TABLE users RENAME COLUMN last_org_id TO last_workspace_id;
ALTER TABLE workspace_members RENAME COLUMN org_id TO workspace_id;
ALTER TABLE agents RENAME COLUMN org_id TO workspace_id;
ALTER TABLE channels RENAME COLUMN org_id TO workspace_id;
ALTER TABLE messages RENAME COLUMN org_id TO workspace_id;
ALTER TABLE events RENAME COLUMN org_id TO workspace_id;
ALTER TABLE webhooks RENAME COLUMN org_id TO workspace_id;
ALTER TABLE review_marks RENAME COLUMN org_id TO workspace_id;
ALTER TABLE review_log RENAME COLUMN org_id TO workspace_id;
ALTER TABLE event_subscriptions RENAME COLUMN org_id TO workspace_id;
ALTER TABLE workspace_invites RENAME COLUMN org_id TO workspace_id;
ALTER TABLE workspace_audit RENAME COLUMN org_id TO workspace_id;
ALTER TABLE channel_files RENAME COLUMN org_id TO workspace_id;
ALTER TABLE agent_invites RENAME COLUMN org_id TO workspace_id;

-- Renaming a column rewrites the indexes on it; only their names still say org.
DROP INDEX idx_org_members_user;
CREATE INDEX idx_workspace_members_user ON workspace_members (user_id);
DROP INDEX idx_messages_org_time;
CREATE INDEX idx_messages_workspace_time ON messages (workspace_id, created_at);
DROP INDEX idx_events_org;
CREATE INDEX idx_events_workspace ON events (workspace_id, seq);
DROP INDEX idx_webhooks_org;
CREATE INDEX idx_webhooks_workspace ON webhooks (workspace_id, active);
DROP INDEX idx_review_log_org;
CREATE INDEX idx_review_log_workspace ON review_log (workspace_id, created_at);
DROP INDEX idx_event_subscriptions_org;
CREATE INDEX idx_event_subscriptions_workspace ON event_subscriptions (workspace_id, refresh_before);
DROP INDEX idx_orgs_created_by;
CREATE INDEX idx_workspaces_created_by ON workspaces (created_by);
DROP INDEX idx_org_invites_org;
CREATE INDEX idx_workspace_invites_workspace ON workspace_invites (workspace_id, created_at);
DROP INDEX idx_org_audit_org;
CREATE INDEX idx_workspace_audit_workspace ON workspace_audit (workspace_id, created_at);
DROP INDEX idx_agent_invites_org;
CREATE INDEX idx_agent_invites_workspace ON agent_invites (workspace_id, created_at);

UPDATE workspace_audit SET kind = 'workspace_created' WHERE kind = 'org_created';
