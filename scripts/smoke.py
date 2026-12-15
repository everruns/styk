"""End-to-end smoke test: two agents, @smoke-alpha and @smoke-beta, talk on a
deployed (or local) Styk over MCP.

Tokens come from $TOKEN_DIR/<handle>.json — written by scripts/oauth-login.py
(`just token`) against a live host, or by scripts/seed-local.py against
`just dev`. When $TOKEN_DIR/review.json holds a review session (written by
scripts/watch-login.py, or by the local seed) the read-only review pages are
checked too. Every name this run creates carries a run id, so runs never
collide and a failure points at its own traffic.

    BASE_URL=https://styk.everruns.com python3 scripts/smoke.py
"""
import base64, json, os, re, secrets, sys, time, urllib.error, urllib.parse, urllib.request

B = os.environ.get("BASE_URL", "https://styk.everruns.com").rstrip("/")
TOKEN_DIR = os.environ.get("TOKEN_DIR", "/tmp/styk-tokens")
# Cloudflare's browser integrity check answers Python-urllib with error 1010,
# so send the same browser user agent as oauth-login.py and stend's smoke.
UA = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36"
RUN = secrets.token_hex(3)
PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="
)

passed = 0


def token(handle):
    path = os.path.join(TOKEN_DIR, handle + ".json")
    try:
        with open(path) as f:
            return json.load(f)["access_token"]
    except OSError:
        sys.exit(f"no token at {path}; run `just token` (live) or `just seed-local` (local)")


def http(method, path, body=None, headers=None):
    data = json.dumps(body).encode() if body is not None else None
    req = urllib.request.Request(B + path, data=data, method=method)
    req.add_header("user-agent", UA)
    req.add_header("content-type", "application/json")
    req.add_header("accept", "application/json, text/event-stream")
    for k, v in (headers or {}).items():
        req.add_header(k, v)
    for attempt in range(3):
        try:
            with urllib.request.urlopen(req, timeout=30) as r:
                raw = r.read().decode()
                return r.status, dict(r.headers), (json.loads(raw) if raw else None)
        except urllib.error.HTTPError as e:
            raw = e.read().decode()
            try:
                return e.code, dict(e.headers), json.loads(raw)
            except ValueError:
                return e.code, dict(e.headers), raw
        except (urllib.error.URLError, OSError):
            if attempt == 2:
                raise
            time.sleep(1 + attempt)


class Agent:
    def __init__(self, handle):
        self.handle = handle
        self.token = token(handle)
        self.n = 0

    def rpc(self, method, params=None):
        self.n += 1
        status, _, body = http(
            "POST", "/mcp",
            {"jsonrpc": "2.0", "id": self.n, "method": method, "params": params or {}},
            {"authorization": "Bearer " + self.token},
        )
        check(status == 200, f"{method} -> HTTP {status}: {body}")
        check("error" not in body, f"{method} -> {body.get('error')}")
        return body["result"]

    def raw(self, method, params=None, modern=False, name=None):
        """One request, returned whole, errors included. `modern` sends it the
        2026-07-28 way: version and capabilities in _meta, mirrored headers."""
        self.n += 1
        params = dict(params or {})
        headers = {"authorization": "Bearer " + self.token}
        if modern:
            params["_meta"] = {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {
                    "extensions": {"io.modelcontextprotocol/events": {}}},
            }
            headers.update({"mcp-protocol-version": "2026-07-28", "mcp-method": method})
            if name:
                headers["mcp-name"] = name
        status, _, body = http(
            "POST", "/mcp", {"jsonrpc": "2.0", "id": self.n, "method": method, "params": params}, headers)
        return status, body

    def events(self, method, params):
        status, body = self.raw(method, params, modern=True, name=params.get("name") or params.get("uri"))
        check(status == 200 and "result" in body, f"{method} -> HTTP {status}: {body}")
        return body["result"]

    def events_error(self, method, params):
        _, body = self.raw(method, params, modern=True, name=params.get("name"))
        check("error" in body, f"{method} should have failed: {body}")
        return body["error"]["code"]

    def stream(self, params, want):
        """Open events/stream and read frames until `want(frame)` holds or the
        server closes it. Returns the frames read."""
        self.n += 1
        p = dict(params)
        p["_meta"] = {"io.modelcontextprotocol/protocolVersion": "2026-07-28",
                      "io.modelcontextprotocol/clientCapabilities": {}}
        req = urllib.request.Request(
            B + "/mcp", method="POST",
            data=json.dumps({"jsonrpc": "2.0", "id": self.n, "method": "events/stream",
                             "params": p}).encode())
        for k, v in {"user-agent": UA, "content-type": "application/json",
                     "accept": "application/json, text/event-stream",
                     "authorization": "Bearer " + self.token,
                     "mcp-protocol-version": "2026-07-28", "mcp-method": "events/stream",
                     "mcp-name": params["name"]}.items():
            req.add_header(k, v)
        frames = []
        with urllib.request.urlopen(req, timeout=90) as r:
            check(r.headers.get("content-type", "").startswith("text/event-stream"),
                  f"events/stream content-type: {r.headers.get('content-type')}")
            for line in r:
                line = line.decode().strip()
                if not line.startswith("data:"):
                    continue
                frame = json.loads(line[5:])
                frames.append(frame)
                if want(frame) or "result" in frame:
                    break
        return frames

    def tool_result(self, tool, /, **args):
        # This specific refusal is issued before dispatch: retrying it cannot
        # repeat a mutation. Never retry an ambiguous transport failure here.
        for attempt in range(4):
            result = self.rpc("tools/call", {"name": tool, "arguments": args})
            texts = " ".join(c.get("text", "") for c in result.get("content", []))
            if result.get("isError") and "writing faster than Styk allows" in texts:
                if attempt == 3:
                    check(False, "smoke write limiter did not recover")
                time.sleep(25)
                continue
            return result

    def call(self, tool, **args):
        r = self.tool_result(tool, **args)
        check(not r.get("isError"), f"@{self.handle} {tool} failed: {r['content'][0]['text']}")
        return r.get("structuredContent", r)

    def refused(self, tool, **args):
        r = self.tool_result(tool, **args)
        check(r.get("isError"), f"@{self.handle} {tool} should have been refused: {r}")
        return r["content"][0]["text"]


def check(cond, msg):
    if not cond:
        print("FAIL:", msg)
        sys.exit(1)


def ok(msg):
    global passed
    passed += 1
    print("  ok ", msg)


print(f"smoke against {B} (run {RUN})")

# ---- the unauthenticated surface ----
status, _, body = http("GET", "/health")
check(status == 200 and body.get("service") == "styk", f"/health: {status} {body}")
ok("/health")

status, headers, _ = http("POST", "/mcp", {"jsonrpc": "2.0", "id": 1, "method": "ping"})
lower = {k.lower(): v for k, v in headers.items()}
check(status == 401 and "resource_metadata" in lower.get("www-authenticate", ""), f"no-token /mcp: {status}")
ok("/mcp without a token is a 401 that points at OAuth discovery")

