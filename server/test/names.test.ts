// Names as the server reads them from what a client sends, through the Worker itself, on the
// node stand-in of a Durable Object (`test/durable.ts`): no port, no running server.
//
// Twenty-fourth round: a name that starts with U+FEFF was read as the name without it (a
// `TextDecoder` drops a leading byte-order mark unless told not to). So `﻿foo` was taken
// for `foo` itself: beside it as a spelling the ref already held, as the `foo` a removal forgot,
// and as the `.gitattributes` whose rules merged a file. And a directory set whole was held to the
// ref's spellings one level down and no further.

import assert from "node:assert/strict";
import { test } from "node:test";
import { blake3 } from "@noble/hashes/blake3.js";
import { blobIdOf, encode, hex, idOf, type Commit } from "../src/commit.ts";
import { bucket, registerWorkerd, storage, stub } from "./durable.ts";

registerWorkerd();
const { Repo } = await import("../src/repo.ts");
const worker = (await import("../src/index.ts")).default;

const KEY = "names-test-key-not-a-secret";
const objects = new Map<string, object>();
const env = {
  NV_ADMIN: KEY,
  OBJECTS: bucket(),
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
const u32 = (n: number) => new Uint8Array(new Uint32Array([n]).buffer);
const joined = (parts: Uint8Array[]) => {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
};
const frame = (parts: Uint8Array[]) => joined(parts.flatMap((p) => [u32(p.length), p]));
const BOM = "﻿";
let n = 0;
let repos = 0;
const fresh = () => `t/names-${++repos}`;
/// A commit of `changes` (a path and its text, or null to remove it) on `parent`.
function commit(parent: Uint8Array | null, changes: [string, string | null][]): Uint8Array {
  n += 1;
  const rest = text(`author t <t@example.com> ${n} +0000\ncommitter t <t@example.com> ${n} +0000\n\nm${n}\n`);
  const list: Commit["changes"] = changes.map(([path, body]) => ({ path: text(path), entry: body === null ? null : { mode: 0o100644, id: blobIdOf(text(body)) } }));
  return encode({ parents: parent ? [parent] : [], rest, changes: list });
}
const call = (path: string, body: Uint8Array) => worker.fetch(new Request(`http://server/${path}`, { method: "POST", body, headers: { authorization: `Bearer ${KEY}` } }) as never, env as never);
/// Push `commits` and the texts they name, standing on the ref's `after`th commit.
async function push(repo: string, after: number, commits: Uint8Array[], bodies: string[], stated?: object): Promise<{ status: number; answer: { status?: string; error?: string } }> {
  const parts = [...commits, ...(stated ? [text(JSON.stringify(stated))] : []), ...bodies.map((b) => joined([Uint8Array.of(0), text(b)]))];
  const response = await call(`${repo}/push/main?after=${after}&commits=${commits.length}&z=1${stated ? "&stated=1" : ""}`, frame(parts));
  return { status: response.status, answer: (await response.json()) as { status?: string; error?: string } };
}

test("a name that starts with a byte-order mark is not the name without it", async () => {
  for (const [first, second] of [
    ["foo", `${BOM}foo`],
    [`${BOM}foo`, "foo"],
    ["d/x", `${BOM}d/y`],
  ] as const) {
    const repo = fresh();
    const c0 = commit(null, [[first, "1\n"]]);
    assert.equal((await push(repo, 0, [c0], ["1\n"])).answer.status, "updated");
    // To a file system that ignores U+FEFF, as macOS does, the two are one name; to Git they are two.
    const refused = await push(repo, 1, [commit(idOf(c0), [[second, "2\n"]])], ["2\n"]);
    assert.equal(refused.status, 400, `${JSON.stringify(second)} was taken beside ${JSON.stringify(first)}: ${JSON.stringify(refused.answer)}`);
    assert.match(refused.answer.error ?? "", /macOS and Windows take for/);
  }
});

test("removing a name with a byte-order mark does not forget the name without it", async () => {
  for (const [kept, removed, added] of [
    ["foo", `${BOM}foo`, "FOO"],
    ["d/x", `${BOM}d/x`, "D/y"],
  ] as const) {
    const repo = fresh();
    const c0 = commit(null, [[kept, "1\n"]]);
    await push(repo, 0, [c0], ["1\n"]);
    const c1 = commit(idOf(c0), [[removed, null]]);
    const gone = await push(repo, 1, [c1], []);
    // The ref holds no such path: whatever is said of the removal, `kept` is still there.
    const at = gone.status === 200 ? 2 : 1;
    const parent = gone.status === 200 ? idOf(c1) : idOf(c0);
    const twin = await push(repo, at, [commit(parent, [[added, "2\n"]])], ["2\n"]);
    assert.equal(twin.status, 400, `${added} was taken beside ${kept} once ${JSON.stringify(removed)} was removed: ${JSON.stringify(twin.answer)}`);
  }
});

test("the rules of a file named with a byte-order mark before `.gitattributes` are not the tree's", async () => {
  const repo = fresh();
  const rules = "* merge=union\n";
  const c0 = commit(null, [
    [`${BOM}.gitattributes`, rules],
    ["f", "base\n"],
  ]);
  await push(repo, 0, [c0], [rules, "base\n"]);
  assert.equal((await push(repo, 1, [commit(idOf(c0), [["f", "base\ntheirs\n"]])], ["base\ntheirs\n"])).answer.status, "updated");
  // A writer that read those rules as `.gitattributes`, as Git never would, asks for a union merge.
  const stated = { attributes: [{ path: ".gitattributes", entry: { mode: 0o100644, id: hex(blobIdOf(text(rules))) } }], union: [{ path: "f", base: { mode: 0o100644, id: hex(blobIdOf(text("base\n"))) } }] };
  const stale = await push(repo, 1, [commit(idOf(c0), [["f", "base\nmine\n"]])], ["base\nmine\n", rules, "base\n"], stated);
  assert.equal(stale.answer.status, "conflict", `merged by rules Git does not read: ${JSON.stringify(stale.answer)}`);
});

// Ninety-fourth round (the server's adversary): the names a push states, its `.gitattributes`
// entries and its union paths, were not held to what a tree may have. At `.git/...`, `../...`, `/...`
// or 2,000 bytes long, the push landed and the stated content was kept and readable.
test("a push's statement is held to the names a tree may have", async () => {
  for (const [kind, path] of [
    ["attributes", ".git/.gitattributes"],
    ["attributes", "../x/.gitattributes"],
    ["attributes", "/abs/.gitattributes"],
    ["attributes", "a\u0000b/.gitattributes"],
    ["attributes", ".nv/.gitattributes"],
    ["attributes", `${"d".repeat(2000)}/.gitattributes`],
    ["union", ".git/L"],
    ["union", "../L"],
  ] as const) {
    const repo = fresh();
    const c0 = commit(null, [["f", "base\n"]]);
    await push(repo, 0, [c0], ["base\n"]);
    const said = "# stated\n";
    const stated = {
      attributes: kind === "attributes" ? [{ path, entry: { mode: 0o100644, id: hex(blobIdOf(text(said))) } }] : [],
      union: kind === "union" ? [{ path, base: { mode: 0o100644, id: hex(blobIdOf(text(said))) } }] : [],
    };
    const answer = await push(repo, 1, [commit(idOf(c0), [["f", "base\nmine\n"]])], ["base\nmine\n", said], stated);
    assert.equal(answer.status, 400, `${kind} at ${JSON.stringify(path.slice(0, 30))}: ${JSON.stringify(answer.answer)}`);
  }
});

test("names deep in a linked directory are held to the ref's spellings; a commit of another repository in it is no directory", async () => {
  const blob = (s: string) => blobIdOf(text(s));
  const tree = (entries: [string, number, Uint8Array][]) => joined(entries.flatMap(([name, mode, id]) => [u32(mode), u32(text(name).length), text(name), id]));
  const treeId = (bytes: Uint8Array) => blake3(joined([Uint8Array.of(2), bytes]));
  const sub = Uint8Array.from([...new Uint8Array(20).fill(0x12), ...new Uint8Array(12)]);
  const t = tree([["q", 0o100644, blob("q\n")]]);
  const s = tree([
    ["m", 0o160000, sub],
    ["r", 0o100644, blob("r\n")],
    ["t", 0o40000, treeId(t)],
  ]);
  const top = tree([
    ["s", 0o40000, treeId(s)],
    ["x", 0o100644, blob("x\n")],
  ]);
  for (const [added, refused] of [
    ["d/s/R", true],
    ["d/s/t/Q", true],
    ["d/s/T/new", true],
    ["d/s/M", true],
    ["d/s/new", false],
    ["d/s/t/new", false],
  ] as const) {
    const repo = fresh();
    assert.equal((await call(`${repo}/adopt/trees`, frame([t, s, top]))).status, 200);
    const link = encode({ parents: [], rest: text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nlink\n"), changes: [{ path: text("d"), entry: { mode: 0o40000, id: treeId(top) } }] });
    const linked = await push(repo, 0, [link], ["q\n", "r\n", "x\n"]);
    assert.equal(linked.answer.status, "updated", JSON.stringify(linked.answer));
    const pushed = await push(repo, 1, [commit(idOf(link), [[added, "new\n"]])], ["new\n"]);
    assert.equal(pushed.status === 400, refused, `${added}: ${JSON.stringify(pushed.answer)}`);
  }
});

// Twenty-fifth round: a removal was held to nothing. A stale writer's removal of `D`, where the ref
// holds `d/a`, landed as a change to a path nobody had touched, beside an edit of `d/a` that a
// file system folding case takes it to remove; and one push of 200,000 removals of paths that
// never were held the repository for as long as it took.
test("a removal is of a path the ref holds, under the spelling it holds it", async () => {
  const repo = fresh();
  const c0 = commit(null, [
    ["d/a", "base\n"],
    ["top", "t\n"],
  ]);
  assert.equal((await push(repo, 0, [c0], ["base\n", "t\n"])).answer.status, "updated");
  assert.equal((await push(repo, 1, [commit(idOf(c0), [["d/a", "edited\n"]])], ["edited\n"])).answer.status, "updated");
  const twin = await push(repo, 1, [commit(idOf(c0), [["D", null]])], []);
  assert.equal(twin.status, 400, `the removal of \`D\` landed: ${JSON.stringify(twin.answer)}`);
  assert.match(twin.answer.error ?? "", /`d`, which macOS and Windows take for `D`/);
  const never = await push(repo, 1, [commit(idOf(c0), [["never", null]])], []);
  assert.equal(never.status, 400, `the removal of a path that never was landed: ${JSON.stringify(never.answer)}`);
  assert.match(never.answer.error ?? "", /removes `never`, which the ref does not have/);
  // What the ref holds is removed, rebased or not; and what a chain adds, a later commit of it removes.
  const added = commit(idOf(c0), [["new", "n\n"]]);
  assert.equal((await push(repo, 1, [added, commit(idOf(added), [["new", null], ["top", null]])], ["n\n"])).answer.status, "rebased");
});

test("a removal below a linked directory is of what the directory holds", async () => {
  const blob = (s: string) => blobIdOf(text(s));
  const tree = (entries: [string, number, Uint8Array][]) => joined(entries.flatMap(([name, mode, id]) => [u32(mode), u32(text(name).length), text(name), id]));
  const treeId = (bytes: Uint8Array) => blake3(joined([Uint8Array.of(2), bytes]));
  const s = tree([["r", 0o100644, blob("r\n")]]);
  const top = tree([["s", 0o40000, treeId(s)]]);
  for (const [removed, ok] of [
    ["d/s/r", true],
    ["d/s/R", false],
    ["d/s/x", false],
  ] as const) {
    const repo = fresh();
    assert.equal((await call(`${repo}/adopt/trees`, frame([s, top]))).status, 200);
    const link = encode({ parents: [], rest: text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nlink\n"), changes: [{ path: text("d"), entry: { mode: 0o40000, id: treeId(top) } }] });
    assert.equal((await push(repo, 0, [link], ["r\n"])).answer.status, "updated");
    const gone = await push(repo, 1, [commit(idOf(link), [[removed, null]])], []);
    assert.equal(gone.status === 200, ok, `${removed}: ${JSON.stringify(gone.answer)}`);
  }
});
