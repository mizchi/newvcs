// The table of the spellings a ref holds (`live`) is keyed by names folded as `folded` folds
// them. A table written by an older fold is folded again when the repository is opened, so that
// a name the fold now takes for one the ref has is refused (twelfth round: the NTFS folding was
// newer than the refs a deployed server held).
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { folded } from "../src/commit.ts";
import { refoldLive, spellChange, spellNames, UNSPELLED, unspell, type Entries, type Sql } from "../src/live.ts";

/// The few calls of a Durable Object's `storage.sql` that `refoldLive` makes, on node's SQLite.
function sqlite(): Sql & { db: DatabaseSync } {
  const db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE live (ref TEXT NOT NULL, folded TEXT NOT NULL, path TEXT NOT NULL, PRIMARY KEY (ref, folded)) WITHOUT ROWID");
  db.exec(UNSPELLED);
  return {
    db,
    exec<T>(query: string, ...args: unknown[]) {
      const rows = db.prepare(query).all(...(args as never[])) as T[];
      return { toArray: () => rows };
    },
  };
}

const rows = (sql: ReturnType<typeof sqlite>) =>
  sql.db.prepare("SELECT ref, folded, path FROM live ORDER BY ref, path").all().map((r) => `${r.ref} ${r.folded} ${r.path}`);

test("a table folded by an older fold is folded again, once", () => {
  const sql = sqlite();
  // As a fold before NTFS's was written: case only.
  for (const [ref, path] of [["main", "Docs/a."], ["main", "src/b::$DATA"], ["main", "c"], ["dev", "Docs/a."]] as const) {
    sql.db.prepare("INSERT INTO live (ref, folded, path) VALUES (?, ?, ?)").run(ref, path.toLowerCase(), path);
  }
  assert.equal(refoldLive(sql), 0, "nothing of one ref fell together");
  assert.deepEqual(rows(sql), [
    `dev ${folded("Docs/a.")} Docs/a.`,
    `main ${folded("Docs/a.")} Docs/a.`,
    `main ${folded("c")} c`,
    `main ${folded("src/b::$DATA")} src/b::$DATA`,
  ]);
  assert.equal(folded("Docs/a."), "docs/a");
  // Folded as it is now, the next look changes nothing.
  sql.db.prepare("UPDATE live SET folded = 'x' WHERE path = 'c'").run();
  assert.equal(refoldLive(sql), 0);
  assert.ok(rows(sql).includes("main x c"), "a table already of this fold is not read again");
});

test("names of one ref the fold now takes for one are counted, and both kept", () => {
  const sql = sqlite();
  for (const path of ["notes", "notes."]) sql.db.prepare("INSERT INTO live (ref, folded, path) VALUES (?, ?, ?)").run("main", path, path);
  assert.equal(refoldLive(sql), 1);
  assert.deepEqual(rows(sql), ["main notes notes", "main notes notes."]);
});

test("a spelling the ref keeps beside another of the same fold stays known when the other goes", () => {
  // A review of mizchi/newvcs#44: folded again, the table kept one of `x` and `x\u200c`, which
  // the ref's tree holds both of. Once `x` was removed, nothing said the ref had the other, and
  // a push of `X` was taken: a ref no case-folding client could check out.
  const sql = sqlite();
  for (const path of ["x", "x\u200c"]) sql.db.prepare("INSERT INTO live (ref, folded, path) VALUES (?, ?, ?)").run("main", path, path);
  assert.equal(refoldLive(sql), 1);
  // Each spelling the ref has may be set again; a third may not.
  spellNames(sql, "main", ["x"]);
  spellNames(sql, "main", ["x\u200c"]);
  assert.throws(() => spellNames(sql, "main", ["X"]), /macOS and Windows take/);
  unspell(sql, "main", "x", true);
  assert.deepEqual(rows(sql), [`main ${folded("x")} x\u200c`]);
  assert.throws(() => spellNames(sql, "main", ["X"]), /x\u200c/);
  unspell(sql, "main", "x\u200c", true);
  spellNames(sql, "main", ["X"]);
  assert.deepEqual(rows(sql), [`main ${folded("x")} X`]);
});

test("a directory left with nothing in it is no spelling of the ref", () => {
  const sql = sqlite();
  refoldLive(sql);
  spellNames(sql, "main", ["D", "D/f"]);
  assert.throws(() => spellNames(sql, "main", ["d", "d/g"]), /`D`/);
  unspell(sql, "main", "D/f", true);
  spellNames(sql, "main", ["d", "d/g"]);
});

