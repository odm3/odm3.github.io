//! Results-site API client (the dmvrise-api Worker).

use crate::http::{self, HttpError, HttpResult};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};

pub const DEFAULT_API: &str = "https://api.blackmathnerd.app";

/// Other addresses of the same API, tried in order when the main one can't be reached (venue and school
/// web filters that block blackmathnerd.app often allow these): the Worker's own workers.dev address, and a
/// pass-through on the results site's pages.dev address.
pub const FALLBACK_APIS: &[&str] = &[
    "https://dmvrise-api.odm3productions.workers.dev",
    "https://dmvrise-results.pages.dev/api",
];

/// Index into the address list of the one that last worked, shared by every client in the process.
static PREFERRED: AtomicUsize = AtomicUsize::new(0);

pub struct Cloud {
    pub api: String,
    pub token: String,
    /// Proof this computer is approved in the event's C2 (see `claim_for`); sent as X-C2-Claim.
    pub claim: String,
    /// The event's release code, when this computer has one; lets a rebuilt C2 take the event back.
    pub release: String,
    /// Other addresses to try when `api` can't be reached (FALLBACK_APIS for the real site).
    pub fallbacks: Vec<String>,
    http: reqwest::blocking::Client,
}

/// sha256("c2claim:v1:<event code>:<C2 event GUID>"), lowercase hex. The GUID never leaves this computer.
pub fn claim_for(code: &str, c2_event_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let d = Sha256::digest(format!("c2claim:v1:{}:{}", code.to_lowercase(), c2_event_id.to_lowercase()).as_bytes());
    d.iter().map(|b| format!("{b:02x}")).collect()
}

pub struct Registration {
    pub token: String,
    pub code: String,
}

impl Cloud {
    pub fn new(api: &str, token: &str) -> Self {
        Cloud { api: api.trim_end_matches('/').to_string(), token: token.to_string(), claim: String::new(),
                release: String::new(),
                fallbacks: if api.trim_end_matches('/') == DEFAULT_API { FALLBACK_APIS.iter().map(|s| s.to_string()).collect() } else { vec![] },
                http: http::client(20) }
    }

    fn bases(&self) -> Vec<String> {
        let mut v = vec![self.api.clone()];
        v.extend(self.fallbacks.iter().cloned());
        v
    }

    /// The address requests currently go to (the main one, or the fallback that last worked).
    pub fn via(&self) -> String {
        let b = self.bases();
        b[PREFERRED.load(Ordering::Relaxed) % b.len()].clone()
    }

    /// Send to the address that last worked; if it can't be reached, try the others in turn.
    fn send_any(&self, method: &str, path: &str, token: Option<&str>, body: Option<&Value>) -> HttpResult<Value> {
        let bases = self.bases();
        let start = PREFERRED.load(Ordering::Relaxed) % bases.len();
        let mut last = HttpError::Net("no address to try".into());
        for i in 0..bases.len() {
            let k = (start + i) % bases.len();
            match http::send_h(&self.http, method, &format!("{}{}", bases[k], path), token, body,
                               &[("X-C2-Claim", &self.claim), ("X-C2-Release", &self.release)]) {
                Err(e @ HttpError::Net(_)) => last = e,
                r => {
                    PREFERRED.store(k, Ordering::Relaxed);
                    return r;
                }
            }
        }
        Err(last)
    }

    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> HttpResult<Value> {
        self.send_any(method, path, Some(&self.token), body)
    }

    /// Ask to register this computer. The token works once an admin approves `code`.
    pub fn register(&self, name: &str) -> HttpResult<Registration> {
        let r = self.send_any("POST", "/v1/devices/start", None, Some(&json!({"name": name})))?;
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

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    fn server(body: &'static str, ctype: &'static str) -> String {
        let srv = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = srv.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in srv.incoming() {
                let mut s = s.unwrap();
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf);
                let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        format!("http://127.0.0.1:{port}")
    }

    #[test]
    fn falls_back_past_unreachable_and_filtered_addresses() {
        let blocked = server("<html>Blocked by your district's web filter</html>", "text/html");
        let good = server(r#"{"code":"ACH1","status":"live"}"#, "application/json");
        let mut c = super::Cloud::new("http://127.0.0.1:9", "t"); // nothing listens on 9
        c.fallbacks = vec![blocked, good.clone()];
        let v = c.status("ACH1").expect("a fallback should answer");
        assert_eq!(v["code"], "ACH1");
        assert_eq!(c.via(), good);
        // next call starts at the address that worked
        assert_eq!(c.status("ACH1").unwrap()["status"], "live");
    }
}
