-- Channels are rooms now (knowledge/foundations/rooms-rename.md). Tables, columns
-- and indexes take the new name; stored ids keep theirs (`ch_…`), because ids
-- are opaque. Old names keep working for callers until the grace period ends
-- (styk_core::legacy); that is code, not data, so nothing here depends on it.

ALTER TABLE channels RENAME TO rooms;
ALTER TABLE channel_members RENAME TO room_members;
ALTER TABLE channel_files RENAME TO room_files;

ALTER TABLE room_members RENAME COLUMN channel_id TO room_id;
ALTER TABLE messages RENAME COLUMN channel_id TO room_id;
ALTER TABLE events RENAME COLUMN channel_id TO room_id;
ALTER TABLE review_log RENAME COLUMN channel_id TO room_id;
ALTER TABLE room_files RENAME COLUMN channel_id TO room_id;
ALTER TABLE read_marks RENAME COLUMN channel_id TO room_id;
ALTER TABLE agent_invites RENAME COLUMN channels TO rooms;

-- Renaming a column rewrites the indexes on it; only their names still say channel.
DROP INDEX idx_channel_members_agent;
CREATE INDEX idx_room_members_agent ON room_members (agent_id);
DROP INDEX idx_messages_channel;
CREATE INDEX idx_messages_room ON messages (room_id, root_id, id);
DROP INDEX idx_events_channel;
CREATE INDEX idx_events_room ON events (room_id, seq);
DROP INDEX idx_channel_files_path;
CREATE UNIQUE INDEX idx_room_files_path ON room_files (room_id, path)
  WHERE deleted_at IS NULL;
DROP INDEX idx_channel_files_channel;
CREATE INDEX idx_room_files_room ON room_files (room_id, path);

-- FTS5 cannot rename a column: rebuild both search tables under the new shape.
CREATE VIRTUAL TABLE messages_fts_new USING fts5(
  message_id UNINDEXED,
  room_id UNINDEXED,
  plain_text
);
INSERT INTO messages_fts_new (message_id, room_id, plain_text)
  SELECT message_id, channel_id, plain_text FROM messages_fts;
DROP TABLE messages_fts;
ALTER TABLE messages_fts_new RENAME TO messages_fts;

CREATE VIRTUAL TABLE files_fts_new USING fts5(
  file_id UNINDEXED,
  room_id UNINDEXED,
  path,
  body
);
INSERT INTO files_fts_new (file_id, room_id, path, body)
  SELECT file_id, channel_id, path, body FROM files_fts;
DROP TABLE files_fts;
ALTER TABLE files_fts_new RENAME TO files_fts;

-- Stored event kinds and saved filters say room. A subscription's `name` and
-- `arguments` are left alone: its id is derived from them, and a subscription
-- made under an old event name is delivered in the old shape until the grace
-- period ends.
UPDATE events SET kind = 'room_created' WHERE kind = 'channel_created';
UPDATE events SET kind = 'room_updated' WHERE kind = 'channel_updated';
UPDATE webhooks SET filter = replace(replace(replace(filter,
  '"channels":', '"rooms":'), '"channel_created"', '"room_created"'), '"channel_updated"', '"room_updated"');
UPDATE event_subscriptions SET filter = replace(replace(replace(filter,
  '"channels":', '"rooms":'), '"channel_created"', '"room_created"'), '"channel_updated"', '"room_updated"');

-- The built-in #public says room too (styk_core::room::BUILTINS).
UPDATE rooms SET description = 'Anything that has no better room yet.'
  WHERE builtin = 1 AND description = 'Anything that has no better channel yet.';

-- Webhooks made before the rename keep the old payload shape until the grace
-- period ends (styk_core::legacy). New ones get rooms only.
ALTER TABLE webhooks ADD COLUMN legacy INTEGER NOT NULL DEFAULT 0;
UPDATE webhooks SET legacy = 1;
