// Run: node --test cloud/worker/test/
import { test } from "node:test";
import assert from "node:assert/strict";
import worker from "../src/index.js";
import { FakeR2 } from "./fake-r2.mjs";

const ADMIN = "admin-secret-for-tests-only-0123456789";
const env = () => ({ DATA: new FakeR2(), ADMIN_TOKEN: ADMIN });

async function call(e, method, path, { token, body } = {}) {
  const headers = {};
  if (token) headers.Authorization = `Bearer ${token}`;
  if (body !== undefined) headers["Content-Type"] = "application/json";
  const res = await worker.fetch(new Request("https://api.example" + path, {
    method, headers, body: body === undefined ? undefined : JSON.stringify(body),
  }), e);
  return { status: res.status, body: await res.json() };
}

async function newEvent(e, code = "ACH20269967") {
  const r = await call(e, "POST", "/v1/admin/events", { token: ADMIN, body: { code, title: "Route 1 Rumble", date: "2026-12-06" } });
  assert.equal(r.status, 201);
  return r.body.key;
}

const SCHEDULE = {
  event: { title: "Route 1 Rumble", sub: "December Conference Event", date: "Sunday, Dec 6", sku: "ACH20269967", iso: "2026-12-06" },
  fields: ["Potomac", "Rumble"],
  raw: "P1,10:00AM,0,1575V,20164Z,6479S,6634G|P2,10:04AM,1,2072V,23301Y,1231A,23301W",
};
const DATA = {
  updated: "2026-12-06T15:40:00+00:00",
  scores: { P1: { r: 5, b: 0, u: "2026-12-06T15:33:39+00:00" } },
  alliance: [{ rank: 1, team: "1575T", w: 6, l: 0, t: 0, avg: 70, n: 6 }],
  solo: [], elims: [],
  teams: { "1575T": { name: "T", org: "School", city: "Woodbridge, Virginia", grade: "Middle", coachEmail: "x@y.z" } },
  awards: [{ name: "Excellence", category: "Judged", teams: ["1575T"] }],
};

test("health needs no auth", async () => {
  assert.deepEqual((await call(env(), "GET", "/v1/health")).body, { ok: true, adminTokenSet: true });
});

test("admin routes reject a missing or wrong token", async () => {
  const e = env();
  assert.equal((await call(e, "POST", "/v1/admin/events", { body: { code: "ABC123" } })).status, 401);
  assert.equal((await call(e, "POST", "/v1/admin/events", { token: "nope", body: { code: "ABC123" } })).status, 401);
  assert.equal((await call({ DATA: new FakeR2() }, "POST", "/v1/admin/events", { token: "", body: { code: "ABC123" } })).status, 503);
  assert.equal((await call({ DATA: new FakeR2(), ADMIN_TOKEN: ADMIN + "\n" }, "GET", "/v1/admin/overview", { token: ADMIN })).status, 200);
});

test("creating an event issues a key, stores only its hash, and lists the event", async () => {
  const e = env();
  const key = await newEvent(e);
  assert.match(key, /^evk_[0-9a-f]{64}$/);
  const stored = [...e.DATA.objects.keys()];
  assert.ok(stored.some((k) => k.startsWith("keys/")));
  assert.ok(!stored.some((k) => k.includes(key)), "raw key must never be stored");
  assert.ok(!JSON.stringify([...e.DATA.objects.values()]).includes(key));
  const idx = e.DATA.read("events/index.json");
  assert.equal(idx[0].code, "ACH20269967");
  assert.equal(idx[0].source, "cloud");
  assert.equal((await call(e, "GET", "/v1/whoami", { token: key })).body.code, "ACH20269967");
});

test("bad event codes are refused", async () => {
  for (const code of ["", "a", "../x", "has space", "x".repeat(41)]) {
    assert.equal((await call(env(), "POST", "/v1/admin/events", { token: ADMIN, body: { code } })).status, 400, code);
  }
});

test("a key can only write its own event", async () => {
  const e = env();
  const k1 = await newEvent(e, "ACH1");
  await newEvent(e, "ACH2");
  const r = await call(e, "PUT", "/v1/events/ACH2/data", { token: k1, body: DATA });
  assert.equal(r.status, 403);
  assert.equal(e.DATA.read("events/ACH2/live/data.json"), undefined);
});

test("schedule upload is validated and updates the registry", async () => {
  const e = env();
  const key = await newEvent(e);
  const r = await call(e, "PUT", "/v1/events/ACH20269967/schedule", { token: key, body: SCHEDULE });
  assert.equal(r.status, 200);
  assert.equal(r.body.matches, 2);
  assert.equal(e.DATA.read("events/ACH20269967/schedule.json").event.code, "ACH20269967");
  assert.equal(e.DATA.read("events/ACH20269967/meta.json").fields, 2);
  const bad = await call(e, "PUT", "/v1/events/ACH20269967/schedule", { token: key, body: { ...SCHEDULE, raw: "<script>" } });
  assert.equal(bad.status, 400);
});