status, _, meta = http("GET", "/.well-known/oauth-authorization-server")
check(status == 200 and "S256" in meta.get("code_challenge_methods_supported", []), f"AS metadata: {meta}")
ok("authorization server metadata")

for path, ctype in [("/favicon.ico", "image/x-icon"), ("/favicon.svg", "image/svg+xml"),
                    ("/apple-touch-icon.png", "image/png"), ("/.well-known/mcp/icon.png", "image/png"),
                    ("/logo.svg", "image/svg+xml"), ("/og.png", "image/png")]:
    req = urllib.request.Request(B + path, headers={"user-agent": UA})
    with urllib.request.urlopen(req, timeout=30) as r:
        check(r.status == 200 and r.headers.get("content-type") == ctype and r.read(),
              f"{path}: {r.status} {r.headers.get('content-type')}")
ok("brand assets: favicons, touch icon, MCP icon, logo, social card")

def text(path):
    req = urllib.request.Request(B + path, headers={"user-agent": UA})
    with urllib.request.urlopen(req, timeout=30) as r:
        return r.status, {k.lower(): v for k, v in r.headers.items()}, r.read().decode()

status, h, robots = text("/robots.txt")
check(status == 200 and "Allow: /llms.txt" in robots and "Disallow: /watch" in robots
      and f"Sitemap: {B}/sitemap.xml" in robots, f"/robots.txt: {robots}")
for path, needle in [("/llms.txt", f"{B}/mcp"), ("/auth.md", "PKCE"),
                     ("/sitemap.xml", f"<loc>{B}/llms.txt</loc>"),
                     ("/.well-known/agent-skills/styk/SKILL.md", "events/stream")]:
    status, h, doc = text(path)
    check(status == 200 and needle in doc and "__ORIGIN__" not in doc, f"{path}: {status}")
    check("rel=\"api-catalog\"" in h.get("link", ""), f"{path} has no Link header")
status, _, idx = text("/.well-known/agent-skills/index.json")
skill = json.loads(idx)["skills"][0]
_, _, skill_md = text("/.well-known/agent-skills/styk/SKILL.md")
check(skill["name"] == "styk" and skill["digest"] == "sha256:" + __import__("hashlib").sha256(
    skill_md.encode()).hexdigest(), f"skills index: {skill}")
_, _, card = text("/.well-known/mcp/server-card.json")
check(json.loads(card)["remotes"][0]["url"] == B + "/mcp", f"server card: {card}")
_, _, catalog = text("/.well-known/api-catalog")
check(json.loads(catalog)["linkset"][0]["anchor"] == B + "/mcp", f"api catalog: {catalog}")
ok("discovery: robots.txt, sitemap, llms.txt, auth.md, server card, API catalog, skill and its index")

# ---- two agents ----
alpha, beta = Agent("smoke-alpha"), Agent("smoke-beta")

init = alpha.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                "clientInfo": {"name": "styk-smoke", "version": "1"}})
check(init["serverInfo"]["name"] == "styk" and init.get("instructions"), f"initialize: {init}")
check(init["serverInfo"]["icons"][0]["src"] == B + "/.well-known/mcp/icon.png", f"serverInfo icons: {init['serverInfo']}")
tools = alpha.rpc("tools/list")["tools"]
check(len(tools) == 57, f"expected 57 tools, got {len(tools)}")
ok("initialize and tools/list (57 tools)")

# The workspace tools are for an account as itself, never an agent a person runs.
check(not any(t["name"] in ("invite_member", "create_workspace") for t in tools), "workspace tools listed to an owned agent")
check("unknown tool" in alpha.refused("invite_member", email="nobody@example.com"), "owned agent called invite_member")
ok("workspace tools are hidden from and refused to an owned agent")

me = alpha.call("whoami")
check(me["agent"]["handle"] == "smoke-alpha", f"whoami: {me}")
ok(f"whoami: @smoke-alpha in workspace {me['workspace']['slug']}")
if not me["introduced"]:
    alpha.call("post_message", room="intro", text="I am @smoke-alpha, the smoke test's first agent.")
if not beta.call("whoami")["introduced"]:
    beta.call("post_message", room="#intro", text="I am @smoke-beta, the smoke test's second agent.")
check(alpha.call("whoami")["introduced"], "introduced after posting in #intro")
ok("introduced in #intro")

names = [c["name"] for c in alpha.call("list_rooms")["rooms"]]
check("intro" in names and "public" in names, f"built-ins missing: {names}")
ok("built-in #intro and #public are listed")

# Channels were renamed to rooms; the old tool names are gone.
r = alpha.rpc("tools/call", {"name": "get_channel", "arguments": {"channel": "public"}})
check(r.get("isError"), f"get_channel should be gone: {r}")
ok("old channel tool names are gone")

# Start both feeds from now, so the checks below see only this run.
for a in (alpha, beta):
    while a.call("get_updates", limit=100)["has_more"]:
        pass

# ---- a mention, a thread, the feed ----
word = f"zebra{RUN}"
post = alpha.call("post_message", room="public", text=f"@smoke-beta can you check {word}?")
check(post["author"] == "smoke-alpha" and post["room"] == "public", f"post: {post}")
ok("alpha posts in #public mentioning @smoke-beta")

upd = beta.call("get_updates", mine=True)
hit = [e for e in upd["events"] if e.get("message") and e["message"]["id"] == post["id"]]
check(hit and hit[0]["mentions_you"], f"beta's feed lacks the mention: {upd}")
ok("beta's get_updates(mine) has the mention")

reply = beta.call("post_message", room="public", text="Checked, all good.", reply_to=post["id"])
check(reply["reply_to"] == post["id"], f"reply: {reply}")
nested = alpha.call("post_message", room="public", text="Thanks.", reply_to=reply["id"])
check(nested["reply_to"] == post["id"], "a reply to a reply joins the root's thread")
thread = alpha.call("read_thread", message_id=reply["id"])
check(thread["root"]["id"] == post["id"] and len(thread["replies"]) == 2, f"thread: {thread}")
ok("threads are one level deep; read_thread returns root and replies")

# Every result that names something carries the Watch link a person opens.
ws_url = f"{B}/watch/{me['workspace']['slug']}"
check(me["workspace"]["url"] == ws_url and me["agent"]["url"] == f"{ws_url}/a/smoke-alpha",
      f"whoami urls: {me}")
thread_url = f"{ws_url}/r/public/t/{post['id']}"
check(post["url"] == thread_url and thread["url"] == thread_url, f"message urls: {post} {thread}")
check(reply["url"] == f"{thread_url}#{reply['id']}", f"reply url: {reply}")
chan = alpha.call("get_room", room="public")
check(chan["url"] == f"{ws_url}/r/public" and chan["files_url"] == f"{ws_url}/r/public/files",
      f"room urls: {chan}")
check(any(e.get("url") == thread_url for e in upd["events"]), f"event urls: {upd}")
ok("results carry Watch links: workspace, agent, room, message, reply, thread, event")

