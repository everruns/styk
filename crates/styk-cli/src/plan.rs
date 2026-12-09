//! What a Styk on Cloudflare is made of, as pure data: resource names, the
//! Worker's bindings, and which migrations are still to run. Everything here
//! is testable without an account.
//!
//! Decisions (2026-12-09):
//! - **The account is the record.** Every resource is found by a name derived
//!   from the install name, so `up` is safe to run again and there is no
//!   state file to lose. D1 `{name}`, KV `{name}`, R2 `{name}-files`, Access
//!   application and policy `{name}`.
//! - **Wrangler's migration ledger.** Migrations are recorded in
//!   `d1_migrations` exactly as `wrangler d1 migrations apply` records them,
//!   so either tool can take over from the other.
//! - **The Worker matches `wrangler.jsonc`** (bindings, rate limits, cron,
//!   compatibility date); `same_shape_as_wrangler_jsonc` holds them together.

use serde_json::{json, Value};

pub const COMPATIBILITY_DATE: &str = "2026-07-01";
pub const CRONS: &[&str] = &["* * * * *"];
/// (binding, namespace id, limit, period) as in `wrangler.jsonc`.
pub const RATE_LIMITS: &[(&str, &str, u32, u32)] = &[
    ("REGISTER_RL", "2001", 5, 60),
    ("WRITE_RL", "2002", 30, 60),
    ("PEOPLE_RL", "2003", 10, 60),
];

pub const LEDGER_DDL: &str = "CREATE TABLE IF NOT EXISTS d1_migrations(\n  id INTEGER PRIMARY KEY AUTOINCREMENT,\n  name TEXT UNIQUE,\n  applied_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP NOT NULL\n);";

/// The install's resource names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Names {
    pub worker: String,
    pub d1: String,
    pub kv: String,
    pub r2: String,
    pub access: String,
}

/// Check an install name: it becomes a Worker name, a workers.dev host
/// label and an R2 bucket name, so it must suit all three.
pub fn names(name: &str) -> Result<Names, String> {
    let ok = !name.is_empty()
        && name.len() <= 50
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-');
    if !ok {
        return Err(format!(
            "`{name}` cannot name an install: use 1 to 50 lowercase letters, digits and \
             hyphens, not starting or ending with a hyphen"
        ));
    }
    Ok(Names {
        worker: name.into(),
        d1: name.into(),
        kv: name.into(),
        r2: format!("{name}-files"),
        access: name.into(),
    })
}

/// The Worker's public origin: a custom domain, or its workers.dev host.
pub fn origin(worker: &str, domain: Option<&str>, workers_subdomain: &str) -> String {
    match domain {
        Some(d) => format!("https://{}", d.trim_end_matches('/')),
        None => format!("https://{worker}.{workers_subdomain}.workers.dev"),
    }
}

/// How people sign in, once resolved to an OIDC client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignIn {
    pub issuer: String,
    pub client_id: String,
    pub name: Option<String>,
    pub trust_email: bool,
}

/// Where the Worker's resources live.
pub struct Resources<'a> {
    pub d1_id: &'a str,
    pub kv_id: &'a str,
    pub r2: &'a str,
}

/// The `metadata` part of a Worker upload. `secrets` are only the secrets to
/// set now; every other secret already on the Worker is kept.
pub fn worker_metadata(
    origin: &str,
    sign_in: &SignIn,
    creators: Option<&str>,
    res: &Resources,
    secrets: &[(&str, &str)],
) -> Value {
    let text =
        |name: &str, value: &str| json!({ "type": "plain_text", "name": name, "text": value });
    let mut bindings = vec![
        json!({ "type": "d1", "name": "DB", "id": res.d1_id }),
        json!({ "type": "kv_namespace", "name": "KV", "namespace_id": res.kv_id }),
        json!({ "type": "r2_bucket", "name": "FILES", "bucket_name": res.r2 }),
        text("ORIGIN", origin),
        text("IDP_ISSUER", &sign_in.issuer),
        text("IDP_CLIENT_ID", &sign_in.client_id),
    ];
    if let Some(n) = &sign_in.name {
        bindings.push(text("IDP_NAME", n));
    }
    if sign_in.trust_email {
        bindings.push(text("IDP_TRUST_EMAIL", "true"));
    }
    if let Some(c) = creators {
        bindings.push(text("WORKSPACE_CREATORS", c));
    }
    for (name, ns, limit, period) in RATE_LIMITS {
        bindings.push(json!({
            "type": "ratelimit", "name": name, "namespace_id": ns,
            "simple": { "limit": limit, "period": period },
        }));
    }
    for (name, value) in secrets {
        bindings.push(json!({ "type": "secret_text", "name": name, "text": value }));
    }
    json!({
        "main_module": "index.js",
        "compatibility_date": COMPATIBILITY_DATE,
        "bindings": bindings,
        "keep_bindings": ["secret_text"],
        "observability": { "enabled": true },
        "placement": { "mode": "smart" },
    })
}

/// The migrations not yet in the ledger, in order.
pub fn pending<'a>(all: &[(&'a str, &'a str)], applied: &[String]) -> Vec<(&'a str, &'a str)> {
    all.iter()
        .filter(|(name, _)| !applied.iter().any(|a| a == name))
        .copied()
        .collect()
}

