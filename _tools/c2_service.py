#!/usr/bin/env python3
"""Run the C2 score publisher in the background on macOS, Windows or Linux.

    c2-results register [name]       one time per C2 computer: approve it on the admin page, then it runs for good,
                                     publishing whatever event C2 has loaded (starts at login, restarts itself)
    c2-results setup                 alternative for someone else's computer: one event only, with an event key
    c2-results schedule              publish the schedule from C2 right now (normally automatic, once)
    c2-results start [port]          start publishing (LAN port 8080 by default)
    c2-results start <site> [port]   legacy git mode for an event folder in this repo
    c2-results stop                  stop it (and don't start again at login)
    c2-results status                running? which event? LAN addresses, last log lines
    c2-results logs                  follow the log (Ctrl-C stops watching, not the publisher)
    c2-results pair                  re-pair with C2 now (forget the saved device token)
    c2-results final [site]          after awards: stop the service, publish award winners, mark results final
    c2-results pair-control          pair the announcer match-control device (approve it as Head Referee)
    c2-results set-pin               set the PIN the announcer types to start/stop matches

  c2-results admin create <code> --title "..." --date YYYY-MM-DD    (site admin) register an event, get its key
  c2-results admin revoke <code> <key> | admin status <code> live|final|hidden

  macOS/Linux: _tools/c2-results ...     Windows: _tools\\c2-results ...
  C2 on another port: set C2_URL, e.g. C2_URL=http://localhost:53300
  Match control off for this run: C2_CONTROL=off c2-results start
  Publish a test event that isn't linked to RECF: C2_EVENT_CODE=TEST-1 c2-results start

While started it restarts itself if it crashes, keeps running after the terminal closes,
starts again at login, and keeps the computer from idle-sleeping. "stop" undoes all of that.

  macOS   launchd LaunchAgent  ~/Library/LaunchAgents/org.enginotic6.c2-publisher.plist
  Windows Task Scheduler task  "C2 Publisher" (runs at logon, restarts on failure)
  Linux   systemd user unit    ~/.config/systemd/user/c2-publisher.service
"""
import json
import os
import plistlib
import shutil
import socket
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
PUBLISHER = HERE / "c2_publish.py"
sys.path.insert(0, str(HERE))
import c2_cloud  # noqa: E402
TOKEN = Path.home() / ".c2_publish_token"
LABEL = "org.enginotic6.c2-publisher"
TASK = "C2 Publisher"
UNIT = "c2-publisher.service"
STATE_NAME = "service.json"
DRY = os.environ.get("C2_SERVICE_DRY_RUN") == "1"  # print what would happen; used for testing

if sys.platform == "darwin":
    OS = "mac"
    STATE_DIR = Path.home() / "Library" / "Logs"
    PLIST = Path.home() / "Library" / "LaunchAgents" / f"{LABEL}.plist"
elif os.name == "nt":
    OS = "win"
    STATE_DIR = Path(os.environ.get("LOCALAPPDATA", Path.home() / "AppData" / "Local")) / "c2-publisher"
else:
    OS = "linux"
    STATE_DIR = Path(os.environ.get("XDG_STATE_HOME", Path.home() / ".local" / "state")) / "c2-publisher"
    UNIT_FILE = Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config")) / "systemd" / "user" / UNIT
LOG = STATE_DIR / "c2-publisher.log"
STATE = STATE_DIR / ("c2-publisher-" + STATE_NAME if OS == "mac" else STATE_NAME)


def die(msg):
    print(f"c2-results: {msg}", file=sys.stderr)
    sys.exit(1)


def run(cmd, check=False, **kw):
    if DRY:
        print("DRY RUN:", cmd if isinstance(cmd, str) else " ".join(str(c) for c in cmd))
        return subprocess.CompletedProcess(cmd, 0, "", "")
    return subprocess.run(cmd, capture_output=True, text=True, check=check, **kw)


