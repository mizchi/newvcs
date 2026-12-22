// A pack Git sends, read in the Worker (`docs/artifacts.md`, "Following Git's writes"): gitoxide's
// decoding of pack data (`gix-pack`), compiled to WebAssembly (`packreader/`, rebuilt by
// `pnpm run build:packreader`). Each object comes out as Git has it, deltas of both kinds made,
// named by the SHA-1 of what it is; a pack is held to its checksum, and each object to the size it
// may be before it is unpacked.
//
// The objects come one at a time, so that what is held is the pack, one object, and the objects
// the deltas still to come stand on (16 MiB of them at most). A pack can be refused after objects of
// it came out: nothing is taken from one until it is read to its end.

type Compiled = {
  memory: WebAssembly.Memory;
  alloc(length: number): number;
  answer(): number;
  answer_len(): number;
  open(at: number, length: number, object: number, unpacked: number, objects: number, chain: number): number;
  next(): number;
  unpacked(): number;
};

export type GitKind = "commit" | "tree" | "blob" | "tag";

/// One object of a pack: its kind, its SHA-1 as hex, and its bytes.
export type GitObject = { kind: GitKind; id: string; bytes: Uint8Array };

/// What a pack may be and hold.
export type PackLimits = {
  /// Each object, unpacked; a delta by the size it says it makes, before it is made.
  object: number;
  /// What all of it unpacks to: each object and each delta inflated, and each object a delta makes.
  unpacked: number;
  /// How many objects it has.
  objects: number;
  /// What making one delta may take: its chain's largest object twice, and the chain's deltas.
  chain: number;
};

/// A content of a push is 16 MiB at most, unpacked (`PACKED_MAX`, `unpack.ts`); so is an object.
/// A pack holds 256 MiB of objects at most, which node 22's WebAssembly reads in about two seconds
/// on a 4-core Linux VM, and 200,000 of them, each known by its id and where it is while the pack
/// is read: some 15 MB. Making a delta takes 48 MiB at most: twice the largest object, and 16 MiB
/// of the chain's deltas.
export const PACK_LIMITS: PackLimits = { object: 16 << 20, unpacked: 256 << 20, objects: 200_000, chain: 48 << 20 };

/// What is wrong with a pack: it is not taken.
export class PackRefusal extends Error {}

const KINDS: Record<number, GitKind> = { 1: "commit", 2: "tree", 3: "blob", 4: "tag" };
const decoder = new TextDecoder();

/// A reader of packs. Each pack is read in an instance of its own, whose memory goes with it.
/// The generator returns, once the pack is read whole, how many bytes it unpacked.
export function reading(module: WebAssembly.Module): (pack: Uint8Array, limits?: Partial<PackLimits>) => Generator<GitObject, number> {
  return function* (pack, limits = {}) {
    for (const [name, value] of Object.entries(limits) as [keyof PackLimits, number][]) {
      // A limit reaches the reader as an integer of its own width: -1 would be the largest there is.
      if (!Number.isSafeInteger(value) || value < 0 || value > PACK_LIMITS[name]) {
        throw new RangeError(`a pack's ${name} limit is a whole number of 0 to ${PACK_LIMITS[name]}, not ${value}`);
      }
    }
    const { object, unpacked, objects, chain } = { ...PACK_LIMITS, ...limits };
    const wasm = new WebAssembly.Instance(module).exports as unknown as Compiled;
    const answer = () => new Uint8Array(wasm.memory.buffer, wasm.answer(), wasm.answer_len());
    const at = wasm.alloc(pack.length);
    new Uint8Array(wasm.memory.buffer, at, pack.length).set(pack);
    if (wasm.open(at, pack.length, object, unpacked, objects, chain) !== 0) throw new PackRefusal(decoder.decode(answer()));
    for (;;) {
      const said = wasm.next();
      if (said === 0) return wasm.unpacked();
      const bytes = answer();
      if (said < 0) throw new PackRefusal(decoder.decode(bytes));
      let id = "";
      for (let i = 1; i < 21; i++) id += bytes[i]!.toString(16).padStart(2, "0");
      yield { kind: KINDS[bytes[0]!]!, id, bytes: bytes.slice(21) };
    }
  };
}
