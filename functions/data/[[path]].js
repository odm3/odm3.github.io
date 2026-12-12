// Cloudflare Pages Function: serves the event data (normally at data.blackmathnerd.app) from the site's own
// address, at /data/events/... . School and venue web filters that block blackmathnerd.app can still allow
// the *.pages.dev sites, which then need no other domain. Read-only; only events/*.json is passed through.
const UPSTREAM = "https://data.blackmathnerd.app/";

export async function onRequest({ request, params }) {
  if (request.method !== "GET" && request.method !== "HEAD") return new Response("Method not allowed", { status: 405 });
  const path = [].concat(params.path || []).join("/");
  if (!/^events\/[A-Za-z0-9._\/-]+\.json$/.test(path) || path.includes("..")) {
    return new Response("Not found", { status: 404 });
  }
  const fwd = new Headers();
  const inm = request.headers.get("If-None-Match");
  if (inm) fwd.set("If-None-Match", inm);
  const r = await fetch(UPSTREAM + path, { method: request.method, headers: fwd });
  const h = new Headers({ "Content-Type": "application/json", "Access-Control-Allow-Origin": "*" });
  for (const k of ["Cache-Control", "ETag", "Last-Modified"]) {
    const v = r.headers.get(k);
    if (v) h.set(k, v);
  }
  if (!r.ok && r.status !== 304) h.set("Cache-Control", "no-store");
  return new Response(r.status === 304 || request.method === "HEAD" ? null : r.body, { status: r.status, headers: h });
}
