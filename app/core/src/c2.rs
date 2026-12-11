//! RECF Competition Control (C2) client. This app is a read-only "Display" device to C2.

use crate::http::{self, HttpError, HttpResult};
use serde_json::{json, Value};

pub struct C2 {
    pub base: String,
    pub token: String,
    http: reqwest::blocking::Client,
}

pub enum Poll {
    Waiting,
    Expired,
    Approved(String),
}

pub struct PairStart {
    pub code: String,
    pub request_id: String,
    pub every_secs: u64,
}

impl C2 {
    pub fn new(base: &str, token: &str) -> Self {
        C2 { base: base.trim_end_matches('/').to_string(), token: token.to_string(), http: http::client(15) }
    }

    pub fn get(&self, path: &str) -> HttpResult<Value> {
        http::send(&self.http, "GET", &format!("{}{}", self.base, path), Some(&self.token), None)
    }

    /// Ok(true) = our token works, Ok(false) = C2 answered but doesn't know us, Err = C2 unreachable.
    pub fn authorized(&self) -> HttpResult<bool> {
        if self.token.is_empty() {
            // still check C2 is there at all
            return match http::send(&self.http, "GET", &format!("{}/api/auth/status", self.base), None, None) {
                Ok(_) | Err(HttpError::Status { .. }) => Ok(false),
                Err(e) => Err(e),
            };
        }
        match self.get("/api/auth/me") {
            Ok(me) => Ok(me.get("id").is_some_and(|v| !v.is_null())),
            Err(HttpError::Status { status: 401 | 403, .. }) => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub fn pair_start(&self, name: &str) -> HttpResult<PairStart> {
        let body = json!({"humanName": name, "deviceId": uuid::Uuid::new_v4().to_string(), "kiosk": false});
        let r = http::send(&self.http, "POST", &format!("{}/api/auth/device/start", self.base), None, Some(&body))?;
        Ok(PairStart {
            code: http::s(&r, "deviceCode").to_string(),
            request_id: http::s(&r, "requestId").to_string(),
            every_secs: r.get("pollIntervalSeconds").and_then(Value::as_u64).unwrap_or(2).max(1),
        })
    }

    pub fn pair_poll(&self, request_id: &str) -> HttpResult<Poll> {
        let body = json!({"requestId": request_id, "includeToken": true});
        let r = http::send(&self.http, "POST", &format!("{}/api/auth/device/poll", self.base), None, Some(&body))?;
        Ok(match http::s(&r, "status") {
            "Expired" => Poll::Expired,
            "Authorized" => match find_token(&r) {
                Some(t) => Poll::Approved(t),
                None => Poll::Waiting,
            },
            _ => Poll::Waiting,
        })
    }
}

fn find_token(v: &Value) -> Option<String> {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                let k = k.to_ascii_lowercase();
                if (k == "token" || k == "accesstoken" || k == "bearertoken") && x.as_str().is_some_and(|s| !s.is_empty()) {
                    return x.as_str().map(str::to_string);
                }
            }
            m.values().find_map(find_token)
        }
        Value::Array(a) => a.iter().find_map(find_token),
        _ => None,
    }
}

/// Field timer state, matching C2's own rules: a loaded match sits on a Wait component at index 0.
pub fn timer_state(t: &Value) -> &'static str {
    if t.get("matchId").map_or(true, |v| v.is_null() || v.as_str() == Some("")) {
        return "empty";
    }
    if t.get("isComplete").and_then(Value::as_bool).unwrap_or(false) {
        return "done";
    }
    let cur = t.get("currentComponent").filter(|c| !c.is_null());
    let is_wait = cur.is_some_and(|c| http::s(c, "type") == "Wait");
    let index = t.get("index").and_then(Value::as_i64).unwrap_or(0);
    if index == 0 && (cur.is_none() || is_wait) {
        return "waiting";
    }
    if is_wait {
        return "paused";
    }
    "running"
}

#[cfg(test)]
mod tests {
    use super::timer_state;
    use serde_json::json;

    #[test]
    fn timer_states() {
        assert_eq!(timer_state(&json!({})), "empty");
        assert_eq!(timer_state(&json!({"matchId": "1", "index": 0, "currentComponent": {"type": "Wait"}})), "waiting");
        assert_eq!(timer_state(&json!({"matchId": 1, "index": 3, "currentComponent": {"type": "Wait"}})), "paused");
        assert_eq!(timer_state(&json!({"matchId": "1", "index": 2, "currentComponent": {"type": "Timer"}})), "running");
        assert_eq!(timer_state(&json!({"matchId": "1", "isComplete": true})), "done");
    }
}
