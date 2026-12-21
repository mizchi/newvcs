// What the Worker refuses, and what it answers when it cannot answer, on the node stand-in of a
// Durable Object (`test/durable.ts`).
//
// Thirty-first round: a write to the bucket that failed was answered `400 put: Unspecified error
// (0)`, a refusal, where nothing was refused; a push refused for what it named had written its
// contents to the bucket first; a parameter no operation takes was passed over; and one push of
// distinct directories 500 deep held its repository for as long as it took to spell them all.

import assert from "node:assert/strict";
import { test } from "node:test";
import { blobIdOf, encode, idOf, type Commit } from "../src/commit.ts";
import { bucket, registerWorkerd, storage, stub } from "./durable.ts";

registerWorkerd();
const { Repo } = await import("../src/repo.ts");
const worker = (await import("../src/index.ts")).default;

const KEY = "refusals-test-key-not-a-secret";
const objects = new Map<string, object>();
/// A bucket that fails every call while `failing` is set, as R2 does when it cannot take a write.
const kept = bucket();
const failing = { now: false };
const flaky = new Proxy(kept, {
  get(target, key) {
    const value = Reflect.get(target, key);
    if (typeof value !== "function") return value;
    return (...args: unknown[]) => {
      if (failing.now) return Promise.reject(new Error(`${String(key)}: Unspecified error (0)`));
      return (value as (...a: unknown[]) => unknown).apply(target, args);
    };
  },
});
const env = {
  NV_ADMIN: KEY,
  OBJECTS: flaky,
  REPO: {
    idFromName: (name: string) => name,
    get(name: string) {
      let held = objects.get(name);
      if (!held) {
        held = stub(new Repo({ storage: storage() } as never, {} as never));
        objects.set(name, held);
      }
      return held;
    },
  },
};

const text = (s: string) => new TextEncoder().encode(s);
const hexOf = (bytes: Uint8Array) => Buffer.from(bytes).toString("hex");
const u32 = (n: number) => new Uint8Array(new Uint32Array([n]).buffer);
const joined = (parts: Uint8Array[]) => {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
};
const frame = (parts: Uint8Array[]) => joined(parts.flatMap((p) => [u32(p.length), p]));
let n = 0;
let repos = 0;
const fresh = () => `t/refusals-${++repos}`;
type Entry = { mode: number; id: Uint8Array } | null;
/// A commit of `changes` (a path and its entry, or null to remove it) on `parent`.
function commit(parent: Uint8Array | null, changes: [string, Entry][]): Uint8Array {
  n += 1;
  const rest = text(`author t <t@example.com> ${n} +0000\ncommitter t <t@example.com> ${n} +0000\n\nm${n}\n`);
  const list: Commit["changes"] = changes.map(([path, entry]) => ({ path: text(path), entry }));
  return encode({ parents: parent ? [parent] : [], rest, changes: list });
}
const file = (body: string): Entry => ({ mode: 0o100644, id: blobIdOf(text(body)) });
const call = (path: string, init: RequestInit = {}, headers: [string, string][] = [["authorization", `Bearer ${KEY}`]]) =>
  worker.fetch(new Request(`http://server/${path}`, { ...init, headers: new Headers(headers) }) as never, env as never) as Promise<Response>;
type Answer = { status?: string; error?: string; commit?: string };
/// Push `commits` to `ref`, with the texts they name.
async function push(repo: string, ref: string, commits: Uint8Array[], bodies: string[], query = ""): Promise<{ status: number; answer: Answer; retry: string | null }> {
  const parts = [...commits, ...bodies.map((b) => joined([Uint8Array.of(0), text(b)]))];
  const response = await call(`${repo}/push/${ref}?commits=${commits.length}&z=1${query}`, { method: "POST", body: frame(parts) });
  return { status: response.status, answer: (await response.json()) as Answer, retry: response.headers.get("retry-after") };
}
/// Write a content by itself, as a client writes a large one.
const putting = (repo: string, body: string, query = "") =>
  call(`${repo}/objects/${hexOf(blobIdOf(text(body)))}${query}`, { method: "PUT", body: text(body) }, [
    ["authorization", `Bearer ${KEY}`],
    ["content-length", String(text(body).length)],
  ]);
