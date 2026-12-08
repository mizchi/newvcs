// The repository's Durable Object (`Repo`), run on node's SQLite in place of a Durable Object's,
// with the limits a Durable Object has where they bear on what is tested: a row of at most 2 MB
// (SQLITE_TOOBIG), and a value of at most 32 MiB handed between the object and the Worker.
// Twenty-third round: commits of 4 MB were refused only where SQLite refused them, and a history
// they made larger than 32 MiB could no longer be read by anyone behind it.
import assert from "node:assert/strict";
import { register } from "node:module";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { encode, idOf, type Commit } from "../src/commit.ts";

// `cloudflare:workers` is the Workers runtime's; all `Repo` takes from it is its base class.
register(
  "data:text/javascript," +
    encodeURIComponent(`
      export async function resolve(specifier, context, next) {
        if (specifier === "cloudflare:workers") return { url: "data:text/javascript,export class DurableObject { constructor(ctx, env) { this.ctx = ctx; this.env = env; } }", shortCircuit: true };
        return next(specifier, context);
      }`),
);
const { Repo, ROW_MAX } = await import("../src/repo.ts");
const { allSteps, asFarAsHanded, RPC_MAX } = await import("../src/steps.ts");

/// The most a row may hold in a Durable Object's SQLite.
const DO_ROW = 2 * 1000 * 1000;

function storage() {
  const db = new DatabaseSync(":memory:");
  const arg = (v: unknown) => (v instanceof ArrayBuffer ? new Uint8Array(v) : v);
  const size = (v: unknown) => (v instanceof Uint8Array ? v.length : typeof v === "string" ? new TextEncoder().encode(v).length : 8);
  const sql = {
    exec<T>(query: string, ...args: unknown[]) {
      const values = args.map(arg);
      if (values.reduce<number>((n, v) => n + size(v), 0) > DO_ROW) throw new Error("string or blob too big: SQLITE_TOOBIG");
      if (values.length === 0 && query.includes(";")) {
        db.exec(query);
        return { toArray: () => [] as T[], rowsWritten: 0 };
      }
      const rows = db.prepare(query).all(...(values as never[])) as Record<string, unknown>[];
      const written = Number((db.prepare("SELECT changes() AS n").get() as { n: number }).n);
      // A Durable Object hands a blob over as an ArrayBuffer.
      for (const row of rows) for (const k in row) if (row[k] instanceof Uint8Array) row[k] = (row[k] as Uint8Array).slice().buffer;
      return { toArray: () => rows as T[], rowsWritten: written };
    },
  };
  let depth = 0;
  return {
    db,
    sql,
    transactionSync<T>(fn: () => T): T {
      const name = `t${depth++}`;
      db.exec(`SAVEPOINT ${name}`);
      try {
        const out = fn();
        db.exec(`RELEASE ${name}`);
        return out;
      } catch (e) {
        db.exec(`ROLLBACK TO ${name}`);
        db.exec(`RELEASE ${name}`);
        throw e;
      } finally {
        depth--;
      }
    },
  };
}

/// What crosses from the object to the Worker, as large as it is when it crosses.
function crossing(value: unknown): number {
  if (value instanceof Uint8Array) return value.length;
  if (typeof value === "string") return value.length;
  if (Array.isArray(value)) return value.reduce<number>((n, v) => n + crossing(v), 0);
  if (value && typeof value === "object") return Object.values(value).reduce<number>((n, v) => n + crossing(v), 0);
  return 8;
}

const dbs = new WeakMap<object, DatabaseSync>();
/// How many rows of a repository's tables hold parts of commits.
const parts = (r: object) => Number((dbs.get(r)!.prepare("SELECT count(*) AS n FROM commit_parts").get() as { n: number }).n);

/// A Repo as the Worker sees it: every call's answer held to what may cross.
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
  const base = chain(null, 1, 100);
  r.push("main", base, null);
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
