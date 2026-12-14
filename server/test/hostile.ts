// What a writer who means harm can send, against a running server
// (`pnpm dev`, then `NV_SERVER=http://localhost:PORT node test/hostile.ts`).
//
// A commit is bytes from a client, and every client that syncs writes the
// paths it names. So a commit that names a path no tree may have, or
// contents the repository was never given, is refused here, before it is
// anyone's history; and an upload that is not what it says it is cannot
// touch what is already stored.

import assert from "node:assert/strict";
import { blake3 } from "@noble/hashes/blake3.js";
import { blobHasher, blobIdOf, encode, hex, idOf, type Commit } from "../src/commit.ts";
import { request as httpRequest } from "node:http";
import { admin } from "./key.ts";

const server = process.env.NV_SERVER ?? "http://localhost:8799";
const stamp = Date.now();
const repo = `t/hostile-${stamp}`;
const text = (s: string) => new TextEncoder().encode(s);
const u32 = (n: number) => new Uint8Array(new Uint32Array([n]).buffer);
const frame = (...parts: Uint8Array[]) => {
  const all = parts.flatMap((p) => [u32(p.length), p]);
  const out = new Uint8Array(all.reduce((n, p) => n + p.length, 0));
  all.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
};
const rest = text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nm\n");
const commit = (parent: string | null, changes: Commit["changes"]) => encode({ parents: parent ? [Uint8Array.from(parent.match(/../g)!.map((b) => parseInt(b, 16)))] : [], rest, changes });
const push = (ref: string, ...parts: Uint8Array[]) => fetch(`${server}/${repo}/push/${ref}`, { method: "POST", body: frame(...parts) });
const tip = async () => ((await (await fetch(`${server}/${repo}/refs/main`)).json()) as { tip: string; seq: number });

const good = text("good\n");
const started = (await (await push("main", commit(null, [{ path: text("a.txt"), entry: { mode: 0o100644, id: blobIdOf(good) } }]), good)).json()) as { status: string };
assert.equal(started.status, "updated");
const before = await tip();

// ---------------------------------------------------------------- paths no tree may have
const bytes = (...b: number[]) => Uint8Array.from(b);
const paths: [string, Uint8Array][] = [
  ["empty", text("")],
  ["a directory, not a file", text("d/")],
  ["above the workspace", text("../escape.txt")],
  ["above, by way of a directory", text("src/../../escape.txt")],
  ["a dot", text("./a.txt")],
  ["two slashes", text("a//b")],
  ["from the root", text("/etc/hosts")],
  ["Git's own directory", text(".git/hooks/pre-commit")],
  ["Git's own directory, in capitals", text("sub/.GIT/config")],
  ["nv's own directory", text(".nv/workspace")],
  ["a NUL", bytes(0x61, 0, 0x62)],
  ["not text", bytes(0x61, 0xff, 0x62)],
  ["a name of 300 bytes", text("x".repeat(300))],
  ["a path of 5,000 bytes", text(Array.from({ length: 100 }, () => "x".repeat(49)).join("/"))],
];
for (const [what, path] of paths) {
  const refused = await push("main", commit(before.tip, [{ path, entry: { mode: 0o100644, id: blobIdOf(good) } }]), good);
  assert.equal(refused.status, 400, `a path that is ${what} was taken`);
}
// A link where Git looks for `.gitmodules`, under any name a file system takes for it (twelfth
// round): Git reads that file from wherever a link leads, and every ref here is exported to Git.
for (const path of [".gitmodules", "sub/.GITMODULES", "gitmod~1", ".gitmodules. "]) {
  const refused = await push("main", commit(before.tip, [{ path: text(path), entry: { mode: 0o120000, id: blobIdOf(good) } }]), good);
  assert.equal(refused.status, 400, `a link at ${path} was taken`);
  assert.match(((await refused.json()) as { error: string }).error, /gitmodules/);
}
// A mode no file has, and one path named twice.
assert.equal((await push("main", commit(before.tip, [{ path: text("m.txt"), entry: { mode: 0, id: blobIdOf(good) } }]), good)).status, 400);
assert.equal((await push("main", commit(before.tip, [{ path: text("m.txt"), entry: { mode: 0o100777, id: blobIdOf(good) } }]), good)).status, 400);
const twice = [{ path: text("t.txt"), entry: { mode: 0o100644, id: blobIdOf(good) } }, { path: text("t.txt"), entry: null }];
assert.equal((await push("main", commit(before.tip, twice), good)).status, 400);
// A ref's name is a name.
for (const ref of ["odd ref", "x\u2603", "semi;colon"]) {
  const refused = await fetch(`${server}/${repo}/push/${encodeURIComponent(ref)}`, { method: "POST", body: frame(commit(null, [{ path: text("a.txt"), entry: { mode: 0o100644, id: blobIdOf(good) } }]), good) });
  assert.equal(refused.status, 400, `a ref named ${JSON.stringify(ref)} was taken`);
}

// ---------------------------------------------------------------- contents never given
const never = text("nobody sent these bytes\n");
const naming = await push("main", commit(before.tip, [{ path: text("new.txt"), entry: { mode: 0o100644, id: blobIdOf(never) } }]));
assert.equal(naming.status, 400, "a commit that names contents the repository does not have was taken");
// Nothing of all that moved the ref, and a writer who means well is not in anyone's way.
assert.deepEqual(await tip(), before);
const fine = text("fine\n");
const after = (await (await push("main", commit(before.tip, [{ path: text("b.txt"), entry: { mode: 0o100755, id: blobIdOf(fine) } }]), fine)).json()) as { status: string };
assert.equal(after.status, "updated");

