// What a pull request changes, as Git's `git diff base...head` has it (`docs/comm.md`, "Through
// `gh`"): the repository's object says which paths the head's commits changed and what each was
// where the head left the base and is at its tip; here directories set whole are opened, the
// contents read and held to their ids, and each file diffed with nv's own line diff
// (`src/textdiff.rs`, compiled into the merger), so that what `gh pr diff` prints is what `git
// diff` and `nv git diff` print of the same history.
import { hex, unhex } from "./commit.ts";
import { blobId, objectId } from "./hash.ts";
import { eachEntry, KIND_TREE, MODE_DIR, MODE_GITLINK } from "./tree.ts";
import type { Merger } from "./merger.ts";
import type { Placed, PullAt, PullChange, PullSide, Repo } from "./repo.ts";

/// The most commits of a head that are diffed against its base.
export const PULL_COMMITS_MAX = 10_000;
/// The most paths those commits may change, each directory on the way to one counted.
export const PULL_PATHS_MAX = 20_000;
/// The most files a diff shows: as many as GitHub lists of a pull request.
export const PULL_FILES_MAX = 3_000;
/// The most directories opened to find which files below them changed.
export const PULL_TREES_MAX = 4_096;
/// The most bytes of contents read and diffed for one answer. A diff costs more than its bytes;
/// past this it is refused in words, as GitHub refuses a diff too large to show.
export const PULL_BYTES_MAX = 16 << 20;
/// The most bytes compared for one answer, a content counted for each file and each commit that
/// has it: what the answer shows grows with it, and not with what was sent (hundred and first
/// round: two contents of 330 kB flipped in 150 commits made a patch of 101 MB).
export const PULL_COMPARED_MAX = 32 << 20;
/// The most bytes of directories (tree objects) read for one answer, to find what changed below
/// a directory set whole and the rules of attributes in one (a review of mizchi/newvcs#110: those
/// were bounded in number, 4,096, and not in size, up to 31 MiB each).
export const PULL_TREE_BYTES_MAX = 16 << 20;

/// The line diff, the rules of attributes and the pairing of moves, from the merger.
export type Differ = Pick<Merger, "hunks" | "diffUnset" | "renamePairs">;

type Entry = { mode: number; id: string };
/// A side of a file: its entry, its bytes (a submodule's as Git shows it), and Git's id of it.
/// One side of a file's change: `binary` where Git shows its contents as not lines, by what is in
/// them or, for a regular file, by what its attributes say.
export type Side = Entry & { bytes: Uint8Array; sha: string; binary: boolean };
/// `hunks`: what follows `+++` in Git's diff of it, `null` for content Git counts in bytes.
/// `from`: the path a file moved from, `score` how alike the two are, of `SAME`.
export type FileDiff = { path: string; from: string | null; score: number; old: Side | null; new: Side | null; additions: number; deletions: number; binary: boolean; hunks: Uint8Array | null };
/// Two contents wholly alike, as Git scores them.
export const SAME = 60_000;
/// `walked`: how many commits were gone over to find it.
export type PullDiff = { files: FileDiff[]; additions: number; deletions: number; walked: number };

const encoder = new TextEncoder();
const kind = (mode: number) => mode & 0o170000;
const KIND_REGULAR = 0o100000;
const sidesBinary = (old: Side | null, now: Side | null) => (old?.binary ?? false) || (now?.binary ?? false);
/// A mode as Git reads it from a tree (`canon_mode`): a regular file's is 100644 or 100755 by
/// whether it may be run, whatever else a tree says of it (hundred and first round: a tree's
/// 100664 was shown, and a change of 100644 to it alone was a change Git does not see).
export const canonMode = (mode: number) => (kind(mode) === 0o100000 ? (mode & 0o100 ? 0o100755 : 0o100644) : mode);
const same = (a: Entry | null, b: Entry | null) => (a === null ? b === null : b !== null && a.mode === b.mode && a.id === b.id);
/// Paths in the order Git writes them: by their bytes.
const byBytes = (a: string, b: string) => {
  const [x, y] = [encoder.encode(a), encoder.encode(b)];
  for (let i = 0; i < Math.min(x.length, y.length); i++) if (x[i] !== y[i]) return x[i]! - y[i]!;
  return x.length - y.length;
};
/// Content Git does not show lines of: a NUL in its first 8,000 bytes (`textdiff::binary`).
const binary = (bytes: Uint8Array) => bytes.subarray(0, 8000).includes(0);

