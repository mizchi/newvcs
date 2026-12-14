// The table of the spellings each ref holds (`live`), kept as `folded` folds them now.
import { FOLD_VERSION, folded } from "./commit.ts";

/// What `refoldLive` needs of a Durable Object's `storage.sql`.
export interface Sql {
  exec<T = Record<string, unknown>>(query: string, ...args: unknown[]): { toArray(): T[] };
}

/// The table, and its index by path. A ref holds one spelling of a fold, except where a fold
/// newer than the ref takes two it held for one: then it holds both, and each is a row, so that
/// removing one leaves the other known (a review of mizchi/newvcs#44).
const TABLE = "CREATE TABLE IF NOT EXISTS live (ref TEXT NOT NULL, folded TEXT NOT NULL, path TEXT NOT NULL, PRIMARY KEY (ref, folded, path)) WITHOUT ROWID";
const INDEX = "CREATE INDEX IF NOT EXISTS live_by_path ON live (ref, path)";
/// Directories of a ref, below a directory set whole, whose own entries are not spelled yet, and
/// the tree each holds. A link spells its own entries and no deeper, so that linking costs one
/// directory, not every file below it; a change below one of these spells, first, the entries of
/// each directory on its way (twenty-fourth round: `d/s/R` was taken beside a linked `d/s/r`).
export const UNSPELLED = "CREATE TABLE IF NOT EXISTS live_unspelled (ref TEXT NOT NULL, path TEXT NOT NULL, tree BLOB NOT NULL, PRIMARY KEY (ref, path)) WITHOUT ROWID";
export const LIVE = `${TABLE};\n${INDEX};\n${UNSPELLED};`;

/// The entries of a tree the repository holds: names, what each is, and whether it is a directory.
export type Entries = (tree: Uint8Array) => { name: string; child: Uint8Array; dir: boolean }[];

/// Keep the spellings of `ref` up to date with one change (`entry` null for a removal), and refuse
/// one a file system that folds case would take for a path the ref holds under another spelling.
/// The directories on the way count, and so do the entries of a directory set whole; those of
/// directories below it, once something on the way to them changes.
///
/// Where every path the ref holds is spelled (\`held\`), a removal is of one of them, as it is
/// spelled (twenty-fifth round: a removal of \`D\`, where the ref holds \`d/a\`, landed as a change
/// to a path nobody had touched, beside an edit of \`d/a\` that macOS takes it to remove; and
/// removals of paths that never were took no more than their names to send, and held the
/// repository while each was looked for).
///
/// `linked.unspelled` says whether the ref may have directories in `live_unspelled`: a ref none
/// of whose changes set a directory has none, and is not asked about them for every directory
/// of every change (a push of one file ran 27 statements, where one before these tables ran 15).
/// It turns true here once a directory is set.
export function spellChange(
  sql: Sql,
  ref: string,
  path: string,
  entry: { mode: number; id: Uint8Array } | null,
  held: boolean,
  entries: Entries,
  linked: { unspelled: boolean } = { unspelled: true },
): void {
  const parts = path.split("/");
  // Top down: each directory on the way that a link holds, and whose entries are not spelled.
  for (let n = 1; linked.unspelled && n < parts.length; n++) {
    const dir = parts.slice(0, n).join("/");
    const [unspelled] = sql.exec<{ tree: Uint8Array }>("SELECT tree FROM live_unspelled WHERE ref = ? AND path = ?", ref, dir).toArray();
    if (unspelled) spellWhole(sql, ref, dir, new Uint8Array(unspelled.tree), entries);
  }
  if (!entry && held && sql.exec("SELECT 1 FROM live WHERE ref = ? AND path = ? LIMIT 1", ref, path).toArray().length === 0) {
    const [other] = sql.exec<{ path: string }>("SELECT path FROM live WHERE ref = ? AND folded = ? LIMIT 1", ref, folded(path)).toArray();
    throw new Error(other ? `the ref has \`${other.path}\`, which macOS and Windows take for \`${path}\`` : `the commit removes \`${path}\`, which the ref does not have`);
  }
  unspell(sql, ref, path, !entry, linked.unspelled);
  if (!entry) return;
  const names = parts.map((_, n) => parts.slice(0, n + 1).join("/"));
  spellNames(sql, ref, names);
  if (entry.mode === 0o40000) {
    linked.unspelled = true;
    keepUnspelled(sql, ref, [{ dir: path, tree: entry.id }]);
  }
}