// ---------------------------------------------------------------- an upload that is not what it says
const large = new Uint8Array(1_500_000);
for (let i = 0; i < large.length; i += 997) large[i] = (i / 997) % 251;
const hasher = blobHasher();
hasher.update(large);
const id = hex(hasher.digest());
assert.equal((await fetch(`${server}/${repo}/objects/${id}`, { method: "PUT", body: large })).status, 204);
// From another repository, under the same name, bytes that are not those bytes.
const other = `t/hostile-other-${stamp}`;
const wrong = await fetch(`${server}/${other}/objects/${id}`, { method: "PUT", body: text("garbage") });
assert.equal(wrong.status, 400);
const still = await fetch(`${server}/${repo}/objects/${id}`);
assert.equal(still.status, 200, "what was stored is still there");
assert.deepEqual(new Uint8Array(await still.arrayBuffer()), large);
// And the other repository was not given it by trying.
assert.equal((await fetch(`${server}/${other}/objects/${id}`)).status, 404);
// The right bytes, sent again by someone else, are taken, and stored once.
assert.equal((await fetch(`${server}/${other}/objects/${id}`, { method: "PUT", body: large })).status, 204);
assert.deepEqual(new Uint8Array(await (await fetch(`${server}/${other}/objects/${id}`)).arrayBuffer()), large);
// A method the route does not take is refused, not answered as a read (sixteenth round: DELETE
// and PATCH of an object came back 200 with its bytes). And a malformed address names the shape
// it should have, once.
for (const method of ["DELETE", "PATCH", "POST"]) {
  const refused = await fetch(`${server}/${repo}/objects/${id}`, { method });
  assert.equal(refused.status, 405, method);
  assert.equal(refused.headers.get("allow"), "GET, HEAD, PUT", method);
}
const shape = (await (await fetch(`${server}/${repo}/objects`)).json()) as { error: string };
assert.equal(shape.error, "expected /<owner>/<repo>/<operation>/<name>");
// ---------------------------------------------------------------- directories set whole
// A tree, as nv writes one: mode, name length, name, id; names in order.
const tree = (...entries: [number, Uint8Array, Uint8Array][]) =>
  Uint8Array.from(entries.flatMap(([mode, name, id]) => [...u32(mode), ...u32(name.length), ...name, ...id]));
const treeId = (bytes: Uint8Array) => {
  const hasher = blake3.create();
  hasher.update(Uint8Array.of(2));
  hasher.update(bytes);
  return hasher.digest();
};
const adopt = (...trees: Uint8Array[]) => fetch(`${server}/${repo}/adopt/trees`, { method: "POST", body: frame(...trees) });
const payload = text("planted\n");
// Names that a checkout would write outside the workspace, or into Git's directory or nv's own.
const names: [string, Uint8Array][] = [
  ["above the workspace", text("../../outside/pwned")],
  ["Git's hooks, from above", text("../.git/hooks/pre-commit")],
  ["a path, not a name", text("a/b")],
  ["two dots", text("..")],
  ["empty", text("")],
  ["Git's directory", text(".git")],
  ["Git's directory, with a dot NTFS drops", text(".git.")],
  ["Git's directory, with a character HFS+ ignores", text(".g\u200cit")],
  ["Git's directory, as NTFS's short name", text("GIT~1")],
  ["Git's directory, in full-width letters", text(".\uff47it")],
  ["nv's directory", text(".NV")],
];
for (const [what, name] of names) {
  const bad = tree([0o100755, name, blobIdOf(payload)]);
  assert.equal((await adopt(bad)).status, 400, `a tree naming an entry that is ${what} was taken`);
  const refused = await push("main", commit(before.tip, [{ path: text("d"), entry: { mode: 0o40000, id: treeId(bad) } }]));
  assert.equal(refused.status, 400, `a commit setting a directory named ${what} was taken`);
}
// Two entries of one name, entries out of order, and modes no file has.
assert.equal((await adopt(tree([0o100644, text("same"), blobIdOf(payload)], [0o40000, text("same"), blobIdOf(payload)]))).status, 400);
assert.equal((await adopt(tree([0o100644, text("b"), blobIdOf(payload)], [0o100644, text("a"), blobIdOf(payload)]))).status, 400);
assert.equal((await adopt(tree([0, text("m"), blobIdOf(payload)]))).status, 400);
assert.equal((await adopt(tree([0o104755, text("m"), blobIdOf(payload)]))).status, 400);
assert.deepEqual(await tip(), (await tip()));
// A directory's id given to a file, and a file's to a directory: refused, and the ref can still be synced.
const ok = tree([0o100644, text("in.txt"), blobIdOf(good)]);
// One directory named twice: refused as that, not as a circle (eighty-fifth round).
const named2 = await adopt(ok, ok);
assert.equal(named2.status, 400);
assert.match(((await named2.json()) as { error: string }).error, /more than once/);
assert.equal((await adopt(ok)).status, 200);
const now = await tip();
assert.equal((await push("main", commit(now.tip, [{ path: text("f.txt"), entry: { mode: 0o100644, id: treeId(ok) } }]))).status, 400);
assert.equal((await push("main", commit(now.tip, [{ path: text("g"), entry: { mode: 0o40000, id: blobIdOf(payload) } }]))).status, 400);
assert.deepEqual(await tip(), now);
const honest = (await (await push("main", commit(now.tip, [{ path: text("d"), entry: { mode: 0o40000, id: treeId(ok) } }]))).json()) as { status: string };
assert.equal(honest.status, "updated");
const fetched = await fetch(`${server}/${repo}/fetch/trees`, { method: "POST", body: hex(treeId(ok)) + "\n" });
assert.equal(fetched.status, 200);
assert.equal((await fetch(`${server}/${repo}/fetch/trees`, { method: "POST", body: hex(blobIdOf(payload)) + "\n" })).status, 404, "a file is not handed out as a directory");
// Nor a directory as a file (twenty-seventh round: its bytes came back as a content).
assert.equal((await fetch(`${server}/${repo}/objects/${hex(treeId(ok))}`)).status, 404, "a directory is not handed out as a file");
const none = new Uint8Array(await (await fetch(`${server}/${repo}/fetch/contents`, { method: "POST", body: "" })).arrayBuffer());
const asContent = new Uint8Array(await (await fetch(`${server}/${repo}/fetch/contents`, { method: "POST", body: hex(treeId(ok)) + "\n" })).arrayBuffer());
assert.deepEqual(asContent, none, "a directory is not handed out among contents");

// ---------------------------------------------------------------- one Git commit, one nv id
// Another repository's commit is Git's id and twelve zero bytes. Other bytes there would make a
// second nv id of one Git commit (seventeenth round): refused in a commit and in a tree.
{
  const padded = new Uint8Array(32).fill(0x12);
  const zeroed = Uint8Array.from([...new Uint8Array(20).fill(0x12), ...new Uint8Array(12)]);
  const at = await tip();
  assert.equal((await push("main", commit(at.tip, [{ path: text("sub"), entry: { mode: 0o160000, id: padded } }]))).status, 400, "a padded gitlink was taken");
  assert.deepEqual(await tip(), at);
  assert.equal((await adopt(tree([0o160000, text("sub"), padded]))).status, 400, "a tree with a padded gitlink was taken");
  assert.equal((await adopt(tree([0o160000, text("sub"), zeroed]))).status, 200);
}

