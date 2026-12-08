"""Announcer match control: load, start, end, abort and clear matches on C2 fields from the announcer view.

Runs inside the publisher's venue-network server (--serve). The browser never sees C2's token:
the page calls /control/... on the publisher, which checks the PIN and calls C2 with a separate
device paired as Head Referee (C2 permission ControlAllianceFieldTimers).

C2 endpoints used (same ones C2's own Field Control screen calls):
  POST /api/fields/{id}/timer/start            body {components, matchId}   load a match (waits at a Wait step)
  POST /api/fields/{id}/timer/advance?matchId=  start / continue from a Wait step (auton -> driver)
  POST /api/fields/{id}/timer/end               end the current period early
  POST /api/fields/{id}/timer/cancel?aborted=false|true   clear the field / abort the match
  GET  /api/fields/{id}/timer                   state
  GET  /api/event/config/alliance               timer template (components) for alliance matches

Setup (once per computer):  c2-results pair-control   then   c2-results set-pin
"""
import hashlib
import hmac
import json
import os
import secrets
import threading
import time
import urllib.error
from pathlib import Path

CONTROL_TOKEN = Path.home() / ".c2_control_token"
CONTROL_CFG = Path.home() / ".c2_control.json"
ACTIONS = ("load", "start", "end", "clear", "abort")


def pin_is_set():
    try:
        return bool(json.loads(CONTROL_CFG.read_text(encoding="utf-8")).get("hash"))
    except (OSError, ValueError):
        return False


def ready():
    return CONTROL_TOKEN.exists() and CONTROL_TOKEN.read_text(encoding="utf-8").strip() and pin_is_set()


def _hash(pin, salt):
    return hashlib.pbkdf2_hmac("sha256", pin.encode(), bytes.fromhex(salt), 200_000).hex()


def set_pin():
    import getpass
    while True:
        p1 = getpass.getpass("New announcer control PIN (4+ characters): ")
        if len(p1) < 4:
            print("Too short.")
            continue
        if getpass.getpass("Repeat PIN: ") != p1:
            print("Didn't match, try again.")
            continue
        break
    salt = secrets.token_hex(16)
    CONTROL_CFG.write_text(json.dumps({"salt": salt, "hash": _hash(p1, salt)}), encoding="utf-8")
    try:
        os.chmod(CONTROL_CFG, 0o600)
    except OSError:
        pass
    print(f"PIN saved ({CONTROL_CFG}). Restart the publisher to enable match control.")


def check_pin(pin):
    try:
        cfg = json.loads(CONTROL_CFG.read_text(encoding="utf-8"))
        return hmac.compare_digest(_hash(pin or "", cfg["salt"]), cfg["hash"])
    except (OSError, ValueError, KeyError):
        return False


def find_components(obj):
    """The timer template inside C2's alliance config: a list of {type, durationMilliseconds, ...}."""
    if isinstance(obj, list) and obj and all(isinstance(x, dict) and "type" in x and "durationMilliseconds" in x
                                             for x in obj):
        return obj
    if isinstance(obj, dict):
        for k in ("components", "timer", "timerComponents"):
            if k in obj:
                r = find_components(obj[k])
                if r:
                    return r
        obj = list(obj.values())
    if isinstance(obj, list):
        for v in obj:
            r = find_components(v)
            if r:
                return r
    return None


class ControlError(Exception):
    def __init__(self, msg, code=409):
        super().__init__(msg)
        self.code = code