/// Directories set whole, kept to be spelled when a later push reaches below one of them: one row
/// each, whatever it holds (eighty-first round: its entries were spelled at once, and a push of a
/// thousand links to one wide directory wrote a row for each entry of each, and filled the disk).
function keepUnspelled(sql: Sql, ref: string, dirs: { dir: string; tree: Uint8Array }[]): void {
  const per = Math.floor((BINDS - 1) / 2);
  for (let from = 0; from < dirs.length; from += per) {
    const part = dirs.slice(from, from + per);
    sql.exec(`INSERT OR REPLACE INTO live_unspelled (ref, path, tree) VALUES ${part.map((_, i) => `(?1, ?${2 * i + 2}, ?${2 * i + 3})`).join(", ")}`, ref, ...part.flatMap((d) => [d.dir, d.tree]));
  }
}

/// The entries of the directory `dir` set whole to `tree`: spelled, and those that are
/// directories kept to be spelled in their turn.
function spellWhole(sql: Sql, ref: string, dir: string, tree: Uint8Array, entries: Entries): void {
  spellWholes(sql, ref, [{ dir, tree }], entries);
}

/// `spellWhole` for several directories none of which is below another, each tree's entries read
/// once and every statement taking as many rows as it binds (eightieth round: ten statements for
/// each directory a push set whole).
function spellWholes(sql: Sql, ref: string, dirs: { dir: string; tree: Uint8Array }[], entries: Entries): void {
  if (dirs.length === 0) return;
  for (let from = 0; from < dirs.length; from += BINDS - 1) {
    const part = dirs.slice(from, from + BINDS - 1);
    sql.exec(`DELETE FROM live_unspelled WHERE ref = ? AND path IN (${part.map(() => "?").join(", ")})`, ref, ...part.map((d) => d.dir));
  }
  const read = new Map<string, ReturnType<Entries>>();
  const names: string[] = [];
  const unspelled: { path: string; tree: Uint8Array }[] = [];
  for (const { dir, tree } of dirs) {
    const key = [...tree].join(",");
    let below = read.get(key);
    if (!below) read.set(key, (below = entries(tree)));
    for (const e of below) {
      names.push(`${dir}/${e.name}`);
      if (e.dir) unspelled.push({ path: `${dir}/${e.name}`, tree: e.child });
    }
  }
  spellNames(sql, ref, names);
  const per = Math.floor((BINDS - 1) / 2);
  for (let from = 0; from < unspelled.length; from += per) {
    const part = unspelled.slice(from, from + per);
    sql.exec(`INSERT OR REPLACE INTO live_unspelled (ref, path, tree) VALUES ${part.map((_, i) => `(?1, ?${2 * i + 2}, ?${2 * i + 3})`).join(", ")}`, ref, ...part.flatMap((u) => [u.path, u.tree]));
  }
}

/// How many values one statement binds at most, as a Durable Object's SQLite takes them.
const BINDS = 100;

