// The Worker itself, in this process: its requests answered with the repository's object on
// node's SQLite and a bucket in memory (`test/durable.ts`), as `test/node-server.ts` serves them.
// What one request may make the server do, and hold, whoever asks.
import assert from "node:assert/strict";
import { test } from "node:test";
import { zstdCompressSync } from "node:zlib";
import { blake3 } from "@noble/hashes/blake3.js";
import { blobIdOf, encode, hex, idOf, type Commit } from "../src/commit.ts";
import { bucket, registerWorkerd, storage, stub } from "./durable.ts";

registerWorkerd();
const { Repo } = await import("../src/repo.ts");
const worker = (await import("../src/index.ts")).default;

const ADMIN = "a-key-of-the-tests-own-not-a-secret";

/// A server of its own: the Worker, its repositories' objects, its bucket, and how many times
/// each method of an object was called.
function server() {
  const objects = new Map<string, object>();
  const calls = new Map<string, number>();
  // The longest list each method of an object was handed in one call.
  const largest = new Map<string, number>();
  const OBJECTS = bucket();
  let reads = 0;
  const env = {
    NV_ADMIN: ADMIN,
    OBJECTS: { ...OBJECTS, get: (...args: Parameters<typeof OBJECTS.get>) => (reads++, OBJECTS.get(...args)) },
    REPO: {
      idFromName: (name: string) => name,
      get(name: string) {
        let held = objects.get(name);
        if (!held) {
          const inner = stub(new Repo({ storage: storage() } as never, {} as never));
          held = new Proxy(inner, {
            get(target, key) {
              const value = Reflect.get(target, key);
              if (typeof value !== "function") return value;
              return (...args: unknown[]) => {
                calls.set(String(key), (calls.get(String(key)) ?? 0) + 1);
                const longest = Math.max(0, ...args.map((a) => (Array.isArray(a) ? a.length : 0)));
                largest.set(String(key), Math.max(largest.get(String(key)) ?? 0, longest));
                return value.apply(target, args);
              };
            },
          });
          objects.set(name, held);
        }
        return held;
      },
    },
  };
  const ask = (path: string, init: RequestInit & { key?: string } = {}) =>
    worker.fetch(new Request(`http://server${path}`, { ...init, headers: { authorization: `Bearer ${init.key ?? ADMIN}` } }) as never, env as never) as Promise<Response>;
  return { ask, calls, largest, reads: () => reads };
}

const text = (s: string) => new TextEncoder().encode(s);
const u32 = (n: number) => new Uint8Array(new Uint32Array([n]).buffer);
const cat = (...parts: Uint8Array[]) => {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
};
const frame = (...parts: Uint8Array[]) => cat(...parts.flatMap((p) => [u32(p.length), p]));
const frames = (bytes: Uint8Array) => {
  const out: Uint8Array[] = [];
  for (let at = 0; at < bytes.length; ) {
    const length = new DataView(bytes.buffer, bytes.byteOffset + at, 4).getUint32(0, true);
    assert.ok(at + 4 + length <= bytes.length, "a frame is cut short");
    out.push(bytes.subarray(at + 4, at + 4 + length));
    at += 4 + length;
  }
  return out;
};
const said = (message: string) => text(`author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\n${message}\n`);
const commit = (parent: Uint8Array | null, files: [string, Uint8Array][], message = "m") =>
  encode({ parents: parent ? [parent] : [], rest: said(message), changes: files.map(([path, bytes]) => ({ path: text(path), entry: { mode: 0o100644, id: blobIdOf(bytes) } })) } satisfies Commit);
/// A tree object as `src/manifest.rs` writes it, names in order, and its id.
const tree = (entries: [string, number, Uint8Array][]) =>
  cat(...[...entries].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)).flatMap(([name, mode, id]) => [u32(mode), u32(text(name).length), text(name), id]));
const treeId = (bytes: Uint8Array) => blake3(cat(Uint8Array.of(2), bytes));
const random = (n: number) => {
  const out = new Uint8Array(n);
  for (let at = 0; at < n; at += 65536) crypto.getRandomValues(out.subarray(at, Math.min(n, at + 65536)));
  return out;
};

test("a read names at most 4,096 ids, and more is refused before the repository is asked", async () => {
  // Round 28: a key that may only read held a repository for 10 to 25 s with one request naming
  // 400,000 ids, and every read of it waited.
  const { ask, calls } = server();
  const content = text("a\n");
  const first = commit(null, [["a", content]]);
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(first, content) })).status, 200);
  const hexIds = (n: number) => Array.from({ length: n }, () => hex(random(32))).join("\n");
  calls.clear();
  const many = await ask("/o/r/fetch/objects?z=1", { method: "POST", body: hexIds(4097) });
  assert.equal(many.status, 413);
  assert.match(((await many.json()) as { error: string }).error, /4,096/);
  const far = await ask("/o/r/locate/main", { method: "POST", body: random(32 * 4097) });
  assert.equal(far.status, 413);
  assert.match(((await far.json()) as { error: string }).error, /4,096/);
  assert.equal((calls.get("where") ?? 0) + (calls.get("trees") ?? 0) + (calls.get("locate") ?? 0), 0, "the repository is not asked");
  // As many as a client asks for at once are taken.
  assert.equal((await ask("/o/r/fetch/objects?z=1", { method: "POST", body: `${hexIds(4095)}\n${hex(blobIdOf(content))}` })).status, 200);
  const located = await ask("/o/r/locate/main", { method: "POST", body: cat(random(32 * 4095), idOf(first)) });
  assert.equal(located.status, 200);
  assert.equal(((await located.json()) as { seq: number }).seq, 1);
});

