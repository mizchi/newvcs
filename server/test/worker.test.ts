// The Worker itself, in this process: its requests answered with the repository's object on
// node's SQLite and a bucket in memory (`test/durable.ts`), as `test/node-server.ts` serves them.
// What one request may make the server do, and hold, whoever asks.
import assert from "node:assert/strict";
import { test } from "node:test";
import { setFlagsFromString } from "node:v8";
import { runInNewContext } from "node:vm";
import { zstdCompressSync } from "node:zlib";
import { blake3 } from "@noble/hashes/blake3.js";
import { blobIdOf, encode, hex, idOf, type Commit, unhex } from "../src/commit.ts";
import { bucket, crossing, registerWorkerd, storage, stub } from "./durable.ts";

registerWorkerd();
// What is held, told from what is only not collected yet.
setFlagsFromString("--expose-gc");
const collect = runInNewContext("gc") as () => void;
/// Garbage collected, and the memory of the array buffers it freed given back. V8 gives that back
/// on a thread of its own after a collection, and `arrayBuffers` counts it until then; the next
/// collection waits for it first. Collected once, a machine whose cores were busy with other tests
/// counted buffers already freed as held, 21 to 30 MB of them: 3 of 6 runs of these tests alone,
/// beside six busy processes, failed; none of 8 with `--single-threaded-gc`, none of 10 collected
/// twice.
const gc = () => (collect(), collect());
const { Repo } = await import("../src/repo.ts");
const worker = (await import("../src/index.ts")).default;

const ADMIN = "a-key-of-the-tests-own-not-a-secret";

/// A server of its own: the Worker, its repositories' objects, its bucket, and how many times
/// each method of an object was called.
function server() {
  const objects = new Map<string, object>();
  const calls = new Map<string, number>();
  // The longest list each method of an object was handed in one call, and how many ids in all.
  const largest = new Map<string, number>();
  const handed = new Map<string, number>();
  // The largest value each method of an object handed back in one call.
  const returned = new Map<string, number>();
  // Called each time a call crosses to an object and back: where the Worker waits, and what it holds then.
  const watch: { crossing: (() => void) | null } = { crossing: null };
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
                handed.set(String(key), (handed.get(String(key)) ?? 0) + longest);
                watch.crossing?.();
                return Promise.resolve(value.apply(target, args)).then((out) => {
                  watch.crossing?.();
                  returned.set(String(key), Math.max(returned.get(String(key)) ?? 0, crossing(out)));
                  return out;
                });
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
  return { ask, calls, largest, handed, returned, watch, reads: () => reads, object: (name: string) => env.REPO.get(name) as unknown as InstanceType<typeof Repo> };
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
  // the Worker before it answered, more than a Worker has. Commits of 1 MiB, the most a commit's
  // header and message may be since the thirty-second round: as many megabytes of history.
  const { ask, calls } = server();
  const content = text("a\n");
  const first = commit(null, [["a", content]]);
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(first, content) })).status, 200);
  let parent = idOf(first);
  const ids: string[] = [];
  for (let i = 0; i < 24; i++) {
    const c = encode({ parents: [parent], rest: said(`big ${i} `.padEnd(1023 * 1024, "x")), changes: [] });
    assert.equal((await ask(`/o/r/push/main?after=${i + 1}`, { method: "POST", body: frame(c) })).status, 200);
    parent = idOf(c);
    ids.push(hex(parent));
  }
  // From where the first commit left the ref: a path nobody else changed, so it lands on top.
  const mine = text("b\n");
  const late = commit(idOf(first), [["b", mine]], "late");
  for (const inline of ["", "&inline=1048576"]) {
    calls.clear();
    gc();
    const before = process.memoryUsage().arrayBuffers;
    const answer = await ask(`/o/r/push/main?after=1${inline}`, { method: "POST", body: frame(late, mine) });
    assert.equal(answer.status, 200);
    gc();
    const held = process.memoryUsage().arrayBuffers - before;
    assert.ok(held < 20 * 1024 * 1024, `${(held / 1e6).toFixed(0)} MB held before the answer was read (${inline || "no contents"})`);
    // Asked for as it is read. Where contents were asked for, the history is read once before, a
    // page at a time, to find that it is more than one answer carries contents with.
    if (!inline) assert.equal(calls.get("stepsAfter") ?? 0, 0, "the rest of the history is asked for as the answer is read");
    const body = new Uint8Array(await answer.arrayBuffer());
    // As JSON: a client that asked for contents takes an answer without them.
    const result = JSON.parse(new TextDecoder().decode(body)) as { status: string; seq: number; since: { seq: number; id: string; bytes: string }[] };
    assert.equal(result.status, "rebased");
    assert.deepEqual(result.since.map((s) => s.id).slice(0, ids.length), ids);
    assert.equal(result.since[result.since.length - 1]!.seq, result.seq);
    assert.ok((calls.get("stepsAfter") ?? 0) >= 1);
  }
});

test("a read hands back at most 4,096 directories, and what is below them is asked for in another", async () => {
  // Round 28: a read names 4,096 ids at most. Round 29: one id named the top of 200,401
  // directories, every one of them looked up and handed back in one answer (19 MB, 27 to 34 s on
  // `cf dev`) while every other request of the repository waited. What one read hands back counts
  // against the same 4,096, and the client asks for what it still lacks.
  const { ask, largest, handed } = server();
  const file = text("f\n");
  const first = commit(null, [["readme", file]]);
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(first, file) })).status, 200);
  const leaves = Array.from({ length: 9000 }, (_, i) => tree([[`f${i}`, 0o100644, blobIdOf(file)]]));
  const middles = Array.from({ length: 90 }, (_, m) => tree(leaves.slice(m * 100, m * 100 + 100).map((l, i) => [`l${m * 100 + i}`, 0o40000, treeId(l)] as [string, number, Uint8Array])));
  const top = tree(middles.map((m, i) => [`m${i}`, 0o40000, treeId(m)] as [string, number, Uint8Array]));
  const adopted = await ask("/o/r/adopt/trees", { method: "POST", body: frame(top, ...middles, ...leaves) });
  assert.deepEqual(await adopted.json(), { adopted: 0, missing: [] });
  // As the client asks: for what it lacks below what it was handed, 4,096 at a time.
  const have = new Map<string, Uint8Array>();
  let wanted = [hex(treeId(top))];
  let requests = 0;
  while (wanted.length > 0) {
    for (let at = 0; at < wanted.length; at += 4096) {
      largest.clear();
      handed.clear();
      const answer = await ask("/o/r/fetch/trees", { method: "POST", body: wanted.slice(at, at + 4096).join("\n") });
      assert.equal(answer.status, 200);
      const back = frames(new Uint8Array(await answer.arrayBuffer()));
      requests++;
      assert.ok(back.length >= 1 && back.length <= 4096, `${back.length} directories in one answer`);
      for (const method of ["where", "trees"]) assert.ok((handed.get(method) ?? 0) <= 4096, `${method} was handed ${handed.get(method)} ids for one read`);
      for (const bytes of back) have.set(hex(treeId(bytes)), bytes.slice());
    }
    const missing = new Set<string>();
    const walk = [hex(treeId(top))];
    const seen = new Set<string>();
    while (walk.length > 0) {
      const id = walk.pop()!;
      if (seen.has(id)) continue;
      seen.add(id);
      const bytes = have.get(id);
      if (!bytes) {
        missing.add(id);
        continue;
      }
      for (let at = 0; at < bytes.length; ) {
        const view = new DataView(bytes.buffer, bytes.byteOffset + at);
        const [mode, length] = [view.getUint32(0, true), view.getUint32(4, true)];
        if (mode === 0o40000) walk.push(hex(bytes.subarray(at + 8 + length, at + 8 + length + 32)));
        at += 8 + length + 32;
      }
    }
    assert.ok(requests < 10, "the reads go on without end");
    wanted = [...missing];
  }
  assert.equal(have.size, 1 + middles.length + leaves.length);
  assert.ok(requests >= 3, `${requests} requests`);
  // A directory that is not there is still refused as one.
  assert.equal((await ask("/o/r/fetch/trees", { method: "POST", body: hex(random(32)) })).status, 404);
});

test("an adoption of as many directories as a request may carry is taken", async () => {
  // Round 29: directories handed to the repository's object as objects of their entries were 1.5
  // to 3 times their bytes as they crossed, and 20 to 31 MiB of them, under the 32 MiB a request
  // may carry, were refused with workerd's own words.
  const { ask } = server();
  const file = text("x\n");
  const first = commit(null, [["readme", file]]);
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(first, file) })).status, 200);
  const flat: Uint8Array[] = [];
  let size = 0;
  for (let i = 0; size < 31 * 1024 * 1024; i++) {
    const t = tree([[`f${String(i).padStart(8, "0")}${"n".repeat(200)}`, 0o100644, blobIdOf(file)]]);
    flat.push(t);
    size += 4 + t.length;
  }
  const body = new Uint8Array(size);
  flat.reduce((at, t) => (body.set(u32(t.length), at), body.set(t, at + 4), at + 4 + t.length), 0);
  const answer = await ask("/o/r/adopt/trees", { method: "POST", body });
  assert.equal(answer.status, 200, await answer.clone().text());
  assert.deepEqual(await answer.json(), { adopted: 0, missing: [] });
  // Each of them is a directory of the repository's now.
  const some = [flat[0]!, flat[flat.length >> 1]!, flat[flat.length - 1]!];
  const back = frames(new Uint8Array(await (await ask("/o/r/fetch/trees", { method: "POST", body: some.map((t) => hex(treeId(t))).join("\n") })).arrayBuffer()));
  assert.deepEqual(back.map(hex).sort(), some.map(hex).sort());
});

