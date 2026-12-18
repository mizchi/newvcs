// The repository's Durable Object (`Repo`), run on node's SQLite in place of a Durable Object's,
// with the limits a Durable Object has where they bear on what is tested: a row of at most 2 MB
// (SQLITE_TOOBIG), and a value of at most 32 MiB handed between the object and the Worker.
// Twenty-third round: commits of 4 MB were refused only where SQLite refused them, and a history
// they made larger than 32 MiB could no longer be read by anyone behind it.
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { encode, idOf, type Commit } from "../src/commit.ts";
import { crossing, DO_ROW, registerWorkerd, storage } from "./durable.ts";

registerWorkerd();
const { Repo, ROW_MAX } = await import("../src/repo.ts");
const { allSteps, asFarAsHanded, RPC_MAX } = await import("../src/steps.ts");

const dbs = new WeakMap<object, DatabaseSync>();
/// How many rows of a repository's tables hold parts of commits.
const parts = (r: object) => Number((dbs.get(r)!.prepare("SELECT count(*) AS n FROM commit_parts").get() as { n: number }).n);

/// A Repo as the Worker sees it: every call's answer held to what may cross, and answered at once.
function repo() {
  const held = storage();
  const inner = new Repo({ storage: held } as never, {} as never);
  dbs.set(inner, held.db);
  return new Proxy(inner, {
    get(target, key) {
      if (key === "inner") return target;
      const value = Reflect.get(target, key);
      if (typeof value !== "function") return value;
      return (...args: unknown[]) => {
        const out = value.apply(target, args);
        const size = crossing(out);
        if (size > 32 * 1024 * 1024) throw new Error(`Serialized RPC arguments or return values are limited to 32MiB, but the size of this value was: ${size} bytes`);
        return out;
      };
    },
  }) as InstanceType<typeof Repo>;
}

const text = (s: string) => new TextEncoder().encode(s);
const said = (message: string) => text(`author a <a@example.com> 1 +0000\ncommitter a <a@example.com> 1 +0000\n\n${message}\n`);

/// A chain of commits on `parent`, each with a message of `size` bytes and no change.
function chain(parent: Uint8Array | null, n: number, size: number, tag = "m"): Uint8Array[] {
  const out: Uint8Array[] = [];
  let previous = parent;
  for (let i = 0; i < n; i++) {
    const commit: Commit = { parents: previous ? [previous] : [], rest: said(`${tag}${i} `.padEnd(size, "x")), changes: [] };
    const bytes = encode(commit);
    out.push(bytes);
    previous = idOf(bytes);
  }
  return out;
}

const last = (c: Uint8Array[]) => idOf(c[c.length - 1]!);
/// A first commit that adds `paths`, for changes after it to remove, all of one content, `held`.
const holding = (paths: string[]) => [
  encode({ parents: [], rest: said("base"), changes: paths.map((p) => ({ path: text(p), entry: { mode: 0o100644, id: new Uint8Array(32).fill(7) } })) }),
];
const held = [{ id: new Uint8Array(32).fill(7), pack: null, at: 0, length: 1 }];
const hex = (b: Uint8Array) => Buffer.from(b).toString("hex");

test("a commit larger than a row is kept, and handed back as it was sent", () => {
  const r = repo();
  const [big] = chain(null, 1, 3 * 1024 * 1024);
  const result = r.push("main", [big!], null);
  assert.equal(result.status, "updated");
  assert.deepEqual(r.commit(idOf(big!)), big);
  const since = r.since("main", 0)!;
  assert.deepEqual(since.since.map((s) => s.bytes), [big]);
  assert.ok(ROW_MAX <= DO_ROW);
});

