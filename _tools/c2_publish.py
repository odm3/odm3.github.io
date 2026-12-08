#!/usr/bin/env python3
"""Publish committed scores and rankings from RECF Competition Control (C2)
to the Route 1 Rumble GitHub Pages site.

Run from anywhere inside your local odm3.github.io clone:

    python3 _tools/c2_publish.py

First run prints a device code. Approve it in C2 under Devices as a Display.
The token is saved to ~/.c2_publish_token (outside the repo) for later runs.

What gets published (route1rumble/data.json):
  - scores for matches C2 marks as scored AND committed, unless that field
    has scores hidden
  - alliance and solo rankings, team names/schools/cities
Nothing else (no coach contacts, no device info). The schedule embedded in
the page is never changed by this script.

New event:
  cp -r route1rumble myevent         (then)
  python3 _tools/c2_publish.py --site myevent --export-schedule

After the awards ceremony:
  python3 _tools/c2_publish.py --final     publish award winners, mark results final

Options:
  --site DIR       event folder under the repo root (default route1rumble)
  --export-schedule  write DIR/schedule.js from C2's current schedule and exit
  --once           publish one time and exit
  --interval N     seconds between checks (default 120)
  --dry-run        write data.json but do not commit or push
  --c2 URL         C2 address (default http://localhost:53243)
  --serve PORT     also serve the event folder to the tournament network, e.g.
                   --serve 8080 -> http://<mac-ip>:8080/announcer.html (works
                   with no internet; data.json is refreshed locally every check
                   and pushed when internet is available). Also writes
                   live.json (match on each field, every --live-interval s,
                   default 5) for the announcer's Follow live. Never pushed.
"""
import argparse
import json
import os
import subprocess
import sys
import time
import urllib.error
import urllib.request
import uuid
from datetime import datetime, timezone
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
SITE = REPO / "route1rumble"  # replaced by --site
TOKEN_FILE = Path.home() / ".c2_publish_token"


def log(msg):
    print(f"[{datetime.now():%H:%M:%S}] {msg}", flush=True)


def notify(title, msg):
    """Desktop notification so a background run can still ask for attention. Best effort, any OS."""
    try:
        if sys.platform == "darwin":
            esc = lambda x: x.replace("\\", "\\\\").replace('"', '\\"')
            subprocess.run(["osascript", "-e",
                            f'display notification "{esc(msg)}" with title "{esc(title)}" sound name "Glass"'],
                           capture_output=True, timeout=10)
        elif os.name == "nt":
            q = lambda x: x.replace("'", "''")
            ps = ("Add-Type -AssemblyName System.Windows.Forms;"
                  "$n=New-Object System.Windows.Forms.NotifyIcon;$n.Icon=[System.Drawing.SystemIcons]::Information;"
                  f"$n.Visible=$true;$n.ShowBalloonTip(30000,'{q(title)}','{q(msg)}','Info');Start-Sleep 30;$n.Dispose()")
            subprocess.Popen(["powershell", "-NoProfile", "-WindowStyle", "Hidden", "-Command", ps],
                             creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0))
        else:
            subprocess.run(["notify-send", title, msg], capture_output=True, timeout=10)
    except Exception:
        pass


