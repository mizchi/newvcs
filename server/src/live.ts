// The table of the spellings each ref holds (`live`), kept as `folded` folds them now.
import { FOLD_VERSION, folded } from "./commit.ts";

/// What `refoldLive` needs of a Durable Object's `storage.sql`.
export interface Sql {
  exec<T = Record<string, unknown>>(query: string, ...args: unknown[]): { toArray(): T[] };
}

/// Fold the names of `live` again where the table was written by another fold than this one
/// (`FOLD_VERSION`), and say so in the table `settings`: the check of a push against a ref's
/// spellings looks a name up by its fold, and a fold that has since become wider than the one a
/// name was kept under would find nothing (twelfth round: NTFS's folding was newer than the refs
/// a deployed server held). Once for a repository: after that, one read of `settings`.
///
/// Rows whose fold is the same stay. The others are taken out first and put back under their new
/// fold, so that one row's new fold is never taken for another's old one. Where two names of one
/// ref now fold to one, the ref already holds both and one of them is kept; how many were not is
/// returned. Those names can still be pushed under the spelling kept, and not under the other.
export function refoldLive(sql: Sql): number {
  sql.exec("CREATE TABLE IF NOT EXISTS settings (name TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID");
  const [said] = sql.exec<{ value: string }>("SELECT value FROM settings WHERE name = 'fold'").toArray();
  if (said && Number(said.value) === FOLD_VERSION) return 0;
  const moved = sql
    .exec<{ ref: string; folded: string; path: string }>("SELECT ref, folded, path FROM live")
    .toArray()
    .map((row) => ({ ...row, now: folded(row.path) }))
    .filter((row) => row.now !== row.folded);
  for (const row of moved) sql.exec("DELETE FROM live WHERE ref = ? AND folded = ?", row.ref, row.folded);
  let dropped = 0;
  for (const row of moved) {
    const [had] = sql.exec("SELECT 1 FROM live WHERE ref = ? AND folded = ?", row.ref, row.now).toArray();
    if (had) dropped++;
    else sql.exec("INSERT INTO live (ref, folded, path) VALUES (?, ?, ?)", row.ref, row.now, row.path);
  }
  sql.exec("INSERT OR REPLACE INTO settings (name, value) VALUES ('fold', ?)", String(FOLD_VERSION));
  return dropped;
}
