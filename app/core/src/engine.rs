//! The publisher itself: registers this computer with the results site, pairs with C2 as a Display device,
//! then publishes whatever event C2 has loaded, forever. Every problem is shown in the status, logged
//! once and retried; nothing here ever stops the app.

use crate::c2::{self, Poll, C2};
use crate::cloud::{claim_for, Cloud, DEFAULT_API};
use crate::http::{id_str, s, HttpError};
use crate::payload::{self, LiveRef, NoSchedule, ScoreCache};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const DEFAULT_C2: &str = "http://localhost:53243";
const RESULTS: &str = "https://results.blackmathnerd.app/";
const ANNOUNCER: &str = "https://announcer.blackmathnerd.app/";

#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct Config {
    pub api: String,
    pub device_token: String,
    pub device_name: String,
    /// Code shown while waiting for approval on the admin page; empty once approved.
    pub registration_code: String,
    pub c2_url: String,
    pub c2_token: String,
    pub interval_secs: u64,
    /// Publish C2's event under this code when it isn't linked to RECF (test events).
    pub event_code_override: String,
    /// Release codes this computer holds, by event code. Issued when it claimed the event, or typed in to
    /// take an event back after C2 was rebuilt (C2 proof mode).
    pub release_codes: HashMap<String, String>,
}

#[derive(Serialize, Clone, Default)]
pub struct Status {
    pub version: String,
    /// The API address in use (the main one, or a fallback when a network filter blocks it).
    pub api_via: String,
    /// "registering" | "waiting_approval" | "ok" | "removed" | "offline"
    pub site: String,
    pub approval_code: String,
    pub machine_name: String,
    /// "connecting" | "unreachable" | "needs_approval" | "ok"
    pub c2: String,
    pub c2_code: String,
    pub c2_url: String,
    pub event_code: String,
    pub event_title: String,
    pub event_note: String,
    /// "published" | "waiting" | ""
    pub schedule: String,
    pub is_final: bool,
    pub scored: usize,
    pub last_upload: String,
    pub last_check: String,
    pub admin_url: String,
    pub results_url: String,
    pub announcer_url: String,
    /// The current event's release code, if this computer holds it.
    pub release_code: String,
    /// The site says another C2 owns this event (C2 proof mode).
    pub claim_blocked: bool,
    pub awards_requested: bool,
    pub republish_requested: bool,
    pub log: Vec<String>,
}

pub type Notifier = Box<dyn Fn(&str, &str) + Send + Sync>;

pub struct Shared {
    dir: PathBuf,
    cfg: Mutex<Config>,
    status: Mutex<Status>,
    notify: Notifier,
    wake: (Mutex<bool>, Condvar),
    /// Set by the main loop when the current event may be published; read by the field-status loop.
    current: Mutex<Option<String>>,
    live: Mutex<LiveRef>,
    said: Mutex<HashMap<String, Instant>>,
    /// C2 proof for the current event (hash of its code and C2 event GUID).
    claim: Mutex<String>,
    want_final: Mutex<bool>,
    want_republish: Mutex<bool>,
}

impl Shared {
    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    pub fn config(&self) -> Config {
        self.cfg.lock().unwrap().clone()
    }

    /// Point at C2 on another computer, e.g. "192.168.1.20" or "http://192.168.1.20:53243".
    pub fn set_c2_url(&self, url: &str) {
        let mut u = url.trim().trim_end_matches('/').to_string();
        if u.is_empty() {
            u = DEFAULT_C2.into();
        }
        if !u.contains("://") {
            u = format!("http://{u}");
        }
        if !u[u.find("://").unwrap() + 3..].contains(':') {
            u.push_str(":53243");
        }
        self.update_cfg(|c| {
            if c.c2_url != u {
                c.c2_url = u.clone();
                c.c2_token.clear();
            }
        });
        self.log(&format!("C2 address set to {u}."));
        self.check_now();
    }

    pub fn set_event_override(&self, code: &str) {
        let code: String = code.trim().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(40).collect();
        self.update_cfg(|c| c.event_code_override = code.clone());
        self.check_now();
    }

    /// Start registration again (after the machine was removed on the admin page).
    pub fn register_again(&self) {
        self.update_cfg(|c| {
            c.device_token.clear();
            c.registration_code.clear();
        });
        self.check_now();
    }

    /// After the awards ceremony: publish award winners and mark results final on the next check.
    pub fn publish_awards(&self) {
        *self.want_final.lock().unwrap() = true;
        self.set(|st| st.awards_requested = true);
        self.log("Publishing awards requested on this computer.");
        self.check_now();
    }