test("a history larger than may cross at once is handed over in pages, all of it", async () => {
  const r = repo();
  // Nine commits of 4 MB: 36 MB, more than one answer from the object may hold.
  const first = chain(null, 1, 100);
  assert.equal(r.push("main", first, null).status, "updated");
  const big = chain(last(first), 9, 4 * 1024 * 1024, "big");
  for (const c of big) assert.equal(r.push("main", [c], null).status, "updated");
  const head = r.since("main", 1)!;
  assert.ok(crossing(head) <= RPC_MAX + 5 * 1024 * 1024, "one answer stays under what may cross");
  const all = await allSteps(r, "main", 1, head.since, head.seq);
  assert.deepEqual(all.map((s) => s.id), big.map((c) => hex(idOf(c))));
  assert.deepEqual(all.map((s) => s.bytes), big);
  // Asked over HTTP, it is the ref as it was at the last commit handed over: where the next
  // `since` goes on from, until it is where the ref is.
  let seen = 1;
  const came: string[] = [];
  for (let asked = 0; asked < 20; asked++) {
    const answer = asFarAsHanded(r.since("main", seen)!);
    if (answer.since.length === 0) break;
    assert.equal(answer.tip, answer.since[answer.since.length - 1]!.id);
    came.push(...answer.since.map((s) => s.id));
    seen = answer.seq;
  }
  assert.deepEqual(came, big.map((c) => hex(idOf(c))));
  assert.equal(seen, 10);
});

test("a push from behind a large history lands and is told all it missed", async () => {
  const r = repo();
  const first = chain(null, 1, 100);
  r.push("main", first, null);
  const big = chain(last(first), 9, 4 * 1024 * 1024, "big");
  for (const c of big) r.push("main", [c], null);
  // A writer still at the first commit pushes a change: it lands on the tip, and its answer
  // carries what the ref took since, as many pages as that is.
  const mine = chain(last(first), 1, 100, "mine");
  const result = r.push("main", mine, 1);
  assert.equal(result.status, "rebased");
  if (result.status !== "rebased") return;
  const all = await allSteps(r, "main", 1, result.since, result.seq);
  assert.equal(all.length, 10);
  assert.deepEqual(all.slice(0, 9).map((s) => s.bytes), big);
  assert.equal(all[9]!.id, result.commit);
});

test("a large commit kept aside and then dropped leaves no part of it behind", () => {
  const r = repo();
  // A ref that holds `f`: a removal of it is a change that needs no contents. (Until the
  // thirty-second round this began on a parent the repository did not hold, whose paths it did not
  // know; a ref begins there no more.)
  const base = holding(["f"]);
  assert.equal(r.push("main", base, null, held).status, "updated");
  // Two writers change nothing at the same path, so a clash needs a path: kept aside needs a
  // refusal, which a change to the same file makes. Without contents, a removal is a change.
  const theirs = encode({ parents: [last(base)], rest: said("theirs"), changes: [{ path: text("f"), entry: null }] });
  assert.equal(r.push("main", [theirs], null).status, "updated");
  const mine = encode({ parents: [last(base)], rest: said("mine ".padEnd(3 * 1024 * 1024, "y")), changes: [{ path: text("f"), entry: null }] });
  assert.equal(r.push("main", [mine], 1).status, "conflict");
  assert.deepEqual(r.commit(idOf(mine)), mine, "kept aside whole");
  // The oldest kept aside make way for newer ones.
  for (let i = 0; i < 70; i++) {
    const other = encode({ parents: [last(base)], rest: said(`other ${i}`), changes: [{ path: text("f"), entry: null }] });
    r.push("main", [other], 1);
  }
  assert.equal(r.commit(idOf(mine)), null);
  assert.equal(parts((r as unknown as { inner: object }).inner), 0, "no part of it is left");
});

test("a push that begins with commits the ref has lands the rest on them", () => {
  // Twenty-third round: a workspace and its fork share the commits made before the fork, and the
  // second to push was refused, those commits' changes taken for someone else's.
  const r = repo();
  // A ref that holds the paths removed: a removal is a change that needs no contents.
  const base = holding(["b", "b2", "f"]);
  assert.equal(r.push("main", base, null, held).status, "updated");
  const change = (parent: Uint8Array, path: string, message: string) =>
    encode({ parents: [parent], rest: said(message), changes: [{ path: text(path), entry: null }] });
  const shared = change(last(base), "b", "B");
  const forks = change(idOf(shared), "f", "F");
  assert.equal(r.push("main", [shared, forks], 0).status, "updated");
  const mine = change(idOf(shared), "b2", "B2");
  const result = r.push("main", [shared, mine], 0);
  assert.equal(result.status, "rebased");
  if (result.status !== "rebased") return;
  assert.equal(result.commits.length, 1, "the commit the ref had is not put on it again");
  assert.equal(result.seq, 4);
  // A push of nothing but commits the ref has: it has them.
  const again = r.push("main", [shared], 0);
  assert.equal(again.status, "updated");
  if (again.status === "updated") assert.equal(again.commit, hex(idOf(shared)));
  assert.equal(r.head("main")!.seq, 4, "nothing more went on the ref");
});

