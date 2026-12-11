#!/usr/bin/env python3
"""Build the stand-alone announcer site (announcer.blackmathnerd.app) from the event announcer page.

    python3 _tools/build_announce.py            # after changing announcer.html or events.json

Writes (all committed; no build step on the hosts):
  announce/index.html   the announcer. "/" lists events; "/<event code | C2 event id | folder>" opens one.
                        Cloudflare Pages serves index.html for any unknown path (no 404.html = SPA mode),
                        so no _redirects rules are needed (a rewrite to app.html loops on Pages' pretty URLs).
  _redirects            results site: /<event code> and /<C2 event id> redirect to the event folder
  _headers              results site: lets the announcer site read events.json and data.json (CORS)

The announcer source of truth stays <site>/announcer.html (default route1rumble), which the publisher
also serves on the venue network with live field status and match control.
"""
import argparse
import json
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
RESULTS = "https://results.blackmathnerd.app/"

BOOT = r"""<script>
window.RESULTS_ORIGIN = "__RESULTS__";
function showList() {
  var st = document.createElement("style");
  st.textContent = ".evl{max-width:760px;margin:0 auto;padding:40px max(16px,4vw)}.evl h1{font-size:clamp(32px,5vw,44px);line-height:1.05;margin:0 0 6px;letter-spacing:-.02em}.evl p{color:var(--mute);margin:0 0 24px}.evl a.ev{display:grid;grid-template-columns:minmax(0,1fr) auto;gap:4px 16px;padding:14px 16px;border:2px solid var(--ink);border-radius:12px;margin-bottom:12px;color:var(--ink);text-decoration:none}.evl a.ev:hover,.evl a.ev:focus-visible{background:color-mix(in srgb,var(--sign) 30%,var(--bg));outline:none}.evl a.ev b{font-size:20px;font-weight:800}.evl a.ev span{color:var(--mute);font-size:15px;grid-column:1/-1}.evl a.ev code{font:800 15px Overpass,sans-serif;align-self:center;white-space:nowrap}";
  document.head.appendChild(st);
  document.title = "Event Announcer";
  var m = document.createElement("main"); m.className = "evl";
  m.innerHTML = "<h1>Event announcer</h1><p>Pick an event, or go straight to /&lt;event code&gt;.</p><div id=\"evlist\">Loading events\u2026</div>";
  document.body.replaceChildren(m);
  var esc = function (s) { return String(s == null ? "" : s).replace(/[&<>"']/g, function (c) { return {"&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;"}[c]; }); };
  fetch(RESULTS_ORIGIN + "events.json", {cache: "no-store"}).then(function (r) { return r.json(); }).then(function (list) {
    list = (list || []).slice().sort(function (a, b) { return String(b.date).localeCompare(String(a.date)); });
    document.getElementById("evlist").innerHTML = list.length ? list.map(function (e) {
      var k = e.code || e.slug;
      return '<a class="ev" href="/' + encodeURIComponent(k) + '"><b>' + esc(e.title) + '</b><code>' + esc(k) + '</code><span>' +
        esc([e.sub, e.date, e.status == "final" ? "Final results" : "Live"].filter(Boolean).join(" \u00b7 ")) + '</span></a>';
    }).join("") : "No events yet.";
  }).catch(function () { document.getElementById("evlist").textContent = "Couldn't load the event list."; });
}
(function () {
  var raw = location.pathname.replace(/^\/+|\/+$/g, "").split("/")[0];
  var key = decodeURIComponent(raw || "").toLowerCase();
  function fail(msg) {
    var d = document.createElement("div");
    d.style.cssText = "font:18px/1.5 system-ui,sans-serif;padding:40px 20px;max-width:640px;margin:auto";
    d.textContent = msg + " ";
    var a = document.createElement("a"); a.href = "/"; a.textContent = "All events"; d.appendChild(a);
    document.body.replaceChildren(d);
  }
  if (!key) { showList(); return; }
  fetch(RESULTS_ORIGIN + "events.json", {cache: "no-store"}).then(function (r) { return r.json(); }).then(function (list) {
    var e = (list || []).find(function (x) {
      return [x.code, x.id, x.slug].some(function (v) { return v && String(v).toLowerCase() === key; });
    });
    if (!e) { fail("No event found for “" + decodeURIComponent(raw) + "”."); return; }
    var base = RESULTS_ORIGIN + e.slug + "/";
    var s = document.createElement("script");
    s.src = base + "schedule.js";
    s.onload = function () {
      window.R1R.load = function (cb) {
        fetch(base + "data.json?t=" + Date.now(), {cache: "no-store"})
          .then(function (r) { return r.ok ? r.json() : null; })
          .then(function (d) { cb(d || {}); }).catch(function () { cb({}); });
      };
      var a = document.getElementById("mlink"); if (a) a.href = base;
      if (e.code && raw !== e.code) history.replaceState(null, "", "/" + e.code + location.hash);
      window.__boot();
    };
    s.onerror = function () { fail("Couldn't load this event's schedule."); };
    document.head.appendChild(s);
  }).catch(function () { fail("Couldn't load the event list. Check the connection and reload."); });
})();
</script>
"""

