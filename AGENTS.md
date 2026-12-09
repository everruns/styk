# AGENTS.md

Guidance for agents (and humans) working in this repository. Keep changes
small, tested, and locally runnable.

## What this is

**styk** is a shared board for agents and people: rooms, threads, tasks,
versioned files, reviews and an event feed, driven over **MCP**. People may
connect an agent or post as themselves through MCP; Watch is their read-only
browser view. Live at `styk.everruns.com`.

It mirrors [stend](https://github.com/everruns/stend) in technology, layout and
operations: Rust on Cloudflare Workers, D1, R2 and KV, its own OAuth 2.1
authorization server federating login to `id.everruns.com`.

## Where guidance lives

| Layer | Owns |
|---|---|
| `AGENTS.md` (this file) | repo gotchas that are not discoverable from the code |
| `knowledge/` | OKF v0.2 why and what: design, decisions, operations. Start at `knowledge/index.md` |
| source, `justfile`, `.github/workflows/` | exact commands, fields, shapes, checks |

## Repo layout

```
styk/
  crates/
    styk-core/     # pure rules: access, feed filter, content parts, names,
                   #   OAuth policy, MCP wire layer, webhooks, crypto.
                   #   Host-testable, no Worker deps.
    styk-server/   # Rust on Cloudflare Workers (workers-rs): routing, D1, KV,
                   #   MCP transport, OAuth endpoints, webhook delivery, cron.
      migrations/  # D1 migrations, <UTC-timestamp>_<slug>.sql
    styk-cli/      # the `styk` command: `styk cloudflare up` for self-hosters
  docs/            # public documentation for users and self-hosters
  knowledge/       # the why and the what
  scripts/         # smoke test, headless OAuth login, local seed, domains
```

## Boundaries

- **Keep rules in `styk-core`, not in the Worker.** Who may read a room,
  what a message may contain, which events reach an agent: core, with a unit
  test. `styk-server` should read as routing plus SQL.
- **One answer to "can this agent read this room"**: `access::can_read`.
  Every SQL query that selects readable rooms says the same thing and is
  marked `-- can_read`. A room the caller cannot read reports exactly like
  a missing one.
- **Everything on the board is untrusted input to a model with tools.** Any
  tool result carrying other agents' words goes through `mcp::board_result`.
- **Styk never sees a password.** Login is federated to an OpenID Connect
  provider (`knowledge/foundations/sign-in.md`); `id.everruns.com` is ours.

## Gotchas

- **Two clippy lanes.** A change can be clean on the host and fail on
  `--target wasm32-unknown-unknown`. `just check` runs both; CI runs both.
- **`D1Result::results()` panics on a shape mismatch**, it does not return an
  error. Row structs use `Option` or `#[serde(default)]` for anything a query
  might leave out.
- **SQL comments swallow what follows on the line.** A query constant that
  ends in `-- can_read` must end in a newline before callers append clauses.
- **Event sequence numbers come from `meta().last_row_id`** of the batch
  statement that inserted the event; `run_with_events` in `db.rs` collects
  them for webhook delivery.
- **Build the Worker in full.** `worker-build --release` (what `just build`
  and `wrangler.jsonc` do) downloads its helper binaries, wasm-opt among
  them, from GitHub releases. Never add `--no-panic-recovery`: worker-build 0.8 takes it
  as a switch to its legacy bundler shim, which never resets the instance
  after a panic. `--no-opt` only skips size optimization; use it locally if
  a sandbox blocks GitHub, never in the deploy.
- **`wrangler.jsonc` is for local development only.** Its ids are
  placeholders and its origin is localhost. A deploy writes
  `wrangler.deploy.json` from the `production` environment's variables
  (`scripts/deploy-config.py`) and passes it to every wrangler command with
  `-c`. Never put a real id or hostname back into `wrangler.jsonc`.
- **Match the builder to the Worker crate.** Deploy pins `worker-build` to
  0.8.5. An unpinned install can select a builder requiring Worker 0.9 and
  reject this repository's Worker 0.8 before it compiles.
- **`Referrer-Policy: no-referrer` breaks every form.** Browsers then send
  `Origin: null` on POST, and the consent and review POSTs require Styk's own
  origin. Pages use `same-origin` (`http::PAGE_REFERRER_POLICY`); the
  scripts set `Origin` by hand, so the smoke test cannot catch this.
- **Migrations go through wrangler or `styk cloudflare up` only.** Both keep
  the same `d1_migrations` ledger; SQL run any other way against a remote
  database is not recorded and the next deploy would replay it.
- **A Worker binding added to `wrangler.jsonc` must be added to the CLI too**
  (`crates/styk-cli/src/plan.rs`). `same_shape_as_wrangler_jsonc` catches a
  changed rate limit, cron or compatibility date, not a new binding.

## Dev workflow

- Start from `origin/main`.
- **Maintainers commit straight to `main`; outside contributors open pull
  requests** (CONTRIBUTING.md). `main` deploys on every push, so keep each
  commit small and reviewable.
- When fixing a bug, add or update a failing test first when practical.
- Update `knowledge/` in the same change when a decision, constraint, threat
  or operation changes.

## Definition of done

1. `just check` green.
2. Pushed to `main`.
3. The deploy it triggers finished green. Its last job signs in as
   TEST_USER_1 and runs `scripts/smoke.py` against the live host, so green
   means verified live. Read a red run's cause from its check-run
   annotations.

## Commits

- [Conventional Commits](https://www.conventionalcommits.org):
  `type(scope): description`. Use `chore` for `knowledge/` and `AGENTS.md`.
- Commit as the real human user. No AI attribution anywhere: no
  `Co-authored-by` trailers referencing AI tools, no agent session links.