/// Thrown where the diff is not worked out: said to the asker as it is.
/// `walked`: how many commits were gone over before it was refused.
export class Refused extends Error {
  walked = 0;
}
const refused = (why: string, walked: number) => Object.assign(new Refused(why), { walked });

/// Reads what the repository holds, each object held to its id before it is used.
type Reader = { stub: DurableObjectStub<Repo>; read(placed: Placed[]): Promise<Map<string, Uint8Array>> };
async function contents(r: Reader, ids: string[], check: (bytes: Uint8Array) => Uint8Array, most = Infinity, budget: Budget | null = null, sized: (size: number) => void = () => {}): Promise<Map<string, Uint8Array>> {
  const wanted = [...new Set(ids)];
  if (wanted.length === 0) return new Map();
  const placed = (await r.stub.where(wanted.map(unhex))) as Placed[];
  // As large as they are unpacked, before any is read.
  const size = placed.reduce((n, c) => n + (c.raw ?? c.length), 0);
  sized(size);
  if (size > most) throw new Refused(`the files ${budget?.changes ?? PULL.changes} are more than ${most / (1 << 20)} MiB: ${budget === null || budget.changes === PULL.changes ? "its diff is" : budget.what} not worked out here`);
  const read = await r.read(placed);
  for (const id of wanted) {
    const bytes = read.get(id);
    if (!bytes) throw new Error(`content ${id} is not in the repository`);
    if (hex(check(bytes)) !== id) throw new Error(`content ${id} is not in the bucket as it was kept`);
  }
  return read;
}

type Pair = { path: string; old: Entry | null; new: Entry | null };
/// How much one answer may open: shared by every diff it makes. `changes` and `what` say what is
/// counted, as a refusal says it.
type Budget = { changes: string; what: string; trees: number; files: number; treeBytes: number };
const tooMany = (b: Budget, phrase: string) => new Refused(`${b.changes} ${phrase}: ${b.what} not worked out here`);
/// Directories, as tree objects, counted in bytes against what one answer may read.
const trees = (r: Reader, ids: string[], budget: Budget) =>
  contents(r, ids, (bytes) => objectId(KIND_TREE, bytes), Infinity, budget, (size) => {
    budget.treeBytes += size;
    if (budget.treeBytes > PULL_TREE_BYTES_MAX) throw tooMany(budget, `files in directories of more than ${PULL_TREE_BYTES_MAX / (1 << 20)} MiB`);
  });
const PULL: Omit<Budget, "trees" | "files" | "treeBytes"> = { changes: "the pull request changes", what: "what it changes is" };
const COMMITS: Omit<Budget, "trees" | "files" | "treeBytes"> = { changes: "the pull request's commits change", what: "their patches are" };

/// What `head` changes against where it left `base`, a file at a time, in the order Git writes
/// them. Throws `Refused` where it is not worked out.
export async function pullDiff(r: Reader, differ: Differ, head: string, base: string, most = PULL_COMMITS_MAX): Promise<PullDiff> {
  const said = await r.stub.pullChanges(head, base, most, PULL_PATHS_MAX);
  if ("why" in said) throw refused(said.why, said.walked);
  const budget: Budget = { ...PULL, trees: 0, files: 0, treeBytes: 0 };
  try {
    const [files] = await filesOf(r, differ, said.at, [await pairsOf(r, said.changes as PullChange[], budget)], budget);
    return { files: files!, additions: files!.reduce((n, f) => n + f.additions, 0), deletions: files!.reduce((n, f) => n + f.deletions, 0), walked: said.walked };
  } catch (error) {
    if (error instanceof Refused) error.walked = said.walked;
    throw error;
  }
}

