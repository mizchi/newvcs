// Contents a client sends compressed, against a running server
// (`pnpm dev`, then `NV_SERVER=http://localhost:PORT node test/packed.ts`).
//
// mizchi/newvcs#30: the server kept every content as it is, which for 300 commits of oxc is
// 207 MB where the same contents compressed one by one are 33 MB. A client may now send a
// content as a zstd frame (`?z=1`). The server keeps the frame as it came, and reads it only
// to work out the content's name, which is still never taken on anyone's word.

import assert from "node:assert/strict";
import { zstdCompressSync, zstdDecompressSync, constants } from "node:zlib";
import { blobIdOf, encode, hex, type Commit } from "../src/commit.ts";
import "./key.ts";

const server = process.env.NV_SERVER ?? "http://localhost:8799";
const stamp = Date.now();
const text = (s: string) => new TextEncoder().encode(s);
const u32 = (n: number) => new Uint8Array(new Uint32Array([n]).buffer);
const cat = (...parts: Uint8Array[]) => {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
};
const frame = (...parts: Uint8Array[]) => cat(...parts.flatMap((p) => [u32(p.length), p]));
const frames = (bytes: Uint8Array) => {
  const out: Uint8Array[] = [];
  for (let at = 0; at < bytes.length; ) {
    const length = new DataView(bytes.buffer, bytes.byteOffset + at, 4).getUint32(0, true);
    out.push(bytes.subarray(at + 4, at + 4 + length));
    at += 4 + length;
  }
  return out;
};
const rest = text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nm\n");
const commit = (parent: Uint8Array | null, files: [string, Uint8Array][]) =>
  encode({ parents: parent ? [parent] : [], rest, changes: files.map(([path, bytes]) => ({ path: text(path), entry: { mode: 0o100644, id: blobIdOf(bytes) } })) } satisfies Commit);
/// A content as it is, and as a zstd frame said to hold `raw` bytes.
const asIs = (bytes: Uint8Array) => cat(Uint8Array.of(0), bytes);
const zstd = (bytes: Uint8Array) => new Uint8Array(zstdCompressSync(bytes));
const packedAs = (frameBytes: Uint8Array, raw: number) => cat(Uint8Array.of(1), u32(raw), frameBytes);
const packed = (bytes: Uint8Array) => packedAs(zstd(bytes), bytes.length);
const push = (repo: string, body: Uint8Array, more = "") => fetch(`${server}/${repo}/push/main?z=1${more}`, { method: "POST", body });
/// Compared as bytes and said as a yes or a no: a megabyte that differs is not for printing.
const same = (got: Uint8Array | undefined, wanted: Uint8Array, what = "") =>
  assert.ok(got !== undefined && Buffer.from(got).equals(wanted), `${what}: ${got?.length} bytes, where ${wanted.length} were to come`);
const said = async (response: Response) => ((await response.json()) as { error?: string }).error ?? "";
const storage = async (repo: string) => (await (await fetch(`${server}/${repo}/storage/now`)).json()) as { contents: number; bytes: number; raw: number };

const source = text(Array.from({ length: 4000 }, (_, i) => `  line ${i % 97} of a source file, as source files are\n`).join(""));
const small = text("x\n");
const nothing = new Uint8Array();

// ------------------------------------------------------- sent compressed, kept compressed
{
  const repo = `t/packed-${stamp}`;
  const files: [string, Uint8Array][] = [["src/a.rs", source], ["small.txt", small], ["empty", nothing]];
  const pushed = await push(repo, frame(commit(null, files), packed(source), asIs(small), asIs(nothing)));
  assert.equal(pushed.status, 200, await pushed.clone().text());
  // What the bucket holds of it is the frame, and what it is unpacked is known.
  const held = await storage(repo);
  assert.equal(held.contents, 3);
  assert.equal(held.raw, source.length + small.length);
  assert.equal(held.bytes, zstd(source).length + small.length);
  assert.ok(held.bytes * 10 < held.raw, `${held.bytes} of ${held.raw}`);
  // Asked for one by one, each is what it is.
  for (const [, bytes] of files) {
    const got = await fetch(`${server}/${repo}/objects/${hex(blobIdOf(bytes))}`);
    same(new Uint8Array(await got.arrayBuffer()), bytes, "one by one");
  }
  // Asked for together by a client that says nothing of compression: as they are.
  const ids = files.map(([, bytes]) => hex(blobIdOf(bytes)));
  const plain = frames(new Uint8Array(await (await fetch(`${server}/${repo}/fetch/objects`, { method: "POST", body: ids.join("\n") + "\n" })).arrayBuffer()));
  assert.deepEqual(JSON.parse(new TextDecoder().decode(plain[0])), { direct: [] });
  const byId = new Map<string, Uint8Array>();
  for (let i = 1; i < plain.length; i += 2) byId.set(hex(plain[i]!), plain[i + 1]!);
  for (const [, bytes] of files) same(byId.get(hex(blobIdOf(bytes))), bytes, "together");
  // By one that takes them compressed: the frame as it was sent, and how large it unpacks, after
  // the id; a content kept as it is has its id alone before it.
  const taken = frames(new Uint8Array(await (await fetch(`${server}/${repo}/fetch/objects?z=1`, { method: "POST", body: ids.join("\n") + "\n" })).arrayBuffer()));
  assert.deepEqual(JSON.parse(new TextDecoder().decode(taken[0])), { direct: [], z: true });
  let compressed = 0;
  for (let i = 1; i < taken.length; i += 2) {
    const [name, bytes] = [taken[i]!, taken[i + 1]!];
    const id = hex(name.subarray(0, 32));
    const wanted = files.find(([, b]) => hex(blobIdOf(b)) === id)![1];
    if (name.length === 36) {
      compressed += 1;
      assert.equal(new DataView(name.buffer, name.byteOffset + 32, 4).getUint32(0, true), wanted.length);
      same(bytes, zstd(source), "the frame as it was sent");
      same(new Uint8Array(zstdDecompressSync(bytes)), wanted, "unpacked");
    } else {
      assert.equal(name.length, 32);
      same(bytes, wanted, "as it is");
    }
  }
  assert.equal(compressed, 1);
  // A second push that names the same contents sends nothing of them, and one that sends the
  // same content the other way round changes nothing of how it is kept.
  const again = await push(repo, frame(commit(blobIdOf(nothing), [["b.rs", source]]), asIs(source)));
  assert.notEqual(again.status, 200, "a parent that is no commit");
  assert.deepEqual(await storage(repo), held);
}

