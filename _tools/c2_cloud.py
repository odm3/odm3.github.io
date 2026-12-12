#!/usr/bin/env python3
"""Cloud sink for the C2 publisher: uploads to the dmvrise-api Worker, which stores in R2.

Two ways a computer is allowed to publish (saved in ~/.c2_publish.json, chmod 600):
  registered machine  {"api": ..., "device": "dvk_...", "name": ...}   "c2-results register", approved once on
                      the admin page; publishes whatever event C2 has loaded, every event, set and forget
  event key           {"api": ..., "key": "evk_...", "code": "ACH..."}  "c2-results setup"; that one event only
    ~/.c2_publish/<code>/  local copy of what was uploaded (schedule.json, data.json, fields.json);
                           the venue-network server reads it, and restarts reuse it

Admin (event partner who runs the site), from any computer:
    python3 _tools/c2_cloud.py create ACH20270001 --title "Doswell Signature Event" --date 2027-02-20
    python3 _tools/c2_cloud.py revoke ACH20270001 evk_...
    python3 _tools/c2_cloud.py status ACH20270001 hidden|live|final
  The admin token is read from C2_ADMIN_TOKEN or asked for (never saved).
"""
import argparse
import getpass
import json
import os
import sys
import urllib.error
import urllib.request
from pathlib import Path

CONFIG = Path.home() / ".c2_publish.json"
CACHE_ROOT = Path.home() / ".c2_publish"
DEFAULT_API = "https://api.blackmathnerd.app"
UA = "c2-publisher/2 (+https://results.blackmathnerd.app)"


class CloudError(Exception):
    def __init__(self, status, msg):
        super().__init__(msg)
        self.status = status


def load_config():
    try:
        cfg = json.loads(CONFIG.read_text(encoding="utf-8"))
        return cfg if (cfg.get("key") or cfg.get("device")) else None
    except (OSError, ValueError):
        return None


def save_config(cfg):
    CONFIG.write_text(json.dumps(cfg, indent=2), encoding="utf-8")
    try:
        os.chmod(CONFIG, 0o600)
    except OSError:
        pass


FALLBACK_APIS = ["https://dmvrise-api.odm3productions.workers.dev", "https://dmvrise-results.pages.dev/api"]
_PREFERRED = {"i": 0}


def call(api, method, path, token, body=None, timeout=20, headers=None):
    """Like _call, but when the main address can't be reached (a venue's web filter blocking
    blackmathnerd.app, say), tries the same API's other addresses and sticks with the one that works."""
    bases = [api] + (FALLBACK_APIS if api.rstrip("/") == DEFAULT_API else [])
    start, err = _PREFERRED["i"] % len(bases), None
    for i in range(len(bases)):
        k = (start + i) % len(bases)
        try:
            res = _call(bases[k], method, path, token, body, timeout, headers)
        except (urllib.error.URLError, OSError, ValueError) as e:
            if isinstance(e, urllib.error.HTTPError):
                raise
            err = e
            continue
        _PREFERRED["i"] = k
        return res
    raise err


def _call(api, method, path, token, body=None, timeout=20, headers=None):
    data = json.dumps(body, separators=(",", ":")).encode() if body is not None else None
    r = urllib.request.Request(api.rstrip("/") + path, data=data, method=method)
    r.add_header("User-Agent", UA)
    r.add_header("Accept", "application/json")
    if data is not None:
        r.add_header("Content-Type", "application/json")
    if token:
        r.add_header("Authorization", f"Bearer {token}")
    for k, v in (headers or {}).items():
        if v:
            r.add_header(k, v)
    try:
        with urllib.request.urlopen(r, timeout=timeout) as resp:
            raw = resp.read()
            return json.loads(raw) if raw else {}
    except urllib.error.HTTPError as e:
        try:
            msg = json.loads(e.read() or b"{}").get("error") or e.reason
        except ValueError:
            msg = e.reason
        raise CloudError(e.code, f"{e.code} {str(msg).rstrip('.')}") from None


