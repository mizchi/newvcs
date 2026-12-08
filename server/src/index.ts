// Routes to the repository's Durable Object:
//
//   POST /<owner>/<repo>/push/<ref>?after=N&commits=M[&stated=1][&z=1][&inline=B[&under=P...]]
//                                     body: frames, M commits (one if not said) each on the one
//                                     before, then, with `stated`, what the pusher says of the
//                                     paths it changes that merge by union (JSON, `Attested`),
//                                     then the file contents they name. With `z`, each content
//                                     is a byte that says how it is sent and then the content:
//                                     as it is (0), or as a zstd frame after a u32 of how many
//                                     bytes the frame holds (1), which is how it is kept
//                                     -> PushResult, with the commits since N if asked. A push
//                                        that clashes only on such paths is merged here, as
//                                        `nv sync` would merge it, and lands; the answer names them.
//                                        With `inline`, a push that lands is answered as `since` is,
//                                        less the contents the push sent
//   GET  /<owner>/<repo>/since/<ref>?after=N[&inline=B[&under=P...]]
//                                     -> { tip, seq, since: the commits after N } | 404: 16 MiB
//                                        of them at most, and then tip and seq are where the ref
//                                        was at the last of them (`asFarAsHanded`). With
//                                        `inline`, frames: that answer with `z: true`, and then up
//                                        to B bytes (4 MiB at most) of the contents its commits
//                                        name, as `fetch/objects?z=1` hands them over: the last
//                                        version of each path first, then those between;
//                                        and `direct`: the large ones, each fetched by itself.
//                                        With `under=<path in hex>`, named once for each directory a
//                                        client that sees part of the tree sees, only the contents
//                                        of paths there and below (and so for a push's answer)
//   POST /<owner>/<repo>/locate/<ref>         body: commit ids, 32 bytes each, newest first (4,096 at most)
//                                     -> the first one the ref's history holds, and its position | 404
//   GET  /<owner>/<repo>/refs/<ref>           -> { tip, seq } | 404
//   GET  /<owner>/<repo>/log/<ref>?after=N    -> ids of the commits since
//   GET  /<owner>/<repo>/divergent/<ref>      -> pushes kept aside
//   GET  /<owner>/<repo>/commits/<id>         -> the encoded commit
//
// Every request bears a key (`Authorization: Bearer <key>`). The server's own, the secret
// `NV_ADMIN`, may do anything in every repository; a key of a repository may read it, or read it
// and write to it. A server given no `NV_ADMIN` takes nothing at all. Keys are made here, said
// once, and kept as their hash:
//
//   POST   /<owner>/<repo>/keys/<label>?may=read|write   -> { label, may, hash, key }   (NV_ADMIN only)
//          ...&hash=<the hash of a key>                  -> { label, may, hash }: a key someone has, for this repository too
//   DELETE /<owner>/<repo>/keys/<label>                  -> 204 | 404             (NV_ADMIN only)
//   GET    /<owner>/<repo>/keys/all                      -> [{ label, may, hash, made }] (NV_ADMIN only)
//
// Reading is `since`, `locate`, `refs`, `log`, `divergent`, `commits`, `fetch`, `storage` and a
// GET of `objects`; writing is `push`, `adopt` and a PUT of `objects`. `adopt?from=` takes
// contents over from another repository: the key has to read that one too.
//
// and to the bucket of file contents, which needs no agreement at all:
//
//   PUT  /<owner>/<repo>/objects/<id>         body: the file's bytes -> 204, or 400 if they do not hash to <id>
//   GET  /<owner>/<repo>/objects/<id>         -> the bytes | 404
//   POST /<owner>/<repo>/fetch/objects[?z=1]  body: ids in hex, one per line (4,096 at most)
//                                     -> frames: { direct: ids to GET one by one }, then id and bytes in turn.
//                                        With `z` the head says `z: true`, and a content kept as a zstd
//                                        frame comes as that frame, after its id and a u32 of how many
//                                        bytes it holds
//   POST /<owner>/<repo>/adopt/trees?from=/<owner>/<repo>
//                                     body: frames, tree objects: a directory and those below it
//                                     -> { adopted, missing }: the files below taken over from the
//                                        repository `from`, and the ids of those still to be sent
//   POST /<owner>/<repo>/fetch/trees  body: ids of directories (4,096 at most) -> frames: they and every directory below
//   GET  /<owner>/<repo>/storage/now          -> how many contents the repository has, in how many objects
//
// A frame is a little-endian u32 length and that many bytes. One push is one
// request: contents first into the bucket, then the commit to the object
// that orders the ref, so a ref never names contents the bucket lacks.
//
// The bucket has two kinds of object, both named by what is in them and so
// written once and never changed:
//
//   packs/<hash>    the contents that came with one push, end to end, each as it
//                   came: as it is, or as the zstd frame its writer made of it. A push
//                   of two hundred files is one write to the bucket, not two
//                   hundred; where each file is in the pack is a row in the
//                   repository's own table.
//   objects/<id>    one content by itself: what a writer chose to send
//                   outside a push because it is large. It is streamed into
//                   the bucket and hashed on the way, never held whole.
//
// Names are not per repository, so the same content is stored once for all
// of them. What a repository may read is what its table says it was given:
// knowing an id is not having the content.

import { decode, encode, hex, idOf, linkOk, MAX_PATH, MODE_LINK, nameText, refOk, unhex } from "./commit.ts";
import { asFarAsHanded, pagesOf, wholeIn } from "./steps.ts";
import { BodyRefused, type Bounds, guarded, readBody, saidLength, TAKEN_BACK, takenBack } from "./body.ts";
import { blobHasher, blobId, hash, objectId } from "./hash.ts";
import { MERGE_PUSH_LINES, mergeBytes, mergeLines, merging } from "./merger.ts";
import compiledMerger from "./merger.wasm";
import { type Attested, enough, type Landed, Repo, type Placed, type Stated, type Step } from "./repo.ts";
import { PACKED_MAX, asKept, unpacking } from "./unpack.ts";
import compiledUnpacker from "./unpacker.wasm";
import { decodeTree, KIND_TREE, MAX_FILES, MODE_DIR, MODE_GITLINK } from "./tree.ts";
import { contentSaid, dotfile } from "./fsck.ts";


export { Repo };

const json = (value: unknown, status = 200) => Response.json(value, { status });

/// What the server takes of a request's body, other than an object's (`docs/server.md`, "Limits"):
/// a push, a list of ids, directories handed over. It is held whole in memory, and a push's
/// contents are copied once more into the pack that goes to the bucket.
const BODY: Bounds = { max: 32 << 20, idleMs: 20_000, baseMs: 30_000, bytesPerSecond: 256 << 10 };

/// And of one content sent by itself, which is streamed into the bucket and never held: at most
/// what the bucket takes in one write.
const OBJECT: Bounds = { ...BODY, max: 4 * 1024 ** 3 };

/// What a push may unpack in all, past the bytes it sent: one content of the most a content may
/// be, and 32 times the body. Each content is bounded by itself; this bounds them together, so
/// that the work a push makes the server do is what it sent times a constant (seventeenth round:
/// a few kilobytes of frames made a gigabyte). A client sends what would be past it by itself.
const UNPACK_RATIO = 32;
const unpackBound = (sent: number) => PACKED_MAX + UNPACK_RATIO * sent;

