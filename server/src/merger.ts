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
};

export type Merger = {
  /// Both sides' lines where they changed the same ones, ours first.
  mergeUnion(base: Uint8Array, ours: Uint8Array, theirs: Uint8Array): Uint8Array;
  /// Whether `.gitattributes` gives `path` the union merge: `files` maps each directory that
  /// has one (`""` for the top) to its content.
  isUnion(path: string, files: Map<string, Uint8Array>): boolean;
  /// The hunks of a unified diff from `a` to `b`, as `git diff` writes them after `+++`.
  hunks(a: Uint8Array, b: Uint8Array): Uint8Array;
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

export function merging(module: WebAssembly.Module): Merger {
  const wasm = new WebAssembly.Instance(module).exports as unknown as Compiled;
  // Memory grows as the merge allocates: a view is taken afresh each time it is used.
  const into = (bytes: Uint8Array): [number, number] => {
    const at = wasm.alloc(bytes.length);
    new Uint8Array(wasm.memory.buffer, at, bytes.length).set(bytes);
    return [at, bytes.length];
  };
  const answer = () => new Uint8Array(wasm.memory.buffer, wasm.answer(), wasm.answer_len()).slice();
  const two = (a: Uint8Array, b: Uint8Array, run: (a: number, aLength: number, b: number, bLength: number) => number) => {
    const args = [into(a), into(b)];
    try {
      run(...(args.flat() as [number, number, number, number]));
      return answer();
    } finally {
      for (const [at, length] of args) wasm.dealloc(at, length);
    }
  };
  return {
    hunks: (a, b) => two(a, b, wasm.diff_hunks),
    mergeUnion(base, ours, theirs) {
      const args = [into(base), into(ours), into(theirs)];
      try {
        wasm.merge_union(...(args.flat() as [number, number, number, number, number, number]));
        return answer();
      } finally {
        for (const [at, length] of args) wasm.dealloc(at, length);
      }
    },
    isUnion(path, files) {
      const frames: Uint8Array[] = [];
      for (const [dir, bytes] of files) frames.push(encoder.encode(dir), bytes);
      const length = frames.reduce((n, f) => n + 4 + f.length, 0);
      const framed = new Uint8Array(length);
      let at = 0;
      for (const frame of frames) {
        new DataView(framed.buffer).setUint32(at, frame.length, true);
        framed.set(frame, at + 4);
        at += 4 + frame.length;
      }
      const args = [into(encoder.encode(path)), into(framed)];
      try {
        const said = wasm.is_union(...(args.flat() as [number, number, number, number]));
        if (said === 2) throw new Error("the attribute files were not framed");
        return said === 1;
      } finally {
        for (const [at2, length2] of args) wasm.dealloc(at2, length2);
      }
    },
  };
}