/// What `spellChange` does for each path one commit sets, for all of them at once: every
/// directory on their way and every name each spells is asked of the table once, however many
/// paths share it, and a hundred at a time; a path is replaced (`unspell`) only where the ref
/// holds it. A commit's sets are one change of the files: none is below another, and no two spell
/// one name two ways (`decode`), so taking them together finds what taking them one by one would
/// (round 31: 2,000 paths 500 directories deep asked SQLite a million times, folding each
/// directory again from the root, and held every other request on the server for 98 s).
///
/// Each name is known by a number given from the one above it and its own part, as `decode`
/// numbers them, and folded a part at a time (`folded` folds a path a name at a time): a deep
/// path costs its parts, not its prefixes over again.
export function spellSets(sql: Sql, ref: string, sets: { path: string; entry: { mode: number; id: Uint8Array } }[], entries: Entries, linked: { unspelled: boolean }): void {
  if (sets.length === 0) return;
  const numbered = new Map<string, number>();
  const names: { name: string; folded: string }[] = [];
  const foldedPart = new Map<string, string>();
  const ways = sets.map((set) => {
    const way: number[] = [];
    let at = -1;
    for (const part of set.path.split("/")) {
      const key = `${at}/${part}`;
      let id = numbered.get(key);
      if (id === undefined) {
        let f = foldedPart.get(part);
        if (f === undefined) foldedPart.set(part, (f = folded(part)));
        const above = at < 0 ? null : names[at]!;
        names.push(above ? { name: `${above.name}/${part}`, folded: `${above.folded}/${f}` } : { name: part, folded: f });
        numbered.set(key, (id = names.length - 1));
      }
      way.push((at = id));
    }
    return way;
  });
  // Top down: each directory on the way that a link holds, and whose entries are not spelled.
  if (linked.unspelled) {
    const looked = new Set<number>();
    for (const way of ways) {
      for (const id of way.slice(0, -1)) {
        if (looked.has(id)) continue;
        looked.add(id);
        const [unspelled] = sql.exec<{ tree: Uint8Array }>("SELECT tree FROM live_unspelled WHERE ref = ? AND path = ?", ref, names[id]!.name).toArray();
        if (unspelled) spellWhole(sql, ref, names[id]!.name, new Uint8Array(unspelled.tree), entries);
      }
    }
  }
  // What the ref holds under each fold these names have.
  const held = new Map<string, string[]>();
  const folds = [...new Set(names.map((n) => n.folded))];
  for (let from = 0; from < folds.length; from += BINDS - 1) {
    const part = folds.slice(from, from + BINDS - 1);
    const rows = sql.exec<{ folded: string; path: string }>(`SELECT folded, path FROM live WHERE ref = ? AND folded IN (${part.map(() => "?").join(", ")})`, ref, ...part).toArray();
    for (const row of rows) held.set(row.folded, [...(held.get(row.folded) ?? []), row.path]);
  }
  const fresh: { name: string; folded: string }[] = [];
  const write = () => {
    for (let from = 0; from < fresh.length; from += Math.floor((BINDS - 1) / 2)) {
      const part = fresh.slice(from, from + Math.floor((BINDS - 1) / 2));
      sql.exec(`INSERT INTO live (ref, folded, path) VALUES ${part.map((_, i) => `(?1, ?${2 * i + 2}, ?${2 * i + 3})`).join(", ")}`, ref, ...part.flatMap((n) => [n.folded, n.name]));
    }
    fresh.length = 0;
  };
  const decided = new Set<number>();
  const wholes: { dir: string; tree: Uint8Array }[] = [];
  sets.forEach((set, i) => {
    const way = ways[i]!;
    const leaf = names[way[way.length - 1]!]!;
    // A path the ref holds is replaced: what was below it goes, and it is spelled again below.
    const had = held.get(leaf.folded) ?? [];
    if (had.includes(leaf.name)) {
      unspell(sql, ref, set.path, false, linked.unspelled);
      held.set(
        leaf.folded,
        had.filter((p) => p !== leaf.name),
      );
    }
    for (const id of way) {
      if (decided.has(id)) continue;
      decided.add(id);
      const { name, folded: f } = names[id]!;
      const other = held.get(f) ?? [];
      if (other.includes(name)) continue;
      if (other.length > 0) throw new Error(`the ref has \`${other[0]!}\`, which macOS and Windows take for \`${name}\``);
      fresh.push(names[id]!);
      held.set(f, [name]);
    }
    if (set.entry.mode === 0o40000) wholes.push({ dir: set.path, tree: set.entry.id });
  });
  write();
  // The entries of each directory set whole, against the table as it is, with this commit's names
  // in it. None of these is below another, nor below or above another path of the commit, nor
  // spelled as one of them in another case (`decode`): spelled together and after the rest, they
  // are spelled as one at a time would.
  if (wholes.length > 0) {
    linked.unspelled = true;
    keepUnspelled(sql, ref, wholes);
  }
}

/// How many rows of `live` are read at once while it is folded again.
const PAGE = 1000;

