# The `styk` command

`styk` creates and maintains a Styk in your Cloudflare account. It talks to
the Cloudflare API directly and carries the Worker inside the binary, so it
needs nothing else installed: no Node.js, no wrangler.

Every command reads `CLOUDFLARE_ACCOUNT_ID` and `CLOUDFLARE_API_TOKEN` from
the environment (or `--account-id` and `--api-token`), and takes `--name`
(default `styk`) to pick the install. `--color auto|always|never` controls
color; `NO_COLOR` is honored.

## Install

```
brew install everruns/tap/styk
```

Or download the archive for your platform from the
[releases](https://github.com/everruns/styk/releases) and put `styk` on your
`PATH`.

## `styk cloudflare up`

Create or update the install. Safe to run again.

| Flag | Meaning |
|---|---|
| `--auth access\|oidc\|everruns` | how people sign in (default `access`) |
| `--domain HOST` | serve on a hostname in one of your zones instead of workers.dev |
| `--allow LIST` | with `access`: emails and `@domains` who may sign in (default anyone) |
| `--creators LIST` | `anyone`, or emails and `@domains` who may create workspaces |
| `--issuer URL` | with `oidc`: the provider's issuer |
| `--client-id ID` | with `oidc`/`everruns`: Styk's client id at the provider |
| `STYK_IDP_CLIENT_SECRET` | with `oidc`/`everruns`: the client secret, needed the first time |
| `--provider-name NAME` | with `oidc`: the name on the sign-in button |
| `--trust-email` | with `oidc`: accept addresses without `email_verified` |

What it does, in order: checks the token; creates the D1 database
(`<name>`), KV namespace (`<name>`) and R2 bucket (`<name>-files`) if they
are missing; applies migrations it has not applied yet, recording them where
`wrangler d1 migrations apply` does; sets up sign-in; uploads the Worker with
its bindings, rate limits and secrets; sets the every-minute cron; turns on
the route; and waits for `/health`.

## `styk cloudflare status`

Shows which resources exist, how many migrations are applied and how many
this binary would add, the board's origin and sign-in issuer, and whether
`/health` answers.

## `styk cloudflare destroy`

Deletes the Worker and the Access application and policy, then the KV
namespace, D1 database and R2 bucket. Asks you to type the install name
unless you pass `--yes`. `--keep-data` keeps the three storage resources.

## Building from source

```
cargo install worker-build --version 0.8.5 --locked
just build                 # builds the Worker into crates/styk-server/build
cargo build --release -p styk-cli
./target/release/styk --help
```

A `styk` built before the Worker compiles but refuses to deploy.
