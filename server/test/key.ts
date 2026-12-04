// The key the tests bear: the server's own, as `.dev.vars` gives it to `pnpm dev` (NV_TOKEN says
// another). Imported for what it does: every `fetch` that names no key of its own bears this one.

export const admin = process.env.NV_TOKEN ?? "local-dev-key-not-a-secret";
const plain = globalThis.fetch;
/// A request with exactly the key given, or with none at all.
export const bare = (input: string, init: RequestInit & { key?: string } = {}) =>
  plain(input, { ...init, headers: { ...(init.headers as Record<string, string> | undefined), ...(init.key === undefined ? {} : { authorization: `Bearer ${init.key}` }) } });
globalThis.fetch = ((input: string | URL | Request, init: RequestInit = {}) => {
  const headers = new Headers(init.headers);
  if (!headers.has("authorization")) headers.set("authorization", `Bearer ${admin}`);
  return plain(input, { ...init, headers });
}) as typeof fetch;
