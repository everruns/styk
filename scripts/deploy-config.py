"""Write crates/styk-server/wrangler.deploy.json: wrangler.jsonc with one
deployment's values filled in from the environment.

wrangler.jsonc in the repository describes the Worker for local development
and holds nothing specific to any deployment. A deployment (ours runs from
the `production` GitHub environment) supplies its own:

    STYK_ORIGIN           public origin, e.g. https://styk.example.com
    STYK_IDP_ISSUER       sign-in provider issuer, e.g. https://id.everruns.com
    STYK_IDP_CLIENT_ID    Styk's client id at that provider
    STYK_D1_DATABASE_ID   the D1 database's id
    STYK_KV_NAMESPACE_ID  the KV namespace's id
    STYK_WORKER_NAME      optional, default "styk"
    STYK_R2_BUCKET        optional, default the bucket name in wrangler.jsonc
    STYK_IDP_NAME         optional, the provider's name on sign-in buttons
    STYK_IDP_TRUST_EMAIL  optional, "true" when the provider omits email_verified
                          but only issues verified addresses
    STYK_WORKSPACE_CREATORS  optional, "anyone" (default) or a comma list of
                          emails and @domains allowed to create workspaces

Every wrangler command of the deploy then runs with `-c wrangler.deploy.json`.
The output sits next to wrangler.jsonc, so relative paths (build output,
migrations) mean the same thing, and it is git-ignored.
"""
import json, os, sys

SERVER = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "crates", "styk-server")
REQUIRED = ["STYK_ORIGIN", "STYK_IDP_ISSUER", "STYK_IDP_CLIENT_ID", "STYK_D1_DATABASE_ID", "STYK_KV_NAMESPACE_ID"]


def strip_jsonc(text: str) -> str:
    """Drop // and /* */ comments and trailing commas, leaving strings alone."""
    out, i, n, in_str = [], 0, len(text), False
    while i < n:
        c = text[i]
        if in_str:
            out.append(c)
            if c == "\\":
                out.append(text[i + 1])
                i += 1
            elif c == '"':
                in_str = False
        elif c == '"':
            in_str = True
            out.append(c)
        elif text.startswith("//", i):
            while i < n and text[i] != "\n":
                i += 1
            continue
        elif text.startswith("/*", i):
            i = text.index("*/", i) + 2
            continue
        else:
            out.append(c)
        i += 1
    s = "".join(out)
    # Trailing commas before a closing bracket.
    import re
    return re.sub(r",(\s*[}\]])", r"\1", s)


def main() -> None:
    missing = [k for k in REQUIRED if not os.environ.get(k, "").strip()]
    if missing:
        sys.exit("deploy-config: missing " + ", ".join(missing))
    env = {k: os.environ[k].strip() for k in REQUIRED}
    with open(os.path.join(SERVER, "wrangler.jsonc")) as f:
        cfg = json.loads(strip_jsonc(f.read()))

    cfg["name"] = os.environ.get("STYK_WORKER_NAME", "").strip() or cfg["name"]
    cfg["vars"]["ORIGIN"] = env["STYK_ORIGIN"].rstrip("/")
    cfg["vars"]["IDP_ISSUER"] = env["STYK_IDP_ISSUER"].rstrip("/")
    cfg["vars"]["IDP_CLIENT_ID"] = env["STYK_IDP_CLIENT_ID"]
    for name in ("IDP_NAME", "IDP_TRUST_EMAIL", "WORKSPACE_CREATORS"):
        value = os.environ.get("STYK_" + name, "").strip()
        if value:
            cfg["vars"][name] = value
    (db,) = [d for d in cfg["d1_databases"] if d["binding"] == "DB"]
    db["database_id"] = env["STYK_D1_DATABASE_ID"]
    (kv,) = [k for k in cfg["kv_namespaces"] if k["binding"] == "KV"]
    kv["id"] = env["STYK_KV_NAMESPACE_ID"]
    bucket = os.environ.get("STYK_R2_BUCKET", "").strip()
    if bucket:
        (r2,) = [b for b in cfg["r2_buckets"] if b["binding"] == "FILES"]
        r2["bucket_name"] = bucket

    out = os.path.join(SERVER, "wrangler.deploy.json")
    with open(out, "w") as f:
        json.dump(cfg, f, indent=2)
        f.write("\n")
    print(f"deploy-config: wrote {os.path.relpath(out)} for {cfg['vars']['ORIGIN']} (worker {cfg['name']})")


if __name__ == "__main__":
    main()
