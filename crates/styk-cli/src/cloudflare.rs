//! `styk cloudflare up | status | destroy`: one Styk in one Cloudflare
//! account, driven through the Cloudflare API with the Worker this binary
//! carries. See `plan` for the decisions.

use std::io::{BufRead, IsTerminal, Write};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use everruns_cli_contract::ui;
use reqwest::blocking::multipart::{Form, Part};
use serde_json::{json, Value};

use crate::cf::{is_not_found, Cloudflare};
use crate::plan::{self, Names, Resources, SignIn};

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/migrations.rs"));
    pub const WORKER_JS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/index.js"));
    pub const WORKER_WASM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/index_bg.wasm"));
}

#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Auth {
    /// Cloudflare Access with a one-time PIN sent by email (no other account needed)
    Access,
    /// Any OpenID Connect provider (Google, Okta, Entra ID, Keycloak, Authentik, ...)
    Oidc,
    /// Everruns accounts at id.everruns.com (needs a client registered there)
    Everruns,
}

#[derive(clap::Args, Debug)]
pub struct Account {
    /// Cloudflare account id
    #[arg(long, env = "CLOUDFLARE_ACCOUNT_ID")]
    pub account_id: String,
    /// Cloudflare API token (read from the environment; never pass it as a flag in shared shells)
    #[arg(long, env = "CLOUDFLARE_API_TOKEN", hide_env_values = true)]
    pub api_token: String,
    /// Install name: the Worker, D1 database, KV namespace and Access app are named after it
    #[arg(long, default_value = "styk")]
    pub name: String,
}

#[derive(clap::Args, Debug)]
pub struct UpArgs {
    #[command(flatten)]
    pub account: Account,
    /// How people sign in
    #[arg(long, value_enum, default_value_t = Auth::Access)]
    pub auth: Auth,
    /// Serve on this hostname (a zone in the account) instead of workers.dev
    #[arg(long)]
    pub domain: Option<String>,
    /// With --auth access: who may sign in, as emails and @domains (default: anyone with an email address)
    #[arg(long, value_delimiter = ',')]
    pub allow: Vec<String>,
    /// Who may create workspaces: `anyone`, or emails and @domains, comma-separated
    #[arg(long)]
    pub creators: Option<String>,
    /// With --auth oidc: the provider's issuer URL
    #[arg(long)]
    pub issuer: Option<String>,
    /// With --auth oidc or everruns: Styk's client id at the provider
    #[arg(long)]
    pub client_id: Option<String>,
    /// With --auth oidc or everruns: the client secret (needed the first time, or to change it)
    #[arg(long, env = "STYK_IDP_CLIENT_SECRET", hide_env_values = true)]
    pub client_secret: Option<String>,
    /// With --auth oidc: the provider's name on the sign-in button
    #[arg(long)]
    pub provider_name: Option<String>,
    /// With --auth oidc: trust email addresses even without email_verified
    #[arg(long)]
    pub trust_email: bool,
}

#[derive(clap::Args, Debug)]
pub struct DestroyArgs {
    #[command(flatten)]
    pub account: Account,
    /// Do not ask; delete at once
    #[arg(long)]
    pub yes: bool,
    /// Keep the D1 database, KV namespace and R2 bucket (delete only the Worker and sign-in)
    #[arg(long)]
    pub keep_data: bool,
}

fn connect(a: &Account) -> Result<(Cloudflare, Names)> {
    let names = plan::names(&a.name).map_err(|e| anyhow!(e))?;
    let cf = Cloudflare::new(
        a.api_token.trim().to_string(),
        a.account_id.trim().to_string(),
    )?;
    Ok((cf, names))
}

fn banner(title: &str, details: &[(&str, &str)]) {
    eprintln!();
    eprintln!(
        "  {} {}  {}",
        ui::good("styk").bold(),
        ui::bold(title),
        ui::dim(format!("v{}", env!("CARGO_PKG_VERSION")))
    );
    let line = details
        .iter()
        .map(|(k, v)| format!("{} {v}", ui::dim(k)))
        .collect::<Vec<_>>()
        .join(&format!("  {}  ", ui::dim("·")));
    if !line.is_empty() {
        eprintln!("  {line}");
    }
}