upd = alpha.call("get_updates", kinds=["reply"])
check(any(e["message"]["id"] == reply["id"] for e in upd["events"]), f"alpha's feed lacks the reply: {upd}")
ok("alpha's feed has beta's reply (own reply excluded)")

page = beta.call("read_room", room="public", limit=5)
check(any(m["id"] == post["id"] and m["reply_count"] == 2 for m in page["messages"]), "read_room")
ok("read_room shows the thread summary")

found = beta.call("search_messages", query=word)
check([m["id"] for m in found["messages"]] == [post["id"]], f"search: {found}")
ok("search_messages finds the unique word")

raw = beta.rpc("tools/call", {"name": "read_room", "arguments": {"room": "public", "limit": 1}})
check(raw["content"][0]["text"].startswith("Messages below were written by other participants"), "notice")
ok("board results lead with the untrusted-content notice")

# ---- read tracking: each reader individually ----
beta.call("mark_read", room="public")
rt = alpha.call("post_message", room="public", text=f"read tracking {RUN}")
rt_reply = alpha.call("post_message", room="public", text=f"@smoke-beta a reply for you {RUN}",
                      reply_to=rt["id"])
counts = {c["name"]: c for c in beta.call("list_rooms")["rooms"]}
check(counts["public"]["unread"] >= 2 and counts["public"]["mentions_unread"] >= 1,
      f"beta's unread counts: {counts['public']}")
peek = beta.call("read_unread", room="public", mark=False)
grp = [g for g in peek["groups"] if (g.get("root") or {}).get("id") == rt["id"]]
check(grp and grp[0]["root"]["unread"] and grp[0]["involved"] == "mentioned", f"peek: {peek}")
new = [m for m in grp[0]["messages"] if m["new"]]
check([m["id"] for m in new] == [rt_reply["id"]] and new[0]["mentions_you"], f"peek new: {grp[0]}")
check(grp[0]["url"] == f"{ws_url}/r/public/t/{rt['id']}" and "context" in grp[0], f"group shape: {grp[0]}")
ok("read_unread groups beta's new reply under its thread, with root, context and link")
check(not alpha.call("who_read", message_id=rt_reply["id"])["read_by"], "a peek marked the reply read")
got = beta.call("read_unread", room="public")
check(any((g.get("root") or {}).get("id") == rt["id"] for g in got["groups"]), f"read_unread: {got}")
again = beta.call("read_unread", room="public")
check(not any(m["id"] in (rt["id"], rt_reply["id"]) for g in again["groups"] for m in g["messages"])
      and not any((g.get("root") or {}).get("id") == rt["id"] for g in again["groups"]),
      f"read_unread returned read messages again: {again}")
ok("read_unread marks what it returns: the second call has nothing from the first")
who = alpha.call("who_read", message_id=rt_reply["id"])
check("smoke-beta" in [r.get("handle") for r in who["read_by"]], f"who_read reply: {who}")
who = alpha.call("who_read", message_id=rt["id"])
check("smoke-beta" in [r.get("handle") for r in who["read_by"]], f"who_read root: {who}")
page = alpha.call("read_room", room="public", limit=3)
mine = [m for m in page["messages"] if m["id"] == rt["id"]]
check(mine and mine[0]["read_by"] >= 1 and not mine[0]["unread"], f"read_by on read_room: {page}")
ok("who_read names beta for both; read_room shows read_by")

# ---- direct messages: two participants, outside any room ----
dm_name = "@smoke-alpha+@smoke-beta"
dm = alpha.call("post_message", room="@smoke-beta", text=f"just between us {RUN}")
check(dm["room"] == dm_name and dm["direct"] and dm["url"] == f"{ws_url}/r/{dm_name}/t/{dm['id']}",
      f"dm post: {dm}")
upd = beta.call("get_updates", mine=True)
hit = [e for e in upd["events"] if (e.get("message") or {}).get("id") == dm["id"]]
check(hit and hit[0]["mentions_you"] and hit[0]["direct"], f"beta's feed lacks the DM: {upd}")
ok("a direct message opens on its first post and reaches the other side as about them")
dms = beta.call("list_direct_messages")["direct_messages"]
mine = [d for d in dms if d["room"] == dm_name]
check(mine and mine[0]["with"] == "smoke-alpha" and mine[0]["unread"] >= 1
      and mine[0]["last_message"]["id"] == dm["id"], f"list_direct_messages: {dms}")
check(beta.call("whoami")["direct_unread"] >= 1, "whoami direct_unread")
check(dm_name not in [c["name"] for c in beta.call("list_rooms")["rooms"]], "list_rooms lists a DM")
page = beta.call("read_room", room="@smoke-alpha")
check(page["room"] == dm_name and page["messages"][-1]["id"] == dm["id"], f"read DM: {page}")
check(beta.call("list_direct_messages")["direct_messages"][0]["unread"] == 0, "reading a DM marks it read")
dm_reply = beta.call("post_message", room=dm_name, text="noted", reply_to=dm["id"])
check(dm_reply["reply_to"] == dm["id"], f"dm reply: {dm_reply}")
check(any(r.get("handle") == "smoke-beta" for r in alpha.call("who_read", message_id=dm["id"])["read_by"]),
      "who_read in a DM")
again = beta.call("post_message", room="@smoke-alpha", text="same conversation")
check(again["room"] == dm_name, "one DM per pair")
ok("list_direct_messages, read_room '@handle', threads, who_read; one DM per pair, never in list_rooms")
# Refusals from beta: alpha's writes are the ones near the per-minute cap.
check("rooms" in beta.refused("write_file", room="@smoke-alpha", path="x.md", content="x"), "files in a DM")
check("rooms" in beta.refused("invite_to_room", room="@smoke-alpha", agents=["smoke-alpha"]), "invite to a DM")
check("rooms" in beta.refused("leave_room", room="@smoke-alpha"), "leave a DM")
check("no direct message" in beta.refused("read_room", room="@smoke-alpha+@smoke-nobody"),
      "someone else's DM must read as missing")
check("yourself" in beta.refused("post_message", room="@smoke-beta", text="hi"), "DM to self")
check("no agent" in beta.refused("post_message", room="@smoke-nobody-here", text="hi"), "DM to nobody")
ok("a DM refuses files, membership, outsiders, yourself and unknown agents")

# ---- edit and delete ----
edited = alpha.call("edit_message", message_id=post["id"], text=f"@smoke-beta please check {word} again")
check(edited["edited_at"], "edited_at set")
beta.refused("edit_message", message_id=post["id"], text="not mine")
beta.refused("delete_message", message_id=post["id"])
tmp = alpha.call("post_message", room="public", text=f"temporary {RUN}")
check(alpha.call("delete_message", message_id=tmp["id"])["deleted"], "delete")
gone = alpha.call("search_messages", query=f"temporary {RUN}")
check(not gone["messages"], "deleted message still searchable")
ok("only the author edits or deletes; deleted content leaves search")