// ---------------------------------------------------------------- history a ref cannot hold
const head = await tip();
const merge = encode({ parents: [Uint8Array.from(head.tip.match(/../g)!.map((b) => parseInt(b, 16))), new Uint8Array(32).fill(0xab)], rest, changes: [] });
assert.equal((await push("main", merge)).status, 400, "a merge with a parent nobody has was taken");
assert.deepEqual(await tip(), head);

// ---------------------------------------------------------------- addresses
assert.equal((await fetch(`${server}/t%zz/x/refs/main`)).status, 400, "a broken escape");
assert.equal((await fetch(`${server}/t%2Fa/b/refs/main`)).status, 400, "a slash in an owner");
for (const bad of ["abc", "-5", "1e300", "1.5"]) assert.equal((await fetch(`${server}/${repo}/since/main?after=${bad}`)).status, 400, `after=${bad}`);
assert.equal((await fetch(`${server}/${repo}/since/main?after=0`)).status, 200);
for (const bad of ["abc", "-1", "1e3", "01", "", "0x10"]) assert.equal((await fetch(`${server}/${repo}/since/main?after=0&inline=${bad}`)).status, 400, `inline=${bad}`);
{
  // Asked for more than the server hands over in one answer: taken as its own bound, and
  // answered in frames whose head says so.
  const answer = new Uint8Array(await (await fetch(`${server}/${repo}/since/main?after=-1&inline=9999999999999999`)).arrayBuffer());
  const length = new DataView(answer.buffer).getUint32(0, true);
  const head = JSON.parse(new TextDecoder().decode(answer.subarray(4, 4 + length)));
  assert.equal(head.z, true);
  assert.ok(answer.length < (1 << 20) + 65536, "no more than the server's bound of contents: 1 MiB, as docs/server.md says");
}
{
  // A file of 1 MiB or more is not handed over inline, however it came to the server: named among
  // those to fetch by themselves (seventeenth round: one sent in a push's body went inline, 3 MB).
  const big = new Uint8Array(1_500_000).map((_, i) => (i * 2654435761) >>> 24);
  const from = await tip();
  assert.equal((await push("main", commit(from.tip, [{ path: text("big.bin"), entry: { mode: 0o100644, id: blobIdOf(big) } }]), big)).status, 200);
  const answer = new Uint8Array(await (await fetch(`${server}/${repo}/since/main?after=${from.seq}&inline=9999999999999999`)).arrayBuffer());
  const length = new DataView(answer.buffer).getUint32(0, true);
  const head = JSON.parse(new TextDecoder().decode(answer.subarray(4, 4 + length))) as { direct?: string[] };
  assert.ok(answer.length < 65536, `a file of 1 MiB went inline: ${answer.length} bytes`);
  assert.deepEqual(head.direct, [hex(blobIdOf(big))]);
  // A client that sees part of the tree names what it sees, and is handed nothing else: not a
  // path that merely begins with the same bytes as a directory it sees.
  const seen = async (under: string[]) => {
    const asked = under.map((u) => `&under=${u}`).join("");
    const answer = new Uint8Array(await (await fetch(`${server}/${repo}/since/main?after=${from.seq}&inline=9999999999999999${asked}`)).arrayBuffer());
    const length = new DataView(answer.buffer).getUint32(0, true);
    return (JSON.parse(new TextDecoder().decode(answer.subarray(4, 4 + length))) as { direct?: string[] }).direct ?? [];
  };
  assert.deepEqual(await seen([hex(text("big.bin"))]), [hex(blobIdOf(big))]);
  assert.deepEqual(await seen([hex(text("bi"))]), [], "a path that begins as a directory does is not in it");
  assert.deepEqual(await seen([hex(text("elsewhere")), hex(text("big.bin"))]), [hex(blobIdOf(big))]);
  assert.deepEqual(await seen([hex(text("elsewhere"))]), []);
}
for (const bad of ["", "abc", "AB", "zz", "0", "61".repeat(1025)])
  assert.equal((await fetch(`${server}/${repo}/since/main?after=0&inline=10&under=${bad}`)).status, 400, `under=${bad.slice(0, 20)}`);
assert.equal(
  (await fetch(`${server}/${repo}/since/main?after=0&inline=10${"&under=61".repeat(65)}`)).status,
  400,
  "more directories named than a view may name",
);
assert.equal((await fetch(`${server}/${repo}/since/main?after=0&inline=10${"&under=61".repeat(64)}`)).status, 200);
// ---------------------------------------------------------------- names a file system takes for one
const twins: [string, string][] = [
  ["README", "readme"],
  ["caf\u00e9.txt", "cafe\u0301.txt"],
];
for (const [one, other] of twins) {
  const a = text("a\n"), b = text("b\n");
  const both = commit((await tip()).tip, [
    { path: text(one), entry: { mode: 0o100644, id: blobIdOf(a) } },
    { path: text(other), entry: { mode: 0o100644, id: blobIdOf(b) } },
  ].sort((x, y) => (hex(x.path) < hex(y.path) ? -1 : 1)));
  assert.equal((await push("main", both, a, b)).status, 400, `${one} and ${other} in one commit were taken`);
  const pair = [[0o100644, text(one), blobIdOf(a)], [0o100644, text(other), blobIdOf(b)]].sort((x, y) => (hex(x[1] as Uint8Array) < hex(y[1] as Uint8Array) ? -1 : 1)) as [number, Uint8Array, Uint8Array][];
  assert.equal((await adopt(tree(...pair))).status, 400, `a tree with ${one} and ${other} was taken`);
}
// A link and a directory of one name, as a file system that folds case sees them.
const linkAndDir = commit((await tip()).tip, [
  { path: text("Link"), entry: { mode: 0o120000, id: blobIdOf(text("../outside")) } },
  { path: text("link/pwned"), entry: { mode: 0o100644, id: blobIdOf(payload) } },
]);
assert.equal((await push("main", linkAndDir, text("../outside"), payload)).status, 400);

