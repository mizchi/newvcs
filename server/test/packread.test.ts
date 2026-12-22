// A pack Git sends, read in the Worker (`docs/artifacts.md`, "Following Git's writes"): each object
// as Git has it, deltas of both kinds resolved, each object's SHA-1 worked out from what it is, and
// what is wrong with a pack refused before an object of it is unpacked past the sizes it is held to.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import { sha1 } from "@noble/hashes/legacy.js";
import { hex } from "../src/commit.ts";
import { type GitObject, PackRefusal, reading } from "../src/packread.ts";

const Module = WebAssembly.Module as unknown as new (bytes: Uint8Array) => WebAssembly.Module;
const readPack = reading(new Module(readFileSync(join(import.meta.dirname, "../src/packreader.wasm"))));

const scratch = mkdtempSync(join(tmpdir(), "packread-"));
after(() => rmSync(scratch, { recursive: true, force: true }));

const git = (dir: string, args: string[], input?: string | Uint8Array) =>
  execFileSync("git", ["-C", dir, ...args], {
    input,
    maxBuffer: 1 << 30,
    timeout: 60_000,
    env: { ...process.env, GIT_AUTHOR_NAME: "a", GIT_AUTHOR_EMAIL: "a@a", GIT_COMMITTER_NAME: "a", GIT_COMMITTER_EMAIL: "a@a", GIT_AUTHOR_DATE: "1700000000 +0000", GIT_COMMITTER_DATE: "1700000000 +0000" },
  });

/// A repository whose history Git packs with deltas: a large file edited a little at each commit,
/// a file that grows, one made executable, a link, a directory, and an annotated tag.
function history(): string {
  const dir = mkdtempSync(join(scratch, "repo-"));
  git(dir, ["init", "-q", "-b", "main"]);
  const lines = Array.from({ length: 4000 }, (_, i) => `line ${i} of a file that is edited a little at each commit\n`);
  for (let n = 0; n < 6; n++) {
    lines[n * 97] = `edited at commit ${n}\n`;
    writeFileSync(join(dir, "big.txt"), lines.join(""));
    writeFileSync(join(dir, "grows.txt"), "x".repeat(900 + n * 500));
    git(dir, ["add", "-A"]);
    git(dir, ["commit", "-q", "-m", `commit ${n}`]);
  }
  execFileSync("mkdir", ["-p", join(dir, "sub/deeper")]);
  writeFileSync(join(dir, "sub/deeper/a.sh"), "#!/bin/sh\n");
  execFileSync("chmod", ["+x", join(dir, "sub/deeper/a.sh")]);
  execFileSync("ln", ["-s", "big.txt", join(dir, "link")]);
  git(dir, ["add", "-A"]);
  git(dir, ["commit", "-q", "-m", "more"]);
  git(dir, ["tag", "-a", "-m", "a tag", "v1"]);
  return dir;
}

const repo = history();
/// A pack of everything (`revs` left out), or of what the revisions `revs` names.
const packOf = (dir: string, args: string[], revs?: string) =>
  new Uint8Array(git(dir, ["pack-objects", "--stdout", "--revs", "-q", ...(revs === undefined ? ["--all"] : []), ...args], revs ?? ""));

/// Every object Git has, as `git cat-file --batch` gives it.
function objectsOf(dir: string): Map<string, { kind: string; bytes: Uint8Array }> {
  const out = new Map<string, { kind: string; bytes: Uint8Array }>();
  const all = git(dir, ["cat-file", "--batch-all-objects", "--batch"]);
  for (let at = 0; at < all.length; ) {
    const nl = all.indexOf(10, at);
    const [id, kind, size] = all.subarray(at, nl).toString().split(" ");
    const start = nl + 1;
    out.set(id!, { kind: kind!, bytes: new Uint8Array(all.subarray(start, start + Number(size))) });
    at = start + Number(size) + 1;
  }
  return out;
}

/// How many objects of a pack Git keeps as deltas, by the index Git makes of it.
function deltasIn(pack: Uint8Array): number {
  const dir = mkdtempSync(join(scratch, "index-"));
  git(dir, ["init", "-q", "--bare"]);
  const path = join(dir, "p.pack");
  writeFileSync(path, pack);
  git(dir, ["index-pack", path]);
  return git(dir, ["verify-pack", "-v", join(dir, "p.idx")])
    .toString()
    .split("\n")
    .filter((l) => /^[0-9a-f]{40} \w+ +\d+ \d+ \d+ \d+ [0-9a-f]{40}$/.test(l)).length;
}

const all = (pack: Uint8Array, limits?: Parameters<typeof readPack>[1]): GitObject[] => [...readPack(pack, limits)];

/// The pack with its checksum made again over what it now holds.
function resealed(body: Uint8Array): Uint8Array {
  const out = new Uint8Array(body.length + 20);
  out.set(body);
  out.set(sha1(body), body.length);
  return out;
}
const bodyOf = (pack: Uint8Array) => pack.slice(0, pack.length - 20);

const refused = (f: () => unknown, why: RegExp) =>
  assert.throws(f, (e: unknown) => {
    assert.ok(e instanceof PackRefusal, String(e));
    assert.match(e.message, why);
    return true;
  });

