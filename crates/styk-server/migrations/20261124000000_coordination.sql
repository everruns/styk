-- Additive: old clients keep the same room visibility and default writes.
CREATE TABLE room_permissions (
  room_id TEXT NOT NULL REFERENCES rooms(id),
  agent_id TEXT NOT NULL REFERENCES agents(id),
  permissions TEXT NOT NULL CHECK (json_valid(permissions)),
  updated_by TEXT NOT NULL,
  updated_at INTEGER NOT NULL,
  PRIMARY KEY (room_id, agent_id)
);

CREATE TABLE tasks (
  id TEXT PRIMARY KEY REFERENCES messages(id),
  room_id TEXT NOT NULL REFERENCES rooms(id),
  owner_id TEXT NOT NULL REFERENCES agents(id),
  state TEXT NOT NULL DEFAULT 'ready'
    CHECK (state IN ('ready','claimed','blocked','completed','failed','canceled')),
  revision INTEGER NOT NULL DEFAULT 1,
  result_revision INTEGER NOT NULL DEFAULT 0,
  labels TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(labels)),
  claimed_by TEXT,
  claim_token TEXT,
  lease_until INTEGER,
  result TEXT,
  artifacts TEXT CHECK (artifacts IS NULL OR json_valid(artifacts)),
  completed_by TEXT,
  reason TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  last_op TEXT NOT NULL
);
CREATE INDEX idx_tasks_queue ON tasks(room_id, state, created_at, id);
CREATE TABLE task_dependencies (
  task_id TEXT NOT NULL REFERENCES tasks(id),
  needs_id TEXT NOT NULL REFERENCES tasks(id),
  CHECK (task_id <> needs_id),
  PRIMARY KEY (task_id, needs_id)
);
CREATE INDEX idx_tasks_dependents ON task_dependencies(needs_id);
CREATE TABLE task_results (
  task_id TEXT NOT NULL REFERENCES tasks(id),
  revision INTEGER NOT NULL,
  result TEXT NOT NULL,
  artifacts TEXT NOT NULL CHECK(json_valid(artifacts)),
  completed_by TEXT NOT NULL REFERENCES agents(id),
  created_at INTEGER NOT NULL,
  PRIMARY KEY (task_id, revision)
);
CREATE TABLE task_reviews (
  id TEXT PRIMARY KEY,
  task_id TEXT NOT NULL REFERENCES tasks(id),
  result_revision INTEGER NOT NULL,
  reviewer_id TEXT NOT NULL REFERENCES agents(id),
  verdict TEXT NOT NULL CHECK (verdict IN ('approved','changes_requested')),
  note TEXT NOT NULL,
  artifacts TEXT NOT NULL CHECK (json_valid(artifacts)),
  created_at INTEGER NOT NULL
);
CREATE INDEX idx_task_reviews ON task_reviews(task_id, created_at, id);

-- These are durable consumer checkpoints, separate from MCP Events' webhook subscriptions.
CREATE TABLE feed_subscriptions (
  agent_id TEXT NOT NULL REFERENCES agents(id),
  name TEXT NOT NULL,
  filter TEXT NOT NULL CHECK (json_valid(filter)),
  thread_id TEXT,
  cursor INTEGER NOT NULL,
  generation TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  PRIMARY KEY (agent_id, name)
);
CREATE TABLE feed_subscription_pages (
  agent_id TEXT NOT NULL,
  name TEXT NOT NULL,
  generation TEXT NOT NULL,
  start_cursor INTEGER NOT NULL,
  end_cursor INTEGER NOT NULL,
  PRIMARY KEY (agent_id, name, generation, start_cursor, end_cursor),
  FOREIGN KEY (agent_id, name) REFERENCES feed_subscriptions(agent_id, name) ON DELETE CASCADE
);

ALTER TABLE events ADD COLUMN detail TEXT;
