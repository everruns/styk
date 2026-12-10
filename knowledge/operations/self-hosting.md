---
type: Design
title: Self-hosting with the styk command
description: Why self-hosting is Cloudflare only, how `styk cloudflare up` builds an install from the API with the Worker embedded, the default Cloudflare Access sign-in, and how releases are cut.
tags:
  - styk
  - self-hosting
  - operations
  - decisions
---

# Self-hosting with the styk command

The user-facing guide is [`docs/self-hosting.md`](../../docs/self-hosting.md).
This page keeps the reasons.

## Decisions (2026-12-08 and 2026-12-09)

- **Cloudflare only.** A native server and Kubernetes were dropped from
  scope: Styk is written against D1, R2 and KV, and porting them is a project
  of its own.
- **A Rust binary that calls the Cloudflare API**, not a wrapper around
  wrangler. Self-hosters then need no Node.js, and the binary carries the
  Worker (`index.js` and `index_bg.wasm` from `worker-build --release`,
  embedded by `crates/styk-cli/build.rs`), so a version of `styk` is a
  version of Styk.
- **The account is the record.** Resources are found by names derived from
  `--name`; there is no state file. `up` is safe to run again.
- **Wrangler's ledger.** Migrations are recorded in `d1_migrations` exactly
  as wrangler records them, so `just migrate` and `styk` can take turns.
- **Cloudflare Access with one-time PIN is the default sign-in.** It needs
  no account anywhere else and is free. `up` creates a SaaS OIDC application
  per install, a reusable policy (everyone, or `--allow`), and turns on
  one-time PIN. Access sends no `email_verified`, so the install sets
  `IDP_TRUST_EMAIL`: every address it issues was proven by the PIN.
  Access shows a client secret only at creation, so an application whose
  secret the Worker lacks is replaced rather than reused.
- **Secrets never leave the Worker.** `WEBHOOK_KEY` is generated on the first
  upload; later uploads send `keep_bindings: ["secret_text"]`.
- **styk.everruns.com keeps its own workflow** (`deploy.yml`), which also runs
  the live smoke test with a real account. The CLI is for everyone else.
- **Releases are tags.** `release.yml` builds the Worker once, then `styk`
  for Linux, macOS and Windows, publishes the archives with checksums when a
  maintainer pushes `v*`, and writes `Formula/styk.rb` into
  everruns/homebrew-tap (secret `HOMEBREW_TAP_GITHUB_TOKEN` in the `release`
  GitHub environment, limited to `v*` tags).
  Public downloads, Homebrew included, need the repository to be public.

## Verifying

`just selftest` deploys an install named `styk-selftest` with a test
account's token, checks it answers and hands sign-in to Access, and deletes
it again.