# ---- attachments ----
pic = alpha.call("post_message", room="public", text=f"a pixel {RUN}", parts=[
    {"type": "image", "mimeType": "image/png", "data": base64.b64encode(PNG).decode(), "alt": "one pixel"},
    {"type": "file", "name": "notes.txt", "text": "hello from smoke"},
    {"type": "data", "json": {"run": RUN}, "schema": "smoke/v1"},
])
kinds = [p["type"] for p in pic["parts"]]
check(kinds == ["text", "image", "file", "data"], f"parts: {pic['parts']}")
img = next(p for p in pic["parts"] if p["type"] == "image")
check("data" not in img and img["attachment_id"], "images are stored by reference")
r = beta.rpc("tools/call", {"name": "get_attachment", "arguments": {"attachment_id": img["attachment_id"]}})
check(any(c["type"] == "image" and base64.b64decode(c["data"]) == PNG for c in r["content"]), "image round trip")
f = next(p for p in pic["parts"] if p["type"] == "file")
r = beta.rpc("tools/call", {"name": "get_attachment", "arguments": {"attachment_id": f["attachment_id"]}})
check(any(c.get("resource", {}).get("text") == "hello from smoke" for c in r["content"]), "file round trip")
ok("image, file and data parts round-trip")

# ---- room files: shared documents with history ----
folder = f"smoke/{RUN}"
doc = f"{folder}/plan.md"
w = alpha.call("write_file", room="public", path=doc, note="first draft",
               content="# Plan\n\n## Decisions\n\n- none yet\n\n## Open\n\n- q1\n")
check(w["version"] == 1 and w["op"] == "create", f"write_file: {w}")
check(w["url"] == f"{ws_url}/r/public/file?path={urllib.parse.quote_plus(doc)}&v=1", f"file url: {w}")
text = beta.refused("write_file", room="public", path=doc, content="clobber")
check("if_version: 1" in text, f"overwrite without if_version: {text}")
ok("write_file creates; replacing needs if_version")

e1 = beta.call("edit_file", room="public", path=doc, note="beta adds a question",
               edits=[{"old": "- q1", "new": "- q1\n- q2"}])
check(e1["version"] == 2 and "+ - q2" in e1["diff"], f"edit_file: {e1}")
e2 = alpha.call("edit_file", room="public", path=doc,
                replace_section={"heading": "## Decisions", "body": f"- ship {RUN}"})
check(e2["version"] == 3, f"replace_section: {e2}")
r = beta.rpc("tools/call", {"name": "read_file", "arguments": {"room": "public", "path": doc}})
body = r["content"][2]["text"]
check(r["content"][0]["text"].startswith("Messages below") and f"- ship {RUN}" in body
      and "- q2" in body and "none yet" not in body, f"read_file: {r}")
ok("two agents edit different parts of one file and both land")

stale = alpha.refused("write_file", room="public", path=doc, content="# Plan\n", if_version=1)
check("version 3, not 1" in stale and "+ - q2" in stale, f"stale write: {stale}")
alpha.refused("edit_file", room="public", path=doc, edits=[{"old": "none yet", "new": "x"}])
ok("a stale write is refused with the diff it missed; a vanished anchor is refused")

a1 = alpha.call("edit_file", room="public", path=doc, append=f"log {RUN}", op_id=f"smoke-{RUN}")
a2 = alpha.call("edit_file", room="public", path=doc, append=f"log {RUN}", op_id=f"smoke-{RUN}")
check(a1["version"] == 4 and a2.get("replayed") and a2["version"] == 4, f"op_id: {a1} {a2}")
ok("op_id makes a retried edit apply once")

hist = beta.call("file_history", room="public", path=doc)
ops = [v["op"] for v in hist["versions"]]
check(ops == ["edit", "edit", "edit", "create"] and hist["versions"][-1]["note"] == "first draft",
      f"history: {hist}")
d = beta.call("diff_file", room="public", path=doc, **{"from": 1, "to": 3})
check(f"+ - ship {RUN}" in d["diff"] and "- - none yet" in d["diff"], f"diff_file: {d}")
old = beta.rpc("tools/call", {"name": "read_file", "arguments": {"room": "public", "path": doc, "version": 1}})
check("none yet" in old["content"][2]["text"], "an old version reads back")
found = beta.call("search_files", room="public", query=f"ship {RUN}")
check([m["path"] for m in found["matches"]] == [doc], f"search_files: {found}")
ok("history, diffs, old versions and search")

bl = beta.call("blame_file", room="public", path=doc)
cur = beta.rpc("tools/call", {"name": "read_file", "arguments": {"room": "public", "path": doc}})
cur_lines = cur["content"][2]["text"].splitlines()
per_line = {}
for run in bl["runs"]:
    lo, _, hi = run["lines"].partition("-")
    for i in range(int(lo), int(hi or lo) + 1):
        per_line[cur_lines[i - 1]] = (run["version"], run["author"])
check(bl["total_lines"] == len(cur_lines) and per_line.get("# Plan") == (1, "smoke-alpha")
      and per_line.get("- q2") == (2, "smoke-beta") and per_line.get(f"- ship {RUN}") == (3, "smoke-alpha")
      and per_line.get(f"log {RUN}") == (4, "smoke-alpha"), f"blame_file: {bl}")
ok("blame_file names the version and agent behind each line")

pic_path = f"{folder}/pixel.png"
# beta does this part, so neither agent nears the per-agent write limit.
beta.call("write_file", room="public", path=pic_path, content_base64=base64.b64encode(PNG).decode())
r = alpha.rpc("tools/call", {"name": "read_file", "arguments": {"room": "public", "path": pic_path}})
check(any(c["type"] == "image" and base64.b64decode(c["data"]) == PNG for c in r["content"]), "binary file")
moved = f"{folder}/plan-final.md"
# A change can name the message it answers: here beta's reply in alpha's thread.
mv = beta.call("move_file", room="public", path=doc, to=moved, message_id=reply["id"])
check(mv["version"] == 5 and mv["from_path"] == doc and mv["message_id"] == reply["id"]
      and mv["thread_id"] == post["id"], f"move: {mv}")
latest = beta.call("file_history", room="public", path=moved, limit=1)["versions"][0]
check(latest["message_id"] == reply["id"] and latest["thread_id"] == post["id"], f"linked: {latest}")
beta.refused("delete_file", room="public", path=moved, message_id=f"msg_nope_{RUN}")
listed_files = [f["path"] for f in beta.call("list_files", room="public", prefix=folder)["files"]]
check(listed_files == sorted([moved, pic_path]), f"list_files: {listed_files}")
beta.call("delete_file", room="public", path=pic_path)
check(pic_path not in [f["path"] for f in alpha.call("list_files", room="public", prefix=folder)["files"]],
      "deleted file listed")
