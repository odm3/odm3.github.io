#!/usr/bin/env python3
"""Build the two event apps from the templates in _tools/app/. Run after changing a template:

    python3 _tools/build_sites.py

Writes (committed; the hosts have no build step):
  index.html            results app  (results.blackmathnerd.app)    "/" lists events, "/<code>" opens one
  announce/index.html   announcer    (announcer.blackmathnerd.app)  same routes
  _redirects, _headers  results host: hide _tools, allow cross-origin reads of the legacy files

Both apps find an event by its code (RECF SKU) or legacy folder name. Never by C2's event GUID: that GUID
is the secret behind the publisher's proof of C2 access, so it is never published. They load it from:
  - the cloud: data.blackmathnerd.app/events/<code>/... (R2, written by the publisher through the API Worker)
  - legacy events committed to this repo (events.json + <folder>/schedule.js, data.json), e.g. route1rumble
  - on the venue network, the publisher's own server (same origin /events/<code>/...), no internet needed:
      http://<publisher-ip>:8080/<code>             results
      http://<publisher-ip>:8080/announcer/<code>   announcer (with match control when it's set up)
Cloudflare Pages serves index.html for any unknown path (there is no 404.html), which is what makes
"/<code>" work without rewrite rules. Don't add a 404.html at the repo root or announce/.
"""
import json
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
APP = Path(__file__).resolve().parent / "app"

ORIGINS = {
    "data": "https://data.blackmathnerd.app/",
    "results": "https://results.blackmathnerd.app/",
    "announcer": "https://announcer.blackmathnerd.app/",
}

