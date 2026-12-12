import { ADMIN_HTML } from "./admin.js";

// dmvrise-api: ingest Worker for RECF event results.
//
// Venue publishers PUT sanitized event data here with a per-event key. The Worker validates it and
// writes it to the R2 bucket that data.blackmathnerd.app serves (read-only, CDN-cached) to the
// results and announcer apps. Only an admin (ADMIN_TOKEN) can register events and issue keys.
//
// Bindings (wrangler.jsonc): DATA = R2 bucket. Secrets: ADMIN_TOKEN.
//
// R2 layout:
//   events/index.json                 registry of all events (public)
//   events/<code>/meta.json           one event's registry entry (public)
//   events/<code>/schedule.json       frozen schedule, published deliberately (public)
//   events/<code>/live/data.json      scores, rankings, teams, elims, awards (public)
//   events/<code>/live/fields.json    what is on each field right now (public)
//   events/<code>/history/<ts>.json   every published data.json (public, immutable)
//   keys/<sha256 of key>.json         {code, created, label, revoked}. Only the hash is stored, so even
//                                     though the bucket is public the file can't be found or used to sign in.

const CODE_RE = /^[A-Za-z0-9][A-Za-z0-9-]{2,39}$/;
const LIMITS = { schedule: 512 * 1024, data: 512 * 1024, fields: 16 * 1024 };
const CACHE = {
  index: "public, max-age=60",
  meta: "public, max-age=60",
  schedule: "public, max-age=60",
  data: "public, max-age=10",
  fields: "public, max-age=5",
  history: "public, max-age=31536000, immutable",
};

export default {
  async fetch(request, env) {
    try {
      return await route(request, env);
    } catch (e) {
      if (e instanceof HttpError) return json({ error: e.message }, e.status);
      console.error(e && e.stack || e);
      return json({ error: "Internal error" }, 500);
    }
  },
};

class HttpError extends Error {
  constructor(status, message) { super(message); this.status = status; }
}

function json(obj, status = 200, headers = {}) {
  return new Response(JSON.stringify(obj), {
    status,
    headers: { "Content-Type": "application/json", "Cache-Control": "no-store", ...headers },
  });
}

