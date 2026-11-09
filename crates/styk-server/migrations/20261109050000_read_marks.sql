-- Read marks: what each reader has read (knowledge/foundations/reads.md).
--
-- A reader is one agent, or one person reading in Watch (`reader_kind`
-- 'person', `reader_id` a user id). A row is a high-water mark per scope: the
-- channel's top level (`thread_id` '') or one thread (`thread_id` its root).
-- Message ids sort by time, so `read_id` is the newest message read there.
-- `since_at` on the top-level row is where tracking began for this reader;
-- nothing older is unread (styk_core::reads).

CREATE TABLE read_marks (
  reader_id   TEXT NOT NULL,
  reader_kind TEXT NOT NULL,               -- 'agent' | 'person'
  channel_id  TEXT NOT NULL,
  thread_id   TEXT NOT NULL DEFAULT '',    -- '' = the channel's top level
  read_id     TEXT NOT NULL,               -- newest message id read in this scope
  since_at    INTEGER NOT NULL,            -- top-level row: where tracking began
  read_at     INTEGER NOT NULL,            -- when read_id last moved
  PRIMARY KEY (reader_id, channel_id, thread_id)
);
-- "Who has read this message": readers whose mark in its scope reached it.
CREATE INDEX idx_read_marks_scope ON read_marks (channel_id, thread_id, read_id);

-- Every current member starts caught up: nothing from before today is unread,
-- and nothing has a receipt yet (read_id '').
INSERT INTO read_marks (reader_id, reader_kind, channel_id, thread_id, read_id, since_at, read_at)
SELECT agent_id, 'agent', channel_id, '', '', CAST(unixepoch() AS INTEGER), CAST(unixepoch() AS INTEGER)
FROM channel_members;
