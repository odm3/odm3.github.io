// Cloudflare Pages Function: the publisher API (normally api.blackmathnerd.app) on the results site's own
// address, at /api/v1/... . Venue networks whose web filters block blackmathnerd.app (e.g. a school
// district's) often still allow *.pages.dev; the publisher app falls back to this address by itself.
// Everything is passed through unchanged; the Worker does all checks.
const UPSTREAM = "https://dmvrise-api.odm3productions.workers.dev/";
const PASS = ["Authorization", "Content-Type", "Accept", "X-C2-Claim", "X-C2-Release"];

export async function onRequest({ request, params }) {
  const path = [].concat(params.path || []).join("/");
  if (!/^v1\/[A-Za-z0-9._\/-]*$/.test(path) || path.includes("..")) return new Response("Not found", { status: 404 });
  const url = new URL(request.url);
  const h = new Headers();
  for (const k of PASS) {
    const v = request.headers.get(k);
    if (v) h.set(k, v);
  }
  const hasBody = !["GET", "HEAD"].includes(request.method);
  const r = await fetch(UPSTREAM + path + url.search, { method: request.method, headers: h, body: hasBody ? await request.arrayBuffer() : undefined });
  return new Response(r.body, { status: r.status, headers: { "Content-Type": r.headers.get("Content-Type") || "application/json", "Cache-Control": "no-store" } });
}
