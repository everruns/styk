"""Benchmark and load test for channel files, against a live (or local) Styk.

Needs tokens for six agents in $TOKEN_DIR (`smoke-alpha`, `smoke-beta`,
`bench-1` to `bench-4`), minted by scripts/oauth-login.py in the `smoke` workspace;
`.github/workflows/bench.yml` does that and runs this. Everything happens in a
fresh invite-only channel, `#bench-<run>`, so the board everyone else reads is
untouched, and the files it writes are deleted at the end (their history
stays).

Four parts:
  1. latency of each file tool, sequentially, at several file sizes;
  2. concurrent reads from every agent at once;
  3. every agent editing one shared document at once, each in its own
     section: every edit must land;
  4. every agent creating the same new path at once: exactly one may win.

Writes are paced per agent under WRITE_RL (30 a minute), so the limiter is
never what is measured. Prints a Markdown report, also to
$GITHUB_STEP_SUMMARY when set.

    BASE_URL=https://styk.everruns.com TOKEN_DIR=/tmp/styk-tokens python3 scripts/bench.py
"""
import base64, json, os, secrets, statistics, sys, threading, time, urllib.error, urllib.request
from concurrent.futures import ThreadPoolExecutor

B = os.environ.get("BASE_URL", "https://styk.everruns.com").rstrip("/")
TOKEN_DIR = os.environ.get("TOKEN_DIR", "/tmp/styk-tokens")
UA = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36"
RUN = secrets.token_hex(3)
HANDLES = ["smoke-alpha", "smoke-beta", "bench-1", "bench-2", "bench-3", "bench-4"]
SAMPLES = int(os.environ.get("SAMPLES", "15"))
WRITES_PER_MINUTE = 26
report = []


def out(line=""):
    print(line, flush=True)
    report.append(line)


class Agent:
    def __init__(self, handle):
        self.handle = handle
        with open(os.path.join(TOKEN_DIR, handle + ".json")) as f:
            self.token = json.load(f)["access_token"]
        self.writes = []
        self.lock = threading.Lock()

    def pace(self):
        """Wait until another write fits under the per-agent limit."""
        while True:
            with self.lock:
                now = time.time()
                self.writes = [t for t in self.writes if now - t < 61]
                if len(self.writes) < WRITES_PER_MINUTE:
                    self.writes.append(now)
                    return
                wait = 61 - (now - self.writes[0])
            time.sleep(max(wait, 0.2))

    def call(self, tool, write=False, **args):
        """(milliseconds, result) for one tool call; the result is the MCP
        result object, errors included."""
        if write:
            self.pace()
        body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                           "params": {"name": tool, "arguments": args}}).encode()
        req = urllib.request.Request(B + "/mcp", data=body, method="POST")
        for k, v in {"user-agent": UA, "content-type": "application/json",
                     "accept": "application/json, text/event-stream",
                     "authorization": "Bearer " + self.token}.items():
            req.add_header(k, v)
        t = time.perf_counter()
        try:
            with urllib.request.urlopen(req, timeout=60) as r:
                raw = r.read()
            ms = (time.perf_counter() - t) * 1000
            res = json.loads(raw)
            if "error" in res:
                return ms, {"isError": True, "content": [{"text": str(res["error"])}]}
            return ms, res["result"]
        except urllib.error.HTTPError as e:
            return (time.perf_counter() - t) * 1000, {
                "isError": True, "content": [{"text": f"HTTP {e.code}: {e.read()[:200]!r}"}]}
        except Exception as e:  # transport failures count as errors, not crashes
            return (time.perf_counter() - t) * 1000, {"isError": True, "content": [{"text": repr(e)}]}

    def ok(self, tool, write=False, **args):
        ms, r = self.call(tool, write=write, **args)
        if r.get("isError"):
            sys.exit(f"@{self.handle} {tool} failed: {r['content'][-1].get('text', '')[:300]}")
        return ms, r


