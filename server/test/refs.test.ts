// A ref started on a commit, through the Worker itself, on the node stand-in of a Durable Object
// (`test/durable.ts`).
//
// Thirty-first round: a ref's first push was checked against nothing. `readme`, refused on `main`
// beside `README`, landed as the first commit of a new ref on `main`'s tip, and the ref then held
// both; and pushes after it were checked only against what the ref itself had added (`SRC/b.c`
// beside the `src/a.c` it was started with, and the removal of a path it never held).

import assert from "node:assert/strict";
import { test } from "node:test";
import { blake3 } from "@noble/hashes/blake3.js";
import { blobIdOf, decode, encode, hex, idOf, type Commit } from "../src/commit.ts";
import { bucket, registerWorkerd, storage, stub } from "./durable.ts";

registerWorkerd();
const { Repo, STARTS_MAX } = await import("../src/repo.ts");
const worker = (await import("../src/index.ts")).default;

const KEY = "refs-test-key-not-a-secret";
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
let n = 0;
let repos = 0;
const fresh = () => `t/refs-${++repos}`;
/// A commit of `changes` (a path and its text, or null to remove it) on `parent`.
function commit(parent: Uint8Array | null, changes: [string, string | null][]): Uint8Array {
  n += 1;
  const rest = text(`author t <t@example.com> ${n} +0000\ncommitter t <t@example.com> ${n} +0000\n\nm${n}\n`);
  const list: Commit["changes"] = changes.map(([path, body]) => ({ path: text(path), entry: body === null ? null : { mode: 0o100644, id: blobIdOf(text(body)) } }));
  return encode({ parents: parent ? [parent] : [], rest, changes: list });
}
const call = (path: string, init: RequestInit = {}) =>
  worker.fetch(new Request(`http://server/${path}`, { ...init, headers: { authorization: `Bearer ${KEY}` } }) as never, env as never) as Promise<Response>;
type Answer = { status?: string; error?: string; commit?: string };
/// Push `commits` to `ref`, with the texts they name.
async function push(repo: string, ref: string, commits: Uint8Array[], bodies: string[]): Promise<{ status: number; answer: Answer }> {
  const parts = [...commits, ...bodies.map((b) => joined([Uint8Array.of(0), text(b)]))];
  const response = await call(`${repo}/push/${ref}?commits=${commits.length}&z=1`, { method: "POST", body: frame(parts) });
  return { status: response.status, answer: (await response.json()) as Answer };
}
const landed = async (repo: string, ref: string, commits: Uint8Array[], bodies: string[]) => {
  const pushed = await push(repo, ref, commits, bodies);
  assert.equal(pushed.status, 200, `${ref}: ${JSON.stringify(pushed.answer)}`);
  return Uint8Array.from(Buffer.from(pushed.answer.commit!, "hex"));
};
const tipOf = async (repo: string, ref: string) => Uint8Array.from(Buffer.from(((await (await call(`${repo}/refs/${ref}`)).json()) as { tip: string }).tip, "hex"));
const refused = async (repo: string, ref: string, commits: Uint8Array[], bodies: string[], why: RegExp, what: string) => {
  const pushed = await push(repo, ref, commits, bodies);
  assert.equal(pushed.status, 400, `${what} was taken: ${JSON.stringify(pushed.answer)}`);
  assert.match(pushed.answer.error ?? "", why, what);
};

test("a ref started on a commit holds what the commit holds, and is checked against it", async () => {
  const repo = fresh();
  const tip = await landed(repo, "main", [commit(null, [["README", "r\n"], ["src/a.c", "a\n"]])], ["r\n", "a\n"]);
  // On `main` itself, and as the first commit of a ref started on `main`'s tip: refused alike.
  await refused(repo, "main", [commit(tip, [["readme", "d\n"]])], ["d\n"], /`README`, which macOS and Windows take for `readme`/, "`readme` beside `README` on main");
  await refused(repo, "feat", [commit(tip, [["readme", "d\n"]])], ["d\n"], /`README`, which macOS and Windows take for `readme`/, "`readme` beside `README` as a new ref's first commit");
  assert.equal((await call(`${repo}/refs/feat`)).status, 404, "the ref was started by a push that was refused");
  // A ref started so, and then pushed to: what it was started on is what it holds.
  const notes = await landed(repo, "feat2", [commit(tip, [["notes", "n\n"]])], ["n\n"]);
  await refused(repo, "feat2", [commit(notes, [["SRC/b.c", "b\n"]])], ["b\n"], /`src`, which macOS and Windows take for `SRC`/, "`SRC/b.c` beside `src/a.c`");
  await refused(repo, "feat2", [commit(notes, [["never", null]])], [], /removes `never`, which the ref does not have/, "the removal of a path the ref never held");
  await refused(repo, "feat2", [commit(notes, [["readme", null]])], [], /`README`, which macOS and Windows take for `readme`/, "the removal of `readme` where the ref holds `README`");
  const gone = await landed(repo, "feat2", [commit(notes, [["README", null]])], []);
  // Once it is gone from the ref, the other spelling may come; on `main`, which still has it, not.
  await landed(repo, "feat2", [commit(gone, [["readme", "d\n"]])], ["d\n"]);
  await refused(repo, "main", [commit(tip, [["readme", "d\n"]])], ["d\n"], /`README`/, "`readme` on main, after a ref started on it removed `README`");
});