    /// Publish C2's current schedule again (it otherwise publishes once and then stays as it is).
    pub fn republish_schedule(&self) {
        *self.want_republish.lock().unwrap() = true;
        self.set(|st| st.republish_requested = true);
        self.log("Schedule republish requested on this computer.");
        self.check_now();
    }

    /// The release code for the current event, to take it back after C2 was rebuilt.
    pub fn set_release_code(&self, code: &str) {
        let rc: String = code.trim().to_uppercase();
        let Some(ev) = self.current.lock().unwrap().clone().or_else(|| {
            let c = self.status().event_code;
            (!c.is_empty()).then_some(c)
        }) else {
            return;
        };
        self.update_cfg(|c| {
            if rc.is_empty() {
                c.release_codes.remove(&ev);
            } else {
                c.release_codes.insert(ev.clone(), rc.clone());
            }
        });
        self.set(|st| st.release_code = rc.clone());
        self.check_now();
    }

    pub fn check_now(&self) {
        let (m, cv) = &self.wake;
        *m.lock().unwrap() = true;
        cv.notify_all();
    }

    fn sleep(&self, d: Duration) {
        let (m, cv) = &self.wake;
        let mut woke = m.lock().unwrap();
        if !*woke {
            woke = cv.wait_timeout(woke, d).unwrap().0;
        }
        *woke = false;
    }

    fn update_cfg(&self, f: impl FnOnce(&mut Config)) {
        let mut c = self.cfg.lock().unwrap();
        f(&mut c);
        let _ = write_json(&self.dir.join("config.json"), &serde_json::to_value(&*c).unwrap());
    }

    fn set(&self, f: impl FnOnce(&mut Status)) {
        f(&mut self.status.lock().unwrap());
    }

    pub fn log(&self, msg: &str) {
        let line = format!("[{}] {msg}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
        {
            let mut st = self.status.lock().unwrap();
            st.log.push(line.clone());
            let n = st.log.len();
            if n > 200 {
                st.log.drain(..n - 200);
            }
        }
        let path = self.dir.join("publisher.log");
        if fs::metadata(&path).map(|m| m.len() > 2_000_000).unwrap_or(false) {
            let _ = fs::rename(&path, self.dir.join("publisher.old.log"));
        }
        if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = writeln!(f, "{line}");
        }
    }

    /// Log a condition once, and again at most every `every` (so a long wait doesn't flood the log).
    fn say_once(&self, key: &str, msg: &str, every: Duration, alert: Option<&str>) {
        let mut said = self.said.lock().unwrap();
        if said.get(key).is_some_and(|t| t.elapsed() < every) {
            return;
        }
        said.insert(key.to_string(), Instant::now());
        drop(said);
        self.log(msg);
        if let Some(title) = alert {
            (self.notify)(title, msg);
        }
    }

    fn clear_said(&self, keys: &[&str]) {
        let mut said = self.said.lock().unwrap();
        for k in keys {
            said.remove(*k);
        }
    }
}

fn write_json(path: &Path, v: &Value) -> std::io::Result<()> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec(v).unwrap())?;
    fs::rename(&tmp, path)
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)
}

fn hostname() -> String {
    for k in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(h) = std::env::var(k) {
            if !h.trim().is_empty() {
                return h.trim().to_string();
            }
        }
    }
    // macOS/Linux GUI apps usually don't get HOSTNAME; ask the system
    #[cfg(target_os = "macos")]
    let cmd: (&str, Vec<&str>) = ("scutil", vec!["--get", "ComputerName"]);
    #[cfg(not(target_os = "macos"))]
    let cmd: (&str, Vec<&str>) = ("hostname", vec![]);
    if let Ok(out) = std::process::Command::new(cmd.0).args(&cmd.1).output() {
        let h = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if out.status.success() && !h.is_empty() {
            return h;
        }
    }
    "C2 computer".into()
}

#[cfg(windows)]
fn keep_awake() {
    use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
    // Applies while this (never-ending) thread lives: the computer won't idle-sleep; the display still may.
    unsafe {
        SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
    }
}

#[cfg(target_os = "macos")]
fn keep_awake() {
    // caffeinate exits by itself when this app does (-w <pid>)
    let _ = std::process::Command::new("caffeinate").args(["-i", "-w", &std::process::id().to_string()]).spawn();
}

#[cfg(not(any(windows, target_os = "macos")))]
fn keep_awake() {}

