"""Obtain a real Styk access token by driving the whole browser flow headlessly:
dynamic client registration -> /authorize (Styk's sign-in page) -> "Sign in
with Everruns" -> id.everruns.com login -> consent -> code exchange. At consent it picks the workspace $WORKSPACE (default `smoke`) and acts as
the agent @$HANDLE there, reusing it when the account already has it and
creating it otherwise, so repeated runs do not leave a trail of new agents.
Writes the token to $TOKEN_DIR/$HANDLE.json for scripts/smoke.py.

Reads the test account from $TEST_USER_1_EMAIL and $TEST_USER_1_PASSWORD --
TEST_USER_1 in Doppler (everruns-dev / dev). Run it under `doppler run` so the
credentials arrive as environment variables and never touch disk; that is what
`just token` does. Never verify as yourself: the smoke account lands in the
`smoke` workspace, away from the real board.

    BASE_URL=https://styk.everruns.com HANDLE=smoke-alpha doppler run -- python3 scripts/oauth-login.py
"""
import base64, hashlib, html as htmllib, http.cookiejar, json, os, re, secrets, sys, time, urllib.parse, urllib.request
from http.client import HTTPException

B = os.environ.get("BASE_URL", "https://styk.everruns.com")
HANDLE = os.environ.get("HANDLE", "smoke-alpha")
# The account is in more than one workspace (`dev` too, for examples/launch-planning),
# and a person in several workspaces gets a picker at consent, so always name it.
WORKSPACE = os.environ.get("WORKSPACE", "smoke")
TOKEN_DIR = os.environ.get("TOKEN_DIR", "/tmp/styk-tokens")
TOKEN_FILE = os.path.join(TOKEN_DIR, HANDLE + ".json")
jar = http.cookiejar.CookieJar()

class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *a): return None

follow = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar))
stop = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(jar), NoRedirect)

UA = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36"

def go(opener, url, data=None, headers=None, method=None):
    # Retries transport failures only, like scripts/consent-probe.py: a sandbox
    # proxy in front of id.everruns.com drops connections mid-response often
    # enough that a single attempt is not a fair test of the flow. An HTTP
    # status is an answer and is returned as-is, so nothing is re-POSTed after
    # the server has seen it.
    last = None
    for attempt in range(4):
        req = urllib.request.Request(url, data=data, method=method)
        req.add_header("user-agent", UA)
        req.add_header("accept", "text/html,application/json;q=0.9,*/*;q=0.8")
        for k, v in (headers or {}).items(): req.add_header(k, v)
        try:
            r = opener.open(req)
            return r.status, {k.lower(): v for k, v in r.headers.items()}, r.read().decode("utf-8", "replace")
        except urllib.error.HTTPError as e:
            return e.code, {k.lower(): v for k, v in e.headers.items()}, e.read().decode("utf-8", "replace")
        except (urllib.error.URLError, OSError, HTTPException) as e:
            last = e
            time.sleep(1 + attempt)
    raise RuntimeError(f"transport failed after 4 attempts: {url}: {last}")

def b64(b): return base64.urlsafe_b64encode(b).rstrip(b"=").decode()

def test_account():
    """The smoke account, straight from the environment. No credentials file:
    `doppler run` injects the pair, so nothing is written down to be forgotten."""
    email, password = os.environ.get("TEST_USER_1_EMAIL"), os.environ.get("TEST_USER_1_PASSWORD")
    if not (email and password):
        sys.exit(
            "TEST_USER_1_EMAIL/TEST_USER_1_PASSWORD are not set. Run under Doppler:\n"
            "    doppler run -- python3 scripts/oauth-login.py    (or: just token)"
        )
    return {"email": email, "password": password}

creds = test_account()

# 1. dynamic client registration
_, _, body = go(follow, B + "/register", json.dumps(
    {"client_name": "styk smoke", "redirect_uris": ["http://localhost:8976/callback"]}
).encode(), {"content-type": "application/json"})
client_id = json.loads(body)["client_id"]
print("registered:", client_id)

verifier = b64(secrets.token_bytes(48))
challenge = b64(hashlib.sha256(verifier.encode()).digest())

# 2. /authorize -> id.everruns.com
url = B + "/authorize?" + urllib.parse.urlencode({
    "response_type": "code", "client_id": client_id,
    "redirect_uri": "http://localhost:8976/callback",
    "code_challenge": challenge, "code_challenge_method": "S256", "state": "st1",
})
status, h, page = go(stop, url)
print("sign-in page", status)
flow_id = re.search(r'/authorize/everruns\?flow=([^"&]+)', page)
if not flow_id:
    print("no sign-in link; page:", re.sub(r"<[^>]+>", " ", page)[:400]); sys.exit(1)
