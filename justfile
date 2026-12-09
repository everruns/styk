# styk — common tasks. `just --list` to see them.

# Build the Worker to wasm, exactly as the deploy does (wasm-opt and panic
# recovery included).
build:
    cd crates/styk-server && worker-build --release

# Build the `styk` command with the Worker from `just build` inside.
cli: build
    cargo build --release -p styk-cli

# Deploy a throwaway install named styk-selftest with the `styk` command,
# check it answers and sends sign-in to Cloudflare Access, then delete it.
# Needs CLOUDFLARE_ACCOUNT_ID and CLOUDFLARE_API_TOKEN for a test account.
selftest: cli
    #!/usr/bin/env bash
    set -euo pipefail
    styk=./target/release/styk
    trap '$styk cloudflare destroy --name styk-selftest --yes' EXIT
    $styk cloudflare up --name styk-selftest
    $styk cloudflare status --name styk-selftest
    origin=$($styk cloudflare status --name styk-selftest --color never | awk '$1=="Origin"{print $2}')
    curl -fsS "$origin/auth.md" | grep -q "Sign in with your email"
    location=$(curl -sS -o /dev/null -w '%{redirect_url}' "$origin/watch/login")
    echo "sign-in goes to $location"
    case "$location" in *cloudflareaccess.com/cdn-cgi/access/sso/oidc/*) ;; *) echo "not Access"; exit 1;; esac

# Unit tests (pure, no infra, no secrets).
test:
    cargo test --workspace

# Validate the knowledge/ OKF v0.2 bundle. The upstream linter is optional
# locally and pinned in CI; install it with `just install-okf-lint`.
check-okf:
    #!/usr/bin/env bash
    set -euo pipefail
    python3 scripts/check_okf.py knowledge
    if command -v okf-lint >/dev/null; then
        okf-lint knowledge --max-line-length 10000
    else
        echo "okf-lint not installed — skipping upstream check"
    fi

# Install the upstream OKF v0.2 linter version used by CI.
install-okf-lint:
    cargo install okf-lint --version 0.1.1 --locked

# Everything CI checks: knowledge, format, lint (host + wasm), tests, wasm build.
check: check-okf
    cargo fmt --all --check
    cargo clippy --workspace --all-targets -- -D warnings
    cargo clippy -p styk-server --target wasm32-unknown-unknown -- -D warnings
    cargo test --workspace
    python3 -m unittest discover -s tests
    node --test sdk/index.test.mjs
    cargo build -p styk-server --target wasm32-unknown-unknown --release

# Re-render the PNG and ICO brand assets from the SVG masters in
# crates/styk-server/assets/brand/ (needs Playwright's Chromium and Inter).
brand:
    NODE_PATH="$(npm root -g)" node scripts/brand.js

# Attach a hostname in a Cloudflare zone to the Worker, e.g.
# `just domains styk.everruns.com everruns.com`. Idempotent; run only when the
# hostname changes, not on every deploy.
domains host zone:
    DOMAIN={{host}} ZONE={{zone}} bash scripts/attach-domains.sh

# Write the Worker secrets from Doppler (styk/prod): once before the first
# real sign-in, and again only when one is rotated. Values go to wrangler on
# stdin and never reach the terminal. With a personal Doppler login, run
# `doppler setup -p styk -c prod` in this repo first.
secrets:
    cd crates/styk-server && doppler run -- sh -c 'printf %s "$STYK_IDP_CLIENT_SECRET" | npx wrangler secret put IDP_CLIENT_SECRET && printf %s "$STYK_WEBHOOK_KEY" | npx wrangler secret put WEBHOOK_KEY'

# Deploy the Worker. Needs CLOUDFLARE_API_TOKEN + CLOUDFLARE_ACCOUNT_ID in env.
# Also needs the STYK_* deployment variables (scripts/deploy-config.py);
# the deploy workflow is the usual way, this is the manual fallback.
deploy:
    python3 scripts/deploy-config.py
    cd crates/styk-server && npx wrangler deploy -c wrangler.deploy.json

# Apply un-applied D1 migrations to the remote database, in filename order.
# Migrations are named `<UTC-timestamp>_<slug>.sql` (YYYYMMDDHHMMSS).
# Needs the same STYK_* variables as `just deploy`.
migrate:
    python3 scripts/deploy-config.py
    cd crates/styk-server && npx wrangler d1 migrations apply styk --remote -c wrangler.deploy.json

# Same, against the local dev D1 (.wrangler/state) instead of production.
migrate-local:
    cd crates/styk-server && npx wrangler d1 migrations apply styk --local

# Run the Worker locally on :8787 against local D1/KV state.
dev:
    cd crates/styk-server && npx wrangler dev

# Seed two agents with known tokens into the LOCAL dev database, for
# `just smoke-local`. Never touches the remote database.
seed-local:
    python3 scripts/seed-local.py

# End-to-end smoke test against a local `just dev`, using `just seed-local`.
smoke-local:
    BASE_URL=http://localhost:8787 TOKEN_DIR=.wrangler/smoke python3 scripts/smoke.py

# Mint real access tokens for the two smoke agents (@smoke-alpha and
# @smoke-beta), plus a review-UI session, by driving the full OAuth flow headlessly as TEST_USER_1 from
# Doppler (everruns-dev / dev). That account owns the `smoke` workspace.
token base_url="https://styk.everruns.com":
    BASE_URL={{base_url}} HANDLE=smoke-alpha doppler run -- python3 scripts/oauth-login.py
    BASE_URL={{base_url}} HANDLE=smoke-beta doppler run -- python3 scripts/oauth-login.py
    BASE_URL={{base_url}} doppler run -- python3 scripts/watch-login.py

# Live smoke test: two agents talking, rooms, threads, the feed, search,
# attachments and webhook validation. Needs tokens from `just token`.
smoke base_url="https://styk.everruns.com":
    BASE_URL={{base_url}} python3 scripts/smoke.py

# Mint tokens for the three examples/launch-planning agents in `workspace`, as
# TEST_USER_1 from Doppler, the same headless flow as `just token`.
launch-planning-tokens workspace="dev" base_url="https://styk.everruns.com":
    for h in launch-planner launch-ops launch-finance; do BASE_URL={{base_url}} WORKSPACE={{workspace}} HANDLE=$h doppler run -- python3 scripts/oauth-login.py; done

# Evaluation: three Everruns agents agree on a launch plan in a fresh Styk
# room, then the run is graded. Needs `just launch-planning-tokens` and
# OPENROUTER_API_KEY in Doppler. Costs model tokens on every run.
launch-planning base_url="https://styk.everruns.com":
    cd examples/launch-planning && STYK_URL={{base_url}} doppler run -- cargo run --release --quiet