test("a table of a repository new to this server is marked folded as it is", () => {
  const sql = sqlite();
  assert.equal(refoldLive(sql), 0);
  sql.db.prepare("INSERT INTO live (ref, folded, path) VALUES ('main', 'odd', 'A')").run();
  assert.equal(refoldLive(sql), 0);
  assert.deepEqual(rows(sql), ["main odd A"]);
});

test("a table of many names is folded again a page at a time", () => {
  // A review of mizchi/newvcs#44: the whole table was read at once, and a repository of a few
  // hundred thousand long paths is more than a Durable Object's memory, every time it is opened.
  const sql = sqlite();
  let most = 0;
  const counted: Sql = {
    exec<T>(query: string, ...args: unknown[]) {
      const rows = sql.exec<T>(query, ...args).toArray();
      most = Math.max(most, rows.length);
      return { toArray: () => rows };
    },
  };
  const insert = sql.db.prepare("INSERT INTO live (ref, folded, path) VALUES (?, ?, ?)");
  for (let i = 0; i < 2500; i++) insert.run("main", `d/f${i}.`, `D/F${i}.`);
  // Two that fold to one, on the first page and the last: the older fold put them far apart.
  insert.run("main", "0-old-fold-of-x", "x");
  insert.run("main", "z-old-fold-of-x.", "x.");
  assert.equal(refoldLive(counted), 1);
  assert.ok(most <= 1000, `${most} rows read at once`);
  const all = sql.db.prepare("SELECT folded, path FROM live ORDER BY path").all();
  assert.equal(all.length, 2502);
  assert.ok(all.every((r) => r.folded === folded(String(r.path))));
});

/// Twenty-fourth round: a directory set whole (a link) had its own entries spelled and nothing
/// deeper, so `d/s/R` was taken beside the linked `d/s/r`, and removing `d/s/r` forgot `d/s`,
/// which still held `d/s/t/q`. The directories on the way to a change are spelled as it comes.
test("names deep in a directory set whole are held to the ref's spellings, as they come", () => {
  const sql = sqlite();
  refoldLive(sql);
  const id = (s: string) => new TextEncoder().encode(s.padEnd(32, "."));
  // d = { s/ = { r, t/ = { q } }, x }
  const trees: Record<string, { name: string; child: Uint8Array; dir: boolean }[]> = {
    D: [{ name: "s", child: id("S"), dir: true }, { name: "x", child: id("x"), dir: false }],
    S: [{ name: "r", child: id("r"), dir: false }, { name: "t", child: id("T"), dir: true }],
    T: [{ name: "q", child: id("q"), dir: false }],
  };
  let read = 0;
  const entries: Entries = (tree) => {
    read++;
    return trees[new TextDecoder().decode(tree).replace(/\.+$/, "")] ?? [];
  };
  const link = { mode: 0o40000, id: id("D") };
  const file = { mode: 0o100644, id: id("f") };
  // Linking reads nothing below it, however much is there (eighty-first round: its entries were
  // spelled at once, and a thousand links to one wide directory filled the disk).
  spellChange(sql, "main", "d", link, true, entries);
  assert.equal(read, 0);
  assert.equal((sql.db.prepare("SELECT count(*) AS n FROM live WHERE ref = 'main'").get() as { n: number }).n, 1);
  for (const twin of ["d/X", "d/S/new", "d/s/R", "d/s/t/Q", "d/s/T/new", "d/s/t/q."]) {
    assert.throws(() => spellChange(sql, "main", twin, file, true, entries), /macOS and Windows take/, twin);
  }
  spellChange(sql, "main", "d/s/new", file, true, entries);
  // A file of the link removed: the directory holding it, which holds more, is still known.
  spellChange(sql, "main", "d/s/r", null, true, entries);
  assert.throws(() => spellChange(sql, "main", "d/S/other", file, true, entries), /`d\/s`/);
  // The link set again from nothing: what was spelled below it goes, and its own entries come.
  spellChange(sql, "main", "d", null, true, entries);
  spellChange(sql, "main", "D", link, true, entries);
  assert.throws(() => spellChange(sql, "main", "D/s/t/Q", file, true, entries), /macOS and Windows take/);
  spellChange(sql, "main", "D/s/t/z", file, true, entries);
});