/// How many statements `run` makes the repository's SQLite run, by statement.
function counted<T>(r: object, run: () => T): { out: T; total: number; by: Map<string, number> } {
  const sql = ((r as { inner: { ctx: { storage: { sql: { exec: (...a: unknown[]) => unknown } } } } }).inner.ctx.storage.sql);
  const exec = sql.exec;
  const by = new Map<string, number>();
  sql.exec = (...args: unknown[]) => {
    const key = String(args[0]).replace(/\s+/g, " ");
    by.set(key, (by.get(key) ?? 0) + 1);
    return exec.apply(sql, args);
  };
  try {
    return { out: run(), by, total: [...by.values()].reduce((a, b) => a + b, 0) };
  } finally {
    sql.exec = exec;
  }
}

/// The plans SQLite makes for the statements `run` asks of the tables of what changed on a ref.
function plansOf<T>(r: object, run: () => T): { out: T; plans: string[] } {
  const inner = (r as { inner: object }).inner;
  const sql = (inner as { ctx: { storage: { sql: { exec: (...a: unknown[]) => unknown } } } }).ctx.storage.sql;
  const db = dbs.get(inner)!;
  const exec = sql.exec;
  const plans: string[] = [];
  sql.exec = (...args: unknown[]) => {
    const query = String(args[0]);
    if (/^\s*SELECT/i.test(query) && /\bchanged(_folded)?\b/.test(query)) {
      const values = args.slice(1).map((v) => (v instanceof ArrayBuffer ? new Uint8Array(v) : v));
      for (const row of db.prepare(`EXPLAIN QUERY PLAN ${query}`).all(...(values as never[])) as { detail: string }[]) plans.push(row.detail);
    }
    return exec.apply(sql, args);
  };
  try {
    return { out: run(), plans };
  } finally {
    sql.exec = exec;
  }
}

test("a push from behind that clashes on many paths asks of each path by its own key", () => {
  // Eighty-eighth round: the clash of a path and of the directories on its way under another
  // spelling was one statement with an OR of them, which SQLite answered by reading every row the
  // ref had changed: 8,000 clashing paths behind 8,000 changes took 11 s, and every other
  // repository waited for it.
  const r = repo();
  const id = new Uint8Array(32).fill(7);
  const placed = { id, pack: new Uint8Array(32).fill(200), at: 0, length: 10 };
  const paths = Array.from({ length: 200 }, (_, i) => `d${i % 20}/f${i}`);
  const commit = (parent: Uint8Array | null, message: string, mode = 0o100644) =>
    encode({ parents: parent ? [parent] : [], rest: said(message), changes: paths.map((p) => ({ path: text(p), entry: { mode, id } })) });
  const c1 = commit(null, "c1");
  assert.equal(r.push("main", [c1], null, [placed]).status, "updated");
  const c2 = commit(idOf(c1), "c2", 0o100755);
  assert.equal(r.push("main", [c2], 0, [placed]).status, "updated");
  const behind = encode({ parents: [idOf(c1)], rest: said("b"), changes: paths.map((p) => ({ path: text(p), entry: { mode: 0o100644, id: new Uint8Array(32).fill(9) } })) });
  const placed9 = { ...placed, id: new Uint8Array(32).fill(9) };
  const { out, plans } = plansOf(r, () => r.push("main", [behind], 0, [placed9]));
  assert.equal(out.status, "conflict");
  const byRefAlone = plans.filter((p) => (/^SCAN/.test(p) && p !== "SCAN CONSTANT ROW") || /\(ref=\?\)$/.test(p));
  assert.deepEqual(byRefAlone, [], plans.join("\n"));
});