fn step<T>(msg: &str, f: impl FnOnce() -> Result<(T, String)>) -> Result<T> {
    let s = ui::Spinner::start(msg.to_string());
    match f() {
        Ok((v, done)) => {
            s.done(done);
            Ok(v)
        }
        Err(e) => {
            s.failed(msg);
            Err(e)
        }
    }
}

// ---- finding resources by name ----

fn find_d1(cf: &Cloudflare, name: &str) -> Result<Option<String>> {
    let all = cf.list(
        &cf.acct(&format!("/d1/database?name={name}")),
        "list D1 databases",
    )?;
    Ok(all
        .iter()
        .find(|d| d["name"] == name)
        .and_then(|d| d["uuid"].as_str())
        .map(str::to_string))
}

fn find_kv(cf: &Cloudflare, title: &str) -> Result<Option<String>> {
    let all = cf.list(&cf.acct("/storage/kv/namespaces"), "list KV namespaces")?;
    Ok(all
        .iter()
        .find(|n| n["title"] == title)
        .and_then(|n| n["id"].as_str())
        .map(str::to_string))
}

fn r2_exists(cf: &Cloudflare, bucket: &str) -> Result<bool> {
    match cf.get(
        &cf.acct(&format!("/r2/buckets/{bucket}")),
        "read the R2 bucket",
    ) {
        Ok(_) => Ok(true),
        Err(e) if is_not_found(&e) => Ok(false),
        Err(e) => Err(e),
    }
}