def keep_awake():
    """Stop the computer idle-sleeping while the publisher runs (display may still sleep)."""
    try:
        if sys.platform == "darwin":
            subprocess.Popen(["caffeinate", "-i", "-w", str(os.getpid())])
        elif os.name == "nt":
            import ctypes
            ES_CONTINUOUS, ES_SYSTEM_REQUIRED = 0x80000000, 0x00000001
            ctypes.windll.kernel32.SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)
        else:
            subprocess.Popen(["systemd-inhibit", "--what=idle:sleep", "--who=c2-publisher",
                              "--why=publishing scores", "tail", f"--pid={os.getpid()}", "-f", os.devnull],
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        return True
    except Exception:
        return False


class C2:
    def __init__(self, base, token_file=None, name="Score publisher", role="Display"):
        self.base = base.rstrip("/")
        self.token_file = token_file or TOKEN_FILE
        self.name, self.role = name, role
        self.token = self.token_file.read_text(encoding="utf-8").strip() if self.token_file.exists() else ""

    def req(self, method, path, body=None, auth=True):
        data = json.dumps(body).encode() if body is not None else None
        r = urllib.request.Request(self.base + path, data=data, method=method)
        r.add_header("Accept", "application/json")
        if data is not None:
            r.add_header("Content-Type", "application/json")
        if auth and self.token:
            r.add_header("Authorization", f"Bearer {self.token}")
        with urllib.request.urlopen(r, timeout=15) as resp:
            raw = resp.read()
            return json.loads(raw) if raw else None

    def get(self, path):
        return self.req("GET", path)

    def authorized(self):
        if not self.token:
            return False
        try:
            me = self.get("/api/auth/me")
            return bool(me and me.get("id"))
        except urllib.error.HTTPError as e:
            if e.code in (401, 403):
                return False
            raise

    def pair(self):
        start = self.req("POST", "/api/auth/device/start", {
            "humanName": self.name,
            "deviceId": str(uuid.uuid4()),
            "kiosk": False,
        }, auth=False)
        code = start.get("deviceCode", "")
        rid = start.get("requestId", "")
        every = max(1, int(start.get("pollIntervalSeconds") or 2))
        print("\n" + "=" * 52)
        print(f"  Approve this device in C2 > Devices:  {code}")
        print(f"  Or open: {self.base}/devices?code={code}")
        print(f"  Give it the {self.role} role.")
        print("=" * 52 + "\n", flush=True)
        notify(f"C2 {self.name} needs approval", f"Approve device code {code} in C2 > Devices ({self.role} role).")
        while True:
            time.sleep(every)
            p = self.req("POST", "/api/auth/device/poll",
                         {"requestId": rid, "includeToken": True}, auth=False) or {}
            status = p.get("status")
            if status == "Expired":
                raise SystemExit("Device code expired. Run the script again.")
            if status == "Authorized":
                tok = find_token(p)
                if not tok:
                    raise SystemExit("Approved, but C2 returned no token:\n" + json.dumps(p)[:500])
                self.token = tok
                self.token_file.write_text(tok, encoding="utf-8")
                try:
                    os.chmod(self.token_file, 0o600)
                except OSError:
                    pass
                log(f"Approved. Token saved to {self.token_file}")
                return


def find_token(obj):
    if isinstance(obj, dict):
        for k, v in obj.items():
            if k.lower() in ("token", "accesstoken", "bearertoken") and isinstance(v, str) and v:
                return v
        for v in obj.values():
            t = find_token(v)
            if t:
                return t
    elif isinstance(obj, list):
        for v in obj:
            t = find_token(v)
            if t:
                return t
    return None


score_cache = {}  # match id -> (updatedAt, result or None); a score is re-read only when C2's match updatedAt changes


def seed_cache():
    """Reuse scores already published (data.json keeps each match's updatedAt as "u"),
    so a restart doesn't re-read every scored match from C2."""
    try:
        old = json.loads((SITE / "data.json").read_text(encoding="utf-8")).get("scores", {})
    except (OSError, ValueError):
        return {}
    return {name: v for name, v in old.items() if isinstance(v, dict) and v.get("u")}


LIVE_REF = {"fields": [], "names": {}}  # refreshed by build(); read by the live thread


SITE_FINAL = {"on": False}
PUBLISH_AWARDS = {"on": False}  # set by --publish-awards / --final; off during events so the ceremony isn't spoiled


def build(c2, seeded=None):
    seeded = seeded or {}
    fields = {f["id"]: f for f in c2.get("/api/fields") or []}
    matches = [m for m in (c2.get("/api/matches") or []) if not m.get("deletedAt")]
    LIVE_REF["fields"] = [f for f in fields.values()
                          if not f.get("deletedAt") and f.get("primaryType") == "Alliance"]
    LIVE_REF["names"] = {m["id"]: m.get("name") for m in matches}
    scores = {}
    for m in matches:
        if not m.get("isScored") or m.get("type") != "Alliance":
            continue
        if fields.get(m.get("fieldId"), {}).get("scoreHidden"):
            continue
        key = m.get("updatedAt")
        cached = score_cache.get(m["id"])
        prev = seeded.get(m["name"])
        if cached and cached[0] == key:
            res = cached[1]
        elif prev and prev.get("u") == key:
            res = prev
            score_cache[m["id"]] = (key, res)
        else:
            try:
                s = c2.get(f"/api/matches/{m['id']}/score") or {}
            except urllib.error.HTTPError as e:
                if e.code == 404:
                    continue
                raise
            res = None
            if s.get("isCommitted") and not s.get("hidden") and not s.get("isHidden"):
                by = {x.get("group"): x.get("score") for x in s.get("scores") or []}
                if "Red" in by and "Blue" in by:
                    res = {"r": by["Red"], "b": by["Blue"], "u": key}
            score_cache[m["id"]] = (key, res)
        if res:
            scores[m["name"]] = res

    ar = []
    for i, x in enumerate(c2.get("/api/rankings/alliance") or []):
        st = x.get("statistics") or {}
        ar.append({"rank": i + 1, "team": x.get("team"),
                   "w": st.get("wins", 0), "l": st.get("losses", 0), "t": st.get("ties", 0),
                   "avg": round(st.get("averageScore") or 0, 1),
                   "n": st.get("matchesScored", 0)})
    sr = []
    for i, x in enumerate(c2.get("/api/rankings/solo") or []):
        st = x.get("statistics") or {}
        hc, ha = st.get("highestControlledScore") or 0, st.get("highestAutoScore") or 0
        sr.append({"rank": i + 1, "team": x.get("team"), "drv": hc, "auto": ha,
                   "total": hc + ha,
                   "tries": (st.get("controlledAttempts") or 0) + (st.get("autoAttempts") or 0)})
    teams = {t["number"]: {"name": t.get("name", ""), "org": t.get("organization", ""),
                           "city": ", ".join(x for x in (t.get("city"), t.get("region")) if x),
                           "grade": t.get("teamGrade", "")}
             for t in c2.get("/api/teams") or []}
    # Eliminations are created mid-event, so they travel in data.json (the frozen schedule.js has quals only).
    seeds = {}
    try:
        for br in (c2.get("/api/matches/eliminations/bracket") or {}).get("brackets", []):
            for se in br.get("series", []):
                for g in se.get("games", []):
                    seeds[str(g.get("matchId"))] = (se.get("redSeed"), se.get("blueSeed"))
    except Exception:  # seeds are nice-to-have; never let them block score publishing
        pass
    rorder = {"R32": 0, "R16": 1, "QF": 2, "SF": 3, "F": 4}
    elims = []
    for m in matches:
        if m.get("type") != "Alliance" or m.get("round") in ("Practice", "Qualification", None):
            continue
        rs, bs = seeds.get(str(m["id"]), (None, None))
        elims.append({"id": m["name"], "round": m.get("round"), "series": m.get("series"), "game": m.get("matchNumber"),
                      "field": fields.get(m.get("fieldId"), {}).get("name", ""),
                      "red": [t["team"] for t in m.get("teams", []) if t.get("group") == "Red"],
                      "blue": [t["team"] for t in m.get("teams", []) if t.get("group") == "Blue"],
                      "rs": rs, "bs": bs})
    elims.sort(key=lambda e: (rorder.get(e["round"], 9), e["series"] or 0, e["game"] or 0))
    out = {"scores": scores, "alliance": ar, "solo": sr, "teams": teams, "elims": elims}
    if PUBLISH_AWARDS["on"]:
        out["awards"] = [{"name": w.get("name", ""), "category": w.get("category", ""), "teams": w.get("teams") or []}
                         for w in (c2.get("/api/awards") or []) if w.get("teams")]
        out["final"] = True
        if SITE_FINAL["on"]:
            update_registry(SITE.name, {}, status="final")
    return out


SCHEDULE_HELPERS = r'''window.R1R.matches=window.R1R.raw.split("|").map(function(s){var a=s.split(","),t=a[1].replace(/[AP]M/,"").split(":").map(Number),pm=/PM$/.test(a[1]);return{id:a[0],time:a[1].replace(/(AM|PM)/," $1"),min:((t[0]%12)+(pm?12:0))*60+t[1],f:+a[2],red:[a[3],a[4]],blue:[a[5],a[6]]}});
window.R1R.esc=function(s){return String(s==null?"":s).replace(/[&<>"\']/g,function(c){return{"&":"&amp;","<":"&lt;",">":"&gt;",'"':"&quot;","\'":"&#39;"}[c]})};
window.R1R.load=function(cb){fetch("data.json?t="+Date.now(),{cache:"no-store"}).then(function(r){return r.ok?r.json():null}).then(function(d){cb(d||{})}).catch(function(){cb({})})};
'''


def export_schedule(c2, site, title=None, sub=None):
    ev = c2.get("/api/event") or {}
    fields = [f for f in (c2.get("/api/fields") or []) if not f.get("deletedAt")]
    order = {"Practice": 0, "Qualification": 1}
    ms = [m for m in (c2.get("/api/matches") or [])
          if not m.get("deletedAt") and m.get("type") == "Alliance"]
    ms.sort(key=lambda m: (order.get(m.get("round"), 2), m.get("scheduledAt") or "", m.get("matchNumber") or 0))
    used = [f for f in fields if any(m.get("fieldId") == f["id"] for m in ms)]
    fidx = {f["id"]: i for i, f in enumerate(used)}
    rows, skipped = [], []
    for m in ms:
        red = [t["team"] for t in m.get("teams", []) if t.get("group") == "Red"]
        blue = [t["team"] for t in m.get("teams", []) if t.get("group") == "Blue"]
        if len(red) != 2 or len(blue) != 2 or not m.get("scheduledAt"):
            skipped.append(m.get("name"))
            continue
        local = datetime.fromisoformat(m["scheduledAt"].replace("Z", "+00:00")).astimezone()
        hhmm = local.strftime("%I:%M%p").lstrip("0")
        name = str(m["name"]).replace(",", " ").replace("|", " ")
        rows.append(",".join([name, hhmm, str(fidx[m["fieldId"]]), *red, *blue]))
    if not rows:
        raise SystemExit("C2 returned no alliance matches with a schedule. Generate the schedule in C2 first.")
    first = datetime.fromisoformat(ms[0]["scheduledAt"].replace("Z", "+00:00")).astimezone()
    meta = {"title": title or ev.get("name") or site.name, "sub": sub or "",
            "date": first.strftime("%A, %b ") + str(first.day), "sku": ev.get("eventManagementSystemEventSku", "")}
    js = ("window.R1R={event:" + json.dumps(meta) + ",fields:" + json.dumps([f.get("name", "") for f in used]) +
          ",raw:" + json.dumps("|".join(rows)) + "};\n" + SCHEDULE_HELPERS)
    site.mkdir(parents=True, exist_ok=True)
    (site / "schedule.js").write_text(js, encoding="utf-8")
    update_registry(site.name, {"code": ev.get("eventManagementSystemEventSku") or None, "id": ev.get("id"),
                                "title": meta["title"], "sub": meta["sub"], "date": first.strftime("%Y-%m-%d")})
    log(f"Wrote {site.name}/schedule.js: {len(rows)} matches on {len(used)} fields"
        + (f"; skipped {', '.join(skipped)}" if skipped else ""))
    log("Check the pages locally, then commit and push it yourself (the schedule never auto-publishes).")


def update_registry(slug, info, status=None):
    """events.json at the repo root lists every event so /<event code> routes (announcer, results) can find it."""
    path = REPO / "events.json"
    try:
        events = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        events = []
    e = next((x for x in events if x.get("slug") == slug), None)
    if e is None:
        e = {"slug": slug, "status": "live"}
        events.append(e)
    e.update({k: v for k, v in info.items() if v})
    if status:
        e["status"] = status
    path.write_text("[\n" + ",\n".join("  " + json.dumps(x) for x in events) + "\n]\n", encoding="utf-8")
    log(f"events.json: {slug} registered as /{e.get('code') or slug}. Run _tools/build_announce.py, then commit.")


def git(*args):
    return subprocess.run(["git", "-C", str(REPO), *args], capture_output=True, text=True)


PENDING = {"push": False, "what": ""}


def publish(payload, dry):
    """Write data.json when it changed; push it unless dry. Retries a failed push next cycle."""
    OUT = SITE / "data.json"
    old = None
    if OUT.exists():
        try:
            old = json.loads(OUT.read_text(encoding="utf-8"))
        except ValueError:
            pass
    changed = not (old and {k: v for k, v in old.items() if k != "updated"} == payload)
    n = len(payload["scores"])
    if changed:
        was = (old or {}).get("scores", {})
        new = [k for k in payload["scores"] if k not in was]
        rb = lambda v: (v.get("r"), v.get("b")) if isinstance(v, dict) else v
        upd = [k for k in payload["scores"] if k in was and rb(was[k]) != rb(payload["scores"][k])]
        gone = [k for k in was if k not in payload["scores"]]
        parts = ([f"new {', '.join(new)}"] if new else []) + ([f"updated {', '.join(upd)}"] if upd else []) \
            + ([f"removed {', '.join(gone)}"] if gone else [])
        PENDING["what"] = "; ".join(parts) or ("score metadata" if was != payload["scores"] else "rankings/teams only")
        doc = {"updated": datetime.now(timezone.utc).isoformat(timespec="seconds"), **payload}
        OUT.write_text(json.dumps(doc, separators=(",", ":")), encoding="utf-8")
        PENDING["push"] = True
    if not PENDING["push"]:
        return False
    if dry:
        log(f"Wrote data.json ({PENDING['what']}), dry run, not pushed")
        PENDING["push"] = False
        return True
    git("pull", "-q", "--rebase", "--autostash")
    git("add", str(OUT.relative_to(REPO)), "events.json")
    c = git("commit", "-q", "-m", f"{SITE.name}: {PENDING['what']} ({n} scored)")
    out = c.stdout + c.stderr
    if c.returncode != 0 and "nothing to commit" not in out and "no changes added" not in out:
        log("git commit failed: " + (c.stderr or c.stdout).strip().splitlines()[-1][:160])
        return True
    p = git("push", "-q")
    if p.returncode != 0:
        log("Saved locally; git push failed (no internet?). Will retry next check. " + (p.stderr.strip().splitlines() or [""])[0][:120])
        return True
    PENDING["push"] = False
    log(f"Published: {PENDING['what']}. Live in about a minute.")
    return True


def timer_state(t):
    """Field timer state, matching C2's own rules: a loaded match sits on a Wait component at index 0."""
    if not t or not t.get("matchId"):
        return "empty"
    if t.get("isComplete"):
        return "done"
    cur = t.get("currentComponent") or {}
    if (t.get("index") or 0) == 0 and (not cur or cur.get("type") == "Wait"):
        return "waiting"
    if cur.get("type") == "Wait":
        return "paused"
    return "running"


def live_loop(c2, site, every):
    """Every few seconds, write site/live.json with the match loaded on each field.
    Local only (never committed); the announcer's Follow live reads it on the LAN."""
    out, tmp = site / "live.json", site / ".live.json.tmp"
    warned = False
    while True:
        try:
            rows = []
            for f in LIVE_REF["fields"]:
                st = c2.get(f"/api/fields/{f['id']}/timer") or {}
                t = st.get("timer") or {}
                mid = t.get("matchId")
                if not mid:
                    continue
                state = timer_state(t)
                cur = t.get("currentComponent") or {}
                rows.append({"field": f.get("name", ""), "match": LIVE_REF["names"].get(str(mid), ""),
                             "state": {"waiting": "queued", "paused": "running"}.get(state, state),
                             "phase": cur.get("mode") or ("pause" if state == "paused" else None),
                             "left": (st.get("currentComponentStatus") or {}).get("millisecondsLeft"),
                             "started": st.get("startedAt")})
            tmp.write_text(json.dumps({"updated": datetime.now(timezone.utc).isoformat(timespec="seconds"),
                                       "fields": rows}, separators=(",", ":")), encoding="utf-8")
            os.replace(tmp, out)
            warned = False
        except Exception as e:  # keep the publisher alive no matter what
            if not warned:
                log(f"Live field status unavailable ({e}); will keep trying.")
                warned = True
        time.sleep(every)


_LOCK = None


def single_instance():
    """Hold a localhost port for the life of the process; a second publisher can't bind it."""
    global _LOCK
    import socket
    _LOCK = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    try:
        _LOCK.bind(("127.0.0.1", 47653))
        _LOCK.listen(1)
        return True
    except OSError:
        return False


def serve(site, port, control=None):
    """Serve the event folder on the tournament network so devices without internet can use it."""
    import functools
    import socket
    import threading
    from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer

    class Quiet(SimpleHTTPRequestHandler):
        def log_message(self, *a):
            pass

        def end_headers(self):
            self.send_header("Cache-Control", "no-store")
            super().end_headers()

        def do_GET(self):
            if self.path.startswith("/control"):
                return control.handle(self) if control else self.send_error(404)
            return super().do_GET()

        def do_POST(self):
            if control and self.path.startswith("/control/"):
                return control.handle(self)
            self.send_error(404)

    try:
        httpd = ThreadingHTTPServer(("0.0.0.0", port), functools.partial(Quiet, directory=str(site)))
    except OSError as e:
        log(f"Can't serve the venue-network pages on port {port}: {e.strerror or e}. Another program is using it. "
            f"Publishing continues without them; free the port or pick another (e.g. --serve 8081).")
        return False
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    ips = set()
    try:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.connect(("10.255.255.255", 1))
        ips.add(s.getsockname()[0])
        s.close()
    except OSError:
        pass
    try:
        for info in socket.getaddrinfo(socket.gethostname(), None, socket.AF_INET):
            ips.add(info[4][0])
    except OSError:
        pass
    ips.discard("127.0.0.1")
    log(f"Serving {site.name} on the local network (no internet needed):")
    for ip in sorted(ips) or ["<this computer's IP>"]:
        print(f"    http://{ip}:{port}/announcer.html   http://{ip}:{port}/", flush=True)
    return True


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--c2", default="http://localhost:53243")
    ap.add_argument("--interval", type=int, default=120)
    ap.add_argument("--once", action="store_true")
    ap.add_argument("--dry-run", action="store_true")
    ap.add_argument("--site", default="route1rumble")
    ap.add_argument("--export-schedule", action="store_true")
    ap.add_argument("--pair-only", action="store_true", help="pair with C2 (if needed) and exit")
    ap.add_argument("--log", help="append output to this file (used by the background service)")
    ap.add_argument("--allow-sleep", action="store_true", help="don't keep the computer awake while publishing")
    ap.add_argument("--reopen", action="store_true",
                    help="allow normal publishing again after --final (drops awards and the final flag)")
    ap.add_argument("--final", action="store_true",
                    help="after awards: publish award winners and mark results final, then exit (implies --once)")
    ap.add_argument("--title", help="heading for --export-schedule (default: C2 event name)")
    ap.add_argument("--sub", help="subheading for --export-schedule")
    ap.add_argument("--serve", type=int, metavar="PORT", help="also serve the event folder on the local network")
    ap.add_argument("--live-interval", type=int, default=5, help="seconds between field status checks with --serve (default 5)")
    ap.add_argument("--pair-control", action="store_true",
                    help="pair the announcer match-control device (Head Referee role) and exit")
    ap.add_argument("--set-control-pin", action="store_true", help="set the PIN for announcer match control and exit")
    ap.add_argument("--no-control", action="store_true", help="don't offer announcer match control even if set up")
    a = ap.parse_args()
    if a.final:
        a.once = True
        PUBLISH_AWARDS["on"] = True
        SITE_FINAL["on"] = True
    if a.log:
        Path(a.log).parent.mkdir(parents=True, exist_ok=True)
        sys.stdout = sys.stderr = open(a.log, "a", buffering=1, encoding="utf-8")
    global SITE
    SITE = REPO / a.site
    if not (REPO / ".git").exists():
        raise SystemExit(f"Not inside the site repo: {REPO}")
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import c2_control
    if a.set_control_pin:
        c2_control.set_pin()
        return
    c2 = C2(a.c2)
    waited = 0
    while True:
        try:
            try:
                c2.req("GET", "/api/auth/status", auth=False)
            except urllib.error.HTTPError:
                pass  # C2 answered, so it's up
            ok = c2.authorized()
            break
        except (urllib.error.URLError, TimeoutError, ConnectionError) as e:
            if waited % 300 == 0:
                log(f"Can't reach C2 at {a.c2} ({e}). Is it running? Will keep checking every 10s.")
            waited += 10
            time.sleep(10)
    if not ok:
        c2.pair()
    if a.pair_only:
        log("Paired with C2; token saved.")
        return
    if a.pair_control:
        ctl = C2(a.c2, c2_control.CONTROL_TOKEN, name="Announcer control", role="Head Referee")
        if not ctl.authorized():
            ctl.pair()
        log("Announcer control device paired.")
        if not c2_control.pin_is_set():
            log("Now set a PIN: --set-control-pin (or c2-results set-pin)")
        return
    if a.export_schedule:
        export_schedule(c2, SITE, a.title, a.sub)
        return
    if not (SITE / "schedule.js").exists():
        raise SystemExit(f"{a.site}/schedule.js not found. Run with --export-schedule first.")
    try:
        is_final = json.loads((SITE / "data.json").read_text(encoding="utf-8")).get("final")
    except (OSError, ValueError):
        is_final = False
    if is_final and not a.final and not a.reopen:
        log(f"{a.site} results are marked final (awards published). Not publishing, so they aren't overwritten. "
            "Use --final to republish final results, or --reopen to resume normal publishing.")
        return
    if not a.once and not single_instance():
        log("Another publisher is already running on this computer (a Terminal window or the background "
            "service). Stop it first: Ctrl-C in its window, or 'c2-results stop'. Exiting.")
        notify("C2 publisher already running", "A second copy was started and exited. Only one can run at a time.")
        return
    if not a.once and not a.allow_sleep and keep_awake():
        log("Keeping this computer awake while publishing.")
    control = None
    if a.serve and not a.no_control and c2_control.ready():
        control = c2_control.Controller(C2(a.c2, c2_control.CONTROL_TOKEN, name="Announcer control",
                                           role="Head Referee"), log, timer_state)
        log("Announcer match control is ON (PIN required). Disable with --no-control.")
    if a.serve and serve(SITE, a.serve, control):
        try:
            build(c2)  # prime field and match names for the live thread
        except Exception:
            pass
        import threading
        threading.Thread(target=live_loop, args=(c2, SITE, a.live_interval), daemon=True).start()
        log(f"Announcer Follow live: field status refreshed every {a.live_interval}s on the LAN.")
    log(f"Watching {a.c2} every {a.interval}s. Ctrl-C to stop.")
    seeded = seed_cache()
    PENDING.update(push=True, what="startup sync")  # push anything left unpushed by a previous run
    while True:
        try:
            if not publish(build(c2, seeded), a.dry_run):
                log("No new committed scores.")
        except urllib.error.HTTPError as e:
            if e.code in (401, 403):
                log("C2 rejected the token (device removed or disabled). Re-pairing.")
                c2.pair()
                continue
            log(f"C2 error {e.code} on {e.url}")
        except (urllib.error.URLError, TimeoutError, ConnectionError) as e:
            log(f"Can't reach C2 ({e}). Is it running? Retrying.")
        if a.once:
            break
        try:
            time.sleep(a.interval)
        except KeyboardInterrupt:
            break


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        print()
