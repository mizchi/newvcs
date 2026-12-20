// What a pull request changes, as Git's `git diff base...head` has it (`docs/comm.md`, "Through
// `gh`"): the repository's object says which paths the head's commits changed and what each was
// where the head left the base and is at its tip; here directories set whole are opened, the
// contents read and held to their ids, and each file diffed with nv's own line diff
// (`src/textdiff.rs`, compiled into the merger), so that what `gh pr diff` prints is what `git
// diff` and `nv git diff` print of the same history.
import { hex, unhex } from "./commit.ts";
import { blobId, objectId } from "./hash.ts";
import { eachEntry, KIND_TREE, MODE_DIR, MODE_GITLINK } from "./tree.ts";
import type { Placed, PullChange, PullSide, Repo } from "./repo.ts";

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

/// The line diff, from the merger.
export type Differ = { hunks(a: Uint8Array, b: Uint8Array): Uint8Array };

type Entry = { mode: number; id: string };
/// A side of a file: its entry, its bytes (a submodule's as Git shows it), and Git's id of it.
export type Side = Entry & { bytes: Uint8Array; sha: string };
/// `hunks`: what follows `+++` in Git's diff of it, `null` for content Git counts in bytes.
export type FileDiff = { path: string; old: Side | null; new: Side | null; additions: number; deletions: number; binary: boolean; hunks: Uint8Array | null };
export type PullDiff = { files: FileDiff[]; additions: number; deletions: number };

const encoder = new TextEncoder();
const kind = (mode: number) => mode & 0o170000;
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
export class Refused extends Error {}