test("a push hands its commits to the object as one value, and is not answered with them", async () => {
  // Round 29: a push of 80,000 small commits (15 MiB) made workerd hold 450 MB more: each commit a
  // value of its own as it crossed to the object, every one decoded and held on both sides, and
  // the answer handing all of them back, as hex, to the writer that had just sent them.
  const { ask, largest } = server();
  const content = text("a\n");
  const first = commit(null, [["a", content]]);
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(first, content) })).status, 200);
  // Someone else's commit, which the pusher has not seen.
  const theirs = commit(idOf(first), [["t", content]], "theirs");
  assert.equal((await ask("/o/r/push/main?after=1", { method: "POST", body: frame(theirs) })).status, 200);
  for (const [n, inline] of [[2000, ""], [300, "&inline=1048576"]] as const) {
    const head = (await (await ask("/o/r/refs/main")).json()) as { tip: string; seq: number };
    const mine: Uint8Array[] = [];
    let parent: Uint8Array = Uint8Array.from(head.tip.match(/../g)!.map((b) => parseInt(b, 16)));
    for (let i = 0; i < n; i++) {
      const c = commit(parent, [[`f${i % 7}`, content]], `mine ${i}`);
      mine.push(c);
      parent = idOf(c);
    }
    largest.clear();
    const sent = cat(...mine.flatMap((c) => [u32(c.length), c]));
    const answer = await ask(`/o/r/push/main?after=${head.seq - 1}&commits=${n}${inline}`, { method: "POST", body: sent });
    assert.equal(answer.status, 200);
    assert.ok((largest.get("push") ?? 0) <= 1, `the object was handed a list of ${largest.get("push")} values`);
    const bytes = new Uint8Array(await answer.arrayBuffer());
    const json = inline ? frames(bytes)[0]! : bytes;
    const result = JSON.parse(new TextDecoder().decode(json)) as { status: string; since: { seq: number; id: string; bytes?: string }[] };
    assert.equal(result.status, "updated");
    assert.equal(result.since.length, n + 1);
    // What came before them, with its bytes; and the pusher's own, which it has, without.
    assert.ok(result.since[0]!.bytes, "the commit the pusher has not seen comes with its bytes");
    assert.deepEqual(result.since.slice(1).map((s) => s.id), mine.map((c) => hex(idOf(c))));
    assert.ok(result.since.slice(1).every((s) => s.bytes === undefined), "the pusher's own commits came back with their bytes");
    assert.ok(json.length < sent.length, `an answer of ${json.length} bytes to a push of ${sent.length}`);
  }
});

test("an answer to since is made as it is read, from pages of a megabyte", async () => {
  // Round 29: an answer of 16 commits of 1 MiB was a value of 16 MiB from the object, made into
  // 30 MiB of JSON in the Worker before a byte of it went: 72 to 355 MB more on workerd for each,
  // and on `cf dev` every other request waited while it was made.
  const { ask, returned } = server();
  const content = text("a\n");
  const first = commit(null, [["a", content]]);
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(first, content) })).status, 200);
  let parent = idOf(first);
  const ids: string[] = [];
  for (let i = 0; i < 12; i++) {
    const c = encode({ parents: [parent], rest: said(`big ${i} `.padEnd(1023 * 1024, "x")), changes: [] });
    assert.equal((await ask(`/o/r/push/main?after=${i + 1}`, { method: "POST", body: frame(c) })).status, 200);
    parent = idOf(c);
    ids.push(hex(parent));
  }
  for (const inline of ["", "&inline=1048576"]) {
    returned.clear();
    gc();
    const before = process.memoryUsage().arrayBuffers;
    const answer = await ask(`/o/r/since/main?after=1${inline}`);
    assert.equal(answer.status, 200);
    gc();
    const held = process.memoryUsage().arrayBuffers - before;
    assert.ok(held < 12 * 1024 * 1024, `${(held / 1e6).toFixed(0)} MB held before the answer was read`);
    const bytes = new Uint8Array(await answer.arrayBuffer());
    const json = inline ? frames(bytes)[0]! : bytes;
    const result = JSON.parse(new TextDecoder().decode(json)) as { tip: string; seq: number; since: { seq: number; id: string; bytes: string }[] };
    assert.deepEqual(result.since.map((s) => s.id), ids);
    assert.equal(result.since.every((s) => s.bytes.length > 2 * 1023 * 1024), true);
    assert.equal(result.tip, ids[ids.length - 1]);
    assert.equal(result.seq, 13);
    for (const method of ["since", "stepsAfter"]) {
      assert.ok((returned.get(method) ?? 0) < 3 * 1024 * 1024, `${method} handed back ${returned.get(method)} bytes in one call`);
    }
  }
});

test("an id a read names is 64 hex digits, or 32 bytes, and anything else is refused, not passed over", async () => {
  // Round 29: `fetch/objects` answered ids that were not 64 hex digits by leaving them out, as
  // if the repository did not have them.
  const { ask } = server();
  const content = text("a\n");
  const first = commit(null, [["a", content]]);
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(first, content) })).status, 200);
  const id = hex(blobIdOf(content));
  for (const what of ["fetch/objects", "fetch/trees"]) {
    for (const bad of ["abcd", id.toUpperCase(), `${id}00`, ` ${id}`]) {
      const answer = await ask(`/o/r/${what}`, { method: "POST", body: `${id}\n${bad}\n` });
      assert.equal(answer.status, 400, `${what}: ${JSON.stringify(bad)}`);
    }
  }
  assert.equal((await ask("/o/r/fetch/objects", { method: "POST", body: `${id}\n` })).status, 200);
  const located = await ask("/o/r/locate/main", { method: "POST", body: cat(idOf(first), random(31)) });
  assert.equal(located.status, 400);
});

test("a push carries 4,096 commits at most, said as a whole number, and more is refused before its body is read", async () => {
  // Round 29: the work a push makes the repository do, and what it holds while it does it, grows
  // with its commits: 80,000 held the repository for 20 s on `cf dev`, and workerd 470 MB more.
  const { ask, calls } = server();
  const content = text("a\n");
  const first = commit(null, [["a", content]]);
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(first, content) })).status, 200);
  const mine: Uint8Array[] = [];
  let parent = idOf(first);
  for (let i = 0; i < 4097; i++) {
    const c = commit(parent, [["a", content]], `c ${i}`);
    mine.push(c);
    parent = idOf(c);
  }
  calls.clear();
  const body = cat(...mine.flatMap((c) => [u32(c.length), c]));
  const refused = await ask("/o/r/push/main?after=1&commits=4097", { method: "POST", body });
  assert.equal(refused.status, 413);
  assert.match(((await refused.json()) as { error: string }).error, /4,096 commits/);
  assert.equal(calls.get("push") ?? 0, 0);
  for (const said of ["1.0", "01", "+1", "1e0", "0", ""]) {
    const answer = await ask(`/o/r/push/main?after=1&commits=${said}`, { method: "POST", body: frame(mine[0]!) });
    assert.equal(answer.status, 400, `commits=${said}`);
  }
  const taken = await ask("/o/r/push/main?after=1&commits=4096", { method: "POST", body: cat(...mine.slice(0, 4096).flatMap((c) => [u32(c.length), c])) });
  assert.equal(taken.status, 200);
});

test("a push refused on more paths than a row holds is kept aside, and what is kept aside is answered whole", async () => {
  // Round 30: each refused push kept every path it clashed on, and `divergent/<ref>` handed all
  // the pushes kept aside back as one value. Seven refusals on 5,000 paths of 1 KB each were past
  // the 32 MiB that may cross from the object, and the answer was workerd's error until 64 newer
  // refusals had pushed them out; one refusal of more than a row holds (2 MB) was SQLite's error.
  const { ask, returned } = server();
  const content = text("a\n");
  const first = commit(null, [["a", content]]);
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(first, content) })).status, 200);
  const paths = Array.from({ length: 3000 }, (_, i) => `${`${"d".repeat(200)}/`.repeat(4)}${String(i).padStart(8, "0")}${"n".repeat(180)}`);
  const landed = commit(idOf(first), paths.map((p) => [p, content] as [string, Uint8Array]), "landed");
  const pushedLanded = await ask("/o/r/push/main?after=1", { method: "POST", body: frame(landed) });
  assert.equal(pushedLanded.status, 200, await pushedLanded.clone().text());
  const other = text("o\n");
  const refusedIds: string[] = [];
  for (let k = 0; k < 12; k++) {
    const mine = commit(idOf(first), paths.map((p) => [p, other] as [string, Uint8Array]), `refused ${k}`);
    const answer = await ask("/o/r/push/main?after=1", { method: "POST", body: frame(mine, other) });
    assert.equal(answer.status, 409, await answer.clone().text());
    // The pusher is told every path it clashed on.
    assert.equal(((await answer.json()) as { paths: string[] }).paths.length, paths.length);
    refusedIds.push(hex(idOf(mine)));
  }
  returned.clear();
  const answer = await ask("/o/r/divergent/main");
  assert.equal(answer.status, 200, await answer.clone().text());
  const aside = (await answer.json()) as { id: string; onto: string; paths: string[]; clashes: number }[];
  assert.deepEqual(aside.map((a) => a.id), refusedIds);
  for (const a of aside) {
    assert.equal(a.clashes, paths.length);
    assert.ok(a.paths.length > 0 && a.paths.length < paths.length);
    assert.deepEqual(a.paths, paths.slice(0, a.paths.length));
    assert.ok(JSON.stringify(a.paths).length <= 64 * 1024);
  }
  assert.ok((returned.get("divergent") ?? 0) < 2 * 1024 * 1024, `divergent handed back ${returned.get("divergent")} bytes in one call`);
});