/// How many bytes a push hashes before it lets other requests go first.
const YIELD_EVERY = 1 << 20;

/// The most bytes of contents the answer to `since` hands over, whatever a client asks for: what
/// docs/server.md says it carries.
const INLINE_MAX = 1 << 20;

/// A file this large or larger is never handed over inline, however it came (a client sends one by
/// itself, and one that sent it in a push's body is not taken at its word): it is named to fetch.
const INLINE_FILE_MAX = 1 << 20;

/// How many ids one request that reads may name: `locate`, `fetch/objects` and `fetch/trees`. What
/// such a request asks of the repository is a lookup for each, while every other request of the
/// repository waits (round 28: 400,000 ids, by a key that may only read, held reads of the
/// repository for 10 to 25 s on `cf dev`). The client asks for 4,096 at most at once.
const IDS_MAX = 4096;

/// A list asked of the repository a part at a time, each part a step of its own, between which its
/// other requests go: a read names `IDS_MAX` ids, and a level of the directories below them can be
/// any number.
async function inParts<T>(ids: Uint8Array[], ask: (part: Uint8Array[]) => Promise<T[]>): Promise<T[]> {
  const out: T[] = [];
  for (let at = 0; at < ids.length; at += IDS_MAX) out.push(...(await ask(ids.slice(at, at + IDS_MAX))));
  return out;
}
const treesIn = async (repo: DurableObjectStub<Repo>, ids: Uint8Array[]) => new Set(await inParts(ids, async (part) => [...(await repo.trees(part))]));

/// How many directories a client that sees part of the tree may name for what it sees (`under`),
/// and how long the list may be, in hex. A view of more asks without contents, as before `under`.
const UNDER_MAX = 64;
const UNDER_HEX_MAX = 8192;

function frames(bytes: Uint8Array): Uint8Array[] {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const out: Uint8Array[] = [];
  for (let at = 0; at < bytes.length; ) {
    if (at + 4 > bytes.length) throw new Error("a frame is cut short");
    const length = view.getUint32(at, true);
    if (at + 4 + length > bytes.length) throw new Error("a frame is cut short");
    out.push(bytes.subarray(at + 4, at + 4 + length));
    at += 4 + length;
  }
  return out;
}

function framed(parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + 4 + p.length, 0));
  const view = new DataView(out.buffer);
  let at = 0;
  for (const part of parts) {
    view.setUint32(at, part.length, true);
    out.set(part, at + 4);
    at += 4 + part.length;
  }
  return out;
}

/// Contents end to end as one object for the bucket, and where each begins in it.
function packed(contents: Uint8Array[]): [Uint8Array, number[]] {
  const pack = new Uint8Array(contents.reduce((n, bytes) => n + bytes.length, 0));
  const at: number[] = [];
  let end = 0;
  for (const bytes of contents) {
    at.push(end);
    pack.set(bytes, end);
    end += bytes.length;
  }
  return [pack, at];
}

const steps = (since: Step[]) => since.map((s) => ({ seq: s.seq, id: s.id, bytes: hex(s.bytes) }));

/// How far one answer reads the bucket ahead of what it has handed over, in bytes as kept and in
/// reads at once, and how far apart two contents of one pack may be to come in one read: what it
/// holds of contents at a time is about this and one content unpacked, however many it hands over
/// (round 28: a fetch of contents of 16 MiB, each pushed as a few hundred bytes, unpacked them all
/// and held the whole answer before a byte of it went, 60 MB for each id named).
const READ_AHEAD = 16 << 20;
const READS_AT_ONCE = 8;
const SPAN_MAX = 8 << 20;

/// One read of the bucket: the bytes of a pack from `from` to `to`, and the contents in them.
type Run = { pack: string; from: number; to: number; contents: Placed[] };

/// The reads that bring these contents, those of each pack in the order they are kept in it.
/// Contents kept by themselves (no pack) are not among them: they are fetched each by itself.
function runsOf(found: Placed[]): Run[] {
  const packs = new Map<string, Placed[]>();
  for (const c of found) {
    if (!c.pack) continue;
    const key = hex(c.pack);
    const wanted = packs.get(key);
    if (wanted) wanted.push(c);
    else packs.set(key, [c]);
  }
  const runs: Run[] = [];
  for (const [pack, wanted] of packs) {
    wanted.sort((a, b) => a.at - b.at);
    let run: Run | null = null;
    for (const c of wanted) {
      const end = c.at + c.length;
      if (run && end - run.from <= SPAN_MAX) {
        run.to = Math.max(run.to, end);
        run.contents.push(c);
      } else {
        run = { pack, from: c.at, to: end, contents: [c] };
        runs.push(run);
      }
    }
  }
  return runs;
}

/// Contents kept in packs, read from the bucket a span of a pack at a time, a few reads ahead, and
/// handed on one at a time: as id and bytes in turn. To a client that takes frames (`z`), a
/// content kept as one goes as it is kept, and how many bytes it holds after its id; to any other,
/// as the content it holds, unpacked only when it is its turn to go.
async function* keptContents(env: Env, found: Placed[], z: boolean): AsyncGenerator<Uint8Array> {
  const runs = runsOf(found);
  const reading: { run: Run; bytes: Promise<Uint8Array> }[] = [];
  let next = 0;
  let ahead = 0;
  const read = async (run: Run) => {
    // Nothing to read of empty contents: a range of no bytes is one the bucket refuses (thirteenth round).
    if (run.to === run.from) return new Uint8Array();
    const object = await env.OBJECTS.get(`packs/${run.pack}`, { range: { offset: run.from, length: run.to - run.from } });
    if (!object) throw new Error(`pack ${run.pack} is not in the bucket`);
    return new Uint8Array(await object.arrayBuffer());
  };
  const fill = () => {
    while (next < runs.length && (reading.length === 0 || (reading.length < READS_AT_ONCE && ahead + runs[next]!.to - runs[next]!.from <= READ_AHEAD))) {
      const run = runs[next++]!;
      ahead += run.to - run.from;
      const bytes = read(run);
      // Awaited in its turn; one the answer never gets to (the asker went) is no error of its own.
      bytes.catch(() => {});
      reading.push({ run, bytes });
    }
  };
  fill();
  while (reading.length > 0) {
    const { run, bytes: pending } = reading.shift()!;
    const bytes = await pending;
    ahead -= run.to - run.from;
    fill();
    for (const c of run.contents) {
      const stored = bytes.subarray(c.at - run.from, c.at - run.from + c.length);
      if (c.raw === undefined) {
        yield c.id;
        yield stored;
      } else if (!z) {
        yield c.id;
        yield contentOf(c, stored);
      } else {
        const name = new Uint8Array(36);
        name.set(c.id);
        new DataView(name.buffer).setUint32(32, c.raw, true);
        yield name;
        yield asKept(stored);
      }
    }
  }
}

/// All of `keptContents` at once, for an answer that carries few (`inline`, a megabyte at most).
async function readPacked(env: Env, found: Placed[], z: boolean): Promise<Uint8Array[]> {
  const out: Uint8Array[] = [];
  for await (const part of keptContents(env, found, z)) out.push(part);
  return out;
}

