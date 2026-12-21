// nv's union merge and the `.gitattributes` rule that asks for it, from `src/union.rs` of nv
// itself compiled to WebAssembly (`merger/`): what the server merges is what a sync would have.
// And nv's line diff (`src/textdiff.rs`), Git's choice of lines and Git's hunks.

type Compiled = {
  memory: WebAssembly.Memory;
  alloc(length: number): number;
  dealloc(at: number, length: number): void;
  answer(): number;
  answer_len(): number;
  merge_union(base: number, baseLength: number, ours: number, oursLength: number, theirs: number, theirsLength: number): number;
  is_union(path: number, pathLength: number, files: number, filesLength: number): number;
  diff_hunks(a: number, aLength: number, b: number, bLength: number): number;
  diff_unset(path: number, pathLength: number, files: number, filesLength: number): number;
  rename_pairs(input: number, inputLength: number): number;
};

/// One side of what may be a file that moved: its path, mode, what names its content, whether its
/// attributes say it is not diffed, and its bytes.
export type Moved = { path: string; mode: number; content: string; binary: boolean; bytes: Uint8Array };

export type Merger = {
  /// Both sides' lines where they changed the same ones, ours first.
  mergeUnion(base: Uint8Array, ours: Uint8Array, theirs: Uint8Array): Uint8Array;
  /// Whether `.gitattributes` gives `path` the union merge: `files` maps each directory that
  /// has one (`""` for the top) to its content.
  isUnion(path: string, files: Map<string, Uint8Array>): boolean;
  /// The hunks of a unified diff from `a` to `b`, as `git diff` writes them after `+++`.
  hunks(a: Uint8Array, b: Uint8Array): Uint8Array;
  /// Whether `.gitattributes` says `path`'s changes are not shown as lines (`-diff`, `binary`),
  /// by the same files as `isUnion`.
  diffUnset(path: string, files: Map<string, Uint8Array>): boolean;
  /// Which files removed and which added are one file moved, as Git pairs them: each pair the
  /// index of the removed one, of the added one, and how alike they are, of 60,000.
  renamePairs(removed: Moved[], added: Moved[]): [number, number, number][];
};

const encoder = new TextEncoder();

/// The most lines the server merges by union for one push: each path's largest side, once for
/// each commit of the chain that changes it. A merge costs more than its lines (twenty-third
/// round: four files of 131,000 lines, changed every second and third line, took 10 s, and the
/// repository waited); 32,768 of them took 116 ms in node 22's WebAssembly on a 4-core Linux VM.
/// More is the writer's to merge, by a sync, as a file too large is.
export const MERGE_PUSH_LINES = 32_768;

type Planned = { base: string | null; theirs: string; chain: (string | null)[] };

/// How often a path is merged: once for each commit of the chain that changes it. One that does
/// not (`null`) merges nothing (round 28: a path changed in one of 90 commits counted 90 times).
const merges = (p: Planned) => p.chain.reduce((n, id) => n + (id === null ? 0 : 1), 0);

/// How many lines a union merge of these paths goes over, as `MERGE_PUSH_LINES` counts them.
export function mergeLines(paths: Planned[], of: (id: string) => Uint8Array): number {
  const lines = (id: string | null) => {
    if (id === null) return 0;
    let n = 1;
    for (const byte of of(id)) if (byte === 10) n++;
    return n;
  };
  return paths.reduce((n, p) => n + merges(p) * Math.max(...[p.base, p.theirs, ...p.chain].map(lines)), 0);
}

/// And how many bytes, each content as large as `size` says (unpacked): each path's largest side,
/// once for each commit that changes it.
export function mergeBytes(paths: Planned[], size: Map<string, number>): number {
  const bytes = (id: string | null) => (id === null ? 0 : (size.get(id) ?? 0));
  return paths.reduce((n, p) => n + merges(p) * Math.max(...[p.base, p.theirs, ...p.chain].map(bytes)), 0);
}

/// Frames: each a little-endian u32 length and then its bytes.
function framed(frames: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(frames.reduce((n, f) => n + 4 + f.length, 0));
  let at = 0;
  for (const frame of frames) {
    new DataView(out.buffer).setUint32(at, frame.length, true);
    out.set(frame, at + 4);
    at += 4 + frame.length;
  }
  return out;
}

export function merging(module: WebAssembly.Module): Merger {
  const wasm = new WebAssembly.Instance(module).exports as unknown as Compiled;
  // Memory grows as the merge allocates: a view is taken afresh each time it is used.
  const into = (bytes: Uint8Array): [number, number] => {
    const at = wasm.alloc(bytes.length);
    new Uint8Array(wasm.memory.buffer, at, bytes.length).set(bytes);
    return [at, bytes.length];
  };
  const answer = () => new Uint8Array(wasm.memory.buffer, wasm.answer(), wasm.answer_len()).slice();
  // A call of two inputs: what it returns.
  const two = (a: Uint8Array, b: Uint8Array, run: (a: number, aLength: number, b: number, bLength: number) => number) => {
    const args = [into(a), into(b)];
    try {
      return run(...(args.flat() as [number, number, number, number]));
    } finally {
      for (const [at, length] of args) wasm.dealloc(at, length);
    }
  };
  // A question of a path's attributes: each directory's file framed, the directory and then it.
  const asked = (run: (p: number, pLength: number, f: number, fLength: number) => number, path: string, files: Map<string, Uint8Array>) => {
    const frames: Uint8Array[] = [];
    for (const [dir, bytes] of files) frames.push(encoder.encode(dir), bytes);
    const said = two(encoder.encode(path), framed(frames), run);
    if (said === 2) throw new Error("the attribute files were not framed");
    return said === 1;
  };
  return {
    hunks: (a, b) => (two(a, b, wasm.diff_hunks), answer()),
    mergeUnion(base, ours, theirs) {
      const args = [into(base), into(ours), into(theirs)];
      try {
        wasm.merge_union(...(args.flat() as [number, number, number, number, number, number]));
        return answer();
      } finally {
        for (const [at, length] of args) wasm.dealloc(at, length);
      }
    },
    isUnion: (path, files) => asked(wasm.is_union, path, files),
    diffUnset: (path, files) => asked(wasm.diff_unset, path, files),
    renamePairs(removed, added) {
      const count = new Uint8Array(8);
      new DataView(count.buffer).setUint32(0, removed.length, true);
      new DataView(count.buffer).setUint32(4, added.length, true);
      const frames: Uint8Array[] = [count];
      for (const m of [...removed, ...added]) {
        const mode = new Uint8Array(4);
        new DataView(mode.buffer).setUint32(0, m.mode, true);
        frames.push(encoder.encode(m.path), mode, encoder.encode(m.content), Uint8Array.of(m.binary ? 1 : 0), m.bytes);
      }
      const [at, length] = into(framed(frames));
      try {
        const n = wasm.rename_pairs(at, length) >>> 0;
        if (n === 0xffffffff) throw new Error("the files to pair were not framed");
        const out = answer();
        const view = new DataView(out.buffer);
        return Array.from({ length: n }, (_, i) => [view.getUint32(i * 12, true), view.getUint32(i * 12 + 4, true), view.getUint32(i * 12 + 8, true)] as [number, number, number]);
      } finally {
        wasm.dealloc(at, length);
      }
    },
  };
}