def background_python():
    """The interpreter the service should use: pythonw on Windows so no console window appears."""
    exe = Path(sys.executable)
    if OS == "win":
        w = exe.with_name("pythonw.exe")
        if w.exists():
            return str(w)
    return str(exe)


def lan_urls(port):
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
    ips = sorted(i for i in ips if not i.startswith("127."))
    cfg = c2_cloud.load_config()
    if cfg:
        code = cfg.get("code", "") if cfg.get("key") else "<code>"
        return [f"http://{ip}:{port}/announcer/{code}    http://{ip}:{port}/{code}" for ip in ips] \
            or [f"http://<this computer's IP>:{port}/{code}"]
    return [f"http://{ip}:{port}/announcer.html    http://{ip}:{port}/" for ip in ips] or [f"http://<this computer's IP>:{port}/"]


def publisher_args(site, port, c2):
    args = [str(PUBLISHER), *(["--site", site] if site else []), "--serve", str(port), "--c2", c2, "--log", str(LOG)]
    if os.environ.get("C2_EVENT_CODE"):
        args += ["--event-code", os.environ["C2_EVENT_CODE"]]
    if os.environ.get("C2_CONTROL", "").lower() in ("off", "0", "no"):
        args.append("--no-control")
    return args


def ps(script):
    """Run a PowerShell script (Windows)."""
    return run(["powershell", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])


def q(s):  # PowerShell single-quoted literal
    return "'" + str(s).replace("'", "''") + "'"


def win_cmdline(args):
    return subprocess.list2cmdline([str(a) for a in args])


# ---------- per-OS install / remove / query ----------

def install(site, port, c2):
    py = background_python()
    args = publisher_args(site, port, c2)
    if OS == "mac":
        plist = {
            "Label": LABEL,
            "ProgramArguments": [py, "-u", *args],
            "WorkingDirectory": str(REPO),
            "EnvironmentVariables": {"PATH": "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"},
            "RunAtLoad": True,
            "KeepAlive": {"SuccessfulExit": False},  # restart on crash, not after a clean exit
            "ThrottleInterval": 15,
            "ProcessType": "Interactive",
            "StandardOutPath": str(LOG),
            "StandardErrorPath": str(LOG),
        }
        data = plistlib.dumps(plist)
        if DRY:
            print(data.decode())
        else:
            PLIST.parent.mkdir(parents=True, exist_ok=True)
            PLIST.write_bytes(data)
        r = run(["launchctl", "bootstrap", f"gui/{os.getuid()}", str(PLIST)])
        if r.returncode != 0:
            die("launchctl bootstrap failed: " + (r.stderr or r.stdout).strip())
    elif OS == "win":
        script = (
            f"$a=New-ScheduledTaskAction -Execute {q(py)} -Argument {q(win_cmdline(args))} -WorkingDirectory {q(REPO)};"
            "$u=\"$env:USERDOMAIN\\$env:USERNAME\";$t=New-ScheduledTaskTrigger -AtLogOn -User $u;"
            "$s=New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries "
            "-StartWhenAvailable -RestartCount 999 -RestartInterval (New-TimeSpan -Minutes 1) "
            "-ExecutionTimeLimit (New-TimeSpan -Seconds 0) -MultipleInstances IgnoreNew;"
            "$p=New-ScheduledTaskPrincipal -UserId $u -LogonType Interactive -RunLevel Limited;"
            f"Register-ScheduledTask -TaskName {q(TASK)} -Action $a -Trigger $t -Settings $s -Principal $p -Force | Out-Null;"
            f"Start-ScheduledTask -TaskName {q(TASK)}"
        )
        r = ps(script)
        if r.returncode != 0:
            die("Task Scheduler refused the task: " + (r.stderr or r.stdout).strip())
    else:
        exe = " ".join(_sh(a) for a in [py, "-u", *args])
        unit = (f"[Unit]\nDescription=C2 score publisher\nAfter=network-online.target\n\n"
                f"[Service]\nWorkingDirectory={REPO}\nExecStart={exe}\nRestart=on-failure\nRestartSec=15\n\n"
                f"[Install]\nWantedBy=default.target\n")
        if DRY:
            print(unit)
        else:
            UNIT_FILE.parent.mkdir(parents=True, exist_ok=True)
            UNIT_FILE.write_text(unit, encoding="utf-8")
        run(["systemctl", "--user", "daemon-reload"])
        r = run(["systemctl", "--user", "enable", "--now", UNIT])
        if r.returncode != 0:
            die("systemctl failed: " + (r.stderr or r.stdout).strip())