test("a log is answered as it is read, from pages of the history", async () => {
  // Round 30: `log/<ref>` answered the whole history after `after` as one value from the object:
  // 2.8 MB for 32,769 commits, and so past the 32 MiB that may cross at some 400,000.
  const { ask, calls, returned } = server();
  const content = text("a\n");
  const first = commit(null, [["a", content]]);
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(first, content) })).status, 200);
  const ids = [hex(idOf(first))];
  let parent = idOf(first);
  for (let p = 0; p < 3; p++) {
    const mine: Uint8Array[] = [];
    for (let i = 0; i < 4096; i++) {
      const c = commit(parent, [["a", content]], `c ${p} ${i}`);
      mine.push(c);
      parent = idOf(c);
      ids.push(hex(parent));
    }
    const pushed = await ask(`/o/r/push/main?after=${1 + p * 4096}&commits=4096`, { method: "POST", body: cat(...mine.flatMap((c) => [u32(c.length), c])) });
    assert.equal(pushed.status, 200);
  }
  for (const after of [-1, 0, 5000, ids.length]) {
    calls.clear();
    returned.clear();
    const answer = await ask(`/o/r/log/main?after=${after}`);
    assert.equal(answer.status, 200);
    const log = (await answer.json()) as { seq: number; id: string }[];
    const from = Math.max(after, 0);
    assert.deepEqual(log.map((l) => l.id), ids.slice(from));
    assert.deepEqual(log.map((l) => l.seq), ids.slice(from).map((_, i) => from + 1 + i));
    if (ids.length - from > 8192) assert.ok((calls.get("log") ?? 0) >= 2, "the history is asked for a page at a time");
    assert.ok((returned.get("log") ?? 0) < 1024 * 1024, `log handed back ${returned.get("log")} bytes in one call`);
  }
  // Sixty-seventh round: a ref that does not exist answered 200 `[]` whatever `after` said, where
  // `since` said 404 and a position past a ref's end is 400.
  // Sixty-eighth round: `divergent` answered 200 `[]` for those too.
  for (const asked of ["log/nothing", "log/nothing?after=5", "log/MAIN", "log/main%2Fx?after=7", "divergent/nothing", "divergent/MAIN", "divergent/a..b"]) {
    const answer = await ask(`/o/r/${asked}`);
    assert.equal(answer.status, 404, asked);
    assert.match(String(((await answer.json()) as { error: string }).error), /no such ref/);
  }
});

test("an adoption of one large directory holds a few times its bytes, not an object for each entry", async () => {
  // Round 30: one directory of 520,000 entries whose files the repository lacked, a tree of 24 MiB,
  // took `workerd` 748 MB more and 35.9 s on `cf dev`: each entry an object, a view of its name and
  // a copy of its id, each id a string of hex in a map and in the answer, and each one an object
  // again on the repository's side; 100,000 entries cost 71 MB.
  const { ask, watch, handed } = server();
  const content = text("x\n");
  const first = commit(null, [["readme", content]]);
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(first, content) })).status, 200);
  const n = 200_000;
  const ids: Uint8Array[] = Array.from({ length: n }, () => random(32));
  ids.push(blobIdOf(content));
  const names = ids.map((_, i) => `f${String(i).padStart(7, "0")}`);
  const directory = new Uint8Array(ids.reduce((size, _, i) => size + 8 + names[i]!.length + 32, 0));
  ids.reduce((at, id, i) => {
    directory.set(cat(u32(0o100644), u32(names[i]!.length), text(names[i]!), id), at);
    return at + 8 + names[i]!.length + 32;
  }, 0);
  const body = frame(directory);
  // What the Worker and the object hold each time a call crosses between them.
  gc();
  const before = process.memoryUsage();
  let most = 0;
  watch.crossing = () => {
    gc();
    const now = process.memoryUsage();
    most = Math.max(most, now.heapUsed - before.heapUsed + now.arrayBuffers - before.arrayBuffers);
  };
  const answer = await ask("/o/r/adopt/trees", { method: "POST", body });
  assert.equal(answer.status, 200, await answer.clone().text());
  watch.crossing = null;
  const { adopted, missing } = (await answer.json()) as { adopted: number; missing: string[] };
  assert.equal(adopted, 0);
  assert.deepEqual(new Set(missing), new Set(ids.slice(0, n).map(hex)));
  assert.equal(missing.length, n);
  assert.ok(most < 6 * directory.length, `${(most / 1e6).toFixed(0)} MB held for a directory of ${(directory.length / 1e6).toFixed(0)} MB`);
  // The ids asked about cross as bytes, not a value each.
  for (const method of ["where", "takeOver"]) assert.ok((handed.get(method) ?? 0) < 1000, `${method} was handed ${handed.get(method)} ids as values`);
  // And it is a directory of the repository's now, which a push can set.
  const back = frames(new Uint8Array(await (await ask("/o/r/fetch/trees", { method: "POST", body: hex(treeId(directory)) })).arrayBuffer()));
  assert.deepEqual(back.map(hex), [hex(directory)]);
});

test("an adoption takes over what the repository it names has, in parts, and names the rest", async () => {
  const { ask } = server();
  // The repository the directory comes from has every other content of it.
  const n = 40_000;
  const contents = Array.from({ length: n }, (_, i) => text(`content ${i}\n`));
  const theirs = contents.filter((_, i) => i % 2 === 0);
  // Named by a commit: a push carries only what its commits name (round 39).
  const first = commit(null, theirs.map((c, i) => [`t${i}`, c] as [string, Uint8Array]));
  const sent = new Uint8Array(theirs.reduce((size, c) => size + 4 + c.length, 0));
  theirs.reduce((at, c) => (sent.set(u32(c.length), at), sent.set(c, at + 4), at + 4 + c.length), 0);
  assert.equal((await ask("/o/s/push/main?after=0", { method: "POST", body: cat(u32(first.length), first, sent) })).status, 200);
  const own = commit(null, [["readme", text("mine\n")]]);
  assert.equal((await ask("/o/t/push/main?after=0", { method: "POST", body: frame(own, text("mine\n")) })).status, 200);
  const names = contents.map((_, i) => `f${String(i).padStart(6, "0")}`);
  const directory = new Uint8Array(contents.reduce((size, _, i) => size + 8 + names[i]!.length + 32, 0));
  contents.reduce((at, c, i) => (directory.set(cat(u32(0o100644), u32(names[i]!.length), text(names[i]!), blobIdOf(c)), at), at + 8 + names[i]!.length + 32), 0);
  const answer = await ask("/o/t/adopt/trees?from=/o/s", { method: "POST", body: frame(directory) });
  assert.equal(answer.status, 200, await answer.clone().text());
  const { adopted, missing } = (await answer.json()) as { adopted: number; missing: string[] };
  assert.equal(adopted, theirs.length);
  assert.deepEqual(new Set(missing), new Set(contents.filter((_, i) => i % 2 === 1).map((c) => hex(blobIdOf(c)))));
  // What was taken over is the repository's own now, kept where the other keeps it.
  const fetched = frames(new Uint8Array(await (await ask("/o/t/fetch/objects", { method: "POST", body: [theirs[1]!, theirs[theirs.length - 1]!].map((c) => hex(blobIdOf(c))).join("\n") })).arrayBuffer()));
  assert.deepEqual(fetched.slice(1).filter((_, i) => i % 2 === 1).map((b) => new TextDecoder().decode(b)), ["content 2\n", `content ${n - 2}\n`]);
});

/// A repository of contents of 16 MiB each, pushed as zstd frames of a few hundred bytes.
async function framedContents(ask: ReturnType<typeof server>["ask"], n: number): Promise<{ ids: Uint8Array[]; tip: Uint8Array }> {
  const ids: Uint8Array[] = [];
  let parent: Uint8Array | null = null;
  for (let i = 0; i < n; i++) {
    const bytes = new Uint8Array(16 * 1024 * 1024).fill(0x5a);
    bytes.set(text(`content ${i} `));
    const c = commit(parent, [[`f${i}`, bytes]]);
    const sent = cat(Uint8Array.of(1), u32(bytes.length), new Uint8Array(zstdCompressSync(bytes)));
    const pushed = await ask(`/o/r/push/main?after=${i}&z=1`, { method: "POST", body: frame(c, sent) });
    assert.equal(pushed.status, 200, await pushed.clone().text());
    ids.push(blobIdOf(bytes));
    parent = idOf(c);
  }
  return { ids, tip: parent! };
}