test("a push of one file to a ref with nothing set whole asks only what it needs", () => {
  const r = repo();
  const content = (n: number) => {
    const id = new Uint8Array(32).fill(n);
    return { id, placed: { id, pack: new Uint8Array(32).fill(200), at: n * 10, length: 10 } };
  };
  let previous: Uint8Array | null = null;
  let after: number | null = null;
  const pushOne = (n: number, parent: Uint8Array | null) => {
    const { id, placed } = content(n);
    const bytes = encode({ parents: parent ? [parent] : [], rest: said(`file ${n}`), changes: [{ path: text(`w/f${n}`), entry: { mode: 0o100644, id } }] });
    return { bytes, result: r.push("main", [bytes], after, [placed]) };
  };
  for (let n = 1; n <= 5; n++) {
    const { bytes, result } = pushOne(n, previous);
    assert.equal(result.status, "updated");
    previous = idOf(bytes);
    after = (result as { seq: number }).seq;
  }
  // On the tip, and on a tip that moved since (as every writer but one is, when many push).
  const onTip = counted(r, () => pushOne(6, previous));
  assert.equal(onTip.out.result.status, "updated");
  const behind = counted(r, () => pushOne(7, previous));
  assert.equal(behind.out.result.status, "rebased");
  const say = (c: { total: number; by: Map<string, number> }) => [...c.by].map(([k, n]) => `${n} ${k.slice(0, 100)}`).join("\n");
  // Measured before: 27 and 31. Each statement a push runs is time the repository's one thread
  // spends while every other writer waits (64 writers on node: 1,002 pushes/s at c877c8e, 623 now).
  assert.ok(onTip.total <= 19, `${onTip.total} statements:\n${say(onTip)}`);
  assert.ok(behind.total <= 23, `${behind.total} statements:\n${say(behind)}`);
});

// Eighty-seventh round: a commit whose parent has `README` and that adds `readme` is no tree a
// file system that folds case can hold, and was checked only on the tip it was put on. Where the
// ref had removed `README` since, it landed rebased. The same for a directory. The commit is
// checked against what changed since its parent too: a spelling of one of those is the same
// file there, and the push is refused as one that touched it, for its sync to merge.
test("a commit beside a spelling its parent has is refused, wherever the tip has gone since", () => {
  for (const [held, twin] of [["README", "readme"], ["D/f", "d/f"], ["D/f", "d/g"], ["D", "d/g"]] as const) {
    const r = repo();
    const id = new Uint8Array(32).fill(5);
    const placed = { id, pack: new Uint8Array(32).fill(205), at: 0, length: 10 };
    const c0 = encode({ parents: [], rest: said("c0"), changes: [{ path: text(held), entry: { mode: 0o100644, id } }, { path: text("x"), entry: { mode: 0o100644, id } }] });
    assert.equal(r.push("main", [c0], null, [placed]).status, "updated");
    // On the tip: refused as it always was.
    const onTip = encode({ parents: [idOf(c0)], rest: said("twin"), changes: [{ path: text(twin), entry: { mode: 0o100644, id } }] });
    assert.throws(() => r.push("main", [onTip], null, []), /macOS and Windows take for/, `${held} ${twin} on the tip`);
    // The ref removes what the parent had; the twin, on that parent, is not put on the new tip.
    const gone = encode({ parents: [idOf(c0)], rest: said("gone"), changes: [{ path: text(held), entry: null }] });
    assert.equal(r.push("main", [gone], null, []).status, "updated");
    const behind = encode({ parents: [idOf(c0)], rest: said("twin behind"), changes: [{ path: text(twin), entry: { mode: 0o100644, id } }] });
    const result = r.push("main", [behind], null, []);
    assert.equal(result.status, "conflict", `${held} ${twin}: ${JSON.stringify(result)}`);
    // A path that touches nothing the ref changed since lands as before.
    const other = encode({ parents: [idOf(c0)], rest: said("other"), changes: [{ path: text("x"), entry: { mode: 0o100755, id } }] });
    assert.equal(r.push("main", [other], null, []).status, "rebased", `${held} ${twin}`);
  }
});