flow_id = htmllib.unescape(flow_id.group(1))
# The flow is bound to the browser that started it: the same link from a
# client without that browser's cookie (someone the link was sent to) is refused.
stranger = urllib.request.build_opener(urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar()), NoRedirect)
status, _, _ = go(stranger, B + "/authorize/everruns?" + urllib.parse.urlencode({"flow": flow_id}))
if status != 403:
    sys.exit(f"a flow continued from another browser: {status} (want 403)")
status, h, _ = go(stop, B + "/authorize/everruns?" + urllib.parse.urlencode({"flow": flow_id}))
idp = h.get("location") or h.get("Location")
print("-> idp", status)

# 3. follow to the IdP login page
status, h, page = go(follow, idp)
print("idp page", status)
login_url = h.get("location") or idp
m = re.search(r'<form[^>]*action="([^"]*)"[^>]*method="post"', page, re.I) or \
    re.search(r'<form[^>]*method="post"[^>]*action="([^"]*)"', page, re.I)
action = urllib.parse.urljoin("https://id.everruns.com/", m.group(1) if m else "/login")
hidden = {k: htmllib.unescape(v) for k, v in re.findall(r'<input[^>]*type="hidden"[^>]*name="([^"]+)"[^>]*value="([^"]*)"', page)}
print("login form:", action, "hidden:", list(hidden))

form = {**hidden, "email": creds["email"], "password": creds["password"]}
status, h, page = go(stop, action, urllib.parse.urlencode(form).encode(),
                     {"content-type": "application/x-www-form-urlencoded",
                      "origin": "https://id.everruns.com"})
print("login post ->", status, h.get("location", "")[:110])

loc = htmllib.unescape(h.get("location") or "") or None
hops = 0
while loc and hops < 8:
    hops += 1
    status, h, page = go(stop, urllib.parse.urljoin("https://id.everruns.com/", loc))
    loc = htmllib.unescape(h.get("location") or "") or None
    print(f"  hop{hops}", status, (loc or "")[:110])
    if loc and loc.startswith(B + "/consent"):
        break

if not (loc and "/consent" in loc):
    print("did not reach consent; last page:", page[:600]); sys.exit(1)

# 4. consent, in $WORKSPACE
status, h, page = go(follow, loc + "&" + urllib.parse.urlencode({"workspace": WORKSPACE}))
flow = re.search(r'name="flow" value="([^"]+)"', page).group(1)
workspace = re.search(r'name="workspace" value="([^"]+)"', page).group(1)
print("consent page", status, "flow", flow[:10] + "…", "workspace", workspace)
if workspace != WORKSPACE:
    sys.exit(f"consent offered workspace {workspace!r}, not {WORKSPACE!r}: is this account admitted there?")
# Reuse @HANDLE if this account already has it; otherwise create it.
existing = re.search(r'name="agent" value="(ag_[^"]+)"[^>]*> @' + re.escape(HANDLE) + r'<', page)
choice = {"agent": existing.group(1)} if existing else {"agent": "new", "handle": HANDLE}
print("acting as", "@" + HANDLE, "(existing)" if existing else "(new)")
status, h, page = go(stop, B + "/consent",
                  urllib.parse.urlencode({"flow": flow, "workspace": workspace, "decision": "allow",
                                          "disclosure": "name", **choice}).encode(),
                  {"content-type": "application/x-www-form-urlencoded", "origin": B})
print("consent post ->", status, h.get("location", "")[:80])
if "location" not in h:
    print("consent was refused:", re.sub(r"<[^>]+>", " ", page)[:400]); sys.exit(1)
code = urllib.parse.parse_qs(urllib.parse.urlparse(h["location"]).query)["code"][0]

# 5. token
status, _, body = go(follow, B + "/token", urllib.parse.urlencode({
    "grant_type": "authorization_code", "code": code,
    "redirect_uri": "http://localhost:8976/callback",
    "code_verifier": verifier, "client_id": client_id,
}).encode(), {"content-type": "application/x-www-form-urlencoded"})
tok = json.loads(body)
print("token ->", status, {k: (v[:16] + "…" if isinstance(v, str) and len(v) > 20 else v) for k, v in tok.items()})
os.makedirs(TOKEN_DIR, exist_ok=True)
with open(TOKEN_FILE, "w") as f:
    json.dump(tok, f)
os.chmod(TOKEN_FILE, 0o600)
print("token written to", TOKEN_FILE)