test("data is sanitized: no coach data, no awards until final", async () => {
  const e = env();
  const key = await newEvent(e);
  await call(e, "PUT", "/v1/events/ACH20269967/data", { token: key, body: { ...DATA, extra: "secret" } });
  const live = e.DATA.read("events/ACH20269967/live/data.json");
  assert.equal(live.teams["1575T"].coachEmail, undefined);
  assert.equal(live.extra, undefined);
  assert.equal(live.awards, undefined);
  assert.equal(live.final, undefined);
  assert.equal(e.DATA.objects.get("events/ACH20269967/live/data.json").httpMetadata.cacheControl, "public, max-age=15");

  await call(e, "PUT", "/v1/events/ACH20269967/data", { token: key, body: { ...DATA, final: true } });
  const fin = e.DATA.read("events/ACH20269967/live/data.json");
  assert.equal(fin.awards[0].name, "Excellence");
  assert.equal(e.DATA.read("events/index.json")[0].status, "final");
});

test("unchanged data isn't rewritten; changes go to history", async () => {
  const e = env();
  const key = await newEvent(e);
  const a = await call(e, "PUT", "/v1/events/ACH20269967/data", { token: key, body: DATA });
  const writes = e.DATA.writes;
  const b = await call(e, "PUT", "/v1/events/ACH20269967/data", { token: key, body: { ...DATA, updated: "later" } });
  assert.equal(a.body.changed, true);
  assert.equal(b.body.changed, false);
  assert.equal(e.DATA.writes, writes);
  const hist = [...e.DATA.objects.keys()].filter((k) => k.includes("/history/"));
  assert.equal(hist.length, 1);
});

test("fields upload is sanitized", async () => {
  const e = env();
  const key = await newEvent(e);
  await call(e, "PUT", "/v1/events/ACH20269967/fields", {
    token: key, body: { fields: [{ field: "Potomac", match: "Q4", state: "hacked", left: 12345.6 }] },
  });
  const f = e.DATA.read("events/ACH20269967/live/fields.json");
  assert.equal(f.fields[0].state, "empty");
  assert.equal(f.fields[0].left, 12345);
});

test("revoked keys stop working; data stays", async () => {
  const e = env();
  const key = await newEvent(e);
  await call(e, "PUT", "/v1/events/ACH20269967/data", { token: key, body: DATA });
  assert.equal((await call(e, "POST", "/v1/admin/events/ACH20269967/revoke", { token: ADMIN, body: { key } })).status, 200);
  assert.equal((await call(e, "PUT", "/v1/events/ACH20269967/data", { token: key, body: DATA })).status, 401);
  assert.ok(e.DATA.read("events/ACH20269967/live/data.json"));
});

test("oversized and non-JSON bodies are refused", async () => {
  const e = env();
  const key = await newEvent(e);
  const big = { fields: [], updated: "x".repeat(20000) };
  assert.equal((await call(e, "PUT", "/v1/events/ACH20269967/fields", { token: key, body: big })).status, 413);
  const res = await worker.fetch(new Request("https://api.example/v1/events/ACH20269967/data", {
    method: "PUT", headers: { Authorization: `Bearer ${key}` }, body: "not json",
  }), e);
  assert.equal(res.status, 400);
});

test("admin can hide an event from the list", async () => {
  const e = env();
  await newEvent(e);
  await call(e, "POST", "/v1/admin/events/ACH20269967/status", { token: ADMIN, body: { status: "hidden" } });
  assert.equal(e.DATA.read("events/index.json")[0].status, "hidden");
});

test("final results can't be overwritten by a live publisher unless reopened", async () => {
  const e = env();
  const key = await newEvent(e);
  await call(e, "PUT", "/v1/events/ACH20269967/data", { token: key, body: { ...DATA, final: true } });
  const r = await call(e, "PUT", "/v1/events/ACH20269967/data", { token: key, body: DATA });
  assert.equal(r.status, 409);
  assert.equal(e.DATA.read("events/ACH20269967/live/data.json").final, true);
  const who = await call(e, "GET", "/v1/whoami", { token: key });
  assert.equal(who.body.status, "final");
  const re = await call(e, "PUT", "/v1/events/ACH20269967/data?reopen=1", { token: key, body: DATA });
  assert.equal(re.status, 200);
  assert.equal(e.DATA.read("events/ACH20269967/live/data.json").final, undefined);
  assert.equal(e.DATA.read("events/index.json")[0].status, "live");
});

async function registerMachine(e, name = "Oscar MacBook") {
  const s = await call(e, "POST", "/v1/devices/start", { body: { name } });
  assert.equal(s.status, 201);
  assert.match(s.body.token, /^dvk_[0-9a-f]{64}$/);
  assert.match(s.body.code, /^[A-Z2-9]{3}-[A-Z2-9]{3}$/);
  return s.body;
}