const packs = () => [...kept.objects.keys()].filter((k) => k.startsWith("packs/")).length;

test("a push refused for what it names leaves nothing in the bucket", async () => {
  const repo = fresh();
  const first = await push(repo, "main", [commit(null, [["a", file("a\n")]])], ["a\n"]);
  assert.equal(first.status, 200, JSON.stringify(first.answer));
  const before = packs();
  for (const [what, changes, bodies, why] of [
    ["a directory never handed over", [["d", { mode: 0o40000, id: new Uint8Array(32).fill(7) }], ["f", file("f\n")]], ["f\n"], /was not handed/],
    ["a content neither sent nor held", [["f", file("f\n")], ["g", file("never sent\n")]], ["f\n"], /was not sent/],
    ["a link that leads nowhere", [["l", { mode: 0o120000, id: blobIdOf(text("")) }], ["f", file("f\n")]], ["", "f\n"], /leads nowhere/],
  ] as [string, [string, Entry][], string[], RegExp][]) {
    const pushed = await push(repo, "main", [commit(null, changes)], bodies);
    assert.equal(pushed.status, 400, `${what}: ${JSON.stringify(pushed.answer)}`);
    assert.match(pushed.answer.error ?? "", why, what);
    assert.equal(packs(), before, `${what}: refused, and its contents were written to the bucket`);
  }
});

test("a bucket that fails is a server that cannot answer now, not a refusal", async () => {
  const repo = fresh();
  const pushing = () => push(repo, "main", [commit(null, [["a", file("bucket\n")]])], ["bucket\n"]);
  failing.now = true;
  try {
    const pushed = await pushing();
    assert.equal(pushed.status, 503, JSON.stringify(pushed.answer));
    assert.ok(pushed.retry !== null && /^[1-9][0-9]*$/.test(pushed.retry), `no Retry-After: ${pushed.retry}`);
    assert.match(pushed.answer.error ?? "", /storage/);
    const put = await putting(repo, "large\n");
    assert.equal(put.status, 503, await put.text());
    assert.ok(put.headers.get("retry-after"));
  } finally {
    failing.now = false;
  }
  assert.equal((await call(`${repo}/refs/main`)).status, 404, "a push answered 503 moved the ref");
  const again = await pushing();
  assert.equal(again.status, 200, JSON.stringify(again.answer));
  // Read back while it fails: not there to be read now, which is not "no such object".
  failing.now = true;
  try {
    const got = await call(`${repo}/objects/${hexOf(blobIdOf(text("bucket\n")))}`);
    assert.equal(got.status, 503, await got.text());
  } finally {
    failing.now = false;
  }
  assert.equal(await (await call(`${repo}/objects/${hexOf(blobIdOf(text("bucket\n")))}`)).text(), "bucket\n");
});

test("a repository whose storage says to ask again is a server that cannot answer now", async () => {
  // As a Durable Object's errors say it: `retryable`, or `overloaded`.
  for (const mark of ["retryable", "overloaded"]) {
    const resetting = {
      ...env,
      REPO: {
        idFromName: (name: string) => name,
        get: () =>
          new Proxy(
            {},
            { get: () => async () => Promise.reject(Object.assign(new Error("Durable Object storage operation exceeded timeout"), { [mark]: true })) },
          ),
      },
    };
    const response = (await worker.fetch(
      new Request(`http://server/${fresh()}/refs/main`, { headers: { authorization: `Bearer ${KEY}` } }) as never,
      resetting as never,
    )) as Response;
    assert.equal(response.status, 503, `${mark}: ${await response.clone().text()}`);
    assert.ok(response.headers.get("retry-after"), mark);
  }
});