test("an answer is handed over in pieces of 256 KiB at most, each made as it is asked for", async () => {
  // Round 30: readers that read 64 KB and stopped held the server's memory: 20 of a content of
  // 16 MiB kept compressed, 493 MB more of `workerd`; 8 of a `since` of 16 MiB of commits, 174 MB.
  // A content went to the runtime as one value, and a commit as parts of 512 KB of hex.
  const { ask } = server();
  const { ids: [id], tip } = await framedContents(ask, 1);
  const big = encode({ parents: [tip], rest: said("big ".padEnd(1023 * 1024, "x")), changes: [] });
  assert.equal((await ask("/o/r/push/main?after=1", { method: "POST", body: frame(big) })).status, 200);
  for (const [what, init] of [
    [`objects/${hex(id!)}`, {}],
    ["fetch/objects", { method: "POST", body: hex(id!) }],
    ["since/main?after=0", {}],
    ["since/main?after=0&inline=1048576", {}],
    ["log/main?after=-1", {}],
  ] as const) {
    const answer = await ask(`/o/r/${what}`, init);
    assert.equal(answer.status, 200, what);
    const reader = answer.body!.getReader();
    let size = 0;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      assert.ok(value.length <= 256 * 1024, `${what}: a piece of ${value.length} bytes`);
      size += value.length;
    }
    assert.ok(size > 0, what);
  }
});

test("what answers hold of contents unpacked at once is bounded, and one waits until another is read", async () => {
  // Round 30: each answer that handed over a content kept compressed unpacked it whole and held it
  // until its reader had read it: 20 readers that stopped held 20 contents of 16 MiB.
  const { ask } = server();
  const { ids } = await framedContents(ask, 3);
  // Two readers that take a piece each and stop.
  const stalled: ReadableStreamDefaultReader<Uint8Array>[] = [];
  const firsts: number[] = [];
  for (const id of ids.slice(0, 2)) {
    const answer = await ask(`/o/r/objects/${hex(id)}`);
    assert.equal(answer.status, 200);
    const reader = answer.body!.getReader();
    firsts.push((await reader.read()).value!.length);
    stalled.push(reader);
  }
  // A third waits while they hold theirs.
  let answered = false;
  const third = ask(`/o/r/objects/${hex(ids[2]!)}`).then((answer) => ((answered = true), answer));
  await new Promise((done) => setTimeout(done, 300));
  assert.equal(answered, false, "a third content was unpacked while two readers held theirs");
  // One goes away: the third is handed over, whole.
  await stalled[0]!.cancel();
  const answer = await third;
  assert.equal(answer.status, 200);
  const bytes = new Uint8Array(await answer.arrayBuffer());
  assert.equal(hex(blobIdOf(bytes)), hex(ids[2]!));
  // And the other, read to its end, is whole too.
  let size = firsts[1]!;
  for (let r = await stalled[1]!.read(); !r.done; r = await stalled[1]!.read()) size += r.value.length;
  assert.equal(size, 16 * 1024 * 1024);
});

test("an asker that stops reading is given up on before one that waits for its turn is refused", async () => {
  // Round 30: a reader that stopped held what its answer was made of as long as it held the
  // connection. Two that never read on would otherwise keep a third waiting until it is refused.
  const { ask } = server();
  const { ids } = await framedContents(ask, 3);
  const stalled: ReadableStreamDefaultReader<Uint8Array>[] = [];
  for (const id of ids.slice(0, 2)) {
    const reader = (await ask(`/o/r/objects/${hex(id)}`)).body!.getReader();
    await reader.read();
    stalled.push(reader);
  }
  const started = Date.now();
  const answer = await ask(`/o/r/objects/${hex(ids[2]!)}`);
  assert.equal(answer.status, 200, await answer.clone().text());
  assert.equal(new Uint8Array(await answer.arrayBuffer()).length, 16 * 1024 * 1024);
  const waited = Date.now() - started;
  assert.ok(waited >= 15_000 && waited < 30_000, `waited ${waited} ms`);
  // What the two were handed is cut short, not made to look whole.
  await assert.rejects(stalled[0]!.read().then(async (r) => (r.done ? assert.fail("ended as if whole") : stalled[0]!.read())));
});
test("a key taken back while its adoption is taken in parts lands between them, and the parts after are refused", async () => {
  // Round 30: on `cf dev` a key taken back 0.5 s into an adoption of five parts was taken back only
  // once all of them had landed, under it: each part, answered, made the next, and nothing else
  // the server was asked was let in between.
  const { ask, calls, watch } = server();
  const content = text("x\n");
  const first = commit(null, [["readme", content]]);
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(first, content) })).status, 200);
  const { key } = (await (await ask("/o/r/keys/w?may=write", { method: "POST" })).json()) as { key: string };
  // Three directories, each in the one above, each more than a part holds by itself.
  const trees: Uint8Array[] = [];
  for (let d = 0; d < 3; d++) {
    const n = 90_000;
    const bytes = new Uint8Array(n * 48 + (d > 0 ? 42 : 0));
    const view = new DataView(bytes.buffer);
    for (let i = 0; i < n; i++) {
      view.setUint32(i * 48, 0o100644, true);
      view.setUint32(i * 48 + 4, 8, true);
      bytes.set(text(`f${String(i).padStart(7, "0")}`), i * 48 + 8);
      bytes.set(random(32), i * 48 + 16);
    }
    if (d > 0) bytes.set(cat(u32(0o40000), u32(2), text("zz"), treeId(trees[d - 1]!)), n * 48);
    trees.push(bytes);
  }
  const events: string[] = [];
  let revoked: Promise<Response> | null = null;
  watch.crossing = () => {
    if (revoked || calls.get("adoptPart") !== 1) return;
    revoked = ask("/o/r/keys/w", { method: "DELETE" }).then((answer) => (events.push("revoked"), answer));
  };
  const answer = await ask("/o/r/adopt/trees", { method: "POST", body: frame(...[...trees].reverse()), key });
  events.push("answered");
  watch.crossing = null;
  assert.equal((await revoked!)?.status, 204);
  assert.deepEqual(events, ["revoked", "answered"]);
  assert.equal(answer.status, 403, await answer.clone().text());
  assert.ok((calls.get("adoptPart") ?? 0) < 3, `${calls.get("adoptPart")} parts were taken`);
  // The top was not taken in: a directory that names it is refused as one not handed over.
  const above = tree([["p", 0o40000, treeId(trees[2]!)]]);
  assert.equal((await ask("/o/r/adopt/trees", { method: "POST", body: frame(above) })).status, 400);
});

test("a file below an adopted directory whose id is a directory's is refused, not taken for held", async () => {
  // Thirty-seventh round: `adopt/trees` answered that nothing was missing for a file entry that
  // named a directory the repository had been handed, as if a content of that id were held.
  const { ask } = server();
  const inner = tree([["a", 0o100644, blobIdOf(text("xx"))]]);
  assert.equal((await ask("/o/r/adopt/trees", { method: "POST", body: frame(inner) })).status, 200);
  const outer = tree([["f", 0o100644, treeId(inner)]]);
  const answer = await ask("/o/r/adopt/trees", { method: "POST", body: frame(outer) });
  assert.equal(answer.status, 400, await answer.clone().text());
  assert.match(((await answer.json()) as { error: string }).error, /directory/);
});

test("an adoption names the files below a directory handed over before that the repository still lacks, and takes them over", async () => {
  // Ninetieth round: a directory holding one handed over in an earlier adoption was answered with
  // nothing missing, and a push setting it whole was then refused for a file below it.
  const { ask } = server();
  const lacking = text("never sent\n");
  const inner = tree([["n.txt", 0o100644, blobIdOf(lacking)]]);
  const outer = tree([["u", 0o040000, treeId(inner)]]);
  const missingOf = async (path: string, body: Uint8Array) => {
    const answer = await ask(path, { method: "POST", body });
    assert.equal(answer.status, 200, await answer.clone().text());
    return (await answer.json()) as { adopted: number; missing: string[] };
  };
  assert.deepEqual((await missingOf("/o/t/adopt/trees", frame(inner))).missing, [hex(blobIdOf(lacking))]);
  assert.deepEqual((await missingOf("/o/t/adopt/trees", frame(outer))).missing, [hex(blobIdOf(lacking))]);
  // And taken over from a repository that has it, as it would be with the directory below handed over too.
  const first = commit(null, [["n.txt", lacking]]);
  assert.equal((await ask("/o/s/push/main?after=0", { method: "POST", body: frame(first, lacking) })).status, 200);
  assert.deepEqual(await missingOf("/o/t/adopt/trees?from=/o/s", frame(outer)), { adopted: 1, missing: [] });
  assert.deepEqual((await missingOf("/o/t/adopt/trees", frame(outer))).missing, []);
});

