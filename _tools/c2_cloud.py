#!/usr/bin/env python3
"""Cloud sink for the C2 publisher: uploads to the dmvrise-api Worker, which stores in R2.

No git and no repo access needed at the venue: one event key per event, saved by "c2-results setup".

    ~/.c2_publish.json   {"api": "https://api.blackmathnerd.app", "key": "evk_...", "code": "ACH..."}  (chmod 600)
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
        return cfg if cfg.get("key") else None
    except (OSError, ValueError):
        return None


def save_config(cfg):
    CONFIG.write_text(json.dumps(cfg, indent=2), encoding="utf-8")
    try:
        os.chmod(CONFIG, 0o600)
    except OSError:
        pass


def call(api, method, path, token, body=None, timeout=20):
    data = json.dumps(body, separators=(",", ":")).encode() if body is not None else None
    r = urllib.request.Request(api.rstrip("/") + path, data=data, method=method)
    r.add_header("User-Agent", UA)
    r.add_header("Accept", "application/json")
    if data is not None:
        r.add_header("Content-Type", "application/json")
    if token:
        r.add_header("Authorization", f"Bearer {token}")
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
        self.key = cfg["key"]
        self.code = cfg.get("code") or ""
        self.dir = CACHE_ROOT / (self.code or "unknown")

    def whoami(self):
        me = call(self.api, "GET", "/v1/whoami", self.key)
        self.code = me["code"]
        self.dir = CACHE_ROOT / self.code
        return me

    def put(self, kind, obj, query=""):
        return call(self.api, "PUT", f"/v1/events/{self.code}/{kind}{query}", self.key, obj)

    def save_local(self, name, obj):
        self.dir.mkdir(parents=True, exist_ok=True)
        tmp = self.dir / f".{name}.tmp"
        tmp.write_text(json.dumps(obj, separators=(",", ":")), encoding="utf-8")
        os.replace(tmp, self.dir / name)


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