test("a parameter the operation does not take is refused, not passed over", async () => {
  const repo = fresh();
  const pushed = await push(repo, "main", [commit(null, [["a", file("p\n")]])], ["p\n"], "&bogus=1");
  assert.equal(pushed.status, 400, JSON.stringify(pushed.answer));
  assert.match(pushed.answer.error ?? "", /`bogus`/);
  assert.equal((await call(`${repo}/refs/main`)).status, 404);
  const put = await putting(repo, "p\n", "?z=1");
  assert.equal(put.status, 400, await put.text());
  for (const asked of ["refs/main?after=0", "commits/" + "00".repeat(32) + "?z=1", "log/main?inline=5"]) {
    const response = await call(`${repo}/${asked}`);
    assert.equal(response.status, 400, `${asked}: ${await response.text()}`);
  }
  // What each takes is taken.
  assert.equal((await putting(repo, "p\n")).status, 204);
  assert.equal((await push(repo, "main", [commit(null, [["a", file("p\n")]])], [], "&after=-1&stated=0")).status, 200);
  assert.equal((await call(`${repo}/since/main?after=0&inline=0&under=61`)).status, 200);
  assert.equal((await call(`${repo}/log/main?after=0`)).status, 200);
});

test("an operation named past its first part is the one it names, or none", async () => {
  // Sixty-sixth round: `fetch/<anything>` answered as `fetch/objects`, and `adopt/<anything>`
  // adopted as `adopt/trees`, where every other name the server does not know is refused.
  const repo = fresh();
  const id = hexOf(blobIdOf(text("a\n")));
  for (const asked of ["fetch/zzz", "fetch/objects/extra", "fetch/trees/x", "adopt/zzz", "adopt/main", "adopt/trees/x"]) {
    const response = await call(`${repo}/${asked}`, { method: "POST", body: `${id}\n` });
    assert.equal(response.status, 404, `${asked}: ${await response.text()}`);
  }
  assert.equal((await call(`${repo}/fetch/objects`, { method: "POST", body: `${id}\n` })).status, 200);
});

test("a value an operation does not take is refused, and so is a position past the ref's end", async () => {
  // Round 32: `stated=yes` was taken for no statement and `z=2` for none, and `after=4294967297`
  // was taken by a push and a log of a ref at position 1.
  const repo = fresh();
  for (const query of ["&stated=yes", "&stated=", "&z=2"]) {
    const pushed = await call(`${repo}/push/main?commits=1${query}`, { method: "POST", body: frame([commit(null, [["a", file("v\n")]]), joined([Uint8Array.of(0), text("v\n")])]) });
    assert.equal(pushed.status, 400, `${query}: ${await pushed.text()}`);
  }
  assert.equal((await call(`${repo}/fetch/main?z=yes`, { method: "POST", body: "" })).status, 400);
  assert.equal((await call(`${repo}/refs/main`)).status, 404);
  const first = await push(repo, "main", [commit(null, [["a", file("v\n")]])], ["v\n"]);
  assert.equal(first.status, 200, JSON.stringify(first.answer));
  const tip = Uint8Array.from(Buffer.from(first.answer.commit!, "hex"));
  const past = await push(repo, "main", [commit(tip, [["b", file("w\n")]])], ["w\n"], "&after=4294967297");
  assert.equal(past.status, 400, JSON.stringify(past.answer));
  assert.match(past.answer.error ?? "", /past the end/);
  assert.equal((await call(`${repo}/refs/main`)).status, 200);
  assert.equal(((await (await call(`${repo}/refs/main`)).json()) as { seq: number }).seq, 1, "a push past the ref's end moved it");
  for (const asked of ["log/main?after=2", "since/main?after=2", "log/main?after=4294967297"]) {
    const response = await call(`${repo}/${asked}`);
    assert.equal(response.status, 400, `${asked}: ${await response.text()}`);
  }
  // At the end, and before it, as ever.
  for (const asked of ["log/main?after=1", "since/main?after=1", "log/main?after=-1"]) assert.equal((await call(`${repo}/${asked}`)).status, 200, asked);
  assert.equal((await push(repo, "main", [commit(tip, [["b", file("w\n")]])], ["w\n"], "&after=1&stated=0")).status, 200);
});