def _sh(s):
    s = str(s)
    return s if s and all(c.isalnum() or c in "/._-:=" for c in s) else '"' + s.replace('"', '\\"') + '"'


def remove():
    if OS == "mac":
        run(["launchctl", "bootout", f"gui/{os.getuid()}/{LABEL}"])
        if PLIST.exists() and not DRY:
            PLIST.unlink()
    elif OS == "win":
        ps(f"if (Get-ScheduledTask -TaskName {q(TASK)} -ErrorAction SilentlyContinue) {{"
           f"Stop-ScheduledTask -TaskName {q(TASK)} -ErrorAction SilentlyContinue;"
           f"Unregister-ScheduledTask -TaskName {q(TASK)} -Confirm:$false }}")
    else:
        run(["systemctl", "--user", "disable", "--now", UNIT])
        if UNIT_FILE.exists() and not DRY:
            UNIT_FILE.unlink()
        run(["systemctl", "--user", "daemon-reload"])


def running():
    if DRY:
        return True
    if OS == "mac":
        return run(["launchctl", "print", f"gui/{os.getuid()}/{LABEL}"]).returncode == 0
    if OS == "win":
        r = ps(f"(Get-ScheduledTask -TaskName {q(TASK)} -ErrorAction SilentlyContinue).State")
        return r.stdout.strip() == "Running"
    return run(["systemctl", "--user", "is-active", "--quiet", UNIT]).returncode == 0


# ---------- commands ----------

def tail(n=12):
    if not LOG.exists():
        return []
    with open(LOG, encoding="utf-8", errors="replace") as f:
        return f.readlines()[-n:]


def pair(c2):
    print("Pairing with C2. Approve the code below in C2 > Devices as a Display.")
    r = subprocess.run([sys.executable, str(PUBLISHER), "--c2", c2, "--pair-only"])
    if r.returncode != 0 or not TOKEN.exists():
        die("pairing didn't finish.")


def cmd_start(site=None, port=None):
    c2 = os.environ.get("C2_URL", "http://localhost:53243")
    if site and site.isdigit() and port is None:
        site, port = None, site
    port = port or "8080"
    cfg = None if site else c2_cloud.load_config()
    if not cfg:
        site = site or "route1rumble"
        if not (REPO / site / "schedule.js").exists():
            die(f"no event key set up (run: c2-results setup), and no {site}/schedule.js in {REPO}.")
        if shutil.which("git") is None:
            die("git isn't on PATH. Install Git first, or use cloud publishing (c2-results setup).")
    if not str(port).isdigit():
        die("port must be a number")
    if not (cfg and cfg.get("device")) and (not TOKEN.exists() or not TOKEN.read_text(encoding="utf-8").strip()):
        print("Not paired with C2 yet (one time only).")
        if not DRY:
            pair(c2)
    remove()
    STATE_DIR.mkdir(parents=True, exist_ok=True)
    with open(LOG, "a", encoding="utf-8") as f:
        f.write(f"=== {time.strftime('%Y-%m-%d %H:%M')} start site={site} port={port} c2={c2} os={OS} ===\n")
    STATE.write_text(json.dumps({"site": site, "port": int(port), "c2": c2}), encoding="utf-8")
    install(site, port, c2)
    time.sleep(0 if DRY else 4)
    if not running():
        print("It didn't stay running. Last log lines:", file=sys.stderr)
        sys.stderr.writelines(tail(20))
        sys.exit(1)
    if cfg and cfg.get("device"):
        print("Publisher running in the background. It publishes whatever event C2 has loaded.")
        print("  Public:  https://results.blackmathnerd.app/   (each event at /<event code>)")
        print(f"  Admin:   {cfg.get('api', c2_cloud.DEFAULT_API).rstrip('/')}/admin")
    elif cfg:
        print(f"Publisher running in the background for {cfg.get('code')}.")
        print(f"  Public:  https://results.blackmathnerd.app/{cfg.get('code')}   "
              f"https://announcer.blackmathnerd.app/{cfg.get('code')}")
    else:
        print(f"Publisher running in the background for '{site}' (git mode).")
        print(f"  Public:  https://results.blackmathnerd.app/{site}/   (also https://odm3.github.io/{site}/)")
    print("  Venue network (no internet needed):")
    for u in lan_urls(port):
        print("    " + u)
    print(f"  Log:     {LOG}")
    print("  Leave it running between events; it follows whatever C2 loads." if cfg and cfg.get("device")
          else "  Stop after the event:  c2-results stop")
    if OS == "linux" and not DRY:
        r = run(["loginctl", "show-user", os.environ.get("USER", ""), "--property=Linger"])
        if "Linger=yes" not in (r.stdout or ""):
            print("  Linux: to keep it running after you log out, run once:  loginctl enable-linger $USER")


