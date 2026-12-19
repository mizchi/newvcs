// Who may read a repository and who may write to it, against a running server
// (`pnpm dev`, then `NV_SERVER=http://localhost:PORT node test/keys.ts`).
//
// mizchi/newvcs#29: the server took anything from anyone who could reach it. A request bears a
// key now. The server's own key makes the keys of a repository; a key reads, or reads and
// writes, the repository it was made for and nothing else.

import assert from "node:assert/strict";
import { blobIdOf, encode, type Commit } from "../src/commit.ts";
import { admin, bare } from "./key.ts";
import { rawRequest } from "./raw.ts";

const server = process.env.NV_SERVER ?? "http://localhost:8799";
const stamp = Date.now();
const [a, b] = [`t/keys-a-${stamp}`, `t/keys-b-${stamp}`];
const text = (s: string) => new TextEncoder().encode(s);
const u32 = (n: number) => new Uint8Array(new Uint32Array([n]).buffer);
const frame = (...parts: Uint8Array[]) => {
  const all = parts.flatMap((p) => [u32(p.length), p]);
  const out = new Uint8Array(all.reduce((n, p) => n + p.length, 0));
  all.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
};
const rest = text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nm\n");
const first = (content: Uint8Array) => frame(encode({ parents: [], rest, changes: [{ path: text("a.txt"), entry: { mode: 0o100644, id: blobIdOf(content) } }] } satisfies Commit), content);
const said = async (response: Response) => ((await response.json()) as { error?: string }).error ?? "";
const grant = async (repo: string, label: string, may: string, more = "") =>
  (await (await fetch(`${server}/${repo}/keys/${label}?may=${may}${more}`, { method: "POST" })).json()) as { label: string; may: string; key: string; hash: string };

// ------------------------------------------------------------ nobody, and a key of nothing
{
  const none = await bare(`${server}/${a}/refs/main`);
  assert.equal(none.status, 401);
  assert.equal(none.headers.get("www-authenticate"), "Bearer");
  for (const [what, init] of [
    ["a push", { method: "POST", body: first(text("x\n")) }],
    ["an upload", { method: "PUT", body: text("x\n") }],
    ["a key asked for", { method: "POST" }],
  ] as const) {
    const at = what === "a push" ? "push/main" : what === "an upload" ? `objects/${"0".repeat(64)}` : "keys/me?may=write";
    assert.equal((await bare(`${server}/${a}/${at}`, init)).status, 401, what);
  }
  const unknown = await bare(`${server}/${a}/refs/main`, { key: "nv_" + "0".repeat(64) });
  assert.equal(unknown.status, 403);
  assert.match(await said(unknown), /opens nothing/);
  // A key is one word; anything else is no key at all.
  for (const header of ["Basic abc", "Bearer", "Bearer a b", `bearer ${admin}`, `Bearer ${admin} x`]) {
    // Named without the key: run against a deployment, a failure here would print it.
    const named = header.replace(admin, "<the server's key>");
    assert.equal((await bare(`${server}/${a}/refs/main`, { headers: { authorization: header } })).status, 401, named);
  }
  // Nothing was written by any of them.
  assert.equal((await fetch(`${server}/${a}/refs/main`)).status, 404);
}

// ------------------------------------------------------------------ reading and writing
const reader = await grant(a, "reader", "read");
const writer = await grant(a, "writer", "write");
{
  assert.match(reader.key, /^nv_[0-9a-f]{64}$/);
  assert.notEqual(reader.key, writer.key);
  const refused = await bare(`${server}/${a}/push/main`, { method: "POST", body: first(text("x\n")), key: reader.key });
  assert.equal(refused.status, 403);
  assert.match(await said(refused), /may read .* and not write/);
  assert.equal((await bare(`${server}/${a}/refs/main`, { key: reader.key })).status, 404, "refused, and nothing landed");
  const upload = text("large\n");
  const id = Array.from(blobIdOf(upload), (byte) => byte.toString(16).padStart(2, "0")).join("");
  assert.equal((await bare(`${server}/${a}/objects/${id}`, { method: "PUT", body: upload, key: reader.key })).status, 403);

  const landed = await bare(`${server}/${a}/push/main`, { method: "POST", body: first(text("x\n")), key: writer.key });
  assert.equal(landed.status, 200);
  for (const key of [reader.key, writer.key]) {
    assert.equal((await bare(`${server}/${a}/refs/main`, { key })).status, 200);
    assert.equal((await bare(`${server}/${a}/since/main?after=-1`, { key })).status, 200);
    assert.equal((await bare(`${server}/${a}/fetch/objects`, { method: "POST", body: "", key })).status, 200);
  }
  assert.equal((await bare(`${server}/${a}/objects/${id}`, { method: "PUT", body: upload, key: writer.key })).status, 204);
  assert.equal((await bare(`${server}/${a}/objects/${id}`, { key: reader.key })).status, 200);
}

