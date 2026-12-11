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
  data: "public, max-age=15",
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

function requireAdmin(request, env) {
  if (!env.ADMIN_TOKEN || !timingSafeEqual(bearer(request), env.ADMIN_TOKEN)) {
    throw new HttpError(401, "Admin token required.");
  }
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

function cleanData(d) {
  d = obj(d);
  const scores = {};
  for (const [k, v] of Object.entries(obj(d.scores)).slice(0, 2000)) {
    const s = obj(v);
    scores[str(k, 24)] = { r: int(s.r), b: int(s.b), ...(s.u ? { u: str(s.u, 40) } : {}) };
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
    })),
    solo: arr(d.solo, 500).map((x) => ({
      rank: int(x.rank), team: team(x.team), drv: int(x.drv), auto: int(x.auto), total: int(x.total), tries: int(x.tries),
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
      c2id: str(ev.c2id, 60).replace(/[^A-Za-z0-9-]/g, ""),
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

  if (parts[0] !== "v1") throw new HttpError(404, "Not found.");

  if (m === "GET" && parts[1] === "health") return json({ ok: true });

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
        title: str(b.title, 100), sub: str(b.sub, 120), date: str(b.date, 20), c2id: str(b.id, 60),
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
    if (m === "POST" && parts.length === 5 && parts[4] === "status") {
      const b = await readBody(request, 1024);
      if (!["live", "final", "hidden"].includes(b.status)) throw new HttpError(400, "status must be live, final or hidden.");
      return json(await updateMeta(env, parts[3], { status: b.status }));
    }
    throw new HttpError(404, "Not found.");
  }

  // Publisher: who am I?
  if (m === "GET" && parts[1] === "whoami") {
    const rec = await eventFromKey(request, env);
    const meta = (await getJson(env, `events/${rec.code}/meta.json`)) || {};
    const sched = await env.DATA.get(`events/${rec.code}/schedule.json`);
    return json({ code: rec.code, title: meta.title || "", status: meta.status || "live", schedule: !!sched });
  }

  // Publisher uploads
  if (parts[1] === "events" && parts.length === 4 && m === "PUT") {
    const code = parts[2];
    const rec = await eventFromKey(request, env);
    if (rec.code !== code) throw new HttpError(403, `This key is for event ${rec.code}, not ${code}.`);
    const kind = parts[3];
    if (kind === "schedule") {
      const s = cleanSchedule(await readBody(request, LIMITS.schedule), code);
      await put(env, `events/${code}/schedule.json`, s, CACHE.schedule);
      await updateMeta(env, code, { title: s.event.title, sub: s.event.sub, date: s.event.iso || undefined, c2id: s.event.c2id || undefined, fields: s.fields.length });
      return json({ ok: true, matches: s.raw.split("|").length });
    }
    if (kind === "data") {
      const d = cleanData(await readBody(request, LIMITS.data));
      const meta = (await getJson(env, `events/${code}/meta.json`)) || {};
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
        if (d.final) await updateMeta(env, code, { status: "final" });
      }
      return json({ ok: true, changed: !same });
    }
    if (kind === "fields") {
      const f = cleanFields(await readBody(request, LIMITS.fields));
      await put(env, `events/${code}/live/fields.json`, f, CACHE.fields); // its "updated" doubles as the heartbeat
      return json({ ok: true });
    }
    throw new HttpError(404, "Unknown upload type.");
  }

  throw new HttpError(404, "Not found.");
}

export { cleanData, cleanSchedule, cleanFields };