test("a ref is started on a commit one of the repository's refs has, or on nothing, and never on a commit the repository was not given", async () => {
  const repo = fresh();
  const other = fresh();
  const theirs = await landed(other, "main", [commit(null, [["x", "x\n"]])], ["x\n"]);
  await landed(repo, "main", [commit(null, [["c", "1\n"]])], ["1\n"]);
  // A commit the repository was never given (made up, or imported from Git and not pushed), or
  // another repository's, which knowing the id of is not having: what it holds is not known here,
  // and a ref begun on it would be checked against nothing. Refused as a push to a ref that never
  // was at the commit it stands on is (round 32: a ref begun so took the removal of a path nobody
  // set, and `config/production.ENV` beside another repository's `config/Production.env`).
  for (const [ref, parent] of [
    ["imported", new Uint8Array(32).fill(0xab)],
    ["foreign", theirs],
  ] as const) {
    const pushed = await push(repo, ref, [commit(parent, [["g", "g\n"]])], ["g\n"]);
    assert.equal(pushed.status, 409, `${ref}: ${JSON.stringify(pushed.answer)}`);
    assert.equal(pushed.answer.status, "unknown-base", ref);
    assert.equal((await call(`${repo}/refs/${ref}`)).status, 404, `${ref} was started`);
    assert.equal((await call(`${repo}/commits/${Buffer.from(parent).toString("hex")}`)).status, 404, "the commit it begins on is not handed out");
  }
  // Nor is a commit named first and given after (round 32): `g` begun on G, which sets `A`, before
  // G was pushed; G then pushed to `h`; and `g`, whose first commit set `a`, held both.
  const g = commit(null, [["A", "upper\n"]]);
  const begun = await push(repo, "g", [commit(idOf(g), [["a", "lower\n"]])], ["lower\n"]);
  assert.equal(begun.answer.status, "unknown-base", JSON.stringify(begun.answer));
  await landed(repo, "h", [g], ["upper\n"]);
  await refused(repo, "g", [commit(idOf(g), [["a", "lower\n"]])], ["lower\n"], /`A`, which macOS and Windows take for `a`/, "`a` beside the `A` of G, once G is on a ref");
  // A commit kept aside, refused for a clash, is on no ref: nothing says what its tree is.
  const base = await tipOf(repo, "main");
  await landed(repo, "main", [commit(base, [["c", "2\n"]])], ["2\n"]);
  const aside = commit(base, [["c", "3\n"]]);
  assert.equal((await push(repo, "main", [aside], ["3\n"])).answer.status, "conflict");
  await refused(repo, "on-aside", [commit(idOf(aside), [["z", "z\n"]])], ["z\n"], /on none of its refs/, "a ref started on a commit kept aside");
  assert.equal((await call(`${repo}/refs/on-aside`)).status, 404);
  // The commit itself starts one, on what it was made on.
  await landed(repo, "on-aside", [aside], ["3\n"]);
  // And from nothing, as ever; a removal there is of nothing it holds.
  await refused(repo, "fresh", [commit(null, [["zz", null]])], [], /removes `zz`, which the ref does not have/, "a removal on a ref started from nothing");
});