# Shared by both apps. Sets window.EV, resolves the event from the URL, loads its schedule into
# window.R1R (the shape the templates were written for), then calls window.__boot() (the template's
# main script). With no event in the URL it shows the event list instead.
BOOT = r"""<script>
(function () {
var C = window.EV_CONFIG || {};
var PUB = /(^|\.)blackmathnerd\.app$|\.pages\.dev$|\.github\.io$/.test(location.hostname);
var APP = "__APP__";
// On the *.pages.dev addresses everything (pages and data) comes from pages.dev, for networks whose
// filters block blackmathnerd.app: data through the sites' own /data/ pass-through.
var DEV = /\.pages\.dev$/.test(location.hostname);
// The announcer is also served by the results site at /announcer/<code> (same app, one deploy).
var ANNPATH = APP == "announcer" && /^\/announcer(\/|$)/.test(location.pathname);
var EV = window.EV = {
  app: APP, ns: "",
  data: C.data || (DEV ? location.origin + "/data/" : PUB ? "__DATA__" : location.origin + "/"),
  legacy: C.legacy != null ? C.legacy : (DEV ? "https://dmvrise-results.pages.dev/" : PUB ? "__RESULTS__" : ""),
  results: C.results || (DEV ? "https://dmvrise-results.pages.dev/" : PUB ? "__RESULTS__" : location.origin + "/"),
  announcer: C.announcer || (!PUB ? location.origin + "/announcer/"
    : APP == "results" || ANNPATH || DEV ? location.origin.replace("dmvrise-announce.", "dmvrise-results.") + "/announcer/"
    : "__ANNOUNCER__"),
  liveUrl: function () { return "live.json"; }
};
EV.base = APP == "announcer" ? EV.announcer : EV.results;
var esc = EV.esc = function (s) { return String(s == null ? "" : s).replace(/[&<>"']/g, function (c) { return {"&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;"}[c]; }); };
var getJSON = function (u) { return fetch(u, {cache: "no-cache"}).then(function (r) { if (!r.ok) throw new Error(r.status); return r.json(); }); };
var keyOf = function (e) { return e.code || e.slug; };

EV.list = function () {
  var cloud = getJSON(EV.data + "events/index.json").then(function (l) { return {ok: true, l: l}; }, function () { return {ok: false, l: []}; });
  var legacy = EV.legacy ? getJSON(EV.legacy + "events.json").then(function (l) { return {ok: true, l: l}; }, function () { return {ok: false, l: []}; }) : Promise.resolve({ok: false, l: []});
  return Promise.all([cloud, legacy]).then(function (r) {
    if (!r[0].ok && !r[1].ok) throw new Error("no registry");
    var seen = {}, out = [];
    (r[0].l || []).forEach(function (e) { e = Object.assign({source: "cloud", slug: e.code}, e); seen[String(e.code).toLowerCase()] = 1; out.push(e); });
    (r[1].l || []).forEach(function (e) { if (!seen[String(e.code || "").toLowerCase()]) out.push(Object.assign({}, e, {source: "legacy"})); });
    return out.filter(function (e) { return e.status != "hidden"; })
      .sort(function (a, b) { return String(b.date || "").localeCompare(String(a.date || "")); });
  });
};

EV.helpers = function (R) {
  R.matches = String(R.raw || "").split("|").filter(Boolean).map(function (s) {
    var a = s.split(","), t = a[1].replace(/[AP]M/, "").split(":").map(Number), pm = /PM$/.test(a[1]);
    return {id: a[0], time: a[1].replace(/(AM|PM)/, " $1"), min: ((t[0] % 12) + (pm ? 12 : 0)) * 60 + t[1], f: +a[2], red: [a[3], a[4]], blue: [a[5], a[6]]};
  });
  R.esc = esc;
  return R;
};

function fail(msg) {
  var d = document.createElement("main");
  d.style.cssText = "font:18px/1.5 Overpass,system-ui,sans-serif;padding:48px 20px;max-width:640px;margin:auto";
  d.textContent = msg + " ";
  var a = document.createElement("a"); a.href = EV.base; a.textContent = "All events"; d.appendChild(a);
  document.body.replaceChildren(d);
}

function open(e) {
  var code = keyOf(e);
  EV.event = e; EV.ns = code + ":";
  var done = function () {
    var raw = location.pathname.split("/").filter(Boolean).pop();
    if (raw !== code) history.replaceState(null, "", new URL(EV.base).pathname + encodeURIComponent(code) + location.hash);
    var a = document.getElementById("annlink"); if (a) a.href = EV.announcer + encodeURIComponent(code);
    var m = document.getElementById("mlink"); if (m) m.href = EV.results + encodeURIComponent(code);
    window.__boot();
  };
  if (e.source == "cloud") {
    var base = EV.data + "events/" + encodeURIComponent(code) + "/";
    getJSON(base + "schedule.json").then(function (s) {
      window.R1R = EV.helpers(s);
      window.R1R.load = function (cb) { getJSON(base + "live/data.json").then(function (d) { cb(d || {}); }, function () { cb({}); }); };
      EV.liveUrl = function () { return base + "live/fields.json"; };
      done();
    }, function () { fail("“" + (e.title || code) + "” is registered, but its schedule hasn't been published yet. Check back closer to the event."); });
  } else {
    var lb = EV.legacy + e.slug + "/";
    var s = document.createElement("script");
    s.src = lb + "schedule.js";
    s.onload = function () {
      window.R1R.load = function (cb) {
        fetch(lb + "data.json?t=" + Date.now(), {cache: "no-store"}).then(function (r) { return r.ok ? r.json() : null; })
          .then(function (d) { cb(d || {}); }, function () { cb({}); });
      };
      EV.liveUrl = function () { return lb + "live.json?t=" + Date.now(); };
      done();
    };
    s.onerror = function () { fail("Couldn't load this event's schedule."); };
    document.head.appendChild(s);
  }
}

function showList() {
  var st = document.createElement("style");
  st.textContent = __LISTCSS__;
  document.head.appendChild(st);
  var ann = APP == "announcer";
  document.title = ann ? "Event Announcer" : "Event Results";
  var m = document.createElement("div"); m.className = "evl";
  m.innerHTML = '<header class="evl-w"><h1>' + (ann ? "Event announcer" : "Event results") + '</h1><p class="evl-sub">' +
    (ann ? "Pick an event to call matches from, or go straight to <b>/&lt;event code&gt;</b>."
         : "Match schedules, live scores, rankings and awards for RECF events. Pick your event, or go straight to <b>/&lt;event code&gt;</b>.") +
    '</p><input id="evl-q" type="search" placeholder="Search events or codes" aria-label="Search events" autocomplete="off"></header>' +
    '<section class="evl-live" id="evl-live" hidden><div class="evl-w"><h2><span class="evl-dot"></span>Happening now</h2><div id="evl-livel"></div></div></section>' +
    '<section class="evl-sec" id="evl-up" hidden><div class="evl-w"><h2>Coming up</h2><div id="evl-upl"></div></div></section>' +
    '<section class="evl-sec"><div class="evl-w"><h2 id="evl-pasth">Past events</h2><div id="evl-pastl"><p class="evl-empty">Loading events…</p></div></div></section>' +
    '<footer class="evl-w">Results come from each event\'s Competition Control system and are published by the event partner.</footer>';
  document.body.replaceChildren(m);
  var $ = function (id) { return document.getElementById(id); };
  var fmt = function (d) { var p = String(d || "").split("-").map(Number); return p.length < 3 ? (d || "") : new Date(p[0], p[1] - 1, p[2]).toLocaleDateString([], {weekday: "short", month: "short", day: "numeric", year: "numeric"}); };
  var day = function (e) { var p = String(e.date || "").split("-").map(Number); return p.length == 3 ? new Date(p[0], p[1] - 1, p[2]).getTime() : NaN; };
  var E = [];
  function row(e) {
    var k = encodeURIComponent(keyOf(e)), r = EV.results + k, a = EV.announcer + k, fin = e.status == "final";
    var links = ann ? '<a href="' + a + '">Announce</a><a href="' + r + '">Match list</a>'
      : '<a href="' + r + '">Matches and scores</a><a href="' + r + '#rankings">Rankings</a>' + (fin ? '<a href="' + r + '#awards">Awards</a>' : "") + '<a href="' + a + '">Announcer view</a>';
    return '<div class="evl-ev"><a class="evl-name" href="' + (ann ? a : r) + '">' + esc(e.title || keyOf(e)) + '</a>' +
      (e.code ? '<span class="evl-code">' + esc(e.code) + "</span>" : "<span></span>") +
      '<span class="evl-meta">' + esc([e.sub, fmt(e.date), fin ? "Final results" : ""].filter(Boolean).join(" · ")) + "</span>" +
      '<span class="evl-links">' + links + "</span></div>";
  }
  function paint() {
    var q = $("evl-q").value.trim().toLowerCase();
    var f = E.filter(function (e) { return !q || [e.title, e.sub, e.code, e.slug].some(function (v) { return v && String(v).toLowerCase().indexOf(q) >= 0; }); });
    var t = new Date(), today = new Date(t.getFullYear(), t.getMonth(), t.getDate()).getTime();
    var live = f.filter(function (e) { return e.status != "final" && day(e) <= today && day(e) >= today - 86400000; });
    var up = f.filter(function (e) { return e.status != "final" && day(e) > today; }).reverse();
    var past = f.filter(function (e) { return live.indexOf(e) < 0 && up.indexOf(e) < 0; });
    $("evl-live").hidden = !live.length; $("evl-livel").innerHTML = live.map(row).join("");
    $("evl-up").hidden = !up.length; $("evl-upl").innerHTML = up.map(row).join("");
    $("evl-pasth").textContent = live.length || up.length ? "Past events" : "Events";
    $("evl-pastl").innerHTML = past.length ? past.map(row).join("") : '<p class="evl-empty">' + (q ? "No events match that search." : "No past events yet.") + "</p>";
  }
  $("evl-q").addEventListener("input", paint);
  EV.list().then(function (l) { E = l; paint(); }, function () { $("evl-pastl").innerHTML = '<p class="evl-empty">Couldn\'t load the event list. Reload to try again.</p>'; });
}

var segs = location.pathname.split("/").filter(Boolean).map(decodeURIComponent);
if (segs[0] == "announcer") segs.shift();
var key = (segs[0] || "").toLowerCase();
function start() {
  if (!key || key == "index.html") { showList(); return; }
  EV.list().then(function (l) {
    var e = l.find(function (x) { return [x.code, x.slug].some(function (v) { return v && String(v).toLowerCase() === key; }); });
    if (e) return open(e);
    // The list is cached for up to a minute, so an event published moments ago may not be in it yet:
    // look for the event itself before giving up.
    getJSON(EV.data + "events/" + encodeURIComponent(segs[0]) + "/meta.json").then(function (m) {
      if (m && m.code && m.status != "hidden") open(Object.assign({source: "cloud", slug: m.code}, m));
      else fail("No event found for “" + segs[0] + "”.");
    }, function () { fail("No event found for “" + segs[0] + "”. If it was just published, reload in a minute."); });
  }, function () { fail("Couldn't load the event list. Check the connection and reload."); });
}
if (document.readyState == "loading") document.addEventListener("DOMContentLoaded", start); else start();
})();
</script>
"""

