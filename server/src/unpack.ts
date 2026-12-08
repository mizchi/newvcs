// A zstd frame a client sent, to the content it holds (`unpacker/`, a decoder compiled to
// WebAssembly: libzstd, the client's own decoder, 131 KB as `unpacker.wasm`, rebuilt by `pnpm run build:unpacker`).
//
// The server never compresses anything. It reads a frame to work out the name of what is in it,
// to merge it, and to hand it as it is to a client that does not take frames.

type Compiled = {
  memory: WebAssembly.Memory;
  alloc(length: number): number;
  dealloc(at: number, length: number): void;
  answer(): number;
  unpack(at: number, length: number, raw: number): number;
};

/// The most a content sent compressed may be, unpacked. A client compresses what goes into a
/// push, which is what is under a megabyte; the bound is what one content may cost the server
/// in memory, whoever sends it.
export const PACKED_MAX = 16 << 20;

/// The content of the one frame `packed`, which is exactly `raw` bytes; or `null` for anything
/// else: no frame, a frame of more or of less, bytes after it, a frame that asks for more than
/// 16 MB of memory before it gives anything.
export type Unpack = (packed: Uint8Array, raw: number) => Uint8Array | null;

/// A frame as the bucket holds it, as it is read and handed on: without a checksum of its content.
/// Before round 15 a frame that carried one was taken without the checksum being read, and one
/// that was wrong was handed to clients that refuse it. The content was named when it came, from
/// what the frame holds, so the checksum adds nothing: the flag is cleared and its four bytes at
/// the end are left off, and the frame is the same frame without it. Anything else is as it is.
export function asKept(stored: Uint8Array): Uint8Array {
  const magic = stored.length >= 9 && stored[0] === 0x28 && stored[1] === 0xb5 && stored[2] === 0x2f && stored[3] === 0xfd;
  if (!magic || (stored[4]! & 0x04) === 0) return stored;
  const kept = stored.slice(0, stored.length - 4);
  kept[4] = kept[4]! & ~0x04;
  return kept;
}

export function unpacking(module: WebAssembly.Module): Unpack {
  const wasm = new WebAssembly.Instance(module).exports as unknown as Compiled;
  return (packed, raw) => {
    if (!Number.isInteger(raw) || raw < 0 || raw > PACKED_MAX) return null;
    const at = wasm.alloc(packed.length);
    try {
      // Memory grows as the decoder allocates: a view is taken afresh each time it is used.
      new Uint8Array(wasm.memory.buffer, at, packed.length).set(packed);
      if (wasm.unpack(at, packed.length, raw) !== 1) return null;
      return new Uint8Array(wasm.memory.buffer, wasm.answer(), raw).slice();
    } finally {
      wasm.dealloc(at, packed.length);
    }
  };
}