/// An answer of frames, made as it is read: `head`, then each of `parts`. Nothing is made before
/// the asker reads, and no more than a part ahead of what it read.
function streamedFrames(head: Uint8Array, parts: AsyncIterator<Uint8Array>): ReadableStream<Uint8Array> {
  const length = (n: number) => new Uint8Array(new Uint32Array([n]).buffer);
  let started = false;
  return new ReadableStream<Uint8Array>(
    {
      async pull(controller) {
        if (!started) {
          started = true;
          controller.enqueue(framed([head]));
          return;
        }
        const { value, done } = await parts.next();
        if (done) return controller.close();
        controller.enqueue(length(value.length));
        controller.enqueue(value);
      },
      async cancel() {
        await parts.return?.(undefined);
      },
    },
    { highWaterMark: 0 },
  );
}

/// The contents the commits `since` a position name, to be handed over with them, up to `budget`
/// bytes as kept: the last version of each path first, newest commit first, and then the versions
/// between (a workspace beside Git wants those too, for Git's id of each commit). A content kept by
/// itself is large and not among them, nor is a directory set whole or another repository's commit,
/// nor what the asker `sent`. The large ones are named (`direct`), so that the asker fetches each
/// by itself without first asking which they are.
async function inlined(
  repo: DurableObjectStub<Repo>,
  since: Step[],
  budget: number,
  sent: Set<string>,
  under: string[],
): Promise<{ out: Placed[]; direct: string[] }> {
  // A client that sees part of the tree is handed what it sees: a path there, or one below it.
  const seen_by = (path: string) => under.length === 0 || under.some((u) => path === u || path.startsWith(`${u}2f`));
  const last: Uint8Array[] = [];
  const between: Uint8Array[] = [];
  // What the asker sent is not handed back: a push that lands as it was asks the bucket nothing.
  const seen = new Set<string>(sent);
  const paths = new Set<string>();
  for (const step of [...since].reverse()) {
    for (const change of decode(step.bytes).changes) {
      const entry = change.entry;
      if (!entry || entry.mode === MODE_DIR || entry.mode === MODE_GITLINK || seen.has(hex(entry.id))) continue;
      const path = hex(change.path);
      if (!seen_by(path)) continue;
      seen.add(hex(entry.id));
      (paths.has(path) ? between : last).push(entry.id);
      paths.add(path);
    }
  }
  const wanted = [...last, ...between];
  if (wanted.length === 0 || budget === 0) return { out: [], direct: [] };
  const found = new Map((await repo.where(wanted)).map((c) => [hex(c.id), c]));
  const out: Placed[] = [];
  const direct: string[] = [];
  let spent = 0;
  for (const id of wanted) {
    const c = found.get(hex(id));
    const large = c !== undefined && (!c.pack || (c.raw ?? c.length) >= INLINE_FILE_MAX);
    if (large) direct.push(hex(id));
    if (!c || large || spent + c.length > budget) continue;
    spent += c.length;
    out.push(c);
  }
  return { out, direct };
}

const merger = merging(compiledMerger);
const unpack = unpacking(compiledUnpacker);

/// The content these bytes of the bucket are: themselves, or what the frame they are holds.
function contentOf(c: Placed, stored: Uint8Array): Uint8Array {
  if (c.raw === undefined) return stored;
  const bytes = unpack(asKept(stored), c.raw);
  if (!bytes) throw new Error(`content ${hex(c.id)} is not in the bucket as it was kept`);
  return bytes;
}

/// A content as a push with `z` sends it: a byte that says how, and the content as it is (0) or
/// as a zstd frame after how many bytes it holds (1). The name is worked out here from what the
/// frame holds; the frame is what is kept.
type Sent = { id: Uint8Array; stored: Uint8Array; raw?: number };
function sentAs(frame: Uint8Array, squeezed: boolean): Sent | { error: string } {
  if (!squeezed) return { id: blobId(frame), stored: frame };
  if (frame[0] === 0) return { id: blobId(frame.subarray(1)), stored: frame.subarray(1) };
  if (frame[0] !== 1) return { error: "a content of a push with `z` is sent as it is (0) or as a zstd frame (1)" };
  const wrong = { error: "a content sent compressed is not a zstd frame of the size it was said to be" };
  if (frame.length < 5) return wrong;
  const raw = new DataView(frame.buffer, frame.byteOffset + 1, 4).getUint32(0, true);
  if (raw > PACKED_MAX) return { error: "a content sent compressed is 16 MB at most: a larger one goes by itself" };
  const bytes = unpack(frame.subarray(5), raw);
  return bytes ? { id: blobId(bytes), stored: frame.subarray(5), raw } : wrong;
}

/// What a pusher states of its union paths, if it is well formed: nothing in it is believed yet.
function statement(bytes: Uint8Array): Attested | null {
  let value: unknown;
  try {
    value = JSON.parse(new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(bytes));
  } catch {
    return null;
  }
  const entry = (e: unknown): e is Stated | null =>
    e === null || (typeof e === "object" && typeof (e as Stated).mode === "number" && typeof (e as Stated).id === "string" && /^[0-9a-f]{64}$/.test((e as Stated).id));
  const v = value as Attested;
  const ok =
    typeof v === "object" && v !== null && Array.isArray(v.union) && Array.isArray(v.attributes) && v.union.length <= 1000 && v.attributes.length <= 10_000 &&
    v.union.every((u) => typeof u?.path === "string" && entry(u.base)) &&
    v.attributes.every((a) => typeof a?.path === "string" && (a.path === ".gitattributes" || a.path.endsWith("/.gitattributes")) && entry(a.entry));
  return ok ? { union: v.union.map((u) => ({ path: u.path, base: u.base })), attributes: v.attributes.map((a) => ({ path: a.path, entry: a.entry })) } : null;
}

/// How large a file the server merges by union, and how often it makes a merge again where the
/// ref moved while it was made.
const MERGE_LIMIT = 256 * 1024;
const MERGE_ATTEMPTS = 16;
const MERGE_PUSH_LIMIT = 1024 * 1024;

/// The contents of these placed ids, from the bucket.
async function read(env: Env, placed: Placed[]): Promise<Map<string, Uint8Array>> {
  const out = new Map<string, Uint8Array>();
  await Promise.all(
    placed.map(async (c) => {
      // Nothing to read of an empty content: a range of no bytes is one the bucket refuses.
      if (c.length === 0) return void out.set(hex(c.id), new Uint8Array());
      const object = c.pack
        ? await env.OBJECTS.get(`packs/${hex(c.pack)}`, { range: { offset: c.at, length: c.length } })
        : await env.OBJECTS.get(`objects/${hex(c.id)}`);
      if (!object) throw new Error(`content ${hex(c.id)} is not in the bucket`);
      out.set(hex(c.id), contentOf(c, new Uint8Array(await object.arrayBuffer())));
    }),
  );
  return out;
}