def cmd_stop():
    remove()
    if STATE.exists() and not DRY:
        STATE.unlink()
    if not DRY:
        STATE_DIR.mkdir(parents=True, exist_ok=True)
        with open(LOG, "a", encoding="utf-8") as f:
            f.write(f"=== {time.strftime('%Y-%m-%d %H:%M')} stop ===\n")
    print("Publisher stopped. It won't start at login.")


def cmd_status():
    st = {}
    if STATE.exists():
        try:
            st = json.loads(STATE.read_text(encoding="utf-8"))
        except ValueError:
            pass
    if running():
        cfg = c2_cloud.load_config() or {}
        what = st.get("site") or cfg.get("code") or ("whatever event C2 has loaded" if cfg.get("device") else "?")
        print(f"Running: publishing '{what}' from {st.get('c2', '?')}. Venue network addresses:")
        for u in lan_urls(st.get("port", 8080)):
            print("    " + u)
    else:
        print("Not running. Start with: c2-results start [port]")
    lines = tail()
    if lines:
        print(f"--- last log lines ({LOG})")
        sys.stdout.writelines(lines)


def cmd_logs():
    STATE_DIR.mkdir(parents=True, exist_ok=True)
    LOG.touch()
    print(f"Following {LOG} (Ctrl-C stops watching, not the publisher)")
    with open(LOG, encoding="utf-8", errors="replace") as f:
        sys.stdout.writelines(f.readlines()[-30:])
        try:
            while True:
                line = f.readline()
                if line:
                    sys.stdout.write(line)
                    sys.stdout.flush()
                else:
                    time.sleep(1)
        except KeyboardInterrupt:
            print()


def cmd_final(site=None):
    c2 = os.environ.get("C2_URL", "http://localhost:53243")
    if running():
        remove()
        print("Stopped the background publisher.")
    cfg = None if site else c2_cloud.load_config()
    site = None if cfg else (site or "route1rumble")
    r = subprocess.run([sys.executable, str(PUBLISHER), *(["--site", site] if site else []), "--c2", c2, "--final"])
    if r.returncode == 0:
        print(f"Final results with awards published for {cfg['code'] if cfg else site}.")
    sys.exit(r.returncode)