/// One migration and its ledger row, as one D1 query. The newline keeps a
/// trailing `-- comment` in the file from swallowing the INSERT.
pub fn migration_sql(name: &str, sql: &str) -> String {
    format!(
        "{sql}\nINSERT INTO d1_migrations (name) VALUES ('{}');",
        name.replace('\'', "''")
    )
}

/// The issuer of a Cloudflare Access SaaS OIDC application.
pub fn access_issuer(auth_domain: &str, client_id: &str) -> String {
    format!("https://{auth_domain}/cdn-cgi/access/sso/oidc/{client_id}")
}

/// An Access policy's `include` rules from `--allow` (emails and @domains),
/// or everyone with an email address when empty.
pub fn access_include(allow: &[String]) -> Value {
    if allow.is_empty() {
        return json!([{ "everyone": {} }]);
    }
    let rules: Vec<Value> = allow
        .iter()
        .map(|a| match a.strip_prefix('@') {
            Some(domain) => json!({ "email_domain": { "domain": domain } }),
            None => json!({ "email": { "email": a } }),
        })
        .collect();
    Value::Array(rules)
}

/// A random secret, URL-safe, from the OS.
pub fn random_secret() -> String {
    let mut b = [0u8; 32];
    getrandom::getrandom(&mut b).expect("the OS has no random source");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_derive_from_the_install_name() {
        let n = names("styk").unwrap();
        assert_eq!(n.r2, "styk-files");
        assert_eq!(n.d1, "styk");
        for bad in ["", "Styk", "-styk", "styk-", "st_yk", &"a".repeat(51)] {
            assert!(names(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn origin_is_the_domain_or_workers_dev() {
        assert_eq!(
            origin("styk", None, "acme"),
            "https://styk.acme.workers.dev"
        );
        assert_eq!(
            origin("styk", Some("board.acme.com"), "acme"),
            "https://board.acme.com"
        );
    }

    #[test]
    fn metadata_keeps_secrets_it_does_not_set() {
        let s = SignIn {
            issuer: "https://idp".into(),
            client_id: "c".into(),
            name: Some("Acme".into()),
            trust_email: true,
        };
        let r = Resources {
            d1_id: "d",
            kv_id: "k",
            r2: "styk-files",
        };
        let m = worker_metadata(
            "https://o",
            &s,
            Some("@acme.com"),
            &r,
            &[("WEBHOOK_KEY", "w")],
        );
        assert_eq!(m["keep_bindings"], json!(["secret_text"]));
        assert_eq!(m["main_module"], "index.js");
        let b = m["bindings"].as_array().unwrap();
        let find = |n: &str| b.iter().find(|x| x["name"] == n).cloned().unwrap();
        assert_eq!(find("DB")["id"], "d");
        assert_eq!(find("IDP_TRUST_EMAIL")["text"], "true");
        assert_eq!(find("WORKSPACE_CREATORS")["text"], "@acme.com");
        assert_eq!(find("WEBHOOK_KEY")["type"], "secret_text");
        assert_eq!(find("WRITE_RL")["simple"]["limit"], 30);
        let plain = worker_metadata(
            "https://o",
            &SignIn {
                name: None,
                trust_email: false,
                ..s
            },
            None,
            &r,
            &[],
        );
        let b = plain["bindings"].as_array().unwrap();
        assert!(!b
            .iter()
            .any(|x| x["type"] == "secret_text" || x["name"] == "IDP_NAME"));
    }

    #[test]
    fn pending_skips_what_the_ledger_has() {
        let all = [("a.sql", "A"), ("b.sql", "B"), ("c.sql", "C")];
        let p = pending(&all, &["a.sql".into(), "c.sql".into()]);
        assert_eq!(p, vec![("b.sql", "B")]);
    }

    #[test]
    fn a_trailing_comment_cannot_swallow_the_ledger_row() {
        let sql = migration_sql("x'y.sql", "SELECT 1; -- done");
        assert!(sql.ends_with("\nINSERT INTO d1_migrations (name) VALUES ('x''y.sql');"));
    }

    #[test]
    fn access_rules() {
        assert_eq!(access_include(&[]), json!([{ "everyone": {} }]));
        let r = access_include(&["@acme.com".into(), "ada@x.org".into()]);
        assert_eq!(r[0]["email_domain"]["domain"], "acme.com");
        assert_eq!(r[1]["email"]["email"], "ada@x.org");
        assert_eq!(
            access_issuer("acme.cloudflareaccess.com", "abc"),
            "https://acme.cloudflareaccess.com/cdn-cgi/access/sso/oidc/abc"
        );
    }

    #[test]
    fn same_shape_as_wrangler_jsonc() {
        let w = include_str!("../../styk-server/wrangler.jsonc");
        assert!(w.contains(&format!("\"compatibility_date\": \"{COMPATIBILITY_DATE}\"")));
        for c in CRONS {
            assert!(w.contains(&format!("\"{c}\"")));
        }
        for (name, ns, limit, period) in RATE_LIMITS {
            let line = format!(
                "{{ \"name\": \"{name}\", \"namespace_id\": \"{ns}\", \"simple\": {{ \"limit\": {limit}, \"period\": {period} }} }}"
            );
            assert!(w.contains(&line), "{line}");
        }
        for binding in [
            "\"binding\": \"DB\"",
            "\"binding\": \"KV\"",
            "\"binding\": \"FILES\"",
        ] {
            assert!(w.contains(binding));
        }
    }

    #[test]
    fn secrets_are_long_and_differ() {
        let (a, b) = (random_secret(), random_secret());
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
    }
}
