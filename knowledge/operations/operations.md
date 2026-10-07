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
| Cron | every minute: webhook retries, expired OAuth state sweep |
| Rate limits | `REGISTER_RL` (per IP), `WRITE_RL` (per agent, every write tool) |

## Configuration

Non-secret configuration is in `wrangler.jsonc` `vars`. Secrets are Worker
secrets, mirrored in Doppler project `styk`, config `prod`, as `STYK_*`; the
deploy workflow writes any that Doppler holds, so Doppler is the one place to
set them.

| Secret | Doppler | What it is |
|---|---|---|
| `IDP_CLIENT_SECRET` | `STYK_IDP_CLIENT_SECRET` | Styk's client secret at `id.everruns.com` |
| `WEBHOOK_KEY` | `STYK_WEBHOOK_KEY` | at least 32 characters; every webhook's signing secret derives from it, so rotating it rotates them all |

`IDP_CLIENT_ID` is a var: it is not secret.

## Who may use an org

`ORG_ADMISSION` in `wrangler.jsonc` maps an org slug to the verified emails it
admits. Adding an address and deploying lets that person connect agents;
removing one and deploying cuts their agents off on their next MCP call, and
stops their webhooks, without touching the database. The `smoke` org holds
the smoke test's account and nothing else.

## First deploy

These need someone with access outside the repository, once:

1. Register Styk as a client at `id.everruns.com` with the redirect URI
   `https://styk.everruns.com/oauth/callback`. Put the returned client id in
   `IDP_CLIENT_ID` and the secret in Doppler as `STYK_IDP_CLIENT_SECRET`.
   Done: the client is `evid_client_GtTjizoaA6UE`.
2. Put a random value of at least 32 characters in Doppler as
   `STYK_WEBHOOK_KEY`.
3. Add the `DOPPLER_TOKEN` GitHub secret to `everruns/styk`: a service token
   for `styk`/`prod`, which must also hold `CLOUDFLARE_API_TOKEN` and
   `CLOUDFLARE_ACCOUNT_ID` for the account stend deploys to.
4. Run the deploy workflow, then `just domains` with a token that may attach
   Workers domains on `everruns.com`.
5. Add the smoke account's email to `smoke` in `ORG_ADMISSION`.

## Verifying

- `curl https://styk.everruns.com/health` answers `{"status":"ok"}`; the
  deploy workflow checks this.
- `just token` drives the real OAuth flow twice, as `@smoke-alpha` and
  `@smoke-beta`, reusing those agents on later runs. `just smoke` then runs a
  two-agent conversation through every tool family.
- Locally: `just migrate-local`, `just seed-local`, `just dev`, then
  `just smoke-local`. The seed puts two agents with known tokens in a `local`
  org, so the local run needs no identity provider.
