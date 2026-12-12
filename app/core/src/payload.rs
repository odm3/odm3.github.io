//! What gets published from C2: committed scores, rankings, teams, eliminations, and (only when asked)
//! awards. Same shape as the Python publisher's data.json, which the results and announcer apps read.

use crate::c2::C2;
use crate::http::{id_str, s, HttpError, HttpResult};
use chrono::{DateTime, Local};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Scores already read, keyed by C2 match id -> (match updatedAt, result). A score is only re-read when
/// C2 changes that match's updatedAt (it does when a score is committed or edited).
#[derive(Default)]
pub struct ScoreCache {
    by_id: HashMap<String, (Value, Option<Value>)>,
    /// Per match: when its red cards / no-shows were last read, the score key then, and {dq, ns}.
    dq: HashMap<String, (Instant, Value, Value)>,
    /// Set when C2 refuses the disqualifications list (role without access): don't ask again until then.
    dq_off_until: Option<Instant>,
}

impl ScoreCache {
    pub fn clear(&mut self) {
        self.by_id.clear();
        self.dq.clear();
        self.dq_off_until = None;
    }
}

/// Red cards and no-shows C2 recorded for a match (GET /api/matches/{id}/disqualifications -> [{team, level}]).
/// Only the team and the kind are kept: level "NoShow" -> ns, any other level (a red card is "Major") -> dq.
/// Referee notes live elsewhere (/api/violations) and are never read. Re-read when the score changes or every
/// 90 seconds, since a card can be added after the score is committed.
fn disqualifications(c2: &C2, cache: &mut ScoreCache, id: &str, key: &Value) -> Option<Value> {
    if cache.dq_off_until.is_some_and(|t| Instant::now() < t) {
        return None;
    }
    if let Some((at, k, v)) = cache.dq.get(id) {
        if k == key && at.elapsed() < Duration::from_secs(90) {
            return Some(v.clone());
        }
    }
    match c2.get(&format!("/api/matches/{id}/disqualifications")) {
        Ok(Value::Array(list)) => {
            let (mut dq, mut ns) = (Vec::new(), Vec::new());
            for x in list.iter().take(8) {
                let team = id_str(&x["team"]);
                if team.is_empty() {
                    continue;
                }
                match s(x, "level") {
                    "NoShow" => ns.push(json!(team)),
                    "Note" | "Minor" => {}
                    _ => dq.push(json!(team)),
                }
            }
            let v = json!({"dq": dq, "ns": ns});
            cache.dq.insert(id.to_string(), (Instant::now(), key.clone(), v.clone()));
            Some(v)
        }
        Ok(_) => None,
        Err(HttpError::Status { status: 401 | 403 | 404 | 405, .. }) => {
            cache.dq_off_until = Some(Instant::now() + Duration::from_secs(600));
            None
        }
        Err(_) => cache.dq.get(id).map(|(_, _, v)| v.clone()),
    }
}

/// Field ids and match names the field-status loop needs, refreshed by every build.
#[derive(Default, Clone)]
pub struct LiveRef {
    pub fields: Vec<(String, String)>, // (field id, field name), alliance fields only
    pub names: HashMap<String, String>, // match id -> match name
}

fn arr(v: HttpResult<Value>) -> HttpResult<Vec<Value>> {
    Ok(match v? {
        Value::Array(a) => a,
        _ => Vec::new(),
    })
}

/// Every number C2 reports in a ranking row's `statistics`, unchanged (C2's own names), so the site can show
/// ranking, autonomous and endgame ranking points without the app knowing each field's name.
fn stats(v: &Value) -> Value {
    let mut out = Map::new();
    if let Some(o) = v.as_object() {
        for (k, x) in o.iter().take(40) {
            if x.is_number() && k.len() <= 40 {
                out.insert(k.clone(), x.clone());
            }
        }
    }
    Value::Object(out)
}

fn num(v: Option<&Value>) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(0.0)
}

fn int(v: Option<&Value>) -> Value {
    match v {
        Some(Value::Number(n)) => Value::Number(n.clone()),
        _ => json!(0),
    }
}

