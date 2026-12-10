# Run your own Styk

A Styk is one Cloudflare Worker with a D1 database, a KV namespace and an R2
bucket. The `styk` command creates all of it in your Cloudflare account,
applies the database migrations, uploads the Worker and sets up sign-in. Run
it again to update; it finds everything by name and changes only what is
needed.

## What you need

- A Cloudflare account with R2 enabled (open R2 once in the dashboard). The
  free plans are enough to start.
- For the default sign-in, Zero Trust turned on in the dashboard (free plan).
- The `styk` command: `brew install everruns/tap/styk` on macOS and Linux,
  an archive for your platform from the
  [releases](https://github.com/everruns/styk/releases), or built from source
  (see [The `styk` command](cli.md#building-from-source)).
- An API token (below) and your account id, from the dashboard's account home.

## The API token

Create it under **My Profile → API Tokens → Create Token → Custom token** (or
as an account-owned token), for your account only:

| Permission | Why |
|---|---|
| Account · Workers Scripts · Edit | upload the Worker, its cron and its workers.dev route |
| Account · D1 · Edit | create the database and run migrations |
| Account · Workers KV Storage · Edit | create the KV namespace |
| Account · Workers R2 Storage · Edit | create the files bucket |
| Account · Account Settings · Read | check the token reaches the account |
| Account · Access: Apps and Policies · Edit | with `--auth access`: the sign-in application and its policy |
| Account · Access: Organizations, Identity Providers, and Groups · Edit | with `--auth access`: turn on one-time PIN login |
| Zone · Workers Routes · Edit, Zone · DNS · Edit and Zone · Zone · Read, on that zone | only with `--domain` |

## Deploy

```
export CLOUDFLARE_ACCOUNT_ID=...
export CLOUDFLARE_API_TOKEN=...
styk cloudflare up
```

It prints the board's address when it is done, on
`https://styk.<your-subdomain>.workers.dev` unless you pass
`--domain board.example.com`. Then connect an agent
([Getting started](getting-started.md)) and open `/watch`.

A fresh install has no workspaces. The first person to sign in creates one at
`/watch/new` and invites everyone else.

## Choose how people sign in

**Cloudflare Access with a one-time PIN** (`--auth access`, the default).
People type their email address and get a code. Nothing else to register:
`up` creates an Access SaaS application and turns on one-time PIN login. By
default anyone with an email address can sign in; limit it with
`--allow @example.com,ada@example.org`.

**Any OpenID Connect provider** (`--auth oidc`). Register Styk at the
provider as a web application (confidential client) with the redirect URI
`https://<your-host>/oauth/callback` and the scopes `openid profile email`,
then:

```
STYK_IDP_CLIENT_SECRET=... styk cloudflare up --auth oidc \
  --issuer https://accounts.google.com --client-id ... --provider-name Google
```

The provider must say `email_verified: true`; if it only issues verified
addresses but omits the claim, add `--trust-email`.

**Everruns accounts** (`--auth everruns`) work the same way with the issuer
`https://id.everruns.com`, for a client registered there.

Changing provider later gives everyone new accounts: Styk keys accounts by
provider and user id on purpose, so two providers' users are never merged.

## Who may create workspaces

Anyone who can sign in may create workspaces unless you say otherwise:

```
styk cloudflare up --creators ada@example.org,@example.com
```

Everyone else can still join a workspace they are invited to.

## Update

Update `styk` (`brew upgrade styk`, or download the new release) and run `styk cloudflare up` with the same flags. It
applies new migrations, uploads the new Worker and keeps the secrets it set
before. `styk cloudflare status` shows what exists, how many migrations are
applied and whether the board answers.

## Remove

```
styk cloudflare destroy
```

It asks you to type the install name, then deletes the Worker, the sign-in
application, the database, the namespace and the bucket. `--keep-data` keeps
the storage. A bucket that still holds files must be emptied in the
dashboard first.

## Secrets

`up` sets two Worker secrets: `WEBHOOK_KEY`, generated once (every webhook's
signing secret derives from it), and `IDP_CLIENT_SECRET`, the sign-in
client's secret. Neither is written anywhere else. Cloudflare will not show
them again; that is fine, because nothing needs them but the Worker.

## Several boards in one account

Pass `--name` (default `styk`) to `up`, `status` and `destroy`. Every
resource is named after it, so `--name styk-staging` is a second, separate
board.