// ------------------------------------------------------- a key is of one repository
{
  for (const key of [reader.key, writer.key]) {
    const elsewhere = await bare(`${server}/${b}/refs/main`, { key });
    assert.equal(elsewhere.status, 403);
    assert.equal((await bare(`${server}/${b}/push/main`, { method: "POST", body: first(text("y\n")), key })).status, 403);
  }
}

// ------------------------------------------------------------- keys are the server's to make
{
  for (const key of [reader.key, writer.key]) {
    assert.equal((await bare(`${server}/${a}/keys/all`, { key })).status, 403);
    assert.equal((await bare(`${server}/${a}/keys/mine?may=write`, { method: "POST", key })).status, 403);
    assert.equal((await bare(`${server}/${a}/keys/reader`, { method: "DELETE", key })).status, 403);
  }
  const listed = (await (await fetch(`${server}/${a}/keys/all`)).json()) as { label: string; may: string; hash: string }[];
  assert.deepEqual(listed.map((k) => [k.label, k.may]), [["reader", "read"], ["writer", "write"]]);
  // The list has no key in it: what is kept is a hash.
  assert.ok(!JSON.stringify(listed).includes(reader.key.slice(3)) && !JSON.stringify(listed).includes(writer.key.slice(3)));
  for (const label of ["", "a/b", "-a", "a b", "x".repeat(65), "all"]) {
    const made = await fetch(`${server}/${a}/keys/${encodeURIComponent(label)}?may=read`, { method: "POST" });
    assert.ok(made.status === 400 || made.status === 404, `a label ${JSON.stringify(label)}: ${made.status}`);
  }
  assert.equal((await fetch(`${server}/${a}/keys/other?may=admin`, { method: "POST" })).status, 400);
  assert.equal((await fetch(`${server}/${a}/keys/other?may=read&hash=abc`, { method: "POST" })).status, 400);
}

// ----------------------------------------------- the same key, in a second repository
{
  // Its hash is what the server has of it, and that is what is granted again.
  const again = await grant(b, "reader-of-a", "write", `&hash=${reader.hash}`);
  assert.equal(again.key, undefined, "the key is said once, by whoever made it");
  assert.equal((await bare(`${server}/${b}/push/main`, { method: "POST", body: first(text("y\n")), key: reader.key })).status, 200);
  assert.equal((await bare(`${server}/${a}/push/main?after=0`, { method: "POST", body: first(text("z\n")), key: reader.key })).status, 403, "and it is still a reader of the first");
}

// ------------------------------------------- taking contents over from another repository
{
  // `adopt?from=` hands a repository what another one holds, by id: only to a key that may read the other.
  const c = `t/keys-c-${stamp}`;
  const onlyC = await grant(c, "writer", "write");
  const held = text("x\n");
  const u = (n: number) => new Uint8Array(new Uint32Array([n]).buffer);
  const name = text("a.txt");
  // A tree of one file: mode, name and id, as `tree.ts` reads it.
  const tree = new Uint8Array([...u(0o100644), ...u(name.length), ...name, ...blobIdOf(held)]);
  const taken = await bare(`${server}/${c}/adopt/trees?from=/${a}`, { method: "POST", body: frame(tree), key: onlyC.key });
  assert.equal(taken.status, 403);
  assert.match(await said(taken), /may not read/);
  const both = await grant(a, "c-reads-a", "read", `&hash=${onlyC.hash}`);
  assert.equal(both.may, "read");
  const now = await bare(`${server}/${c}/adopt/trees?from=/${a}`, { method: "POST", body: frame(tree), key: onlyC.key });
  assert.notEqual(now.status, 403, await now.clone().text());
  // A source spelled any other way than `/<owner>/<repo>` is not taken for no source at all
  // (review of the keys: `rv/theirs`, `//rv/theirs` and `/rv/theirs/` went past the check as
  // if nothing had been named, and were answered 200).
  const other = await grant(c, "other", "write");
  for (const from of [a, `//${a}`, `/${a}/`, `/t/../${a}`, "", "/"]) {
    const odd = await bare(`${server}/${c}/adopt/trees?from=${encodeURIComponent(from)}`, { method: "POST", body: frame(tree), key: other.key });
    assert.equal(odd.status, 400, `from=${from}: ${await odd.clone().text()}`);
    assert.match(await said(odd), /from/);
  }
}