pub fn build(c2: &C2, cache: &mut ScoreCache, seeded: &Map<String, Value>, awards: bool, live: &mut LiveRef) -> HttpResult<Value> {
    let fields_list = arr(c2.get("/api/fields"))?;
    let fields: HashMap<String, &Value> = fields_list.iter().map(|f| (id_str(&f["id"]), f)).collect();
    let matches: Vec<Value> = arr(c2.get("/api/matches"))?.into_iter().filter(|m| m["deletedAt"].is_null()).collect();
    live.fields = fields_list
        .iter()
        .filter(|f| f["deletedAt"].is_null() && s(f, "primaryType") == "Alliance")
        .map(|f| (id_str(&f["id"]), s(f, "name").to_string()))
        .collect();
    live.names = matches.iter().map(|m| (id_str(&m["id"]), s(m, "name").to_string())).collect();

    let mut scores = Map::new();
    for m in &matches {
        if !m["isScored"].as_bool().unwrap_or(false) || s(m, "type") != "Alliance" {
            continue;
        }
        let fid = id_str(&m["fieldId"]);
        if fields.get(&fid).is_some_and(|f| f["scoreHidden"].as_bool().unwrap_or(false)) {
            continue;
        }
        let id = id_str(&m["id"]);
        let name = s(m, "name").to_string();
        let key = m["updatedAt"].clone();
        let res = match cache.by_id.get(&id) {
            Some((k, r)) if *k == key => r.clone(),
            _ => {
                // reuse a score published earlier only if it already carries the scoring breakdown (or C2 had none)
                let prev = seeded
                    .get(&name)
                    .filter(|p| p["u"] == key && !key.is_null() && (p.get("d").is_some() || p.get("nf").is_some()));
                let r = if let Some(p) = prev {
                    Some(p.clone())
                } else {
                    let sc = match c2.get(&format!("/api/matches/{id}/score")) {
                        Ok(v) => v,
                        Err(HttpError::Status { status: 404, .. }) => continue,
                        Err(e) => return Err(e),
                    };
                    let hidden = sc["hidden"].as_bool().unwrap_or(false) || sc["isHidden"].as_bool().unwrap_or(false);
                    if sc["isCommitted"].as_bool().unwrap_or(false) && !hidden {
                        let mut by = HashMap::new();
                        for x in sc["scores"].as_array().into_iter().flatten() {
                            by.insert(s(x, "group").to_string(), x["score"].clone());
                        }
                        match (by.get("Red"), by.get("Blue")) {
                            (Some(r), Some(b)) => {
                                let mut o = json!({"r": r, "b": b, "u": key});
                                // Autonomous / endgame ranking points C2 awarded each alliance (Pinnacle manual 5.5.1, 5.5.2)
                                // wherever C2 puts the scoring details (top level or one object down)
                                let det = if sc.get("redArp").is_some() {
                                    sc.clone()
                                } else {
                                    sc.as_object()
                                        .and_then(|o| o.values().find(|d| d.get("redArp").is_some()).cloned())
                                        .unwrap_or(Value::Null)
                                };
                                let flag = |k: &str| -> Option<bool> {
                                    let v = det.get(k)?;
                                    v.get("value").unwrap_or(v).as_bool()
                                };
                                if let (Some(ra), Some(ba)) = (flag("redArp"), flag("blueArp")) {
                                    o["ra"] = json!(ra);
                                    o["ba"] = json!(ba);
                                    o["re"] = json!(flag("redErp").unwrap_or(false));
                                    o["be"] = json!(flag("blueErp").unwrap_or(false));
                                } else {
                                    o["nf"] = json!(true);
                                }
                                // teams that don't count toward ranking in this match (no-show, disqualified)
                                let x: Vec<Value> = m["teams"]
                                    .as_array()
                                    .into_iter()
                                    .flatten()
                                    .filter(|t| t["contributesToRanking"].as_bool() == Some(false))
                                    .map(|t| json!(id_str(&t["team"])))
                                    .collect();
                                if !x.is_empty() {
                                    o["x"] = json!(x);
                                }
                                // the full scoring breakdown (goals, rollers, park...), values only: no device names
                                let d = compact(&det, 0);
                                if d.is_object() {
                                    o["d"] = d;
                                }
                                Some(o)
                            }
                            _ => None,
                        }
                    } else {
                        None
                    }
                };
                cache.by_id.insert(id.clone(), (key.clone(), r.clone()));
                r
            }
        };
        if let Some(mut r) = res {
            // qualification matches: which teams were red-carded (dq) or no-shows (ns), for ranking points
            if name.starts_with('Q') && r.is_object() {
                if let Some(v) = disqualifications(c2, cache, &id, &key) {
                    r["dq"] = v["dq"].clone();
                    if v["ns"].as_array().is_some_and(|a| !a.is_empty()) {
                        r["ns"] = v["ns"].clone();
                    }
                }
            }
            scores.insert(name, r);
        }
    }

    let alliance: Vec<Value> = arr(c2.get("/api/rankings/alliance"))?
        .iter()
        .enumerate()
        .map(|(i, x)| {
            let st = &x["statistics"];
            json!({"rank": i + 1, "team": x["team"], "w": int(st.get("wins")), "l": int(st.get("losses")),
                   "t": int(st.get("ties")), "avg": (num(st.get("averageScore")) * 10.0).round() / 10.0,
                   "n": int(st.get("matchesScored")), "stats": stats(st)})
        })
        .collect();
    // Solo matches one by one (driving = Controlled, coding = Autonomous): each team's attempts, when its best
    // run was set, and the most recent runs, like C2's Solo Rankings screen.
    let mut solo_runs: Vec<(String, &'static str, i64, String)> = Vec::new(); // team, kind, score, when
    for m in &matches {
        if s(m, "type") == "Alliance" || !m["isScored"].as_bool().unwrap_or(false) {
            continue;
        }
        let kind_raw = [s(m, "soloType"), s(m, "soloMatchType"), s(m, "solo_type"), s(m, "round")].concat().to_lowercase();
        let kind = if kind_raw.contains("auto") || kind_raw.contains("cod") { "Coding" } else { "Driving" };
        let Some(team) = m["teams"].as_array().and_then(|t| t.first()).map(|t| id_str(&t["team"])) else { continue };
        let id = id_str(&m["id"]);
        let key = m["updatedAt"].clone();
        let res = match cache.by_id.get(&id) {
            Some((k, r)) if *k == key => r.clone(),
            _ => {
                let r = match c2.get(&format!("/api/matches/{id}/score")) {
                    Ok(sc) if sc["isCommitted"].as_bool().unwrap_or(true) => sc["scores"]
                        .as_array()
                        .and_then(|a| a.iter().filter_map(|x| x["score"].as_f64()).reduce(f64::max))
                        .map(|v| json!({"score": v as i64})),
                    Ok(_) | Err(HttpError::Status { status: 404, .. }) => None,
                    Err(e) => return Err(e),
                };
                cache.by_id.insert(id.clone(), (key.clone(), r.clone()));
                r
            }
        };
        if let Some(r) = res {
            let at = [s(m, "updatedAt"), s(m, "scheduledAt")].into_iter().find(|x| !x.is_empty()).unwrap_or("").to_string();
            solo_runs.push((team, kind, r["score"].as_i64().unwrap_or(0), at));
        }
    }
    let best = |team: &str, kind: &str| -> (i64, String) {
        let runs: Vec<&(String, &str, i64, String)> = solo_runs.iter().filter(|r| r.0 == team && r.1 == kind).collect();
        let top = runs.iter().map(|r| r.2).max().unwrap_or(0);
        let at = runs.iter().filter(|r| r.2 == top).map(|r| r.3.clone()).min().unwrap_or_default();
        (runs.len() as i64, at)
    };
    let solo: Vec<Value> = arr(c2.get("/api/rankings/solo"))?
        .iter()
        .enumerate()
        .map(|(i, x)| {
            let st = &x["statistics"];
            let (hc, ha) = (num(st.get("highestControlledScore")), num(st.get("highestAutoScore")));
            let team = id_str(&x["team"]);
            let (dn, dat) = best(&team, "Driving");
            let (an, aat) = best(&team, "Coding");
            let dt = st.get("controlledAttempts").and_then(Value::as_i64).unwrap_or(dn);
            let at = st.get("autoAttempts").and_then(Value::as_i64).unwrap_or(an);
            json!({"rank": i + 1, "team": x["team"], "drv": hc as i64, "auto": ha as i64, "total": (hc + ha) as i64,
                   "tries": dt + at, "drvTries": dt, "autoTries": at, "drvAt": if hc > 0.0 { dat } else { String::new() },
                   "autoAt": if ha > 0.0 { aat } else { String::new() }, "stats": stats(st)})
        })
        .collect();
    solo_runs.sort_by(|a, b| b.3.cmp(&a.3));
    let solo_recent: Vec<Value> = solo_runs
        .iter()
        .take(12)
        .map(|(t, k, sc, at)| json!({"team": t, "kind": k, "score": sc, "at": at}))
        .collect();
    let mut teams = Map::new();
    for t in arr(c2.get("/api/teams"))? {
        let city: Vec<&str> = [s(&t, "city"), s(&t, "region")].into_iter().filter(|x| !x.is_empty()).collect();
        teams.insert(
            id_str(&t["number"]),
            json!({"name": s(&t, "name"), "org": s(&t, "organization"), "city": city.join(", "), "grade": s(&t, "teamGrade")}),
        );
    }

    // Eliminations are created mid-event, so they travel here (the frozen schedule has quals only).
    let mut seeds: HashMap<String, (Value, Value)> = HashMap::new();
    if let Ok(b) = c2.get("/api/matches/eliminations/bracket") {
        for br in b["brackets"].as_array().into_iter().flatten() {
            for se in br["series"].as_array().into_iter().flatten() {
                for g in se["games"].as_array().into_iter().flatten() {
                    seeds.insert(id_str(&g["matchId"]), (se["redSeed"].clone(), se["blueSeed"].clone()));
                }
            }
        }
    }
    let rorder = |r: &str| match r {
        "R32" => 0,
        "R16" => 1,
        "QF" => 2,
        "SF" => 3,
        "F" => 4,
        _ => 9,
    };
    let mut elims: Vec<Value> = matches
        .iter()
        .filter(|m| s(m, "type") == "Alliance" && !matches!(m["round"].as_str(), None | Some("Practice") | Some("Qualification")))
        .map(|m| {
            let (rs, bs) = seeds.get(&id_str(&m["id"])).cloned().unwrap_or((Value::Null, Value::Null));
            let side = |g: &str| -> Vec<Value> {
                m["teams"].as_array().into_iter().flatten().filter(|t| s(t, "group") == g).map(|t| t["team"].clone()).collect()
            };
            let field = fields.get(&id_str(&m["fieldId"])).map(|f| s(f, "name")).unwrap_or("");
            json!({"id": m["name"], "round": m["round"], "series": m["series"], "game": m["matchNumber"], "field": field,
                   "red": side("Red"), "blue": side("Blue"), "rs": rs, "bs": bs})
        })
        .collect();
    elims.sort_by_key(|e| (rorder(s(e, "round")), e["series"].as_i64().unwrap_or(0), e["game"].as_i64().unwrap_or(0)));

    // The event's name and first match day, so the site can list it by name before the schedule is published.
    let ev = c2.get("/api/event").unwrap_or(Value::Null);
    let day = matches
        .iter()
        .filter_map(|m| parse_local(s(m, "scheduledAt")))
        .min()
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    let mut out = json!({"scores": scores, "alliance": alliance, "solo": solo, "soloRecent": solo_recent, "teams": teams, "elims": elims,
                         "event": {"title": s(&ev, "name"), "date": day}});
    if awards {
        let aw: Vec<Value> = arr(c2.get("/api/awards"))?
            .iter()
            .filter(|w| w["teams"].as_array().is_some_and(|t| !t.is_empty()))
            .map(|w| json!({"name": s(w, "name"), "category": s(w, "category"), "teams": w["teams"]}))
            .collect();
        out["awards"] = json!(aw);
        out["final"] = json!(true);
    }
    Ok(out)
}

#[derive(Debug)]
pub struct NoSchedule;

/// The frozen schedule: practice and qualification matches with local times, fields and teams.
/// Same shape the apps load as schedule.json: {event:{title,sub,date,sku,iso}, fields:[..], raw:"P1,10:00AM,0,a,b,c,d|.."}
pub fn schedule(c2: &C2) -> HttpResult<Result<Value, NoSchedule>> {
    let ev = c2.get("/api/event")?;
    let fields: Vec<Value> = arr(c2.get("/api/fields"))?.into_iter().filter(|f| f["deletedAt"].is_null()).collect();
    let mut ms: Vec<Value> = arr(c2.get("/api/matches"))?
        .into_iter()
        .filter(|m| m["deletedAt"].is_null() && s(m, "type") == "Alliance")
        .collect();
    let order = |r: &str| match r {
        "Practice" => 0,
        "Qualification" => 1,
        _ => 2,
    };
    ms.sort_by(|a, b| {
        (order(s(a, "round")), s(a, "scheduledAt"), a["matchNumber"].as_i64().unwrap_or(0))
            .cmp(&(order(s(b, "round")), s(b, "scheduledAt"), b["matchNumber"].as_i64().unwrap_or(0)))
    });
    let used: Vec<&Value> = fields.iter().filter(|f| ms.iter().any(|m| id_str(&m["fieldId"]) == id_str(&f["id"]))).collect();
    let fidx: HashMap<String, usize> = used.iter().enumerate().map(|(i, f)| (id_str(&f["id"]), i)).collect();
    let mut rows = Vec::new();
    for m in &ms {
        let side = |g: &str| -> Vec<String> {
            m["teams"].as_array().into_iter().flatten().filter(|t| s(t, "group") == g).map(|t| id_str(&t["team"])).collect()
        };
        let (red, blue) = (side("Red"), side("Blue"));
        let at = s(m, "scheduledAt");
        let Some(local) = parse_local(at) else { continue };
        if red.len() != 2 || blue.len() != 2 {
            continue;
        }
        let Some(fi) = fidx.get(&id_str(&m["fieldId"])) else { continue };
        let name = s(m, "name").replace([',', '|'], " ");
        rows.push(format!("{},{},{},{},{},{},{}", name, local.format("%-I:%M%p"), fi, red[0], red[1], blue[0], blue[1]));
    }
    if rows.is_empty() {
        return Ok(Err(NoSchedule));
    }
    let first = parse_local(s(&ms[0], "scheduledAt")).unwrap_or_else(Local::now);
    let event = json!({
        "title": if s(&ev, "name").is_empty() { "Event" } else { s(&ev, "name") },
        "sub": "",
        "date": format!("{}{}", first.format("%A, %b "), first.format("%-d")),
        "sku": s(&ev, "eventManagementSystemEventSku"),
        "iso": first.format("%Y-%m-%d").to_string(),
    });
    let names: Vec<&str> = used.iter().map(|f| s(f, "name")).collect();
    Ok(Ok(json!({"event": event, "fields": names, "raw": rows.join("|")})))
}

fn parse_local(at: &str) -> Option<DateTime<Local>> {
    if at.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(&at.replace('Z', "+00:00")).ok().map(|d| d.with_timezone(&Local))
}

/// C2's scoring details reduced to their values: each {"value", "count", "author"} leaf becomes its value,
/// so referee device names and edit counts are never published. Bounded in depth and size.
pub fn compact(v: &Value, depth: usize) -> Value {
    match v {
        Value::Object(m) if m.contains_key("value") && !m["value"].is_object() => compact(&m["value"], depth),
        Value::Object(m) if depth < 4 => Value::Object(
            m.iter()
                .filter(|(k, _)| k.len() <= 24 && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
                .filter(|(k, _)| !matches!(k.as_str(), "author" | "count" | "authors" | "device" | "deviceId"))
                .take(48)
                .map(|(k, v)| (k.clone(), compact(v, depth + 1)))
                .filter(|(_, v)| !v.is_null())
                .collect(),
        ),
        Value::Bool(_) | Value::Number(_) => v.clone(),
        Value::String(t) if t.len() <= 24 => v.clone(),
        _ => Value::Null,
    }
}

#[cfg(test)]
mod compact_tests {
    use super::*;
    #[test]
    fn strips_authors_and_counts() {
        let d = json!({"type": "PinnacleAlliance",
            "redG1": {"red": {"value": 1, "count": 1, "author": "inventive-thoughtful-kangaroo"}, "cups": {"value": 2, "count": 3, "author": ""}},
            "redZoneRoller": {"value": "Yellow", "count": 0, "author": ""},
            "park": {"red1": {"value": true, "count": 1, "author": "x"}},
            "redArp": {"value": false, "count": 0, "author": ""}, "isCollaborative": false});
        let c = compact(&d, 0);
        assert_eq!(c, json!({"type": "PinnacleAlliance", "redG1": {"red": 1, "cups": 2}, "redZoneRoller": "Yellow",
            "park": {"red1": true}, "redArp": false, "isCollaborative": false}));
        assert!(!c.to_string().contains("kangaroo"));
    }
}
