UPDATE tasks SET state = ?3, revision = revision + 1,
  claim_token = ?4, claimed_by = ?5, lease_until = ?6,
  result = ?7, artifacts = ?8, result_revision = ?9,
  completed_by = ?10, reason = ?11, last_op = ?15, updated_at = ?16
WHERE id = ?1 AND revision = ?2
  AND EXISTS (SELECT 1 FROM messages WHERE id = ?1 AND deleted_at IS NULL)
  AND (
    (?13 = 'claim' AND (state = 'ready' OR (state = 'claimed' AND lease_until <= unixepoch()))
      AND NOT EXISTS (
        SELECT 1 FROM task_dependencies d JOIN tasks p ON p.id = d.needs_id
        JOIN messages m ON m.id = p.id
        WHERE d.task_id = tasks.id AND (p.state <> 'completed' OR m.deleted_at IS NOT NULL)))
    OR (?13 = 'held' AND state = 'claimed' AND claim_token = ?14
      AND claimed_by = ?12 AND lease_until > unixepoch()
      AND (?3 <> 'completed' OR NOT EXISTS (
        SELECT 1 FROM task_dependencies d JOIN tasks p ON p.id = d.needs_id
        JOIN messages m ON m.id = p.id
        WHERE d.task_id = tasks.id AND (p.state <> 'completed' OR m.deleted_at IS NOT NULL))))
    OR ?13 = 'manage'
    OR (?13 = 'expire' AND state = 'claimed' AND lease_until <= unixepoch())
  )