/// A push refused for clashing only on paths `.gitattributes` merges by union, merged here as a
/// sync would merge it: each such path of each commit of the chain, on what the one before it
/// became, the first on the ref's tip; and landed. `null` where it cannot be: the push stays
/// refused, and its writer syncs. Made again if the ref moved meanwhile: as often as other writers'
/// pushes landing at the same moment take for it to land, within a bound (thirteenth round: with a
/// dozen at once, three tries refused half of them).
async function mergeOnServer(
  env: Env,
  repo: DurableObjectStub<Repo>,
  ref: string,
  chain: Uint8Array[],
  attested: Attested,
  after: number | null,
  bearer: string | null,
): Promise<Landed | null> {
  for (let attempt = 0; attempt < MERGE_ATTEMPTS; attempt++) {
    if (attempt > 0) await new Promise((done) => setTimeout(done, Math.random() * 5 * attempt));
    const plan = await repo.unionPlan(ref, chain, attested);
    if ("why" in plan) return null;
    // A merge here is the list a sync would make, and costs the server what it costs: a file too
    // large to merge in a moment is the writer's to merge, by a sync (thirteenth round: one push of
    // 200,000 reordered lines held the server for seconds).
    if (plan.contents.some((c) => (c.raw ?? c.length) > MERGE_LIMIT)) return null;
    // And the push as a whole: so many files and commits, each under the bound, held the server
    // for seconds as one file did (second pass).
    const size = new Map(plan.contents.map((c) => [hex(c.id), c.raw ?? c.length]));
    if (mergeBytes(plan.paths, size) > MERGE_PUSH_LIMIT) return null;
    const bytes = await read(env, plan.contents);
    const of = (id: string) => bytes.get(id)!;
    // And by its lines, which is what a merge costs: a megabyte of short lines held the
    // repository for seconds (twenty-third round).
    if (mergeLines(plan.paths, of) > MERGE_PUSH_LINES) return null;
    const rules = new Map(plan.attributes.map((a) => [a.dir, of(a.id)]));
    // The ref's rules, as the pusher started from them, say union for every one of them; and
    // they are text.
    if (!plan.paths.every((p) => merger.isUnion(p.path, rules))) return null;
    if (plan.paths.some((p) => [p.base, p.theirs, ...p.chain].some((id) => id !== null && of(id).includes(0)))) return null;
    const commits = chain.map(decode);
    const made: Uint8Array[] = [];
    const contents: Uint8Array[] = [];
    // For each path, what it was before the commit being made again, as sent and as made.
    const sentBefore = new Map(plan.paths.map((p) => [p.path, p.base === null ? new Uint8Array() : of(p.base)]));
    const madeBefore = new Map(plan.paths.map((p) => [p.path, of(p.theirs)]));
    let previous = unhex(plan.tip);
    let refused = false;
    for (const [i, commit] of commits.entries()) {
      const changes = commit.changes.map((c) => {
        const path = nameText.decode(c.path);
        const p = plan.paths.find((x) => x.path === path);
        if (!p || !c.entry) return c;
        const ours = of(p.chain[i]!);
        const mergedBytes = merger.mergeUnion(sentBefore.get(path)!, ours, madeBefore.get(path)!);
        // What is merged here is held to what it would be held to, pushed: lines of two writers
        // that Git's fsck takes each alone can come together as a file it refuses (twenty-second
        // round: `update = \` and `!cmd` made `update = !cmd` in `.gitmodules`).
        const kind = dotfile(path.split("/").pop()!);
        if (kind && contentSaid(path, kind, mergedBytes)) refused = true;
        sentBefore.set(path, ours);
        madeBefore.set(path, mergedBytes);
        contents.push(mergedBytes);
        return { path: c.path, entry: { mode: c.entry.mode, id: blobId(mergedBytes) } };
      });
      const encoded = encode({ ...commit, parents: [previous, ...commit.parents.slice(1)], changes });
      made.push(encoded);
      previous = idOf(encoded);
    }
    if (refused) return null;
    const placed: Placed[] = [];
    if (contents.length > 0) {
      const [pack, at] = packed(contents);
      const packId = hash(pack);
      contents.forEach((c, i) => placed.push({ id: blobId(c), pack: packId, at: at[i]!, length: c.length }));
      await env.OBJECTS.put(`packs/${hex(packId)}`, pack);
    }
    const landed = await repo.landMerged(ref, chain, made, plan.tipSeq, plan.paths.map((p) => p.path), placed, after, bearer);
    if ("moved" in landed) continue;
    if (landed.status !== "updated" && landed.status !== "rebased") return null;
    return { ...landed, merged: plan.paths.map((p) => p.path) };
  }
  return null;
}

/// A key as the server keeps it and compares it: its SHA-256, in hex.
async function keyHash(key: string): Promise<string> {
  return hex(new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(key))));
}

/// The server's own key is long enough not to be guessed, or it is no key.
const ADMIN_AT_LEAST = 20;

/// Who asks: the bearer of the server's own key, of a key (by its hash), or nobody the server
/// can tell. A refusal, where there is nothing to check a key against or none was sent.
async function asker(request: Request, env: Env): Promise<{ admin: boolean; hash: string } | Response> {
  const admin = (env as { NV_ADMIN?: string }).NV_ADMIN ?? "";
  if (admin.length < ADMIN_AT_LEAST) {
    return json({ error: `this server was given no key of its own (the secret NV_ADMIN, ${ADMIN_AT_LEAST} characters or more): it takes nothing until it has one` }, 503);
  }
  const said = /^Bearer ([\x21-\x7e]{1,512})$/.exec(request.headers.get("authorization") ?? "");
  if (!said) return new Response(JSON.stringify({ error: "a request bears a key: `Authorization: Bearer <key>`" }), { status: 401, headers: { "content-type": "application/json", "www-authenticate": "Bearer" } });
  // Hashes are compared, so how long the comparison takes says nothing of the key.
  const hash = await keyHash(said[1]!);
  return { admin: hash === (await adminHash(admin)), hash };
}

/// The server's own key's hash, worked out once for as long as the isolate lives and the key is
/// the same: it was hashed again for every request.
let adminHashed: { key: string; hash: Promise<string> } | null = null;
function adminHash(admin: string): Promise<string> {
  if (adminHashed?.key !== admin) adminHashed = { key: admin, hash: keyHash(admin) };
  return adminHashed.hash;
}

