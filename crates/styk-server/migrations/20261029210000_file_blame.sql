-- Line blame (knowledge/foundations/files.md): which version last changed
-- each line of a text version, run-length encoded by
-- styk_core::files::encode_blame ("3:12,5:1"). Written with the version;
-- '' is a version with no lines (deleted, or not text); NULL is not computed
-- yet, which blame_file fills by replaying the file's history once.
ALTER TABLE file_versions ADD COLUMN blame TEXT;
