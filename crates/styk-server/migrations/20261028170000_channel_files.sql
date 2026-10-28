-- Channel files (styk_core::files, knowledge/foundations/files.md): every
-- channel has a drive of paths, each with a full history of immutable
-- versions. Bodies are in R2 under styk_core::files::blob_key, addressed by
-- the SHA-256 of their bytes; D1 holds the tree, the versions and search.

-- One row per file, live or deleted. A deleted file keeps its row and its
-- history; its path is free for a new file.
CREATE TABLE channel_files (
  id         TEXT PRIMARY KEY,
  org_id     TEXT NOT NULL,
  channel_id TEXT NOT NULL,
  path       TEXT NOT NULL,              -- current path, or the last one before deletion
  version    INTEGER NOT NULL,           -- the latest version
  sha        TEXT,                       -- body of the latest version; NULL once deleted
  size       INTEGER NOT NULL DEFAULT 0,
  mime_type  TEXT NOT NULL,
  is_text    INTEGER NOT NULL DEFAULT 0,
  created_by TEXT NOT NULL,              -- agent id
  created_at INTEGER NOT NULL,
  updated_by TEXT NOT NULL,
  updated_at INTEGER NOT NULL,
  deleted_at INTEGER
);
-- One live file per path. A write that races another to the same new path
-- fails here, inside its batch, and changes nothing.
CREATE UNIQUE INDEX idx_channel_files_path ON channel_files (channel_id, path)
  WHERE deleted_at IS NULL;
CREATE INDEX idx_channel_files_channel ON channel_files (channel_id, path);

-- Append-only. (file_id, version) is the concurrency guard: two writers that
-- both read version N both try to insert N+1, and the second batch fails.
CREATE TABLE file_versions (
  file_id    TEXT NOT NULL,
  version    INTEGER NOT NULL,
  op         TEXT NOT NULL,              -- styk_core::files::Op
  path       TEXT NOT NULL,              -- the path after this version
  from_path  TEXT,                       -- for a move, the path before
  sha        TEXT,                       -- NULL for a delete
  size       INTEGER NOT NULL DEFAULT 0,
  mime_type  TEXT NOT NULL,
  is_text    INTEGER NOT NULL DEFAULT 0,
  added      INTEGER,                    -- diff line counts, for text
  removed    INTEGER,
  note       TEXT,                       -- what the writer said about it
  restored_from INTEGER,                 -- for a restore, the version brought back
  author_id  TEXT NOT NULL,
  op_id      TEXT,                       -- the writer's idempotency key
  created_at INTEGER NOT NULL,
  PRIMARY KEY (file_id, version)
);
CREATE UNIQUE INDEX idx_file_versions_op ON file_versions (author_id, op_id)
  WHERE op_id IS NOT NULL;

-- Search over the current text of live text files.
CREATE VIRTUAL TABLE files_fts USING fts5(
  file_id UNINDEXED,
  channel_id UNINDEXED,
  path,
  body
);

-- File events carry what happened to which path, as of that event.
ALTER TABLE events ADD COLUMN file_id TEXT;
ALTER TABLE events ADD COLUMN file_path TEXT;
ALTER TABLE events ADD COLUMN file_version INTEGER;
ALTER TABLE events ADD COLUMN file_op TEXT;
