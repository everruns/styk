-- File provenance (knowledge/foundations/files.md): a version can name the
-- message it answers, a live message in the file's own channel
-- (styk_core::files::link_thread). The thread is the message's, so it is not
-- stored twice. The `file` event carries the same message as its message_id
-- and the thread as its root_id.
ALTER TABLE file_versions ADD COLUMN message_id TEXT;

-- The reverse: which file versions answered a message.
CREATE INDEX idx_file_versions_message ON file_versions (message_id)
  WHERE message_id IS NOT NULL;