test("a repository is named in lowercase letters, digits, `.`, `_` and `-`, and nothing is made under any other name", async () => {
  // Round 30: a repository was made under a name with a NUL, a line end, a space, a zero-width
  // space, a quote, a backslash or 3,000 letters in it, and `qé` and `qe` with a combining accent
  // were two repositories, as `Q` and `q` would be, where a file system or a person takes them for one.
  const { ask, calls } = server();
  const content = text("a\n");
  const first = commit(null, [["a", content]]);
  const push = (name: string) => ask(`/${name}/push/main?after=0`, { method: "POST", body: frame(first, content) });
  const refused = [
    "o/q%00",
    "o/q%0A",
    "o/q%20",
    "o/q%E2%80%8B",
    "o/q%C3%A9",
    "o/qe%CC%81",
    "o/q%22",
    "o/q%5C",
    "%00/q",
    `o/${"l".repeat(101)}`,
    "o/-q",
    "o/.q",
    "o/q.",
    "o/a..b",
    "o/Q",
    "O/q",
    "o/q%3A",
  ];
  for (const name of refused) {
    calls.clear();
    const pushed = await push(name);
    assert.equal(pushed.status, 400, `${name}: ${await pushed.clone().text()}`);
    assert.match(((await pushed.json()) as { error: string }).error, /lowercase/);
    assert.equal((await ask(`/${name}/refs/main`)).status, 400, name);
    assert.deepEqual([...calls.keys()].filter((k) => k !== "inUse"), [], `${name}: the repository was asked`);
  }
  for (const name of ["o/q", "o_1/a.b-c_d", `${"a".repeat(100)}/${"b".repeat(100)}`, "0/9-"]) {
    const pushed = await push(name);
    assert.equal(pushed.status, 200, `${name}: ${await pushed.clone().text()}`);
  }
  // Nor is anything taken over from a repository named so.
  const adopted = await ask("/o/q/adopt/trees?from=/o/Q", { method: "POST", body: frame(tree([["a", 0o100644, blobIdOf(content)]])) });
  assert.equal(adopted.status, 400, await adopted.clone().text());
});

test("a repository made before names were held to these rules, in letters of either case, is still reached by its name", async () => {
  // A repository that is in use is not turned away for a name it was given when names were not
  // checked: its writers would lose it. Only a new one is held to lowercase.
  const { ask, object } = server();
  assert.equal(await object("Legacy/Name").grant("w", "0".repeat(64), "write"), null);
  const content = text("a\n");
  const first = commit(null, [["a", content]]);
  const pushed = await ask("/Legacy/Name/push/main?after=0", { method: "POST", body: frame(first, content) });
  assert.equal(pushed.status, 200, await pushed.clone().text());
  assert.equal((await ask("/Legacy/Name/refs/main")).status, 200);
  // Its other spellings are other names, and new: refused.
  assert.equal((await ask("/legacy/Name/refs/main")).status, 400);
  assert.equal((await ask("/LEGACY/NAME/refs/main")).status, 400);
  // And one that was never used is not one in use because it was asked about.
  assert.equal((await ask("/Never/Used/refs/main")).status, 400);
  assert.equal((await ask("/Never/Used/refs/main")).status, 400);
});

test("a parameter is said once, and a push carries as many commits as it says", async () => {
  // Round 30: `commits=1&commits=5000` was a push of one commit (the first was read) and
  // `commits=5000&commits=1` was refused as too many; `after=1&after=0` read the first. A push
  // that said `commits=4096` and carried one commit was answered "a push carries a commit".
  const { ask } = server();
  const content = text("a\n");
  const first = commit(null, [["a", content]]);
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(first, content) })).status, 200);
  const second = commit(idOf(first), [["b", content]]);
  for (const query of ["commits=1&commits=5000", "commits=5000&commits=1", "after=1&after=0&commits=1", "commits=1&z=1&z=0"]) {
    const answer = await ask(`/o/r/push/main?${query.includes("after") ? "" : "after=1&"}${query}`, { method: "POST", body: frame(second) });
    assert.equal(answer.status, 400, `${query}: ${await answer.clone().text()}`);
    assert.match(((await answer.json()) as { error: string }).error, /once/, query);
  }
  assert.equal((await ask("/o/r/since/main?after=1&after=0")).status, 400);
  const short = await ask("/o/r/push/main?after=1&commits=4096", { method: "POST", body: frame(second) });
  assert.equal(short.status, 400);
  assert.match(((await short.json()) as { error: string }).error, /commits=4096.*1/);
  assert.equal((await (await ask("/o/r/refs/main")).json() as { seq: number }).seq, 1);
});

test("a union merge reads each content it needs once, and a pack a span at a time, however many paths have it", async () => {
  // Fifty-seventh round: a merge of 1,000 paths read the bucket once for every path's every side,
  // the same few contents thousands of times, and held every repository's requests for seconds.
  const { ask, reads } = server();
  const rules = text("* merge=union\n");
  const [x, a, b] = [text("x\n"), text("x\nA\n"), text("x\nB\n")];
  const names = Array.from({ length: 300 }, (_, i) => `f${String(i).padStart(4, "0")}`);
  const base = commit(null, [[".gitattributes", rules], ...names.map((n): [string, Uint8Array] => [n, x])]);
  assert.equal((await ask("/o/r/push/main", { method: "POST", body: frame(base, rules, x) })).status, 200);
  assert.equal((await ask("/o/r/push/main", { method: "POST", body: frame(commit(idOf(base), names.map((n): [string, Uint8Array] => [n, a])), a) })).status, 200);
  const stated = {
    attributes: [{ path: ".gitattributes", entry: { mode: 0o100644, id: hex(blobIdOf(rules)) } }],
    union: names.map((path) => ({ path, base: { mode: 0o100644, id: hex(blobIdOf(x)) } })),
  };
  const before = reads();
  const pushed = await ask("/o/r/push/main?stated=1", { method: "POST", body: frame(commit(idOf(base), names.map((n): [string, Uint8Array] => [n, b])), text(JSON.stringify(stated)), b) });
  const answer = (await pushed.json()) as { status?: string };
  assert.equal(pushed.status, 200, JSON.stringify(answer));
  assert.equal(answer.status, "rebased", JSON.stringify(answer));
  assert.ok(reads() - before <= 8, `${reads() - before} reads of the bucket for a merge of 300 paths of 4 contents`);
});

test("the same push merged by union, sent eight times at once, lands once and each is told that landing", async () => {
  // Fifty-ninth round: a writer that sent its push again before it heard back had it merged and
  // landed eight times, each told another commit, and the list had its line eight times.
  const { ask } = server();
  const rules = text("list merge=union\n");
  const [start, a, m] = [text("start\n"), text("start\na\n"), text("start\nm\n")];
  const base = commit(null, [[".gitattributes", rules], ["list", start]]);
  assert.equal((await ask("/o/r/push/main", { method: "POST", body: frame(base, rules, start) })).status, 200);
  assert.equal((await ask("/o/r/push/main", { method: "POST", body: frame(commit(idOf(base), [["list", a]]), a) })).status, 200);
  const stated = {
    attributes: [{ path: ".gitattributes", entry: { mode: 0o100644, id: hex(blobIdOf(rules)) } }],
    union: [{ path: "list", base: { mode: 0o100644, id: hex(blobIdOf(start)) } }],
  };
  const body = frame(commit(idOf(base), [["list", m]]), text(JSON.stringify(stated)), m);
  const answers = await Promise.all(
    Array.from({ length: 8 }, async () => {
      const pushed = await ask("/o/r/push/main?stated=1", { method: "POST", body });
      return { status: pushed.status, answer: (await pushed.json()) as { commit?: string } };
    }),
  );
  assert.deepEqual(answers.map((a) => a.status), Array(8).fill(200), JSON.stringify(answers));
  const landed = new Set(answers.map((a) => a.answer.commit));
  assert.equal(landed.size, 1, `landed as ${[...landed].join(", ")}`);
  const refs = (await (await ask("/o/r/refs/main")).json()) as { seq: number };
  assert.equal(refs.seq, 3, "the same push landed more than once");
});

test("a push refused once the server has merged it by union is not kept aside", async () => {
  // Seventy-fourth round: a chain that clashed only on a union path was kept aside as a conflict
  // there, then merged, and refused as it landed (a name beside one the ref has in another case,
  // or the key taken back meanwhile): the answer said refused, and the push stayed kept aside,
  // its commits and contents readable, as a conflict on a path the server merges.
  for (const how of ["folded name", "key taken back"]) {
    const { ask, calls, watch, object } = server();
    const rules = text("list merge=union\n");
    const [start, a, m, r] = [text("start\n"), text("start\na\n"), text("start\nm\n"), text("r\n")];
    const base = commit(null, [[".gitattributes", rules], ["list", start], ["README", r]]);
    assert.equal((await ask("/o/r/push/main", { method: "POST", body: frame(base, rules, start, r) })).status, 200);
    assert.equal((await ask("/o/r/push/main", { method: "POST", body: frame(commit(idOf(base), [["list", a]]), a) })).status, 200);
    const { key } = (await (await ask("/o/r/keys/w?may=write", { method: "POST" })).json()) as { key: string };
    const stated = {
      attributes: [{ path: ".gitattributes", entry: { mode: 0o100644, id: hex(blobIdOf(rules)) } }],
      union: [{ path: "list", base: { mode: 0o100644, id: hex(blobIdOf(start)) } }],
    };
    const u = commit(idOf(base), [["list", m]], "u");
    const chain = how === "folded name" ? [u, commit(idOf(u), [["readme", r]], "b")] : [u];
    // Taken back as the merge is about to land: after the push was kept aside as a conflict.
    let revoked = false;
    if (how === "key taken back") {
      watch.crossing = () => {
        if (revoked || calls.get("landMerged") !== 1) return;
        revoked = true;
        void object("o/r").revoke("w");
      };
    }
    const pushed = await ask(`/o/r/push/main?stated=1&commits=${chain.length}`, { method: "POST", body: frame(...chain, text(JSON.stringify(stated)), m, ...(chain.length > 1 ? [r] : [])), key });
    watch.crossing = null;
    assert.equal(revoked, how === "key taken back");
    assert.equal(pushed.status, how === "folded name" ? 400 : 403, `${how}: ${await pushed.clone().text()}`);
    const aside = (await (await ask("/o/r/divergent/main")).json()) as unknown[];
    assert.deepEqual(aside, [], `${how}: a refused push is kept aside: ${JSON.stringify(aside)}`);
  }
});

