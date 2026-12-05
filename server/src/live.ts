// The table of the spellings each ref holds (`live`), kept as `folded` folds them now.
import { FOLD_VERSION, folded } from "./commit.ts";

/// What `refoldLive` needs of a Durable Object's `storage.sql`.
export interface Sql {
  exec<T = Record<string, unknown>>(query: string, ...args: unknown[]): { toArray(): T[] };
}

/// How many rows of `live` are read at once while it is folded again.
const PAGE = 1000;

/// Fold the names of `live` again where the table was written by another fold than this one
/// (`FOLD_VERSION`), and say so in the table `settings`: the check of a push against a ref's
/// spellings looks a name up by its fold, and a fold that has since become wider than the one a
/// name was kept under would find nothing (twelfth round: NTFS's folding was newer than the refs
/// a deployed server held). Once for a repository: after that, one read of `settings`.
///
/// The rows are read a page at a time, in the order of their key, into a table of their new
/// folds, which then takes the place of the old in three statements: a repository of a few
/// hundred thousand long paths does not fit in a Durable Object's memory at once (a review of
/// mizchi/newvcs#44). The table of new folds holds only new folds, so a row's new fold is never
/// taken for another's old one. Where two names of one ref now fold to one, the ref holds both
/// already and the first of them by its old key is kept; how many were not is returned. Those
/// names can still be pushed under the spelling kept, and not under the other. A Durable Object
/// writes all of this at once, or none of it, as nothing here waits.
export function refoldLive(sql: Sql): number {
  sql.exec("CREATE TABLE IF NOT EXISTS settings (name TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID");
  const [said] = sql.exec<{ value: string }>("SELECT value FROM settings WHERE name = 'fold'").toArray();
  if (said && Number(said.value) === FOLD_VERSION) return 0;
  sql.exec("DROP TABLE IF EXISTS live_refolded");
  sql.exec("CREATE TABLE live_refolded (ref TEXT NOT NULL, folded TEXT NOT NULL, path TEXT NOT NULL, PRIMARY KEY (ref, folded)) WITHOUT ROWID");
  let dropped = 0;
  let after: { ref: string; folded: string } | null = null;
  for (;;) {
    type Row = { ref: string; folded: string; path: string };
    const page: Row[] =
      after === null
        ? sql.exec<Row>("SELECT ref, folded, path FROM live ORDER BY ref, folded LIMIT ?", PAGE).toArray()
        : sql.exec<Row>("SELECT ref, folded, path FROM live WHERE (ref, folded) > (?, ?) ORDER BY ref, folded LIMIT ?", after.ref, after.folded, PAGE).toArray();
    for (const row of page) {
      const now = folded(row.path);
      const [had] = sql.exec("SELECT 1 FROM live_refolded WHERE ref = ? AND folded = ?", row.ref, now).toArray();
      if (had) dropped++;
      else sql.exec("INSERT INTO live_refolded (ref, folded, path) VALUES (?, ?, ?)", row.ref, now, row.path);
    }
    if (page.length < PAGE) break;
    after = page[page.length - 1]!;
  }
  sql.exec("DELETE FROM live");
  sql.exec("INSERT INTO live (ref, folded, path) SELECT ref, folded, path FROM live_refolded");
  sql.exec("DROP TABLE live_refolded");
  sql.exec("INSERT OR REPLACE INTO settings (name, value) VALUES ('fold', ?)", String(FOLD_VERSION));
  return dropped;
}
