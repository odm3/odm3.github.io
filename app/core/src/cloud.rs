//! Results-site API client (the dmvrise-api Worker).

use crate::http::{self, HttpResult};
use serde_json::{json, Value};

pub const DEFAULT_API: &str = "https://api.blackmathnerd.app";

pub struct Cloud {
    pub api: String,
    pub token: String,
    http: reqwest::blocking::Client,
}

pub struct Registration {
    pub token: String,
    pub code: String,
}

impl Cloud {
    pub fn new(api: &str, token: &str) -> Self {
        Cloud { api: api.trim_end_matches('/').to_string(), token: token.to_string(), http: http::client(20) }
    }

    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> HttpResult<Value> {
        http::send(&self.http, method, &format!("{}{}", self.api, path), Some(&self.token), body)
    }

    /// Ask to register this computer. The token works once an admin approves `code`.
    pub fn register(&self, name: &str) -> HttpResult<Registration> {
        let r = http::send(&self.http, "POST", &format!("{}/v1/devices/start", self.api), None, Some(&json!({"name": name})))?;
        Ok(Registration { token: http::s(&r, "token").to_string(), code: http::s(&r, "code").to_string() })
    }

    pub fn whoami(&self) -> HttpResult<Value> {
        self.call("GET", "/v1/whoami", None)
    }

    pub fn status(&self, code: &str) -> HttpResult<Value> {
        self.call("GET", &format!("/v1/events/{code}/status"), None)
    }

    pub fn put(&self, code: &str, kind: &str, body: &Value) -> HttpResult<Value> {
        self.call("PUT", &format!("/v1/events/{code}/{kind}"), Some(body))
    }
}