for (const [kind, args] of [
  ["against an offset", ["--delta-base-offset"]],
  ["against an id", []],
] as const) {
  test(`every object of a pack Git made, with deltas ${kind}, is the object Git has`, () => {
    const pack = packOf(repo, [...args]);
    assert.ok(deltasIn(pack) > 0, "the pack has deltas");
    const want = objectsOf(repo);
    const got = all(pack);
    assert.equal(got.length, want.size);
    for (const o of got) {
      const w = want.get(o.id);
      assert.ok(w, `${o.id} is one of Git's`);
      assert.equal(o.kind, w.kind);
      assert.deepEqual(o.bytes, w.bytes, o.id);
    }
  });
}

test("a thin pack, whose deltas stand on objects it does not have, is refused", () => {
  // The last commit that edits `big.txt`, against the one before it: Git's own index refuses it
  // without `--fix-thin`.
  const pack = packOf(repo, ["--thin"], "main~1\n^main~2\n");
  assert.throws(() => deltasIn(pack), "Git takes it for thin");
  refused(() => all(pack), /not in the pack/);
});

test("a pack whose checksum is not what it holds is refused before any of it is read", () => {
  const pack = packOf(repo, []);
  pack[pack.length - 1] ^= 1;
  refused(() => readPack(pack).next(), /checksum/);
  const body = packOf(repo, []);
  body[40] ^= 1;
  refused(() => readPack(body).next(), /checksum/);
});

test("a pack that says it holds more objects than it does, or holds bytes past its last, is refused", () => {
  const body = bodyOf(packOf(repo, []));
  const more = body.slice();
  new DataView(more.buffer).setUint32(8, new DataView(body.buffer).getUint32(8) + 1);
  refused(() => all(resealed(more)), /cut short|past the last|not an object/);
  const fewer = body.slice();
  new DataView(fewer.buffer).setUint32(8, new DataView(body.buffer).getUint32(8) - 1);
  refused(() => all(resealed(fewer)), /past the last/);
  refused(() => all(new TextEncoder().encode("not a pack at all, and long enough")), /not a pack|checksum/);
});

test("an object larger than an object may be is refused before it is unpacked, a delta's by the size it says it makes", () => {
  const pack = packOf(repo, ["--delta-base-offset"], "main\n");
  const largest = Math.max(...[...objectsOf(repo).values()].map((o) => o.bytes.length));
  assert.equal(all(pack, { object: largest }).length > 0, true);
  refused(() => all(pack, { object: largest - 1 }), /larger than/);
  // `grows.txt` grows from 900 bytes by 500 a commit: kept as deltas, each is held to what it makes.
  const grows = new Uint8Array(git(repo, ["pack-objects", "--stdout", "-q", "--delta-base-offset"], [0, 1, 2, 3, 4, 5].map((n) => git(repo, ["rev-parse", `main~${6 - n}:grows.txt`]).toString()).join("")));
  assert.ok(deltasIn(grows) > 0, "the file is kept as deltas");
  assert.equal(all(grows, { object: 3400 }).length, 6);
  refused(() => all(grows, { object: 3399 }), /larger than/);
  // Making a delta takes its chain's largest object twice and the chain's instructions: a limit of
  // its own, said as that, not as an object too large.
  assert.equal(all(grows, { chain: 3 * 3400 }).length, 6);
  refused(() => all(grows, { chain: 2 * 3400 }), /chain/);
});

test("a limit is a whole number no larger than the one a pack is held to", () => {
  const pack = packOf(repo, [], "main\n");
  for (const limits of [{ objects: -1 }, { object: Infinity }, { unpacked: 0.5 }, { object: NaN }, { chain: (48 << 20) + 1 }, { objects: 200_001 }]) {
    assert.throws(() => readPack(pack, limits).next(), /limit/, JSON.stringify(limits));
  }
});

/// Every object of a pack, and what it unpacked.
function whole(pack: Uint8Array, limits?: Parameters<typeof readPack>[1]): [GitObject[], number] {
  const out: GitObject[] = [];
  const r = readPack(pack, limits);
  for (;;) {
    const next = r.next();
    if (next.done) return [out, next.value];
    out.push(next.value);
  }
}

test("a pack that unpacks to more than a pack may is refused, and one of too many objects before any is read", () => {
  const pack = packOf(repo, []);
  const [objects, unpacked] = whole(pack);
  // Each object, and each delta inflated besides.
  assert.ok(unpacked > objects.reduce((n, o) => n + o.bytes.length, 0));
  assert.equal(whole(pack, { unpacked })[0].length, objects.length);
  refused(() => all(pack, { unpacked: unpacked - 1 }), /more than/);
  assert.equal(all(pack, { objects: objects.length }).length, objects.length);
  refused(() => readPack(pack, { objects: objects.length - 1 }).next(), /objects/);
});

test("an object's id is the SHA-1 of what it is, as Git names it", () => {
  for (const o of all(packOf(repo, []))) {
    const head = new TextEncoder().encode(`${o.kind} ${o.bytes.length}\0`);
    const h = sha1.create();
    h.update(head);
    h.update(o.bytes);
    assert.equal(o.id, hex(h.digest()));
  }
});