/// Start the publisher threads. `dir` holds config.json, publisher.log and a copy of what was uploaded.
pub fn start(dir: PathBuf, notify: Notifier) -> Arc<Shared> {
    let _ = fs::create_dir_all(&dir);
    let mut cfg: Config = read_json(&dir.join("config.json")).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    if cfg.api.is_empty() {
        cfg.api = std::env::var("C2_API").unwrap_or_else(|_| DEFAULT_API.into());
    }
    if cfg.c2_url.is_empty() {
        cfg.c2_url = std::env::var("C2_URL").unwrap_or_else(|_| DEFAULT_C2.into());
    }
    if cfg.interval_secs == 0 {
        cfg.interval_secs = 120;
    }
    if cfg.device_name.is_empty() {
        cfg.device_name = hostname();
    }
    let _ = write_json(&dir.join("config.json"), &serde_json::to_value(&cfg).unwrap());
    let sh = Arc::new(Shared {
        dir,
        status: Mutex::new(Status {
            version: env!("CARGO_PKG_VERSION").into(),
            site: "registering".into(),
            c2: "connecting".into(),
            c2_url: cfg.c2_url.clone(),
            machine_name: cfg.device_name.clone(),
            admin_url: format!("{}/admin", cfg.api),
            results_url: RESULTS.into(),
            announcer_url: ANNOUNCER.into(),
            ..Default::default()
        }),
        cfg: Mutex::new(cfg),
        notify,
        wake: (Mutex::new(false), Condvar::new()),
        current: Mutex::new(None),
        live: Mutex::new(LiveRef::default()),
        said: Mutex::new(HashMap::new()),
        claim: Mutex::new(String::new()),
        want_final: Mutex::new(false),
        want_republish: Mutex::new(false),
    });
    sh.log(concat!("Event results publisher ", env!("CARGO_PKG_VERSION"), " started."));
    let a = sh.clone();
    std::thread::Builder::new().name("publisher".into()).spawn(move || {
        keep_awake();
        Runner::new(a).run()
    }).unwrap();
    let b = sh.clone();
    std::thread::Builder::new().name("field-status".into()).spawn(move || field_loop(b)).unwrap();
    sh
}

struct Pairing {
    request_id: String,
    every: Duration,
}

struct Runner {
    sh: Arc<Shared>,
    cache: ScoreCache,
    seeded: Map<String, Value>,
    code: String,
    sched_seen: Option<String>,
    push_pending: bool,
    offline: bool,
    pairing: Option<Pairing>,
    site_ok: bool,
    poll: Mutex<u64>,
}

enum Step {
    Ready,
    Wait(Duration),
}

impl Runner {
    fn new(sh: Arc<Shared>) -> Self {
        Runner { sh, cache: ScoreCache::default(), seeded: Map::new(), code: String::new(), sched_seen: None,
                 push_pending: true, offline: false, pairing: None, site_ok: false, poll: Mutex::new(0) }
    }

    fn cloud(&self) -> Cloud {
        let c = self.sh.config();
        let mut cl = Cloud::new(&c.api, &c.device_token);
        cl.claim = self.sh.claim.lock().unwrap().clone();
        cl.release = c.release_codes.get(&self.code).cloned().unwrap_or_default();
        cl
    }

    /// The site hands out an event's release code once, when this computer claims (or re-claims) it.
    fn take_release(&mut self, v: &Value) {
        let rc = s(v, "releaseCode").to_string();
        if rc.is_empty() {
            return;
        }
        let code = self.code.clone();
        self.sh.update_cfg(|c| {
            c.release_codes.insert(code.clone(), rc.clone());
        });
        self.sh.set(|st| st.release_code = rc.clone());
        let how = if v["reclaimed"].as_bool() == Some(true) { "took back" } else { "claimed" };
        self.sh.log(&format!("This C2 {how} {code} on the results site. Release code: {rc} (keep it; it's needed only if C2 is rebuilt)."));
    }

    fn c2(&self) -> C2 {
        let c = self.sh.config();
        C2::new(&c.c2_url, &c.c2_token)
    }

    fn event_dir(&self) -> PathBuf {
        self.sh.dir.join("events").join(&self.code)
    }

    fn run(mut self) {
        loop {
            let site = self.ensure_registered();
            let c2 = self.ensure_c2();
            let wait = match (site, c2) {
                (Step::Ready, Step::Ready) => {
                    self.cycle();
                    // the site says how often to check (so it can be tuned without an app update)
                    let secs = *self.poll.lock().unwrap();
                    Duration::from_secs(if secs > 0 { secs } else { self.sh.config().interval_secs })
                }
                (Step::Wait(a), Step::Wait(b)) => a.min(b),
                (Step::Wait(a), _) | (_, Step::Wait(a)) => a,
            };
            self.sh.set(|st| st.last_check = now_iso());
            self.sh.sleep(wait);
        }
    }