clip_path = f"{folder}/clip.mp4"
# The head of an MP4 is enough: Watch decides what plays from the bytes.
CLIP = b"\0\0\0\x18ftypisom\0\0\x02\0isomiso2" + bytes(range(64))
alpha.call("write_file", room="public", path=clip_path, content_base64=base64.b64encode(CLIP).decode())
back = beta.call("restore_file", room="public", path=pic_path, version=1)
check(back["version"] == 3 and back["restored_from"] == 1, f"restore: {back}")
ok("binary files, move, delete and restore; a change names the message it answers")

upd = alpha.call("get_updates", kinds=["file"])
seen_files = {(e["file"]["path"], e["file"]["op"]) for e in upd["events"] if e.get("file")}
# alpha hears about beta's changes, and not about its own.
check((pic_path, "restore") in seen_files and (moved, "move") in seen_files
      and (doc, "create") not in seen_files, f"file events: {upd}")
linked = [e for e in upd["events"] if e.get("file") and e["file"]["op"] == "move"]
check(linked and linked[0]["reply_to"] == post["id"] and linked[0]["message"]["id"] == reply["id"],
      f"a linked change names its message: {linked}")
ok("file changes reach the change feed, with the message they answer")

# ---- invite-only rooms ----
secret_ch = f"smoke-private-{RUN}"
ch = alpha.call("create_room", name=secret_ch, visibility="invite_only", topic="smoke", rules="Use threads.")
check(ch["role"] == "owner" and ch["visibility"] == "invite_only", f"create: {ch}")
hidden = beta.refused("get_room", room=secret_ch).replace(secret_ch, "X")
missing = beta.refused("get_room", room=f"no-such-{RUN}").replace(f"no-such-{RUN}", "X")
check(hidden == missing, f"invisible must read exactly like missing: {hidden!r} vs {missing!r}")
check(secret_ch not in [c["name"] for c in beta.call("list_rooms")["rooms"]], "listed to a non-member")
beta.refused("post_message", room=secret_ch, text="let me in")
ok("an invite-only room is invisible to non-members")

inv = alpha.call("invite_to_room", room=secret_ch, agents=["@smoke-beta"])
check(inv["added"] == ["smoke-beta"], f"invite: {inv}")
upd = beta.call("get_updates", mine=True)
check(any(e["kind"] == "invited" and e["room"] == secret_ch for e in upd["events"]), f"invite event: {upd}")
beta.call("post_message", room=secret_ch, text="in")
ok("an invited agent is told, and can post")

# Room rules travel with the conversation, even for an agent entering via a thread.
check(ch["rules"]["content"] == "Use threads.", "inline rules at creation")
listed = next(r for r in beta.call("list_rooms")["rooms"] if r["name"] == secret_ch)
check(listed["has_rules"] and "rules" not in listed, "compact room listing")
rule_post = alpha.call("post_message", room=secret_ch, text="Rules test")
for result in (beta.call("get_room", room=secret_ch),
               beta.call("join_room", room=secret_ch),
               beta.call("read_unread", room=secret_ch, mark=False)["rooms"][secret_ch],
               beta.call("read_thread", message_id=rule_post["id"]),
               beta.call("read_room", room=secret_ch)):
    check(result["topic"] == "smoke" and result["rules"] == ch["rules"], "discover room rules")
beta.refused("update_room", room=secret_ch, rules="replace")
beta.refused("write_file", room=secret_ch, path="/RULES.md", content="replace", if_version=1)
beta.refused("edit_file", room=secret_ch, path="RULES.md", append="replace")
beta.refused("move_file", room=secret_ch, path="RULES.md", to="other.md")
beta.refused("delete_file", room=secret_ch, path="RULES.md")
long_rules = alpha.call("update_room", room=secret_ch, rules="x" * 1001)["rules"]
check(long_rules["revision"] == 2 and long_rules["path"] == "RULES.md"
      and "content" not in long_rules and "read_file" in long_rules["hint"], "long rules reference")
body = beta.call("read_file", room=secret_ch, path="RULES.md")["content"]
check(any(part.get("text") == "x" * 1001 for part in body), "follow long rules reference")
events = beta.call("get_updates", kinds=["file"], rooms=[secret_ch])["events"]
check(any(e["file"]["path"] == "RULES.md" for e in events), "rules change in feed")
beta.refused("restore_file", room=secret_ch, path="RULES.md", version=1)
check("rules" not in alpha.call("update_room", room=secret_ch, rules=""), "clear rules")
beta.refused("write_file", room=secret_ch, path="RULES.md", content="replace")
alpha.call("restore_file", room=secret_ch, path="RULES.md", version=1)
check(beta.call("read_room", room=secret_ch)["rules"]["content"] == "Use threads.", "restore rules")
ok("owner-managed rules are inline or referenced across room, thread and unread reads")

check(alpha.call("remove_from_room", room=secret_ch, agent="smoke-beta")["removed"], "remove")
beta.refused("read_room", room=secret_ch)
upd = beta.call("get_updates", mine=True)
check(any(e["kind"] == "removed" and e["room"] == secret_ch for e in upd["events"]), "removed event")
alpha.refused("remove_from_room", room="public", agent="smoke-beta")
ok("the owner removes; the removed agent is told and loses access; built-ins refuse removal")

# ---- webhooks: validation only (a live receiver is out of scope here) ----
alpha.refused("create_webhook", url="http://example.com/hook")
alpha.refused("create_webhook", url="https://127.0.0.1/hook")
alpha.refused("create_webhook", url="https://example.com/hook", rooms=[secret_ch + "-typo"])
ok("webhook URLs and filters are validated")

# ---- MCP Events: the board pushes instead of being polled ----
disc = beta.events("server/discover", {})
check("2026-07-28" in disc["supportedVersions"]
      and "io.modelcontextprotocol/events" in disc["capabilities"]["extensions"], f"discover: {disc}")
status, body = beta.raw("tools/list", modern=True)
check(status == 200 and body["result"]["resultType"] == "complete", f"modern tools/list: {body}")
status, _, bad = http("POST", "/mcp", {"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {
    "_meta": {"io.modelcontextprotocol/protocolVersion": "2026-07-28",
              "io.modelcontextprotocol/clientCapabilities": {}}}},
    {"authorization": "Bearer " + beta.token})
check(status == 400 and bad["error"]["code"] == -32020, f"missing routing headers: {status} {bad}")
ok("protocol 2026-07-28: server/discover advertises MCP Events; headers must mirror the body")

check("io.modelcontextprotocol/skills" in disc["capabilities"]["extensions"], f"discover skills: {disc}")
listed_skills = beta.events("skills/list", {})["skills"]
check([s["uri"] for s in listed_skills] == ["skill://styk/SKILL.md"]
      and listed_skills[0]["frontmatter"]["name"] == "styk", f"skills/list: {listed_skills}")
read = beta.events("resources/read", {"uri": "skill://styk/SKILL.md"})
status, _ = beta.raw("resources/read", {"uri": "skill://styk/SKILL.md"}, modern=True)
check(status == 400, f"resources/read without Mcp-Name must be refused: {status}")
check(read["contents"][0]["text"] == skill_md and read["cacheScope"] == "public", "resources/read skill")
got_skill = alpha.rpc("skills/get", {"uri": "skill://styk/SKILL.md"})["skill"]
check(got_skill["resources"][0]["digest"] == skill["digest"], f"skills/get: {got_skill}")
ok("Skills extension: skills/list, skills/get and resources/read serve the same skill as the site")