class Controller:
    def __init__(self, c2, log, timer_state):
        self.c2, self.log, self.timer_state = c2, log, timer_state
        self.lock = threading.Lock()
        self.fails = {}  # ip -> [count, first_ts]

    # ---- C2 helpers
    def _fields(self):
        return {f["name"]: f["id"] for f in (self.c2.get("/api/fields") or [])
                if not f.get("deletedAt") and f.get("primaryType") == "Alliance"}

    def _match(self, name):
        for m in self.c2.get("/api/matches") or []:
            if m.get("name") == name and not m.get("deletedAt") and m.get("type") == "Alliance":
                return m
        raise ControlError(f"No alliance match named {name} in C2.", 404)

    def _timer(self, fid):
        return (self.c2.get(f"/api/fields/{fid}/timer") or {}).get("timer") or {}

    def _fid(self, field):
        fid = self._fields().get(field)
        if not fid:
            raise ControlError(f"No alliance field named {field} in C2.", 404)
        return fid

    def state(self):
        timer_state = self.timer_state
        names = {m["id"]: m.get("name") for m in (self.c2.get("/api/matches") or [])}
        out = []
        for name, fid in self._fields().items():
            t = self._timer(fid)
            out.append({"field": name, "match": names.get(str(t.get("matchId")), None),
                        "state": timer_state(t), "phase": (t.get("currentComponent") or {}).get("mode")})
        return {"fields": out}

    def act(self, action, field, match=None):
        timer_state = self.timer_state
        fid = self._fid(field)
        t = self._timer(fid)
        st = timer_state(t)
        loaded = str(t.get("matchId")) if t.get("matchId") else None
        if action == "load":
            m = self._match(match)
            if st in ("running", "paused"):
                raise ControlError(f"{field} has a match in progress. End or abort it first.")
            comps = find_components(self.c2.get("/api/event/config/alliance"))
            if not comps:
                raise ControlError("Couldn't read the match timer setup from C2. Load the match from C2's "
                                   "Field Control screen instead.", 502)
            self.c2.req("POST", f"/api/fields/{fid}/timer/start", {"components": comps, "matchId": m["id"]})
            return f"{match} loaded on {field}."
        if action == "start":
            if st not in ("waiting", "paused"):
                raise ControlError(f"Nothing waiting to start on {field} (it's {st}).")
            if match:
                m = self._match(match)
                if loaded != str(m["id"]):
                    raise ControlError(f"{field} has a different match loaded. Load {match} first.")
            q = f"?matchId={loaded}" if loaded else ""
            self.c2.req("POST", f"/api/fields/{fid}/timer/advance{q}")
            return f"Started on {field}."
        if action == "end":
            if st != "running":
                raise ControlError(f"No running period to end on {field}.")
            self.c2.req("POST", f"/api/fields/{fid}/timer/end")
            return f"Ended the current period on {field}."
        if action == "abort":
            if st not in ("running", "paused", "waiting"):
                raise ControlError(f"No match to abort on {field}.")
            self.c2.req("POST", f"/api/fields/{fid}/timer/cancel?aborted=true")
            return f"Aborted the match on {field}."
        if action == "clear":
            if st in ("running", "paused"):
                raise ControlError(f"{field} is mid-match. Abort instead if you mean to stop it.")
            self.c2.req("POST", f"/api/fields/{fid}/timer/cancel?aborted=false")
            return f"Cleared {field}."
        raise ControlError("Unknown action.", 400)

    # ---- HTTP
    def _send(self, h, code, obj):
        body = json.dumps(obj).encode()
        h.send_response(code)
        h.send_header("Content-Type", "application/json")
        h.send_header("Content-Length", str(len(body)))
        h.end_headers()
        h.wfile.write(body)

    def _locked_out(self, ip):
        n, t0 = self.fails.get(ip, (0, 0))
        if time.time() - t0 > 120:
            self.fails.pop(ip, None)
            return False
        return n >= 5

    def handle(self, h):
        ip = h.client_address[0]
        try:
            if h.command == "GET" and h.path.split("?")[0] == "/control/state":
                return self._send(h, 200, self.state())
            action = h.path.split("?")[0].rsplit("/", 1)[-1]
            if h.command != "POST" or action not in ACTIONS:
                return self._send(h, 404, {"error": "Not found"})
            if self._locked_out(ip):
                return self._send(h, 429, {"error": "Too many wrong PINs. Wait two minutes."})
            if not check_pin(h.headers.get("X-Control-Pin")):
                n, t0 = self.fails.get(ip, (0, time.time()))
                self.fails[ip] = (n + 1, t0)
                return self._send(h, 401, {"error": "Wrong PIN."})
            self.fails.pop(ip, None)
            n = int(h.headers.get("Content-Length") or 0)
            req = json.loads(h.rfile.read(min(n, 4096)) or b"{}") if n else {}
            field, match = str(req.get("field", "")), req.get("match")
            with self.lock:
                msg = self.act(action, field, str(match) if match else None)
            self.log(f"CONTROL {ip}: {action} field={field} match={match or '-'} -> {msg}")
            return self._send(h, 200, {"ok": True, "message": msg})
        except ControlError as e:
            self.log(f"CONTROL {ip}: refused: {e}")
            return self._send(h, e.code, {"error": str(e)})
        except urllib.error.HTTPError as e:
            detail = ""
            try:
                detail = e.read().decode(errors="replace")[:200]
            except Exception:
                pass
            hint = " (is the control device paired as Head Referee?)" if e.code in (401, 403) else ""
            self.log(f"CONTROL {ip}: C2 said {e.code}{hint} {detail}")
            return self._send(h, 502, {"error": f"C2 refused ({e.code}){hint}."})
        except Exception as e:
            self.log(f"CONTROL {ip}: error {e}")
            return self._send(h, 502, {"error": f"Couldn't reach C2: {e}"})