/// Fold the names of `live` again where the table was written by another fold than this one
/// (`FOLD_VERSION`), and say so in the table `settings`: the check of a push against a ref's
/// spellings looks a name up by its fold, and a fold that has since become wider than the one a
/// name was kept under would find nothing (twelfth round: NTFS's folding was newer than the refs
/// a deployed server held). Once for a repository: after that, one read of `settings`.
///
/// The rows are read a page at a time, in the order of their key, into a new table, which then
/// takes the place of the old: a repository of a few hundred thousand long paths does not fit in
/// a Durable Object's memory at once (a review of mizchi/newvcs#44). The new table is made as
/// `LIVE` makes it, whatever key the old one had. Where two names of one ref now fold to one, the
/// ref's tree holds both, and so does the table; how many spellings share a fold with another is
/// returned. Each can be pushed again under its own spelling, and no third is taken, nor either
/// once the other is gone and only one is left. A Durable Object writes all of this at once, or
/// none of it, as nothing here waits.
export function refoldLive(sql: Sql): number {
  sql.exec("CREATE TABLE IF NOT EXISTS settings (name TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID");
  const [said] = sql.exec<{ value: string }>("SELECT value FROM settings WHERE name = 'fold'").toArray();
  if (said && Number(said.value) === FOLD_VERSION) return 0;
  sql.exec("DROP TABLE IF EXISTS live_refolded");
  sql.exec(TABLE.replace("live (", "live_refolded ("));
  let after: { ref: string; folded: string; path: string } | null = null;
  for (;;) {
    type Row = { ref: string; folded: string; path: string };
    // Ordered by every column: a key of the old table or of the new, it is a total order.
    const page: Row[] =
      after === null
        ? sql.exec<Row>("SELECT ref, folded, path FROM live ORDER BY ref, folded, path LIMIT ?", PAGE).toArray()
        : sql
            .exec<Row>("SELECT ref, folded, path FROM live WHERE (ref, folded, path) > (?, ?, ?) ORDER BY ref, folded, path LIMIT ?", after.ref, after.folded, after.path, PAGE)
            .toArray();
    for (const row of page) sql.exec("INSERT OR IGNORE INTO live_refolded (ref, folded, path) VALUES (?, ?, ?)", row.ref, folded(row.path), row.path);
    if (page.length < PAGE) break;
    after = page[page.length - 1]!;
  }
  sql.exec("DROP TABLE live");
  sql.exec("ALTER TABLE live_refolded RENAME TO live");
  sql.exec(INDEX);
  const [shared] = sql.exec<{ n: number }>("SELECT count(*) AS n FROM (SELECT 1 FROM live GROUP BY ref, folded HAVING count(*) > 1)").toArray();
  sql.exec("INSERT OR REPLACE INTO settings (name, value) VALUES ('fold', ?)", String(FOLD_VERSION));
  return Number(shared?.n ?? 0);
}

/// The paths each ref changed, and every directory on their way, by how a file system that folds
/// case spells them, with the last position each (or something below it) changed at: what a commit behind the tip is checked against, for a spelling its
/// parent had that the ref has changed since (eighty-seventh round: checked only on the tip,
/// `readme` beside its parent's `README` landed where the ref had removed `README` since).
export const CHANGED_FOLDED =
  "CREATE TABLE IF NOT EXISTS changed_folded (ref TEXT NOT NULL, folded TEXT NOT NULL, path TEXT NOT NULL, seq INTEGER NOT NULL, PRIMARY KEY (ref, folded, path)) WITHOUT ROWID";

/// Fill `changed_folded` from `changed`, where it was kept by another fold than this build's or
/// not at all: once, a page at a time, as `refoldLive` folds `live` again.
export function foldChanged(sql: Sql): void {
  sql.exec("CREATE TABLE IF NOT EXISTS settings (name TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID");
  const [said] = sql.exec<{ value: string }>("SELECT value FROM settings WHERE name = 'changed_fold'").toArray();
  if (said && Number(said.value) === FOLD_VERSION) return;
  sql.exec("DROP TABLE IF EXISTS changed_folded");
  sql.exec(CHANGED_FOLDED);
  type Row = { ref: string; path: string; seq: number };
  let after: Row | null = null;
  for (;;) {
    const page: Row[] =
      after === null
        ? sql.exec<Row>("SELECT ref, path, seq FROM changed ORDER BY ref, path LIMIT ?", PAGE).toArray()
        : sql.exec<Row>("SELECT ref, path, seq FROM changed WHERE (ref, path) > (?, ?) ORDER BY ref, path LIMIT ?", after.ref, after.path, PAGE).toArray();
    for (const row of page) {
      const parts = row.path.split("/");
      for (let n = 1; n <= parts.length; n++) {
        const path = parts.slice(0, n).join("/");
        sql.exec(
          "INSERT INTO changed_folded (ref, folded, path, seq) VALUES (?, ?, ?, ?) ON CONFLICT (ref, folded, path) DO UPDATE SET seq = max(seq, excluded.seq)",
          row.ref,
          folded(path),
          path,
          row.seq,
        );
      }
    }
    if (page.length < PAGE) break;
    after = page[page.length - 1]!;
  }
  sql.exec("INSERT OR REPLACE INTO settings (name, value) VALUES ('changed_fold', ?)", String(FOLD_VERSION));
}