/// The commits of `head` that `base` does not have, oldest first, each with what it changes
/// against its parent, a file at a time, and how many commits were gone over to find them.
/// Throws `Refused` where that is not worked out.
export async function pullCommitDiffs(
  r: Reader,
  differ: Differ,
  head: string,
  base: string,
  most = PULL_COMMITS_MAX,
): Promise<{ commits: { id: string; rest: Uint8Array; files: FileDiff[] }[]; walked: number }> {
  const said = await r.stub.pullCommits(head, base, most, PULL_PATHS_MAX);
  if ("why" in said) throw refused(said.why, said.walked);
  const budget: Budget = { ...COMMITS, trees: 0, files: 0, treeBytes: 0 };
  try {
    const pairs: Pair[][] = [];
    for (const c of said.commits) pairs.push(await pairsOf(r, c.changes as PullChange[], budget));
    const files = await filesOf(r, differ, said.at, pairs, budget);
    return { commits: said.commits.map((c, i) => ({ id: c.id, rest: c.rest, files: files[i]! })), walked: said.walked };
  } catch (error) {
    if (error instanceof Refused) error.walked = said.walked;
    throw error;
  }
}

/// Each file a list of changes changes, with what it was and is, in the order Git writes them.
async function pairsOf(r: Reader, changes: PullChange[], budget: Budget): Promise<Pair[]> {
  // A file found in a directory set whole has its mode in that directory's tree.
  const within = [...new Set(changes.flatMap((c) => [c.old?.within, c.new?.within].filter((t): t is string => typeof t === "string")))];
  budget.trees += within.length;
  if (budget.trees > PULL_TREES_MAX) throw tooMany(budget, `files in more than ${PULL_TREES_MAX.toLocaleString("en-US")} directories`);
  const holding = await trees(r, within, budget);
  const entry = (path: string, side: PullSide): Entry | null => {
    if (!side) return null;
    if (!side.within) return { mode: canonMode(side.mode), id: side.id };
    const name = path.slice(path.lastIndexOf("/") + 1);
    let mode: number | null = null;
    eachEntry(holding.get(side.within)!, (n, child, m) => {
      if (n === name && hex(child) === side.id) mode = m;
    });
    if (mode === null) throw new Error(`\`${path}\` is not in the directory it was found in`);
    return { mode: canonMode(mode), id: side.id };
  };

  // What each path says of everything below it, the shallowest first: a deeper one says what is
  // below it since a directory above it was set whole, and so replaces what that one said.
  const ordered = changes
    .map((c) => ({ path: c.path, depth: c.path.split("/").length, old: entry(c.path, c.old), new: entry(c.path, c.new) }))
    .sort((a, b) => a.depth - b.depth || byBytes(a.path, b.path));
  const pairs = new Map<string, { old: Entry | null; new: Entry | null }>();
  const opened: { path: string; old: Entry | null; new: Entry | null }[] = [];
  const below = async (path: string, old: Entry | null, now: Entry | null): Promise<[string, Entry | null, Entry | null][]> => {
    // Two directories, level by level, what is the same in both left unopened.
    const out: [string, Entry | null, Entry | null][] = [];
    let level: { path: string; old: Entry | null; new: Entry | null }[] = [{ path, old, new: now }];
    while (level.length > 0) {
      const ids = level.flatMap((l) => [l.old, l.new].filter((e): e is Entry => e !== null && e.mode === MODE_DIR).map((e) => e.id));
      // Each directory where it is, however many places one tree is (hundred and first round: a
      // tree that is each other twice over is a million paths from 21 trees).
      budget.trees += level.length;
      if (budget.trees > PULL_TREES_MAX) throw tooMany(budget, `files in more than ${PULL_TREES_MAX.toLocaleString("en-US")} directories`);
      const read = await trees(r, ids, budget);
      const next: typeof level = [];
      for (const l of level) {
        const names = new Map<string, { old: Entry | null; new: Entry | null }>();
        const take = (e: Entry | null, side: "old" | "new") => {
          if (!e) return;
          if (e.mode !== MODE_DIR) {
            names.set("", { ...(names.get("") ?? { old: null, new: null }), [side]: e });
            return;
          }
          eachEntry(read.get(e.id)!, (name, child, mode) => {
            names.set(name, { ...(names.get(name) ?? { old: null, new: null }), [side]: { mode: canonMode(mode), id: hex(child) } });
          });
        };
        take(l.old, "old");
        take(l.new, "new");
        for (const [name, pair] of names) {
          const at = name === "" ? l.path : `${l.path}/${name}`;
          if (same(pair.old, pair.new)) continue;
          const dir = (e: Entry | null) => (e && e.mode === MODE_DIR ? e : null);
          const file = (e: Entry | null) => (e && e.mode !== MODE_DIR ? e : null);
          if (name !== "" && (dir(pair.old) || dir(pair.new))) next.push({ path: at, old: dir(pair.old), new: dir(pair.new) });
          if (file(pair.old) || file(pair.new)) out.push([at, file(pair.old), file(pair.new)]);
          if (budget.files + out.length > PULL_FILES_MAX) throw tooMany(budget, `more than ${PULL_FILES_MAX.toLocaleString("en-US")} files`);
        }
      }
      level = next;
    }
    return out;
  };
  for (const c of ordered) {
    // What a shallower path said of this one and below it is replaced.
    if (opened.some((o) => c.path.startsWith(`${o.path}/`))) {
      for (const key of [...pairs.keys()]) if (key === c.path || key.startsWith(`${c.path}/`)) pairs.delete(key);
    }
    if (same(c.old, c.new)) continue;
    if (c.old?.mode === MODE_DIR || c.new?.mode === MODE_DIR) opened.push(c);
    for (const [path, old, now] of await below(c.path, c.old, c.new)) pairs.set(path, { old, new: now });
    if (budget.files + pairs.size > PULL_FILES_MAX) throw tooMany(budget, `more than ${PULL_FILES_MAX.toLocaleString("en-US")} files`);
  }
  budget.files += pairs.size;
  return [...pairs].map(([path, p]) => ({ path, ...p })).sort((a, b) => byBytes(a.path, b.path));
}

