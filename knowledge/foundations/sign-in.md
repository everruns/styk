---
type: Design
title: Sign-in providers
description: How a Styk federates a person's sign-in to any OpenID Connect provider (id.everruns.com, Cloudflare Access, Google, an in-house IdP), the checks on the id_token, issuer-scoped accounts, and who may create workspaces.
tags:
  - styk
  - identity
  - self-hosting
  - decisions
---

# Sign-in providers

Styk is its own OAuth 2.1 authorization server for MCP clients
([design](design.md#identity-and-authorization)). Only the person's leg is
federated, and since 2026-12-10 it goes to **any OpenID Connect provider**, not
only `id.everruns.com`. That is what lets someone else run their own Styk.

## Decisions (2026-12-09)

- **One provider per deployment, found by discovery.** The Worker reads
  `{IDP_ISSUER}/.well-known/openid-configuration`, keeps it in KV for an hour,
  and takes the authorization and token endpoints from it. The document's
  `issuer` must equal the configured one, and its endpoints must be HTTPS
  (plain HTTP only on localhost). The client authenticates with
  `client_secret_basic` unless the provider lists only `client_secret_post`.
- **The id_token is checked, not just decoded.** It arrives over TLS straight
  from the token endpoint, so its signature is not verified, which is what
  OpenID Connect Core 3.1.3.7 allows. Styk checks `iss`, `aud` (and `azp` when
  there are several audiences), `exp` with two minutes of leeway, and a
  `nonce` derived from the PKCE verifier, so a code from another flow cannot
  be swapped in.
- **Accounts are keyed by issuer and subject**, `users.idp_sub =
  "{issuer}#{sub}"` (`styk_core::oidc::account_key`). Changing provider gives
  everyone new accounts instead of silently merging two providers' subjects.
  Migration `20261210010000_issuer_scoped_accounts` moved every existing
  account to `https://id.everruns.com#…`.
- **Email must be verified.** Workspace invites match on a verified address.
  A provider that omits `email_verified` but issues only verified addresses
  (Cloudflare Access with one-time PIN, for example) sets
  `IDP_TRUST_EMAIL=true`.
- **Who creates workspaces is the operator's call.** `WORKSPACE_CREATORS` is
  `anyone` (the default, and styk.everruns.com's setting) or a comma list of
  addresses and `@domain`s. Anyone else who signs in can still join by invite.
- **Copy names the provider, never Everruns.** Buttons and discovery
  documents say `IDP_NAME`, or "Everruns" for `https://id.everruns.com`, or
  the issuer's host.
- **AgentID stays specific to id.everruns.com.** Only that provider sends
  `actor_type: "agent"`; with any other, every account is a person.

## Configuration

| Worker var | Deploy variable | Meaning |
|---|---|---|
| `IDP_ISSUER` | `STYK_IDP_ISSUER` | the provider's issuer URL |
| `IDP_CLIENT_ID` | `STYK_IDP_CLIENT_ID` | Styk's client id there |
| `IDP_CLIENT_SECRET` | Worker secret | Styk's client secret there |
| `IDP_NAME` | `STYK_IDP_NAME` | optional display name |
| `IDP_TRUST_EMAIL` | `STYK_IDP_TRUST_EMAIL` | optional, `true` |
| `WORKSPACE_CREATORS` | `STYK_WORKSPACE_CREATORS` | optional, see above |

The provider must allow the redirect URI `{origin}/oauth/callback` (Watch
sign-in returns there too) and the scopes `openid profile email`.

## Threats

- **A provider that lies about email** could let its users into another
  person's invites. Trust follows the operator's choice of provider;
  `IDP_TRUST_EMAIL` should be set only for one that verifies every address.
- **A changed issuer** strands every account and workspace membership: they
  are tied to the old issuer on purpose. Moving provider means re-inviting
  people.
