// A directory as nv stores it: for each name, in order, a mode, the name and the id of
// what is there (`src/manifest.rs`). The server reads one only to learn what is below it.

import { folded, gitlinkOk, MODE_LINK, MODES, nameOk, nameText } from "./commit.ts";
import { entrySaid } from "./fsck.ts";

export const MODE_DIR = 0o40000;
/// The most files a directory handed over may hold, all below it counted, and so all that a ref
/// holds set whole: more than any client would write, and few enough that one could (2^22).
export const MAX_FILES = 4_194_304;
/// A commit of another repository. Its id is Git's and names nothing here.
export const MODE_GITLINK = 0o160000;
export const KIND_TREE = 2;

export type TreeEntry = { mode: number; name: Uint8Array; id: Uint8Array };

/// A tree object read where it comes in, its entries left in its bytes: where each begins, and
/// what is at each read from there when it is wanted. An entry is a mode, the length of its name,
/// the name and the id of what is there.
export class Tree {
  readonly bytes: Uint8Array;
  /// Where each entry begins, in order.
  readonly starts: Uint32Array;
  readonly view: DataView;
  constructor(bytes: Uint8Array, starts: Uint32Array) {
    this.bytes = bytes;
    this.starts = starts;
    this.view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  }
  get length(): number {
    return this.starts.length;
  }
  mode(i: number): number {
    return this.view.getUint32(this.starts[i]!, true);
  }
  nameLength(i: number): number {
    return this.view.getUint32(this.starts[i]! + 4, true);
  }
  name(i: number): Uint8Array {
    const at = this.starts[i]!;
    return this.bytes.subarray(at + 8, at + 8 + this.nameLength(i));
  }
  /// Where the id of entry `i` begins in `bytes`: 32 bytes.
  idAt(i: number): number {
    return this.starts[i]! + 8 + this.nameLength(i);
  }
  /// A view of the id of entry `i`, which takes the tree's bytes along with it.
  id(i: number): Uint8Array {
    const at = this.idAt(i);
    return this.bytes.subarray(at, at + 32);
  }
}

/// Throws on bytes that are not a tree a client could have written: every client that syncs a
/// directory set whole writes its files where its names say. Nothing is made of an entry but where
/// it begins (round 30: an adoption of one directory of 520,000 entries held each as an object, a
/// view of its name and a copy of its id, 200 MB in the Worker for a tree of 24 MiB).
export function scanTree(bytes: Uint8Array): Tree {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const starts: number[] = [];
  const spelled = new Set<string>();
  let last: Uint8Array | null = null;
  for (let at = 0; at < bytes.length; ) {
    if (at + 8 > bytes.length) throw new Error("a tree object is cut short");
    const [mode, length] = [view.getUint32(at, true), view.getUint32(at + 4, true)];
    const end = at + 8 + length + 32;
    if (end > bytes.length) throw new Error("a tree object is cut short");
    const name = bytes.subarray(at + 8, at + 8 + length);
    if (!nameOk(name)) throw new Error("a tree names an entry no tree may have");
    if (!MODES.includes(mode)) throw new Error("a tree gives an entry a mode no file has");
    if (!gitlinkOk(mode, bytes.subarray(at + 8 + length, end))) throw new Error("a tree names another repository's commit by more than its Git id");
    const text = nameText.decode(name);
    const said = entrySaid(text, text, mode);
    if (said) throw new Error(`a tree has an entry no tree may have: ${said}`);
    // In order and once each, as every tree is written.
    if (last && compare(last, name) >= 0) throw new Error("a tree has an entry out of order, or twice");
    const key = folded(text);
    if (spelled.has(key)) throw new Error("a tree has two entries that differ only in case or in how their characters are composed");
    spelled.add(key);
    starts.push(at);
    last = name;
    at = end;
  }
  return new Tree(bytes, Uint32Array.from(starts));
}

/// A tree whose bytes were checked by `scanTree` when they came in, read again: where each entry
/// begins, and nothing else looked at (sixty-fourth round: a directory of 520,000 entries handed
/// over again was checked again, its names folded and compared, 2.4 to 3.3 s each time).
export function knownTree(bytes: Uint8Array): Tree {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const starts: number[] = [];
  for (let at = 0; at < bytes.length; ) {
    if (at + 8 > bytes.length) throw new Error("a tree object is cut short");
    const end = at + 8 + view.getUint32(at + 4, true) + 32;
    if (end > bytes.length) throw new Error("a tree object is cut short");
    starts.push(at);
    at = end;
  }
  return new Tree(bytes, Uint32Array.from(starts));
}

/// The ids of the directories a tree that was checked when it came in names, each a copy, in order:
/// nothing made of its other entries (sixty-fourth round: every read of a directory of 520,000
/// files made an object of each entry, 2.4 to 3.3 s, while the repository's others waited).
export function dirsOf(bytes: Uint8Array): Uint8Array[] {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const dirs: Uint8Array[] = [];
  for (let at = 0; at < bytes.length; ) {
    if (at + 8 > bytes.length) throw new Error("a tree object is cut short");
    const mode = view.getUint32(at, true);
    const end = at + 8 + view.getUint32(at + 4, true) + 32;
    if (end > bytes.length) throw new Error("a tree object is cut short");
    if (mode === MODE_DIR) dirs.push(bytes.slice(end - 32, end));
    at = end;
  }
  return dirs;
}

/// The entries of a tree, checked as `scanTree` checks them, each an object of its own.
export function decodeTree(bytes: Uint8Array): TreeEntry[] {
  const tree = scanTree(bytes);
  const entries: TreeEntry[] = [];
  // The id is a copy: ids are passed on to a repository's object, and a view would take the tree along.
  for (let i = 0; i < tree.length; i++) entries.push({ mode: tree.mode(i), name: tree.name(i), id: tree.id(i).slice() });
  return entries;
}

/// Each entry of a tree `scanTree` took, read again where it is noted (the repository's object):
/// nothing is checked here that was checked there, and nothing is held of one entry once the next
/// is read (round 30: the entries of one directory of 520,000 as objects were 170 MB more).
export function eachEntry(bytes: Uint8Array, take: (name: string, child: Uint8Array, mode: number) => void): void {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  for (let at = 0; at < bytes.length; ) {
    const [mode, length] = [view.getUint32(at, true), view.getUint32(at + 4, true)];
    const end = at + 8 + length + 32;
    if (end > bytes.length) throw new Error("a tree object is cut short");
    // The id a copy of its own, as SQLite is handed it.
    take(nameText.decode(bytes.subarray(at + 8, at + 8 + length)), bytes.slice(at + 8 + length, end), mode);
    at = end;
  }
}

function compare(a: Uint8Array, b: Uint8Array): number {
  for (let i = 0; i < Math.min(a.length, b.length); i++) if (a[i] !== b[i]) return a[i]! - b[i]!;
  return a.length - b.length;
}