test("a commit put on a newer tip is put there unsigned, as Git's rebase puts it", async () => {
  // Round 32: a signed commit the server put on a newer tip kept its `gpgsig`, made over another
  // parent and tree, and Git called the signature bad.
  const repo = fresh();
  const base = await landed(repo, "main", [commit(null, [["a", "a\n"]])], ["a\n"]);
  await landed(repo, "main", [commit(base, [["b", "b\n"]])], ["b\n"]);
  const header = "author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n";
  const signature = "gpgsig -----BEGIN PGP SIGNATURE-----\n \n iQEzBAAB\n -----END PGP SIGNATURE-----\n";
  const signed = (parent: Uint8Array, path: string) =>
    encode({ parents: [parent], rest: text(`${header}${signature}encoding UTF-8\n\nsigned ${path}\n`), changes: [{ path: text(path), entry: { mode: 0o100644, id: blobIdOf(text(`${path}\n`)) } }] });
  const bytesOf = async (id: string) => new Uint8Array(await (await call(`${repo}/commits/${id}`)).arrayBuffer());
  const moved = await push(repo, "main", [signed(base, "q")], ["q\n"]);
  assert.equal(moved.answer.status, "rebased", JSON.stringify(moved.answer));
  const rest = new TextDecoder().decode(await bytesOf(moved.answer.commit!));
  assert.ok(!rest.includes("gpgsig") && !rest.includes("SIGNATURE") && !rest.includes("iQEzBAAB"), rest);
  assert.ok(rest.includes(`${header}encoding UTF-8\n\nsigned q\n`), rest);
  // Taken as it was sent, it is as it was signed.
  const tip = await tipOf(repo, "main");
  const kept = await push(repo, "main", [signed(tip, "r")], ["r\n"]);
  assert.equal(kept.answer.status, "updated", JSON.stringify(kept.answer));
  assert.ok(new TextDecoder().decode(await bytesOf(kept.answer.commit!)).includes(signature));
});

test("a signed commit the server merges by union is put on the tip unsigned, and nothing else of its header changes", async () => {
  // A review of the thirty-second round's pull request: the merge was made unsigned, and then held
  // to the signed commit's header, so a signed push that needed a union merge was refused.
  const repo = fresh();
  const rules = "f merge=union\n";
  const header = "author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n";
  const signature = "gpgsig -----BEGIN PGP SIGNATURE-----\n \n iQEzBAAB\n -----END PGP SIGNATURE-----\n";
  const entry = (body: string) => ({ mode: 0o100644, id: blobIdOf(text(body)) });
  const base = await landed(repo, "main", [commit(null, [[".gitattributes", rules], ["f", "base\n"]])], [rules, "base\n"]);
  await landed(repo, "main", [commit(base, [["f", "base\ntheirs\n"]])], ["base\ntheirs\n"]);
  const signed = encode({ parents: [base], rest: text(`${header}${signature}\nmine\n`), changes: [{ path: text("f"), entry: entry("base\nmine\n") }] });
  const stated = { attributes: [{ path: ".gitattributes", entry: { mode: 0o100644, id: hex(blobIdOf(text(rules))) } }], union: [{ path: "f", base: { mode: 0o100644, id: hex(blobIdOf(text("base\n"))) } }] };
  const parts = [signed, text(JSON.stringify(stated)), ...["base\nmine\n", rules, "base\n"].map((b) => joined([Uint8Array.of(0), text(b)]))];
  const response = await call(`${repo}/push/main?commits=1&z=1&stated=1`, { method: "POST", body: frame(parts) });
  const answer = (await response.json()) as Answer & { merged?: string[] };
  assert.equal(response.status, 200, JSON.stringify(answer));
  assert.equal(answer.status, "rebased", JSON.stringify(answer));
  assert.deepEqual(answer.merged, ["f"]);
  const made = decode(new Uint8Array(await (await call(`${repo}/commits/${answer.commit}`)).arrayBuffer()));
  assert.equal(new TextDecoder().decode(made.rest), `${header}\nmine\n`);
  // Both lines, as Git's union merge keeps them.
  const both = ["base\ntheirs\nmine\n", "base\nmine\ntheirs\n"].map((b) => hex(blobIdOf(text(b))));
  assert.ok(both.includes(hex(made.changes[0]!.entry!.id)), "the union path was not merged");
  // What lands a merge holds it to the commit sent in everything but its parent, its signature and
  // the union paths' contents: another header is refused, signed or not.
  const tip = await tipOf(repo, "main");
  const stub = [...objects.entries()].find(([name]) => name.endsWith(repo))![1] as { landMerged: (...args: unknown[]) => Promise<unknown> };
  const seq = ((await (await call(`${repo}/refs/main`)).json()) as { seq: number }).seq;
  const merged = "base\ntheirs\nmine\nmore\n";
  const placed = [{ id: blobIdOf(text(merged)), pack: null, at: 0, length: merged.length }];
  for (const [rest, why] of [
    [`${header.replace("t <t@", "u <t@")}\nmine\n`, "an author changed"],
    [`${header}${signature}\nmine\n`, "the signature kept"],
    [`${header}\nyours\n`, "a message changed"],
  ] as const) {
    const remade = encode({ parents: [tip], rest: text(rest), changes: [{ path: text("f"), entry: entry(merged) }] });
    await assert.rejects(stub.landMerged("main", [signed], [remade], seq, ["f"], placed, null), /changed more than contents/, why);
  }
});