def cmd_setup(*rest):
    """Save this event's key, pair with C2, and check the key's event is the one C2 has loaded."""
    import getpass
    import urllib.error
    api = os.environ.get("C2_API", c2_cloud.DEFAULT_API)
    old = c2_cloud.load_config()
    if old:
        print(f"This computer is set up for {old.get('code')}. Entering a new key replaces it.")
    key = getpass.getpass("Event key from the site admin (starts evk_, input hidden): ").strip()
    if not key.startswith("evk_"):
        die("that doesn't look like an event key (they start with evk_).")
    try:
        me = c2_cloud.call(api, "GET", "/v1/whoami", key)
    except c2_cloud.CloudError as e:
        die(f"the results API refused that key ({e}). Check you copied all of it.")
    except (urllib.error.URLError, OSError) as e:
        die(f"can't reach {api} ({getattr(e, 'reason', e)}). Setup needs the internet once.")
    if running():
        remove()
        print("Stopped the publisher that was running for the previous event.")
    c2_cloud.save_config({"api": api, "key": key, "code": me["code"]})
    print(f"Key OK: {me['code']} {('- ' + me['title']) if me.get('title') else ''}. Saved to {c2_cloud.CONFIG}.")
    c2 = os.environ.get("C2_URL", "http://localhost:53243")
    if not TOKEN.exists() or not TOKEN.read_text(encoding="utf-8").strip():
        print("Now pair with C2 (one time per computer).")
        pair(c2)
    print("\nNext:")
    if not me.get("schedule"):
        print("  c2-results schedule     once the schedule is final in C2")
    print("  c2-results start        on event day (keeps running in the background)")


def cmd_register(*rest):
    """Set and forget: register this computer once; it then publishes every event C2 loads."""
    import urllib.error
    api = os.environ.get("C2_API", c2_cloud.DEFAULT_API)
    name = " ".join(rest).strip() or socket.gethostname().split(".")[0] or "C2 computer"
    try:
        ok = c2_cloud.register(api, name)
    except c2_cloud.CloudError as e:
        die(f"the results site refused: {e}")
    except (urllib.error.URLError, OSError) as e:
        die(f"can't reach {api} ({getattr(e, 'reason', e)}). Registering needs the internet once.")
    if not ok:
        sys.exit(1)
    print("Starting it in the background. When C2 is running it asks to be approved in C2 > Devices "
          "(once per event database), then publishes on its own.")
    cmd_start()


def cmd_schedule():
    c2 = os.environ.get("C2_URL", "http://localhost:53243")
    r = subprocess.run([sys.executable, str(PUBLISHER), "--c2", c2, "--export-schedule"])
    sys.exit(r.returncode)


def cmd_admin(*rest):
    sys.argv = [str(HERE / "c2_cloud.py"), *rest]
    c2_cloud.main()


def cmd_pair_control():
    c2 = os.environ.get("C2_URL", "http://localhost:53243")
    r = subprocess.run([sys.executable, str(PUBLISHER), "--c2", c2, "--pair-control"])
    if r.returncode == 0:
        print("Next: c2-results set-pin (if you haven't), then c2-results start to turn match control on.")
    sys.exit(r.returncode)


def cmd_set_pin():
    r = subprocess.run([sys.executable, str(PUBLISHER), "--set-control-pin"])
    if r.returncode == 0 and running():
        print("Restart the publisher to pick it up: c2-results start")
    sys.exit(r.returncode)


def cmd_pair():
    was = running()
    if was:
        remove()
    if TOKEN.exists():
        TOKEN.unlink()
    pair(os.environ.get("C2_URL", "http://localhost:53243"))
    print("Paired.")
    if was:
        print("The publisher was running; start it again with: c2-results start")


def main():
    args = sys.argv[1:]
    cmds = {"start": cmd_start, "stop": cmd_stop, "status": cmd_status, "logs": cmd_logs, "pair": cmd_pair,
            "final": cmd_final, "pair-control": cmd_pair_control, "set-pin": cmd_set_pin,
            "setup": cmd_setup, "schedule": cmd_schedule, "admin": cmd_admin, "register": cmd_register}
    if not args or args[0] not in cmds:
        print(__doc__.strip())
        sys.exit(1)
    if args[0] == "start":
        cmd_start(*args[1:3])
    elif args[0] == "final":
        cmd_final(*args[1:2])
    elif args[0] in ("admin", "register"):
        cmds[args[0]](*args[1:])
    else:
        cmds[args[0]]()


if __name__ == "__main__":
    main()