test("a request bears one key", async () => {
  const response = await call(`${fresh()}/refs/main`, {}, [
    ["authorization", `Bearer ${KEY}`],
    ["authorization", `Bearer ${KEY}`],
  ]);
  assert.equal(response.status, 400, await response.clone().text());
  assert.match(((await response.json()) as Answer).error ?? "", /one key/);
});

test("the directories a push names are bounded, each counted once a commit", async () => {
  const repo = fresh();
  const before = packs();
  // Seventy paths, each in directories of its own 500 deep: 17 MiB of directory paths, in 70 KB.
  const deep = "a/".repeat(500);
  const changes: [string, Entry][] = Array.from({ length: 70 }, (_, i) => [`x${i}/${deep}f`, file("d\n")]);
  const started = performance.now();
  const pushed = await push(repo, "main", [commit(null, changes)], ["d\n"]);
  assert.equal(pushed.status, 413, JSON.stringify(pushed.answer));
  assert.match(pushed.answer.error ?? "", /16 MiB/);
  assert.ok(performance.now() - started < 2_000, `refused after ${performance.now() - started} ms`);
  assert.equal(packs(), before);
  // The same paths in one directory chain they share are a directory each, counted once.
  const shared: [string, Entry][] = Array.from({ length: 70 }, (_, i) => [`${deep}f${i}`, file("d\n")]);
  assert.equal((await push(repo, "main", [commit(null, shared)], ["d\n"])).status, 200);
});

test("a content written by itself is stored once, and never where its bytes are not its id", async () => {
  // Thirty-second round: a write whose bytes did not hash to its id was written whole, under a
  // name of its own, and then deleted; one that did was written twice, there and under its id.
  const writes: string[] = [];
  const put = kept.put;
  kept.put = async (key: string, value: Parameters<typeof put>[1]) => {
    const done = await put(key, value);
    writes.push(key);
    return done;
  };
  try {
    const repo = fresh();
    const body = "large\n".repeat(50_000);
    const id = hexOf(blobIdOf(text(body)));
    const other = id.replace(/^./, (c) => (c === "0" ? "1" : "0"));
    const wrong = await call(`${repo}/objects/${other}`, { method: "PUT", body: text(body) }, [
      ["authorization", `Bearer ${KEY}`],
      ["content-length", String(text(body).length)],
    ]);
    assert.equal(wrong.status, 400, await wrong.text());
    assert.deepEqual(writes, [], "bytes that are not their id were stored");
    assert.ok([...kept.objects.keys()].every((k) => !k.startsWith("uploads/") && k !== `objects/${other}`), "an upload was left behind");
    assert.equal((await putting(repo, body)).status, 204);
    assert.deepEqual(writes, [`objects/${id}`], "written once, under its id");
    assert.equal(await (await call(`${repo}/objects/${id}`)).text(), body);
    // Written again by another repository: the bytes are checked, and not stored again.
    assert.equal((await putting(fresh(), body)).status, 204);
    assert.deepEqual(writes, [`objects/${id}`]);
  } finally {
    kept.put = put;
  }
});