test("a push not heard back from is withdrawn: landed, it says so, and not landed, it never lands", async () => {
  // Seventy-fourth round: a push killed before it was heard back from, and its commit taken back
  // since (a reset past it), was sent again as it was noted: the commit taken back landed on the
  // ref. The workspace asks instead whether it landed, and where it did not, that it never does,
  // the first sending still on its way included.
  // Seventy-fifth round: by the sending, not by the commit alone. Withdrawn by its commit, the
  // same commit pushed again, by the workspace or by another of the store's, or by anybody with a
  // key that writes, was refused for ever; a key that writes could withdraw a push of somebody
  // else's it had seen the id of; and what a withdrawn sending carried was put in the repository.
  const { ask, calls, watch, object } = server();
  const rules = text("list merge=union\n");
  const [start, a, m] = [text("start\n"), text("start\na\n"), text("start\nm\n")];
  const base = commit(null, [[".gitattributes", rules], ["list", start]]);
  assert.equal((await ask("/o/r/push/main", { method: "POST", body: frame(base, rules, start) })).status, 200);
  const sending = (n: number) => n.toString(16).padStart(32, "0");
  const withdraw = async (id: Uint8Array, by: string, key?: string, more = "") => {
    const answer = await ask(`/o/r/withdraw/main?sent=${hex(id)}&sending=${by}${more}`, { method: "POST", ...(key ? { key } : {}) });
    return { status: answer.status, body: (await answer.json()) as { landed?: boolean; withdrawn?: boolean; onRef?: boolean; error?: string } };
  };
  // Landed: it says so, and the push sent again gets the answer it got.
  const landed = commit(idOf(base), [["list", a]], "landed");
  const first = await ask(`/o/r/push/main?after=1&sending=${sending(1)}`, { method: "POST", body: frame(landed, a) });
  assert.equal(first.status, 200);
  const firstSaid = (await first.json()) as { commit: string; seq: number };
  assert.deepEqual(await withdraw(idOf(landed), sending(1)), { status: 200, body: { landed: true } });
  const again = await ask(`/o/r/push/main?after=1&sending=${sending(1)}`, { method: "POST", body: frame(landed, a) });
  assert.equal(again.status, 200);
  const againSaid = (await again.json()) as { commit: string; seq: number };
  assert.deepEqual([againSaid.commit, againSaid.seq], [firstSaid.commit, firstSaid.seq]);
  // Not landed: withdrawn, and the sending, arriving after, is refused, and the ref is as it was;
  // nor is what it carried the repository's to read.
  const tip = async () => ((await (await ask("/o/r/refs/main")).json()) as { tip: string }).tip;
  const before = await tip();
  const secret = text("never\n");
  const never = commit(idOf(landed), [["other", secret]], "never");
  assert.deepEqual(await withdraw(idOf(never), sending(2)), { status: 200, body: { withdrawn: true } });
  assert.deepEqual(await withdraw(idOf(never), sending(2)), { status: 200, body: { withdrawn: true } }, "asked twice, the same answer");
  const late = await ask(`/o/r/push/main?after=2&sending=${sending(2)}`, { method: "POST", body: frame(never, secret) });
  assert.equal(late.status, 409);
  assert.equal(((await late.json()) as { status: string }).status, "withdrawn");
  assert.equal(await tip(), before);
  assert.equal((await ask(`/o/r/objects/${hex(blobIdOf(secret))}`)).status, 404, "what a withdrawn sending carried is not the repository's");
  // Another sending of the same commit is not that sending: it lands.
  const other = await ask(`/o/r/push/main?after=2&sending=${sending(3)}`, { method: "POST", body: frame(never, secret) });
  assert.equal(other.status, 200, await other.clone().text());
  // Asked of a commit the ref has that no push ended with: landed, not withdrawn, by the sending
  // that carried it. By another, the commit is on the ref and that sending never lands, and the
  // answer says both (ninety-sixth round: two writers made one commit object; the one whose
  // sending never came was told it had landed, and took the other's change off the ref).
  const [x1, x2] = [text("x1\n"), text("x2\n")];
  const mid = commit(idOf(never), [["x", x1]], "mid");
  const end = commit(idOf(mid), [["x", x2]], "end");
  assert.equal((await ask(`/o/r/push/main?after=3&commits=2&sending=${sending(4)}`, { method: "POST", body: frame(mid, end, x1, x2) })).status, 200);
  assert.deepEqual(await withdraw(idOf(mid), sending(4)), { status: 200, body: { landed: true } });
  assert.deepEqual(await withdraw(idOf(mid), sending(5)), { status: 200, body: { withdrawn: true, onRef: true } });
  assert.deepEqual(await withdraw(idOf(end), sending(5)), { status: 200, body: { withdrawn: true, onRef: true } });
  assert.deepEqual(await withdraw(idOf(end), sending(4)), { status: 200, body: { landed: true } });
  // Pushed again, by the sending that landed it and by another: the same answer, and to the other
  // that the commits on the ref are another sending's (ninety-eighth round: the other writer was
  // told its push landed them, and took them back off the ref as its own).
  const pushedAgain = async (by: string) =>
    (await (await ask(`/o/r/push/main?after=3&commits=2&sending=${by}`, { method: "POST", body: frame(mid, end, x1, x2) })).json()) as {
      status: string;
      commit: string;
      theirs?: boolean;
      again?: boolean;
    };
  const [own, twin] = [await pushedAgain(sending(4)), await pushedAgain(sending(6))];
  // And to both that they were there already (mizchi/newvcs#85).
  assert.deepEqual([own.status, own.commit, own.theirs, own.again], ["updated", hex(idOf(end)), undefined, true]);
  assert.deepEqual([twin.status, twin.commit, twin.theirs, twin.again], ["updated", hex(idOf(end)), true, true]);
  assert.equal(againSaid.commit && (againSaid as { theirs?: boolean }).theirs, undefined, "a sending's own push again is its own");
  // Landed with no sending named (a client before sendings): landed, whoever asks.
  const [y1] = [text("y1\n")];
  const plain = commit(idOf(end), [["y", y1]], "plain");
  assert.equal((await ask(`/o/r/push/main?after=5`, { method: "POST", body: frame(plain, y1) })).status, 200);
  assert.deepEqual(await withdraw(idOf(plain), sending(8)), { status: 200, body: { landed: true } });
  // A ref started on a commit of another: the parent its first commit brings along was never
  // landed on it, by any sending (ninety-seventh round: asked by a sending that sent nothing, the
  // start's parent was answered landed, and a workspace would take it back as its own).
  const on = async (ref: string, id: Uint8Array, by: string) => {
    const answer = await ask(`/o/r/withdraw/${ref}?sent=${hex(id)}&sending=${by}`, { method: "POST" });
    return { status: answer.status, body: await answer.json() };
  };
  const z = text("z\n");
  const n = commit(idOf(plain), [["z", z]], "n");
  assert.equal((await ask(`/o/r/push/dev?after=0&sending=${sending(9)}`, { method: "POST", body: frame(n, z) })).status, 200);
  assert.deepEqual(await on("dev", idOf(n), sending(9)), { status: 200, body: { landed: true } });
  assert.deepEqual(await on("dev", idOf(n), sending(10)), { status: 200, body: { withdrawn: true, onRef: true } });
  assert.deepEqual(await on("dev", idOf(plain), sending(10)), { status: 200, body: { withdrawn: true } });
  assert.equal((await ask(`/o/r/push/dev2?after=0&sending=${sending(11)}`, { method: "POST", body: frame(plain) })).status, 200);
  assert.deepEqual(await on("dev2", idOf(end), sending(12)), { status: 200, body: { withdrawn: true } });
  const now = await tip();
  // Withdrawn while the server merges it by union: not landed either, and not kept aside.
  const stated = {
    attributes: [{ path: ".gitattributes", entry: { mode: 0o100644, id: hex(blobIdOf(rules)) } }],
    union: [{ path: "list", base: { mode: 0o100644, id: hex(blobIdOf(start)) } }],
  };
  const merging = commit(idOf(base), [["list", m]], "merging");
  let withdrawn = false;
  watch.crossing = () => {
    if (withdrawn || calls.get("landMerged") !== 1) return;
    withdrawn = true;
    void object("o/r").withdraw(null, "main", idOf(merging), unhex(sending(6)));
  };
  const merged = await ask(`/o/r/push/main?after=1&stated=1&sending=${sending(6)}`, { method: "POST", body: frame(merging, text(JSON.stringify(stated)), m) });
  watch.crossing = null;
  assert.ok(withdrawn);
  assert.equal(merged.status, 409, await merged.clone().text());
  assert.equal(((await merged.json()) as { status: string }).status, "withdrawn");
  assert.equal(await tip(), now);
  assert.deepEqual(await (await ask("/o/r/divergent/main")).json(), []);
  // Only a key that may push may withdraw a push, and the id is a commit's, the sending 16 bytes.
  const { key } = (await (await ask("/o/r/keys/r?may=read", { method: "POST" })).json()) as { key: string };
  const x = idOf(commit(idOf(base), [["x", m]], "x"));
  assert.equal((await withdraw(x, sending(7), key)).status, 403);
  assert.equal((await ask("/o/r/withdraw/main?sent=zz&sending=" + sending(7), { method: "POST" })).status, 400);
  assert.equal((await ask(`/o/r/withdraw/main?sent=${hex(x)}`, { method: "POST" })).status, 400, "no sending");
  assert.equal((await ask(`/o/r/withdraw/main?sent=${hex(x)}&sending=zz`, { method: "POST" })).status, 400);
  assert.equal((await withdraw(x, sending(7), undefined, "&other=1")).status, 400, "a parameter it does not take");
  assert.equal((await ask(`/o/r/withdraw/main?sent=${hex(x)}&sending=${sending(7)}`, { method: "POST", body: "x" })).status, 400, "a body");
  assert.equal((await ask(`/o/r/withdraw/MAIN?sent=${hex(x)}&sending=${sending(7)}`, { method: "POST" })).status, 400, "a ref no push may begin");
  assert.equal((await ask(`/o/r/withdraw/main?sent=${hex(x)}&sending=${sending(7)}`)).status, 405);
});