// ---------------------------------------------------------------- paths longer than a file system takes
const long = text("d/".repeat(600) + "f");
assert.equal((await push("main", commit((await tip()).tip, [{ path: long, entry: { mode: 0o100644, id: blobIdOf(payload) } }]), payload)).status, 400);
// A chain of directories, each one name deep, handed over at once: too deep, refused whole.
{
  let below = tree([0o100644, text("f"), blobIdOf(payload)]);
  const chain = [below];
  for (let i = 0; i < 600; i++) {
    below = tree([0o40000, text("d"), treeId(below)]);
    chain.push(below);
  }
  assert.equal((await adopt(...chain.reverse())).status, 400, "a tree deeper than a path may be was taken");
}

// ---------------------------------------------------------------- a directory's id, taken over as a file
{
  const source = `t/hostile-source-${stamp}`;
  const inner = tree([0o100644, text("x"), blobIdOf(good)]);
  const handed = await fetch(`${server}/${source}/adopt/trees`, { method: "POST", body: frame(inner) });
  assert.equal(handed.status, 200);
  const disguised = tree([0o100644, text("f"), treeId(inner)]);
  const taken = (await (await fetch(`${server}/${repo}/adopt/trees?from=/${source}`, { method: "POST", body: frame(disguised) })).json()) as { adopted: number };
  assert.equal(taken.adopted, 0, "a directory of another repository was taken over as a file's content");
  const now2 = await tip();
  assert.equal((await push("main", commit(now2.tip, [{ path: text("f"), entry: { mode: 0o100644, id: treeId(inner) } }]))).status, 400);
}

// ---------------------------------------------------------------- what an eleventh reviewer got past
// Pairs APFS folds that lower case alone does not: refused in one commit as `Link` and `link/x` are.
for (const [link, dir] of [["ss", "\u00df"], ["s", "\u017f"], ["fi", "\ufb01"], ["\u03c3", "\u03c2"]] as const) {
  const target = text("../outside");
  const changes = [
    { path: text(link), entry: { mode: 0o120000, id: blobIdOf(target) } },
    { path: text(`${dir}/pwned`), entry: { mode: 0o100644, id: blobIdOf(payload) } },
  ].sort((x, y) => (hex(x.path) < hex(y.path) ? -1 : 1));
  assert.equal((await push("main", commit((await tip()).tip, changes), target, payload)).status, 400, `${link} and ${dir}/pwned were taken`);
}
// Twins spread over two commits of one push, or over two pushes, against what the ref has.
{
  const target = text("../outside");
  const first = commit((await tip()).tip, [{ path: text("Twin"), entry: { mode: 0o120000, id: blobIdOf(target) } }]);
  const chained = encode({ parents: [idOf(first)], rest, changes: [{ path: text("twin/pwned"), entry: { mode: 0o100644, id: blobIdOf(payload) } }] });
  const two = await fetch(`${server}/${repo}/push/main?commits=2`, { method: "POST", body: frame(first, chained, target, payload) });
  assert.equal(two.status, 400, "twins in two commits of one push were taken");
  const landed = (await (await push("main", first, target)).json()) as { status: string };
  assert.equal(landed.status, "updated");
  const later = commit((await tip()).tip, [{ path: text("twin/pwned"), entry: { mode: 0o100644, id: blobIdOf(payload) } }]);
  assert.equal((await push("main", later, payload)).status, 400, "a path whose twin the ref has was taken");
  // Once the twin is gone, the name is free.
  const gone = (await (await push("main", commit((await tip()).tip, [{ path: text("Twin"), entry: null }]))).json()) as { status: string };
  assert.equal(gone.status, "updated");
  const free = (await (await push("main", commit((await tip()).tip, [{ path: text("twin/fine"), entry: { mode: 0o100644, id: blobIdOf(payload) } }]), payload)).json()) as { status: string };
  assert.equal(free.status, "updated");
  // A directory set whole whose entry has a twin in the same commit.
  const inner = tree([0o100644, text("x"), blobIdOf(good)]);
  assert.equal((await adopt(inner)).status, 200);
  const both = commit((await tip()).tip, [
    { path: text("w"), entry: { mode: 0o40000, id: treeId(inner) } },
    { path: text("w/X"), entry: { mode: 0o100644, id: blobIdOf(payload) } },
  ]);
  assert.equal((await push("main", both, payload)).status, 400, "a directory's entry and its twin in one commit were taken");
}
// A directory whose files the repository was never sent, and a file entry holding a directory's id.
{
  const unsent = text(`never sent ${stamp}\n`);
  const hollow = tree([0o100644, text("x"), blobIdOf(unsent)]);
  const answer = (await (await adopt(hollow)).json()) as { missing: string[] };
  assert.equal(answer.missing.length, 1);
  assert.equal((await push("main", commit((await tip()).tip, [{ path: text("hollow"), entry: { mode: 0o40000, id: treeId(hollow) } }]))).status, 400, "a directory with a file nobody sent was taken");
  // Sent with the push, it is whole.
  const filled = (await (await push("main", commit((await tip()).tip, [{ path: text("hollow"), entry: { mode: 0o40000, id: treeId(hollow) } }]), unsent)).json()) as { status: string };
  assert.equal(filled.status, "updated");
  const inner = tree([0o100644, text("y"), blobIdOf(good)]);
  assert.equal((await adopt(inner)).status, 200);
  const disguised = tree([0o100644, text("f"), treeId(inner)]);
  await adopt(disguised);
  assert.equal((await push("main", commit((await tip()).tip, [{ path: text("disguised"), entry: { mode: 0o40000, id: treeId(disguised) } }]))).status, 400, "a file entry with a directory's id was taken");
}
// Too long once the place a directory is set at counts, and too deep built over several adopts.
{
  const leaf = tree([0o100644, text("f".repeat(200)), blobIdOf(good)]);
  let below = leaf;
  const chain = [below];
  for (let i = 0; i < 2; i++) {
    below = tree([0o40000, text("d".repeat(100)), treeId(below)]);
    chain.push(below);
  }
  assert.equal((await adopt(...chain.reverse())).status, 200);
  const deep = text(Array.from({ length: 8 }, () => "p".repeat(99)).join("/"));
  assert.equal((await push("main", commit((await tip()).tip, [{ path: deep, entry: { mode: 0o40000, id: treeId(below) } }]))).status, 400, "a directory set where its paths grow too long was taken");
  let top = below;
  let refused = false;
  for (let round = 0; round < 5 && !refused; round++) {
    const more = [];
    for (let i = 0; i < 2; i++) {
      top = tree([0o40000, text("e".repeat(100)), treeId(top)]);
      more.push(top);
    }
    refused = (await adopt(...more.reverse())).status === 400;
  }
  assert.ok(refused, "a tree built too deep over several adopts was taken");
}

