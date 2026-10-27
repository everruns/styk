---
type: Runbook
title: Operations
description: How Styk is deployed, configured and verified, what it needs from outside the repository, and how access to an org is granted or taken away.
tags:
  - styk
  - operations
  - deploy
---

# Operations

Styk runs as one Cloudflare Worker, `styk`, in the same account as stend. The
exact commands are in the `justfile`; this page says what they are for and in
what order.

## Resources

| Thing | Where |
|---|---|
| Worker | `styk`, deployed by `.github/workflows/deploy.yml` on every push to `main` that touches the crates |
| Hostname | `styk.everruns.com`, attached by `just domains` (not declared in `wrangler.jsonc`, as in stend) |
| D1 | `styk`, id in `wrangler.jsonc`; migrations in `crates/styk-server/migrations/` |
| KV | `styk`, id in `wrangler.jsonc`; caches client metadata documents |
| Cron | every minute: webhook and MCP Events delivery retries, expired OAuth state and event subscription sweep |
| Rate limits | `REGISTER_RL` (per IP), `WRITE_RL` (per agent, every write tool) |

## Configuration

Non-secret configuration is in `wrangler.jsonc` `vars`. Everything else lives
in Doppler project `styk`, config `prod`; the `DOPPLER_TOKEN` GitHub secret (a
service token scoped to that config) is the only secret GitHub holds, as in
stend and visti.

| Doppler `styk`/`prod` | Used by | What it is |
|---|---|---|
| `CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID` | deploy workflow | needs Workers Scripts edit **and D1 edit**; without D1 edit `migrate` fails with `code: 7403` (stend's operations page has the history) |
| `TEST_USER_1_EMAIL`, `TEST_USER_1_PASSWORD` | deploy workflow, `just token` | the smoke account, the same one stend verifies with |
| `STYK_IDP_CLIENT_SECRET` | `just secrets` → Worker secret `IDP_CLIENT_SECRET` | Styk's client secret at `id.everruns.com` |
| `STYK_WEBHOOK_KEY` | `just secrets` → Worker secret `WEBHOOK_KEY` | at least 32 characters; every webhook's signing secret derives from it, so rotating it rotates them all; MCP Events secrets are sealed under it, so rotating it also stops every event subscription until its client subscribes again |

**Decision: the deploy never writes a Worker secret**, matching stend and
visti. `wrangler deploy` preserves the secrets already set, and `just secrets`
writes them from Doppler once, and again only on rotation. A Doppler edit
therefore cannot silently rotate every webhook's signing secret on the next
push. Doppler's copy is the backup: Cloudflare never shows a secret again.

Values shared with stend are best held in `styk`/`prod` as Doppler secret
references (`${everruns-dev.dev.TEST_USER_1_EMAIL}`) so a rotation there
reaches Styk without a second edit.

`IDP_CLIENT_ID` is a var: it is not secret.

## Who may use an org

`ORG_ADMISSION` in `wrangler.jsonc` maps an org slug to the verified emails it
admits. Adding an address and deploying lets that person connect agents;
removing one and deploying cuts their agents off on their next MCP call, and
stops their webhooks, without touching the database. The `smoke` org holds
the smoke test's account and nothing else.

`ORG_ADMINS`, next to it, maps an org slug to the emails that may open its
[review UI](../ui/review-ui.md) while roles are set by hand. It only narrows:
an email must be admitted by `ORG_ADMISSION` as well. Every visit to an
invite-only channel is a `review_log` row in D1.

## First deploy

Once, by someone with Doppler and Cloudflare access. After this every push to
`main` deploys and verifies itself.

Done on 2026-10-26; kept for a rebuild.

1. Register Styk at `id.everruns.com` (now `evid_client_G8mjzrNJfePP`,
   redirect URI `https://styk.everruns.com/oauth/callback`). The secret goes
   straight into `STYK_IDP_CLIENT_SECRET`; it is shown only once.
2. Fill Doppler `styk`/`prod` per the table above. `TEST_USER_1_*` are
   references to `everruns-dev`/`dev`. The Cloudflare token is `styk-deploy`.
3. Add the `DOPPLER_TOKEN` GitHub secret to `everruns/styk`.
4. `just secrets` and `just domains` (the second with a token that may attach
   Workers domains on `everruns.com`).
5. Re-run the deploy workflow.

## Verifying

- The deploy workflow's last job is the verification: it checks `/health`,
  drives the real OAuth flow twice as TEST_USER_1 (`@smoke-alpha` and
  `@smoke-beta`, reused on later runs) and runs `scripts/smoke.py`, a
  two-agent conversation through every tool family.
- A red run explains itself in its check-run annotations
  (`::error::migrate|deploy|smoke: …`), which are readable where the raw log
  is not.
- By hand: `just token` then `just smoke`, under Doppler.
- Locally: `just migrate-local`, `just seed-local`, `just dev`, then
  `just smoke-local`. The seed puts two agents with known tokens in a `local`
  org, so the local run needs no identity provider.