    /// Registration with the results site. Ready once an admin has approved this computer.
    fn ensure_registered(&mut self) -> Step {
        if self.site_ok {
            return Step::Ready;
        }
        let cfg = self.sh.config();
        if cfg.device_token.is_empty() {
            match Cloud::new(&cfg.api, "").register(&cfg.device_name) {
                Ok(r) => {
                    self.sh.update_cfg(|c| {
                        c.device_token = r.token.clone();
                        c.registration_code = r.code.clone();
                    });
                    self.sh.set(|st| {
                        st.site = "waiting_approval".into();
                        st.approval_code = r.code.clone();
                    });
                    if r.code.is_empty() {
                        self.sh.log("Registered with the results site.");
                    } else {
                        self.sh.log(&format!("Approve this computer on the admin page with code {}.", r.code));
                        (self.sh.notify)("Approve this computer", &format!("Code {} on the results admin page.", r.code));
                    }
                }
                Err(e) => {
                    self.sh.set(|st| st.site = "offline".into());
                    self.sh.say_once("regnet", &format!("Can't reach the results site to register ({e}). Retrying."), Duration::from_secs(600), None);
                    return Step::Wait(Duration::from_secs(15));
                }
            }
            return Step::Wait(Duration::from_secs(5));
        }
        match self.cloud().whoami() {
            Ok(me) if me["pending"].as_bool() == Some(true) => {
                self.sh.set(|st| {
                    st.site = "waiting_approval".into();
                    st.approval_code = cfg.registration_code.clone();
                });
                Step::Wait(Duration::from_secs(5))
            }
            Ok(me) => {
                let name = s(&me, "name").to_string();
                if !cfg.registration_code.is_empty() {
                    self.sh.log(&format!("Approved on the results site as '{name}'."));
                    self.sh.update_cfg(|c| c.registration_code.clear());
                }
                self.sh.set(|st| {
                    st.site = "ok".into();
                    st.approval_code.clear();
                    st.machine_name = name;
                });
                self.site_ok = true;
                self.sh.clear_said(&["regnet", "removed"]);
                Step::Ready
            }
            Err(HttpError::Status { status: 401, .. }) if !cfg.registration_code.is_empty() => {
                self.sh.log("The approval code expired. Getting a new one.");
                self.sh.update_cfg(|c| {
                    c.device_token.clear();
                    c.registration_code.clear();
                });
                Step::Wait(Duration::from_secs(1))
            }
            Err(HttpError::Status { status: 401, .. }) => {
                self.sh.set(|st| st.site = "removed".into());
                self.sh.say_once("removed", "This computer was removed on the admin page. Use 'Register again' to publish.",
                                 Duration::from_secs(3600), Some("Results publishing stopped"));
                Step::Wait(Duration::from_secs(60))
            }
            Err(e) => {
                self.sh.set(|st| st.site = "offline".into());
                self.sh.say_once("regnet", &format!("Can't reach the results site ({e}). Retrying."), Duration::from_secs(600), None);
                Step::Wait(Duration::from_secs(15))
            }
        }
    }

