// The admin page at api.blackmathnerd.app/admin: approve C2 machines, publish awards, republish a
// schedule, hide or show events. The admin token is typed once and kept in this browser only.
export const ADMIN_HTML = `<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="robots" content="noindex">
<title>Results admin</title>
<style>
:root{color-scheme:light dark;--bg:light-dark(#fff,#111214);--ink:light-dark(#111214,#f3f3f1);--mute:light-dark(#5d6168,#a4a8ae);--rule:light-dark(#e3e4e6,#2a2c30);--sign:#ffcc00;--ok:light-dark(#18794e,#5bd49a);--bad:light-dark(#c81e2a,#ff6b74)}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--ink);font:16px/1.5 system-ui,sans-serif}
main{max-width:720px;margin:0 auto;padding:24px 16px 64px}
h1{font-size:28px;margin:0 0 4px;letter-spacing:-.01em}
h2{font-size:18px;margin:32px 0 8px}
p.sub{color:var(--mute);margin:0 0 8px}
.row{display:flex;flex-wrap:wrap;gap:8px 12px;align-items:center;padding:12px 0;border-top:1px solid var(--rule)}
.row:first-of-type{border-top:0}
.grow{flex:1 1 220px;min-width:0}
.name{font-weight:700}
.meta{color:var(--mute);font-size:14px}
.code{font:700 20px ui-monospace,monospace;letter-spacing:.06em}
button{font:600 15px system-ui,sans-serif;padding:9px 14px;border-radius:8px;border:2px solid var(--ink);background:var(--bg);color:var(--ink);cursor:pointer;min-height:44px}
button.go{background:var(--sign);border-color:var(--sign);color:#111214}
button.warn{border-color:var(--bad);color:var(--bad)}
button:disabled{opacity:.5;cursor:default}
input{font:16px system-ui,sans-serif;padding:9px 12px;border:2px solid var(--ink);border-radius:8px;background:var(--bg);color:var(--ink);min-height:44px}
.pill{display:inline-block;font-size:13px;font-weight:700;padding:1px 8px;border-radius:99px;border:1.5px solid currentColor}
.live{color:var(--ok)}.stale{color:var(--bad)}
#msg{min-height:24px;font-weight:600}
.empty{color:var(--mute)}
#login{display:none}
</style>
</head>
<body>
<main>
<h1>Results admin</h1>
<p class="sub">Approve C2 machines and manage events. Changes reach the venue machine on its next check (within about 2 minutes).</p>
<div id="msg" role="status" aria-live="polite"></div>
<section id="login">
<h2>Sign in</h2>
<p class="sub">Paste the admin token. It's kept in this browser only.</p>
<form id="lf" class="row"><input id="tok" type="password" autocomplete="current-password" aria-label="Admin token" class="grow"><button class="go">Sign in</button></form>
</section>
<section id="app" hidden>
<p id="claimsNote" class="sub" hidden>C2 proof is on: a machine may publish an event only if it's approved in that event's C2. The first C2 to publish an event claims it.</p>
<h2>Machines waiting for approval</h2>
<div id="pending"></div>
<form id="af" class="row"><input id="acode" placeholder="Code shown on the machine, e.g. K7Q-4PX" aria-label="Approval code" class="grow" autocomplete="off" autocapitalize="characters"><input id="aname" placeholder="Name (optional)" aria-label="Machine name"><button class="go">Approve</button></form>
<h2>Events</h2>
<div id="events"></div>
<h2>Registered machines</h2>
<div id="devices"></div>
<p class="sub" style="margin-top:32px"><button id="out" type="button">Sign out of this browser</button></p>
</section>
</main>
<script>
(function () {
var $ = function (id) { return document.getElementById(id); };
var esc = function (s) { return String(s == null ? "" : s).replace(/[&<>"']/g, function (c) { return {"&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;"}[c]; }); };
var TOKEN = "";
try { TOKEN = localStorage.getItem("admin-token") || ""; } catch (e) {}
var ago = function (t) {
  if (!t) return "never";
  var s = Math.round((Date.now() - Date.parse(t)) / 1000);
  if (s < 90) return "just now";
  if (s < 5400) return Math.round(s / 60) + " min ago";
  if (s < 129600) return Math.round(s / 3600) + " h ago";
  return new Date(t).toLocaleDateString();
};
function say(t, bad) { $("msg").textContent = t || ""; $("msg").style.color = bad ? "var(--bad)" : "var(--ok)"; }
function api(method, path, body) {
  return fetch("/v1/admin/" + path, {method: method, headers: {"Authorization": "Bearer " + TOKEN, "Content-Type": "application/json"},
    body: body ? JSON.stringify(body) : undefined}).then(function (r) {
    return r.json().catch(function () { return {}; }).then(function (j) {
      if (r.status == 401) { signOut(); throw new Error("Admin token not accepted."); }
      if (!r.ok) throw new Error(j.error || ("Error " + r.status));
      return j;
    });
  });
}
function signOut() { TOKEN = ""; try { localStorage.removeItem("admin-token"); } catch (e) {} $("app").hidden = true; $("login").style.display = "block"; }
function act(btn, method, path, body, done) {
  btn.disabled = true;
  api(method, path, body).then(function () { say(done); load(); }).catch(function (e) { say(e.message, true); btn.disabled = false; });
}
function load() {
  return api("GET", "overview").then(function (o) {
    $("login").style.display = "none"; $("app").hidden = false;
    $("claimsNote").hidden = !o.claims;
    $("pending").innerHTML = o.claims ? '<p class="empty">Not needed: machines are approved automatically and publish only events whose C2 approved them.</p>' : o.pending.length ? o.pending.map(function (p) {
      return '<div class="row"><div class="grow"><div class="code">' + esc(p.code) + '</div><div class="meta">' + esc(p.name) + " · asked " + esc(ago(p.created)) +
        '</div></div><button class="go" data-approve="' + esc(p.code) + '">Approve</button></div>';
    }).join("") : '<p class="empty">None. Run "c2-results register" on a C2 machine and its code appears here.</p>';
    $("events").innerHTML = o.events.length ? o.events.map(function (e) {
      var hb = e.heartbeat, fresh = hb && Date.now() - Date.parse(hb) < 5 * 60 * 1000;
      var state = e.status == "live" ? (fresh ? '<span class="pill live">Publishing</span>' : '<span class="pill stale">Publisher quiet ' + esc(ago(hb)) + "</span>")
        : '<span class="pill">' + esc(e.status == "final" ? "Final" : e.status == "hidden" ? "Hidden" : e.status) + "</span>";
      var flags = [e.publishFinal ? "awards requested" : "", e.republish ? "schedule republish requested" : ""].filter(Boolean).join(" · ");
      var claim = e.claim ? '<div class="meta">Claimed by a C2' + (e.claim.by ? " via " + esc(e.claim.by) : "") + " · " + esc(ago(e.claim.at)) + "</div>" : "";
      var c = esc(e.code);
      return '<div class="row"><div class="grow"><div class="name">' + esc(e.title || e.code) + "</div>" +
        '<div class="meta">' + c + (e.date ? " · " + esc(e.date) : "") + (e.publisher ? " · " + esc(e.publisher) : "") + "</div>" +
        '<div class="meta">' + state + (flags ? " " + esc(flags) : "") + "</div>" + claim + "</div>" +
        '<button class="go" data-flag="publishFinal" data-code="' + c + '">Publish awards</button>' +
        '<button data-flag="republish" data-code="' + c + '">Republish schedule</button>' +
        (e.status == "hidden" ? '<button data-status="live" data-code="' + c + '">Show</button>'
          : '<button class="warn" data-status="hidden" data-code="' + c + '">Hide</button>') +
        (e.status == "final" ? '<button data-status="live" data-code="' + c + '">Reopen</button>' : "") +
        (e.claim ? '<button class="warn" data-release="' + c + '">Release claim</button>' : "") + "</div>";
    }).join("") : '<p class="empty">No events yet. They appear when a registered machine publishes one.</p>';
    $("devices").innerHTML = o.devices.length ? o.devices.map(function (d) {
      return '<div class="row"><div class="grow"><div class="name">' + esc(d.name) + (d.revoked ? ' <span class="pill stale">Removed</span>' : "") + "</div>" +
        '<div class="meta">Last seen ' + esc(ago(d.lastSeen)) + (d.lastEvent ? " · " + esc(d.lastEvent) : "") + "</div></div>" +
        (d.revoked ? "" : '<button class="warn" data-revoke="' + esc(d.id) + '">Remove</button>') + "</div>";
    }).join("") : '<p class="empty">None yet.</p>';
  }).catch(function (e) { say(e.message, true); });
}
document.addEventListener("click", function (ev) {
  var b = ev.target.closest("button"); if (!b) return;
  if (b.dataset.approve) act(b, "POST", "devices/approve", {code: b.dataset.approve}, "Machine approved. It starts publishing on its next check.");
  else if (b.dataset.flag == "publishFinal") { if (confirm("Publish award winners for " + b.dataset.code + " now? Only do this after the ceremony.")) act(b, "POST", "events/" + b.dataset.code + "/flags", {publishFinal: true}, "Awards requested. They appear within about 2 minutes."); }
  else if (b.dataset.flag == "republish") act(b, "POST", "events/" + b.dataset.code + "/flags", {republish: true}, "Schedule republish requested.");
  else if (b.dataset.status) act(b, "POST", "events/" + b.dataset.code + "/status", {status: b.dataset.status}, "Updated.");
  else if (b.dataset.release) { if (confirm("Release " + b.dataset.release + "? The next C2 that publishes it will own it. Do this only if you know which C2 is the real one.")) act(b, "POST", "events/" + b.dataset.release + "/release", null, "Claim released."); }
  else if (b.dataset.revoke) { if (confirm("Remove this machine? It stops publishing until it's registered again.")) act(b, "POST", "devices/" + b.dataset.revoke + "/revoke", null, "Machine removed."); }
  else if (b.id == "out") signOut();
});
$("af").addEventListener("submit", function (ev) {
  ev.preventDefault();
  var code = $("acode").value.trim();
  if (!code) { say("Enter the code shown on the machine.", true); return; }
  act(ev.submitter || $("af").querySelector("button"), "POST", "devices/approve", {code: code, name: $("aname").value.trim()}, "Machine approved.");
  $("acode").value = ""; $("aname").value = "";
});
$("lf").addEventListener("submit", function (ev) {
  ev.preventDefault();
  TOKEN = $("tok").value.trim(); $("tok").value = "";
  load().then(function () { if (TOKEN) { try { localStorage.setItem("admin-token", TOKEN); } catch (e) {} say(""); } });
});
if (TOKEN) load(); else $("login").style.display = "block";
setInterval(function () { if (TOKEN && document.visibilityState == "visible") load(); }, 30000);
})();
</script>
</body>
</html>`;