/// Each list of files diffed, their contents read once for all of them, at most
/// `PULL_BYTES_MAX` of them in all; files moved paired as Git pairs them, and each read by the
/// rules of attributes where the head was read (`at`), as Git reads a diff by those of what is checked out.
async function filesOf(r: Reader, differ: Differ, at: PullAt, lists: Pair[][], budget: Budget): Promise<FileDiff[][]> {
  const ids = lists.flat().flatMap((f) => [f.old, f.new].filter((e): e is Entry => e !== null && e.mode !== MODE_GITLINK).map((e) => e.id));
  // Each content once, however many files have it.
  const read = await contents(r, ids, blobId, PULL_BYTES_MAX, budget);
  // Git's id of each content, once: the platform's SHA-1, which is not JavaScript's.
  const shas = new Map<string, string>();
  await Promise.all(
    [...new Set(ids)].map(async (id) => {
      const bytes = read.get(id)!;
      const head = encoder.encode(`blob ${bytes.length}\0`);
      const whole = new Uint8Array(head.length + bytes.length);
      whole.set(head);
      whole.set(bytes, head.length);
      shas.set(id, hex(new Uint8Array(await crypto.subtle.digest("SHA-1", whole))));
    }),
  );
  // Attributes say how a regular file's contents are shown, and nothing of a link's target or a
  // submodule's commit (`diff_filespec_load_driver`; a review of mizchi/newvcs#110).
  const sideOf = (e: Entry | null, unset: boolean): Side | null => {
    if (!e) return null;
    if (e.mode === MODE_GITLINK) {
      const sha = e.id.slice(0, 40);
      return { ...e, sha, bytes: encoder.encode(`Subproject commit ${sha}\n`), binary: false };
    }
    const bytes = read.get(e.id)!;
    return { ...e, bytes, sha: shas.get(e.id)!, binary: (unset && kind(e.mode) === KIND_REGULAR) || binary(bytes) };
  };
  let compared = 0;
  for (const f of lists.flat()) for (const e of [f.old, f.new]) if (e && e.mode !== MODE_GITLINK) compared += read.get(e.id)!.length;
  if (compared > PULL_COMPARED_MAX) throw tooMany(budget, `more than ${PULL_COMPARED_MAX / (1 << 20)} MiB of files`);
  const unset = await attributesOf(r, differ, at, lists.flat().map((f) => f.path), budget, compared);
  const empty = new Uint8Array();
  return lists.map((files) => {
    type Paired = { path: string; from: string | null; score: number; old: Side | null; new: Side | null };
    const all: (Paired | null)[] = files.map((f) => ({ path: f.path, from: null, score: 0, old: sideOf(f.old, unset(f.path)), new: sideOf(f.new, unset(f.path)) }));
    // A file removed and one added that are one file moved: the added one holds both.
    const [removed, added] = [all.flatMap((f, i) => (f!.old && !f!.new ? [i] : [])), all.flatMap((f, i) => (f!.new && !f!.old ? [i] : []))];
    if (removed.length > 0 && added.length > 0) {
      const moved = (i: number, side: Side) => ({ path: all[i]!.path, mode: side.mode, content: side.id, binary: side.binary, bytes: side.bytes });
      for (const [i, j, score] of differ.renamePairs(
        removed.map((i) => moved(i, all[i]!.old!)),
        added.map((j) => moved(j, all[j]!.new!)),
      )) {
        const [gone, came] = [all[removed[i]!]!, all[added[j]!]!];
        // Each side as its own name's attributes say, as Git asks of each side.
        all[added[j]!] = { ...came, from: gone.path, score, old: gone.old };
        all[removed[i]!] = null;
      }
    }
    return all
      .filter((f): f is Paired => f !== null)
      .map((f) => {
        const [a, b] = [f.old?.bytes ?? empty, f.new?.bytes ?? empty];
        const isBinary = sidesBinary(f.old, f.new);
        const hunks = isBinary ? null : differ.hunks(a, b);
        // What `--numstat` counts: each line of the hunks that one side has and the other not.
        let [added, removed] = [0, 0];
        if (hunks) {
          for (let i = 0; i < hunks.length; i = hunks.indexOf(10, i) + 1 || hunks.length) {
            if (hunks[i] === 0x2b) added++;
            else if (hunks[i] === 0x2d) removed++;
          }
        }
        return { path: f.path, from: f.from, score: f.score, old: f.old, new: f.new, additions: added, deletions: removed, binary: isBinary, hunks };
      });
  });
}

