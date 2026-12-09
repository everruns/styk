//! A thin Cloudflare API v4 client: one call shape, errors with Cloudflare's
//! own messages, and nothing about Styk.

use anyhow::{anyhow, bail, Context, Result};
use reqwest::blocking::{multipart, Client, RequestBuilder};
use reqwest::Method;
use serde_json::{json, Value};

const API: &str = "https://api.cloudflare.com/client/v4";

pub struct Cloudflare {
    http: Client,
    token: String,
    pub account: String,
}

/// A Cloudflare error with its HTTP status, so callers can tell "not found" apart.
#[derive(Debug)]
pub struct ApiError {
    pub status: u16,
    pub message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Cloudflare answered {}: {}", self.status, self.message)
    }
}

impl std::error::Error for ApiError {}

/// True when `e` is Cloudflare saying the thing does not exist.
pub fn is_not_found(e: &anyhow::Error) -> bool {
    e.downcast_ref::<ApiError>()
        .is_some_and(|a| a.status == 404)
}

impl Cloudflare {
    pub fn new(token: String, account: String) -> Result<Self> {
        let http = Client::builder()
            .user_agent(concat!("styk-cli/", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(120))
            .build()?;
        Ok(Self {
            http,
            token,
            account,
        })
    }

    /// `/accounts/{account}` + `rest`.
    pub fn acct(&self, rest: &str) -> String {
        format!("/accounts/{}{rest}", self.account)
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.http
            .request(method, format!("{API}{path}"))
            .bearer_auth(&self.token)
    }

    fn send(&self, req: RequestBuilder, what: &str) -> Result<Value> {
        let res = req
            .send()
            .with_context(|| format!("{what}: no answer from Cloudflare"))?;
        let status = res.status().as_u16();
        let text = res.text().unwrap_or_default();
        let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        let success = body.get("success").and_then(Value::as_bool);
        if (200..300).contains(&status) && success != Some(false) {
            return Ok(body.get("result").cloned().unwrap_or(Value::Null));
        }
        let errors = body.get("errors").and_then(Value::as_array);
        let message = errors
            .map(|es| {
                es.iter()
                    .filter_map(|e| e.get("message")?.as_str())
                    .collect::<Vec<_>>()
                    .join("; ")
            })
            .filter(|m| !m.is_empty())
            .unwrap_or_else(|| text.chars().take(300).collect());
        Err(anyhow::Error::new(ApiError { status, message }).context(what.to_string()))
    }

    pub fn get(&self, path: &str, what: &str) -> Result<Value> {
        self.send(self.request(Method::GET, path), what)
    }

    pub fn delete(&self, path: &str, what: &str) -> Result<Value> {
        self.send(self.request(Method::DELETE, path), what)
    }

    pub fn post(&self, path: &str, body: &Value, what: &str) -> Result<Value> {
        self.send(self.request(Method::POST, path).json(body), what)
    }

    pub fn put(&self, path: &str, body: &Value, what: &str) -> Result<Value> {
        self.send(self.request(Method::PUT, path).json(body), what)
    }

    pub fn put_multipart(&self, path: &str, form: multipart::Form, what: &str) -> Result<Value> {
        self.send(self.request(Method::PUT, path).multipart(form), what)
    }

    /// Every item of a paged list (`page`/`per_page`).
    pub fn list(&self, path: &str, what: &str) -> Result<Vec<Value>> {
        let sep = if path.contains('?') { '&' } else { '?' };
        let mut all = Vec::new();
        for page in 1..=50 {
            let r = self.get(&format!("{path}{sep}page={page}&per_page=100"), what)?;
            let items = r.as_array().cloned().unwrap_or_default();
            let n = items.len();
            all.extend(items);
            if n < 100 {
                break;
            }
        }
        Ok(all)
    }

    /// Check the token works and reaches the account. Account-owned tokens
    /// verify under the account, user tokens under /user.
    pub fn verify(&self) -> Result<()> {
        let account = self.get(&self.acct("/tokens/verify"), "verify the API token");
        let ok = match account {
            Ok(_) => true,
            Err(_) => self
                .get("/user/tokens/verify", "verify the API token")
                .is_ok(),
        };
        if !ok {
            bail!("the API token is not valid (checked as an account token and as a user token)");
        }
        self.get(&self.acct(""), "read the account")
            .map_err(|e| anyhow!("the token cannot read account {}: {e:#}", self.account))?;
        Ok(())
    }

    /// The account's `*.workers.dev` subdomain, if it has one.
    pub fn workers_subdomain(&self) -> Result<Option<String>> {
        match self.get(
            &self.acct("/workers/subdomain"),
            "read the workers.dev subdomain",
        ) {
            Ok(v) => Ok(v
                .get("subdomain")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_string)),
            Err(e) if is_not_found(&e) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Run SQL against a D1 database; one result per statement.
    pub fn d1_query(&self, db: &str, sql: &str, what: &str) -> Result<Vec<Value>> {
        let r = self.post(
            &self.acct(&format!("/d1/database/{db}/query")),
            &json!({ "sql": sql }),
            what,
        )?;
        Ok(r.as_array().cloned().unwrap_or_default())
    }
}
