//! Small JSON-over-HTTP helpers shared by the C2 and results-site clients.

use serde_json::Value;
use std::time::Duration;

#[derive(Debug, Clone)]
pub enum HttpError {
    /// The server answered with an error status. `msg` is its `error`/`title` text when it sent one.
    Status { status: u16, url: String, msg: String },
    /// No answer: offline, refused, DNS, timeout.
    Net(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Status { status, msg, .. } if !msg.is_empty() => write!(f, "{status} {msg}"),
            HttpError::Status { status, url, .. } => write!(f, "{status} from {url}"),
            HttpError::Net(m) => write!(f, "{m}"),
        }
    }
}

impl HttpError {
    pub fn status(&self) -> Option<u16> {
        match self {
            HttpError::Status { status, .. } => Some(*status),
            HttpError::Net(_) => None,
        }
    }
}

pub type HttpResult<T> = Result<T, HttpError>;

pub fn client(timeout_secs: u64) -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .connect_timeout(Duration::from_secs(8))
        .user_agent(concat!("c2-publisher-desktop/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("http client")
}

pub fn send(
    http: &reqwest::blocking::Client,
    method: &str,
    url: &str,
    token: Option<&str>,
    body: Option<&Value>,
) -> HttpResult<Value> {
    send_h(http, method, url, token, body, &[])
}

pub fn send_h(
    http: &reqwest::blocking::Client,
    method: &str,
    url: &str,
    token: Option<&str>,
    body: Option<&Value>,
    headers: &[(&str, &str)],
) -> HttpResult<Value> {
    let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::GET);
    let mut rq = http.request(m, url).header("Accept", "application/json");
    for (k, v) in headers.iter().filter(|(_, v)| !v.is_empty()) {
        rq = rq.header(*k, *v);
    }
    if let Some(t) = token.filter(|t| !t.is_empty()) {
        rq = rq.bearer_auth(t);
    }
    if let Some(b) = body {
        rq = rq.json(b);
    }
    let resp = rq.send().map_err(|e| HttpError::Net(short_err(&e)))?;
    let status = resp.status().as_u16();
    let text = resp.text().unwrap_or_default();
    let val: Value = if text.trim().is_empty() {
        Value::Null
    } else {
        match serde_json::from_str(&text) {
            Ok(v) => v,
            // Our servers always answer JSON. Anything else is a captive portal or a network filter's block
            // page standing in for the real answer: treat it like no connection, so another address is tried.
            Err(_) => return Err(HttpError::Net(format!("got a web page instead of the server's answer ({status}); a network filter or sign-in page?"))),
        }
    };
    if status >= 400 {
        let msg = val
            .get("error")
            .or_else(|| val.get("title"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim_end_matches('.')
            .to_string();
        return Err(HttpError::Status { status, url: url.to_string(), msg });
    }
    Ok(val)
}

fn short_err(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "timed out".into()
    } else if e.is_connect() {
        "couldn't connect".into()
    } else {
        let s = e.to_string();
        s.chars().take(160).collect()
    }
}

/// Text form of a JSON id that may be a number or a string.
pub fn id_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}