class Cloud:
    """One event's uploads. Raises CloudError for answers from the API, URLError/OSError when offline."""

    def __init__(self, cfg):
        self.api = cfg.get("api") or DEFAULT_API
        self.kind = "device" if cfg.get("device") else "event"
        self.key = cfg.get("device") or cfg["key"]
        self.fixed = cfg.get("code") or ""  # event-key mode: the only event this computer may publish
        self.code = ""
        self.dir = CACHE_ROOT / "unknown"
        self.claim = ""  # proof of C2 access: sha256 of the event code + C2's event GUID (never the GUID)

    def set_event(self, code):
        self.code = code
        self.dir = CACHE_ROOT / code

    def set_claim(self, code, c2_event_id):
        import hashlib
        self.claim = hashlib.sha256(f"c2claim:v1:{code.lower()}:{str(c2_event_id or '').lower()}".encode()).hexdigest()

    def _headers(self):
        try:
            rel = (self.dir / "release.txt").read_text(encoding="utf-8").strip()
        except OSError:
            rel = ""
        return {"X-C2-Claim": self.claim, "X-C2-Release": rel}

    def _take_release(self, res):
        rc = (res or {}).get("releaseCode") if isinstance(res, dict) else None
        if rc:
            self.dir.mkdir(parents=True, exist_ok=True)
            (self.dir / "release.txt").write_text(rc, encoding="utf-8")
            print(f"[results site] This C2 claimed {self.code}. Release code: {rc} "
                  f"(saved in {self.dir / 'release.txt'}; needed only if C2 is rebuilt)", flush=True)
        return res

    def whoami(self):
        return call(self.api, "GET", "/v1/whoami", self.key)

    def status(self):
        return self._take_release(call(self.api, "GET", f"/v1/events/{self.code}/status", self.key, headers=self._headers()))

    def put(self, kind, obj, query=""):
        return self._take_release(call(self.api, "PUT", f"/v1/events/{self.code}/{kind}{query}", self.key, obj,
                                       headers=self._headers()))

    def save_local(self, name, obj):
        self.dir.mkdir(parents=True, exist_ok=True)
        tmp = self.dir / f".{name}.tmp"
        tmp.write_text(json.dumps(obj, separators=(",", ":")), encoding="utf-8")
        os.replace(tmp, self.dir / name)


def register(api, name):
    """Ask to register this computer; prints a code to approve on the admin page and waits for it."""
    import time
    old = load_config()
    if old and old.get("device"):
        try:
            me = call(old.get("api") or api, "GET", "/v1/whoami", old["device"])
            if not me.get("pending"):
                print(f"This computer is already registered as '{me.get('name')}'.")
                return True
        except CloudError:
            pass
    res = call(api, "POST", "/v1/devices/start", None, {"name": name})
    save_config({"api": api, "device": res["token"], "name": name})
    print("\n" + "=" * 56)
    print(f"  Approve this computer on the admin page:   {res['code']}")
    print(f"  {api.rstrip('/')}/admin")
    print("=" * 56 + "\n", flush=True)
    deadline = time.time() + res.get("expiresInSeconds", 3600)
    while time.time() < deadline:
        time.sleep(5)
        try:
            me = call(api, "GET", "/v1/whoami", res["token"])
        except (urllib.error.URLError, OSError):
            continue
        if not me.get("pending"):
            print(f"Approved as '{me.get('name')}'. This computer now publishes whatever event C2 has loaded.")
            return True
    print("The code expired before it was approved. Run it again.")
    return False


def admin_token():
    t = os.environ.get("C2_ADMIN_TOKEN") or getpass.getpass("Admin token (input hidden): ")
    if not t.strip():
        raise SystemExit("No admin token.")
    return t.strip()


def main():
    ap = argparse.ArgumentParser(description="Event admin for the results cloud")
    ap.add_argument("--api", default=os.environ.get("C2_API", DEFAULT_API))
    sub = ap.add_subparsers(dest="cmd", required=True)
    c = sub.add_parser("create", help="register an event and issue its publisher key")
    c.add_argument("code", help="RECF event code (SKU), e.g. ACH20269967")
    c.add_argument("--title")
    c.add_argument("--sub")
    c.add_argument("--date", help="first day, YYYY-MM-DD")
    c.add_argument("--label", help="who the key is for, e.g. 'Doswell laptop'")
    r = sub.add_parser("revoke", help="stop a publisher key from working")
    r.add_argument("code")
    r.add_argument("key")
    s = sub.add_parser("status", help="show, hide or finalize an event in the lists")
    s.add_argument("code")
    s.add_argument("status", choices=["live", "final", "hidden"])
    sub.add_parser("health", help="check the API is up")
    a = ap.parse_args()
    try:
        if a.cmd == "health":
            print(call(a.api, "GET", "/v1/health", None))
            return
        tok = admin_token()
        if a.cmd == "create":
            body = {k: v for k, v in {"code": a.code, "title": a.title, "sub": a.sub, "date": a.date,
                                      "label": a.label}.items() if v}
            res = call(a.api, "POST", "/v1/admin/events", tok, body)
            print(f"Event {res['code']} registered.\n")
            print("Publisher key (shown once; send it to whoever runs the publisher at the venue):\n")
            print("    " + res["key"] + "\n")
            print("At the venue:  c2-results setup   (paste the key when asked)")
        elif a.cmd == "revoke":
            call(a.api, "POST", f"/v1/admin/events/{a.code}/revoke", tok, {"key": a.key})
            print("Key revoked. The event's published results stay up.")
        elif a.cmd == "status":
            res = call(a.api, "POST", f"/v1/admin/events/{a.code}/status", tok, {"status": a.status})
            print(f"{a.code} is now {res.get('status')}.")
    except CloudError as e:
        raise SystemExit(f"API refused: {e}")
    except (urllib.error.URLError, OSError) as e:
        raise SystemExit(f"Can't reach {a.api}: {e}")


if __name__ == "__main__":
    sys.exit(main())
