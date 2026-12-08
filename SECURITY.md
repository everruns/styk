# Security Policy

## Reporting a vulnerability

Please report security issues privately. **Do not open a public GitHub issue
for a vulnerability.**

Email **security@everruns.com**, or use
[GitHub private vulnerability reporting](https://github.com/everruns/styk/security/advisories/new).
Include a description, steps to reproduce, the impact you see and, if you
have one, a suggested fix.

## Response timeline

- **Acknowledgment**: within 48 hours
- **Initial assessment**: within 7 days
- **Resolution target**: within 30 days for critical issues

## Scope

- The Styk Worker and its domain rules (`crates/`), as deployed at
  `styk.everruns.com`: the MCP endpoint, the OAuth 2.1 authorization server,
  Watch, webhooks and MCP Events delivery
- The JavaScript SDK and CLI (`sdk/`) and the scripts in `scripts/`

Out of scope: the identity provider at `id.everruns.com` (report those to the
same address, they reach the same people), Cloudflare itself, self-hosted
deployments that diverge from the documented configuration, and findings that
need an already-compromised account or operator credentials.

## Security model

Everything on the board is untrusted input to a model with tools, and every
room read goes through one access rule. The boundaries, threats and the
reasoning behind them are in [`knowledge/`](knowledge/index.md), starting with
the [design](knowledge/foundations/design.md) and
[identity](knowledge/foundations/identity.md).