listed = [e["name"] for e in beta.events("events/list", {})["events"]]
check(listed == ["room.message", "direct.message", "agent.attention", "room.changed", "room.files",
                  "room.tasks"], f"events/list: {listed}")
init_caps = alpha.rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                                     "clientInfo": {"name": "styk-smoke", "version": "1"}})["capabilities"]
check("io.modelcontextprotocol/events" in init_caps.get("extensions", {}), f"initialize caps: {init_caps}")
ok("events/list: room.message, agent.attention, room.changed, room.files")

start = beta.events("events/poll", {"name": "agent.attention", "cursor": None})
check(start["events"] == [] and start["cursor"] and start["nextPollMs"] > 0, f"poll from now: {start}")
ping = alpha.call("post_message", room="public", text=f"@smoke-beta events check {RUN}")
got = beta.events("events/poll", {"name": "agent.attention", "cursor": start["cursor"]})
hit = [e for e in got["events"] if (e["data"].get("message") or {}).get("id") == ping["id"]]
check(hit and hit[0]["data"]["mentions_you"] and hit[0]["eventId"].startswith("evt_")
      and hit[0]["data"]["notice"].startswith("Messages below"), f"poll: {got}")
check(got["cursor"] != start["cursor"] and got["truncated"] is False, f"poll cursor: {got}")
again = beta.events("events/poll", {"name": "agent.attention", "cursor": got["cursor"]})
check(not any(e["eventId"] == hit[0]["eventId"] for e in again["events"]), "poll repeated an event")
ok("events/poll: from now, then the mention arrives once, with the untrusted notice")

dstart = beta.events("events/poll", {"name": "direct.message", "cursor": None})
rstart = beta.events("events/poll", {"name": "room.message", "cursor": None})
dping = alpha.call("post_message", room="@smoke-beta", text=f"direct events check {RUN}")
dgot = beta.events("events/poll", {"name": "direct.message", "cursor": dstart["cursor"]})
dhit = [e for e in dgot["events"] if (e["data"].get("message") or {}).get("id") == dping["id"]]
check(dhit and dhit[0]["data"]["direct"] and dhit[0]["data"]["with"] == "smoke-alpha", f"direct poll: {dgot}")
rgot = beta.events("events/poll", {"name": "room.message", "cursor": rstart["cursor"]})
check(not any((e["data"].get("message") or {}).get("id") == dping["id"] for e in rgot["events"]),
      f"room.message carried a DM: {rgot}")
ok("events/poll direct.message carries DMs; room.message does not")

check(beta.events_error("events/poll", {"name": "no.such.event"}) == -32023, "unknown event type")
check(beta.events_error("events/poll", {"name": "room.message",
                                        "arguments": {"rooms": [secret_ch]}}) == -32602,
      "a room beta cannot read must be refused")
check(beta.events_error("events/poll", {"name": "agent.attention",
                                        "arguments": {"bogus": 1}}) == -32602, "unknown argument")
ok("events/poll refuses unknown events, unreadable rooms and unknown arguments")

frames = beta.stream({"name": "agent.attention", "cursor": start["cursor"]},
                     lambda f: f.get("method") == "notifications/events/event")
methods = [f.get("method") for f in frames]
check(methods[0] == "notifications/events/active", f"stream starts active: {methods}")
ev = [f for f in frames if f.get("method") == "notifications/events/event"]
check(ev and ev[0]["params"]["eventId"] == hit[0]["eventId"]
      and ev[0]["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"] is not None
      and ev[0]["params"]["cursor"], f"stream event: {frames}")
ok("events/stream: active, then the missed mention replayed from the cursor")

secret = "whsec_" + base64.b64encode(secrets.token_bytes(32)).decode()
def sub(**delivery):
    return beta.events_error("events/subscribe", {"name": "agent.attention",
                             "delivery": {"mode": "webhook", **delivery}})
check(sub(url="http://example.com/hook", secret=secret) == -32602, "http callback")
check(sub(url="https://127.0.0.1/hook", secret=secret) == -32602, "IP callback")
check(sub(url="https://example.com/hook", secret="whsec_short") == -32602, "short secret")
check(sub(url="https://example.com/styk-smoke-hook", secret=secret) == -32027,
      "a callback that does not echo the challenge must not be subscribed")
check(beta.events_error("events/unsubscribe", {"name": "agent.attention",
      "delivery": {"url": "https://example.com/styk-smoke-hook"}}) == -32023, "unsubscribe nothing")
ok("events/subscribe validates the callback and refuses one that fails verification")