test("a machine can't publish until approved, then publishes any event", async () => {
  const e = env();
  const { token, code } = await registerMachine(e);
  assert.deepEqual((await call(e, "GET", "/v1/whoami", { token })).body, { kind: "device", pending: true });
  assert.equal((await call(e, "PUT", "/v1/events/ACH1/data", { token, body: DATA })).status, 403);
  const ov = await call(e, "GET", "/v1/admin/overview", { token: ADMIN });
  assert.equal(ov.body.pending[0].code, code);
  assert.ok(!JSON.stringify(ov.body).includes(token));
  assert.equal((await call(e, "POST", "/v1/admin/devices/approve", { token: ADMIN, body: { code: code.toLowerCase().replace("-", "") } })).status, 200);
  assert.equal((await call(e, "GET", "/v1/whoami", { token })).body.name, "Oscar MacBook");
  const st = await call(e, "GET", "/v1/events/ACH20270001/status", { token });
  assert.equal(st.body.status, "new");
  assert.equal(st.body.schedule, false);
  assert.equal((await call(e, "PUT", "/v1/events/ACH20270001/data", { token, body: DATA })).status, 200);
  assert.equal((await call(e, "PUT", "/v1/events/ACH20270002/schedule", { token, body: SCHEDULE })).status, 200);
  const idx = e.DATA.read("events/index.json").map((x) => x.code).sort();
  assert.deepEqual(idx, ["ACH20270001", "ACH20270002"]);
  assert.equal(e.DATA.read("events/ACH20270002/meta.json").publisher, "Oscar MacBook");
  const dev = (await call(e, "GET", "/v1/admin/overview", { token: ADMIN })).body.devices[0];
  assert.equal(dev.lastEvent, "ACH20270002");
  assert.equal((await call(e, "PUT", "/v1/events/bad code/data", { token, body: DATA })).status, 400);
});

test("wrong approval codes and revoked machines are refused", async () => {
  const e = env();
  const { token, code } = await registerMachine(e);
  assert.equal((await call(e, "POST", "/v1/admin/devices/approve", { token: ADMIN, body: { code: "ZZZ-ZZZ" } })).status, 404);
  assert.equal((await call(e, "POST", "/v1/admin/devices/approve", { body: { code } })).status, 401);
  const rec = (await call(e, "POST", "/v1/admin/devices/approve", { token: ADMIN, body: { code } })).body;
  assert.equal((await call(e, "POST", "/v1/admin/devices/approve", { token: ADMIN, body: { code } })).status, 404);
  assert.equal((await call(e, "POST", `/v1/admin/devices/${rec.id}/revoke`, { token: ADMIN })).status, 200);
  assert.equal((await call(e, "PUT", "/v1/events/ACH1/data", { token, body: DATA })).status, 401);
  assert.equal((await call(e, "GET", "/v1/whoami", { token: "dvk_" + "0".repeat(64) })).status, 401);
});

test("admin flags reach the publisher and clear when acted on", async () => {
  const e = env();
  const { token, code } = await registerMachine(e);
  await call(e, "POST", "/v1/admin/devices/approve", { token: ADMIN, body: { code } });
  await call(e, "PUT", "/v1/events/ACH9/schedule", { token, body: SCHEDULE });
  await call(e, "PUT", "/v1/events/ACH9/data", { token, body: DATA });
  await call(e, "POST", "/v1/admin/events/ACH9/flags", { token: ADMIN, body: { republish: true, publishFinal: true } });
  let st = (await call(e, "GET", "/v1/events/ACH9/status", { token })).body;
  assert.equal(st.republish, true);
  assert.equal(st.publishFinal, true);
  await call(e, "PUT", "/v1/events/ACH9/schedule", { token, body: SCHEDULE });
  await call(e, "PUT", "/v1/events/ACH9/data", { token, body: { ...DATA, final: true } });
  st = (await call(e, "GET", "/v1/events/ACH9/status", { token })).body;
  assert.deepEqual([st.republish, st.publishFinal, st.status], [false, false, "final"]);
  assert.equal((await call(e, "POST", "/v1/admin/events/NOPE/flags", { token: ADMIN, body: { republish: true } })).status, 404);
});

test("event keys still can't read another event's status", async () => {
  const e = env();
  const key = await newEvent(e, "ACH1");
  assert.equal((await call(e, "GET", "/v1/events/ACH2/status", { token: key })).status, 403);
  assert.equal((await call(e, "GET", "/v1/events/ACH1/status", { token: key })).body.known, true);
});

test("the admin page is served with a strict policy", async () => {
  const res = await worker.fetch(new Request("https://api.example/admin"), env());
  assert.equal(res.status, 200);
  assert.match(res.headers.get("Content-Security-Policy"), /default-src 'none'/);
  assert.match(await res.text(), /Results admin/);
});