test("a fetch hands contents over as they are read, not all of them at once", async () => {
  // Round 28: contents of 16 MiB each, pushed as zstd frames of a few hundred bytes, were each
  // unpacked and the whole answer held before a byte of it went: 60 MB for each id named, where
  // a deployed Worker has 128 MB.
  const { ask } = server();
  const n = 6;
  const wanted: Uint8Array[] = [];
  let parent: Uint8Array | null = null;
  for (let i = 0; i < n; i++) {
    const bytes = new Uint8Array(16 * 1024 * 1024).fill(0x5a);
    bytes.set(text(`content ${i} `));
    const c = commit(parent, [[`f${i}`, bytes]]);
    const sent = cat(Uint8Array.of(1), u32(bytes.length), new Uint8Array(zstdCompressSync(bytes)));
    const pushed = await ask(`/o/r/push/main?after=${i}&z=1`, { method: "POST", body: frame(c, sent) });
    assert.equal(pushed.status, 200, await pushed.clone().text());
    wanted.push(blobIdOf(bytes));
    parent = idOf(c);
  }
  const before = process.memoryUsage().arrayBuffers;
  const answer = await ask("/o/r/fetch/objects", { method: "POST", body: wanted.map(hex).join("\n") });
  assert.equal(answer.status, 200);
  await new Promise((done) => setTimeout(done, 50));
  const held = process.memoryUsage().arrayBuffers - before;
  assert.ok(held < 3 * 16 * 1024 * 1024, `${(held / 1e6).toFixed(0)} MB held before the answer was read`);
  // And all of it comes, as it is, when it is read.
  const parts = frames(new Uint8Array(await answer.arrayBuffer()));
  assert.deepEqual(JSON.parse(new TextDecoder().decode(parts[0])), { direct: [] });
  assert.equal(parts.length, 1 + 2 * n);
  const got = new Map<string, Uint8Array>();
  for (let i = 1; i < parts.length; i += 2) got.set(hex(parts[i]!), parts[i + 1]!);
  for (const id of wanted) assert.equal(hex(blobIdOf(got.get(hex(id))!)), hex(id));
});

test("the answer to a push from far behind carries every commit, and is not held whole", async () => {
  // A review of mizchi/newvcs#49: a push from behind forty commits of 4 MiB kept all of them in
  // the Worker before it answered, more than a Worker has.
  const { ask, calls } = server();
  const content = text("a\n");
  const first = commit(null, [["a", content]]);
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(first, content) })).status, 200);
  let parent = idOf(first);
  const ids: string[] = [];
  for (let i = 0; i < 6; i++) {
    const c = encode({ parents: [parent], rest: said(`big ${i} `.padEnd(4 * 1024 * 1024, "x")), changes: [] });
    assert.equal((await ask(`/o/r/push/main?after=${i + 1}`, { method: "POST", body: frame(c) })).status, 200);
    parent = idOf(c);
    ids.push(hex(parent));
  }
  // From where the first commit left the ref: a path nobody else changed, so it lands on top.
  const mine = text("b\n");
  const late = commit(idOf(first), [["b", mine]], "late");
  for (const inline of ["", "&inline=1048576"]) {
    calls.clear();
    const answer = await ask(`/o/r/push/main?after=1${inline}`, { method: "POST", body: frame(late, mine) });
    assert.equal(answer.status, 200);
    assert.equal(calls.get("stepsAfter") ?? 0, 0, "the rest of the history is asked for as the answer is read");
    const body = new Uint8Array(await answer.arrayBuffer());
    // As JSON: a client that asked for contents takes an answer without them.
    const result = JSON.parse(new TextDecoder().decode(body)) as { status: string; seq: number; since: { seq: number; id: string; bytes: string }[] };
    assert.equal(result.status, "rebased");
    assert.deepEqual(result.since.map((s) => s.id).slice(0, ids.length), ids);
    assert.equal(result.since[result.since.length - 1]!.seq, result.seq);
    assert.ok((calls.get("stepsAfter") ?? 0) >= 1);
  }
});

test("the directories below those a read names are asked of the repository in parts", async () => {
  // Round 28: a read names 4,096 ids at most, and each level below them is asked for as many.
  const { ask, largest } = server();
  const file = text("f\n");
  const first = commit(null, [["readme", file]]);
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(first, file) })).status, 200);
  const leaves = Array.from({ length: 9000 }, (_, i) => tree([[`f${i}`, 0o100644, blobIdOf(file)]]));
  const middles = Array.from({ length: 90 }, (_, m) => tree(leaves.slice(m * 100, m * 100 + 100).map((l, i) => [`l${m * 100 + i}`, 0o40000, treeId(l)] as [string, number, Uint8Array])));
  const top = tree(middles.map((m, i) => [`m${i}`, 0o40000, treeId(m)] as [string, number, Uint8Array]));
  const adopted = await ask("/o/r/adopt/trees", { method: "POST", body: frame(top, ...middles, ...leaves) });
  assert.deepEqual(await adopted.json(), { adopted: 0, missing: [] });
  largest.clear();
  const back = frames(new Uint8Array(await (await ask("/o/r/fetch/trees", { method: "POST", body: hex(treeId(top)) })).arrayBuffer()));
  assert.equal(back.length, 1 + middles.length + leaves.length);
  for (const method of ["where", "trees"]) assert.ok((largest.get(method) ?? 0) <= 4096, `${method} was handed ${largest.get(method)} at once`);
});