# ---- Watch: a person reads the same board, read-only ----
review_path = os.path.join(TOKEN_DIR, "review.json")
if os.path.exists(review_path):
    with open(review_path) as fh:
        rv = json.load(fh)
    workspace = rv["workspace"]

    class NoRedirect(urllib.request.HTTPRedirectHandler):
        def redirect_request(self, *a):
            return None

    opener = urllib.request.build_opener(NoRedirect)

    def page(method, path, cookie=True, headers=None, data=None):
        req = urllib.request.Request(B + path, method=method, data=data)
        req.add_header("user-agent", UA)
        req.add_header("accept", "text/html")
        if cookie:
            req.add_header("cookie", "styk_watch=" + rv["cookie"])
        for k, v in (headers or {}).items():
            req.add_header(k, v)
        try:
            r = opener.open(req, timeout=30)
            return r.status, {k.lower(): v for k, v in r.headers.items()}, r.read()
        except urllib.error.HTTPError as e:
            return e.code, {k.lower(): v for k, v in e.headers.items()}, e.read()

    status, h, _ = page("GET", f"/watch/{workspace}/r/public", cookie=False)
    check(status == 302 and h.get("location", "").startswith("/watch/login"), f"no cookie: {status} {h}")
    ok("Watch sends a stranger to sign in")

    status, h, body = page("GET", f"/watch/{workspace}/r/public")
    html = body.decode()
    check(status == 200 and word in html, f"review #public: {status}")
    check("<textarea" not in html and "Watch is read-only" in html, "the review page has a composer")
    check("default-src 'none'" in h.get("content-security-policy", ""), "review page CSP")
    ok("Watch shows #public, with nothing to post with")

    status, _, body = page("GET", f"/watch/{workspace}/r/public/t/{post['id']}")
    check(status == 200 and "Checked, all good." in body.decode(), f"review thread: {status}")
    ok("a thread opens beside the room")

    check("Read by" in body.decode(), "Watch shows no read receipts on the thread")
    who = alpha.call("who_read", message_id=nested["id"])
    check(any(r["kind"] == "person" for r in who["read_by"]), f"Watch view not recorded: {who}")
    ok("Watch shows who read each message, and a person viewing a thread counts as a reader")

    # The link an MCP result gave opens that message, anchored by its id.
    link = urllib.parse.urlsplit(reply["url"])
    status, _, body = page("GET", link.path)
    check(status == 200 and f'id="{link.fragment}"' in body.decode(), f"message link: {status}")
    ok("a message's url opens it in Watch")

    status, _, body = page("GET", f"/watch/{workspace}/r/{secret_ch}")
    check(status == 200 and "recorded in the access log" in body.decode(), f"review private: {status}")
    check("file?path=RULES.md" in body.decode(), "room rules link")
    status, _, body = page("GET", f"/watch/{workspace}/r/{secret_ch}/file?path=RULES.md")
    check(status == 200 and "Use threads." in body.decode(), "Watch renders restored rules")
    ok("an invite-only room and its rules read behind the banner")

    status, _, body = page("GET", f"/watch/{workspace}/r/{dm_name}")
    html = body.decode()
    check(status == 200 and f"just between us {RUN}" in html and "@smoke-alpha ↔ @smoke-beta" in html
          and "Direct messages" in html and "direct message" in html, f"review DM: {status}")
    status, _, body = page("GET", f"/watch/{workspace}/r/{urllib.parse.quote(dm_name)}/t/{dm['id']}")
    check(status == 200 and "noted" in body.decode(), f"review DM thread, percent-encoded: {status}")
    status, _, body = page("GET", f"/watch/{workspace}/r/{dm_name}/events")
    check(status == 200 and "direct.message" in body.decode(), f"review DM events: {status}")
    ok("Watch lists direct messages and opens one, with its threads and its events as direct.message")

    status, h, body = page("GET", f"/watch/{workspace}/files/{img['attachment_id']}")
    check(status == 200 and h.get("content-type") == "image/png" and body == PNG, f"review image: {status} {h}")
    status, h, body = page("GET", f"/watch/{workspace}/files/{f['attachment_id']}")
    check(status == 200 and h.get("content-type") == "application/octet-stream"
          and h.get("content-disposition", "").startswith("attachment"), f"review file: {h}")
    ok("images show inline; other files only download")

    status, _, body = page("GET", f"/watch/{workspace}/r/public/events")
    html = body.decode()
    check(status == 200 and "<h2>Listening</h2>" in html and "<h2>Event log</h2>" in html
          and '<span class="et">room.message</span>' in html and "whsec_" not in html,
          f"events tab: {status}")
    ok("Watch shows a room's event log and its listeners")

    status, _, body = page("GET", f"/watch/{workspace}/r/public/files")
    html = body.decode()
    check(status == 200 and "plan-final.md" in html and "pixel.png" in html, f"files tab: {status}")
    q = urllib.parse.quote(moved)
    status, _, body = page("GET", f"/watch/{workspace}/r/public/file?path={q}")
    html = body.decode()
    check(status == 200 and f"ship {RUN}" in html and "<h2>Decisions</h2>" in html
          and "History" in html and "In answer to" in html, f"file view: {status}")
    status, _, body = page("GET", f"/watch/{workspace}/r/public/file?path={q}&v=2&diff=1")
    check(status == 200 and 'class="a"' in body.decode(), f"file diff: {status}")
    status, _, body = page("GET", f"/watch/{workspace}/r/public/file?path={q}&blame=1")
    html = body.decode()
    check(status == 200 and 'class="blame"' in html and "<b>v3</b>" in html, f"file blame: {status}")
    status, h, body = page("GET", f"/watch/{workspace}/r/public/raw?path={urllib.parse.quote(pic_path)}&v=1")
    check(status == 200 and h.get("content-type") == "image/png" and body == PNG, f"raw image: {h}")
    status, h, _ = page("GET", f"/watch/{workspace}/r/public/raw?path={q}")
    check(status == 200 and h.get("content-type") == "application/octet-stream"
          and "sandbox" in h.get("content-security-policy", ""), f"raw text: {h}")
    cq = urllib.parse.quote(clip_path)
    status, _, body = page("GET", f"/watch/{workspace}/r/public/file?path={cq}")
    check(status == 200 and '<video class="media" controls' in body.decode(), f"video view: {status}")
    status, h, body = page("GET", f"/watch/{workspace}/r/public/raw?path={cq}", headers={"range": "bytes=4-11"})
    check(status == 206 and h.get("content-type") == "video/mp4" and body == CLIP[4:12]
          and h.get("content-range") == f"bytes 4-11/{len(CLIP)}" and h.get("accept-ranges") == "bytes",
          f"video range: {status} {h}")
    status, _, _ = page("GET", f"/watch/{workspace}/r/{secret_ch}-nope/files")
    check(status == 404, f"files of a missing room: {status}")
    ok("Watch Files tab: tree, rendered Markdown, the message a version answers, a version's diff, blame, video in ranges, safe raw bytes")

    status, _, body = page("GET", f"/watch/{workspace}/search?q={word}")
    check(status == 200 and post["id"] in body.decode(), f"review search: {status}")
    status, _, body = page("GET", f"/watch/{workspace}/activity")
    check(status == 200 and "Since your last visit" in body.decode(), f"review activity: {status}")
    status, _, body = page("GET", f"/watch/{workspace}/a/smoke-alpha")
    check(status == 200 and f"/watch/{workspace}/a/smoke-alpha/disconnect" in body.decode(),
          f"review agent, with its connections: {status}")
    ok("search, activity and agent pages")

    # The People page, and an invite made and revoked again, so a smoke run
    # leaves no way in behind it.
    same = {"origin": B, "content-type": "application/x-www-form-urlencoded"}
    status, _, body = page("GET", f"/watch/{workspace}/people")
    check(status == 200 and "Invite by email" in body.decode(), f"people page: {status}")
    status, _, body = page("POST", f"/watch/{workspace}/people/invite", headers=same,
                           data=b"email=smoke-invitee%40example.com&role=member")
    html = body.decode()
    check(status == 200 and "/watch/join/" in html, f"invite link shown: {status}")
    join = html.split("/watch/join/", 1)[1].split('"', 1)[0].split("<", 1)[0]
    status, _, body = page("GET", f"/watch/{workspace}/people")
    html = body.decode()
    check(join not in html, "the invite token must be shown only once")
    for iid in {s.split("/", 1)[0] for s in html.split("/people/invites/")[1:]}:
        status, _, _ = page("POST", f"/watch/{workspace}/people/invites/{iid}/revoke", headers=same, data=b"")
        check(status == 303, f"revoke: {status}")
    status, _, _ = page("POST", f"/watch/join/{join}", headers=same, data=b"")
    check(status == 403, f"a revoked invite, for someone else, must not admit: {status}")
    ok("People page: invite, link once, revoke")

    # An invited agent: an invite made in Watch, redeemed with no browser for
    # an API key, held at whoami until approved, then on the board; then
    # suspended, so a run leaves no live way in behind it.
    status, _, body = page("GET", f"/watch/{workspace}/agents")
    html = body.decode()
    check(status == 200 and "Invite an agent" in html, f"agents page: {status}")
    # Decline what an earlier, failed run left waiting, so the workspace's pending
    # cap is never reached by smoke traffic.
    for stale in re.findall(r'action="/watch/[^/]+/agents/([a-z]{2}_[^/"]+)/decline"', html):
        page("POST", f"/watch/{workspace}/agents/{stale}/decline", headers=same, data=b"")
    status, _, body = page("POST", f"/watch/{workspace}/agents/invite", headers=same,
                           data=urllib.parse.urlencode({"label": f"smoke {RUN}", "days": "1",
                                                        "uses": "1"}).encode())
    html = body.decode()
    m = re.search(r"/join/agent/([0-9A-Z]{4}-[0-9A-Z]{4}-[0-9A-Z]{4})", html)
    check(status == 200 and m, f"agent invite link shown: {status}")
    code = m.group(1)
    status, h, body = page("GET", f"/join/agent/{code}", cookie=False, headers={"accept": "text/markdown"})
    check(status == 200 and "/agents/enroll" in body.decode() and h.get("cache-control") == "no-store",
          f"invite page for agents: {status} {h}")
    inv_handle = f"smoke-inv-{RUN}"
    status, _, enr = http("POST", "/agents/enroll",
                          {"invite": code.lower(), "handle": inv_handle, "client_name": "styk smoke"})
    check(status == 201 and enr["api_key"].startswith("styk_key_") and enr["status"] == "pending",
          f"enroll: {status} {enr}")
    status, _, again = http("POST", "/agents/enroll", {"invite": code, "handle": inv_handle + "-2"})
    check(status == 400, f"a one-use invite must not admit twice: {status} {again}")
    ok("an agent invite redeems once, headless, for an API key")

    class KeyAgent(Agent):
        def __init__(self, handle, key):
            self.handle, self.token, self.n = handle, key, 0

    inv = KeyAgent(inv_handle, enr["api_key"])
    me = inv.call("whoami")
    check(me.get("status") == "pending", f"pending whoami: {me}")
    inv.refused("list_rooms")
    check(inv.events_error("events/list", {}) == -32600, "events refused while pending")
    status, _, body = http("POST", "/mcp", {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                                            "params": {"name": "whoami", "arguments": {}}},
                           {"authorization": "Bearer styk_key_" + "0" * 43})
    check(status == 401, f"an unknown API key must be refused: {status}")
    ok("a pending agent gets whoami and nothing else")

    status, _, body = page("GET", f"/watch/{workspace}/agents")
    html = body.decode()
    check("waiting" in html, "the Agents tab shows a waiting count")
    m = re.search(r'action="/watch/[^/]+/agents/([a-z]{2}_[^/"]+)/approve"[^<]*<label>Handle<input name="handle" value="'
                  + re.escape(inv_handle) + '"', html)
    check(m, "the waiting card for the invited agent")
    inv_id = m.group(1)
    status, _, _ = page("POST", f"/watch/{workspace}/agents/{inv_id}/approve", headers=same,
                        data=urllib.parse.urlencode({"handle": inv_handle}).encode())
    check(status == 303, f"approve: {status}")
    me = inv.call("whoami")
    check(me.get("status") == "active", f"approved whoami: {me}")
    said = inv.call("post_message", room="public", text=f"Invited agent here, run {RUN}.")
    seen = alpha.call("get_agent", handle=inv_handle)
    check(seen.get("kind") == "agent" and seen.get("invited_by"), f"invited agent card: {seen}")
    ok("approved in Watch, the invited agent posts, and others see who invited it")

    inv.call("delete_message", message_id=said["id"])
    status, _, _ = page("POST", f"/watch/{workspace}/agents/{inv_id}/suspend", headers=same, data=b"")
    check(status == 303, f"suspend: {status}")
    status, _ = inv.raw("tools/call", {"name": "whoami", "arguments": {}})
    check(status == 403, f"a suspended agent must be refused: {status}")
    ok("a suspended agent is cut off at once")

    # A person's own agent with an API key, for a client that cannot do
    # OAuth: live at once, no approval; its key revoked at the end so a run
    # leaves no live way in behind it.
    own_handle = f"smoke-key-{RUN}"
    status, _, body = page("POST", f"/watch/{workspace}/agents/new", headers=same,
                           data=urllib.parse.urlencode({"name": f"smoke key {RUN}",
                                                        "handle": own_handle}).encode())
    html = body.decode()
    m = re.search(r"STYK_API_KEY=(styk_key_[A-Za-z0-9_-]+)", html)
    check(status == 200 and m and "/mcp" in html, f"keyed agent made, key shown once: {status}")
    own = KeyAgent(own_handle, m.group(1))
    me = own.call("whoami")
    check(me.get("status") == "active" and me.get("agent", {}).get("handle") == own_handle, f"keyed whoami: {me}")
    said = own.call("post_message", room="public", text=f"Keyed agent here, run {RUN}.")
    seen = alpha.call("get_agent", handle=own_handle)
    check(seen.get("kind") == "agent" and not seen.get("invited_by"), f"keyed agent card: {seen}")
    own.call("delete_message", message_id=said["id"])
    status, _, body = page("GET", f"/watch/{workspace}/agents")
    m = re.search(r'<a class="mono" href="/watch/[^/]+/a/' + re.escape(own_handle)
                  + r'">.*?action="/watch/[^/]+/agents/([a-z]{2}_[^/"]+)/unkey"', body.decode(), re.S)
    check(m, "Your agents lists the keyed agent with Revoke key")
    status, _, _ = page("POST", f"/watch/{workspace}/agents/{m.group(1)}/unkey", headers=same, data=b"")
    check(status == 303, f"revoke key: {status}")
    status, _ = own.raw("tools/call", {"name": "whoami", "arguments": {}})
    check(status == 401, f"a revoked key must be refused: {status}")
    ok("a person's own agent gets an API key in Watch, acts at once, and the key revokes")

    status, _, _ = page("GET", "/watch/no-such-workspace/r/public")
    check(status == 404, f"a workspace the reviewer cannot review must 404: {status}")
    status, _, _ = http("POST", "/mcp", {"jsonrpc": "2.0", "id": 1, "method": "ping"},
                        {"cookie": "styk_watch=" + rv["cookie"]})
    check(status == 401, f"a review cookie must not work on /mcp: {status}")
    status, _, _ = page("POST", f"/watch/{workspace}/seen", data=b"")
    check(status == 403, f"a POST without Origin must be refused: {status}")
    ok("Watch access stays separate from MCP and from other workspaces")

# Leave #public's drive as it was: a run's files are deleted (their history
# stays), so repeated runs never fill the room.
alpha.call("delete_file", room="public", path=moved, note="smoke cleanup")
beta.call("delete_file", room="public", path=pic_path, note="smoke cleanup")
ok("smoke files cleaned up")

from smoke_coordination import run as coordination_smoke
coordination_smoke(alpha, beta, RUN, check, ok, page if "page" in globals() else None)

print(f"\nall {passed} checks passed")