// ------------------------------------------------------------ nothing is taken on its word
{
  const repo = `t/packed-refused-${stamp}`;
  const one = (content: Uint8Array) => frame(commit(null, [["a.txt", source]]), content);
  const frameOf = zstd(source);
  // A megabyte of zeros four times over, as a frame made in pieces: it says nothing of its size.
  const bomb = new Uint8Array(zstdCompressSync(new Uint8Array(64 << 20), { params: { [constants.ZSTD_c_contentSizeFlag]: 0 } }));
  assert.ok(bomb.length < 64 << 10, `a bomb of ${bomb.length} bytes`);
  const cases: [string, Uint8Array, RegExp][] = [
    ["said to be a byte longer", packedAs(frameOf, source.length + 1), /compressed/],
    ["said to be a byte shorter", packedAs(frameOf, source.length - 1), /compressed/],
    ["cut short", packedAs(frameOf.subarray(0, frameOf.length - 1), source.length), /compressed/],
    ["with a byte after it", packedAs(cat(frameOf, Uint8Array.of(0)), source.length), /compressed/],
    ["no frame at all", packedAs(text("not a frame"), source.length), /compressed/],
    ["another content than the commit names", packed(text("something else\n")), /no commit of the push names/],
    ["64 MB said to be as large as the file", packedAs(bomb, source.length), /compressed/],
    ["64 MB said to be 64 MB", packedAs(bomb, 64 << 20), /16 MB/],
    ["a way of sending nobody speaks", cat(Uint8Array.of(2), source), /as it is \(0\) or as a zstd frame \(1\)/],
    ["nothing where the way is said", new Uint8Array(), /as it is \(0\) or as a zstd frame \(1\)/],
    ["a frame with no size before it", cat(Uint8Array.of(1), u32(5).subarray(0, 3)), /compressed/],
  ];
  for (const [what, content, why] of cases) {
    const refused = await push(repo, one(content));
    assert.equal(refused.status, 400, `${what}: ${await refused.clone().text()}`);
    assert.match(await said(refused), why, what);
  }
  // And nothing of any of it is the repository's.
  assert.equal((await fetch(`${server}/${repo}/refs/main`)).status, 404);
  assert.equal((await storage(repo)).contents, 0);
  // Without `z`, a content is what its frame holds, as before: the same bytes are another content.
  const old = await fetch(`${server}/${repo}/push/main`, { method: "POST", body: one(packed(source)) });
  assert.equal(old.status, 400);
  assert.match(await said(old), /no commit of the push names/);
  const plain = await fetch(`${server}/${repo}/push/main`, { method: "POST", body: one(source) });
  assert.equal(plain.status, 200, await plain.clone().text());
  assert.deepEqual([(await storage(repo)).bytes, (await storage(repo)).raw], [source.length, source.length]);
}

// ------------------------------------------------------ what a push unpacks in all is bounded
// Each content is 16 MB at most unpacked, and a push of many was bounded by nothing but its body
// (seventeenth round: a few kilobytes made a gigabyte). It unpacks at most 16 MB more than 32
// times what it sent; a client sends what is past that by itself.
{
  const repo = `t/packed-bounded-${stamp}`;
  const zeros = (last: number) => {
    const bytes = new Uint8Array((16 << 20) - 1);
    bytes[bytes.length - 1] = last;
    return bytes;
  };
  const files: [string, Uint8Array][] = [1, 2, 3, 4].map((n) => [`zeros-${n}`, zeros(n)]);
  const body = frame(commit(null, files), ...files.map(([, bytes]) => packed(bytes)));
  assert.ok(body.length < 64 << 10, `a push of ${body.length} bytes`);
  const refused = await push(repo, body);
  assert.equal(refused.status, 413, await refused.clone().text());
  assert.match(await said(refused), /unpacks/);
  assert.equal((await fetch(`${server}/${repo}/refs/main`)).status, 404);
  assert.equal((await storage(repo)).contents, 0);
  // One of them is within the bound, however small it was sent.
  const one = await push(repo, frame(commit(null, files.slice(0, 1)), packed(files[0]![1])));
  assert.equal(one.status, 200, await one.clone().text());
}

console.log("ok");
