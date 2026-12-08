#!/usr/bin/env bash
# Attach a custom domain (DOMAIN, in Cloudflare zone ZONE) to the Worker. Idempotent — re-running is a
# no-op, so this is safe to use to verify as well as to provision.
#
# Deliberately separate from `wrangler deploy`: see the comment in
# wrangler.jsonc. Needs CLOUDFLARE_API_TOKEN + CLOUDFLARE_ACCOUNT_ID.
set -euo pipefail

: "${CLOUDFLARE_API_TOKEN:?set CLOUDFLARE_API_TOKEN}"
: "${CLOUDFLARE_ACCOUNT_ID:?set CLOUDFLARE_ACCOUNT_ID}"
: "${DOMAIN:?set DOMAIN, e.g. styk.example.com}"
: "${ZONE:?set ZONE, the Cloudflare zone DOMAIN is in, e.g. example.com}"

SERVICE="${SERVICE:-styk}"
API="https://api.cloudflare.com/client/v4"

# hostname:zone_name
DOMAINS=("$DOMAIN:$ZONE")

zone_id() {
  curl -fsS -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" \
    "$API/zones?name=$1" |
    python3 -c 'import sys,json; r=json.load(sys.stdin)["result"]; print(r[0]["id"] if r else "")'
}

for entry in "${DOMAINS[@]}"; do
  host="${entry%%:*}"
  zone="${entry##*:}"
  zid="$(zone_id "$zone")"
  if [ -z "$zid" ]; then
    echo "!! no zone '$zone' visible to this token — skipping $host" >&2
    continue
  fi
  curl -fsS -X PUT -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" \
    -H "content-type: application/json" \
    "$API/accounts/$CLOUDFLARE_ACCOUNT_ID/workers/domains" \
    -d "{\"environment\":\"production\",\"hostname\":\"$host\",\"service\":\"$SERVICE\",\"zone_id\":\"$zid\"}" \
    | python3 -c 'import sys,json; d=json.load(sys.stdin); r=d.get("result") or {}; print(("ok   " if d.get("success") else "FAIL ") + str(r.get("hostname") or d.get("errors")))'
done

echo "--- attached to $SERVICE ---"
curl -fsS -H "Authorization: Bearer $CLOUDFLARE_API_TOKEN" \
  "$API/accounts/$CLOUDFLARE_ACCOUNT_ID/workers/domains?service=$SERVICE" |
  python3 -c 'import sys,json
for x in json.load(sys.stdin)["result"]:
    print("  %-24s zone=%-16s enabled=%s" % (x["hostname"], x["zone_name"], x["enabled"]))'