/// What was at `path` on `ref`, and below it, is gone: replaced, or (`removed`) removed, and then
/// a directory left with nothing in it is gone as well. Two statements, each on the index by path:
/// joined by `OR`, the delete read the whole table, once for every path of a push, and a push of
/// many paths took the square of their number (twelfth round). `unspelled` false: the ref has
/// nothing in `live_unspelled` to remove.
export function unspell(sql: Sql, ref: string, path: string, removed: boolean, unspelled = true): void {
  if (unspelled) {
    sql.exec("DELETE FROM live_unspelled WHERE ref = ? AND path = ?", ref, path);
    sql.exec("DELETE FROM live_unspelled WHERE ref = ? AND path > ? AND path < ?", ref, path + "/", path + "0");
  }
  sql.exec("DELETE FROM live WHERE ref = ? AND path = ?", ref, path);
  sql.exec("DELETE FROM live WHERE ref = ? AND path > ? AND path < ?", ref, path + "/", path + "0");
  if (!removed) return;
  const parts = path.split("/");
  for (let n = parts.length - 1; n >= 1; n--) {
    const dir = parts.slice(0, n).join("/");
    if (sql.exec("SELECT 1 FROM live WHERE ref = ? AND path > ? AND path < ? LIMIT 1", ref, dir + "/", dir + "0").toArray().length > 0) break;
    sql.exec("DELETE FROM live WHERE ref = ? AND path = ?", ref, dir);
  }
}

/// Take `names` as spellings `ref` now holds, or refuse the first that a file system which folds
/// case would take for a path the ref holds under another spelling. A spelling the ref holds may
/// be set again, even beside another of its fold that it also holds (`refoldLive`).
///
/// Asked of the table a hundred folds to a statement and written a few dozen rows to one, as
/// taking them one by one would decide (eightieth round: a statement or two for each name, and a
/// push of 40,000 directories set whole spelled each one's entries so).
export function spellNames(sql: Sql, ref: string, names: string[]): void {
  if (names.length === 0) return;
  const keys = names.map((name) => folded(name));
  const held = new Map<string, string[]>();
  const folds = [...new Set(keys)];
  for (let from = 0; from < folds.length; from += BINDS - 1) {
    const part = folds.slice(from, from + BINDS - 1);
    const rows = sql.exec<{ folded: string; path: string }>(`SELECT folded, path FROM live WHERE ref = ? AND folded IN (${part.map(() => "?").join(", ")})`, ref, ...part).toArray();
    for (const row of rows) held.set(row.folded, [...(held.get(row.folded) ?? []), row.path]);
  }
  const fresh: { name: string; folded: string }[] = [];
  names.forEach((name, i) => {
    const key = keys[i]!;
    const had = held.get(key) ?? [];
    if (had.includes(name)) return;
    if (had.length > 0) throw new Error(`the ref has \`${had[0]!}\`, which macOS and Windows take for \`${name}\``);
    fresh.push({ name, folded: key });
    held.set(key, [name]);
  });
  const per = Math.floor((BINDS - 1) / 2);
  for (let from = 0; from < fresh.length; from += per) {
    const part = fresh.slice(from, from + per);
    sql.exec(`INSERT INTO live (ref, folded, path) VALUES ${part.map((_, i) => `(?1, ?${2 * i + 2}, ?${2 * i + 3})`).join(", ")}`, ref, ...part.flatMap((n) => [n.folded, n.name]));
  }
}