test("a statement of union paths is what nv writes, keys and all, or it is refused", async () => {
  // Seventy-fourth round: a statement with a byte-order mark before it, or with a key nv never
  // writes (`__proto__` among them), was taken; what comes in is checked, all of it.
  const rules = "f merge=union\n";
  const entry = (body: string) => ({ mode: 0o100644, id: hex(blobIdOf(text(body))) });
  const stated = { attributes: [{ path: ".gitattributes", entry: entry(rules) }], union: [{ path: "f", base: entry("base\n") }] };
  const said = JSON.stringify(stated);
  const cases: [string, Uint8Array, number][] = [
    ["a byte-order mark first", joined([Uint8Array.of(0xef, 0xbb, 0xbf), text(said)]), 400],
    ["a __proto__ key", text(`${said.slice(0, -1)},"__proto__":{"union":[]}}`), 400],
    ["another key", text(`${said.slice(0, -1)},"merged":[]}`), 400],
    ["another key in a path's statement", text(said.replace('"path":"f"', '"path":"f","why":1')), 400],
    ["another key in an entry", text(said.replace('"mode":33188,', '"mode":33188,"kind":"blob",')), 400],
    // Seventy-fifth round: spellings nv never writes were taken, and a path stated twice was
    // answered 409 and kept aside, as a clash on a path the server would merge.
    ["a key twice", text(`{"union":[],${said.slice(1)}`), 400],
    ["a mode as 33188.0", text(said.replaceAll('"mode":33188', '"mode":33188.0')), 400],
    ["a space nv does not write", text(said.replace('"union":', '"union": ')), 400],
    ["a path stated twice", text(JSON.stringify({ ...stated, union: [...stated.union, ...stated.union] })), 400],
    ["a rule stated twice", text(JSON.stringify({ ...stated, attributes: [...stated.attributes, ...stated.attributes] })), 400],
    ["as nv writes it", text(said), 200],
  ];
  for (const [why, statement, status] of cases) {
    const repo = fresh();
    const base = await landed(repo, "main", [commit(null, [[".gitattributes", rules], ["f", "base\n"]])], [rules, "base\n"]);
    await landed(repo, "main", [commit(base, [["f", "base\ntheirs\n"]])], ["base\ntheirs\n"]);
    const mine = commit(base, [["f", "base\nmine\n"]]);
    const parts = [mine, statement, ...["base\nmine\n", rules, "base\n"].map((b) => joined([Uint8Array.of(0), text(b)]))];
    const response = await call(`${repo}/push/main?commits=1&z=1&stated=1`, { method: "POST", body: frame(parts) });
    assert.equal(response.status, status, `${why}: ${await response.text()}`);
  }
});

test("a union push to a ref started on another ref's commit is merged on that commit's base and rules, not the pusher's word", async () => {
  // Thirty-seventh round: on such a ref the base and the rules the pusher stated were taken as
  // said, though the commit the ref began on says what they were. A base with the other writer's
  // line in it dropped that line; rules the ref never had merged where Git conflicts. On `main`,
  // the same pushes were refused.
  const entry = (body: string) => ({ mode: 0o100644, id: hex(blobIdOf(text(body))) });
  const unionPush = async (repo: string, ref: string, parent: Uint8Array, mine: string, base: string, rules: string, sent: string[]) => {
    const stated = { attributes: [{ path: ".gitattributes", entry: entry(rules) }], union: [{ path: "f", base: entry(base) }] };
    const parts = [commit(parent, [["f", mine]]), text(JSON.stringify(stated)), ...[mine, ...sent].map((b) => joined([Uint8Array.of(0), text(b)]))];
    const response = await call(`${repo}/push/${ref}?commits=1&z=1&stated=1`, { method: "POST", body: frame(parts) });
    return { status: response.status, answer: (await response.json()) as Answer & { merged?: string[] } };
  };
  const fileAt = async (repo: string, ref: string) => {
    const tip = await tipOf(repo, ref);
    const made = decode(new Uint8Array(await (await call(`${repo}/commits/${hex(tip)}`)).arrayBuffer()));
    return hex(made.changes.find((c) => new TextDecoder().decode(c.path) === "f")!.entry!.id);
  };
  const rules = "f merge=union\n";
  for (const ref of ["main", "n"]) {
    for (const withRules of [true, false]) {
      const repo = fresh();
      const c0 = await landed(repo, "main", [commit(null, [["f", "a\n"], ...(withRules ? [[".gitattributes", rules] as [string, string]] : [])])], ["a\n", ...(withRules ? [rules] : [])]);
      const c1 = await landed(repo, "main", [commit(c0, [["g", "1\n"]])], ["1\n"]);
      // Writer D adds a line to `f` on `ref`, on c1.
      await landed(repo, ref, [commit(c1, [["f", "a\nD\n"]])], ["a\nD\n"]);
      const where = `${ref}, ${withRules ? "with" : "without"} rules`;
      if (withRules) {
        // Writer E, on c1, says `f` was at c1 what D made it.
        const lied = await unionPush(repo, ref, c1, "a\nE\n", "a\nD\n", rules, []);
        assert.notEqual(lied.answer.status, "rebased", `${where}: merged on a base the ref never had: ${JSON.stringify(lied.answer)}`);
        assert.equal(await fileAt(repo, ref), hex(blobIdOf(text("a\nD\n"))), where);
        // Said truly, it is merged, and both lines are kept.
        const told = await unionPush(repo, ref, c1, "a\nE\n", "a\n", rules, []);
        assert.equal(told.answer.status, "rebased", `${where}: ${JSON.stringify(told.answer)}`);
        assert.deepEqual(told.answer.merged, ["f"], where);
        const both = ["a\nD\nE\n", "a\nE\nD\n"].map((b) => hex(blobIdOf(text(b))));
        assert.ok(both.includes(await fileAt(repo, ref)), where);
      } else {
        // Writer E says c1 had rules that merge `f` by union.
        const lied = await unionPush(repo, ref, c1, "a\nE\n", "a\n", rules, [rules]);
        assert.notEqual(lied.answer.status, "rebased", `${where}: merged by rules the ref never had: ${JSON.stringify(lied.answer)}`);
        assert.equal(await fileAt(repo, ref), hex(blobIdOf(text("a\nD\n"))), where);
      }
    }
  }
});