    /// Pairing with C2 as a Display device. C2 keeps approved devices per event database,
    /// so this repeats (with a desktop notification) whenever a new event is loaded.
    fn ensure_c2(&mut self) -> Step {
        let cfg = self.sh.config();
        let c2 = self.c2();
        self.sh.set(|st| st.c2_url = cfg.c2_url.clone());
        if let Some(p) = &self.pairing {
            return match c2.pair_poll(&p.request_id) {
                Ok(Poll::Approved(tok)) => {
                    self.sh.update_cfg(|c| c.c2_token = tok);
                    self.pairing = None;
                    self.sh.set(|st| {
                        st.c2 = "ok".into();
                        st.c2_code.clear();
                    });
                    self.sh.log("Approved in C2.");
                    Step::Ready
                }
                Ok(Poll::Expired) => {
                    self.pairing = None;
                    self.sh.log("The C2 approval code expired. Here's a new one.");
                    Step::Wait(Duration::from_secs(1))
                }
                Ok(Poll::Waiting) => Step::Wait(p.every),
                Err(e) => {
                    self.pairing = None;
                    self.sh.set(|st| st.c2 = "unreachable".into());
                    self.sh.say_once("c2down", &format!("Lost C2 while waiting for approval ({e})."), Duration::from_secs(600), None);
                    Step::Wait(Duration::from_secs(10))
                }
            };
        }
        match c2.authorized() {
            Ok(true) => {
                self.sh.set(|st| st.c2 = "ok".into());
                self.sh.clear_said(&["c2down"]);
                Step::Ready
            }
            Ok(false) => match c2.pair_start("Score publisher") {
                Ok(p) => {
                    self.sh.set(|st| {
                        st.c2 = "needs_approval".into();
                        st.c2_code = p.code.clone();
                    });
                    self.sh.log(&format!("Approve this computer in C2 > Devices with code {} (Display role).", p.code));
                    (self.sh.notify)("Approve in C2", &format!("Code {} in C2 > Devices, Display role.", p.code));
                    self.pairing = Some(Pairing { request_id: p.request_id, every: Duration::from_secs(p.every_secs) });
                    Step::Wait(Duration::from_secs(2))
                }
                Err(e) => {
                    self.sh.set(|st| st.c2 = "unreachable".into());
                    self.sh.say_once("c2down", &format!("C2 refused a device request ({e}). Retrying."), Duration::from_secs(600), None);
                    Step::Wait(Duration::from_secs(15))
                }
            },
            Err(e) => {
                self.sh.set(|st| st.c2 = "unreachable".into());
                *self.sh.current.lock().unwrap() = None;
                self.sh.say_once("c2down", &format!("Can't reach C2 at {} ({e}). Is it running?", cfg.c2_url),
                                 Duration::from_secs(600), None);
                Step::Wait(Duration::from_secs(10))
            }
        }
    }

    /// One publishing pass for whatever event C2 has loaded.
    fn cycle(&mut self) {
        let c2 = self.c2();
        let target = match self.target(&c2) {
            Ok(Some(t)) => t,
            Ok(None) => return,
            Err(e) => return self.c2_error(e),
        };
        if target != self.code {
            self.switch_event(&target);
        }
        let cloud = self.cloud();
        let status = match cloud.status(&self.code) {
            Ok(v) => {
                self.take_release(&v);
                if let Some(p) = v["pollSeconds"].as_u64() {
                    *self.poll.lock().unwrap() = p.clamp(10, 300);
                }
                let via = cloud.via();
                if via != self.sh.status().api_via {
                    self.sh.log(&format!("Uploading through {via}."));
                }
                self.sh.set(|st| {
                    st.claim_blocked = false;
                    st.api_via = via;
                });
                Some(v)
            }
            Err(HttpError::Net(_)) => None,
            Err(e) => return self.cloud_error(e),
        };
        let cloud = self.cloud(); // picks up a release code just issued
        if let Err(e) = self.auto_schedule(&c2, &cloud, status.as_ref()) {
            return self.handle(e);
        }
        let local_final = *self.sh.want_final.lock().unwrap();
        let final_req = local_final || status.as_ref().is_some_and(|v| v["publishFinal"].as_bool() == Some(true));
        let is_final = status.as_ref().is_some_and(|v| s(v, "status") == "final");
        self.sh.set(|st| {
            st.is_final = is_final;
            if let Some(v) = &status {
                if !s(v, "title").is_empty() {
                    st.event_title = s(v, "title").to_string();
                }
            }
        });
        if is_final && !final_req {
            self.sh.say_once("final", &format!("{} results are final (awards published); not overwriting them. \
                Reopen it on the admin page to publish live results again.", self.code), Duration::from_secs(3600), None);
            return;
        }
        self.sh.clear_said(&["final"]);
        if final_req {
            let who = if local_final { "This computer" } else { "The site admin" };
            self.sh.log(&format!("{who} asked for awards: publishing final results for {}.", self.code));
        }
        let built = {
            let mut live = self.sh.live.lock().unwrap().clone();
            let r = payload::build(&c2, &mut self.cache, &self.seeded, final_req, &mut live);
            *self.sh.live.lock().unwrap() = live;
            r
        };
        match built {
            Ok(p) => {
                if let Err(e) = self.publish(&cloud, p) {
                    self.cloud_error(e)
                }
            }
            Err(e) => self.c2_error(e),
        }
    }

    fn handle(&mut self, e: Fail) {
        match e {
            Fail::C2(e) => self.c2_error(e),
            Fail::Cloud(e) => self.cloud_error(e),
        }
    }