// ---------------------------------------------------------------- what a push states of its union paths
// The server merges a list `.gitattributes` gives `merge=union` from what the pusher says the
// list was at its base. Where the ref's own history says otherwise, the pusher is not believed.
{
  const file = (s: string) => ({ bytes: text(s), id: blobIdOf(text(s)) });
  const rules = file("list merge=union\n");
  const start = file("start\n");
  const plain = file("plain\n");
  const entry = (f: { id: Uint8Array }) => ({ mode: 0o100644, id: f.id });
  const stated = (union: [string, { id: Uint8Array } | null][], attributes: [string, { id: Uint8Array } | null][]) =>
    text(JSON.stringify({ union: union.map(([path, f]) => ({ path, base: f && { mode: 0o100644, id: hex(f.id) } })), attributes: attributes.map(([path, f]) => ({ path, entry: f && { mode: 0o100644, id: hex(f.id) } })) }));
  const pushStated = (statement: Uint8Array, c: Uint8Array, ...contents: Uint8Array[]) =>
    fetch(`${server}/${repo}/push/union?commits=1&stated=1`, { method: "POST", body: frame(c, statement, ...contents) });
  const begun = (await (await push("union", commit(null, [
    { path: text(".gitattributes"), entry: entry(rules) },
    { path: text("list"), entry: entry(start) },
    { path: text("plain"), entry: entry(plain) },
  ]), rules.bytes, start.bytes, plain.bytes)).json()) as { commit: string };
  const unionTip = async () => ((await (await fetch(`${server}/${repo}/refs/union`)).json()) as { tip: string }).tip;
  const a = file("start\na\n");
  assert.equal((await push("union", commit(begun.commit, [{ path: text("list"), entry: entry(a) }]), a.bytes)).status, 200);
  const m = file("start\nm\n");
  const mine = commit(begun.commit, [{ path: text("list"), entry: entry(m) }]);
  // The list at the base is not what the ref's history says it was.
  let said = await pushStated(stated([["list", a]], [[".gitattributes", rules]]), mine, m.bytes, a.bytes, rules.bytes);
  assert.equal(said.status, 409, "a push that lied about what a path was at its base was merged");
  // Nor are the rules.
  const other = file("* merge=union\n");
  said = await pushStated(stated([["list", start]], [[".gitattributes", other]]), mine, m.bytes, start.bytes, other.bytes);
  assert.equal(said.status, 409, "a push that lied about the rules at its base was merged");
  // A path the rules do not make union is not merged, whatever the push says of it.
  const b = file("plain\nb\n");
  assert.equal((await push("union", commit(await unionTip(), [{ path: text("plain"), entry: entry(b) }]), b.bytes)).status, 200);
  const p2 = file("plain\np\n");
  said = await pushStated(stated([["plain", plain]], [[".gitattributes", rules]]), commit(begun.commit, [{ path: text("plain"), entry: entry(p2) }]), p2.bytes, plain.bytes, rules.bytes);
  assert.equal(said.status, 409, "a path the rules do not merge by union was merged");
  // A statement that is not one: refused as a request, before anything.
  for (const bad of [text("not json"), text("{}"), text('{"union":[{"path":"list","base":{"mode":1,"id":"zz"}}],"attributes":[]}')]) {
    assert.equal((await pushStated(bad, mine, m.bytes)).status, 400, `a statement ${new TextDecoder().decode(bad)} was taken`);
  }
  // Said truly, the list is merged here, and the push lands on the tip with both entries.
  said = await pushStated(stated([["list", start]], [[".gitattributes", rules]]), mine, m.bytes, start.bytes, rules.bytes);
  const landed = (await said.json()) as { status: string; merged?: string[] };
  assert.equal(said.status, 200, JSON.stringify(landed));
  assert.deepEqual(landed.merged, ["list"]);
  // Sent again, it is told what it was told: merged, and what (thirteenth round).
  said = await pushStated(stated([["list", start]], [[".gitattributes", rules]]), mine, m.bytes, start.bytes, rules.bytes);
  const again = (await said.json()) as { status: string; merged?: string[]; commit?: string };
  assert.deepEqual([again.merged, again.commit], [["list"], (landed as { commit?: string }).commit]);
}

// A ref that began with a commit that has no parent has its whole history here: a path nothing in
// it ever set was not there, and a push that says it was is not believed (thirteenth round: rules
// that never were on the ref were taken on the pusher's word, and a list merged by them).
{
  const file = (s: string) => ({ bytes: text(s), id: blobIdOf(text(s)) });
  const entry = (f: { id: Uint8Array }) => ({ mode: 0o100644, id: f.id });
  const [rules, start, a, m] = [file("list merge=union\n"), file("start\n"), file("start\na\n"), file("start\nm\n")];
  const stated = (union: [string, { id: Uint8Array } | null][], attributes: [string, { id: Uint8Array } | null][]) =>
    text(JSON.stringify({ union: union.map(([path, f]) => ({ path, base: f && { mode: 0o100644, id: hex(f.id) } })), attributes: attributes.map(([path, f]) => ({ path, entry: f && { mode: 0o100644, id: hex(f.id) } })) }));
  const pushStated = (ref: string, statement: Uint8Array, c: Uint8Array, ...contents: Uint8Array[]) =>
    fetch(`${server}/${repo}/push/${ref}?commits=1&stated=1`, { method: "POST", body: frame(c, statement, ...contents) });
  const begun = (await (await push("rooted", commit(null, [{ path: text("list"), entry: entry(start) }, { path: text("sub/list"), entry: entry(start) }]), start.bytes)).json()) as { commit: string };
  for (const path of ["list", "sub/list"]) assert.equal((await push("rooted", commit(await (async () => ((await (await fetch(`${server}/${repo}/refs/rooted`)).json()) as { tip: string }).tip)(), [{ path: text(path), entry: entry(a) }]), a.bytes)).status, 200);
  const mine = (path: string) => commit(begun.commit, [{ path: text(path), entry: entry(m) }]);
  let said = await pushStated("rooted", stated([["list", start]], [[".gitattributes", rules]]), mine("list"), m.bytes, start.bytes, rules.bytes);
  assert.equal(said.status, 409, "rules that were never on a ref whose whole history is here were believed");
  said = await pushStated("rooted", stated([["sub/list", start]], [[".gitattributes", null], ["sub/.gitattributes", rules]]), mine("sub/list"), m.bytes, start.bytes, rules.bytes);
  assert.equal(said.status, 409, "rules in a directory, that were never on the ref, were believed");
  // Nor a file that was never there, said to have been: under rules that are the ref's, on a ref
  // of its own, so that nothing else is in the way of the merge.
  const [all, n] = [file("* merge=union\n"), file("n\n")];
  const tipOf = async (ref: string) => ((await (await fetch(`${server}/${repo}/refs/${ref}`)).json()) as { tip: string }).tip;
  const second = (await (await push("rooted2", commit(null, [{ path: text(".gitattributes"), entry: entry(all) }]), all.bytes)).json()) as { commit: string };
  assert.equal((await push("rooted2", commit(await tipOf("rooted2"), [{ path: text("new"), entry: entry(a) }]), a.bytes)).status, 200);
  said = await pushStated("rooted2", stated([["new", start]], [[".gitattributes", all]]), commit(second.commit, [{ path: text("new"), entry: entry(n) }]), n.bytes, start.bytes);
  assert.equal(said.status, 409, "a file that was never at the base was merged from what the push said it was");
}