test("what one push carries is bounded: 100,000 paths, and a commit's header and message of 1 MiB", async () => {
  // Round 32: one commit of 300,000 paths held the server 44.7 s, and one with a message of 30 MiB
  // 19.9 s, every other request waiting behind it.
  const repo = fresh();
  const before = packs();
  const many = (n: number, from = 0): [string, Entry][] => Array.from({ length: n }, (_, i) => [`d${(from + i) % 100}/f${from + i}`, file("p\n")]);
  // Timed from when the commit is made: refused before it is decoded, where taking it would be
  // seconds of a request others wait behind.
  const widest = commit(null, many(100_001));
  let started = performance.now();
  const wide = await push(repo, "main", [widest], ["p\n"]);
  assert.equal(wide.status, 413, JSON.stringify(wide.answer));
  assert.match(wide.answer.error ?? "", /100,000 paths/);
  assert.ok(performance.now() - started < 3_000, `refused after ${performance.now() - started} ms`);
  // Counted over the push, not the commit: two of 50,001 are as many.
  const halves = commit(null, many(50_001));
  const second = encode({ parents: [idOf(halves)], rest: text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nm\n"), changes: many(50_001, 50_001).map(([path, entry]) => ({ path: text(path), entry })) });
  assert.equal((await push(repo, "main", [halves, second], ["p\n"])).status, 413);
  const said = (size: number) => text(`author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\n${"m".repeat(size)}\n`);
  started = performance.now();
  const long = await push(repo, "main", [encode({ parents: [], rest: said(1 << 20), changes: [{ path: text("a"), entry: file("p\n") }] })], ["p\n"]);
  assert.equal(long.status, 413, JSON.stringify(long.answer));
  assert.match(long.answer.error ?? "", /1 MiB/);
  assert.ok(performance.now() - started < 3_000, `refused after ${performance.now() - started} ms`);
  assert.equal(packs(), before, "refused, and its contents were written to the bucket");
  assert.equal((await call(`${repo}/refs/main`)).status, 404);
  // At the bounds, taken.
  assert.equal((await push(repo, "main", [encode({ parents: [], rest: said((1 << 20) - 100), changes: [{ path: text("a"), entry: file("p\n") }] })], ["p\n"])).status, 200);
});

test("a push carries only contents its commits name, refused before any is hashed", async () => {
  // Round 39: one commit of one path, and 200,000 tiny contents nothing names, in 2.6 MB: each was
  // hashed and kept, and another repository's requests waited 6.2 s; 420,000 failed in the
  // runtime after 4.7 s, with its pack written.
  const repo = fresh();
  const before = packs();
  const extra = Array.from({ length: 200_000 }, (_, i) => `x${i}`);
  const started = performance.now();
  const pushed = await push(repo, "main", [commit(null, [["a", file("a\n")]])], ["a\n", ...extra]);
  assert.equal(pushed.status, 413, JSON.stringify(pushed.answer));
  assert.match(pushed.answer.error ?? "", /contents its commits name/);
  assert.ok(performance.now() - started < 1_500, `refused after ${performance.now() - started} ms`);
  // A few unnamed, within the count, are refused too: by name, once hashed.
  const few = await push(repo, "main", [commit(null, [["a", file("a\n")], ["b", file("b\n")]])], ["a\n", "stray\n"]);
  assert.equal(few.status, 400, JSON.stringify(few.answer));
  assert.match(few.answer.error ?? "", /no commit of the push names/);
  assert.equal(packs(), before, "refused, and its contents were written to the bucket");
  assert.equal((await call(`${repo}/refs/main`)).status, 404);
  // What it names, taken; the same content named twice is sent once or twice.
  assert.equal((await push(repo, "main", [commit(null, [["a", file("a\n")], ["b", file("a\n")]])], ["a\n", "a\n"])).status, 200);
});

test("a commit refused for what it says is named, and so is what is wrong with it", async () => {
  // Hundred and first round: a NUL in the second of three commits was refused as "not a commit's
  // header and message as Git takes them", which named neither the commit nor the NUL.
  const repo = fresh();
  const first = commit(null, [["a", file("a\n")]]);
  const bad = encode({ parents: [idOf(first)], rest: text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nm\0x\n"), changes: [{ path: text("b"), entry: file("b\n") }] });
  const pushed = await push(repo, "main", [first, bad], ["a\n", "b\n"]);
  assert.equal(pushed.status, 400, JSON.stringify(pushed.answer));
  assert.match(pushed.answer.error ?? "", new RegExp(`commit ${hexOf(idOf(bad))}, the 2nd of 2`));
  assert.match(pushed.answer.error ?? "", /NUL/);
});