    /// The event to publish now, or None (shown in the status) when there's nothing safe to publish.
    fn target(&mut self, c2: &C2) -> Result<Option<String>, HttpError> {
        let ev = c2.get("/api/event")?;
        let mut sku = s(&ev, "eventManagementSystemEventSku").trim().to_string();
        let over = self.sh.config().event_code_override;
        if sku.is_empty() && !over.is_empty() {
            sku = over;
        }
        if sku.is_empty() {
            *self.sh.current.lock().unwrap() = None;
            self.sh.set(|st| {
                st.event_code.clear();
                st.event_title = s(&ev, "name").to_string();
                st.event_note = "This event isn't linked to RECF (no event code), so it isn't published.".into();
            });
            self.sh.say_once("nosku", "C2's event has no RECF event code (a test or unlinked event), so it isn't published.",
                             Duration::from_secs(3600), None);
            return Ok(None);
        }
        self.sh.clear_said(&["nosku"]);
        *self.sh.claim.lock().unwrap() = claim_for(&sku, &id_str(&ev["id"]));
        self.sh.set(|st| {
            if !st.claim_blocked {
                st.event_note.clear();
            }
        });
        Ok(Some(sku))
    }

    fn switch_event(&mut self, code: &str) {
        self.code = code.to_string();
        let _ = fs::create_dir_all(self.event_dir());
        self.cache.clear();
        self.seeded = read_json(&self.event_dir().join("data.json"))
            .and_then(|v| v.get("scores").and_then(Value::as_object).cloned())
            .unwrap_or_default();
        self.sched_seen = None;
        self.push_pending = true;
        self.offline = false;
        self.sh.clear_said(&["final", "schedwait", "scheddiff"]);
        *self.sh.current.lock().unwrap() = Some(code.to_string());
        let c = code.to_string();
        let rc = self.sh.config().release_codes.get(code).cloned().unwrap_or_default();
        *self.sh.want_final.lock().unwrap() = false;
        *self.sh.want_republish.lock().unwrap() = false;
        self.sh.set(|st| {
            st.release_code = rc;
            st.claim_blocked = false;
            st.event_note.clear();
            st.awards_requested = false;
            st.republish_requested = false;
            st.event_code = c.clone();
            st.event_title.clear();
            st.schedule.clear();
            st.scored = 0;
            st.results_url = format!("{RESULTS}{c}");
            st.announcer_url = format!("{ANNOUNCER}{c}");
        });
        self.sh.log(&format!("Publishing {code}."));
    }

    /// Publish the schedule once, automatically, when C2 has a qualification schedule that held still for
    /// one check (so a schedule half-way through being generated isn't frozen). After that it only changes
    /// when the admin asks (Republish schedule).
    fn auto_schedule(&mut self, c2: &C2, cloud: &Cloud, status: Option<&Value>) -> Result<(), Fail> {
        let published = status.is_some_and(|v| v["schedule"].as_bool() == Some(true));
        let local_republish = *self.sh.want_republish.lock().unwrap();
        let republish = local_republish || status.is_some_and(|v| v["republish"].as_bool() == Some(true));
        let local = self.event_dir().join("schedule.json");
        let want = match status {
            Some(_) => !published || republish,
            None => !local.exists() || local_republish,
        };
        let sched = match payload::schedule(c2).map_err(Fail::C2)? {
            Ok(v) => v,
            Err(NoSchedule) => {
                self.sh.set(|st| st.schedule = if published { "published".into() } else { "waiting".into() });
                self.sh.say_once("schedwait", &format!("Waiting for the schedule to be generated in C2 for {}.", self.code),
                                 Duration::from_secs(3600), None);
                return Ok(());
            }
        };
        if self.sh.status().event_title.is_empty() {
            let t = s(&sched["event"], "title").to_string();
            self.sh.set(|st| st.event_title = t);
        }
        let sig = format!("{}{}", s(&sched, "raw"), sched["fields"]);
        if !want {
            self.sh.set(|st| st.schedule = "published".into());
            if let Some(cur) = read_json(&local) {
                if published && format!("{}{}", s(&cur, "raw"), cur["fields"]) != sig {
                    self.sh.say_once("scheddiff", "C2's schedule has changed since it was published. The public schedule \
                        stays as it is; tap Republish schedule on the admin page to update it.", Duration::from_secs(6 * 3600), None);
                }
            }
            return Ok(());
        }
        self.sh.set(|st| st.schedule = "waiting".into());
        if !s(&sched, "raw").split('|').any(|r| r.starts_with('Q')) {
            self.sh.say_once("schedwait", "C2 has practice matches but no qualification schedule yet; waiting for it.",
                             Duration::from_secs(3600), None);
            return Ok(());
        }
        if !local_republish && self.sched_seen.as_deref() != Some(sig.as_str()) {
            self.sched_seen = Some(sig); // publish on the next check if it hasn't changed by then
            return Ok(());
        }
        let _ = write_json(&local, &sched);
        match cloud.put(&self.code, "schedule", &sched) {
            Ok(r) => {
                self.take_release(&r);
                *self.sh.want_republish.lock().unwrap() = false;
                self.sh.set(|st| st.republish_requested = false);
                let n = r["matches"].as_u64().unwrap_or(0);
                self.sh.log(&format!("Schedule published for {}: {n} matches.", self.code));
                self.sh.set(|st| st.schedule = "published".into());
                self.sh.clear_said(&["schedwait", "scheddiff"]);
                Ok(())
            }
            Err(HttpError::Net(_)) => {
                self.sh.say_once("schedoffline", "Schedule saved; it uploads when the internet is back.", Duration::from_secs(600), None);
                Ok(())
            }
            Err(e) => Err(Fail::Cloud(e)),
        }
    }

