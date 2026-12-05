// The compiled decoder against Node's own zstd: what one makes the other reads, and nothing
// is read as what it is not.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { constants, zstdCompressSync } from "node:zlib";
import { PACKED_MAX, asKept, unpacking } from "../src/unpack.ts";

const Module = WebAssembly.Module as unknown as new (bytes: Uint8Array) => WebAssembly.Module;
const unpack = unpacking(new Module(readFileSync(join(import.meta.dirname, "../src/unpacker.wasm"))));
/// Compared as bytes and said as a yes or a no: a megabyte that differs is not for printing.
const same = (got: Uint8Array | null, wanted: Uint8Array | null) =>
  assert.ok(got === null || wanted === null ? got === wanted : Buffer.from(got).equals(wanted), `${got === null ? "nothing" : `${got.length} bytes`}, where ${wanted === null ? "nothing" : `${wanted.length} bytes`} was to come`);
const zstd = (bytes: Uint8Array, params: Record<number, number> = {}) => new Uint8Array(zstdCompressSync(bytes, { params }));

test("a frame is read as the content it holds", () => {
  let state = 7;
  const noise = Uint8Array.from({ length: 300_000 }, () => (state = (state * 1103515245 + 12345) >>> 0) >>> 24);
  const text = new TextEncoder().encode(Array.from({ length: 50_000 }, (_, i) => `line ${i % 211}\n`).join(""));
  for (const bytes of [new Uint8Array(), Uint8Array.of(1), text, noise, new Uint8Array(PACKED_MAX)]) {
    for (const level of [1, 3, 19]) {
      const packed = zstd(bytes, { [constants.ZSTD_c_compressionLevel]: level });
      same(unpack(packed, bytes.length), bytes);
      same(unpack(packed, bytes.length + 1), null);
      if (bytes.length > 0) same(unpack(packed, bytes.length - 1), null);
      same(unpack(packed.subarray(0, packed.length - 1), bytes.length), null);
      same(unpack(Uint8Array.of(...packed, 0), bytes.length), null);
    }
  }
});

test("a frame is held to what was said of it before it is read", () => {
  const large = new Uint8Array(64 << 20);
  // It says how large it is: refused on that word alone.
  same(unpack(zstd(large), 1000), null);
  // It says nothing: refused once it has given more than was said.
  const silent = zstd(large, { [constants.ZSTD_c_contentSizeFlag]: 0 });
  assert.ok(silent.length < 64 << 10);
  same(unpack(silent, 1000), null);
  same(unpack(silent, PACKED_MAX), null);
  // More than a content sent compressed may be.
  same(unpack(silent, 64 << 20), null);
  // A window of 128 MB is memory asked for before a byte is given: a frame of nothing at all
  // that says so (the magic number, no size, the window, one last block of no bytes).
  const window = (log: number) => Uint8Array.of(0x28, 0xb5, 0x2f, 0xfd, 0x00, (log - 10) << 3, 0x01, 0x00, 0x00);
  same(unpack(window(20), 0), new Uint8Array());
  same(unpack(window(24), 0), new Uint8Array());
  same(unpack(window(25), 0), null);
  same(unpack(window(27), 0), null);
  // One that needs a dictionary nobody has.
  same(unpack(Uint8Array.of(0x28, 0xb5, 0x2f, 0xfd, 0x01, 0x50, 0x07, 0x01, 0x00, 0x00), 0), null);
  same(unpack(new TextEncoder().encode("not a frame"), 11), null);
  same(unpack(new Uint8Array(), 0), null);
  // And it still reads what it should, after all that.
  same(unpack(zstd(Uint8Array.of(1, 2, 3)), 3), Uint8Array.of(1, 2, 3));
});

test("a frame kept with a checksum is read, and handed on, without it", () => {
  // Frames came in with a checksum of their content before such a frame was refused on arrival
  // (round 15); one may be in a bucket. What it holds was named when it came, so the checksum
  // says nothing the name does not: it is left off, right or wrong, and the frame is read as
  // one without it, here and by a client handed it.
  const bytes = new TextEncoder().encode("a content kept before checksums were refused\n".repeat(50));
  const checked = zstd(bytes, { [constants.ZSTD_c_checksumFlag]: 1 });
  assert.ok((checked[4]! & 0x04) !== 0, "the frame carries a checksum");
  same(unpack(checked, bytes.length), null);
  const kept = asKept(checked);
  assert.equal(kept[4]! & 0x04, 0);
  assert.equal(kept.length, checked.length - 4);
  same(unpack(kept, bytes.length), bytes);
  // One whose checksum is wrong holds the same content.
  const wrong = Uint8Array.from(checked);
  wrong[wrong.length - 1]! ^= 0xff;
  same(unpack(asKept(wrong), bytes.length), bytes);
  // A frame without one is kept as it is, and so are bytes that are no frame.
  const plain = zstd(bytes);
  assert.equal(asKept(plain), plain);
  const other = new TextEncoder().encode("not a frame");
  assert.equal(asKept(other), other);
});

test("as fast as it has to be", () => {
  const text = new TextEncoder().encode(Array.from({ length: 200_000 }, (_, i) => `  let value_${i % 977} = compute(${i});\n`).join(""));
  const packed = zstd(text.subarray(0, 1 << 20));
  const started = performance.now();
  for (let i = 0; i < 100; i++) unpack(packed, 1 << 20);
  const perSecond = (100 * (1 << 20)) / ((performance.now() - started) / 1000) / 1e6;
  console.log(`unpacks ${perSecond.toFixed(0)} MB a second (${packed.length} bytes to a megabyte)`);
  assert.ok(perSecond > 50, `${perSecond} MB/s`);
});
