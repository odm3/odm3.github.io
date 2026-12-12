//! What gets published from C2: committed scores, rankings, teams, eliminations, and (only when asked)
//! awards. Same shape as the Python publisher's data.json, which the results and announcer apps read.

use crate::c2::C2;
use crate::http::{id_str, s, HttpError, HttpResult};
use chrono::{DateTime, Local};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// Scores already read, keyed by C2 match id -> (match updatedAt, result). A score is only re-read when
/// C2 changes that match's updatedAt (it does when a score is committed or edited).
#[derive(Default)]
pub struct ScoreCache {
    by_id: HashMap<String, (Value, Option<Value>)>,
}

impl ScoreCache {
    pub fn clear(&mut self) {
        self.by_id.clear();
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
                let prev = seeded.get(&name).filter(|p| p["u"] == key && !key.is_null());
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
                            (Some(r), Some(b)) => Some(json!({"r": r, "b": b, "u": key})),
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
        if let Some(r) = res {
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
                   "n": int(st.get("matchesScored"))})
        })
        .collect();
    let solo: Vec<Value> = arr(c2.get("/api/rankings/solo"))?
        .iter()
        .enumerate()
        .map(|(i, x)| {
            let st = &x["statistics"];
            let (hc, ha) = (num(st.get("highestControlledScore")), num(st.get("highestAutoScore")));
            json!({"rank": i + 1, "team": x["team"], "drv": hc as i64, "auto": ha as i64, "total": (hc + ha) as i64,
                   "tries": (num(st.get("controlledAttempts")) + num(st.get("autoAttempts"))) as i64})
        })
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
    let mut out = json!({"scores": scores, "alliance": alliance, "solo": solo, "teams": teams, "elims": elims,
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
