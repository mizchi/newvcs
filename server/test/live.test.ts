// The table of the spellings a ref holds (`live`) is keyed by names folded as `folded` folds
// them. A table written by an older fold is folded again when the repository is opened, so that
// a name the fold now takes for one the ref has is refused (twelfth round: the NTFS folding was
// newer than the refs a deployed server held).
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { folded } from "../src/commit.ts";
import { refoldLive, type Sql } from "../src/live.ts";

/// The few calls of a Durable Object's `storage.sql` that `refoldLive` makes, on node's SQLite.
function sqlite(): Sql & { db: DatabaseSync } {
  const db = new DatabaseSync(":memory:");
  db.exec("CREATE TABLE live (ref TEXT NOT NULL, folded TEXT NOT NULL, path TEXT NOT NULL, PRIMARY KEY (ref, folded)) WITHOUT ROWID");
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

test("names of one ref the fold now takes for one are counted, and one of them kept", () => {
  const sql = sqlite();
  for (const path of ["notes", "notes."]) sql.db.prepare("INSERT INTO live (ref, folded, path) VALUES (?, ?, ?)").run("main", path, path);
  assert.equal(refoldLive(sql), 1);
  assert.deepEqual(rows(sql), ["main notes notes"]);
});

test("a table of a repository new to this server is marked folded as it is", () => {
  const sql = sqlite();
  assert.equal(refoldLive(sql), 0);
  sql.db.prepare("INSERT INTO live (ref, folded, path) VALUES ('main', 'odd', 'A')").run();
  assert.equal(refoldLive(sql), 0);
  assert.deepEqual(rows(sql), ["main odd A"]);
});
