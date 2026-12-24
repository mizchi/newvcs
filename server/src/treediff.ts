// The changes of a Git commit, worked out in the Worker from its tree and its first parent's
// (`docs/artifacts.md`, "Following Git's writes"): what `git diff-tree -r --raw --no-renames` says,
// in its order. The client has them from Git itself; a Worker has no Git to ask.
//
// It goes only into directories whose ids differ on the two sides, so that it costs what changed
// and not the tree. Trees are read through `treeOf`, from the pack that brought them or from what the
// server worked out of its own commits: a borrowed tree diff (`gix-diff`) asks for objects as it
// goes and cannot wait for either.
//
// An entry's name is held to what a tree may have (`nameOk`, `commit.ts`) as its tree is read; the
// rest of what a tree is checked for is where a commit is taken in.

import { canonMode, folded, MODES, nameOk } from "./commit.ts";

/// A Git tree's bytes, by its id.
export type TreeOf = (id: string) => Promise<Uint8Array>;

/// One line of `git diff-tree --raw`: modes as six octal digits (`000000` for nothing), ids as hex
/// (forty zeros for nothing), the path as a string of one character for each byte.
export type RawChange = { oldMode: string; newMode: string; oldId: string; newId: string; status: "A" | "D" | "M" | "T"; path: string };

const LINK = 0o120000;
const DIR = 0o40000;
const GITLINK = 0o160000;

const NOTHING_MODE = "000000";
const NOTHING_ID = "0".repeat(40);

type Entry = { name: string; mode: number; id: string; key: string };

const HEX = Array.from({ length: 256 }, (_, b) => b.toString(16).padStart(2, "0"));
/// Bytes as a string of one character for each.
const binary = (bytes: Uint8Array) => String.fromCharCode.apply(null, bytes as unknown as number[]);

/// A tree's entries in Git's order: by name, a directory's taken as if it ended in `/`.
function entriesOf(bytes: Uint8Array): Entry[] {
  const out: Entry[] = [];
  for (let at = 0; at < bytes.length; ) {
    const space = bytes.indexOf(0x20, at);
    const nul = space < 0 ? -1 : bytes.indexOf(0, space);
    if (space < 0 || nul < 0 || nul + 21 > bytes.length) throw new Error("a Git tree is cut short");
    // What the server takes in a tree (`MODES`), read as Git reads it: 100664 is 100644.
    const written = parseInt(binary(bytes.subarray(at, space)), 8);
    if (!MODES.includes(written)) throw new Error(`a Git tree has an entry of mode ${binary(bytes.subarray(at, space))}`);
    const raw = bytes.subarray(space + 1, nul);
    const name = binary(raw);
    if (!nameOk(raw)) throw new Error(`a Git tree has an entry whose name no tree may have: ${JSON.stringify(name)}`);
    let id = "";
    for (let i = nul + 1; i < nul + 21; i++) id += HEX[bytes[i]!];
    const mode = canonMode(written);
    out.push({ name, mode, id, key: mode === DIR ? `${name}/` : name });
    at = nul + 21;
  }
  // As Git writes them, in order already; a tree that is not is put in Git's order to be compared.
  const ordered = (a: Entry, b: Entry) => (a.key < b.key ? -1 : a.key > b.key ? 1 : 0);
  for (let i = 1; i < out.length; i++) {
    if (ordered(out[i - 1]!, out[i]!) > 0) return out.sort(ordered);
  }
  return out;
}

const utf8 = new TextDecoder();
const octal = (mode: number) => mode.toString(8).padStart(6, "0");
/// What kind of thing an entry is, as Git tells a type change (`T`) from an edit (`M`).
const kindOf = (mode: number) => (mode === LINK ? "link" : mode === GITLINK ? "gitlink" : mode === DIR ? "dir" : "file");

/// More changes than the budget given has room for.
export class TooManyChanges extends Error {}

/// What working out changes may still take: paths changed, the parts of those paths (each
/// directory on the way and the file's name, as a push counts them), and entries of trees read. It
/// is spent as the changes are worked out, and can be shared by the commits of one history.
export type Budget = { paths: number; parts: number; entries: number };

/// The changes from the tree `from` (`null`: none, as for a commit with no parent) to `to`, within
/// `budget`, where one is given: past it, `TooManyChanges` is thrown as soon as it is known.
///
/// With `folds`, each directory of `to` it reads (each that changed) is held to having no two names
/// a case-folding, normalizing file system takes for one (`folded`).
export async function treeChanges(treeOf: TreeOf, from: string | null, to: string, budget?: Budget, options: { folds?: boolean } = {}): Promise<RawChange[]> {
  const out: RawChange[] = [];
  const entries = async (id: string | null) => {
    if (id === null) return [];
    const read = entriesOf(await treeOf(id));
    if (budget && (budget.entries -= Math.max(1, read.length)) < 0) throw new TooManyChanges("too many entries of trees read");
    return read;
  };
  const push = (change: RawChange, depth: number) => {
    if (budget && (--budget.paths < 0 || (budget.parts -= depth) < 0)) throw new TooManyChanges("too many paths changed");
    out.push(change);
  };
  // `depth`: how many parts a path of an entry of `a` or `b` has.
  async function walk(a: string | null, b: string | null, prefix: string, depth = 1): Promise<void> {
    if (a === b) return;
    const [left, right] = [await entries(a), await entries(b)];
    if (options.folds && right.length > 1) {
      const seen = new Map<string, string>();
      for (const e of right) {
        const name = utf8.decode(Uint8Array.from(e.name, (ch) => ch.charCodeAt(0)));
        const fold = folded(name);
        const other = seen.get(fold);
        if (other !== undefined) throw new Error(`a Git tree has \`${prefix}${other}\` and \`${prefix}${name}\`, which a case-folding file system takes for one name`);
        seen.set(fold, name);
      }
    }
    for (let i = 0, j = 0; i < left.length || j < right.length; ) {
      const l = left[i];
      const r = right[j];
      const order = !l ? 1 : !r ? -1 : l.key < r.key ? -1 : l.key > r.key ? 1 : 0;
      if (order < 0) {
        i++;
        if (l!.mode === DIR) await walk(l!.id, null, `${prefix}${l!.name}/`, depth + 1);
        else push({ oldMode: octal(l!.mode), newMode: NOTHING_MODE, oldId: l!.id, newId: NOTHING_ID, status: "D", path: prefix + l!.name }, depth);
        continue;
      }
      if (order > 0) {
        j++;
        if (r!.mode === DIR) await walk(null, r!.id, `${prefix}${r!.name}/`, depth + 1);
        else push({ oldMode: NOTHING_MODE, newMode: octal(r!.mode), oldId: NOTHING_ID, newId: r!.id, status: "A", path: prefix + r!.name }, depth);
        continue;
      }
      i++;
      j++;
      if (l!.id === r!.id && l!.mode === r!.mode) continue;
      if (l!.mode === DIR) await walk(l!.id, r!.id, `${prefix}${l!.name}/`, depth + 1);
      else push({ oldMode: octal(l!.mode), newMode: octal(r!.mode), oldId: l!.id, newId: r!.id, status: kindOf(l!.mode) === kindOf(r!.mode) ? "M" : "T", path: prefix + l!.name }, depth);
    }
  }
  await walk(from, to, "");
  return out;
}
