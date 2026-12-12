(function () {
  var invoke = window.__TAURI__ ? window.__TAURI__.core.invoke : function () { return Promise.reject(new Error("not in the app")); };
  var $ = function (id) { return document.getElementById(id); };
  var S = {};
  var armed = false, armTimer = 0;
  if (/Mac/.test(navigator.userAgent)) {
    $("autostartLabel").textContent = "Start at login";
    $("closeHint").textContent = "Closing this window keeps it running in the menu bar.";
  } else if (!/Windows/.test(navigator.userAgent)) {
    $("autostartLabel").textContent = "Start at login";
  }
  var ago = function (t) {
    if (!t) return "not yet";
    var s = Math.round((Date.now() - Date.parse(t)) / 1000);
    if (s < 60) return "just now";
    if (s < 5400) return Math.round(s / 60) + " min ago";
    return new Date(t).toLocaleTimeString([], {hour: "numeric", minute: "2-digit"});
  };
  function state(el, cls, text) { el.className = "state " + cls; el.textContent = text; }

  function render(st) {
    S = st;
    $("who").textContent = "This computer: " + (st.machine_name || "") + " · version " + (st.version || "");

    var site = {
      ok: ["good", "Approved. Uploads go to results.blackmathnerd.app."],
      waiting_approval: ["wait", "Waiting for approval"],
      registering: ["wait", "Connecting…"],
      offline: ["bad", "Can't reach the results site. Check this computer's internet connection."],
      removed: ["bad", "This computer was removed on the admin page."]
    }[st.site] || ["wait", st.site];
    state($("siteState"), site[0], site[1]);
    $("siteCode").hidden = st.site != "waiting_approval" || !st.approval_code;
    $("siteCodeVal").textContent = st.approval_code;
    $("siteAgain").hidden = st.site != "removed";

    var c2 = {
      ok: ["good", "Connected to " + st.c2_url],
      needs_approval: ["wait", "Waiting for approval in C2"],
      connecting: ["wait", "Connecting to " + st.c2_url + "…"],
      unreachable: ["bad", "Can't find C2 at " + st.c2_url + ". Is it running?"]
    }[st.c2] || ["wait", st.c2];
    state($("c2State"), c2[0], c2[1]);
    $("c2Code").hidden = st.c2 != "needs_approval" || !st.c2_code;
    $("c2CodeVal").textContent = st.c2_code;
    if (st.c2 == "unreachable") $("c2More").open = true;
    if (document.activeElement != $("c2Url")) $("c2Url").value = st.c2_url.replace(/^http:\/\//, "").replace(/:53243$/, "");

    var hasEv = !!st.event_code;
    if (hasEv && st.claim_blocked) state($("evState"), "bad", st.event_note);
    else if (hasEv) state($("evState"), "good", (st.event_title || st.event_code) + (st.is_final ? " · final results published" : ""));
    else if (st.event_note) state($("evState"), "bad", (st.event_title ? st.event_title + ": " : "") + st.event_note);
    else state($("evState"), "wait", "Waiting for C2…");
    $("evInfo").hidden = !hasEv; $("evLinks").hidden = !hasEv;
    $("evActions").hidden = !hasEv || st.site != "ok" || st.claim_blocked;
    $("relShow").hidden = !st.release_code || st.claim_blocked; $("relCode").textContent = st.release_code;
    $("relAsk").hidden = !st.claim_blocked;
    if (!armed) $("awards").textContent = st.awards_requested ? "Publishing awards…" : "Publish awards";
    $("awards").disabled = st.awards_requested;
    $("republish").textContent = st.republish_requested ? "Republishing…" : "Republish schedule";
    $("republish").disabled = st.republish_requested;
    $("evCode").textContent = st.event_code;
    $("evSched").textContent = st.schedule == "published" ? "Published" : st.schedule == "waiting" ? "Waiting for C2's schedule (publishes automatically)" : "…";
    $("evScored").textContent = st.scored;
    $("evUp").textContent = ago(st.last_upload);

    var b = $("banner");
    if (st.site == "ok" && st.c2 == "ok" && hasEv) {
      b.className = "banner ok";
      b.textContent = st.is_final ? "Final results are published for " + st.event_code + "." : "Publishing " + st.event_code + ". You can close this window.";
    } else if (st.site == "waiting_approval" || st.c2 == "needs_approval") {
      b.className = "banner"; b.textContent = "Needs approval: see the code" + (st.site == "waiting_approval" && st.c2 == "needs_approval" ? "s" : "") + " below.";
    } else if (st.site == "offline" || st.site == "removed" || st.c2 == "unreachable" || st.event_note) {
      b.className = "banner warn"; b.textContent = "Not publishing yet: see below.";
    } else { b.className = "banner"; b.textContent = "Starting…"; }

    var log = $("log"), atEnd = log.scrollTop + log.clientHeight >= log.scrollHeight - 4;
    log.textContent = st.log.slice(-80).join("\n");
    if (atEnd) log.scrollTop = log.scrollHeight;
  }

  function poll() { invoke("get_status").then(render).catch(function (e) { $("banner").textContent = String(e); }); }
  poll();
  setInterval(poll, 2000);
  invoke("get_autostart").then(function (on) { $("autostart").checked = on; });
  invoke("get_event_override").then(function (c) { $("override").value = c || ""; });

  var updTimer = 0;
  function pollUpd() {
    invoke("get_update_status").then(function (t) {
      $("updState").textContent = t || "";
      clearTimeout(updTimer);
      if (/…$/.test(t || "")) updTimer = setTimeout(pollUpd, 1000);
    }).catch(function () {});
  }
  pollUpd(); setTimeout(pollUpd, 4000);
  $("checkUpd").addEventListener("click", function () {
    invoke("check_update").then(function () { setTimeout(pollUpd, 300); });
  });
  $("autostart").addEventListener("change", function (e) { invoke("set_autostart", {on: e.target.checked}); });
  $("openAdmin").addEventListener("click", function () { invoke("open_url", {url: S.admin_url}); });
  $("openResults").addEventListener("click", function () { invoke("open_url", {url: S.results_url}); });
  $("openAnn").addEventListener("click", function () { invoke("open_url", {url: S.announcer_url}); });
  $("registerAgain").addEventListener("click", function () { invoke("register_again").then(poll); });
  $("checkNow").addEventListener("click", function () { invoke("check_now").then(poll); });
  $("saveC2").addEventListener("click", function () { invoke("set_c2_url", {url: $("c2Url").value}).then(poll); });
  $("c2Url").addEventListener("keydown", function (e) { if (e.key == "Enter") $("saveC2").click(); });
  $("awards").addEventListener("click", function () {
    if (!armed) {  // two taps, so awards can't go out by accident
      armed = true; $("awards").textContent = "Tap again to publish awards now"; $("awards").className = "go";
      clearTimeout(armTimer); armTimer = setTimeout(function () { armed = false; $("awards").className = ""; poll(); }, 6000);
      return;
    }
    armed = false; $("awards").className = ""; clearTimeout(armTimer);
    invoke("publish_awards").then(poll);
  });
  $("republish").addEventListener("click", function () { invoke("republish_schedule").then(poll); });
  $("saveRel").addEventListener("click", function () { invoke("set_release_code", {code: $("relInput").value}).then(poll); });
  $("saveOverride").addEventListener("click", function () { invoke("set_event_override", {code: $("override").value}).then(poll); });
})();