// Thirty-first round: one push of 2,000 paths 500 directories deep held the server for 98 s,
// every other request waiting: each directory of each path was folded again from the root and
// asked of SQLite again, though the paths shared them all. And one push of 50,000 paths that name
// one content looked it up 50,000 times.
const most = (c: { total: number; by: Map<string, number> }) =>
  [...c.by]
    .sort((a, b) => b[1] - a[1])
    .slice(0, 8)
    .map(([k, n]) => `${n} ${k.slice(0, 100)}`)
    .join("\n");

test("a push costs each path and each directory on their way once, however deep and however shared", () => {
  const r = repo();
  const id = new Uint8Array(32).fill(3);
  const placed = { id, pack: new Uint8Array(32).fill(201), at: 0, length: 10 };
  const deep = "d/".repeat(200);
  const paths = Array.from({ length: 500 }, (_, i) => `${deep}f${i}`);
  const bytes = encode({ parents: [], rest: said("deep"), changes: paths.map((path) => ({ path: text(path), entry: { mode: 0o100644, id } })) });
  const pushed = counted(r, () => r.push("main", [bytes], null, [placed]));
  assert.equal(pushed.out.status, "updated");
  // 500 paths and 200 directories: a few statements for each, not one for each directory of each path.
  assert.ok(pushed.total <= 3 * (500 + 200), `${pushed.total} statements:\n${most(pushed)}`);
  const lookups = [...pushed.by].filter(([k]) => k.includes("FROM placed")).reduce((n, [, c]) => n + c, 0);
  assert.ok(lookups <= 4, `the one content was looked up ${lookups} times`);
  // And what is spelled is what a push of each path by itself would have spelled.
  const twin = encode({ parents: [idOf(bytes)], rest: said("twin"), changes: [{ path: text(`${"d/".repeat(120)}D/x`), entry: { mode: 0o100644, id } }] });
  assert.throws(() => r.push("main", [twin], null, []), /macOS and Windows take for/);
});

// Sixtieth round: the same push put on a tip that moved since its base asked SQLite of every
// directory of every path whether it had moved, and a union push asked it again, twice: 1,000
// union paths 500 directories deep held every repository for 13 s, a plain push of 1,990 such
// paths 9 s where on the tip it took 2.
test("a push put on a moved tip, and its merge by union, cost each directory on their way once", () => {
  const r = repo();
  const id = (n: number) => new Uint8Array(32).fill(n);
  const placed = (n: number) => ({ id: id(n), pack: new Uint8Array(32).fill(203), at: n * 10, length: 10 });
  const deep = "d/".repeat(200);
  const paths = Array.from({ length: 500 }, (_, i) => `${deep}f${i}`);
  const rulesId = id(9);
  const base = encode({
    parents: [],
    rest: said("base"),
    changes: [{ path: text(".gitattributes"), entry: { mode: 0o100644, id: rulesId } }, ...paths.map((path) => ({ path: text(path), entry: { mode: 0o100644, id: id(1) } }))],
  });
  assert.equal(r.push("main", [base], null, [placed(1), placed(9)]).status, "updated");
  // Another writer's push lands first: elsewhere, and then on the same paths.
  const other = encode({ parents: [idOf(base)], rest: said("other"), changes: [{ path: text("o"), entry: { mode: 0o100644, id: id(2) } }] });
  assert.equal(r.push("main", [other], null, [placed(2)]).status, "updated");
  const mine = encode({ parents: [idOf(base)], rest: said("mine"), changes: paths.map((path) => ({ path: text(path), entry: { mode: 0o100644, id: id(3) } })) });
  // A few statements for each path and each directory (it replaces what each path was), not one
  // for each directory of each path: 102,055 before.
  const pushed = counted(r, () => r.push("main", [mine], null, [placed(3)]));
  assert.equal(pushed.out.status, "rebased");
  assert.ok(pushed.total <= 5 * (500 + 200), `${pushed.total} statements:\n${most(pushed)}`);
  // The same paths again, on a tip that changed them: refused, and then planned as a union merge.
  const landed = Uint8Array.from((pushed.out as { commit: string }).commit.match(/../g)!.map((b) => parseInt(b, 16)));
  const theirs = encode({ parents: [landed], rest: said("theirs"), changes: paths.map((path) => ({ path: text(path), entry: { mode: 0o100644, id: id(4) } })) });
  assert.equal(r.push("main", [theirs], null, [placed(4)]).status, "updated");
  const again = encode({ parents: [landed], rest: said("again"), changes: paths.map((path) => ({ path: text(path), entry: { mode: 0o100644, id: id(5) } })) });
  const refused = counted(r, () => r.push("main", [again], null, [placed(5)]));
  assert.equal(refused.out.status, "conflict");
  assert.ok(refused.total <= 5 * (500 + 200), `${refused.total} statements:\n${most(refused)}`);
  const hexed = (b: Uint8Array) => [...b].map((x) => x.toString(16).padStart(2, "0")).join("");
  const dirs = Array.from({ length: 200 }, (_, k) => "d/".repeat(k + 1).slice(0, -1));
  const attested = {
    union: paths.map((path) => ({ path, base: { mode: 0o100644, id: hexed(id(3)) } })),
    attributes: [{ path: ".gitattributes", entry: { mode: 0o100644, id: hexed(rulesId) } }, ...dirs.map((d) => ({ path: `${d}/.gitattributes`, entry: null }))],
  };
  const planned = counted(r, () => r.unionPlan("main", [again], attested));
  assert.ok(!("why" in planned.out), JSON.stringify(planned.out).slice(0, 200));
  assert.ok(planned.total <= 5 * (500 + 200), `${planned.total} statements:\n${most(planned)}`);
});

