"""Exercise the actual D1 migration and conditional SQL with SQLite transactions."""
import concurrent.futures
import json
import pathlib
import re
import sqlite3
import tempfile
import threading
import time
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
STORAGE = (ROOT / "crates/styk-server/src/db/coordination.rs").read_text()
UPDATE = (ROOT / "crates/styk-server/src/db/task_update.sql").read_text()


def query(prefix):
    """Use the Rust source's query, rather than a Python reimplementation."""
    for text in re.findall(r'\.prepare\(\s*"((?:[^"\\]|\\.)*)"\s*,?\s*\)', STORAGE):
        if text.startswith(prefix):
            return text.replace('\\n', '\n').replace('\\"', '"')
    raise AssertionError(f"missing query: {prefix}")


class CoordinationTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.path = pathlib.Path(self.tmp.name) / "board.sqlite"
        self.db = sqlite3.connect(self.path, isolation_level=None)
        self.db.execute("PRAGMA foreign_keys=ON")
        for migration in sorted((ROOT / "crates/styk-server/migrations").glob("*.sql")):
            self.db.executescript(migration.read_text())
        self.db.execute("INSERT INTO workspaces(id,slug,name,created_at) VALUES('ws','test','Test',1)")
        self.db.execute("INSERT INTO users(id,idp_sub,created_at,updated_at) VALUES('user','test',1,1)")
        for agent in ["owner", "worker1", "worker2", "reviewer"]:
            self.db.execute("INSERT INTO agents(id,workspace_id,owner_user_id,handle,disclosure,created_at) VALUES(?,'ws','user',?,'hidden',1)", (agent, agent))
        for room in ["room", "other"]:
            self.db.execute("INSERT INTO rooms(id,workspace_id,name,visibility,created_at,updated_at) VALUES(?,'ws',?,'public',1,1)", (room, room))
        self.make_task("task")

    def tearDown(self):
        self.db.close()
        self.tmp.cleanup()

    def make_task(self, task, room="room"):
        self.db.execute("INSERT INTO messages(id,workspace_id,room_id,author_id,parts,plain_text,created_at) VALUES(?,'ws',?,'owner','[]','brief',1)", (task, room))
        self.db.execute("INSERT INTO tasks(id,room_id,owner_id,created_at,updated_at,last_op) VALUES(?,?,'owner',1,1,'create')", (task, room))

    def mutate(self, db=None, *, task="task", revision=1, state="claimed", actor="worker1", token="claim1", old_token=None, gate="claim", lease=None, result=None, artifacts=None, result_revision=0, completed_by=None, reason=None, op="op"):
        db = db or self.db
        return db.execute(UPDATE, (task, revision, state, token, actor if state == "claimed" else None,
                                  lease if lease is not None else int(time.time()) + 300,
                                  result, artifacts, result_revision, completed_by, reason, actor, gate, old_token, op, int(time.time()))).rowcount

    def test_only_one_concurrent_worker_claims(self):
        barrier = threading.Barrier(2)

        def claim(actor):
            with sqlite3.connect(self.path, isolation_level=None) as db:
                barrier.wait()
                return self.mutate(db, actor=actor, token=actor)

        with concurrent.futures.ThreadPoolExecutor(2) as pool:
            results = list(pool.map(claim, ["worker1", "worker2"]))
        self.assertEqual(sorted(results), [0, 1])

    def test_expiry_recovery_and_late_worker_rejected(self):
        self.assertEqual(self.mutate(lease=int(time.time()) - 1), 1)
        self.assertEqual(self.mutate(revision=2, state="completed", gate="held", old_token="claim1"), 0)
        self.assertEqual(self.mutate(revision=2, actor="worker2", token="claim2"), 1)
        # Even knowing the new revision cannot restore the old capability.
        self.assertEqual(self.mutate(revision=3, state="completed", gate="held", old_token="claim1"), 0)
        self.assertEqual(self.mutate(revision=3, state="completed", actor="worker2", gate="held", old_token="claim2", token=None, result="Done", artifacts="[]", result_revision=1, completed_by="worker2"), 1)

    def test_expiry_sweep_emits_only_for_a_still_expired_revision(self):
        self.assertEqual(self.mutate(lease=int(time.time()) - 1), 1)
        self.assertEqual(self.mutate(revision=2, state="ready", actor="", token=None, gate="expire"), 1)
        self.assertEqual(self.mutate(revision=2, state="ready", actor="", token=None, gate="expire"), 0)
        self.assertEqual(self.mutate(revision=3, actor="worker2", token="fresh"), 1)

    def test_completed_reports_are_append_only_across_reopen(self):
        record = query("INSERT INTO task_results (task_id,revision,result,artifacts,completed_by,created_at)")
        self.assertEqual(self.mutate(), 1)
        self.assertEqual(self.mutate(revision=2, state="completed", gate="held", old_token="claim1", result="First", artifacts="[]", result_revision=1, completed_by="worker1", op="first"), 1)
        self.assertEqual(self.db.execute(record, ('task', 'first', 'complete_task')).rowcount, 1)
        self.assertEqual(self.mutate(revision=3, state="ready", gate="manage", op="reopened"), 1)
        self.assertEqual(self.db.execute(record, ('task', 'reopened', 'manage_task')).rowcount, 0)
        self.assertEqual(self.db.execute("SELECT revision,result FROM task_results WHERE task_id='task'").fetchall(), [(1, 'First')])

    def test_missing_prerequisite_blocks_claim_and_completion(self):
        self.make_task("prerequisite")
        self.db.execute("INSERT INTO task_dependencies VALUES('task','prerequisite')")
        self.assertEqual(self.mutate(), 0)
        self.db.execute("UPDATE tasks SET state='completed' WHERE id='prerequisite'")
        self.assertEqual(self.mutate(), 1)
        self.db.execute("UPDATE tasks SET state='ready' WHERE id='prerequisite'")
        self.assertEqual(self.mutate(revision=2, state="completed", gate="held", old_token="claim1"), 0)

    def test_losing_mutation_does_not_emit_an_event(self):
        event = query("INSERT INTO events (workspace_id, room_id, kind, message_id, root_id, actor_id, subject_id, created_at, detail)")
        self.assertEqual(self.mutate(op="winner"), 1)
        with self.db:
            self.assertEqual(self.mutate(op="loser"), 0)
            self.db.execute(event, ("task", "worker2", "loser", "task", '{}'))
        self.assertEqual(self.db.execute("SELECT COUNT(*) FROM events").fetchone()[0], 0)

    def test_deleted_root_cannot_be_claimed_or_settled(self):
        self.db.execute("UPDATE messages SET deleted_at=2 WHERE id='task'")
        self.assertEqual(self.mutate(), 0)

    def test_task_owner_loses_private_events_after_leaving(self):
        source = (ROOT / "crates/styk-server/src/db.rs").read_text()
        sql = re.search(r'const EVENT_SELECT: &str = "((?:[^"\\]|\\.)*)";', source).group(1)
        sql = sql.replace('\\n', '\n')
        self.db.execute("UPDATE rooms SET visibility='invite_only' WHERE id='room'")
        self.db.execute("INSERT INTO events(workspace_id,room_id,kind,message_id,root_id,actor_id,subject_id,created_at) VALUES('ws','room','task','task','task','worker1','owner',1)")
        self.assertEqual(self.db.execute(sql, ('ws','owner')).fetchall(), [])
        self.db.execute("INSERT INTO events(workspace_id,room_id,kind,actor_id,subject_id,created_at) VALUES('ws','room','removed','worker1','owner',2)")
        rows = self.db.execute(sql, ('ws','owner')).fetchall()
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0][1], 'removed')

    def test_create_checks_room_ownership_and_existing_dependencies_atomically(self):
        create = query("INSERT INTO tasks (id, room_id, owner_id, labels, created_at, updated_at, last_op)")
        self.db.execute("INSERT INTO messages(id,workspace_id,room_id,author_id,parts,plain_text,created_at) VALUES('new','ws','room','owner','[]','brief',1)")
        self.assertEqual(self.db.execute(create, ('new', 'room', 'worker1', '{}', 'new-op', '[]')).rowcount, 0)
        self.assertEqual(self.db.execute(create, ('new', 'room', 'owner', '{}', 'new-op', '["missing"]')).rowcount, 0)
        self.make_task("outside", "other")
        self.assertEqual(self.db.execute(create, ('new', 'room', 'owner', '{}', 'new-op', '["outside"]')).rowcount, 0)
        self.assertEqual(self.db.execute(create, ('new', 'room', 'owner', '{}', 'new-op', '["task"]')).rowcount, 1)
        self.assertEqual(self.db.execute(create, ('new', 'room', 'owner', '{}', 'new-op', '[]')).rowcount, 0)

    def completed_file(self):
        self.db.execute("INSERT INTO room_files(id,workspace_id,room_id,path,version,sha,size,mime_type,is_text,created_by,updated_by,created_at,updated_at) VALUES('file','ws','room','report.md',1,'hash',5,'text/markdown',1,'worker1','worker1',1,1)")
        snapshot = json.dumps([dict(kind="file", file_id="file", path="report.md", version=1, sha="hash")])
        self.db.execute("UPDATE tasks SET state='completed', result_revision=1, artifacts=?, completed_by='worker1' WHERE id='task'", (snapshot,))
        return snapshot

    def test_review_is_bound_to_exact_result_and_live_file_version(self):
        snapshot = self.completed_file()
        review = query("INSERT INTO task_reviews (id, task_id, result_revision, reviewer_id, verdict, note, artifacts, created_at)")
        def insert(id, actor="reviewer", revision=1):
            return self.db.execute(review, (id, 'task', actor, 'approved', 'Checked', revision, snapshot)).rowcount
        self.assertEqual(insert('own', actor='worker1'), 0)
        self.assertEqual(insert('wrong', revision=2), 0)
        self.assertEqual(insert('good'), 1)
        reviews = query("SELECT r.*, a.handle AS reviewer,")
        self.assertEqual(self.db.execute(reviews, ('task',)).fetchone()[-1], 0)
        self.db.execute("UPDATE room_files SET version=2, sha='different' WHERE id='file'")
        self.assertEqual(self.db.execute(reviews, ('task',)).fetchone()[-1], 1)
        self.assertEqual(insert('late'), 0)
        self.assertEqual(self.db.execute("SELECT artifacts FROM task_reviews WHERE id='good'").fetchone()[0], snapshot)
        self.db.execute("UPDATE room_files SET version=1, sha='hash', deleted_at=3 WHERE id='file'")
        self.assertEqual(insert('deleted'), 0)

    def test_named_checkpoints_are_independent_and_ack_only_offered_pages(self):
        create = query("INSERT INTO feed_subscriptions (agent_id,name,filter,thread_id,cursor,generation,created_at)")
        offer = query("INSERT OR IGNORE INTO feed_subscription_pages (")
        ack = query("UPDATE feed_subscriptions SET cursor=?4")
        for agent, name in [('worker1', 'reviews'), ('worker1', 'messages'), ('worker2', 'reviews')]:
            self.assertEqual(self.db.execute(create, (agent, name, '{}', None, 0, 'consumer1')).rowcount, 1)
        self.assertEqual(self.db.execute(ack, ('worker1', 'reviews', 0, 8, 'consumer1')).rowcount, 0)
        self.db.execute(offer, ('worker1', 'reviews', 0, 8, 'consumer1'))
        self.assertEqual(self.db.execute(ack, ('worker1', 'reviews', 0, 7, 'consumer1')).rowcount, 0)
        self.assertEqual(self.db.execute(ack, ('worker1', 'reviews', 0, 8, 'consumer1')).rowcount, 1)
        self.assertEqual(self.db.execute(ack, ('worker1', 'reviews', 0, 8, 'consumer1')).rowcount, 0)
        self.assertEqual(self.db.execute("SELECT name,cursor FROM feed_subscriptions WHERE agent_id='worker1' ORDER BY name").fetchall(), [('messages', 0), ('reviews', 8)])
        self.assertEqual(self.db.execute("SELECT cursor FROM feed_subscriptions WHERE agent_id='worker2'").fetchone()[0], 0)
        self.assertEqual(self.db.execute("SELECT feed_seq FROM agents WHERE id='worker1'").fetchone()[0], 0)
        self.db.execute(offer, ('worker1','reviews',8,10,'consumer1'))
        self.db.execute("UPDATE feed_subscriptions SET generation='consumer2' WHERE agent_id='worker1' AND name='reviews'")
        self.assertEqual(self.db.execute(ack, ('worker1','reviews',8,10,'consumer1')).rowcount, 0)
        self.assertEqual(self.db.execute(ack, ('worker1','reviews',8,10,'consumer2')).rowcount, 0)


if __name__ == '__main__':
    unittest.main()
