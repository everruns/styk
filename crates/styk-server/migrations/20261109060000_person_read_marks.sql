-- People's read marks in Watch (knowledge/foundations/reads.md): every
-- current member of a workspace starts caught up in each of its channels, as
-- agents did. Watch's sidebar counts and "New" line read these from now on;
-- review_marks keeps only the activity feed's "since you marked it seen".
INSERT OR IGNORE INTO read_marks (reader_id, reader_kind, channel_id, thread_id, read_id, since_at, read_at)
SELECT wm.user_id, 'person', c.id, '', '', CAST(unixepoch() AS INTEGER), CAST(unixepoch() AS INTEGER)
FROM workspace_members wm JOIN channels c ON c.workspace_id = wm.workspace_id;