LIST_CSS = """
.evl{font:17px/1.5 Overpass,system-ui,sans-serif;color:var(--ink);background:var(--bg);min-height:100vh}
.evl-w{max-width:960px;margin:0 auto;padding-left:max(16px,4vw);padding-right:max(16px,4vw)}
.evl header{padding-top:clamp(28px,5vw,56px);padding-bottom:18px;position:static;border:0;background:none}
.evl h1{font-weight:800;font-size:clamp(34px,6vw,52px);line-height:1.05;letter-spacing:-.02em;margin:0}
.evl .evl-sub{color:var(--mute);margin:6px 0 0;font-size:17px}
.evl #evl-q{margin-top:18px;width:100%;max-width:420px;height:48px;font:600 17px Overpass,sans-serif;padding:0 14px;border:2px solid var(--ink);border-radius:8px;background:var(--bg);color:var(--ink)}
.evl #evl-q:focus{outline:3px solid #ffcc00;outline-offset:1px}
.evl-live{background:#ffcc00;color:#111214;padding-block:clamp(18px,3vw,28px)}
.evl h2{font-size:20px;font-weight:800;margin:0 0 10px;border:0;padding:0}
.evl-ev{display:grid;grid-template-columns:minmax(0,1fr) auto;gap:2px 16px;align-items:baseline;padding:14px 0;border-top:1px solid var(--rule)}
.evl-live .evl-ev{border-top-color:rgba(17,18,20,.25)}
.evl-ev:first-of-type{border-top:0}
.evl a.evl-name{font-weight:800;font-size:clamp(20px,2.6vw,26px);line-height:1.15;color:inherit;text-decoration:none}
.evl a.evl-name:hover,.evl a.evl-name:focus-visible{text-decoration:underline;outline:none}
.evl-code{font-weight:800;font-size:15px;white-space:nowrap;border:2px solid currentColor;border-radius:6px;padding:0 8px}
.evl-meta{font-size:15px;color:var(--mute)}
.evl-live .evl-meta{color:rgba(17,18,20,.75)}
.evl-links{grid-column:1/-1;display:flex;flex-wrap:wrap;gap:6px 18px;font-size:15px;font-weight:600}
.evl-links a{color:inherit}
.evl-dot{display:inline-block;width:9px;height:9px;border-radius:50%;background:#c81e2a;margin-right:8px;vertical-align:1px}
.evl-sec{padding-block:clamp(22px,4vw,40px)}
#evl-up{padding-bottom:0}
.evl-empty{color:var(--mute)}
.evl footer{border-top:1px solid var(--rule);padding-block:20px;color:var(--mute);font-size:14px}
@media(max-width:600px){.evl-ev{grid-template-columns:minmax(0,1fr)}.evl-code{justify-self:start}}
"""