// ------------------------------------------- one key under one label (twenty-second round)
{
  // A key granted again under a second label took the first label's place: the first was gone
  // from the list, could not be taken back, and the key it named still opened the repository.
  const d = `t/keys-d-${stamp}`;
  const ann = await grant(d, "ann", "write");
  const twice = await fetch(`${server}/${d}/keys/ann-mirror?may=read&hash=${ann.hash}`, { method: "POST" });
  assert.equal(twice.status, 409, await twice.clone().text());
  assert.match(await said(twice), /ann/);
  const listed = (await (await fetch(`${server}/${d}/keys/all`)).json()) as { label: string; may: string }[];
  assert.deepEqual(listed.map((k) => [k.label, k.may]), [["ann", "write"]]);
  // Granted again under its own label, it is what it is said to be now.
  assert.equal((await grant(d, "ann", "read", `&hash=${ann.hash}`)).may, "read");
  assert.equal((await bare(`${server}/${d}/push/main`, { method: "POST", body: first(text("d\n")), key: ann.key })).status, 403);
  assert.equal((await fetch(`${server}/${d}/keys/ann`, { method: "DELETE" })).status, 204);
  assert.equal((await bare(`${server}/${d}/refs/main`, { key: ann.key })).status, 403, "taken back, it opens nothing");
}

// --------------------------------- reading the source taken back while an adopt's body comes
{
  // `adopt?from=` asked whether the key read the source before the body came, and never again:
  // taken back meanwhile, the key still had the source's contents handed to the target, and read
  // them there (twenty-second round).
  const [src, dst] = [`t/keys-src-${stamp}`, `t/keys-dst-${stamp}`];
  const secret = text(`secret ${stamp}\n`);
  assert.equal((await fetch(`${server}/${src}/push/main`, { method: "POST", body: first(secret) })).status, 200);
  const ann = await grant(src, "ann", "read");
  await grant(dst, "ann", "write", `&hash=${ann.hash}`);
  const id = Array.from(blobIdOf(secret), (byte) => byte.toString(16).padStart(2, "0")).join("");
  const u = (n: number) => new Uint8Array(new Uint32Array([n]).buffer);
  const name = text("taken.txt");
  const body = frame(new Uint8Array([...u(0o100644), ...u(name.length), ...name, ...blobIdOf(secret)]));
  const at = new URL(`${server}/${dst}/adopt/trees?from=/${src}`);
  const [status, answer] = await new Promise<[number, string]>((done, fail) => {
    const req = rawRequest(at, { method: "POST", headers: { authorization: `Bearer ${ann.key}`, "transfer-encoding": "chunked" } }, (res) => {
      let b = "";
      res.on("data", (d) => (b += d));
      res.on("end", () => done([res.statusCode!, b]));
    });
    req.on("error", fail);
    req.write(body.subarray(0, 4));
    setTimeout(async () => {
      assert.equal((await fetch(`${server}/${src}/keys/ann`, { method: "DELETE" })).status, 204);
      req.end(body.subarray(4));
    }, 500);
  });
  assert.equal(status, 403, answer);
  assert.equal((await bare(`${server}/${dst}/objects/${id}`, { key: ann.key })).status, 404, "nothing of the source reached the target");
}

// ------------------------------------------------------------- taken back, and made anew
{
  assert.equal((await fetch(`${server}/${a}/keys/writer`, { method: "DELETE" })).status, 204);
  assert.equal((await fetch(`${server}/${a}/keys/writer`, { method: "DELETE" })).status, 404);
  assert.equal((await bare(`${server}/${a}/refs/main`, { key: writer.key })).status, 403);
  const anew = await grant(a, "reader", "read");
  assert.notEqual(anew.key, reader.key);
  assert.equal((await bare(`${server}/${a}/refs/main`, { key: reader.key })).status, 403, "the label's old key opens nothing");
  assert.equal((await bare(`${server}/${a}/refs/main`, { key: anew.key })).status, 200);
}
console.log("ok");