INDEX = """<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Event Announcer</title>
<link href="https://fonts.googleapis.com/css2?family=Overpass:wght@400;600;800&display=swap" rel="stylesheet">
<style>
:root{color-scheme:light dark;--bg:light-dark(#fff,#0f1012);--ink:light-dark(#111214,#f3f3f1);--mute:light-dark(#5d6168,#a4a8ae);--rule:light-dark(#e3e4e6,#2a2c30);--sign:#ffcc00}
:root[data-theme=light]{color-scheme:light}:root[data-theme=dark]{color-scheme:dark}
*{box-sizing:border-box;min-width:0}
body{margin:0;background:var(--bg);color:var(--ink);font:17px/1.5 Overpass,system-ui,sans-serif}
main{max-width:760px;margin:0 auto;padding:40px max(16px,4vw)}
h1{font-size:clamp(32px,5vw,44px);line-height:1.05;margin:0 0 6px;letter-spacing:-.02em}
p{color:var(--mute);margin:0 0 24px}
a.ev{display:grid;grid-template-columns:minmax(0,1fr) auto;gap:4px 16px;padding:14px 16px;border:2px solid var(--ink);border-radius:12px;margin-bottom:12px;color:var(--ink);text-decoration:none}
a.ev:hover,a.ev:focus-visible{background:color-mix(in srgb,var(--sign) 30%,var(--bg));outline:none}
a.ev b{font-size:20px;font-weight:800}
a.ev span{color:var(--mute);font-size:15px}
a.ev code{font:600 15px Overpass,monospace;align-self:center;white-space:nowrap}
.st{grid-column:1/-1}
</style>
</head>
<body>
<main>
<h1>Event announcer</h1>
<p>Pick an event, or go straight to <code>/&lt;event code&gt;</code>.</p>
<div id="list">Loading events…</div>
</main>
<script>
{
const RES="__RESULTS__";
const esc=s=>String(s==null?"":s).replace(/[&<>"']/g,c=>({"&":"&amp;","<":"&lt;",">":"&gt;",'"':"&quot;","'":"&#39;"}[c]));
fetch(RES+"events.json",{cache:"no-store"}).then(r=>r.json()).then(list=>{
  list=(list||[]).slice().sort((a,b)=>String(b.date).localeCompare(String(a.date)));
  document.getElementById("list").innerHTML=list.length?list.map(e=>`<a class="ev" href="/${encodeURIComponent(e.code||e.slug)}"><b>${esc(e.title)}</b><code>${esc(e.code||e.slug)}</code><span class="st">${esc([e.sub,e.date,e.status=="final"?"Final results":"Live"].filter(Boolean).join(" · "))}</span></a>`).join(""):"No events yet.";
}).catch(()=>{document.getElementById("list").textContent="Couldn't load the event list."});
}
</script>
</body>
</html>
"""


def build(source_site, results):
    src = (REPO / source_site / "announcer.html").read_text(encoding="utf-8")
    a = '<script src="schedule.js"></script>\n<script>\n{\n'
    if a not in src:
        raise SystemExit("announcer.html layout changed: can't find the schedule.js + main script block.")
    src = src.replace(a, BOOT.replace("__RESULTS__", results) + "<script>\nwindow.__boot=function(){\n", 1)
    tail = "}\n</script>\n</body>"
    i = src.rfind(tail)
    if i < 0:
        raise SystemExit("announcer.html layout changed: can't find the end of the main script block.")
    src = src[:i] + "};\n</script>\n</body>" + src[i + len(tail):]
    src = src.replace('<a href="./">Match list</a>', '<a id="mlink" href="' + results + '">Match list</a>', 1)
    out = REPO / "announce"
    out.mkdir(exist_ok=True)
    (out / "index.html").write_text(src, encoding="utf-8")
    for old in ("app.html", "_redirects"):
        if (out / old).exists():
            (out / old).unlink()

    events = json.loads((REPO / "events.json").read_text(encoding="utf-8"))
    lines = ["/_tools/* / 302", "/_tools / 302", "/announce/* / 302"]
    for e in events:
        for key in (e.get("code"), e.get("id")):
            if key and key != e["slug"]:
                lines.append(f"/{key} /{e['slug']}/ 302")
    (REPO / "_redirects").write_text("\n".join(lines) + "\n", encoding="utf-8")
    (REPO / "_headers").write_text("/*\n  Access-Control-Allow-Origin: *\n", encoding="utf-8")
    print(f"announce/ built from {source_site}/announcer.html for {len(events)} event(s); results origin {results}")


if __name__ == "__main__":
    ap = argparse.ArgumentParser()
    ap.add_argument("--source", default="route1rumble", help="event folder whose announcer.html is the source")
    ap.add_argument("--results", default=RESULTS, help="results site origin, ending with /")
    a = ap.parse_args()
    build(a.source, a.results if a.results.endswith("/") else a.results + "/")