/// Whether the rules where the head was read (`at`) say a path's changes are not shown as lines:
/// each directory's `.gitattributes` on the way to one of `paths`, a file, read as Git reads them.
/// A path is read by its own directories' files alone, and they are counted, with the `compared`
/// bytes of the files, as often as they are read.
async function attributesOf(r: Reader, differ: Differ, at: PullAt, paths: string[], budget: Budget, compared: number): Promise<(path: string) => boolean> {
  const dirsOf = (path: string) => {
    const dirs = [""];
    for (let i = path.indexOf("/"); i > 0; i = path.indexOf("/", i + 1)) dirs.push(path.slice(0, i));
    return dirs;
  };
  const dirs = new Set(paths.flatMap(dirsOf));
  const said = await r.stub.pullAttributes(at, [...dirs]);
  if ("why" in said) throw new Refused(said.why);
  const found = said.files as { dir: string; side: NonNullable<PullSide> }[];
  if (found.length === 0) return () => false;
  // A file found in a directory set whole has its mode in that directory's tree.
  const within = [...new Set(found.flatMap((f) => (f.side.within ? [f.side.within] : [])))];
  budget.trees += within.length;
  if (budget.trees > PULL_TREES_MAX) throw tooMany(budget, `files in more than ${PULL_TREES_MAX.toLocaleString("en-US")} directories`);
  const holding = await trees(r, within, budget);
  const modeOf = (side: NonNullable<PullSide>) => {
    if (!side.within) return canonMode(side.mode);
    let mode: number | null = null;
    eachEntry(holding.get(side.within)!, (name, child, m) => {
      if (name === ".gitattributes" && hex(child) === side.id) mode = canonMode(m);
    });
    return mode;
  };
  // Only a file: Git does not follow a link there.
  const files = found.filter((f) => {
    const mode = modeOf(f.side);
    return mode === 0o100644 || mode === 0o100755;
  });
  const read = await contents(r, files.map((f) => f.side.id), blobId, PULL_BYTES_MAX, budget);
  const rules = new Map(files.map((f) => [f.dir, read.get(f.side.id)!]));
  if (rules.size === 0) return () => false;
  // Each path's own: the top's and those of the directories above it.
  const own = new Map<string, Map<string, Uint8Array>>();
  for (const path of paths) {
    if (own.has(path)) continue;
    const mine = new Map<string, Uint8Array>();
    for (const dir of dirsOf(path)) {
      const bytes = rules.get(dir);
      if (!bytes) continue;
      mine.set(dir, bytes);
      compared += bytes.length;
    }
    own.set(path, mine);
  }
  if (compared > PULL_COMPARED_MAX) throw tooMany(budget, `more than ${PULL_COMPARED_MAX / (1 << 20)} MiB of files and of the rules they are read by`);
  const known = new Map<string, boolean>();
  return (path) => {
    let unset = known.get(path);
    if (unset === undefined) known.set(path, (unset = differ.diffUnset(path, own.get(path)!)));
    return unset;
  };
}