/// Whether a key that may do `has` may do `needs`.

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const url = new URL(request.url);
    let parts: string[];
    try {
      parts = url.pathname.split("/").filter(Boolean).map(decodeURIComponent);
    } catch {
      return json({ error: "a part of that address is not a well-formed escape" }, 400);
    }
    const [owner, repository, what] = parts;
    // An owner or a repository is one part of the address: a `/` spelled `%2F` would make two addresses one repository.
    if (owner?.includes("/") || repository?.includes("/")) return json({ error: "an owner or a repository name has no `/` in it" }, 400);
    // What is named after the operation is taken as it is written: an empty part is not dropped,
    // so that `main/` and `a//b` are not `main` and `a/b` (twelfth round).
    let arg: string;
    try {
      const raw = url.pathname.split("/");
      let skipped = 0;
      let at = 0;
      for (; at < raw.length && skipped < 3; at++) if (raw[at]) skipped++;
      arg = raw.slice(at).map(decodeURIComponent).join("/");
    } catch {
      return json({ error: "a part of that address is not a well-formed escape" }, 400);
    }
    if (!owner || !repository || !what || !arg) return json({ error: "expected /<owner>/<repo>/<operation>/<name>" }, 404);
    const name = `${owner}/${repository}`;
    // The generated binding type does not name the class behind it.
    const repos = env.REPO as unknown as DurableObjectNamespace<Repo>;
    const repo = repos.get(repos.idFromName(name));
    // Written as a number is written, and nothing else (thirteenth round: `0x1`, `1e0` and an empty one were taken).
    const said = url.searchParams.get("after");
    if (said !== null && !/^(-1|0|[1-9][0-9]{0,15})$/.test(said)) return json({ error: "`after` is a position in a ref's history: a whole number, -1 or more" }, 400);
    const after = said !== null ? Number(said) : null;
    // A position in a ref's history; -1 is before its first commit, which is at 0.
    if (after !== null && !(Number.isSafeInteger(after) && after >= -1)) return json({ error: "`after` is a position in a ref's history: a whole number, -1 or more" }, 400);
    // How many bytes of contents a client takes in the answer to `since`, at most `INLINE_MAX`.
    const askedInline = url.searchParams.get("inline");
    if (askedInline !== null && !/^(0|[1-9][0-9]{0,15})$/.test(askedInline)) return json({ error: "`inline` is a number of bytes: a whole number, 0 or more" }, 400);
    const inline = askedInline !== null ? Math.min(Number(askedInline), INLINE_MAX) : null;
    // And, from a client that sees part of the tree, the directories it sees, each a path in hex:
    // contents elsewhere are not handed to it.
    const under = url.searchParams.getAll("under");
    if (
      under.length > UNDER_MAX ||
      under.reduce((n, u) => n + u.length, 0) > UNDER_HEX_MAX ||
      under.some((u) => !/^(?:[0-9a-f]{2})+$/.test(u) || u.length > 2 * MAX_PATH)
    )
      return json({ error: `\`under\` is a path in lowercase hex, at most ${MAX_PATH} bytes, named at most ${UNDER_MAX} times` }, 400);
    // Whether the key still may, asked again once a body has come (see `readBody`).
    let still: (() => Promise<boolean>) | undefined;
    const body = () => readBody(request, BODY, still);
    // A list of ids, each `per` bytes (in hex and a line end, or as they are): refused unread past
    // `IDS_MAX` of them.
    const tooMany = () => new BodyRefused(413, `a request names at most ${IDS_MAX.toLocaleString("en-US")} ids: ask for the rest in another`);
    const idList = async (per: number) => {
      try {
        return await readBody(request, { ...BODY, max: IDS_MAX * per }, still);
      } catch (error) {
        throw error instanceof BodyRefused && error.status === 413 ? tooMany() : error;
      }
    };
    const hexIds = async () => {
      const ids = [...new Set(new TextDecoder().decode(await idList(65)).split("\n").filter(Boolean))];
      if (ids.length > IDS_MAX) throw tooMany();
      return ids.map(unhex);
    };
    // An answer that carries commits; with `inline`, frames: the answer, and then the contents its
    // commits name that fit, less those the asker sent, as a fetch with `z` hands them over (one
    // request where a catch-up was two).
    const withContents = async (answer: object, since: Step[], sent: { id: Uint8Array }[]) => {
      if (inline === null) return json(answer);
      const { out, direct } = await inlined(repo, since, inline, new Set(sent.map((c) => hex(c.id))), under);
      const contents = await readPacked(env, out, true);
      const head = direct.length > 0 ? { ...answer, z: true, direct } : { ...answer, z: true };
      return new Response(framed([new TextEncoder().encode(JSON.stringify(head)), ...contents]));
    };
    // The answer to a push that landed: all it missed, however many answers from the repository
    // that takes. Where one answer from it held all of that, with the contents its commits name,
    // as `since` hands them over; where it did not, in JSON alone, made a page at a time as the
    // asker reads it, which the asker fetches the contents of after (a review of
    // mizchi/newvcs#49: a push from behind forty commits of 4 MiB held them all in the Worker,
    // more than a Worker has).
    const landedAnswer = (result: Landed, sent: { id: Uint8Array }[]) => {
      if (wholeIn(result.since, result.seq)) return withContents({ ...result, since: steps(result.since) }, result.since, sent);
      const encoder = new TextEncoder();
      const { since: first, ...rest } = result;
      const pages = pagesOf(repo, arg, first, result.seq);
      let opened = false;
      let any = false;
      const body = new ReadableStream<Uint8Array>(
        {
          async pull(controller) {
            if (!opened) {
              opened = true;
              controller.enqueue(encoder.encode('{"since":['));
              return;
            }
            const { value, done } = await pages.next();
            if (done) {
              controller.enqueue(encoder.encode(`],${JSON.stringify(rest).slice(1)}`));
              return controller.close();
            }
            const listed = JSON.stringify(steps(value)).slice(1, -1);
            controller.enqueue(encoder.encode(any && listed ? `,${listed}` : listed));
            any ||= listed.length > 0;
          },
          async cancel() {
            await pages.return(undefined);
          },
        },
        { highWaterMark: 0 },
      );
      return new Response(body, { headers: { "content-type": "application/json" } });
    };
    try {
      // Who asks, before anything is read of what they sent.
      const who = await asker(request, env);
      if (who instanceof Response) return who;
      const reading = async (stub: DurableObjectStub<Repo>) => who.admin || enough(await stub.may(who.hash), "read");
      // Who asks, as the repository's own writes ask again whether they still may: `null` for the server's key.
      const bearer = who.admin ? null : who.hash;
      if (what === "keys") {
        if (!who.admin) return json({ error: "keys are made and taken back with the server's own key" }, 403);
        if (request.method === "GET" && arg === "all") return json(await repo.granted());
        if (arg === "all" || !/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(arg)) return json({ error: "a key's label is 1 to 64 letters, digits, `.`, `_` and `-`, starts with a letter or a digit, and is not `all`" }, 400);
        if (request.method === "DELETE") return (await repo.revoke(arg)) ? new Response(null, { status: 204 }) : json({ error: "no key has that label" }, 404);
        if (request.method !== "POST") return json({ error: "method not allowed" }, 405);
        const may = url.searchParams.get("may");
        if (may !== "read" && may !== "write") return json({ error: "a key may `read` or `write`: ?may=" }, 400);
        // A key someone has already, known here by its hash, for a second repository; or a new
        // one, said once in this answer and kept nowhere.
        const known = url.searchParams.get("hash");
        if (known !== null) {
          if (!/^[0-9a-f]{64}$/.test(known)) return json({ error: "a key's hash is 64 hex digits, as `keys/all` lists it" }, 400);
          const other = await repo.grant(arg, known, may);
          if (other !== null) return json({ error: `that key is \`${other}\` here already: take it back first, or grant it again as \`${other}\`` }, 409);
          return json({ label: arg, may, hash: known });
        }
        const key = `nv_${hex(crypto.getRandomValues(new Uint8Array(32)))}`;
        const hash = await keyHash(key);
        if ((await repo.grant(arg, hash, may)) !== null) throw new Error("a key just made is under another label already");
        return json({ label: arg, may, hash, key });
      }
      const writes = (request.method === "POST" && (what === "push" || what === "adopt")) || (request.method === "PUT" && what === "objects");
      if (!who.admin) {
        const may = await repo.may(who.hash);
        if (!enough(may, writes ? "write" : "read")) {
          return json({ error: may ? `this key may read ${name} and not write to it` : `this key opens nothing in ${name}` }, 403);
        }
        still = async () => enough(await repo.may(who.hash), writes ? "write" : "read");
      }
      // An object is read or written, nothing else: a DELETE or a PATCH is not a read (sixteenth
      // round), and a POST is not an unknown operation.
      if (what === "objects" && request.method !== "GET" && request.method !== "HEAD" && request.method !== "PUT") {
        const refused = json({ error: `an object is read with GET or written with PUT, not ${request.method}` }, 405);
        refused.headers.set("allow", "GET, HEAD, PUT");
        return refused;
      }
      if (request.method === "POST") {
        if (what === "push" && !refOk(arg)) return json({ error: "that is not a name for a ref" }, 400);
        if (what === "push") {
          // The commits of the push, oldest first, then the contents they name.
          const pushed = await body();
          const all = frames(pushed);
          const count = Number(url.searchParams.get("commits") ?? 1);
          if (!Number.isInteger(count) || count < 1 || all.length < count) return json({ error: "a push carries a commit" }, 400);
          // Their own bytes: a view into the request would take the whole request along to the object.
          const commits = all.slice(0, count).map((bytes) => bytes.slice());
          // Each decoded, and so checked, once here: what follows asks the decoded commits.
          const decoded = commits.map(decode);
          const stated = url.searchParams.get("stated") === "1";
          let attested: Attested | null = null;
          if (stated) {
            const said = all[count];
            if (!said) return json({ error: "a push that states its union paths says what of them" }, 400);
            attested = statement(said);
            if (!attested) return json({ error: "what a push states of its union paths is not well formed" }, 400);
          }
          // A name is a promise about the content, so the name is worked out here, not taken:
          // of a content sent compressed, from what the frame holds. One at a time, so that no
          // more than one is ever unpacked.
          const squeezed = url.searchParams.get("z") === "1";
          const contents: Sent[] = [];
          let unpacked = 0;
          let hashed = 0;
          for (const frame of all.slice(count + (stated ? 1 : 0))) {
            // What it says it holds counts before it is unpacked; one said to be past the bound of
            // a content is refused as that, unread.
            const raw = squeezed && frame[0] === 1 && frame.length >= 5 ? new DataView(frame.buffer, frame.byteOffset + 1, 4).getUint32(0, true) : 0;
            if (raw <= PACKED_MAX) unpacked += raw;
            if (unpacked > unpackBound(pushed.length)) {
              return json({ error: `a push unpacks at most 16 MB more than ${UNPACK_RATIO} times what it sends (${unpackBound(pushed.length).toLocaleString("en-US")} bytes for this one): send the rest by itself` }, 413);
            }
            const sent = sentAs(frame, squeezed);
            if ("error" in sent) return json(sent, 400);
            contents.push(sent);
            // Hashing is work on the one thread every request here shares: others go between, a
            // megabyte at a time, rather than wait for the whole push.
            hashed += raw || frame.length;
            if (hashed >= YIELD_EVERY) {
              hashed = 0;
              await new Promise((done) => setTimeout(done, 0));
            }
          }
          // All of them go into the bucket as one object, each as it came.
          const placed: Placed[] = [];
          if (contents.length > 0) {
            const [pack, at] = packed(contents.map((c) => c.stored));
            const packId = hash(pack);
            contents.forEach((c, i) => placed.push({ id: c.id, pack: packId, at: at[i]!, length: c.stored.length, ...(c.raw === undefined ? {} : { raw: c.raw }) }));
            await env.OBJECTS.put(`packs/${hex(packId)}`, pack);
          }
          const sentOf = (c: Sent) => (c.raw === undefined ? c.stored : unpack(c.stored, c.raw)!);
          // A link is written where its content says it leads, by every client that syncs: a target
          // no file system takes would leave the ref one nobody can sync (thirteenth round).
          const links = decoded.flatMap((commit) => commit.changes.flatMap((c) => (c.entry?.mode === MODE_LINK ? [c.entry.id] : [])));
          // And the links below a directory set whole, however their contents came: checked where
          // the directory comes into the ref, not where a content comes in, as the same bytes may be
          // any file's (fourth pass: a note of them refused honest files, and missed adoption).
          const dirs = decoded.flatMap((commit) => commit.changes.flatMap((c) => (c.entry?.mode === MODE_DIR ? [c.entry.id] : [])));
          // What a push sets whole is bounded as a whole: many directories set to one large tree
          // hold its files many times over (sixth pass: 64 of 2^22 each, in 3 KB).
          if (dirs.length > 0) {
            const sums = await repo.sumsOf(dirs);
            const set = decoded.flatMap((commit) => commit.changes.flatMap((c) => (c.entry?.mode === MODE_DIR ? [c.entry.id] : [])));
            const total = set.reduce((n, id) => n + (sums.get(hex(id))?.files ?? 0), 0);
            if (total > MAX_FILES) return json({ error: `the directories this push sets hold more than ${MAX_FILES} files` }, 400);
          }
          const below = dirs.length > 0 ? await repo.linksBelow(dirs) : { links: [], walked: [] };
          links.push(...below.links);
          if (links.length > 0) {
            const sent = new Map(contents.map((c) => [hex(c.id), c]));
            const elsewhere = links.filter((id) => !sent.has(hex(id)));
            const stored = elsewhere.length > 0 ? await read(env, await repo.where(elsewhere)) : new Map<string, Uint8Array>();
            for (const id of links) {
              const here = sent.get(hex(id));
              const target = here ? sentOf(here) : stored.get(hex(id));
              // One not here to be checked is not let by: it may come by another request before
              // the push lands, unchecked (twenty-second round). A push lands only with every
              // content it names, so it is refused as it would be then.
              if (!target) return json({ error: "the commit names contents this repository was not sent" }, 400);
              if (!linkOk(target)) return json({ error: "a link leads nowhere a file system can write: nothing, a NUL, or more than 1,024 bytes" }, 400);
            }
          }
          // A file Git reads, `.gitmodules` or `.gitattributes`, is held to what Git's fsck holds it
          // to (round 20: a submodule's `url` that is an option was taken, and so was an attributes
          // line Git ignores): the history is exported to Git, and a remote that checks refuses it.
          const gitReads = decoded.flatMap((commit) =>
            commit.changes.flatMap((c) => {
              const path = nameText.decode(c.path);
              const kind = c.entry && (c.entry.mode & 0o170000) === 0o100000 ? dotfile(path.split("/").pop()!) : null;
              return kind && c.entry ? [{ path, kind, id: c.entry.id }] : [];
            }),
          );
          if (gitReads.length > 0) {
            const sent = new Map(contents.map((c) => [hex(c.id), c]));
            const elsewhere = gitReads.filter((r) => !sent.has(hex(r.id))).map((r) => r.id);
            const stored = elsewhere.length > 0 ? await read(env, await repo.where(elsewhere)) : new Map<string, Uint8Array>();
            for (const r of gitReads) {
              const here = sent.get(hex(r.id));
              const bytes = here ? sentOf(here) : stored.get(hex(r.id));
              if (!bytes) return json({ error: "the commit names contents this repository was not sent" }, 400);
              const said = contentSaid(r.path, r.kind, bytes);
              if (said) return json({ error: `${said}; a Git remote that checks what it is pushed refuses it` }, 400);
            }
          }
          // Their links all sound, the directories walked need not be again.
          if (below.walked.length > 0) {
            const sent = new Set(contents.map((c) => hex(c.id)));
            const known = new Set((await repo.where(below.links)).map((c) => hex(c.id)));
            if (below.links.every((id) => sent.has(hex(id)) || known.has(hex(id)))) await repo.linksSound(below.walked);
          }
          const result = await repo.push(arg, commits, after, placed, bearer);
          if (result.status === "conflict" && attested) {
            const merged = await mergeOnServer(env, repo, arg, commits, attested, after, bearer);
            if (merged) return landedAnswer(merged, contents);
          }
          if (result.status === "conflict" || result.status === "unknown-base") return json(result, 409);
          return landedAnswer(result, contents);
        }
        if (what === "locate") {
          const ids = await idList(32);
          const found = await repo.locate(arg, Array.from({ length: Math.floor(ids.length / 32) }, (_, i) => ids.slice(i * 32, i * 32 + 32)));
          return found ? json(found) : json({ error: "none of these commits is in the ref's history" }, 404);
        }
        if (what === "adopt") {
          // What is taken over from another repository is read from it: by a key that may.
          // Named as a repository is named, or not named: a source spelled some other way is not
          // taken for none (review of the keys: it went past this check, and was answered).
          const named = url.searchParams.get("from");
          const source = named?.match(/^\/([^/]+\/[^/]+)$/)?.[1];
          if (named !== null && (!source || source.split("/").some((part) => part === "." || part === ".."))) {
            return json({ error: "`from` names the repository contents are taken over from: /<owner>/<repo>" }, 400);
          }
          if (source && !(await reading(repos.get(repos.idFromName(source))))) return json({ error: `this key may not read ${source}: nothing is taken over from it` }, 403);
          // Directories, as tree objects. The repository is handed them, and with them every
          // file below that it has already or that the repository `from` has: those change
          // hands as rows of a table, and no content moves. What neither has is named in the
          // answer, for the writer to send.
          const trees = frames(await body()).map((bytes) => ({ id: objectId(KIND_TREE, bytes), bytes, entries: decodeTree(bytes) }));
          const given = new Set(trees.map((t) => hex(t.id)));
          // No path below these longer than a file system takes, those handed over before
          // included: the longest below each, worked out from the bottom up without recursion.
          const deepest = new Map<string, number>();
          // And how many files each holds, and whether any link is below it: a directory of shared
          // directories can name more files than any client could write (fifth pass: 2^60 in 3 KB),
          // and a push need look for links only where there are some.
          const fileCount = new Map<string, number>();
          const linkBelow = new Map<string, boolean>();
          {
            const byId = new Map(trees.map((t) => [hex(t.id), t]));
            const waiting = new Map<string, number>();
            const above = new Map<string, string[]>();
            for (const t of trees) {
              const inside = t.entries.filter((e) => e.mode === MODE_DIR && byId.has(hex(e.id)) && hex(e.id) !== hex(t.id));
              waiting.set(hex(t.id), new Set(inside.map((e) => hex(e.id))).size);
              for (const id of new Set(inside.map((e) => hex(e.id)))) above.set(id, [...(above.get(id) ?? []), hex(t.id)]);
            }
            // What these hold that was handed over before, asked for at once.
            const before = new Map<string, Uint8Array>();
            for (const t of trees) for (const e of t.entries) if (e.mode === MODE_DIR && !byId.has(hex(e.id))) before.set(hex(e.id), e.id);
            const earlier = before.size > 0 ? await repo.sumsOf([...before.values()]) : new Map<string, { files: number; linked: boolean; deepest: number }>();
            const ready = [...waiting].filter(([, n]) => n === 0).map(([id]) => id);
            while (ready.length > 0) {
              const id = ready.pop()!;
              let longest = 0;
              let count = 0;
              let anyLink = false;
              for (const e of byId.get(id)!.entries) {
                const below = e.mode === MODE_DIR ? 1 + (deepest.get(hex(e.id)) ?? earlier.get(hex(e.id))?.deepest ?? 0) : 0;
                longest = Math.max(longest, e.name.length + below);
                if (e.mode === MODE_DIR) {
                  const known = fileCount.has(hex(e.id)) ? { files: fileCount.get(hex(e.id))!, linked: linkBelow.get(hex(e.id))! } : earlier.get(hex(e.id));
                  // One handed over before these were counted: its files are not known, and it may hold links.
                  count += known?.files ?? 0;
                  anyLink ||= known?.linked ?? true;
                } else {
                  count += 1;
                  anyLink ||= e.mode === MODE_LINK;
                }
              }
              if (longest > MAX_PATH) return json({ error: "a directory below these has a path longer than a file system takes" }, 400);
              if (count > MAX_FILES) return json({ error: `a directory below these holds more than ${MAX_FILES} files` }, 400);
              deepest.set(id, longest);
              fileCount.set(id, count);
              linkBelow.set(id, anyLink);
              for (const parent of above.get(id) ?? []) {
                const left = waiting.get(parent)! - 1;
                waiting.set(parent, left);
                if (left === 0) ready.push(parent);
              }
            }
            if (deepest.size !== trees.length) return json({ error: "these directories are each other's, round in a circle" }, 400);
          }
          const below = (dirs: boolean) => {
            const ids = new Map<string, Uint8Array>();
            for (const t of trees) for (const e of t.entries) if (e.mode !== MODE_GITLINK && (e.mode === MODE_DIR) === dirs) ids.set(hex(e.id), e.id);
            return ids;
          };
          const has = async (ids: Uint8Array[]) => new Set((await repo.where(ids)).map((c) => hex(c.id)));
          const outside = [...below(true)].filter(([id]) => !given.has(id)).map(([, id]) => id);
          if ((await has(outside)).size !== outside.length || (await repo.trees(outside)).size !== new Set(outside.map(hex)).size) {
            return json({ error: "a directory below these was not handed over" }, 400);
          }
          // A link below these leads where its content says, for every client that syncs: one no
          // file system can make is refused here, or when its content comes (second pass: a link
          // in a directory set whole got by the check of a commit's own changes).
          const linkIds = [...new Map(trees.flatMap((t) => t.entries.filter((e) => e.mode === MODE_LINK).map((e) => [hex(e.id), e.id] as const))).values()];
          const badLink = async (placed: Placed[]) => [...(await read(env, placed)).values()].some((bytes) => !linkOk(bytes));
          const linkRefused = () => json({ error: "a link below these leads nowhere a file system can write: nothing, a NUL, or more than 1,024 bytes" }, 400);
          if (linkIds.length > 0 && (await badLink(await repo.where(linkIds)))) return linkRefused();
          const files = [...below(false).values()];
          const had = await has(files);
          let missing = files.filter((id) => !had.has(hex(id)));
          let adopted = 0;
          let theirs: Placed[] = [];
          const from = source;
          if (from && missing.length > 0) {
            const source = repos.get(repos.idFromName(from));
            // A file's content, not a directory: what the source repository was handed as one stays
            // one. Asked of the source by the key as it is now, not as it was before the body came.
            theirs = await source.takeOver(bearer, missing);
            const links = new Set(linkIds.map(hex));
            if (await badLink(theirs.filter((c) => links.has(hex(c.id))))) return linkRefused();
            adopted = theirs.length;
            const taken = new Set(theirs.map((c) => hex(c.id)));
            missing = missing.filter((id) => !taken.has(hex(id)));
          }
          // Those whose content is still to come are checked when a push sets a directory holding them.
          const known = await has(trees.map((t) => t.id));
          const fresh = trees.filter((t) => !known.has(hex(t.id)));
          let placedTrees: Placed[] = [];
          if (fresh.length > 0) {
            const [pack, at] = packed(fresh.map((t) => t.bytes));
            const packId = hash(pack);
            await env.OBJECTS.put(`packs/${hex(packId)}`, pack);
            placedTrees = fresh.map((t, i) => ({ id: t.id, pack: packId, at: at[i]!, length: t.bytes.length }));
          }
          // Each of them a directory from now on, with what it holds and how deep it goes: in one
          // step with the contents taken over and the trees placed, by a key that still may.
          const names = nameText;
          await repo.adopt(
            bearer,
            theirs,
            placedTrees,
            trees.map((t) => ({
              id: t.id,
              entries: t.entries.map((e) => ({ name: names.decode(e.name), child: e.id, dir: e.mode === MODE_DIR, gitlink: e.mode === MODE_GITLINK, link: e.mode === MODE_LINK })),
              deepest: deepest.get(hex(t.id))!,
              files: fileCount.get(hex(t.id))!,
              linked: linkBelow.get(hex(t.id))!,
            })),
          );
          return json({ adopted, missing: missing.map(hex) });
        }
        if (what === "fetch" && arg === "trees") {
          // These directories and every directory below them, each read once.
          const packs = new Map<string, Uint8Array>();
          const out: Uint8Array[] = [];
          const seen = new Set<string>();
          let level = await hexIds();
          while (level.length > 0) {
            const found = await inParts(level, (part) => repo.where(part));
            const asTrees = await treesIn(repo, level);
            if (found.length !== level.length || asTrees.size !== new Set(level.map(hex)).size) return json({ error: "no such directory" }, 404);
            const next = new Map<string, Uint8Array>();
            for (const c of found) {
              if (!c.pack || c.raw !== undefined) throw new Error("a directory is not in a pack as it is");
              const key = hex(c.pack);
              if (!packs.has(key)) {
                const object = await env.OBJECTS.get(`packs/${key}`);
                if (!object) throw new Error(`pack ${key} is not in the bucket`);
                packs.set(key, new Uint8Array(await object.arrayBuffer()));
              }
              const bytes = packs.get(key)!.subarray(c.at, c.at + c.length);
              out.push(bytes);
              seen.add(hex(c.id));
              for (const e of decodeTree(bytes)) if (e.mode === MODE_DIR && !seen.has(hex(e.id))) next.set(hex(e.id), e.id);
            }
            level = [...next.values()].filter((id) => !seen.has(hex(id)));
          }
          return new Response(framed(out));
        }
        if (what === "fetch") {
          // Each content once, however often it is asked for: an answer is no larger than what the
          // repository holds (twelfth round: one id a thousand times was a thousand copies).
          const ids = await hexIds();
          // A directory handed over is not a content, whatever it is asked for as (twenty-seventh
          // round: its bytes came back framed as a file's).
          const trees = await repo.trees(ids);
          const found = (await repo.where(ids)).filter((c) => !trees.has(hex(c.id)));
          const frames_ = url.searchParams.get("z") === "1";
          const direct = found.filter((c) => !c.pack).map((c) => hex(c.id));
          // Read and handed over as the asker reads: not unpacked, nor held, all at once.
          const head = new TextEncoder().encode(JSON.stringify(frames_ ? { direct, z: true } : { direct }));
          return new Response(streamedFrames(head, keptContents(env, found, frames_)));
        }
        return json({ error: `unknown operation ${what}` }, 404);
      }
      if (what === "objects") {
        const id = unhex(arg);
        const key = `objects/${hex(id)}`;
        if (request.method === "PUT") {
          const length = saidLength(request, OBJECT);
          if (!request.body || length === null) return json({ error: "an upload says how long it is" }, 411);
          // Cut where it stops coming, or runs past what it said.
          const arrival = guarded(request.body, OBJECT, length);
          // Into the bucket as it arrives, hashed on the way: the content is never held whole.
          // It goes under a name of its own first. The name it claims is shared by every
          // repository, and bytes that turn out not to be what they claim must never have been there.
          const hasher = blobHasher();
          const hashing = new TransformStream<Uint8Array, Uint8Array>({
            transform(chunk, controller) {
              hasher.update(chunk);
              controller.enqueue(chunk);
            },
          });
          const arriving = `uploads/${crypto.randomUUID()}`;
          try {
            await env.OBJECTS.put(arriving, arrival.pipeThrough(hashing).pipeThrough(new FixedLengthStream(length)));
          } catch (error) {
            await env.OBJECTS.delete(arriving);
            throw arrival.refused ?? error;
          }
          try {
            if (hex(hasher.digest()) !== arg) return json({ error: "the bytes do not hash to that id" }, 400);
            // Stored once: if it is there already, these bytes are the same bytes.
            if (!(await env.OBJECTS.head(key))) {
              const checked = await env.OBJECTS.get(arriving);
              if (!checked) throw new Error("the upload is gone from the bucket");
              await env.OBJECTS.put(key, checked.body);
            }
          } finally {
            await env.OBJECTS.delete(arriving);
          }
          if (still && !(await still())) throw takenBack();
          await repo.place([{ id, pack: null, at: 0, length }], bearer);
          return new Response(null, { status: 204 });
        }
        const [placed] = await repo.where([id]);
        if (!placed || (await repo.trees([id])).size > 0) return json({ error: "no such object" }, 404);
        if (placed.length === 0) return new Response(new Uint8Array());
        const object = placed.pack
          ? await env.OBJECTS.get(`packs/${hex(placed.pack)}`, { range: { offset: placed.at, length: placed.length } })
          : await env.OBJECTS.get(key);
        if (!object) return json({ error: "no such object" }, 404);
        // Asked for by itself, a content is what it is, however it is kept.
        return placed.raw === undefined ? new Response(object.body) : new Response(contentOf(placed, new Uint8Array(await object.arrayBuffer())));
      }
      if (request.method !== "GET") return json({ error: "method not allowed" }, 405);
      if (what === "since") {
        const result = await repo.since(arg, after ?? 0);
        if (!result) return json({ error: "no such ref" }, 404);
        const answer = asFarAsHanded(result);
        return withContents({ ...answer, since: steps(answer.since) }, answer.since, []);
      }
      if (what === "refs") {
        const head = await repo.head(arg);
        return head ? json(head) : json({ error: "no such ref" }, 404);
      }
      if (what === "log") return json(await repo.log(arg, after ?? 0));
      if (what === "storage") return json(await repo.storage());
      if (what === "divergent") return json(await repo.divergent(arg));
      if (what === "commits") {
        const bytes = await repo.commit(unhex(arg));
        return bytes ? new Response(bytes) : json({ error: "no such commit" }, 404);
      }
      return json({ error: `unknown operation ${what}` }, 404);
    } catch (error) {
      if (error instanceof BodyRefused) return json({ error: error.message }, error.status);
      // Refused by the repository itself, in the step that would have written: the error crosses
      // to here as its message.
      if (error instanceof Error && error.message.includes(TAKEN_BACK)) return json({ error: TAKEN_BACK }, 403);
      return json({ error: String(error instanceof Error ? error.message : error) }, 400);
    }
  },
} satisfies ExportedHandler<Env>;