test("which commits on a ref a workspace's sendings landed, asked of the server; a push sent again gets the commits it got", async () => {
  // Ninety-ninth round: a push of [d1, d2], d1 landed already by another writer's push of the same
  // commit object, was answered with d2 alone, and sent again with both, as if it had landed d1;
  // and a workspace that took the ids it sent for its own took d1 back off the ref, the other
  // writer's change with it. Which of the commits on a ref were landed there by one of its own
  // sendings is the server's to say: it knows each sending by the name the workspace gave it, and
  // the workspace keeps the names of its own.
  const { ask } = server();
  const sending = (n: number) => n.toString(16).padStart(32, "0");
  const [y, z, o, w] = [text("y\n"), text("z\n"), text("o\n"), text("w\n")];
  const base = commit(null, [["a", text("a\n")]]);
  assert.equal((await ask("/o/r/push/main", { method: "POST", body: frame(base, text("a\n")) })).status, 200);
  const own = async (ref: string, sendings: string[], ids: Uint8Array[], key?: string) => {
    const answer = await ask(`/o/r/own/${ref}`, { method: "POST", body: [...sendings, ...ids.map(hex)].join("\n") + "\n", ...(key ? { key } : {}) });
    return { status: answer.status, body: (await answer.json()) as { own?: string[]; error?: string } };
  };
  const d1 = commit(idOf(base), [["y", y]], "d1");
  const d2 = commit(idOf(d1), [["z", z]], "d2");
  assert.equal((await ask(`/o/r/push/main?after=1&sending=${sending(1)}`, { method: "POST", body: frame(d1, y) })).status, 200);
  const pushed = async () =>
    (await (await ask(`/o/r/push/main?after=1&commits=2&sending=${sending(2)}`, { method: "POST", body: frame(d1, d2, y, z) })).json()) as { status: string; commits: string[] };
  const [first, again] = [await pushed(), await pushed()];
  assert.deepEqual(first.commits, [hex(idOf(d2))]);
  assert.deepEqual(again.commits, first.commits, "sent again, the answer it got");
  assert.deepEqual(await own("main", [sending(2)], [idOf(d1), idOf(d2)]), { status: 200, body: { own: [hex(idOf(d2))] } });
  assert.deepEqual(await own("main", [sending(1)], [idOf(d1), idOf(d2)]), { status: 200, body: { own: [hex(idOf(d1))] } });
  assert.deepEqual(await own("main", [sending(1), sending(2)], [idOf(d2), idOf(d1)]), { status: 200, body: { own: [hex(idOf(d2)), hex(idOf(d1))] } });
  assert.deepEqual(await own("main", [sending(3)], [idOf(d1), idOf(d2)]), { status: 200, body: { own: [] } });
  // A sending that landed is not withdrawn, by whichever of its commits it is asked after: by the
  // first, another writer's, it was answered withdrawn, and was then refused when sent again.
  const withdrawn = async (id: Uint8Array, by: string) => (await ask(`/o/r/withdraw/main?sent=${hex(id)}&sending=${by}`, { method: "POST" })).json();
  assert.deepEqual(await withdrawn(idOf(d1), sending(2)), { landed: true });
  assert.deepEqual((await pushed()).commits, first.commits, "sent again after, the answer it got");
  // On another ref, nothing of this one's: a sending is asked after on the ref it went to.
  assert.equal((await ask(`/o/r/push/dev?after=0&commits=2&sending=${sending(4)}`, { method: "POST", body: frame(d1, d2) })).status, 200);
  assert.deepEqual(await own("dev", [sending(2)], [idOf(d1), idOf(d2)]), { status: 200, body: { own: [] } });
  assert.deepEqual(await own("dev", [sending(4)], [idOf(d1), idOf(d2)]), { status: 200, body: { own: [hex(idOf(d1)), hex(idOf(d2))] } });
  assert.deepEqual(await own("main", [sending(4)], [idOf(d1), idOf(d2)]), { status: 200, body: { own: [] } });
  // Landed on a newer tip, under ids of the server's making: those are its own.
  const other = commit(idOf(d2), [["o", o]], "other");
  assert.equal((await ask(`/o/r/push/main?after=3&sending=${sending(5)}`, { method: "POST", body: frame(other, o) })).status, 200);
  const late = commit(idOf(d2), [["w", w]], "late");
  const moved = (await (await ask(`/o/r/push/main?after=3&sending=${sending(6)}`, { method: "POST", body: frame(late, w) })).json()) as { status: string; commit: string };
  assert.equal(moved.status, "rebased");
  assert.deepEqual(await own("main", [sending(6)], [unhex(moved.commit), idOf(other)]), { status: 200, body: { own: [moved.commit] } });
  // Withdrawn, a sending landed nothing.
  const never = commit(unhex(moved.commit), [["n", text("n\n")]], "never");
  assert.equal((await ask(`/o/r/withdraw/main?sent=${hex(idOf(never))}&sending=${sending(7)}`, { method: "POST" })).status, 200);
  assert.deepEqual(await own("main", [sending(7)], [idOf(never)]), { status: 200, body: { own: [] } });
  // A key that reads may ask; what is asked is held to the form of sendings and ids.
  const { key } = (await (await ask("/o/r/keys/r?may=read", { method: "POST" })).json()) as { key: string };
  assert.equal((await own("main", [sending(2)], [idOf(d2)], key)).status, 200);
  assert.equal((await ask("/o/r/own/main", { method: "POST", body: "zz\n" })).status, 400);
  assert.equal((await ask("/o/r/own/main", { method: "GET" })).status, 405);
  assert.equal((await ask("/o/r/own/a..b", { method: "POST", body: "" })).status, 400);
  assert.deepEqual(await own("MAIN", [sending(2)], [idOf(d2)]), { status: 200, body: { own: [] } });
  assert.equal((await ask("/o/r/own/main?x=1", { method: "POST", body: "" })).status, 400);
});

test("a sending is withdrawn whole, whichever of its commits names it, and landed on a newer tip is landed", async () => {
  // Seventy-sixth round: withdrawn by a commit in its middle, a sending still landed, its first
  // commit on the ref under a 200; and a push made again on a newer tip, asked after by a commit
  // of it as it was sent, was answered withdrawn and its sending refused nothing after.
  const { ask } = server();
  const sending = (n: number) => n.toString(16).padStart(32, "0");
  const withdraw = async (id: Uint8Array, by: string) => {
    const answer = await ask(`/o/r/withdraw/main?sent=${hex(id)}&sending=${by}`, { method: "POST" });
    return { status: answer.status, body: (await answer.json()) as { landed?: boolean; withdrawn?: boolean } };
  };
  const tip = async () => ((await (await ask("/o/r/refs/main")).json()) as { tip: string }).tip;
  const start = text("start\n");
  const base = commit(null, [["a", start]]);
  assert.equal((await ask("/o/r/push/main", { method: "POST", body: frame(base, start) })).status, 200);
  // Withdrawn by its first commit before it came: none of it lands.
  const [n1, n2] = [text("n1\n"), text("n2\n")];
  const m1 = commit(idOf(base), [["n", n1]], "m1");
  const m2 = commit(idOf(m1), [["n", n2]], "m2");
  assert.deepEqual(await withdraw(idOf(m1), sending(1)), { status: 200, body: { withdrawn: true } });
  const late = await ask(`/o/r/push/main?after=1&commits=2&sending=${sending(1)}`, { method: "POST", body: frame(m1, m2, n1, n2) });
  assert.equal(late.status, 409, await late.clone().text());
  assert.equal(((await late.json()) as { status: string }).status, "withdrawn");
  assert.equal(await tip(), hex(idOf(base)));
  // Another writer moves the ref; a push of two commits lands on its tip, made again.
  const q = text("q\n");
  assert.equal((await ask(`/o/r/push/main?after=1&sending=${sending(2)}`, { method: "POST", body: frame(commit(idOf(base), [["q", q]], "q"), q) })).status, 200);
  const [p1, p2] = [text("p1\n"), text("p2\n")];
  const k1 = commit(idOf(base), [["p", p1]], "k1");
  const k2 = commit(idOf(k1), [["p", p2]], "k2");
  const moved = await ask(`/o/r/push/main?after=1&commits=2&sending=${sending(3)}`, { method: "POST", body: frame(k1, k2, p1, p2) });
  assert.equal(moved.status, 200, await moved.clone().text());
  assert.equal(((await moved.json()) as { status: string }).status, "rebased");
  const now = await tip();
  for (const sent of [k1, k2]) assert.deepEqual(await withdraw(idOf(sent), sending(3)), { status: 200, body: { landed: true } }, "landed on a newer tip");
  const again = await ask(`/o/r/push/main?after=1&commits=2&sending=${sending(3)}`, { method: "POST", body: frame(k1, k2, p1, p2) });
  assert.equal(again.status, 200, "the same sending again gets the answer it got");
  assert.equal(await tip(), now);
  // Refused as a conflict and kept aside, then withdrawn: not kept aside any more.
  const clash = commit(idOf(base), [["q", text("mine\n")]], "clash");
  const refused = await ask(`/o/r/push/main?after=1&sending=${sending(4)}`, { method: "POST", body: frame(clash, text("mine\n")) });
  assert.equal(refused.status, 409, await refused.clone().text());
  assert.equal(((await (await ask("/o/r/divergent/main")).json()) as unknown[]).length, 1);
  assert.deepEqual(await withdraw(idOf(clash), sending(4)), { status: 200, body: { withdrawn: true } });
  assert.deepEqual(await (await ask("/o/r/divergent/main")).json(), []);
  assert.equal((await ask(`/o/r/commits/${hex(idOf(clash))}`)).status, 404);
});