/// Reads what the repository holds, each object held to its id before it is used.
type Reader = { stub: DurableObjectStub<Repo>; read(placed: Placed[]): Promise<Map<string, Uint8Array>> };
async function contents(r: Reader, ids: string[], check: (bytes: Uint8Array) => Uint8Array, most = Infinity, budget: Budget | null = null): Promise<Map<string, Uint8Array>> {
  const wanted = [...new Set(ids)];
  if (wanted.length === 0) return new Map();
  const placed = (await r.stub.where(wanted.map(unhex))) as Placed[];
  // As large as they are unpacked, before any is read.
  const size = placed.reduce((n, c) => n + (c.raw ?? c.length), 0);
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
type Budget = { changes: string; what: string; trees: number; files: number };
const tooMany = (b: Budget, phrase: string) => new Refused(`${b.changes} ${phrase}: ${b.what} not worked out here`);
const PULL: Omit<Budget, "trees" | "files"> = { changes: "the pull request changes", what: "what it changes is" };
const COMMITS: Omit<Budget, "trees" | "files"> = { changes: "the pull request's commits change", what: "their patches are" };

/// What `head` changes against where it left `base`, a file at a time, in the order Git writes
/// them. Throws `Refused` where it is not worked out.
export async function pullDiff(r: Reader, differ: Differ, head: string, base: string): Promise<PullDiff> {
  const said = await r.stub.pullChanges(head, base, PULL_COMMITS_MAX, PULL_PATHS_MAX);
  if ("why" in said) throw new Refused(said.why);
  const budget: Budget = { ...PULL, trees: 0, files: 0 };
  const [files] = await filesOf(r, differ, [await pairsOf(r, said.changes as PullChange[], budget)], budget);
  return { files: files!, additions: files!.reduce((n, f) => n + f.additions, 0), deletions: files!.reduce((n, f) => n + f.deletions, 0) };
}

/// The commits of `head` that `base` does not have, oldest first, each with what it changes
/// against its parent, a file at a time. Throws `Refused` where that is not worked out.
export async function pullCommitDiffs(r: Reader, differ: Differ, head: string, base: string): Promise<{ id: string; rest: Uint8Array; files: FileDiff[] }[]> {
  const said = await r.stub.pullCommits(head, base, PULL_COMMITS_MAX, PULL_PATHS_MAX);
  if ("why" in said) throw new Refused(said.why);
  const budget: Budget = { ...COMMITS, trees: 0, files: 0 };
  const pairs: Pair[][] = [];
  for (const c of said.commits) pairs.push(await pairsOf(r, c.changes as PullChange[], budget));
  const files = await filesOf(r, differ, pairs, budget);
  return said.commits.map((c, i) => ({ id: c.id, rest: c.rest, files: files[i]! }));
}

/// Each file a list of changes changes, with what it was and is, in the order Git writes them.
async function pairsOf(r: Reader, changes: PullChange[], budget: Budget): Promise<Pair[]> {
  // A file found in a directory set whole has its mode in that directory's tree.
  const within = [...new Set(changes.flatMap((c) => [c.old?.within, c.new?.within].filter((t): t is string => typeof t === "string")))];
  budget.trees += within.length;
  if (budget.trees > PULL_TREES_MAX) throw tooMany(budget, `files in more than ${PULL_TREES_MAX.toLocaleString("en-US")} directories`);
  const holding = await contents(r, within, (bytes) => objectId(KIND_TREE, bytes));
  const entry = (path: string, side: PullSide): Entry | null => {
    if (!side) return null;
    if (!side.within) return { mode: side.mode, id: side.id };
    const name = path.slice(path.lastIndexOf("/") + 1);
    let mode: number | null = null;
    eachEntry(holding.get(side.within)!, (n, child, m) => {
      if (n === name && hex(child) === side.id) mode = m;
    });
    if (mode === null) throw new Error(`\`${path}\` is not in the directory it was found in`);
    return { mode, id: side.id };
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
      budget.trees += new Set(ids).size;
      if (budget.trees > PULL_TREES_MAX) throw tooMany(budget, `files in more than ${PULL_TREES_MAX.toLocaleString("en-US")} directories`);
      const read = await contents(r, ids, (bytes) => objectId(KIND_TREE, bytes));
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
            names.set(name, { ...(names.get(name) ?? { old: null, new: null }), [side]: { mode, id: hex(child) } });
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
/// `PULL_BYTES_MAX` of them in all.
async function filesOf(r: Reader, differ: Differ, lists: Pair[][], budget: Budget): Promise<FileDiff[][]> {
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
  const sideOf = (e: Entry | null): Side | null => {
    if (!e) return null;
    if (e.mode === MODE_GITLINK) {
      const sha = e.id.slice(0, 40);
      return { ...e, sha, bytes: encoder.encode(`Subproject commit ${sha}\n`) };
    }
    return { ...e, bytes: read.get(e.id)!, sha: shas.get(e.id)! };
  };
  return lists.map((files) =>
    files.map((f) => {
      const [old, now] = [sideOf(f.old), sideOf(f.new)];
      const empty = new Uint8Array();
      const [a, b] = [old?.bytes ?? empty, now?.bytes ?? empty];
      const isBinary = binary(a) || binary(b);
      const hunks = isBinary ? null : differ.hunks(a, b);
      // What `--numstat` counts: each line of the hunks that one side has and the other not.
      let [added, removed] = [0, 0];
      if (hunks) {
        for (let i = 0; i < hunks.length; i = hunks.indexOf(10, i) + 1 || hunks.length) {
          if (hunks[i] === 0x2b) added++;
          else if (hunks[i] === 0x2d) removed++;
        }
      }
      return { path: f.path, old, new: now, additions: added, deletions: removed, binary: isBinary, hunks };
    }),
  );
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

const ABBREV = 7;
const octal = (mode: number) => mode.toString(8).padStart(6, "0");

/// One file's part of the diff, as `git diff` writes it, as parts of bytes: a change of kind (a
/// file become a link) as the one removed and the other added.
export function patchOf(differ: Differ, f: FileDiff, out: Uint8Array[] = []): Uint8Array[] {
  if (f.old && f.new && kind(f.old.mode) !== kind(f.new.mode)) {
    const empty = new Uint8Array();
    const half = (old: Side | null, now: Side | null): FileDiff => ({ ...f, old, new: now, hunks: f.binary ? null : differ.hunks(old?.bytes ?? empty, now?.bytes ?? empty) });
    patchOf(differ, half(f.old, null), out);
    return patchOf(differ, half(null, f.new), out);
  }
  // Every name is quoted to ASCII: the text before the hunks is one byte a character.
  const [a, b] = [quoted(`a/${f.path}`), quoted(`b/${f.path}`)];
  const lines = [`diff --git ${a} ${b}`];
  const none = "0".repeat(ABBREV);
  const short = (s: Side) => s.sha.slice(0, ABBREV);
  const said = () => out.push(encoder.encode(lines.map((l) => `${l}\n`).join("")));
  if (f.old && f.new) {
    if (f.old.mode !== f.new.mode) lines.push(`old mode ${octal(f.old.mode)}`, `new mode ${octal(f.new.mode)}`);
    if (f.old.sha === f.new.sha) return (said(), out);
    lines.push(f.old.mode !== f.new.mode ? `index ${short(f.old)}..${short(f.new)}` : `index ${short(f.old)}..${short(f.new)} ${octal(f.new.mode)}`);
  } else if (f.new) {
    lines.push(`new file mode ${octal(f.new.mode)}`, `index ${none}..${short(f.new)}`);
  } else if (f.old) {
    lines.push(`deleted file mode ${octal(f.old.mode)}`, `index ${short(f.old)}..${none}`);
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