    /// Upload data when it changed (or an earlier upload failed). The site keeps every version.
    fn publish(&mut self, cloud: &Cloud, payload: Value) -> Result<(), HttpError> {
        let out = self.event_dir().join("data.json");
        let old = read_json(&out);
        let strip = |v: &Value| {
            let mut v = v.clone();
            if let Some(o) = v.as_object_mut() {
                o.remove("updated");
            }
            v
        };
        let scored = payload["scores"].as_object().map_or(0, Map::len);
        self.sh.set(|st| st.scored = scored);
        let changed = old.as_ref().map_or(true, |o| strip(o) != payload);
        let mut what = String::from("startup sync");
        if changed {
            let empty = Map::new();
            let was = old.as_ref().and_then(|o| o["scores"].as_object()).unwrap_or(&empty);
            let now = payload["scores"].as_object().unwrap_or(&empty);
            let new: Vec<&str> = now.keys().filter(|k| !was.contains_key(*k)).map(String::as_str).collect();
            let upd: Vec<&str> = now
                .iter()
                .filter(|(k, v)| was.get(*k).is_some_and(|w| (&w["r"], &w["b"]) != (&v["r"], &v["b"])))
                .map(|(k, _)| k.as_str())
                .collect();
            let mut parts = Vec::new();
            if !new.is_empty() {
                parts.push(format!("new {}", new.join(", ")));
            }
            if !upd.is_empty() {
                parts.push(format!("updated {}", upd.join(", ")));
            }
            what = if parts.is_empty() { "rankings/teams".into() } else { parts.join("; ") };
            if payload["final"] == json!(true) && old.as_ref().map_or(true, |o| o["final"] != json!(true)) {
                what = "final results with awards".into();
            }
            let mut doc = payload.clone();
            doc["updated"] = json!(now_iso());
            let _ = write_json(&out, &doc);
            self.push_pending = true;
        }
        if !self.push_pending {
            self.sh.log("No new committed scores.");
            return Ok(());
        }
        let doc = read_json(&out).unwrap_or(payload);
        let is_final_doc = doc["final"] == json!(true);
        match cloud.put(&self.code, "data", &doc) {
            Ok(r) => {
                self.take_release(&r);
                if is_final_doc && *self.sh.want_final.lock().unwrap() {
                    *self.sh.want_final.lock().unwrap() = false;
                    self.sh.set(|st| st.awards_requested = false);
                }
                if self.offline {
                    self.sh.log("Back online.");
                    self.offline = false;
                }
                self.push_pending = false;
                self.sh.set(|st| st.last_upload = now_iso());
                self.sh.log(&format!("Published: {what} ({scored} scored)."));
                Ok(())
            }
            Err(HttpError::Net(e)) => {
                if !self.offline {
                    self.sh.log(&format!("Saved locally; upload failed (no internet?): {e}. Retrying every check."));
                    self.offline = true;
                }
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    fn c2_error(&mut self, e: HttpError) {
        match e.status() {
            Some(401 | 403) => {
                self.sh.log("C2 no longer recognises this computer (new event database, or the device was removed). \
                    Asking for approval again.");
                self.sh.update_cfg(|c| c.c2_token.clear());
                self.sh.set(|st| st.c2 = "connecting".into());
                self.sh.check_now();
            }
            Some(code) => self.sh.say_once(&format!("c2err{code}"), &format!("C2 error: {e}. Retrying."), Duration::from_secs(600), None),
            None => {
                self.sh.set(|st| st.c2 = "unreachable".into());
                self.sh.say_once("c2down", &format!("Can't reach C2 ({e}). Is it running? Retrying."), Duration::from_secs(600), None);
            }
        }
    }

    fn cloud_error(&mut self, e: HttpError) {
        match e.status() {
            Some(403) if e.to_string().contains("different C2") => {
                let msg = "Another C2 owns this event on the results site, so it isn't published from here. \
                    If this C2 was rebuilt, enter the event's release code; otherwise ask the site admin.";
                self.sh.set(|st| {
                    st.claim_blocked = true;
                    st.event_note = msg.into();
                });
                self.sh.say_once("claimblocked", &format!("{}: {e}", self.code), Duration::from_secs(3600),
                                 Some("Event claimed by another C2"));
            }
            Some(400) if e.to_string().contains("out of date") => {
                self.sh.say_once("outdated", &format!("{e}"), Duration::from_secs(3600), Some("Update the publisher"));
            }
            Some(401) | Some(403) => {
                self.site_ok = false; // re-check registration next pass
                self.sh.check_now();
            }
            Some(409) => self.sh.say_once("final", &format!("{}: {e}", self.code), Duration::from_secs(3600), None),
            Some(_) => self.sh.say_once("apierr", &format!("Results site error: {e}. Retrying."), Duration::from_secs(600), None),
            None => {
                if !self.offline {
                    self.sh.log(&format!("Can't reach the results site ({e}). Retrying every check."));
                    self.offline = true;
                }
            }
        }
    }
}

enum Fail {
    C2(HttpError),
    Cloud(HttpError),
}

/// Every few seconds: which match is loaded on each field, uploaded when something other than the countdown
/// changes and at least once a minute (that's the heartbeat the admin page shows). Drives Follow live.
fn field_loop(sh: Arc<Shared>) {
    let mut sent_sig = String::new();
    let mut sent_at: Option<Instant> = None;
    let mut retry_at = Instant::now();
    let mut sent_code = String::new();
    loop {
        std::thread::sleep(Duration::from_secs(5));
        let Some(code) = sh.current.lock().unwrap().clone() else { continue };
        if sh.status().c2 != "ok" {
            continue;
        }
        let cfg = sh.config();
        let c2 = C2::new(&cfg.c2_url, &cfg.c2_token);
        let live = sh.live.lock().unwrap().clone();
        let mut rows = Vec::new();
        for (fid, fname) in &live.fields {
            let Ok(st) = c2.get(&format!("/api/fields/{fid}/timer")) else { continue };
            let t = &st["timer"];
            if t.is_null() {
                continue;
            }
            let mid = crate::http::id_str(&t["matchId"]);
            if mid.is_empty() {
                continue;
            }
            let state = c2::timer_state(t);
            let cur = &t["currentComponent"];
            let phase = match (s(cur, "mode"), state) {
                (m, _) if !m.is_empty() => json!(m),
                (_, "paused") => json!("pause"),
                _ => Value::Null,
            };
            let shown = match state {
                "waiting" => "queued",
                "paused" => "running",
                x => x,
            };
            rows.push(json!({"field": fname, "match": live.names.get(&mid).cloned().unwrap_or_default(), "state": shown,
                             "phase": phase, "left": st["currentComponentStatus"]["millisecondsLeft"], "started": st["startedAt"]}));
        }
        let doc = json!({"updated": now_iso(), "fields": rows});
        let _ = write_json(&sh.dir.join("events").join(&code).join("fields.json"), &doc);
        let sig = format!("{code}{}", serde_json::to_string(&rows.iter().map(|r| [&r["field"], &r["match"], &r["state"], &r["phase"]]).collect::<Vec<_>>()).unwrap());
        if !sent_sig.is_empty() && sig != sent_sig {
            sh.check_now(); // a match started or ended: look for its score now rather than at the next check
        }
        let due = sig != sent_sig || sent_at.map_or(true, |t| t.elapsed() > Duration::from_secs(60));
        if !due || Instant::now() < retry_at || sh.status().site != "ok" {
            continue;
        }
        let mut cloud = Cloud::new(&cfg.api, &cfg.device_token);
        cloud.claim = sh.claim.lock().unwrap().clone();
        cloud.release = cfg.release_codes.get(&code).cloned().unwrap_or_default();
        if sh.status().claim_blocked {
            continue;
        }
        match cloud.put(&code, "fields", &doc) {
            Ok(_) => {
                sent_sig = sig;
                sent_at = Some(Instant::now());
                if sent_code != code {
                    sent_code = code;
                }
            }
            Err(_) => retry_at = Instant::now() + Duration::from_secs(30),
        }
    }
}