// A list merged here is held to what it would be held to if it were pushed (twenty-second round:
// `.gitmodules` made union, one writer's `update = \` and the other's `!cmd` came together as
// `update = !cmd`, a file every client's fsck refuses, on the ref). Not merged: the second writer
// is told it is behind and syncs.
{
  const file = (s: string) => ({ bytes: text(s), id: blobIdOf(text(s)) });
  const entry = (f: { id: Uint8Array }) => ({ mode: 0o100644, id: f.id });
  const rules = file(".gitmodules merge=union\n");
  const base = file('[submodule "s"]\n\turl = ./s\n\tx = 0\n\tpath = p\n');
  const theirs = file('[submodule "s"]\n\turl = ./s\n\t!cmd\n\tpath = p\n');
  const ours = file('[submodule "s"]\n\turl = ./s\n\tupdate = \\\n\tpath = p\n');
  const begun = (await (await push("modules", commit(null, [{ path: text(".gitattributes"), entry: entry(rules) }, { path: text(".gitmodules"), entry: entry(base) }]), rules.bytes, base.bytes)).json()) as { commit: string };
  assert.equal((await push("modules", commit(begun.commit, [{ path: text(".gitmodules"), entry: entry(theirs) }]), theirs.bytes)).status, 200);
  const tipOf = async () => ((await (await fetch(`${server}/${repo}/refs/modules`)).json()) as { tip: string }).tip;
  const before = await tipOf();
  const statement = text(JSON.stringify({ union: [{ path: ".gitmodules", base: { mode: 0o100644, id: hex(base.id) } }], attributes: [{ path: ".gitattributes", entry: { mode: 0o100644, id: hex(rules.id) } }] }));
  const said = await fetch(`${server}/${repo}/push/modules?commits=1&stated=1`, {
    method: "POST",
    body: frame(commit(begun.commit, [{ path: text(".gitmodules"), entry: entry(ours) }]), statement, ours.bytes),
  });
  assert.equal(said.status, 409, `a merged .gitmodules no client can check out landed: ${await said.clone().text()}`);
  assert.equal(await tipOf(), before, "and the ref did not move");
}

