---
type: Design
title: Client ID Metadata Documents
description: How Styk identifies an MCP client by the URL of its own metadata document (CIMD draft -03), covering what it reads and refuses, how long it trusts a copy, proxied logos and the client card on consent and in Watch, private_key_jwt at /token, and iss on every authorization response.
tags:
  - styk
  - oauth
  - cimd
  - decisions
---

# Client ID Metadata Documents

Status: approved 2026-12-18 ("as written", with the three recommended
defaults). Targets draft-ietf-oauth-client-id-metadata-document-03, the
version the MCP authorization spec cites. Rules in `styk_core::cimd` and
`styk_core::client_auth`; fetching, caching and WebCrypto in `styk-server`'s
`clients.rs`; pages in `pages.rs` (`client_card`) and `review_pages.rs`.

## Why

Dynamic registration makes a row per client per person, never cleaned up,
and nothing vouches for the name it registers. A client identified by an
HTTPS URL says who it is once, at a stable address its owner controls, and
the MCP spec prefers that path. Styk keeps registration as well, for clients
that have no URL. Until 2026-12-18 Styk read only `client_id`,
`redirect_uris` and `client_name`. It now follows the whole draft.

## What a document may say

- **Identity.** `client_id` must equal the URL byte for byte. A mismatch is
  terminal and also revokes that client_id's refresh tokens (approved
  default, spec SHOULD): whoever serves the document now is not the client
  the tokens were issued to.
- **Authentication.** `token_endpoint_auth_methods_supported` wins over the
  singular `token_endpoint_auth_method`, and if both are present the singular
  must be in the list. Neither means `none`, never RFC 7591's
  `client_secret_basic`. Styk takes `private_key_jwt` when offered (keys
  required, `jwks` or `jwks_uri`, never both), else `none`, else
  `invalid_client`. Any symmetric method, `client_secret`, a symmetric key or
  a private key member in a JWK refuses the document.
- **Grants.** `grant_types` and `response_types` are intersected with what
  Styk offers; unknown values (VS Code's device_code) are ignored. No
  `authorization_code` or no `code` is `invalid_client`. Absent
  `grant_types` keeps refresh tokens (approved default); a list without
  `refresh_token` gets access tokens only, and a refresh is refused once a
  document drops it.
- **Scope.** A declared `scope` without `styk` gets `invalid_scope`.
- **Presentation.** `client_name` (control and bidi characters dropped),
  `client_uri`, `policy_uri`, `tos_uri` (https only, any origin: the spec
  forbids tying them to the client_id), `logo_uri`, up to five `contacts`.
  A bad informative field is dropped, not fatal. `software_statement` is
  ignored.

## Trusting a copy

- The fetch sends `Accept: application/json`, follows no redirect, takes
  only 200, and stops at 5 KB (16 KB for a `jwks_uri`, 64 KB for a logo).
  Hosts must be public names: no IP literals, no private suffixes.
- The fresh copy lives in KV for the response's `max-age` or `s-maxage`,
  clamped to between 5 minutes and 24 hours. `no-store`, `no-cache` or no
  header gets the 5 minute floor; VS Code sends `no-store`.
- A last good copy is kept for 7 days. A transient failure (network, 408,
  429, 5xx) falls back to it, so a client's outage signs nobody out; with no
  copy, `/authorize` shows a try-again page and `/token` answers 503. A
  terminal failure (another status, bad JSON, a broken rule) drops both
  copies and is never cached.
- Every `/token` call resolves its client again (from cache), so a refresh
  sees the document as it is now.

## Showing the client

The sign-in and consent pages open with a client card: the logo, the
document's name, and "from host", the client_id's host, which is the one
part a client cannot choose. Under them come the website, privacy and terms
links, each labelled with its own host. When every redirect URI returns to
this device (loopback or an app scheme), a warning says to continue only if
you just started the app here (MCP spec SHOULD). A registered client says
"self-registered: nothing confirms this name". Watch's agent page shows the
same name, host, logo and links per connection, plus the contacts to whoever
may disconnect it.

Logos are never hotlinked (spec MUST). Styk fetches `logo_uri` when it
fetches the document, keeps it only if its bytes are PNG, JPEG, GIF, WebP or
ICO (no SVG, approved default), stores it in KV under the SHA-256 of its
bytes, and serves `/oauth/client-logo/<sha256>` with the sniffed type,
`nosniff` and `default-src 'none'; sandbox`. The client cannot see who looks
at it or swap it after the check. A logo that fails is simply not shown.

## private_key_jwt

A client whose document offers it must send
`client_assertion_type=urn:ietf:params:oauth:client-assertion-type:jwt-bearer`
and a `client_assertion` on both grants; `client_id` may be left out. The
assertion must have `iss` = `sub` = client_id, and `aud` Styk's issuer (or
its token endpoint, for RFC 7523 clients). `exp` may be at most 5 minutes
ahead, with 60 s skew, and `iat` and `nbf` may not be in the future. A `jti`
is required and works once: KV remembers it until `exp`. The algorithms are
RS256, PS256, ES256 and EdDSA. `typ` should be `client-authentication+jwt`;
`JWT` is tolerated while rfc7523bis is a draft, anything else is refused. The
key is chosen by `kid`, or is the only one that fits.

Signatures are checked with the runtime's WebCrypto (`importKey` from the
public JWK members, then `verify`), so no Rust crypto crate was added.
Authentication happens before the code or refresh token is spent, so a
refused or briefly unreachable client can retry. A public client, or any
`none` client, that sends a secret, an assertion or a Basic header with a
password gets `invalid_client`; `Basic base64(id:)` with no password is not
a credential. Key rotation is expected: changed keys are picked up on the
next fetch and revoke nothing.

## Issuer on responses

Every authorization response, success or error, carries `iss` (RFC 9207,
required by CIMD), and the authorization server metadata says
`authorization_response_iss_parameter_supported`. It also lists
`private_key_jwt` and the signing algorithms.

## Tested live

`scripts/cimd_client.py` is a CIMD client whose document is
`scripts/fixtures/cimd-smoke-client.json`, served from GitHub (no Styk
origin, so the fetch is real). It signs Ed25519 assertions in pure Python.
Its private key is public on purpose: it authenticates only this test client,
whose one redirect URI is loopback. The deploy's smoke job signs in
@smoke-beta with it (`CLIENT=cimd`). That checks the client card, the
proxied logo, `iss`, that a missing or replayed assertion is refused, and an
exchange and two refreshes. A core test keeps the fixture valid.

## Not built

Device code, domain allow and deny lists, a CIMD service for developers,
verifying `software_statement`, and revoking grants when display fields
change.