test("a ref started on a commit the other ref has since gone past holds that commit's tree, not the other's tip", async () => {
  const repo = fresh();
  const t1 = await landed(repo, "main", [commit(null, [["README", "r\n"], ["docs/a", "a\n"], ["keep/k", "k\n"]])], ["r\n", "a\n", "k\n"]);
  // After t1, `main` renames `README` to `Readme`, removes `docs`, and adds `Lib/x`.
  await landed(repo, "main", [commit(t1, [["README", null], ["Readme", "r\n"]])], ["r\n"]);
  await landed(repo, "main", [commit(await tipOf(repo, "main"), [["docs/a", null], ["Lib/x", "x\n"]])], ["x\n"]);
  // `old` starts on t1: it has `README`, `docs/a` and `keep/k`; not `Readme`, nor `Lib`.
  const o1 = await landed(repo, "old", [commit(t1, [["o", "o\n"]])], ["o\n"]);
  await refused(repo, "old", [commit(o1, [["readme", "x\n"]])], ["x\n"], /`README`/, "`readme` beside the `README` of t1");
  await refused(repo, "old", [commit(o1, [["DOCS/b", "x\n"]])], ["x\n"], /`docs`/, "`DOCS/b` beside the `docs/a` of t1");
  await refused(repo, "old", [commit(o1, [["Readme", null]])], [], /`README`/, "the removal of `Readme`, which t1 has as `README`");
  await refused(repo, "old", [commit(o1, [["Lib/x", null]])], [], /removes `Lib\/x`, which the ref does not have/, "the removal of `Lib/x`, which t1 does not have");
  const o2 = await landed(repo, "old", [commit(o1, [["lib/y", "y\n"]])], ["y\n"]);
  const o3 = await landed(repo, "old", [commit(o2, [["docs/a", null]])], []);
  // Its `docs` gone, the other spelling may come.
  await landed(repo, "old", [commit(o3, [["Docs/c", "c\n"]])], ["c\n"]);
  // And a ref started on that ref's commit holds what that one did there: through two refs.
  const deeper = await landed(repo, "older", [commit(o2, [["p", "p\n"]])], ["p\n"]);
  await refused(repo, "older", [commit(deeper, [["LIB/z", "z\n"]])], ["z\n"], /`lib`/, "`LIB/z` beside the `lib/y` of old");
  await refused(repo, "older", [commit(deeper, [["readme", "z\n"]])], ["z\n"], /`README`/, "`readme` beside the `README` of t1, through old");
  await refused(repo, "older", [commit(deeper, [["Docs/z", "z\n"]])], ["z\n"], /`docs`/, "`Docs/z` beside the `docs/a` of t1, which old removed after");
  await landed(repo, "older", [commit(deeper, [["docs/a", null], ["keep/k", null]])], []);
});

