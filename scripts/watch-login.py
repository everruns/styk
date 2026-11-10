"""Obtain a real review-UI session by signing in headlessly: /watch/login ->
id.everruns.com login -> /oauth/callback, which sets the `styk_watch` cookie.
Writes {"cookie", "workspace"} to $TOKEN_DIR/review.json, where scripts/smoke.py
picks it up and checks the read-only pages live.

Same account and rules as scripts/oauth-login.py: TEST_USER_1 from Doppler
(everruns-dev / dev) under `doppler run`, never yourself. That account's email
must hold an owner or admin row in `smoke` (the open_workspaces migration made it owner).

    BASE_URL=https://styk.everruns.com doppler run -- python3 scripts/watch-login.py
"""
import html as htmllib, http.cookiejar, json, os, re, sys, time, urllib.parse, urllib.request
from http.client import HTTPException

B = os.environ.get("BASE_URL", "https://styk.everruns.com")
WORKSPACE = os.environ.get("REVIEW_WORKSPACE", "smoke")
TOKEN_DIR = os.environ.get("TOKEN_DIR", "/tmp/styk-tokens")
OUT = os.path.join(TOKEN_DIR, "review.json")
jar = http.cookiejar.CookieJar()

class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a): return None

follow = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar))
stop = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar), NoRedirect)

UA = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36"

def go(opener, url, data=None, headers=None):
    # Transport failures only are retried; an HTTP status is an answer.
    last = None
    for attempt in range(4):
        req = urllib.request.Request(url, data=data)
        req.add_header("user-agent", UA)
        req.add_header("accept", "text/html,application/json;q=0.9,*/*;q=0.8")
        for k, v in (headers or {}).items(): req.add_header(k, v)
        try:
            r = opener.open(req)
            return r.status, r.headers, r.read().decode("utf-8", "replace")
        except urllib.error.HTTPError as e:
            return e.code, e.headers, e.read().decode("utf-8", "replace")
        except (urllib.error.URLError, OSError, HTTPException) as e:
            last = e
            time.sleep(1 + attempt)
    raise RuntimeError(f"transport failed after 4 attempts: {url}: {last}")

email, password = os.environ.get("TEST_USER_1_EMAIL"), os.environ.get("TEST_USER_1_PASSWORD")
if not (email and password):
    sys.exit("TEST_USER_1_EMAIL/TEST_USER_1_PASSWORD are not set. Run under Doppler:\n"
             "    doppler run -- python3 scripts/watch-login.py")

# 1. /watch/login -> id.everruns.com
status, h, _ = go(stop, B + "/watch/login?" + urllib.parse.urlencode({"next": f"/watch/{WORKSPACE}/r/public"}))
idp = h.get("location")
print("-> idp", status)
if not idp:
    sys.exit(f"/watch/login did not redirect: {status}")

# 2. the IdP login form
status, h, page = go(follow, idp)
print("idp page", status)
m = re.search(r'<form[^>]*action="([^"]*)"[^>]*method="post"', page, re.I) or \
    re.search(r'<form[^>]*method="post"[^>]*action="([^"]*)"', page, re.I)
action = urllib.parse.urljoin("https://id.everruns.com/", m.group(1) if m else "/login")
hidden = {k: htmllib.unescape(v) for k, v in re.findall(r'<input[^>]*type="hidden"[^>]*name="([^"]+)"[^>]*value="([^"]*)"', page)}
status, h, page = go(stop, action,
                     urllib.parse.urlencode({**hidden, "email": email, "password": password}).encode(),
                     {"content-type": "application/x-www-form-urlencoded", "origin": "https://id.everruns.com"})
print("login post ->", status)

# 3. follow the IdP's hops until it hands back to Styk's callback
loc = htmllib.unescape(h.get("location") or "") or None
hops = 0
while loc and not loc.startswith(B + "/oauth/callback") and hops < 8:
    hops += 1
    status, h, page = go(stop, urllib.parse.urljoin("https://id.everruns.com/", loc))
    loc = htmllib.unescape(h.get("location") or "") or None
    print(f"  hop{hops}", status)
if not (loc and loc.startswith(B + "/oauth/callback")):
    print("did not reach the callback; last page:", re.sub(r"<[^>]+>", " ", page)[:400]); sys.exit(1)

# 4. the callback sets the review cookie
status, h, page = go(stop, loc)
cookie = None
for line in h.get_all("set-cookie") or []:
    m = re.match(r"styk_watch=([^;]+)", line)
    if m and m.group(1):
        cookie = m.group(1)
print("callback ->", status, h.get("location"))
if status != 302 or not cookie:
    print("review sign-in refused:", re.sub(r"<[^>]+>", " ", page)[:400]); sys.exit(1)

os.makedirs(TOKEN_DIR, exist_ok=True)
with open(OUT, "w") as fh:
    json.dump({"cookie": cookie, "workspace": WORKSPACE}, fh)
os.chmod(OUT, 0o600)
print("review session written to", OUT)
