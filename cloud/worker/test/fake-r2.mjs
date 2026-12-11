// In-memory stand-in for an R2 bucket binding: just the calls the Worker uses.
export class FakeR2 {
  constructor() { this.objects = new Map(); this.writes = 0; }
  async put(key, value, opts = {}) {
    this.writes++;
    this.objects.set(key, { body: String(value), httpMetadata: opts.httpMetadata || {} });
  }
  async get(key) {
    const o = this.objects.get(key);
    if (!o) return null;
    return { httpMetadata: o.httpMetadata, text: async () => o.body, json: async () => JSON.parse(o.body) };
  }
  async list({ prefix = "", delimiter, cursor } = {}) {
    const keys = [...this.objects.keys()].filter((k) => k.startsWith(prefix)).sort();
    if (!delimiter) return { objects: keys.map((key) => ({ key })), truncated: false, delimitedPrefixes: [] };
    const prefixes = new Set(), objects = [];
    for (const k of keys) {
      const rest = k.slice(prefix.length), i = rest.indexOf(delimiter);
      if (i >= 0) prefixes.add(prefix + rest.slice(0, i + 1)); else objects.push({ key: k });
    }
    return { objects, delimitedPrefixes: [...prefixes], truncated: false };
  }
  async delete(key) { this.objects.delete(key); }
  read(key) { const o = this.objects.get(key); return o ? JSON.parse(o.body) : undefined; }
}