test("a ref started on a commit with a directory set whole holds what is below it", async () => {
  const blob = (s: string) => blobIdOf(text(s));
  const tree = (entries: [string, number, Uint8Array][]) => joined(entries.flatMap(([name, mode, id]) => [u32(mode), u32(text(name).length), text(name), id]));
  const treeId = (bytes: Uint8Array) => blake3(joined([Uint8Array.of(2), bytes]));
  const s = tree([["r", 0o100644, blob("r\n")]]);
  const top = tree([["s", 0o40000, treeId(s)]]);
  const repo = fresh();
  assert.equal((await call(`${repo}/adopt/trees`, { method: "POST", body: frame([s, top]) })).status, 200);
  const link = encode({ parents: [], rest: text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nlink\n"), changes: [{ path: text("d"), entry: { mode: 0o40000, id: treeId(top) } }] });
  const t1 = await landed(repo, "main", [link], ["r\n"]);
  // `main` then changes what is below the directory, file by file.
  await landed(repo, "main", [commit(t1, [["d/s/r", null], ["d/s/R2", "2\n"]])], ["2\n"]);
  const b1 = await landed(repo, "branch", [commit(t1, [["b", "b\n"]])], ["b\n"]);
  await refused(repo, "branch", [commit(b1, [["d/s/R", "x\n"]])], ["x\n"], /`d\/s\/r`/, "`d/s/R` beside the linked `d/s/r`");
  await refused(repo, "branch", [commit(b1, [["d/s/R2", null]])], [], /removes `d\/s\/R2`, which the ref does not have/, "the removal of what main added after");
  await landed(repo, "branch", [commit(b1, [["d/s/r", null], ["d/s/r2", "2\n"]])], ["2\n"]);
});

// Eighty-second round: a ref started on a commit, where the ref it came from changed a directory
// as one path after that commit, held what was below the directory as the change that set it
// left it, or nothing where no change had set it: the files changed below it before the commit
// were forgotten. It took `L/d/Z` beside `L/d/z`, refused the removal of `L/d/z`, and below a link
// took the removal of `L/d/x`, which the commit no longer had.
test("a ref started before a directory was changed as one path holds what was below it then", async () => {
  const blob = (s: string) => blobIdOf(text(s));
  const tree = (entries: [string, number, Uint8Array][]) => joined(entries.flatMap(([name, mode, id]) => [u32(mode), u32(text(name).length), text(name), id]));
  const treeId = (bytes: Uint8Array) => blake3(joined([Uint8Array.of(2), bytes]));
  const dd = tree([["x", 0o100644, blob("c\n")]]);
  const sub = tree([["d", 0o40000, treeId(dd)]]);
  const set = (parent: Uint8Array | null, path: string, mode: number, id: Uint8Array) =>
    encode({ parents: parent ? [parent] : [], rest: text(`author t <t@example.com> ${++n} +0000\ncommitter t <t@example.com> ${n} +0000\n\nm${n}\n`), changes: [{ path: text(path), entry: { mode, id } }] });
  const ways: [string, (p: Uint8Array) => Uint8Array, (p: Uint8Array) => Uint8Array, string[]][] = [
    ["plain, L made a file", (p) => commit(p, [["L/d/x", "c\n"]]), (p) => commit(p, [["L", "c\n"]]), ["c\n"]],
    ["plain, L/d removed as one path", (p) => commit(p, [["L/d/x", "c\n"]]), (p) => commit(p, [["L/d", null]]), []],
    ["a link, set again the same", (p) => set(p, "L", 0o40000, treeId(sub)), (p) => set(p, "L", 0o40000, treeId(sub)), ["c\n"]],
    ["a link, L made a file", (p) => set(p, "L", 0o40000, treeId(sub)), (p) => commit(p, [["L", "c\n"]]), ["c\n"]],
  ];
  for (const [what, first, then, bodies] of ways) {
    const repo = fresh();
    assert.equal((await call(`${repo}/adopt/trees`, { method: "POST", body: frame([dd, sub]) })).status, 200);
    const t0 = await landed(repo, "main", [commit(null, [["top", "t\n"]])], ["t\n"]);
    const t1 = await landed(repo, "main", [first(t0)], ["c\n"]);
    const c = await landed(repo, "main", [commit(t1, [["L/d/z", "c\n"], ["L/d/x", null]])], ["c\n"]);
    await landed(repo, "main", [then(c)], bodies);
    let k = 0;
    const on = async () => `f${++k}`;
    await refused(repo, await on(), [commit(c, [["L/d/Z", "c\n"]])], ["c\n"], /`L\/d\/z`/, `${what}: \`L/d/Z\` beside the \`L/d/z\` the commit has`);
    await refused(repo, await on(), [commit(c, [["L/d/x", null]])], [], /removes `L\/d\/x`, which the ref does not have/, `${what}: the removal of \`L/d/x\`, which the commit had removed`);
    await landed(repo, await on(), [commit(c, [["L/d/z", null]])], []);
    await landed(repo, await on(), [commit(c, [["L/d/X", "c\n"]])], ["c\n"]);
  }
});

// And a file the ref it came from made a directory after that commit, by a change below it: the
// file went with the directory's spellings, and the new ref took `A` beside the `a` the
// commit has, and refused its removal.
test("a ref started before a file was made a directory below it holds the file", async () => {
  const repo = fresh();
  const c = await landed(repo, "main", [commit(null, [["a", "a\n"], ["k", "k\n"]])], ["a\n", "k\n"]);
  await landed(repo, "main", [commit(c, [["a/D", "d\n"]])], ["d\n"]);
  await refused(repo, "f1", [commit(c, [["A", "x\n"]])], ["x\n"], /`a`/, "`A` beside the `a` the commit has");
  await landed(repo, "f2", [commit(c, [["a", null]])], []);
});

// Eighty-third round: a commit that made `N/D` a file and removed what was below it, in one
// commit, and the ref it came from removed `N/D` after: a ref started on the commit put the
// removal below back after the file, as if it came later, and forgot the file. It refused the
// removal of `N/D` and took `N/d` beside it.
test("a ref started on a commit that set a file where it removed what was below holds the file", async () => {
  for (const [what, set, gone] of [
    ["N/D made a file", "N/D", "N/D"],
    ["N made a file", "N", "N"],
  ] as const) {
    const repo = fresh();
    const t0 = await landed(repo, "main", [commit(null, [["N/D/x", "c\n"]])], ["c\n"]);
    const c = await landed(repo, "main", [commit(t0, [["N/D/x", null], [set, "c\n"]])], ["c\n"]);
    await landed(repo, "main", [commit(c, [[gone, null]])], []);
    await refused(repo, "f1", [commit(c, [[set.replace(/[^/]+$/, (last) => last.toLowerCase()), "x\n"]])], ["x\n"], new RegExp(`\`${set}\``), `${what}: a twin beside the file the commit has`);
    await landed(repo, "f2", [commit(c, [[set, null]])], []);
  }
});

// Eighty-fifth round: a file `x`, then a path below it (which makes `x` a directory without the
// commit saying so), then commit C removed what was below: C has no `x`. Once the ref it came from
// changed something below `x` after C, a ref started on C held the file `x` again: its removal
// landed as nothing, and `X` was refused beside it. So within a ref started on a commit, and
// inside a directory set whole.
test("a ref started on a commit holds no file a path set below it since took away", async () => {
  for (const [what, below, later] of [
    ["later below x", "x/x/Y", "x/b"],
    ["later x/b at depth 1", "x/Y", "x/b"],
  ] as const) {
    const repo = fresh();
    const t0 = await landed(repo, "main", [commit(null, [["x", "x\n"], ["k", "k\n"]])], ["x\n", "k\n"]);
    const t1 = await landed(repo, "main", [commit(t0, [[below, "y\n"]])], ["y\n"]);
    const c = await landed(repo, "main", [commit(t1, [[below, null]])], []);
    await landed(repo, "main", [commit(c, [[later, "b\n"]])], ["b\n"]);
    await refused(repo, "f1", [commit(c, [["x", null]])], [], /x/, `${what}: the removal of an \`x\` C does not have`);
    await landed(repo, "f2", [commit(c, [["X", "X\n"]])], ["X\n"]);
    await landed(repo, "f3", [commit(c, [["X/q", "q\n"]])], ["q\n"]);
  }
  // A ref started on a commit where `x` is a file, that then sets a path below it: a ref started
  // on its commit has no file `x`.
  const repo = fresh();
  const t0 = await landed(repo, "main", [commit(null, [["x", "x\n"]])], ["x\n"]);
  const o1 = await landed(repo, "o", [commit(t0, [["x/b", "b\n"]])], ["b\n"]);
  const o2 = await landed(repo, "o", [commit(o1, [["x/b", null]])], []);
  await landed(repo, "o", [commit(o2, [["x/c", "c\n"]])], ["c\n"]);
  await refused(repo, "h1", [commit(o2, [["x", null]])], [], /x/, "the removal of an `x` the started ref's commit does not have");
  await landed(repo, "h2", [commit(o2, [["X", "X\n"]])], ["X\n"]);
});

test("a union merge on the server costs what its paths and commits are, not their square", async () => {
  // Fifty-seventh round: each union path of each commit was looked for among all of them, and
  // 1,000 paths of two lines a side took 20 s, three commits of them 54 s, holding every other
  // repository's reads as long.
  const rules = "* merge=union\n";
  const timed = async (count: number) => {
    const repo = fresh();
    const names = Array.from({ length: count }, (_, i) => `f${String(i).padStart(5, "0")}`);
    const base = await landed(repo, "main", [commit(null, [[".gitattributes", rules], ...names.map((p): [string, string] => [p, "x\n"])])], [rules, "x\n"]);
    await landed(repo, "main", [commit(base, names.map((p) => [p, "x\nA\n"]))], ["x\nA\n"]);
    const chain: Uint8Array[] = [];
    const bodies: string[] = [];
    let parent: Uint8Array = base;
    for (let k = 0; k < 3; k++) {
      const body = "x\n" + Array.from({ length: k + 1 }, (_, i) => `B${i}\n`).join("");
      bodies.push(body);
      const made = commit(parent, names.map((p) => [p, body]));
      chain.push(made);
      parent = idOf(made);
    }
    const stated = {
      attributes: [{ path: ".gitattributes", entry: { mode: 0o100644, id: hex(blobIdOf(text(rules))) } }],
      union: names.map((path) => ({ path, base: { mode: 0o100644, id: hex(blobIdOf(text("x\n"))) } })),
    };
    const parts = [...chain, text(JSON.stringify(stated)), ...[...bodies, "x\n", rules].map((b) => joined([Uint8Array.of(0), text(b)]))];
    const began = performance.now();
    const response = await call(`${repo}/push/main?commits=${chain.length}&z=1&stated=1`, { method: "POST", body: frame(parts) });
    const answer = (await response.json()) as Answer;
    const took = performance.now() - began;
    assert.equal(response.status, 200, JSON.stringify(answer));
    assert.equal(answer.status, "rebased", JSON.stringify(answer));
    return took;
  };
  await timed(50);
  const small = await timed(250);
  const large = await timed(1000);
  // Four times the paths: four times the work, and a margin for what is fixed in a push.
  assert.ok(large < small * 8, `250 paths ${small.toFixed(0)} ms, 1,000 paths ${large.toFixed(0)} ms`);
});

test("a ref is started on a line of refs started on refs no deeper than a clone follows", async () => {
  // Sixty-fifth round: refs started each on the one before, 66 deep, were taken; a clone follows
  // 64 starts, and of the deepest ref said the commit it began on was never given.
  const repo = fresh();
  let tip = await landed(repo, "main", [commit(null, [["c", "0\n"]])], ["0\n"]);
  tip = await landed(repo, "main", [commit(tip, [["c", "1\n"]])], ["1\n"]);
  for (let i = 1; i <= STARTS_MAX; i++) tip = await landed(repo, `r${i}`, [commit(tip, [[`f${i}`, `${i}\n`]])], [`${i}\n`]);
  const deeper = `r${STARTS_MAX + 1}`;
  await refused(repo, deeper, [commit(tip, [["g", "g\n"]])], ["g\n"], new RegExp(`${STARTS_MAX} refs`), "a ref started deeper than a clone follows");
  assert.equal((await call(`${repo}/refs/${deeper}`)).status, 404);
});

// Seventy-seventh round: a commit with no parent, pushed to a ref started on another ref's commit,
// was checked against the ref's own commits only, and landed over a file the history below the
// start had changed (on the ref it was started from, it was refused as a conflict). Its base is
// below the start, which the ref's history does not reach: refused as a push on a parent below the
// start is. And put on the tip of a ref that began with no parent, it was said to have been signed.
test("a commit with no parent does not land on a ref started on another's commit", async () => {
  const repo = fresh();
  const c0 = await landed(repo, "main", [commit(null, [["a.txt", "a\n"]])], ["a\n"]);
  const c1 = await landed(repo, "main", [commit(c0, [["a.txt", "edited\n"]])], ["edited\n"]);
  await landed(repo, "feat", [commit(c1, [["e", "e\n"]])], ["e\n"]);
  for (const changes of [[["a.txt", "Z\n"]], [["a.txt", null]], [["new", "n\n"]]] as [string, string | null][][]) {
    const pushed = await push(repo, "feat", [commit(null, changes)], changes.flatMap(([, b]) => (b === null ? [] : [b])));
    assert.equal(pushed.status, 409, JSON.stringify([changes, pushed.answer]));
    assert.equal(pushed.answer.status, "unknown-base", JSON.stringify(pushed.answer));
  }
  const since = await (await call(`${repo}/since/feat?after=0&inline=1048576`)).text();
  assert.ok(!since.includes("Z\n"), since);
  // On a ref whose whole history is here, it is put on the tip, and nothing was signed.
  const orphan = await push(repo, "main", [commit(null, [["orphan", "o\n"]])], ["o\n"]);
  assert.equal(orphan.answer.status, "rebased", JSON.stringify(orphan.answer));
  const told = (await (await call(`${repo}/provenance/${orphan.answer.commit}`)).json()) as { signed?: boolean };
  assert.equal(told.signed, false, JSON.stringify(told));
});