test("an answer to since with contents inline lets other requests go between its commits", async () => {
  // Seventy-fourth round: one `since?after=0&inline=1` over commits of 100,000 paths held every
  // repository's requests for 2.2 s in one stretch, where the same without `inline` let them go
  // between its pages: each commit was decoded, and each of its changes looked at, at a go.
  const { ask } = server();
  const contents = Array.from({ length: 50 }, (_, i) => text(`${i}\n`));
  let parent: Uint8Array | null = null;
  for (let k = 0; k < 3; k++) {
    const files = Array.from({ length: 30_000 }, (_, i): [string, Uint8Array] => [`d${i % 300}/f${k}_${i}`, contents[i % 50]!]);
    const c = commit(parent, files, `many${k}`);
    const pushed = await ask(`/o/r/push/main?after=${k}`, { method: "POST", body: frame(c, ...(k === 0 ? contents : [])) });
    assert.equal(pushed.status, 200, await pushed.clone().text());
    parent = idOf(c);
  }
  let ticks = 0;
  let ticking = true;
  const tick = () => {
    if (!ticking) return;
    ticks++;
    setTimeout(tick, 0);
  };
  setTimeout(tick, 0);
  let before: number;
  try {
    const asked = await ask("/o/r/since/main?after=0&inline=1048576");
    assert.equal(asked.status, 200);
    before = ticks;
    const answer = new Uint8Array(await asked.arrayBuffer());
    // The answer reads the commits as they were kept, all of them.
    const length = new DataView(answer.buffer).getUint32(0, true);
    const said = JSON.parse(new TextDecoder().decode(answer.subarray(4, 4 + length))) as { since: { seq: number }[] };
    assert.deepEqual(said.since.map((s) => s.seq), [1, 2, 3]);
    // And the contents the commits name come after it, the fifty of them.
    assert.ok(answer.length > 4 + length);
  } finally {
    ticking = false;
  }
  assert.ok(before >= 4, `other work had ${before} turns while the answer was worked out`);
});

test("a push of many directories set whole reads what the ref holds set whole by its index, not all of it for each", async () => {
  // Eightieth round: each directory a push set took out what the ref held set whole at and below
  // its path in one statement whose `OR` SQLite could not answer by the table's key: it read every
  // directory the ref held set whole, for each one the push set. 20,000 such directories took
  // 17 s, 40,000 took 62 s, every other repository waiting, and a push of 1,000 on a ref holding
  // 20,000 took three times what it took on a ref holding none.
  const { ask, object } = server();
  const file = text("c\n");
  const first = commit(null, [["readme", file]]);
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(first, file) })).status, 200);
  const directory = tree([["c.txt", 0o100644, blobIdOf(file)]]);
  assert.deepEqual(await (await ask("/o/r/adopt/trees", { method: "POST", body: frame(directory) })).json(), { adopted: 0, missing: [] });
  const linking = (parent: Uint8Array, from: number) =>
    encode({ parents: [parent], rest: said(`links ${from}`), changes: Array.from({ length: 200 }, (_, i) => ({ path: text(`l${from + i}`), entry: { mode: 0o40000, id: treeId(directory) } })) });
  const one = linking(idOf(first), 0);
  assert.equal((await ask("/o/r/push/main?after=1", { method: "POST", body: frame(one) })).status, 200);
  // How SQLite answers each statement of the second push.
  const held = (object("o/r") as unknown as { inner: { ctx: { storage: ReturnType<typeof storage> } } }).inner.ctx.storage;
  const exec = held.sql.exec;
  // Each statement that reads every directory the ref holds set whole (a scan, or a search by the
  // ref alone), and how many times it ran.
  const whole = new Map<string, number>();
  held.sql.exec = <T>(query: string, ...args: unknown[]) => {
    if (/^\s*(SELECT|DELETE|UPDATE|INSERT)/i.test(query) && !query.includes(";")) {
      for (const row of held.db.prepare(`EXPLAIN QUERY PLAN ${query}`).all(...(args.map((a) => (a instanceof ArrayBuffer ? new Uint8Array(a) : a)) as never[])) as { detail: string }[]) {
        if (/^SCAN ref_dirs\b|^SEARCH ref_dirs USING PRIMARY KEY \(ref=\?\)$/.test(row.detail)) {
          const key = query.replace(/\s+/g, " ");
          whole.set(key, (whole.get(key) ?? 0) + 1);
        }
      }
    }
    return exec.call(held.sql, query, ...args) as never;
  };
  try {
    const two = linking(idOf(one), 200);
    assert.equal((await ask("/o/r/push/main?after=2", { method: "POST", body: frame(two) })).status, 200);
  } finally {
    held.sql.exec = exec;
  }
  // Once a push, where the push asks what the ref holds in all, and never once for each directory.
  assert.deepEqual(
    [...whole].filter(([, n]) => n > 1),
    [],
  );
});

test("a push that sets a directory whole carries only the files of it, by name, refused before any is hashed", async () => {
  // Eighty-ninth round: what a push may carry beside what its commits name was counted as the
  // files below each directory it sets, once per path, and not held to their names: one link to
  // a tree of 3,000 directories, each the same tree of 64 files, made room for 192,000 contents
  // nothing named; 190,000 of them were hashed and kept, readable by id, while every other
  // repository waited 4 s.
  const { ask } = server();
  const files = Array.from({ length: 4 }, (_, i) => text(`file ${i}\n`));
  const leaf = tree(files.map((f, i) => [`f${i}`, 0o100644, blobIdOf(f)] as [string, number, Uint8Array]));
  const top = tree(Array.from({ length: 50 }, (_, i) => [`d${i}`, 0o40000, treeId(leaf)] as [string, number, Uint8Array]));
  assert.equal((await ask("/o/w/adopt/trees", { method: "POST", body: frame(top, leaf) })).status, 200);
  const setting = (extra: [string, Uint8Array][] = []) =>
    encode({
      parents: [],
      rest: said("set"),
      changes: [{ path: text("lib"), entry: { mode: 0o40000, id: treeId(top) } }, ...extra.map(([path, bytes]) => ({ path: text(path), entry: { mode: 0o100644, id: blobIdOf(bytes) } }))],
    } satisfies Commit);
  // Many nothing names, past the four files the directory holds: refused by count, unread.
  const strays = Array.from({ length: 150 }, (_, i) => text(`stray ${i}\n`));
  const many = await ask("/o/w/push/main?after=0", { method: "POST", body: frame(setting(), ...files, ...strays) });
  assert.equal(many.status, 413, await many.clone().text());
  assert.match(((await many.json()) as { error: string }).error, /contents its commits name/);
  // One, within the count of what the push may carry: refused by name.
  const one = await ask("/o/w/push/main?after=0", { method: "POST", body: frame(setting([["a", text("a\n")]]), text("a\n"), files[0]!, text("stray\n")) });
  assert.equal(one.status, 400, await one.clone().text());
  assert.match(((await one.json()) as { error: string }).error, /no commit of the push names/);
  assert.equal((await ask(`/o/w/objects/${hex(blobIdOf(text("stray\n")))}`)).status, 404);
  assert.equal((await ask("/o/w/refs/main")).status, 404);
  // The files of the directory, and what the commit names: taken.
  const taken = await ask("/o/w/push/main?after=0", { method: "POST", body: frame(setting([["a", text("a\n")]]), text("a\n"), ...files) });
  assert.equal(taken.status, 200, await taken.clone().text());
});