def sub(src, old, new, what, count=1):
    if old not in src:
        raise SystemExit(f"Template changed: can't find {what}. Update _tools/build_sites.py.")
    return src.replace(old, new, count)


def build_app(name, app, origins):
    src = (APP / name).read_text(encoding="utf-8")
    boot = (BOOT.replace("__APP__", app).replace("__DATA__", origins["data"])
            .replace("__RESULTS__", origins["results"]).replace("__ANNOUNCER__", origins["announcer"])
            .replace("__LISTCSS__", json.dumps(LIST_CSS.strip())))
    src = sub(src, '<script src="schedule.js"></script>\n<script>\n{\n',
              boot + "<script>\nwindow.__boot=function(){\n", "the schedule.js + main script block")
    tail = "}\n</script>\n</body>"
    i = src.rfind(tail)
    if i < 0:
        raise SystemExit(f"{name}: can't find the end of the main script block.")
    src = src[:i] + "};\n</script>\n</body>" + src[i + len(tail):]
    # per-event saved settings (field filter, follow, current match)
    src = src.replace('localStorage.getItem("r1r-', 'localStorage.getItem(EV.ns+"r1r-')
    src = src.replace('localStorage.setItem("r1r-', 'localStorage.setItem(EV.ns+"r1r-')
    if app == "results":
        src = sub(src, '<a href="announcer.html">Announcer view</a>', '<a id="annlink" href="#">Announcer view</a>', "the announcer link")
        s0 = src.find('<svg viewBox="0 0 64 68"')
        if s0 >= 0:  # the Route 1 shield belongs to that one event
            src = src[:s0] + src[src.index("</svg>", s0) + 6:]
    else:
        src = sub(src, '<a href="./">Match list</a>', '<a id="mlink" href="/">Match list</a>', "the match list link")
        src = sub(src, 'fetch("live.json?t="+Date.now(),{cache:"no-store"})', 'fetch(EV.liveUrl(),{cache:"no-store"})', "the live.json poll")
    return src


def build(origins=ORIGINS):
    (REPO / "index.html").write_text(build_app("results.html", "results", origins), encoding="utf-8")
    (REPO / "announce").mkdir(exist_ok=True)
    ann = build_app("announcer.html", "announcer", origins)
    (REPO / "announce" / "index.html").write_text(ann, encoding="utf-8")
    # results site copy: results.blackmathnerd.app/announcer/<code> (and the pages.dev twin)
    (REPO / "announcer").mkdir(exist_ok=True)
    (REPO / "announcer" / "index.html").write_text(ann, encoding="utf-8")
    (REPO / "_redirects").write_text("/_tools/* / 302\n/_tools / 302\n/announce/* / 302\n/cloud/* / 302\n/cloud / 302\n"
                                     "/announcer/:code /announcer/ 200\n",
                                     encoding="utf-8")
    (REPO / "_headers").write_text("/*\n  Access-Control-Allow-Origin: *\n", encoding="utf-8")
    old = REPO / "_tools" / "build_announce.py"
    if old.exists():
        old.unlink()
    print("Built index.html (results) and announce/index.html (announcer).")


if __name__ == "__main__":
    build()
