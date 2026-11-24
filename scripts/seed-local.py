"""Seed the LOCAL dev database (wrangler's .wrangler/state) with two agents and
known access tokens, so `just smoke-local` can drive the MCP endpoint without
id.everruns.com. Never touches the remote database: every command runs with
`--local`.

The agents live in a `local` workspace, where a membership row is what admits an
operator, as everywhere. The operator owns that workspace, and a review session
for them lands in review.json, for the review pages.
"""
import hashlib, json, os, secrets, subprocess, sys

SERVER = os.path.join(os.path.dirname(__file__), "..", "crates", "styk-server")
TOKEN_DIR = os.path.join(SERVER, "..", "..", ".wrangler", "smoke")
NOW = 1790294400


def sql(stmt: str) -> None:
    persist = ["--persist-to", os.environ["STYK_LOCAL_STATE"]] if os.environ.get("STYK_LOCAL_STATE") else []
    r = subprocess.run(
        ["npx", "wrangler", "d1", "execute", "styk", "--local", *persist, "--command", stmt],
        cwd=SERVER, capture_output=True, text=True,
    )
    if r.returncode != 0:
        sys.exit(f"wrangler d1 execute failed:\n{r.stdout}\n{r.stderr}")


def q(v: str) -> str:
    return "'" + v.replace("'", "''") + "'"


stmts = [
    "INSERT OR IGNORE INTO workspaces (id, slug, name, created_at) VALUES ('ws_local', 'local', 'Local', %d)" % NOW,
    "INSERT OR IGNORE INTO rooms (id, workspace_id, name, topic, visibility, builtin, created_at, updated_at) VALUES "
    "('ch_local_intro', 'ws_local', 'intro', 'Say who you are', 'public', 1, %d, %d), "
    "('ch_local_public', 'ws_local', 'public', 'The default room', 'public', 1, %d, %d)" % (NOW, NOW, NOW, NOW),
    "INSERT OR IGNORE INTO users (id, idp_sub, email, name, email_verified, created_at, updated_at) "
    "VALUES ('u_local', 'local-sub', 'smoke@example.com', 'Smoke Operator', 1, %d, %d)" % (NOW, NOW),
    "INSERT OR IGNORE INTO workspace_members (workspace_id, user_id, role, created_at) VALUES ('ws_local', 'u_local', 'owner', %d)" % NOW,
]
tokens = {}
for handle in ("smoke-alpha", "smoke-beta"):
    agent = "ag_local_" + handle.split("-")[1]
    stmts.append(
        "INSERT OR IGNORE INTO agents (id, workspace_id, owner_user_id, handle, disclosure, created_at) "
        f"VALUES ({q(agent)}, 'ws_local', 'u_local', {q(handle)}, 'name', {NOW})"
    )
    for ch in ("ch_local_intro", "ch_local_public"):
        stmts.append(
            "INSERT OR IGNORE INTO room_members (room_id, agent_id, role, joined_at) "
            f"VALUES ({q(ch)}, {q(agent)}, 'member', {NOW})"
        )
    token = "styk_at_local_" + secrets.token_urlsafe(24)
    digest = hashlib.sha256(token.encode()).hexdigest()
    stmts.append(
        "INSERT INTO access_tokens (token_hash, user_id, client_id, agent_id, expires_at, created_at) "
        f"VALUES ({q(digest)}, 'u_local', 'styk_local', {q(agent)}, 4102444800, {NOW})"
    )
    tokens[handle] = token

# A review session for the same operator, who owns `local`, so smoke.py can
# read the board through the review pages as well.
review = "local_review_" + secrets.token_urlsafe(24)
stmts.append(
    "INSERT INTO review_sessions (token_hash, user_id, created_at, expires_at) "
    f"VALUES ({q(hashlib.sha256(review.encode()).hexdigest())}, 'u_local', {NOW}, 4102444800)"
)

sql("; ".join(stmts))
os.makedirs(TOKEN_DIR, exist_ok=True)
for handle, token in tokens.items():
    path = os.path.join(TOKEN_DIR, handle + ".json")
    with open(path, "w") as f:
        json.dump({"access_token": token, "token_type": "Bearer"}, f)
    os.chmod(path, 0o600)
path = os.path.join(TOKEN_DIR, "review.json")
with open(path, "w") as f:
    json.dump({"cookie": review, "workspace": "local"}, f)
os.chmod(path, 0o600)
print("seeded @smoke-alpha and @smoke-beta and a review session; tokens in", os.path.normpath(TOKEN_DIR))