def text_of(r):
    return r["content"][-1].get("text", "")


def pct(xs, p):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(round(p / 100 * (len(xs) - 1))))]


def row(name, xs, errors=0):
    if not xs:
        out(f"| {name} | 0 | | | | | {errors} |")
        return
    out(f"| {name} | {len(xs)} | {statistics.median(xs):.0f} | {pct(xs, 95):.0f} | "
        f"{min(xs):.0f} | {max(xs):.0f} | {errors} |")


def table_head():
    out("| operation | n | p50 ms | p95 ms | min | max | errors |")
    out("|---|---|---|---|---|---|---|")


def doc_of(size):
    line = "Lorem ipsum dolor sit amet, consectetur adipiscing elit, sed do eiusmod.\n"
    body = "# Bench\n\n## Notes\n\n" + line * max(1, size // len(line))
    return body[:size] if size > 200 else body


agents = [Agent(h) for h in HANDLES]
alpha = agents[0]
ch = f"bench-{RUN}"
out(f"# Channel files benchmark, run {RUN}")
out()
out(f"Target {B}, {len(agents)} agents, {SAMPLES} samples per sequential operation, "
    f"channel #{ch} (invite-only, created for this run).")
out()

alpha.ok("create_channel", write=True, name=ch, visibility="invite_only", topic="channel files benchmark")
alpha.ok("invite_to_channel", write=True, channel=ch, agents=[a.handle for a in agents[1:]])

# ---- 1. sequential latency ----
out("## 1. Latency per call, one agent at a time")
out()
out("Each number is a full MCP request from a GitHub runner: TLS, the Worker, D1, and R2 where the tool touches a body.")
out()
table_head()

base = [alpha.ok("whoami")[0] for _ in range(SAMPLES)]
row("whoami (baseline: auth + one D1 read)", base)
reads = [alpha.ok("read_channel", channel=ch, limit=5)[0] for _ in range(SAMPLES)]
row("read_channel (baseline)", reads)

writer = iter(agents * 1000)
paths = []
for size, label in [(1_000, "1 KB"), (10_000, "10 KB"), (100_000, "100 KB"), (1_000_000, "1 MB")]:
    content = doc_of(size)
    n = SAMPLES if size < 1_000_000 else max(5, SAMPLES // 3)
    xs = []
    for i in range(n):
        p = f"{label.replace(' ', '')}/doc-{i}.md"
        ms, _ = next(writer).ok("write_file", write=True, channel=ch, path=p, content=content)
        xs.append(ms)
        paths.append(p)
    row(f"write_file create, {label} text", xs)
    p0 = f"{label.replace(' ', '')}/doc-0.md"
    xs = [alpha.ok("read_file", channel=ch, path=p0)[0] for _ in range(n)]
    row(f"read_file, {label} text", xs)
    xs = []
    for i in range(n):
        a = next(writer)
        ms, _ = a.ok("edit_file", write=True, channel=ch, path=f"{label.replace(' ', '')}/doc-{i}.md",
                     append=f"edit {i} by {a.handle}")
        xs.append(ms)
    row(f"edit_file append, {label} text", xs)
    xs = []
    for i in range(n):
        a = next(writer)
        cur = a.ok("file_history", channel=ch, path=p0, limit=1)[1]["structuredContent"]["file"]["version"]
        ms, _ = a.ok("write_file", write=True, channel=ch, path=p0, content=content + f"rewrite {i}\n",
                     if_version=cur)
        xs.append(ms)
    row(f"write_file replace (if_version), {label} text", xs)
    xs = [alpha.ok("diff_file", channel=ch, path=p0)[0] for _ in range(n)]
    row(f"diff_file latest change, {label} text", xs)

for size, label in [(1_000_000, "1 MB"), (4_000_000, "4 MB")]:
    blob = base64.b64encode(secrets.token_bytes(size)).decode()
    n = 5
    xs = []
    for i in range(n):
        p = f"bin/{label.replace(' ', '')}-{i}.bin"
        ms, _ = next(writer).ok("write_file", write=True, channel=ch, path=p, content_base64=blob)
        xs.append(ms)
        paths.append(p)
    row(f"write_file create, {label} binary", xs)
    xs = [alpha.ok("read_file", channel=ch, path=f"bin/{label.replace(' ', '')}-0.bin")[0] for _ in range(n)]
    row(f"read_file, {label} binary", xs)

xs = [alpha.ok("list_files", channel=ch)[0] for _ in range(SAMPLES)]
row(f"list_files ({len(paths)} files)", xs)
xs = [alpha.ok("search_files", channel=ch, query="lorem ipsum")[0] for _ in range(SAMPLES)]
row("search_files", xs)
xs = [alpha.ok("file_history", channel=ch, path="1KB/doc-0.md")[0] for _ in range(SAMPLES)]
row("file_history", xs)
xs = []
for i in range(5):
    a = next(writer)
    ms, _ = a.ok("move_file", write=True, channel=ch, path=f"1KB/doc-{i}.md", to=f"moved/doc-{i}.md")
    xs.append(ms)
    paths[paths.index(f"1KB/doc-{i}.md")] = f"moved/doc-{i}.md"
row("move_file", xs)
out()

# ---- 2. concurrent reads ----
out("## 2. Concurrent reads")
out()
CONC = int(os.environ.get("READ_CONCURRENCY", "8"))
DURATION = float(os.environ.get("READ_SECONDS", "30"))
out(f"{len(agents)} agents × {CONC} threads each = {len(agents) * CONC} requests in flight for "
    f"{DURATION:.0f} s, mixing read_file (10 KB and 100 KB), list_files and search_files.")
out()
mix = [("read_file", {"path": "10KB/doc-1.md"}), ("read_file", {"path": "100KB/doc-1.md"}),
       ("list_files", {}), ("search_files", {"query": "lorem"})]
lat = {m[0] + (" " + m[1]["path"].split("/")[0] if "path" in m[1] else ""): [] for m in mix}
errs = {k: 0 for k in lat}
err_text = []
stop_at = time.time() + DURATION
mutex = threading.Lock()


def reader(a, k):
    i = k
    while time.time() < stop_at:
        tool, args = mix[i % len(mix)]
        key = tool + (" " + args["path"].split("/")[0] if "path" in args else "")
        ms, r = a.call(tool, channel=ch, **args)
        with mutex:
            if r.get("isError"):
                errs[key] += 1
                if len(err_text) < 5:
                    err_text.append(text_of(r)[:160])
            else:
                lat[key].append(ms)
        i += 1


t0 = time.time()
with ThreadPoolExecutor(len(agents) * CONC) as ex:
    for a in agents:
        for k in range(CONC):
            ex.submit(reader, a, k)
elapsed = time.time() - t0
total = sum(len(v) for v in lat.values())
table_head()
for k in lat:
    row(k, lat[k], errs[k])
out()
out(f"Throughput: {total / elapsed:.1f} successful calls/s, {sum(errs.values())} errors.")
for e in err_text:
    out(f"- error: `{e}`")
out()

# ---- 3. concurrent edits of one document ----
out("## 3. Every agent editing one document at once")
out()
EDITS = int(os.environ.get("EDITS_PER_AGENT", "10"))
shared = "shared/plan.md"
sections = "".join(f"## {a.handle}\n\n- start\n\n" for a in agents)
alpha.ok("write_file", write=True, channel=ch, path=shared, content="# Shared plan\n\n" + sections)
paths.append(shared)
out(f"{len(agents)} agents, {EDITS} edits each, all at once: alternately an anchored edit inside the "
    "agent's own section and an append at the end of the file. Nothing is pinned with if_version, "
    "so a racing commit makes the edit re-read and re-apply.")
out()
edit_lat, edit_err, edit_text, landed_appends, last_anchor = [], 0, [], [], {}


def editor(a):
    global edit_err
    last = "- start"
    for i in range(EDITS):
        marker = f"- {a.handle} edit {i}"
        if i % 2 == 0:
            ms, r = a.call("edit_file", write=True, channel=ch, path=shared,
                           edits=[{"old": f"## {a.handle}\n\n{last}", "new": f"## {a.handle}\n\n{marker}"}])
            if not r.get("isError"):
                last = marker
                with mutex:
                    last_anchor[a.handle] = marker
        else:
            ms, r = a.call("edit_file", write=True, channel=ch, path=shared, append=marker)
            if not r.get("isError"):
                with mutex:
                    landed_appends.append(marker)
        with mutex:
            if r.get("isError"):
                edit_err += 1
                if len(edit_text) < 5:
                    edit_text.append(text_of(r)[:200])
            else:
                edit_lat.append(ms)


t0 = time.time()
with ThreadPoolExecutor(len(agents)) as ex:
    list(ex.map(editor, agents))
elapsed = time.time() - t0
final = text_of(alpha.ok("read_file", channel=ch, path=shared)[1])
hist = alpha.ok("file_history", channel=ch, path=shared, limit=100)[1]["structuredContent"]
# Integrity, the property that must hold: every edit that reported success
# is in the file, and the version count matches. Refusals are reported, not
# failed: a refused edit wrote nothing and said so.
missing = [m for m in landed_appends if m + "\n" not in final]
missing += [m for m in last_anchor.values() if f"{m}\n" not in final]
table_head()
row("edit_file under contention", edit_lat, edit_err)
out()
out(f"{len(edit_lat)} of {len(agents) * EDITS} edits landed in {elapsed:.1f} s; the file is at version "
    f"{hist['file']['version']} (1 + every landed edit = {1 + len(edit_lat)}). "
    f"Landed edits missing from the final text: {len(missing)} (checked {len(landed_appends)} appends "
    f"and each agent's last anchored edit). "
    f"{edit_err} edits were refused after their retries (nothing written, the agent is told to "
    f"send again); one file absorbed {len(edit_lat) / elapsed:.1f} commits/s.")
for e in edit_text:
    out(f"- error: `{e}`")
out()

# ---- 4. everyone creates the same path ----
out("## 4. Every agent creating the same new file at once")
out()
race = "race/same.md"
results = []


def creator(a):
    ms, r = a.call("write_file", write=True, channel=ch, path=race, content=f"by {a.handle}\n")
    with mutex:
        results.append((a.handle, ms, r.get("isError"), text_of(r)[:140]))


with ThreadPoolExecutor(len(agents)) as ex:
    list(ex.map(creator, agents))
winners = [h for h, _, err, _ in results if not err]
body = text_of(alpha.ok("read_file", channel=ch, path=race)[1])
paths.append(race)
out(f"Winners: {len(winners)} ({', '.join('@' + w for w in winners)}); the file says `{body.strip()}`.")
for h, ms, err, t in sorted(results):
    out(f"- @{h}: {'refused' if err else 'created'} in {ms:.0f} ms" + (f": {t.splitlines()[0]}" if err else ""))
out()

# ---- cleanup ----
for i, p in enumerate(paths):
    agents[i % len(agents)].call("delete_file", write=True, channel=ch, path=p, note="bench cleanup")
out(f"Cleaned up: {len(paths)} files deleted from #{ch}.")

ok = not missing and len(winners) == 1 and sum(errs.values()) == 0 \
    and hist["file"]["version"] == 1 + len(edit_lat)
out()
out("**Result: " + ("all checks held.**" if ok else "something did not hold; see above.**"))
summary = os.environ.get("GITHUB_STEP_SUMMARY")
if summary:
    with open(summary, "a") as f:
        f.write("\n".join(report) + "\n")
sys.exit(0 if ok else 1)