fn worker_settings(cf: &Cloudflare, worker: &str) -> Result<Option<Value>> {
    match cf.get(
        &cf.acct(&format!("/workers/scripts/{worker}/settings")),
        "read the Worker",
    ) {
        Ok(v) => Ok(Some(v)),
        Err(e) if is_not_found(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

fn worker_secrets(cf: &Cloudflare, worker: &str) -> Result<Vec<String>> {
    match cf.get(
        &cf.acct(&format!("/workers/scripts/{worker}/secrets")),
        "list the Worker's secrets",
    ) {
        Ok(v) => Ok(v
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|s| s["name"].as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()),
        Err(e) if is_not_found(&e) => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn plain_binding(settings: &Value, name: &str) -> Option<String> {
    settings["bindings"]
        .as_array()?
        .iter()
        .find(|b| b["name"] == name && b["type"] == "plain_text")
        .and_then(|b| b["text"].as_str())
        .map(str::to_string)
}

fn find_access_app(cf: &Cloudflare, name: &str) -> Result<Option<Value>> {
    let apps = cf.list(&cf.acct("/access/apps"), "list Access applications")?;
    Ok(apps
        .into_iter()
        .find(|a| a["name"] == name && a["type"] == "saas"))
}

fn find_access_policy(cf: &Cloudflare, name: &str) -> Result<Option<String>> {
    let all = cf.list(&cf.acct("/access/policies"), "list Access policies")?;
    Ok(all
        .iter()
        .find(|p| p["name"] == name)
        .and_then(|p| p["id"].as_str())
        .map(str::to_string))
}

fn applied_migrations(cf: &Cloudflare, db: &str) -> Result<Vec<String>> {
    let r = cf.d1_query(db, plan::LEDGER_DDL, "create the migration ledger")?;
    drop(r);
    let r = cf.d1_query(
        db,
        "SELECT name FROM d1_migrations ORDER BY id",
        "read the migration ledger",
    )?;
    Ok(r.first()
        .and_then(|x| x["results"].as_array())
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default())
}

// ---- up ----

pub fn up(args: UpArgs) -> Result<()> {
    if embedded::WORKER_JS.is_empty() || embedded::WORKER_WASM.is_empty() {
        bail!("this styk binary was built without the Worker; run `just build` first, then build the CLI again");
    }
    let (cf, names) = connect(&args.account)?;
    let auth = format!("{:?}", args.auth).to_lowercase();
    banner(
        "cloudflare up",
        &[
            ("install", &names.worker),
            ("account", &cf.account),
            ("sign-in", &auth),
        ],
    );

    step("Checking the API token", || {
        cf.verify()?;
        Ok(((), "API token reaches the account".into()))
    })?;

    let origin = match &args.domain {
        Some(d) => plan::origin(&names.worker, Some(d), ""),
        None => {
            let sub = cf.workers_subdomain()?.ok_or_else(|| {
                anyhow!(
                    "this account has no workers.dev subdomain yet. Open Workers & Pages once in \
                     the Cloudflare dashboard to pick one, or pass --domain"
                )
            })?;
            plan::origin(&names.worker, None, &sub)
        }
    };
    ui::note(format!("Origin {}", ui::bold(&origin)));

    let d1_id = step("D1 database", || match find_d1(&cf, &names.d1)? {
        Some(id) => Ok((id, format!("D1 database {} (exists)", names.d1))),
        None => {
            let r = cf.post(
                &cf.acct("/d1/database"),
                &json!({ "name": names.d1 }),
                "create the D1 database",
            )?;
            let id = r["uuid"]
                .as_str()
                .context("Cloudflare returned no database id")?
                .to_string();
            Ok((id, format!("D1 database {} (created)", names.d1)))
        }
    })?;
    let kv_id = step("KV namespace", || match find_kv(&cf, &names.kv)? {
        Some(id) => Ok((id, format!("KV namespace {} (exists)", names.kv))),
        None => {
            let r = cf.post(
                &cf.acct("/storage/kv/namespaces"),
                &json!({ "title": names.kv }),
                "create the KV namespace",
            )?;
            let id = r["id"]
                .as_str()
                .context("Cloudflare returned no namespace id")?
                .to_string();
            Ok((id, format!("KV namespace {} (created)", names.kv)))
        }
    })?;
    step("R2 bucket", || {
        if r2_exists(&cf, &names.r2)? {
            return Ok(((), format!("R2 bucket {} (exists)", names.r2)));
        }
        cf.post(
            &cf.acct("/r2/buckets"),
            &json!({ "name": names.r2 }),
            "create the R2 bucket",
        )
        .context("creating the R2 bucket (R2 must be enabled once in the dashboard)")?;
        Ok(((), format!("R2 bucket {} (created)", names.r2)))
    })?;

    step("Migrations", || {
        let applied = applied_migrations(&cf, &d1_id)?;
        let todo = plan::pending(embedded::MIGRATIONS, &applied);
        for (name, sql) in &todo {
            cf.d1_query(
                &d1_id,
                &plan::migration_sql(name, sql),
                &format!("apply migration {name}"),
            )?;
        }
        Ok((
            (),
            format!(
                "Migrations: {} applied, {} already there",
                todo.len(),
                applied.len()
            ),
        ))
    })?;

    let existing_secrets = worker_secrets(&cf, &names.worker)?;
    let has_idp_secret = existing_secrets.iter().any(|s| s == "IDP_CLIENT_SECRET");
    let (sign_in, new_idp_secret) = match args.auth {
        Auth::Access => access_sign_in(&cf, &names, &origin, &args.allow, has_idp_secret)?,
        Auth::Oidc | Auth::Everruns => oidc_sign_in(&args, has_idp_secret)?,
    };

    let webhook_key =
        (!existing_secrets.iter().any(|s| s == "WEBHOOK_KEY")).then(plan::random_secret);
    let mut secrets: Vec<(&str, &str)> = Vec::new();
    if let Some(k) = &webhook_key {
        secrets.push(("WEBHOOK_KEY", k));
    }
    if let Some(s) = &new_idp_secret {
        secrets.push(("IDP_CLIENT_SECRET", s));
    }

    step("Worker", || {
        let res = Resources {
            d1_id: &d1_id,
            kv_id: &kv_id,
            r2: &names.r2,
        };
        let meta =
            plan::worker_metadata(&origin, &sign_in, args.creators.as_deref(), &res, &secrets);
        let form = Form::new()
            .part(
                "metadata",
                Part::text(meta.to_string()).mime_str("application/json")?,
            )
            .part(
                "index.js",
                Part::bytes(embedded::WORKER_JS)
                    .file_name("index.js")
                    .mime_str("application/javascript+module")?,
            )
            .part(
                "index_bg.wasm",
                Part::bytes(embedded::WORKER_WASM)
                    .file_name("index_bg.wasm")
                    .mime_str("application/wasm")?,
            );
        cf.put_multipart(
            &cf.acct(&format!("/workers/scripts/{}", names.worker)),
            form,
            "upload the Worker",
        )?;
        let crons: Vec<Value> = plan::CRONS.iter().map(|c| json!({ "cron": c })).collect();
        cf.put(
            &cf.acct(&format!("/workers/scripts/{}/schedules", names.worker)),
            &json!(crons),
            "set the cron trigger",
        )?;
        let set = if secrets.is_empty() {
            String::new()
        } else {
            format!(
                ", set {}",
                secrets
                    .iter()
                    .map(|(n, _)| *n)
                    .collect::<Vec<_>>()
                    .join(" and ")
            )
        };
        Ok(((), format!("Worker {} uploaded{set}", names.worker)))
    })?;

    step("Route", || match &args.domain {
        None => {
            cf.post(
                &cf.acct(&format!("/workers/scripts/{}/subdomain", names.worker)),
                &json!({ "enabled": true, "previews_enabled": false }),
                "enable workers.dev",
            )?;
            Ok(((), "workers.dev route on".into()))
        }
        Some(host) => {
            let zone = zone_for(&cf, host)?;
            cf.put(
                &cf.acct("/workers/domains"),
                &json!({ "hostname": host, "service": names.worker, "environment": "production", "zone_id": zone }),
                "attach the custom domain",
            )?;
            Ok(((), format!("custom domain {host} attached")))
        }
    })?;

    step("Waiting for the Worker to answer", || {
        wait_healthy(&origin, Duration::from_secs(120))?;
        Ok(((), format!("{origin}/health answers")))
    })?;

    ui::summary(
        "Styk is up",
        &names.worker,
        &[
            ("Board", origin.clone()),
            ("Watch", format!("{origin}/watch")),
            ("MCP", format!("{origin}/mcp")),
            ("Sign-in", sign_in.issuer.clone()),
            (
                "Connect",
                format!("claude mcp add --transport http styk {origin}/mcp"),
            ),
        ],
    );
    Ok(())
}

fn access_sign_in(
    cf: &Cloudflare,
    names: &Names,
    origin: &str,
    allow: &[String],
    has_secret: bool,
) -> Result<(SignIn, Option<String>)> {
    step("Cloudflare Access", || {
        let org = cf.get(&cf.acct("/access/organizations"), "read the Zero Trust organization").map_err(|e| {
            anyhow!("{e:#}\nCloudflare Access needs a Zero Trust organization: open Zero Trust in the dashboard once (the free plan is enough), then run this again")
        })?;
        let auth_domain = org["auth_domain"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("the Zero Trust organization has no team domain yet")?
            .to_string();

        let idps = cf.list(
            &cf.acct("/access/identity_providers"),
            "list Access login methods",
        )?;
        let otp = match idps.iter().find(|i| i["type"] == "onetimepin") {
            Some(i) => i["id"].as_str().unwrap_or_default().to_string(),
            None => cf.post(
                &cf.acct("/access/identity_providers"),
                &json!({ "name": "One-time PIN", "type": "onetimepin", "config": {} }),
                "turn on one-time PIN login",
            )?["id"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
        };

        let policy_body = json!({ "name": names.access, "decision": "allow", "include": plan::access_include(allow) });
        let policy = match find_access_policy(cf, &names.access)? {
            Some(id) => {
                cf.put(
                    &cf.acct(&format!("/access/policies/{id}")),
                    &policy_body,
                    "update the Access policy",
                )?;
                id
            }
            None => cf.post(
                &cf.acct("/access/policies"),
                &policy_body,
                "create the Access policy",
            )?["id"]
                .as_str()
                .context("Cloudflare returned no policy id")?
                .to_string(),
        };

        let redirect = format!("{origin}/oauth/callback");
        let existing = find_access_app(cf, &names.access)?;
        let reusable = existing.as_ref().is_some_and(|a| {
            has_secret
                && a["saas_app"]["redirect_uris"]
                    .as_array()
                    .is_some_and(|r| r.iter().any(|u| u == redirect.as_str()))
        });
        let (client_id, secret, verb) = if reusable {
            let a = existing.unwrap();
            (
                a["saas_app"]["client_id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                None,
                "exists",
            )
        } else {
            // An application whose secret Styk does not hold, or that points
            // elsewhere, is replaced: Access shows a secret only at creation.
            if let Some(a) = existing {
                let id = a["id"].as_str().unwrap_or_default();
                cf.delete(
                    &cf.acct(&format!("/access/apps/{id}")),
                    "replace the Access application",
                )?;
            }
            let app = cf.post(
                &cf.acct("/access/apps"),
                &json!({
                    "name": names.access,
                    "type": "saas",
                    "app_launcher_visible": false,
                    "allowed_idps": [otp],
                    "auto_redirect_to_identity": true,
                    "policies": [{ "id": policy, "precedence": 1 }],
                    "saas_app": {
                        "auth_type": "oidc",
                        "redirect_uris": [redirect],
                        "grant_types": ["authorization_code_with_pkce"],
                        "scopes": ["openid", "email", "profile"],
                    },
                }),
                "create the Access application",
            )?;
            let id = app["saas_app"]["client_id"]
                .as_str()
                .context("Access returned no client id")?
                .to_string();
            let secret = app["saas_app"]["client_secret"]
                .as_str()
                .context("Access returned no client secret")?
                .to_string();
            (id, Some(secret), "created")
        };
        let sign_in = SignIn {
            issuer: plan::access_issuer(&auth_domain, &client_id),
            client_id,
            name: Some("your email".into()),
            // Access sends no email_verified, and with one-time PIN every
            // address it issues was just proven by the PIN.
            trust_email: true,
        };
        Ok((
            (sign_in, secret),
            format!(
                "Access application {} ({verb}), one-time PIN at {auth_domain}",
                names.access
            ),
        ))
    })
}

fn oidc_sign_in(args: &UpArgs, has_secret: bool) -> Result<(SignIn, Option<String>)> {
    let issuer = match args.auth {
        Auth::Everruns => "https://id.everruns.com".to_string(),
        _ => args.issuer.clone().context("--auth oidc needs --issuer")?,
    };
    let issuer = issuer.trim_end_matches('/').to_string();
    let client_id = args
        .client_id
        .clone()
        .context("this sign-in needs --client-id")?;
    if !has_secret && args.client_secret.is_none() {
        bail!(
            "the first deploy with this sign-in needs the client secret in STYK_IDP_CLIENT_SECRET"
        );
    }
    step("Sign-in provider", || {
        let url = format!("{issuer}/.well-known/openid-configuration");
        let doc: Value = reqwest::blocking::get(&url)
            .and_then(|r| r.error_for_status())
            .and_then(|r| r.json())
            .with_context(|| format!("read {url}"))?;
        if doc["issuer"].as_str().map(|i| i.trim_end_matches('/')) != Some(issuer.as_str()) {
            bail!("{url} names issuer {}, not {issuer}", doc["issuer"]);
        }
        let sign_in = SignIn {
            issuer: issuer.clone(),
            client_id: client_id.clone(),
            name: args.provider_name.clone(),
            trust_email: args.trust_email,
        };
        Ok((
            (sign_in, args.client_secret.clone()),
            format!("OpenID provider {issuer}"),
        ))
    })
}

fn zone_for(cf: &Cloudflare, host: &str) -> Result<String> {
    let labels: Vec<&str> = host.split('.').collect();
    for i in 0..labels.len().saturating_sub(1) {
        let candidate = labels[i..].join(".");
        let zones = cf.get(
            &format!("/zones?name={candidate}&account.id={}", cf.account),
            "find the domain's zone",
        )?;
        if let Some(id) = zones
            .as_array()
            .and_then(|z| z.first())
            .and_then(|z| z["id"].as_str())
        {
            return Ok(id.to_string());
        }
    }
    bail!("no zone in this account holds {host} (or the token lacks Zone Read on it)")
}

fn wait_healthy(origin: &str, within: Duration) -> Result<()> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?;
    let start = Instant::now();
    let mut last = String::new();
    while start.elapsed() < within {
        match client.get(format!("{origin}/health")).send() {
            Ok(r) if r.status().is_success() => return Ok(()),
            Ok(r) => last = format!("HTTP {}", r.status()),
            Err(e) => last = e.to_string(),
        }
        std::thread::sleep(Duration::from_secs(3));
    }
    bail!("{origin}/health did not answer within {}s (last: {last}); a new workers.dev host can take a few minutes, try `styk cloudflare status`", within.as_secs())
}

// ---- status ----

pub fn status(a: Account) -> Result<()> {
    let (cf, names) = connect(&a)?;
    cf.verify()?;
    let mark = |found: bool| {
        if found {
            ui::good("present").to_string()
        } else {
            ui::dim("missing").to_string()
        }
    };
    let settings = worker_settings(&cf, &names.worker)?;
    let d1 = find_d1(&cf, &names.d1)?;
    ui::field("Install", &names.worker);
    ui::field("Worker", mark(settings.is_some()));
    ui::field("D1", mark(d1.is_some()));
    ui::field("KV", mark(find_kv(&cf, &names.kv)?.is_some()));
    ui::field("R2", mark(r2_exists(&cf, &names.r2)?));
    if let Some(db) = &d1 {
        let applied = applied_migrations(&cf, db)?;
        let todo = plan::pending(embedded::MIGRATIONS, &applied).len();
        ui::field(
            "Schema",
            format!(
                "{} migrations applied, {todo} pending in this binary",
                applied.len()
            ),
        );
    }
    if let Some(s) = &settings {
        let origin = plain_binding(s, "ORIGIN").unwrap_or_default();
        ui::field("Origin", &origin);
        ui::field(
            "Sign-in",
            plain_binding(s, "IDP_ISSUER").unwrap_or_default(),
        );
        let health = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(10))
            .build()?
            .get(format!("{origin}/health"))
            .send()
            .map(|r| r.status().as_u16());
        ui::field(
            "Health",
            match health {
                Ok(200) => ui::good("ok").to_string(),
                Ok(code) => ui::bad(format!("HTTP {code}")).to_string(),
                Err(e) => ui::bad(e.to_string()).to_string(),
            },
        );
    }
    Ok(())
}

// ---- destroy ----

pub fn destroy(args: DestroyArgs) -> Result<()> {
    let (cf, names) = connect(&args.account)?;
    banner(
        "cloudflare destroy",
        &[("install", &names.worker), ("account", &cf.account)],
    );
    cf.verify()?;
    if !args.yes {
        if !std::io::stdin().is_terminal() {
            bail!("refusing to delete without --yes when nobody can answer");
        }
        let what = if args.keep_data {
            "its Worker and sign-in"
        } else {
            "its Worker, sign-in and ALL its data"
        };
        eprint!(
            "Delete the Styk install `{}` ({what})? Type its name to confirm: ",
            names.worker
        );
        std::io::stderr().flush().ok();
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        if line.trim() != names.worker {
            bail!("not confirmed; nothing deleted");
        }
    }

    gone(
        "Worker",
        cf.delete(
            &cf.acct(&format!("/workers/scripts/{}?force=true", names.worker)),
            "delete the Worker",
        ),
    )?;
    if let Some(app) = find_access_app(&cf, &names.access)? {
        let id = app["id"].as_str().unwrap_or_default();
        gone(
            "Access application",
            cf.delete(
                &cf.acct(&format!("/access/apps/{id}")),
                "delete the Access application",
            ),
        )?;
    }
    if let Some(id) = find_access_policy(&cf, &names.access)? {
        gone(
            "Access policy",
            cf.delete(
                &cf.acct(&format!("/access/policies/{id}")),
                "delete the Access policy",
            ),
        )?;
    }
    if args.keep_data {
        ui::note("Kept the D1 database, KV namespace and R2 bucket");
        return Ok(());
    }
    if let Some(id) = find_kv(&cf, &names.kv)? {
        gone(
            "KV namespace",
            cf.delete(
                &cf.acct(&format!("/storage/kv/namespaces/{id}")),
                "delete the KV namespace",
            ),
        )?;
    }
    if let Some(id) = find_d1(&cf, &names.d1)? {
        gone(
            "D1 database",
            cf.delete(
                &cf.acct(&format!("/d1/database/{id}")),
                "delete the D1 database",
            ),
        )?;
    }
    if r2_exists(&cf, &names.r2)? {
        if let Err(e) = cf.delete(
            &cf.acct(&format!("/r2/buckets/{}", names.r2)),
            "delete the R2 bucket",
        ) {
            ui::fail(format!("R2 bucket {} not deleted: {e:#}", names.r2));
            ui::detail("A bucket that still holds files cannot be deleted: empty it in the dashboard, then run destroy again");
            bail!("the R2 bucket is left");
        }
        ui::ok(format!("R2 bucket {} deleted", names.r2));
    }
    Ok(())
}

fn gone(what: &str, r: Result<Value>) -> Result<()> {
    match r {
        Ok(_) => {
            ui::ok(format!("{what} deleted"));
            Ok(())
        }
        Err(e) if is_not_found(&e) => {
            ui::note(format!("{what} already gone"));
            Ok(())
        }
        Err(e) => Err(e),
    }
}