/// A name as Git writes it in a diff, with `core.quotePath` as Git has it by default: in quotes,
/// with escapes, where a byte is not printable ASCII or is a quote or a backslash.
export function quoted(name: string): string {
  const bytes = encoder.encode(name);
  const plain = (b: number) => b >= 0x20 && b < 0x7f && b !== 0x22 && b !== 0x5c;
  if (bytes.every(plain)) return name;
  const named: Record<number, string> = { 0x22: '\\"', 0x5c: "\\\\", 0x07: "\\a", 0x08: "\\b", 0x09: "\\t", 0x0a: "\\n", 0x0b: "\\v", 0x0c: "\\f", 0x0d: "\\r" };
  let out = '"';
  for (const b of bytes) out += named[b] ?? (plain(b) ? String.fromCharCode(b) : `\\${b.toString(8).padStart(3, "0")}`);
  return `${out}"`;
}

/// A move as Git writes it where room matters (`pprint_rename`): what the two names share, once,
/// around what differs. The shared start ends in a slash and the shared end begins with one, and
/// the two may share a slash between them, so that a directory taken out or put in leaves one
/// side of the braces empty. A name Git quotes is written whole, each side quoted for itself.
export function renameName(from: string, to: string): string {
  const [a, b] = [quoted(from), quoted(to)];
  if (a !== from || b !== to) return `${a} => ${b}`;
  // Neither is quoted: each character is a byte.
  let prefix = 0;
  for (let i = 0; i < Math.min(from.length, to.length) && from[i] === to[i]; i++) if (from[i] === "/") prefix = i + 1;
  // The end may begin with the slash the start ends with, and no further back.
  const least = Math.max(prefix - 1, 0);
  let suffix = 0;
  for (let i = 0; i < Math.min(from.length, to.length); i++) {
    const x = from[from.length - 1 - i];
    if (x !== to[to.length - 1 - i] || i >= from.length - least || i >= to.length - least) break;
    if (x === "/") suffix = i + 1;
  }
  const [was, is] = [from.slice(prefix, Math.max(from.length - suffix, prefix)), to.slice(prefix, Math.max(to.length - suffix, prefix))];
  return prefix + suffix === 0 ? `${was} => ${is}` : `${from.slice(0, prefix)}{${was} => ${is}}${from.slice(from.length - suffix)}`;
}