// ---------------------------------------------------------------- the thirteenth round
{
  // What follows a commit's tree and parents in Git's commit is its author, committer and message:
  // a `parent` or `tree` line there would give every client a Git history it cannot walk.
  const tipNow = await tip();
  const withRest = (said: Uint8Array) =>
    encode({ parents: [Uint8Array.from(tipNow.tip.match(/../g)!.map((b) => parseInt(b, 16)))], rest: said, changes: [{ path: text("r.txt"), entry: { mode: 0o100644, id: blobIdOf(good) } }] });
  for (const [what, said] of [
    ["a parent line", text(`parent ${"ab".repeat(20)}\nauthor t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nm\n`)],
    ["a parent line after the author", text(`author t <t@example.com> 1 +0000\nparent ${"ab".repeat(20)}\ncommitter t <t@example.com> 1 +0000\n\nm\n`)],
    ["a tree line", text(`author t <t@example.com> 1 +0000\ntree ${"ab".repeat(20)}\ncommitter t <t@example.com> 1 +0000\n\nm\n`)],
    ["nothing", text("")],
    ["no author", text("committer t <t@example.com> 1 +0000\n\nm\n")],
    ["a NUL in the header", text("author t <t@example.com> 1 +0000\ncommitter t\0 <t@example.com> 1 +0000\n\nm\n")],
    // And what Git's fsck refuses (second pass).
    ["no committer", text("author t <t@example.com> 1 +0000\n\nm\n")],
    ["a committer that is not one", text("author t <t@example.com> 1 +0000\ncommitter garbage\n\nm\n")],
    ["a date that is not one", text("author t <t@example.com> x +0000\ncommitter t <t@example.com> 1 +0000\n\nm\n")],
    ["a time zone that is not one", text("author t <t@example.com> 1 +00\ncommitter t <t@example.com> 1 +0000\n\nm\n")],
    ["two authors", text("author t <t@example.com> 1 +0000\nauthor t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nm\n")],
    ["no email", text("author R\ncommitter t <t@example.com> 1 +0000\n\nm\n")],
    ["no end", text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000")],
    // Past what a time_t holds, which Git's fsck calls an overflow (third pass).
    ["a date past a time_t", text("author t <t@example.com> 9223372036854775808 +0000\ncommitter t <t@example.com> 1 +0000\n\nm\n")],
  ] as [string, Uint8Array][]) {
    assert.equal((await push("main", withRest(said), good)).status, 400, `a commit whose header has ${what} was taken`);
  }
  assert.deepEqual(await tip(), tipNow);

  // A link is written where the link's content says it leads: nothing a file system cannot write.
  for (const [what, target] of [["5,000 bytes", text("x".repeat(5000))], ["a NUL", bytes(0x61, 0, 0x62)], ["nothing", text("")]] as [string, Uint8Array][]) {
    const refused = await push("main", commit(tipNow.tip, [{ path: text("l"), entry: { mode: 0o120000, id: blobIdOf(target) } }]), target);
    assert.equal(refused.status, 400, `a link to ${what} was taken`);
  }
  assert.deepEqual(await tip(), tipNow);

  // An empty file is a content like any other, asked for alone.
  const empty = text("");
  const landed = await push("main", commit(tipNow.tip, [{ path: text("empty.txt"), entry: { mode: 0o100644, id: blobIdOf(empty) } }]), empty);
  assert.equal(landed.status, 200, await landed.text());
  const handed = await fetch(`${server}/${repo}/fetch/objects`, { method: "POST", body: hex(blobIdOf(empty)) + "\n" });
  assert.equal(handed.status, 200, await handed.clone().text());
  assert.equal((await fetch(`${server}/${repo}/objects/${hex(blobIdOf(empty))}`)).status, 200);

  // A link below a directory is held to what a link may be when the directory is set, however its
  // content came: by itself, in a push, or from another repository (third and fourth pass). And a
  // directory holding such a link handed over does not make that content any less a file's.
  for (const [what, target] of [["5,000 bytes", text("y".repeat(5000))], ["a NUL", bytes(0x63, 0, 0x64)], ["nothing", text("")]] as [string, Uint8Array][]) {
    for (const how of ["put", "push", "adopted"]) {
      const here = `t/hostile-link-${how}-${what.length}-${stamp}`;
      const to = (path: string, init?: RequestInit) => fetch(`${server}/${here}/${path}`, init);
      const first = await to("push/main", { method: "POST", body: frame(commit(null, [{ path: text("a.txt"), entry: { mode: 0o100644, id: blobIdOf(good) } }]), good) });
      assert.equal(first.status, 200, await first.text());
      const start = ((await (await to("refs/main")).json()) as { tip: string }).tip;
      const holding = tree([0o120000, text("l"), blobIdOf(target)]);
      assert.equal((await to("adopt/trees", { method: "POST", body: frame(holding) })).status, 200);
      // The same bytes as a file of its own, as an honest writer has them.
      const file = commit(start, [{ path: text("f.bin"), entry: { mode: 0o100644, id: blobIdOf(target) } }]);
      if (how === "put") {
        assert.equal((await to(`objects/${hex(blobIdOf(target))}`, { method: "PUT", body: target })).status, 204, `${what} by itself`);
        assert.equal((await to("push/main", { method: "POST", body: frame(file) })).status, 200, `a file of ${what}, after a link to it was handed over`);
      } else if (how === "push") {
        assert.equal((await to("push/main", { method: "POST", body: frame(file, target) })).status, 200, `a file of ${what}, after a link to it was handed over`);
      } else {
        const source = `t/hostile-link-source-${what.length}-${stamp}`;
        assert.equal((await fetch(`${server}/${source}/objects/${hex(blobIdOf(target))}`, { method: "PUT", body: target })).status, 204);
        const asFile = tree([0o100644, text("x"), blobIdOf(target)]);
        assert.equal((await fetch(`${server}/${source}/adopt/trees`, { method: "POST", body: frame(asFile) })).status, 200);
        assert.equal((await to(`adopt/trees?from=/${source}`, { method: "POST", body: frame(asFile) })).status, 200);
      }
      const now = ((await (await to("refs/main")).json()) as { tip: string }).tip;
      const set = await to("push/main", { method: "POST", body: frame(commit(now, [{ path: text("v"), entry: { mode: 0o40000, id: treeId(holding) } }])) });
      assert.notEqual(set.status, 200, `a directory with a link to ${what}, its content come by ${how}, was set`);
      assert.equal(((await (await to("refs/main")).json()) as { tip: string }).tip, now);
    }
  }

  // A directory of shared directories names 2^k files in k+1 trees: more than a client could
  // write is refused when it is handed over (fifth pass: 2^60 files in 3 KB were taken).
  {
    let bomb = tree([0o100644, text("f"), blobIdOf(good)]);
    const chain = [bomb];
    for (let k = 0; k < 30; k++) {
      bomb = tree([0o40000, text("a"), treeId(bomb)], [0o40000, text("b"), treeId(bomb)]);
      chain.push(bomb);
    }
    const handed = await adopt(...chain.reverse());
    assert.equal(handed.status, 400, `a directory of 2^30 files was taken: ${await handed.text()}`);
    // Handed over a little at a time, the count goes on from what was handed over before.
    let small = tree([0o100644, text("f"), blobIdOf(good)]);
    let parts = 0;
    for (let k = 0; k < 30; k++) {
      small = tree([0o40000, text("a"), treeId(small)], [0o40000, text("b"), treeId(small)]);
      const answer = await adopt(small);
      if (answer.status === 400) break;
      parts++;
    }
    assert.ok(parts < 23, `a directory of 2^${parts} files was taken one level at a time`);
    // At the bound, handed over; set twice by one push, twice the bound (sixth pass).
    let full = tree([0o100644, text("f"), blobIdOf(good)]);
    const levels = [full];
    for (let k = 0; k < 22; k++) {
      full = tree([0o40000, text("a"), treeId(full)], [0o40000, text("b"), treeId(full)]);
      levels.push(full);
    }
    assert.equal((await adopt(...levels.reverse())).status, 200);
    const now = await tip();
    const twice = commit(now.tip, [
      { path: text("x1"), entry: { mode: 0o40000, id: treeId(full) } },
      { path: text("x2"), entry: { mode: 0o40000, id: treeId(full) } },
    ]);
    assert.equal((await push("main", twice)).status, 400, "a push setting twice the bound of files was taken");
    assert.deepEqual(await tip(), now);
    // Nor by pushes one after another: the bound is of all a ref holds set whole (seventh pass: a
    // push of 160 bytes after another set it under one more name, each 2^22 files more). On a ref
    // of its own, which holds nothing else set whole.
    const tipOf = async (ref: string) => ((await (await fetch(`${server}/${repo}/refs/${ref}`)).json()) as { tip: string; seq: number });
    assert.equal((await push("bound", commit(null, [{ path: text("a.txt"), entry: { mode: 0o100644, id: blobIdOf(good) } }]))).status, 200);
    const start = await tipOf("bound");
    const once = commit(start.tip, [{ path: text("x1"), entry: { mode: 0o40000, id: treeId(full) } }]);
    assert.equal((await push("bound", once)).status, 200, "a push setting the bound of files once was refused");
    const after = await tipOf("bound");
    const again = commit(after.tip, [{ path: text("x2"), entry: { mode: 0o40000, id: treeId(full) } }]);
    assert.equal((await push("bound", again)).status, 400, "a second push setting the bound of files again was taken");
    assert.deepEqual(await tipOf("bound"), after);
    // Taken away, it makes room again.
    const gone = commit(after.tip, [{ path: text("x1"), entry: null }]);
    assert.equal((await push("bound", gone)).status, 200);
    const then = await tipOf("bound");
    const back = commit(then.tip, [{ path: text("x2"), entry: { mode: 0o40000, id: treeId(full) } }]);
    assert.equal((await push("bound", back)).status, 200, "the bound was not made room in by taking the directory away");
  }

  // A position is a number written as one.
  for (const bad of ["0x1", "1e0", "+1", "%201", "01", "", "-0"]) assert.equal((await fetch(`${server}/${repo}/since/main?after=${bad}`)).status, 400, `after=${bad}`);
  assert.equal((await fetch(`${server}/${repo}/since/main?after=-1`)).status, 200);
}
// ---------------------------------------------------------------- the thirty-first round
// A ref started on a commit of `main` holds what that commit holds: a name `main` refuses beside
// one it has is refused as the new ref's first commit too, and in the pushes after it (round 31:
// `A.TXT` landed beside `a.txt` that way, and a later push was checked only against what the new
// ref itself had added).
{
  const on = await tip();
  const other = text("other\n");
  const twin = (parent: string, path: string) => commit(parent, [{ path: text(path), entry: { mode: 0o100644, id: blobIdOf(other) } }]);
  const first = await push(`started-${stamp}`, twin(on.tip, "A.TXT"), other);
  assert.equal(first.status, 400, `\`A.TXT\` beside \`a.txt\` as a new ref's first commit: ${await first.text()}`);
  const started = await push(`started-${stamp}`, twin(on.tip, `own-${stamp}`), other);
  const startedSaid = await started.text();
  assert.equal(started.status, 200, startedSaid);
  const own = (JSON.parse(startedSaid) as { commit: string }).commit;
  const later = await push(`started-${stamp}`, twin(own, "A.txt"), other);
  assert.equal(later.status, 400, `\`A.txt\` beside \`a.txt\` on a ref started on main: ${await later.text()}`);
  const never = await push(`started-${stamp}`, commit(own, [{ path: text(`never-${stamp}`), entry: null }]));
  assert.equal(never.status, 400, `the removal of a path the ref never held: ${await never.text()}`);
}
// ---------------------------------------------------------------- the thirty-second round
// A ref begun on a commit the repository was never given is refused, as a push to a ref that was
// never at the commit it stands on is (round 32: begun on 32 random bytes, it took the removal of
// a path nobody set; begun on a commit named first and pushed to another ref after, it held `A`
// and `a`; begun on another repository's commit, a name beside one of that one's).
{
  const other = text("other\n");
  const made = commit(null, [{ path: text("A"), entry: { mode: 0o100644, id: blobIdOf(other) } }]);
  const theirs = commit(null, [{ path: text("theirs"), entry: { mode: 0o100644, id: blobIdOf(other) } }]);
  const elsewhere = await fetch(`${server}/${repo}-other/push/main`, { method: "POST", body: frame(theirs, other) });
  assert.equal(elsewhere.status, 200, await elsewhere.text());
  for (const [what, parent] of [
    ["made up", hex(crypto.getRandomValues(new Uint8Array(32)))],
    ["named before it is given", hex(idOf(made))],
    ["another repository's", hex(idOf(theirs))],
  ] as const) {
    const begun = await push(`begun-${stamp}`, commit(parent, [{ path: text("a"), entry: { mode: 0o100644, id: blobIdOf(other) } }, { path: text("gone"), entry: null }]), other);
    const said = await begun.text();
    assert.equal(begun.status, 409, `a ref begun on a commit ${what}: ${said}`);
    assert.equal((JSON.parse(said) as { status: string }).status, "unknown-base", said);
    assert.equal((await fetch(`${server}/${repo}/refs/begun-${stamp}`)).status, 404, `a ref begun on a commit ${what} was started`);
  }
}

// ---------------------------------------------------------------- bodies within bounds
// A length said up front past what the server takes is refused before a byte of it is read, and
// a body that stops coming is given up on (seventeenth round: a 10 GB claim was taken, and a body
// sent half-way was held as long as the platform held it).
{
  /// A request that says it is `length` bytes, sends `sent` of them, and then nothing more.
  const half = (method: string, path: string, length: number, sent: Uint8Array, waitMs: number) =>
    new Promise<{ status: number; body: string; ms: number }>((done, fail) => {
      const started = Date.now();
      const at = new URL(`${server}${path}`);
      const asked = httpRequest(
        { host: at.hostname, port: at.port, path: at.pathname + at.search, method, headers: { "content-length": String(length), authorization: `Bearer ${admin}` } },
        (answer) => {
          let body = "";
          answer.on("data", (part) => (body += part));
          answer.on("end", () => {
            clearTimeout(timer);
            asked.destroy();
            done({ status: answer.statusCode!, body, ms: Date.now() - started });
          });
        },
      );
      asked.on("error", (error) => (clearTimeout(timer), fail(error)));
      const timer = setTimeout(() => (asked.destroy(), fail(new Error(`${method} ${path}: no answer in ${waitMs} ms`))), waitMs);
      asked.write(sent);
    });
  const now = await tip();
  const pushed = frame(commit(now.tip, [{ path: text("b.txt"), entry: { mode: 0o100644, id: blobIdOf(good) } }]), good);
  const claim = await half("POST", `/${repo}/push/main`, 10 * 1024 ** 3, pushed, 10_000);
  assert.equal(claim.status, 413, claim.body);
  assert.match(claim.body, /at most/);
  const object = await half("PUT", `/${repo}/objects/${hex(blobIdOf(good))}`, 10 * 1024 ** 3, good, 10_000);
  assert.equal(object.status, 413, object.body);
  // Half of a push, and then nothing: given up on in a time a writer that means well never needs.
  const stalled = await half("POST", `/${repo}/push/main`, pushed.length + 10, pushed, 60_000);
  assert.equal(stalled.status, 408, stalled.body);
  assert.ok(stalled.ms < 40_000, `${stalled.ms} ms`);
  const upload = await half("PUT", `/${repo}/objects/${hex(blobIdOf(good))}`, good.length + 10, good, 60_000);
  assert.equal(upload.status, 408, upload.body);
  // Nothing of any of it moved the ref.
  assert.deepEqual(await tip(), now);
}
console.log("ok");