test("a push of many paths runs fewer statements than it has paths", () => {
  const r = repo();
  const id = new Uint8Array(32).fill(4);
  const placed = { id, pack: new Uint8Array(32).fill(202), at: 0, length: 10 };
  const paths = Array.from({ length: 10_000 }, (_, i) => `d${i % 100}/f${i}`);
  const bytes = encode({ parents: [], rest: said("flat"), changes: paths.map((path) => ({ path: text(path), entry: { mode: 0o100644, id } })) });
  const pushed = counted(r, () => r.push("main", [bytes], null, [placed]));
  assert.equal(pushed.out.status, "updated");
  assert.ok(pushed.total <= paths.length / 2, `${pushed.total} statements for ${paths.length} paths:\n${most(pushed)}`);
  // Every one of them on the ref, and spelled: a removal of one is taken, and a twin of one is not.
  const next = encode({ parents: [idOf(bytes)], rest: said("next"), changes: [{ path: text("d7/f7"), entry: null }] });
  assert.equal(r.push("main", [next], null, []).status, "updated");
  const twin = encode({ parents: [idOf(next)], rest: said("twin"), changes: [{ path: text("D8/new"), entry: { mode: 0o100644, id } }] });
  assert.throws(() => r.push("main", [twin], null, []), /macOS and Windows take for/);
  const gone = encode({ parents: [idOf(next)], rest: said("gone"), changes: [{ path: text("d7/f7"), entry: null }] });
  assert.throws(() => r.push("main", [gone], null, []), /removes `d7\/f7`, which the ref does not have/);
  // A path the ref holds, set again, is replaced: as a file, and as a directory below which a file is.
  const re = encode({ parents: [idOf(next)], rest: said("again"), changes: [{ path: text("d9/f9"), entry: { mode: 0o100644, id } }] });
  assert.equal(r.push("main", [re], null, []).status, "updated");
  const deeper = encode({ parents: [idOf(re)], rest: said("deeper"), changes: [{ path: text("d1/f1"), entry: null }, { path: text("d1/f1/inner"), entry: { mode: 0o100644, id } }] });
  assert.equal(r.push("main", [deeper], null, []).status, "updated");
  const back = encode({ parents: [idOf(deeper)], rest: said("back"), changes: [{ path: text("d1/F1"), entry: { mode: 0o100644, id } }] });
  assert.throws(() => r.push("main", [back], null, []), /`d1\/f1`, which macOS and Windows take for `d1\/F1`/);
});