const ABBREV = 7;
const NULL_SHA = /^0+$/;
const octal = (mode: number) => mode.toString(8).padStart(6, "0");

/// One file's part of the diff, as `git diff` writes it, as parts of bytes: a change of kind (a
/// file become a link) as the one removed and the other added.
export function patchOf(differ: Differ, f: FileDiff, out: Uint8Array[] = []): Uint8Array[] {
  if (f.old && f.new && f.from === null && kind(f.old.mode) !== kind(f.new.mode)) {
    const empty = new Uint8Array();
    // Each half shown as its own side is: a file under `-diff` become a link is the file removed
    // as binary and the link added as its target.
    const half = (old: Side | null, now: Side | null): FileDiff => {
      const isBinary = sidesBinary(old, now);
      return { ...f, old, new: now, binary: isBinary, hunks: isBinary ? null : differ.hunks(old?.bytes ?? empty, now?.bytes ?? empty) };
    };
    patchOf(differ, half(f.old, null), out);
    return patchOf(differ, half(null, f.new), out);
  }
  // Every name is quoted to ASCII: the text before the hunks is one byte a character.
  const [a, b] = [quoted(`a/${f.from ?? f.path}`), quoted(`b/${f.path}`)];
  const lines = [`diff --git ${a} ${b}`];
  const none = "0".repeat(ABBREV);
  const short = (s: Side) => s.sha.slice(0, ABBREV);
  const said = () => out.push(encoder.encode(lines.map((l) => `${l}\n`).join("")));
  if (f.old && f.new) {
    // A change of mode is said first, a move after it.
    if (f.old.mode !== f.new.mode) lines.push(`old mode ${octal(f.old.mode)}`, `new mode ${octal(f.new.mode)}`);
    if (f.from !== null) lines.push(`similarity index ${Math.trunc((f.score * 100) / SAME)}%`, `rename from ${quoted(f.from)}`, `rename to ${quoted(f.path)}`);
    if (f.old.sha === f.new.sha) return (said(), out);
    lines.push(f.old.mode !== f.new.mode ? `index ${short(f.old)}..${short(f.new)}` : `index ${short(f.old)}..${short(f.new)} ${octal(f.new.mode)}`);
  } else if (f.new) {
    lines.push(`new file mode ${octal(f.new.mode)}`);
    // Git writes the ids only where they differ: a submodule at the all-zero id is the id of nothing.
    if (!NULL_SHA.test(f.new.sha)) lines.push(`index ${none}..${short(f.new)}`);
  } else if (f.old) {
    lines.push(`deleted file mode ${octal(f.old.mode)}`);
    if (!NULL_SHA.test(f.old.sha)) lines.push(`index ${short(f.old)}..${none}`);
  }
  const [left, right] = [f.old ? a : "/dev/null", f.new ? b : "/dev/null"];
  // Contents the same on both sides (an empty file added) have no more to say.
  const [before, after] = [f.old?.bytes, f.new?.bytes];
  if ((before?.length ?? 0) === (after?.length ?? 0) && (before ?? []).every((x, i) => x === after![i])) return (said(), out);
  if (f.binary) {
    lines.push(`Binary files ${left} and ${right} differ`);
    return (said(), out);
  }
  // A name with a space in it is followed by a tab, so that where it ends can be told.
  const ended = (name: string) => (name.includes(" ") && name !== "/dev/null" ? `${name}\t` : name);
  lines.push(`--- ${ended(left)}`, `+++ ${ended(right)}`);
  said();
  out.push(f.hunks!);
  return out;
}

/// The whole diff, as bytes.
export function diffBytes(differ: Differ, diff: PullDiff): Uint8Array {
  const parts: Uint8Array[] = [];
  for (const f of diff.files) patchOf(differ, f, parts);
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
}