async function sha256(s) {
  const d = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(s));
  return [...new Uint8Array(d)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

function timingSafeEqual(a, b) {
  if (typeof a !== "string" || typeof b !== "string" || a.length !== b.length) return false;
  let r = 0;
  for (let i = 0; i < a.length; i++) r |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return r === 0;
}

function bearer(request) {
  const h = request.headers.get("Authorization") || "";
  return h.startsWith("Bearer ") ? h.slice(7).trim() : "";
}

function adminToken(env) {
  // tolerate a newline or spaces pasted along with the secret
  return typeof env.ADMIN_TOKEN === "string" ? env.ADMIN_TOKEN.trim() : "";
}

function requireAdmin(request, env) {
  const want = adminToken(env);
  if (!want) {
    throw new HttpError(503, "The Worker has no ADMIN_TOKEN yet. Add it as a secret: Workers & Pages > dmvrise-api > Settings > Variables and Secrets.");
  }
  if (!timingSafeEqual(bearer(request), want)) throw new HttpError(401, "Admin token required.");
}

async function eventFromKey(request, env) {
  const key = bearer(request);
  if (!key || key.length < 20) throw new HttpError(401, "Event key required.");
  const obj = await env.DATA.get(`keys/${await sha256(key)}.json`);
  if (!obj) throw new HttpError(401, "Unknown event key.");
  const rec = await obj.json();
  if (rec.revoked) throw new HttpError(401, "This event key was revoked.");
  return rec;
}

// A publisher authenticates as either a registered machine (dvk_..., publishes whatever event its C2 has
// loaded) or with a per-event key (evk_..., that one event only).
async function principal(request, env) {
  const tok = bearer(request);
  if (tok.startsWith("dvk_")) {
    const h = await sha256(tok);
    const rec = await getJson(env, `devices/${h}.json`);
    if (!rec) {
      const pend = await getJson(env, `devices/pending/${h}.json`);
      if (pend && claimsOn(env)) {
        // registered before C2 proof was turned on: no admin approval needed any more
        const ok = { id: h.slice(0, 10), name: pend.name, approvedAt: new Date().toISOString(), auto: true, revoked: false };
        await put(env, `devices/${h}.json`, ok, "no-store");
        await env.DATA.delete(`devices/pending/${h}.json`);
        return { ...ok, kind: "device", hash: h };
      }
      throw new HttpError(pend ? 403 : 401, pend ? "This machine is waiting for approval." : "Unknown machine.");
    }
    if (rec.revoked) throw new HttpError(401, "This machine was removed. Register it again to publish.");
    return { ...rec, kind: "device", hash: h };
  }
  return { ...(await eventFromKey(request, env)), kind: "event" };
}

// Feature flag (wrangler.jsonc "vars": CLAIMS = "on" | "off").
// off: a machine publishes once an admin approves it on the admin page.
// on:  machines are approved automatically; what lets a machine publish an event is proof that it is
//      approved in that event's C2: the hash of the event code + C2's event GUID (header X-C2-Claim).
//      The first machine to publish an event claims it; machines on the same C2 publish freely; a
//      different C2 is refused unless it has the event's release code (X-C2-Release) or an admin
//      releases the claim. Claims hold only hashes of hashes, so even if read they can't be replayed.
function claimsOn(env) {
  return String(env.CLAIMS || "").trim().toLowerCase() === "on";
}

function releaseCode() {
  const raw = new Uint8Array(12);
  crypto.getRandomValues(raw);
  const c = [...raw].map((x) => CODE_ALPHABET[x % CODE_ALPHABET.length]).join("");
  return `${c.slice(0, 4)}-${c.slice(4, 8)}-${c.slice(8)}`;
}

const normRelease = (s) => String(s || "").toUpperCase().replace(/[^A-Z0-9]/g, "");

/** Returns {} or {releaseCode} (shown once, when this request claimed or re-claimed the event). */
async function checkClaim(request, env, rec, code) {
  if (!claimsOn(env) || rec.kind !== "device") return {};
  const claim = (request.headers.get("X-C2-Claim") || "").trim().toLowerCase();
  if (!/^[0-9a-f]{64}$/.test(claim)) {
    throw new HttpError(400, "This publisher is out of date: it doesn't send C2 proof. Update the app.");
  }
  const h = await sha256(`claim:${claim}`);
  const key = `claims/${code}.json`;
  const cur = await getJson(env, key);
  if (cur && cur.h === h) return {};
  const issue = async (extra) => {
    const rc = releaseCode();
    await put(env, key, { h, rel: await sha256(`release:${code}:${normRelease(rc)}`), at: new Date().toISOString(),
      by: rec.name || "", ...extra }, "no-store");
    return rc;
  };
  if (!cur) return { releaseCode: await issue({}) };
  const rel = request.headers.get("X-C2-Release");
  if (rel && (await sha256(`release:${code}:${normRelease(rel)}`)) === cur.rel) {
    return { releaseCode: await issue({ reclaimedFrom: cur.at }), reclaimed: true };
  }
  throw new HttpError(403, "This event is claimed by a different C2. Enter the event's release code in the app, or ask the site admin to release it.");
}

function mayPublish(rec, code) {
  if (!CODE_RE.test(code)) throw new HttpError(400, "Bad event code.");
  if (rec.kind === "event" && rec.code !== code) throw new HttpError(403, `This key is for event ${rec.code}, not ${code}.`);
}

async function touchDevice(env, rec, code) {
  if (rec.kind !== "device") return;
  const stale = Date.now() - Date.parse(rec.lastSeen || 0) > 5 * 60 * 1000;
  if (stale || rec.lastEvent !== code) {
    const { kind, hash, ...keep } = rec;
    await put(env, `devices/${hash}.json`, { ...keep, lastSeen: new Date().toISOString(), lastEvent: code }, "no-store");
  }
}

const CODE_ALPHABET = "ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const PENDING_TTL = 60 * 60 * 1000;

function randomHex(n) {
  const raw = new Uint8Array(n);
  crypto.getRandomValues(raw);
  return [...raw].map((x) => x.toString(16).padStart(2, "0")).join("");
}

function pairingCode() {
  const raw = new Uint8Array(6);
  crypto.getRandomValues(raw);
  const c = [...raw].map((x) => CODE_ALPHABET[x % CODE_ALPHABET.length]).join("");
  return c.slice(0, 3) + "-" + c.slice(3);
}

async function listJson(env, prefix) {
  const out = [];
  let cursor;
  do {
    const page = await env.DATA.list({ prefix, cursor });
    for (const o of page.objects || []) out.push({ key: o.key, ...(await getJson(env, o.key)) });
    cursor = page.truncated ? page.cursor : undefined;
  } while (cursor);
  return out;
}

async function pendingDevices(env) {
  const now = Date.now(), live = [];
  for (const p of await listJson(env, "devices/pending/")) {
    if (now - Date.parse(p.created) > PENDING_TTL) await env.DATA.delete(p.key);
    else live.push(p);
  }
  return live;
}

async function devices(env) {
  return (await listJson(env, "devices/")).filter((d) => !d.key.startsWith("devices/pending/"));
}

async function readBody(request, limit) {
  const len = Number(request.headers.get("Content-Length") || 0);
  if (len > limit) throw new HttpError(413, `Body too large (limit ${limit} bytes).`);
  const text = await request.text();
  if (text.length > limit) throw new HttpError(413, `Body too large (limit ${limit} bytes).`);
  try { return JSON.parse(text); } catch { throw new HttpError(400, "Body must be JSON."); }
}

async function put(env, key, obj, cache) {
  await env.DATA.put(key, JSON.stringify(obj), {
    httpMetadata: { contentType: "application/json", cacheControl: cache },
  });
}

async function getJson(env, key) {
  const o = await env.DATA.get(key);
  return o ? o.json() : null;
}

// ---------- sanitizers: only known, publishable fields leave the Worker ----------

const str = (v, max = 120) => (v == null ? "" : String(v).replace(/[\u0000-\u001f]/g, " ").trim().slice(0, max));
const int = (v) => (Number.isFinite(Number(v)) ? Math.trunc(Number(v)) : 0);
const num = (v) => (Number.isFinite(Number(v)) ? Math.round(Number(v) * 10) / 10 : 0);
const team = (v) => str(v, 12).replace(/[^A-Za-z0-9]/g, "");
const arr = (v, max) => (Array.isArray(v) ? v.slice(0, max) : []);
const obj = (v) => (v && typeof v === "object" && !Array.isArray(v) ? v : {});

// A match's scoring breakdown: plain values only, bounded keys/depth/size, never device names.
function detail(v, depth) {
  if (typeof v === "boolean") return v;
  if (typeof v === "number") return Number.isFinite(v) ? v : undefined;
  if (typeof v === "string") return v.length <= 24 ? v.replace(/[<>&"']/g, "") : undefined;
  if (!v || typeof v !== "object" || Array.isArray(v) || depth >= 4) return undefined;
  const out = {};
  for (const [k, x] of Object.entries(v).slice(0, 48)) {
    if (!/^[A-Za-z0-9_]{1,24}$/.test(k) || /^(author|authors|count|device|deviceId)$/.test(k)) continue;
    const c = detail(x, depth + 1);
    if (c !== undefined) out[k] = c;
  }
  return out;
}

// C2's own ranking statistics, numbers only, C2's names (RP/AP/EP etc. are picked out by the apps)
function cleanStats(v) {
  const out = {};
  for (const [k, x] of Object.entries(obj(v)).slice(0, 40)) {
    if (/^[A-Za-z][A-Za-z0-9_]{0,40}$/.test(k) && typeof x === "number" && Number.isFinite(x)) out[k] = x;
  }
  return out;
}
const when = (v) => (/^\d{4}-\d{2}-\d{2}T[0-9:.+\-Z]{0,30}$/.test(String(v || "")) ? String(v) : "");

function cleanData(d) {
  d = obj(d);
  const scores = {};
  for (const [k, v] of Object.entries(obj(d.scores)).slice(0, 2000)) {
    const s = obj(v);
    const o = { r: int(s.r), b: int(s.b), ...(s.u ? { u: str(s.u, 40) } : {}) };
    // ranking points C2 awarded: autonomous (ra/ba) and endgame (re/be) per alliance; x = teams not counted
    for (const f of ["ra", "ba", "re", "be", "nf"]) if (typeof s[f] === "boolean") o[f] = s[f];
    if (Array.isArray(s.x)) o.x = s.x.slice(0, 4).map(team).filter(Boolean);
    // red-carded (dq, kept even when empty: it means C2 was asked) and no-show (ns) teams: numbers only
    if (Array.isArray(s.dq)) o.dq = s.dq.slice(0, 4).map(team).filter(Boolean);
    if (Array.isArray(s.ns)) o.ns = s.ns.slice(0, 4).map(team).filter(Boolean);
    const d = detail(s.d, 0);
    if (d && typeof d === "object") o.d = d;
    scores[str(k, 24)] = o;
  }
  const teams = {};
  for (const [k, v] of Object.entries(obj(d.teams)).slice(0, 500)) {
    const t = obj(v);
    teams[team(k)] = { name: str(t.name, 80), org: str(t.org, 100), city: str(t.city, 80), grade: str(t.grade, 20) };
  }
  const out = {
    updated: str(d.updated, 40) || new Date().toISOString(),
    scores,
    alliance: arr(d.alliance, 500).map((x) => ({
      rank: int(x.rank), team: team(x.team), w: int(x.w), l: int(x.l), t: int(x.t), avg: num(x.avg), n: int(x.n),
      stats: cleanStats(x.stats),
    })),
    solo: arr(d.solo, 500).map((x) => ({
      rank: int(x.rank), team: team(x.team), drv: int(x.drv), auto: int(x.auto), total: int(x.total), tries: int(x.tries),
      drvTries: int(x.drvTries), autoTries: int(x.autoTries), drvAt: when(x.drvAt), autoAt: when(x.autoAt),
      stats: cleanStats(x.stats),
    })),
    soloRecent: arr(d.soloRecent, 30).map((r) => ({
      team: team(r.team), kind: r.kind === "Coding" ? "Coding" : "Driving", score: int(r.score), at: when(r.at),
    })),
    teams,
    elims: arr(d.elims, 200).map((e) => ({
      id: str(e.id, 24), round: str(e.round, 8), series: int(e.series), game: int(e.game), field: str(e.field, 40),
      red: arr(e.red, 4).map(team), blue: arr(e.blue, 4).map(team),
      rs: e.rs == null ? null : int(e.rs), bs: e.bs == null ? null : int(e.bs),
    })),
  };
  if (d.final === true) {
    out.final = true;
    out.awards = arr(d.awards, 60).map((w) => ({
      name: str(w.name, 80), category: str(w.category, 40), teams: arr(w.teams, 10).map(team).filter(Boolean),
    }));
  }
  return out;
}

function cleanFields(d) {
  d = obj(d);
  return {
    updated: str(d.updated, 40) || new Date().toISOString(),
    fields: arr(d.fields, 40).map((f) => ({
      field: str(f.field, 40), match: str(f.match, 24),
      state: ["queued", "running", "done", "empty"].includes(f.state) ? f.state : "empty",
      phase: f.phase ? str(f.phase, 20) : null,
      left: f.left == null ? null : int(f.left),
      started: f.started ? str(f.started, 40) : null,
    })),
  };
}

function cleanSchedule(d, code) {
  d = obj(d);
  const ev = obj(d.event);
  const raw = str(d.raw, 400000);
  if (!/^[^|,]+,[0-9:APM]*,\d+(,[A-Za-z0-9]*){4}(\|[^|,]+,[0-9:APM]*,\d+(,[A-Za-z0-9]*){4})*$/.test(raw)) {
    throw new HttpError(400, "Schedule 'raw' isn't in the expected format.");
  }
  return {
    event: {
      code, title: str(ev.title, 100), sub: str(ev.sub, 120), date: str(ev.date, 40), sku: str(ev.sku || code, 40),
      iso: /^\d{4}-\d{2}-\d{2}$/.test(ev.iso) ? ev.iso : "",
    },
    fields: arr(d.fields, 40).map((f) => str(f, 40)),
    raw,
  };
}

// ---------- registry ----------

async function rebuildIndex(env) {
  const metas = [];
  let cursor;
  do {
    const page = await env.DATA.list({ prefix: "events/", delimiter: "/", cursor });
    for (const p of page.delimitedPrefixes || []) {
      const m = await getJson(env, `${p}meta.json`);
      if (m) metas.push(m);
    }
    cursor = page.truncated ? page.cursor : undefined;
  } while (cursor);
  metas.sort((a, b) => String(b.date).localeCompare(String(a.date)));
  await put(env, "events/index.json", metas, CACHE.index);
  return metas;
}

async function updateMeta(env, code, patch) {
  const cur = (await getJson(env, `events/${code}/meta.json`)) || { code, slug: code, source: "cloud", status: "live" };
  const next = { ...cur, ...Object.fromEntries(Object.entries(patch).filter(([, v]) => v !== undefined && v !== "")) };
  const changed = JSON.stringify(cur) !== JSON.stringify(next);
  if (changed) {
    await put(env, `events/${code}/meta.json`, next, CACHE.meta);
    await rebuildIndex(env);
  }
  return next;
}

// ---------- routes ----------

async function route(request, env) {
  const url = new URL(request.url);
  const parts = url.pathname.replace(/\/+$/, "").split("/").filter(Boolean);
  const m = request.method;

  if (m === "GET" && parts.length === 1 && parts[0] === "admin") {
    return new Response(ADMIN_HTML, { headers: {
      "Content-Type": "text/html; charset=utf-8", "Cache-Control": "no-store", "X-Frame-Options": "DENY",
      "Content-Security-Policy": "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; base-uri 'none'; form-action 'none'",
      "Referrer-Policy": "no-referrer",
    } });
  }
  if (parts[0] !== "v1") throw new HttpError(404, "Not found.");

  if (m === "GET" && parts[1] === "health") return json({ ok: true, adminTokenSet: !!adminToken(env), claims: claimsOn(env) });

  // A machine asks to be registered: it gets a token now that only works once an admin approves its code.
  if (m === "POST" && parts[1] === "devices" && parts[2] === "start") {
    const b = await readBody(request, 1024);
    if (claimsOn(env)) {
      const token = "dvk_" + randomHex(32), hash = await sha256(token);
      await put(env, `devices/${hash}.json`, { id: hash.slice(0, 10), name: str(b.name, 60) || "C2 machine",
        approvedAt: new Date().toISOString(), auto: true, revoked: false }, "no-store");
      return json({ token, code: "", approved: true }, 201);
    }
    const pend = await pendingDevices(env);
    if (pend.length >= 20) throw new HttpError(429, "Too many machines waiting for approval. Try again later.");
    const token = "dvk_" + randomHex(32), code = pairingCode();
    await put(env, `devices/pending/${await sha256(token)}.json`,
      { code, name: str(b.name, 60) || "C2 machine", created: new Date().toISOString() }, "no-store");
    return json({ token, code, expiresInSeconds: PENDING_TTL / 1000 }, 201);
  }

  // Admin: machines
  if (parts[1] === "admin" && parts[2] === "overview" && m === "GET") {
    requireAdmin(request, env);
    const events = (await getJson(env, "events/index.json")) || [];
    for (const e of events.slice(0, 30)) {
      const cl = await getJson(env, `claims/${e.code}.json`);
      if (cl) e.claim = { at: cl.at, by: cl.by };
      if (e.status === "live") {
        const f = await getJson(env, `events/${e.code}/live/fields.json`);
        e.heartbeat = f ? f.updated : null;
      }
    }
    const devs = (await devices(env)).map(({ key, ...d }) => d);
    const pend = (await pendingDevices(env)).map(({ key, code, name, created }) => ({ code, name, created }));
    return json({ events, devices: devs, pending: pend, claims: claimsOn(env) });
  }
  if (parts[1] === "admin" && parts[2] === "devices") {
    requireAdmin(request, env);
    if (m === "POST" && parts[3] === "approve") {
      const b = await readBody(request, 1024);
      const want = String(b.code || "").toUpperCase().replace(/[^A-Z0-9]/g, "");
      const p = (await pendingDevices(env)).find((x) => x.code.replace("-", "") === want);
      if (!p) throw new HttpError(404, "No machine is waiting with that code (codes expire after an hour).");
      const hash = p.key.slice("devices/pending/".length, -".json".length);
      const rec = { id: hash.slice(0, 10), name: str(b.name, 60) || p.name, approvedAt: new Date().toISOString(), revoked: false };
      await put(env, `devices/${hash}.json`, rec, "no-store");
      await env.DATA.delete(p.key);
      return json(rec);
    }
    if (m === "POST" && parts.length === 5 && parts[4] === "revoke") {
      const d = (await devices(env)).find((x) => x.id === parts[3]);
      if (!d) throw new HttpError(404, "No such machine.");
      const { key, ...rec } = d;
      await put(env, key, { ...rec, revoked: true, revokedAt: new Date().toISOString() }, "no-store");
      return json({ ok: true });
    }
    throw new HttpError(404, "Not found.");
  }

  // Admin: register an event and issue its key
  if (parts[1] === "admin" && parts[2] === "events") {
    requireAdmin(request, env);
    if (m === "POST" && parts.length === 3) {
      const b = await readBody(request, 8192);
      const code = typeof b.code === "string" ? b.code : "";
      if (!CODE_RE.test(code)) throw new HttpError(400, "Event code must be 3-40 letters, digits or dashes.");
      const raw = new Uint8Array(32);
      crypto.getRandomValues(raw);
      const key = "evk_" + [...raw].map((x) => x.toString(16).padStart(2, "0")).join("");
      await put(env, `keys/${await sha256(key)}.json`,
        { code, created: new Date().toISOString(), label: str(b.label, 80), revoked: false }, "no-store");
      const meta = await updateMeta(env, code, {
        title: str(b.title, 100), sub: str(b.sub, 120), date: str(b.date, 20),
      });
      return json({ code, key, meta }, 201);
    }
    if (parts.length === 5 && !CODE_RE.test(parts[3])) throw new HttpError(400, "Bad event code.");
    if (m === "POST" && parts.length === 5 && parts[4] === "status") {
      const cur = await getJson(env, `events/${parts[3]}/meta.json`);
      if (!cur) throw new HttpError(404, "No such event.");
    }
    if (m === "POST" && parts.length === 5 && parts[4] === "revoke") {
      // body {key} revokes one key; the event's data stays published
      const b = await readBody(request, 1024);
      const k = `keys/${await sha256(str(b.key, 200))}.json`;
      const rec = await getJson(env, k);
      if (!rec || rec.code !== parts[3]) throw new HttpError(404, "No such key for this event.");
      await put(env, k, { ...rec, revoked: true, revokedAt: new Date().toISOString() }, "no-store");
      return json({ ok: true });
    }
    if (m === "POST" && parts.length === 5 && parts[4] === "release") {
      // the next C2 to publish this event claims it
      await env.DATA.delete(`claims/${parts[3]}.json`);
      return json({ ok: true });
    }
    if (m === "POST" && parts.length === 5 && parts[4] === "flags") {
      // Requests the venue publisher picks up on its next check: republish the schedule, publish awards.
      if (!(await getJson(env, `events/${parts[3]}/meta.json`))) throw new HttpError(404, "No such event.");
      const b = await readBody(request, 1024);
      const patch = {};
      if (typeof b.republish === "boolean") patch.republish = b.republish;
      if (typeof b.publishFinal === "boolean") patch.publishFinal = b.publishFinal;
      return json(await updateMeta(env, parts[3], patch));
    }
    if (m === "POST" && parts.length === 5 && parts[4] === "status") {
      const b = await readBody(request, 1024);
      if (!["live", "final", "hidden"].includes(b.status)) throw new HttpError(400, "status must be live, final or hidden.");
      return json(await updateMeta(env, parts[3], { status: b.status }));
    }
    throw new HttpError(404, "Not found.");
  }

  // Publisher: who am I?
  if (m === "GET" && parts[1] === "whoami") {
    let rec;
    try {
      rec = await principal(request, env);
    } catch (e) {
      if (e instanceof HttpError && e.status === 403) return json({ kind: "device", pending: true });
      throw e;
    }
    if (rec.kind === "device") return json({ kind: "device", id: rec.id, name: rec.name });
    const meta = (await getJson(env, `events/${rec.code}/meta.json`)) || {};
    const sched = await env.DATA.get(`events/${rec.code}/schedule.json`);
    return json({ kind: "event", code: rec.code, title: meta.title || "", status: meta.status || "live", schedule: !!sched });
  }

  // Publisher: what does the site have for this event, and has the admin asked for anything?
  if (m === "GET" && parts[1] === "events" && parts.length === 4 && parts[3] === "status") {
    const code = parts[2];
    const rec = await principal(request, env);
    mayPublish(rec, code);
    const claimed = await checkClaim(request, env, rec, code);
    const meta = await getJson(env, `events/${code}/meta.json`);
    const sched = await env.DATA.get(`events/${code}/schedule.json`);
    return json({
      // how often the venue publisher should check C2 (seconds): tune in wrangler.jsonc vars, no app update
      pollSeconds: Math.min(300, Math.max(10, Number(env.POLL_SECONDS) || 30)),
      ...claimed, code, known: !!meta, title: (meta && meta.title) || "", status: (meta && meta.status) || "new",
      schedule: !!sched, republish: !!(meta && meta.republish), publishFinal: !!(meta && meta.publishFinal),
    });
  }

  // Publisher uploads
  if (parts[1] === "events" && parts.length === 4 && m === "PUT") {
    const code = parts[2];
    const rec = await principal(request, env);
    mayPublish(rec, code);
    const claimed = await checkClaim(request, env, rec, code);
    await touchDevice(env, rec, code);
    const by = rec.kind === "device" ? rec.name : undefined;
    const kind = parts[3];
    if (kind === "schedule") {
      const s = cleanSchedule(await readBody(request, LIMITS.schedule), code);
      await put(env, `events/${code}/schedule.json`, s, CACHE.schedule);
      await updateMeta(env, code, { title: s.event.title, sub: s.event.sub, date: s.event.iso || undefined, fields: s.fields.length, republish: false, publisher: by });
      return json({ ...claimed, ok: true, matches: s.raw.split("|").length });
    }
    if (kind === "data") {
      const body = await readBody(request, LIMITS.data);
      const d = cleanData(body);
      let meta = await getJson(env, `events/${code}/meta.json`);
      if (!meta) meta = await updateMeta(env, code, { publisher: by }); // a registered machine's first upload lists the event
      // The event's name and date ride along with scores, so the event is listed by name before its schedule
      // is published. The schedule's own title wins once it exists.
      const ev = obj(body.event);
      const evTitle = str(ev.title, 100), evDate = /^\d{4}-\d{2}-\d{2}$/.test(ev.date) ? ev.date : "";
      if ((evTitle && !meta.title) || (evDate && !meta.date)) {
        meta = await updateMeta(env, code, { title: meta.title ? undefined : evTitle, date: meta.date ? undefined : evDate });
      }
      if (meta.status === "final" && !d.final) {
        // Final results (with awards) are never overwritten by a publisher that's still running in live mode.
        if (url.searchParams.get("reopen") !== "1") {
          throw new HttpError(409, "Results are final. Publish with --final, or --reopen to go back to live results.");
        }
        await updateMeta(env, code, { status: "live" });
      }
      const prev = await getJson(env, `events/${code}/live/data.json`);
      const same = prev && JSON.stringify({ ...prev, updated: 0 }) === JSON.stringify({ ...d, updated: 0 });
      if (!same) {
        await put(env, `events/${code}/live/data.json`, d, CACHE.data);
        const ts = new Date().toISOString().replace(/[-:]/g, "").replace(/\.\d+/, "");
        await put(env, `events/${code}/history/${ts}.json`, d, CACHE.history);
      }
      if (d.final && (meta.status !== "final" || meta.publishFinal)) await updateMeta(env, code, { status: "final", publishFinal: false });
      return json({ ...claimed, ok: true, changed: !same });
    }
    if (kind === "fields") {
      const f = cleanFields(await readBody(request, LIMITS.fields));
      await put(env, `events/${code}/live/fields.json`, f, CACHE.fields); // its "updated" doubles as the heartbeat
      return json({ ...claimed, ok: true });
    }
    throw new HttpError(404, "Unknown upload type.");
  }

  throw new HttpError(404, "Not found.");
}

export { cleanData, cleanSchedule, cleanFields };
