// Routes to the repository's Durable Object:
//
//   POST /<owner>/<repo>/push/<ref>?after=N&commits=M[&stated=1][&z=1][&ff=1][&inline=B[&under=P...]]
//                                     body: frames, M commits (one if not said, 4,096 at most)
//                                     each on the one before, then, with `stated`, what the pusher says of the
//                                     paths it changes that merge by union (JSON, `Attested`),
//                                     then the file contents they name. With `z`, each content
//                                     is a byte that says how it is sent and then the content:
//                                     as it is (0), or as a zstd frame after a u32 of how many
//                                     bytes the frame holds (1), which is how it is kept
//                                     -> PushResult, with the commits since N if asked. A push
//                                        that clashes only on such paths is merged here, as
//                                        `nv sync` would merge it, and lands; the answer names them.
//                                        With `inline`, a push that lands is answered as `since` is,
//                                        less the contents the push sent. The commits it landed as
//                                        sent come with their ids and no bytes. With `ff`, it lands
//                                        only where its first commit stands on the tip, and is
//                                        otherwise 409 `{ status: "moved", tip }`: not rebased, not
//                                        kept aside (a Git writer's commits followed keep Git's ids)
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
//   POST /<owner>/<repo>/withdraw/<ref>?sent=<id>&sending=<hex>  -> { landed: true } | { withdrawn: true }:
//                                     a push not heard back from, by one of its commits and the sending
//                                     the push named; withdrawn, no commit of that sending ever lands;
//                                     `onRef: true` with it where the commit is on the ref by another's push
//   POST /<owner>/<repo>/own/<ref>            body: names of sendings (32 hex) and commit ids (64 hex), one to a line
//                                     -> { own: the ids the ref has that one of those sendings landed on it }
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
// Reading is `since`, `locate`, `own`, `refs`, `log`, `divergent`, `commits`, `fetch`, `storage` and a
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
//                                        repository `from`, and the ids of those still to be sent.
//                                        A tree object is 31 MiB at most (413)
//   POST /<owner>/<repo>/fetch/trees  body: ids of directories (4,096 at most) -> frames: they and the directories
//                                        below, a level at a time, until 4,096 directories or 8 MiB
//                                        past the first; the asker asks again for what is missing
//   GET  /<owner>/<repo>/storage/now          -> how many contents the repository has, in how many objects
//
// and Git's smart HTTP, protocol version 2 only, for reading (docs/comm.md, "Through Git"):
//
//   GET  /<owner>/<repo>/info/refs?service=git-upload-pack  -> the capabilities: ls-refs, fetch
//   POST /<owner>/<repo>/git-upload-pack      body: pkt-lines (gzip taken, 4 MiB at most)
//                                     -> ls-refs: refs/heads/<ref> and HEAD; fetch: a pack, no deltas
//   POST /<owner>/<repo>/git-receive-pack, and info/refs of it  -> 403: push with nv
//
// and the mirror of a repository's refs to Cloudflare Artifacts, for Git to read there
// (docs/artifacts.md, "The mirror"):
//
//   PUT    /<owner>/<repo>/mirror/all?to=<name>   -> the mirror: every ref but `comm` due   (NV_ADMIN only)
//   DELETE /<owner>/<repo>/mirror/all             -> 204 | 404                           (NV_ADMIN only)
//   POST   /<owner>/<repo>/mirror/<ref>?to=<name>[&found=<sha|none>] -> that stopped ref started again (NV_ADMIN only)
//   GET    /<owner>/<repo>/mirror/all             -> { to, refs: { <ref>: { sent, due, stopped } } } | 404
//   POST   /<owner>/<repo>/token/read             -> { remote, token, expires }: a read token of the
//                                                    Artifacts repository for an hour, for a key that reads
//
// where the key may also come as the password of Basic, and its lack is a 401 that asks for one.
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

import { changesOf, decode, encode, hex, linkOk, MAX_PATH, MODE_LINK, nameText, pathOk, refOk, unhex, unsigned } from "./commit.ts";
import { pagesOf, RPC_MAX } from "./steps.ts";
import { BodyRefused, type Bounds, guarded, readBody, saidLength, TAKEN_BACK, takenBack } from "./body.ts";
import { blobHasher, blobId, hash, hasher, objectId } from "./hash.ts";
import { MERGE_PUSH_LINES, mergeBytes, mergeLines, merging } from "./merger.ts";
import compiledMerger from "./merger.wasm";
import { ADOPT_NOTES, type Answer, type Attested, COMM_FORBIDDEN, COMM_PAGE, COMM_REFUSED, enough, EVENTS_PAGE, KINDS, type Landed, type May, type Need, PROMOTED, PROMOTED_ONLY, promotedOnly, PUSH_COMMITS_MAX, PUSH_PARTS_MAX, PUSH_PATHS_MAX, partsOf, SAY_MAX, SCOPE_PATHS, SCOPE_TTL, SCOPE_TTL_MAX, LOG_PAGE, Repo, type Placed, placedOf, type Spots, type Stated, type Step } from "./repo.ts";
import { PACKED_MAX, asKept } from "./unpack.ts";
import { MIRROR_NAME, transport as mirrorTransport } from "./mirror.ts";
import { follow, NotFollowed } from "./follow.ts";
import { reading as packReading } from "./packread.ts";
import compiledPackreader from "./packreader.wasm";
import { contentOf, read, readingOf, type Run, runsOf, SPAN_MAX, unpack } from "./bucket.ts";
import { dirsOf, KIND_TREE, knownTree, MAX_FILES, MODE_DIR, MODE_GITLINK, scanTree, type Tree } from "./tree.ts";
import { contentSaid, dotfile, pathSaid } from "./fsck.ts";
import { advertisement, command, fetchPack, GitRefusal, lsRefs, type Reading, refusal } from "./git.ts";
import { ghAnswer } from "./gh.ts";


export { Repo };
export { readingOf };
import { COMM, commChange, commFile, type CommFiles, commPath, commTooBig } from "./comm.ts";

/// A commit's id, by the compiled BLAKE3 (round 32: the JavaScript one, at a twentieth of the speed,
/// was most of the time of a push of a large message).
const idOf = (encoded: Uint8Array) => objectId(3, encoded);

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


/// How long a commit's header and message are at most (Git's own are a few kilobytes): every
/// answer that hands the commit over carries it (round 32: a message of 30 MiB held the server
/// 19.9 s, and was 62.9 MB of every answer after it).
const COMMIT_SAID_MAX = 1 << 20;

/// How many bytes a push hashes before it lets other requests go first.
const YIELD_EVERY = 1 << 20;

/// How many bytes of directory paths a push names, each directory counted once in each commit that
/// names it. The repository spells each one where the ref holds it, a row of its own: a path 500
/// directories deep, each its own, is 250 KB of them in 1 KB (round 31: 200 such paths, a push of
/// 209 KB, were 50 MB of them and held the repository for 4.8 s on `cf dev`). A tree of 91,497
/// files in 9,219 directories names 352 KiB of them.
const DIR_BYTES_MAX = 16 << 20;

/// The parameters each operation takes; any other is refused (round 31: `bogus=1` on a push, or
/// `z=1` on a write of a content, was passed over, and a client that meant something by it was
/// answered as if it had not said it).
const PARAMETERS: Record<string, readonly string[]> = {
  "POST push": ["after", "commits", "stated", "z", "inline", "under", "sending", "rule", "ff"],
  "POST withdraw": ["sent", "sending"],
  "POST locate": [],
  "POST own": [],
  "POST adopt": ["from"],
  "POST fetch": ["z"],
  "POST keys": ["may", "hash"],
  "GET keys": [],
  "DELETE keys": [],
  "PUT objects": [],
  "GET objects": [],
  "HEAD objects": [],
  "GET since": ["after", "inline", "under"],
  "GET refs": [],
  "GET log": ["after"],
  "GET storage": [],
  "GET divergent": [],
  "GET commits": [],
  "GET sides": ["after"],
  "POST rule": ["rule"],
  "DELETE rule": [],
  "POST policy": [],
  "DELETE policy": [],
  "POST pin": ["from", "commit", "expect", "policy", "pr"],
  "GET candidate": [],
  "POST check": ["attempt", "policy", "outcome"],
  "POST promote": [],
  "POST say": ["candidate"],
  "GET events": ["after"],
  "POST scope": ["ttl"],
  "GET scope": [],
  "DELETE scope": [],
  "GET provenance": [],
  "GET comm": ["after", "number", "state", "kind"],
  "GET info": ["service"],
  "POST git-upload-pack": [],
  "POST follow": [],
  "POST git-receive-pack": [],
};

/// How long an adoption lets what else the server was asked go first, before each step that
/// writes. Where the Worker and the repositories' objects run in one process (`cf dev`,
/// `workerd`), calls answered one after another let nothing else in, not even a request that has
/// come, and one turn let such a request go no further than its next step (round 30: a key taken
/// back 0.5 s into an adoption of five parts was taken back once all of them had landed, under it).
const BETWEEN_WRITES_MS = 5;
const letOthersIn = () => new Promise((done) => setTimeout(done, BETWEEN_WRITES_MS));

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

/// How many ids the Worker hands the repository's object in one call where it has many to ask
/// about (an adoption names every file below its directories): what crosses is 32 MiB at most,
/// serialized, and an id with what is said of it is a hundred bytes or two.
const IDS_PER_CALL = 16_384;

/// How many entries of directories handed over before one call of an adoption reads for the files
/// below them still to be sent, before others are let in.
const ADOPT_WALK_ENTRIES = 65_536;

/// A list asked of the repository a part at a time, each part a call of its own.
async function inParts<T>(ids: Uint8Array[], ask: (part: Uint8Array[]) => Promise<Iterable<T>>): Promise<T[]> {
  const out: T[] = [];
  for (let at = 0; at < ids.length; at += IDS_PER_CALL) for (const one of await ask(ids.slice(at, at + IDS_PER_CALL))) out.push(one);
  return out;
}

/// Byte arrays end to end, as one: ids, 32 bytes each, as an adoption holds them.
function idsEndToEnd(parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
}

/// Ids end to end, each once, in the order each first comes: found by a table of where they are,
/// keyed by their first bytes, not as a string of hex each (round 30), nor sorted (sixty-fourth
/// round: 520,000 ids of one content, compared 32 bytes at a time to sort them, 0.6 s of each
/// adoption). Ids are BLAKE3: their first bytes are as good as any key made of them.
function uniqueIds(all: Uint8Array): Uint8Array {
  const n = all.length / 32;
  const view = new DataView(all.buffer, all.byteOffset, all.byteLength);
  let size = 1;
  while (size < 2 * n) size *= 2;
  const mask = size - 1;
  const slots = new Int32Array(size).fill(-1);
  const same = (a: number, b: number) => {
    for (let k = 0; k < 32; k++) if (all[32 * a + k] !== all[32 * b + k]) return false;
    return true;
  };
  const first: number[] = [];
  for (let i = 0; i < n; i++) {
    let slot = view.getUint32(32 * i, true) & mask;
    for (;;) {
      const there = slots[slot]!;
      if (there < 0) {
        slots[slot] = i;
        first.push(i);
        break;
      }
      if (same(there, i)) break;
      slot = (slot + 1) & mask;
    }
  }
  const out = new Uint8Array(32 * first.length);
  first.forEach((i, m) => out.set(all.subarray(32 * i, 32 * i + 32), 32 * m));
  return out;
}

/// Of ids end to end, which the repository has a content for (1) and which not (0), asked a part
/// at a time, each part one value each way.
async function heldOf(repo: DurableObjectStub<Repo>, ids: Uint8Array): Promise<Uint8Array> {
  const n = ids.length / 32;
  const out = new Uint8Array(n);
  // A part of the ids is copied: a view would take all of them along as it crossed.
  for (let at = 0; at < n; at += IDS_PER_CALL) out.set(await repo.holding(ids.slice(32 * at, 32 * Math.min(n, at + IDS_PER_CALL))), at);
  return out;
}

/// The ids end to end whose flag is `value`.
function picked(ids: Uint8Array, flags: Uint8Array, value: number): Uint8Array {
  const out = new Uint8Array(32 * flags.reduce((n, f) => n + (f === value ? 1 : 0), 0));
  for (let i = 0, m = 0; i < flags.length; i++) if (flags[i] === value) out.set(ids.subarray(32 * i, 32 * i + 32), 32 * m++);
  return out;
}

/// Of ids end to end, those not among `taken`, which are some of them, in the same order.
function withoutTaken(asked: Uint8Array, taken: Uint8Array): Uint8Array {
  const out = new Uint8Array(asked.length - taken.length);
  let t = 0;
  let m = 0;
  for (let at = 0; at < asked.length; at += 32) {
    const id = asked.subarray(at, at + 32);
    if (t < taken.length && id.every((b, k) => b === taken[t + k])) t += 32;
    else out.set(id, m++ * 32);
  }
  if (t !== taken.length) throw new Error("a repository took over a content it was not asked for");
  return out;
}

/// How many ids of an answer of ids are written at a time.
const IDS_PART = 1024;

/// The answer to an adoption, `{"adopted":N,"missing":["…",…]}`, written from the ids end to end
/// as it is read (round 30: 520,000 missing were 34.8 MB of JSON, made whole from a string each).
async function* adoptedJson(adopted: number, missing: Uint8Array): AsyncGenerator<Uint8Array> {
  yield encoder.encode(`{"adopted":${adopted},"missing":[`);
  const n = missing.length / 32;
  for (let at = 0; at < n; at += IDS_PART) {
    const part: string[] = [];
    for (let i = at; i < Math.min(n, at + IDS_PART); i++) part.push(`"${hex(missing.subarray(32 * i, 32 * i + 32))}"`);
    yield encoder.encode((at > 0 ? "," : "") + part.join(","));
  }
  yield encoder.encode("]}");
}

/// How many bytes of directories one call of an adoption hands the repository's object, and how
/// many directories: with their ids and notes, well under the 32 MiB that may cross. A directory
/// larger by itself goes by itself, and one too large to cross at all is refused (`ADOPT_TREE_MAX`).
const ADOPT_PART_BYTES = 4 << 20;
const ADOPT_PART_TREES = 65_536;
const ADOPT_TREE_MAX = 31 << 20;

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

/// How many bytes of commits one call to the repository's object hands back where an answer is
/// made a page at a time (`since`, and the answer to a push), but for one larger commit: the
/// repository is asked again for each, and other requests go between (round 29: four answers to
/// `since` of a page of 16 MiB each held every other request of the repository for 6.5 s on
/// `cf dev`, made whole in the Worker before a byte of them went).
const PAGE = 1 << 20;

const encoder = new TextEncoder();
const HEX = encoder.encode("0123456789abcdef");
/// How many bytes of a commit are written out as hex at a time: half a piece of an answer.
const HEX_CHUNK = 128 << 10;

/// A commit of a ref's history as an answer writes it: `{"seq":N,"id":"…","bytes":"…"}`, or with
/// no bytes where the asker has them (it sent them), in parts made as they are taken.
function* stepJson(step: Step, bare: boolean): Generator<Uint8Array> {
  yield encoder.encode(`{"seq":${step.seq},"id":"${step.id}"${bare ? "}" : ',"bytes":"'}`);
  if (bare) return;
  for (let at = 0; at < step.bytes.length; at += HEX_CHUNK) {
    const part = step.bytes.subarray(at, at + HEX_CHUNK);
    const out = new Uint8Array(2 * part.length);
    for (let i = 0; i < part.length; i++) {
      out[2 * i] = HEX[part[i]! >> 4]!;
      out[2 * i + 1] = HEX[part[i]! & 15]!;
    }
    yield out;
  }
  yield encoder.encode('"}');
}

/// How many bytes `stepJson` writes.
const stepJsonLength = (step: Step, bare: boolean) => `{"seq":${step.seq},"id":"${step.id}"`.length + (bare ? 1 : ',"bytes":"'.length + 2 * step.bytes.length + 2);

/// `{"since":[…],…}`: the commits as they come, then what else the answer says, worked out once
/// they have all come (`rest`, an object).
async function* stepsJson(steps: AsyncIterable<Step>, bare: (step: Step) => boolean, rest: () => object): AsyncGenerator<Uint8Array> {
  yield encoder.encode('{"since":[');
  let any = false;
  for await (const step of steps) {
    if (any) yield encoder.encode(",");
    yield* stepJson(step, bare(step));
    any = true;
  }
  const tail = JSON.stringify(rest());
  yield encoder.encode(tail === "{}" ? "]}" : `],${tail.slice(1)}`);
}

/// How many bytes `stepsJson` writes, of commits of these lengths and that `rest`. The tail is
/// counted in the bytes it is written as, not in JavaScript's characters (thirtieth round: a path
/// merged on the server and named `ché.txt` cut the answer a byte short, and the client could not
/// read the answer to a push that had landed).
const stepsJsonLength = (lengths: number[], rest: object) => {
  const tail = JSON.stringify(rest);
  const tailBytes = encoder.encode(tail).length;
  return '{"since":['.length + lengths.reduce((n, l) => n + l, 0) + Math.max(0, lengths.length - 1) + (tail === "{}" ? 2 : 2 + tailBytes - 1);
};

/// The commits of `ref` after `after` and up to `upto`, a page at a time as they are taken, from
/// `first` on (the first page, asked for already) or from the repository; stopping before the
/// commit that would take them past `budget` bytes, but for the first. `end.last` is the last
/// that came.
async function* stepsOf(
  repo: DurableObjectStub<Repo>,
  ref: string,
  after: number,
  upto: number,
  first: Step[] | null,
  budget: number,
  end: { last: Step | null } = { last: null },
): AsyncGenerator<Step> {
  let size = 0;
  const firstPage = first ?? (after < upto ? await repo.stepsAfter(ref, after, upto, PAGE) : []);
  for await (const page of pagesOf(repo, ref, firstPage, upto, PAGE)) {
    for (const step of page) {
      if (step.seq > upto) return;
      if (end.last && size + step.bytes.length > budget) return;
      size += step.bytes.length;
      end.last = step;
      yield step;
    }
  }
}

/// How many commits of a log one part of its answer writes, of a page from the repository.
const LOG_PART = 512;

/// The answer to `log`: `[{"seq":N,"id":"…"},…]`, the commits after `after` up to `upto` (where
/// the ref was when it was asked), asked of the repository a page at a time as the answer is read
/// (round 30: the whole history as one value from the object, past what may cross at some
/// 400,000 commits).
async function* logJson(repo: DurableObjectStub<Repo>, ref: string, after: number, upto: number): AsyncGenerator<Uint8Array> {
  yield encoder.encode("[");
  let any = false;
  for (let at = after; at < upto; ) {
    const page = await repo.log(ref, at, upto, LOG_PAGE);
    if (page.length === 0) break;
    for (let i = 0; i < page.length; i += LOG_PART) {
      const part = page.slice(i, i + LOG_PART).map((r) => `{"seq":${r.seq},"id":"${r.id}"}`);
      yield encoder.encode((any ? "," : "") + part.join(","));
      any = true;
    }
    at = page[page.length - 1]!.seq;
  }
  yield encoder.encode("]");
}

/// How many bytes an answer hands the runtime at a time: small parts are gathered into one (a part
/// for each commit of 20,000 made an answer take twice as long on `cf dev`), and a large one is
/// cut. The runtime asks for the next only once it has sent this one on, so that an asker that
/// stops reading holds this much of its answer in the runtime, not what the answer was made of
/// (round 30: twenty readers that read 64 KB of a content of 16 MiB and stopped held 493 MB more
/// of `workerd`, each content handed over as one value).
const PIECE = 256 << 10;

/// How long an answer waits for its asker to take the next piece before it is given up on: what it
/// holds is let go of, and what it waits for (the bucket, a turn to unpack) is given back. A client
/// reads an answer whole as it comes (`src/limits.rs`: it gives up on one where no byte moved for
/// 60 s itself).
const READER_IDLE_MS = 20_000;

/// A stream of these parts, made a piece at a time as it is read. `holding`, where an answer holds
/// contents unpacked, is told each time the asker takes a piece, and let go of once the stream is
/// read to its end, fails, is cancelled or is given up on.
function streamOf(parts: AsyncIterator<Uint8Array>, holding?: Holding): ReadableStream<Uint8Array> {
  // What is left of a part past the last piece.
  let rest: Uint8Array | null = null;
  let idle: ReturnType<typeof setTimeout> | undefined;
  let ended = false;
  const end = () => {
    if (ended) return;
    ended = true;
    clearTimeout(idle);
    rest = null;
    holding?.end();
  };
  return new ReadableStream<Uint8Array>(
    {
      async pull(controller) {
        clearTimeout(idle);
        holding?.touch();
        try {
          const piece = new Uint8Array(PIECE);
          let size = 0;
          while (size < PIECE) {
            let part: Uint8Array | null = rest;
            rest = null;
            if (!part) {
              const { value, done } = await parts.next();
              if (done) break;
              part = value;
            }
            const n = Math.min(part.length, PIECE - size);
            piece.set(n === part.length ? part : part.subarray(0, n), size);
            size += n;
            if (n < part.length) rest = part.subarray(n);
          }
          if (size > 0) controller.enqueue(size === PIECE ? piece : piece.slice(0, size));
          if (size < PIECE) {
            controller.close();
            return end();
          }
        } catch (error) {
          end();
          throw error;
        }
        holding?.touch();
        idle = setTimeout(() => {
          controller.error(new Error("the asker stopped reading"));
          end();
          void parts.return?.(undefined)?.catch(() => {});
        }, READER_IDLE_MS);
        // Not what keeps a test's process going.
        (idle as { unref?: () => void }).unref?.();
      },
      async cancel() {
        end();
        await parts.return?.(undefined);
      },
    },
    { highWaterMark: 0 },
  );
}

/// How many bytes of contents unpacked the answers being made in one isolate hold at once, and how
/// long one waits for its turn before it is refused (503): a content kept as a zstd frame of a few
/// hundred bytes may be 16 MiB unpacked, held until its asker has taken all of it. It cannot be
/// unpacked a piece at a time for less: a frame may refer back across all it holds. Twenty readers
/// that read a little and stopped held twenty such (round 30), where a deployed Worker has 128 MB.
const UNPACKED_HELD_MAX = 32 << 20;
const UNPACKED_WAIT_MS = 30_000;

/// Not served now, for want of memory: asked again later, it may be.
class Busy extends Error {}

/// Not served now, for want of the storage it needs: the bucket did not do what it was asked, or
/// the repository's own storage said to ask again. Nothing the asker did; asked again, it may be
/// done (round 31: a write to the bucket that failed was answered `400 put: Unspecified error
/// (0)`, a refusal, and a client takes a refusal for the server's last word).
class Unavailable extends Error {}

/// The bucket, as every request here uses it: what it fails to do is `Unavailable`. A body refused
/// on its way into the bucket is still that refusal.
function answering(bucket: R2Bucket): R2Bucket {
  const failed = (what: string, error: unknown): never => {
    if (error instanceof BodyRefused || error instanceof Busy) throw error;
    throw new Unavailable(`the server's storage did not ${what} (${error instanceof Error ? error.message : String(error)}): ask again`);
  };
  return new Proxy(bucket, {
    get(target, key) {
      const value = Reflect.get(target, key) as unknown;
      if (typeof value !== "function") return value;
      return (...args: unknown[]) => {
        try {
          const result = (value as (...a: unknown[]) => unknown).apply(target, args);
          return result instanceof Promise ? result.catch((error: unknown) => failed(String(key), error)) : result;
        } catch (error) {
          return failed(String(key), error);
        }
      };
    },
  });
}

/// An error the repository's storage marks as one to ask again for, as Durable Objects mark theirs.
const passing = (error: unknown) => error instanceof Error && ((error as { retryable?: unknown }).retryable === true || (error as { overloaded?: unknown }).overloaded === true);

/// The answers of this isolate that hold contents unpacked.
const holdings = new Set<Holding>();

/// What one answer holds of contents unpacked. It is believed while its asker reads: one whose
/// stream the runtime let go of without a word (no read to the end, no cancel, no clock of its own
/// left to fire, as where a request's clocks go with it) is not held against the others for longer
/// than an asker that stopped would be. The tests' runtime never does that, so they do not show it.
class Holding {
  bytes = 0;
  seen = Date.now();
  touch(): void {
    this.seen = Date.now();
  }
  /// A turn to hold `bytes` more, waited for. One content is always let through where nothing
  /// else is held.
  async take(bytes: number): Promise<void> {
    const until = Date.now() + UNPACKED_WAIT_MS;
    for (;;) {
      const held = heldUnpacked();
      if (held === 0 || held + bytes <= UNPACKED_HELD_MAX) break;
      if (Date.now() >= until) throw new Busy("the server is handing over as many contents unpacked as it holds at once: ask again, or for them as kept (`z=1`)");
      // Each waits on a clock of its own: a promise of one request settled by another is not one
      // `workerd` lets go on.
      await new Promise((wake) => setTimeout(wake, 25));
    }
    this.bytes += bytes;
    this.touch();
    holdings.add(this);
  }
  give(bytes: number): void {
    this.bytes = Math.max(0, this.bytes - bytes);
    if (this.bytes === 0) holdings.delete(this);
  }
  end(): void {
    this.bytes = 0;
    holdings.delete(this);
  }
}

/// How many bytes the answers of this isolate hold unpacked, of those still read.
function heldUnpacked(): number {
  const now = Date.now();
  let held = 0;
  for (const h of holdings) {
    if (now - h.seen > READER_IDLE_MS + 5_000) holdings.delete(h);
    else held += h.bytes;
  }
  return held;
}

/// An answer that carries commits, made as it is read. With `inline` (a number of bytes), frames:
/// the answer, with `z: true` and the large contents its commits name (`direct`), and then those
/// of its contents that fit, less those the asker sent, as a fetch with `z` hands them over.
///
/// The commits are read from the repository a page at a time, twice where contents go with them:
/// once to work out how long the answer is and which contents it hands over, and again to write
/// it. Nothing of it is held whole (round 29: an answer of 16 commits of 1 MiB was 30 MiB of JSON
/// in the Worker, 72 to 355 MB more of workerd for each).
async function commitsAnswer(
  env: Env,
  repo: DurableObjectStub<Repo>,
  ref: string,
  how: {
    after: number;
    upto: number;
    first: Step[];
    /// Bytes of commits the answer carries at most, but for one.
    budget: number;
    /// The commits after `upto` that the asker sent, and has: written without their bytes, and
    /// without asking the repository for them.
    known: { seq: number; id: string }[];
    /// What the answer says beside its commits, from the last of them it carries (`null`: none).
    rest: (last: Step | null) => object;
    inline: number | null;
    /// Contents the asker sent, which are not handed back.
    sent: Set<string>;
    /// Commits the asker sent, wherever they are among the ref's: written without their bytes.
    has?: Set<string>;
    under: string[];
    /// The most bytes of commits with which contents still go along: past it, the answer is JSON.
    inlineUpTo: number;
  },
): Promise<Response> {
  // Each closure takes what it needs, and nothing more is held while the answer waits to be read.
  const { after, upto, budget } = how;
  const known = how.known.map((k) => ({ seq: k.seq, id: k.id, bytes: new Uint8Array() }));
  const bare = new Set([...known.map((k) => k.id), ...(how.has ?? [])]);
  const isBare = (step: Step) => bare.has(step.id);
  // The repository's commits as far as they go, and then those the asker has.
  async function* all(first: Step[] | null, until: number, most: number, end: { last: Step | null }): AsyncGenerator<Step> {
    yield* stepsOf(repo, ref, after, until, first, most, end);
    for (const step of known) {
      end.last = step;
      yield step;
    }
  }
  const plain = (first: Step[], restOf: (last: Step | null) => object) => {
    const end = { last: null as Step | null };
    const body = stepsJson(all(first, upto, budget, end), isBare, () => restOf(end.last));
    return new Response(streamOf(body), { headers: { "content-type": "application/json" } });
  };
  if (how.inline === null) return plain(how.first, how.rest);
  // The first reading: how long each commit is as JSON, and the changes they make, of those the
  // asker does not have.
  const lengths: number[] = [];
  const changes: { path: Uint8Array; entry: { mode: number; id: Uint8Array } | null }[][] = [];
  const end = { last: null as Step | null };
  let size = 0;
  // Decoding is work on the one thread every request here shares: others go between (seventy-
  // fourth round: commits of 100,000 paths held every repository's requests for 2.2 s at a go).
  let decoded = 0;
  for await (const step of all(how.first, upto, budget, end)) {
    lengths.push(stepJsonLength(step, isBare(step)));
    if (isBare(step)) continue;
    size += step.bytes.length;
    if (size > how.inlineUpTo) return plain(how.first, how.rest);
    changes.push(changesOf(step.bytes));
    decoded += step.bytes.length;
    if (decoded >= YIELD_EVERY) {
      decoded = 0;
      await new Promise((done) => setTimeout(done, 0));
    }
  }
  const { out, direct } = await inlined(repo, changes, how.inline, how.sent, how.under);
  const contents = await readPacked(env, out, true);
  const rest = { ...how.rest(end.last), z: true, ...(direct.length > 0 ? { direct } : {}) };
  const length = stepsJsonLength(lengths, rest);
  // Where the repository's commits stopped, cut short by `budget` or not.
  const last = Math.min(end.last ? end.last.seq : after, upto);
  // The second: the answer as it was worked out, and the contents after it.
  async function* parts(): AsyncGenerator<Uint8Array> {
    yield new Uint8Array(new Uint32Array([length]).buffer);
    let written = 0;
    for await (const part of stepsJson(all(null, last, Number.MAX_SAFE_INTEGER, { last: null }), isBare, () => rest)) {
      written += part.length;
      yield part;
    }
    // The history up to a position does not change: read again, it is what it was.
    if (written !== length) throw new Error("the commits read again were not those read before");
    for (const part of contents) {
      yield new Uint8Array(new Uint32Array([part.length]).buffer);
      yield part;
    }
  }
  return new Response(streamOf(parts()));
}

/// How far one answer reads the bucket ahead of what it has handed over, in bytes as kept and in
/// reads at once, and how far apart two contents of one pack may be to come in one read: what it
/// holds of contents at a time is about this and one content unpacked, however many it hands over
/// (round 28: a fetch of contents of 16 MiB, each pushed as a few hundred bytes, unpacked them all
/// and held the whole answer before a byte of it went, 60 MB for each id named).
const READ_AHEAD = 16 << 20;
const READS_AT_ONCE = 8;
/// Contents kept in packs, read from the bucket a span of a pack at a time, a few reads ahead, and
/// handed on one at a time: as id and bytes in turn. To a client that takes frames (`z`), a
/// content kept as one goes as it is kept, and how many bytes it holds after its id; to any other,
/// as the content it holds, unpacked only when it is its turn to go (`holding`, of the answer).
async function* keptContents(env: Env, found: Placed[], z: boolean, holding = new Holding()): AsyncGenerator<Uint8Array> {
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
        // Its turn to be unpacked, given back once it has all been taken.
        await holding.take(c.raw);
        try {
          yield c.id;
          yield contentOf(c, stored);
        } finally {
          holding.give(c.raw);
        }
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

/// The most bytes of directories one `fetch/trees` hands back, past the first: with `IDS_MAX`
/// directories at most, what one read makes the repository look up and the Worker read.
const TREES_BYTES_MAX = 8 << 20;

/// The directories `roots` (found in the repository) and those below them, a level at a time, as
/// far as one answer goes: `IDS_MAX` directories in all, the roots counted, and `TREES_BYTES_MAX`
/// bytes past the first (round 29: one id named the top of 200,401 directories, and one answer
/// looked up and handed back every one of them, 19 MB in 27 to 34 s on `cf dev`, while every other
/// request of the repository waited). Read from the bucket a span of a pack at a time, as contents
/// are, and handed on as they are read.
async function* treesBelow(env: Env, repo: DurableObjectStub<Repo>, roots: Placed[]): AsyncGenerator<Uint8Array> {
  const seen = new Set(roots.map((c) => hex(c.id)));
  let level = roots;
  let count = 0;
  let bytes = 0;
  while (level.length > 0) {
    if (level.some((c) => !c.pack || c.raw !== undefined)) throw new Error("a directory is not in a pack as it is");
    const next = new Map<string, Uint8Array>();
    const contents = keptContents(env, level, false);
    try {
      for (let id = await contents.next(); !id.done; id = await contents.next()) {
        const tree = (await contents.next()).value as Uint8Array;
        if (count >= IDS_MAX || (count > 0 && bytes + tree.length > TREES_BYTES_MAX)) return;
        count++;
        bytes += tree.length;
        yield tree;
        // Checked when it came in: only the directories it names are looked for.
        for (const id of dirsOf(tree)) {
          const key = hex(id);
          if (!seen.has(key)) {
            seen.add(key);
            next.set(key, id);
          }
        }
      }
    } finally {
      await contents.return(undefined);
    }
    // No more looked up than the answer can still hand back. A directory below one handed over
    // is one, and in the repository: it was refused unless it was (`adopt/trees`).
    const wanted = [...next.values()].slice(0, IDS_MAX - count);
    if (wanted.length === 0) return;
    level = await repo.where(wanted);
    if (level.length !== wanted.length) throw new Error("a directory below one handed over is not in the repository");
  }
}

/// All of `keptContents` at once, for an answer that carries few (`inline`, a megabyte at most).
async function readPacked(env: Env, found: Placed[], z: boolean): Promise<Uint8Array[]> {
  const out: Uint8Array[] = [];
  for await (const part of keptContents(env, found, z)) out.push(part);
  return out;
}

/// An answer of frames, made as it is read: `head` if there is one, then each of `parts`. Nothing
/// is made before the asker reads, and no more than a piece ahead of what it read.
function streamedFrames(head: Uint8Array | null, parts: AsyncIterator<Uint8Array>, holding?: Holding): ReadableStream<Uint8Array> {
  async function* frames(): AsyncGenerator<Uint8Array> {
    try {
      if (head) yield framed([head]);
      for (let part = await parts.next(); !part.done; part = await parts.next()) {
        yield new Uint8Array(new Uint32Array([part.value.length]).buffer);
        yield part.value;
      }
    } finally {
      await parts.return?.(undefined);
    }
  }
  return streamOf(frames(), holding);
}

/// How many changes an answer looks at before it lets other requests go between.
const CHANGES_BETWEEN_TURNS = 16_384;

/// The contents the commits `since` a position name, to be handed over with them, up to `budget`
/// bytes as kept: the last version of each path first, newest commit first, and then the versions
/// between (a workspace beside Git wants those too, for Git's id of each commit). A content kept by
/// itself is large and not among them, nor is a directory set whole or another repository's commit,
/// nor what the asker `sent`. The large ones are named (`direct`), so that the asker fetches each
/// by itself without first asking which they are.
async function inlined(
  repo: DurableObjectStub<Repo>,
  since: { path: Uint8Array; entry: { mode: number; id: Uint8Array } | null }[][],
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
  let looked = 0;
  for (const step of [...since].reverse()) {
    for (const change of step) {
      if (++looked % CHANGES_BETWEEN_TURNS === 0) await new Promise((done) => setTimeout(done, 0));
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
/// The pack reader, compiled once for the isolate; each pack is read in an instance of its own.
const readPack = packReading(compiledPackreader);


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
/// Well formed is as nv writes it: no byte-order mark, and each object has the keys nv gives it
/// and no other (seventy-fourth round: a mark, and a `__proto__` key, were taken). Nor is it
/// spelled any other way than nv spells it, written out again as parsed, byte for byte: a key
/// given twice, `33188.0` for a mode, a space nv does not write, are refused; and no path is
/// stated twice (seventy-fifth round: such a push was answered 409 and kept aside, as a clash).
function statement(bytes: Uint8Array): Attested | null {
  let value: unknown;
  try {
    const said = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
    value = JSON.parse(said);
    if (JSON.stringify(value) !== said) return null;
  } catch {
    return null;
  }
  const keys = (o: unknown, ...names: string[]) =>
    typeof o === "object" && o !== null && !Array.isArray(o) && Object.keys(o).length === names.length && names.every((n) => Object.hasOwn(o, n));
  const entry = (e: unknown): e is Stated | null =>
    e === null || (keys(e, "mode", "id") && typeof (e as Stated).mode === "number" && typeof (e as Stated).id === "string" && /^[0-9a-f]{64}$/.test((e as Stated).id));
  const v = value as Attested;
  const ok =
    keys(v, "union", "attributes") && Array.isArray(v.union) && Array.isArray(v.attributes) && v.union.length <= 1000 && v.attributes.length <= 10_000 &&
    v.union.every((u) => keys(u, "path", "base") && typeof u.path === "string" && entry(u.base)) &&
    v.attributes.every((a) => keys(a, "path", "entry") && typeof a.path === "string" && (a.path === ".gitattributes" || a.path.endsWith("/.gitattributes")) && entry(a.entry));
  const once = (paths: string[]) => new Set(paths).size === paths.length;
  // Each name held to what a tree may have, as a commit's are (ninety-fourth round: stated at
  // `.git/...`, `../...` or 2,000 bytes long, the push landed and the stated content was kept).
  const named = (path: string) => pathOk(new TextEncoder().encode(path));
  return ok && v.union.every((u) => named(u.path)) && v.attributes.every((a) => named(a.path)) && once(v.union.map((u) => u.path)) && once(v.attributes.map((a) => a.path))
    ? { union: v.union.map((u) => ({ path: u.path, base: u.base })), attributes: v.attributes.map((a) => ({ path: a.path, entry: a.entry })) }
    : null;
}

/// How large a file the server merges by union, and how often it makes a merge again where the
/// ref moved while it was made.
const MERGE_LIMIT = 256 * 1024;
const MERGE_ATTEMPTS = 16;
const MERGE_PUSH_LIMIT = 1024 * 1024;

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
  sending: Uint8Array | null,
): Promise<Landed | { status: "withdrawn" } | null> {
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
    const planned = new Map(plan.paths.map((p) => [p.path, p]));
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
        const p = planned.get(path);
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
      const encoded = encode({ ...commit, rest: unsigned(commit.rest), parents: [previous, ...commit.parents.slice(1)], changes });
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
    const landed = await repo.landMerged(ref, chain, made, plan.tipSeq, plan.paths.map((p) => p.path), placed, after, bearer, PAGE, sending);
    if ("moved" in landed) continue;
    if (landed.status === "withdrawn") return { status: "withdrawn" };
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
async function asker(request: Request, env: Env, git = false): Promise<{ admin: boolean; hash: string } | Response> {
  const admin = (env as { NV_ADMIN?: string }).NV_ADMIN ?? "";
  if (admin.length < ADMIN_AT_LEAST) {
    return json({ error: `this server was given no key of its own (the secret NV_ADMIN, ${ADMIN_AT_LEAST} characters or more): it takes nothing until it has one` }, 503);
  }
  const sent = request.headers.get("authorization") ?? "";
  // Git, which keeps no bearer's key, sends one as the password of Basic; the name is anyone's.
  const basic = git ? /^Basic ([A-Za-z0-9+/]{1,1024}={0,2})$/.exec(sent) : null;
  let password: string | null = null;
  if (basic) {
    try {
      const pair = atob(basic[1]!);
      password = pair.slice(pair.indexOf(":") + 1);
    } catch {
      password = null;
    }
  }
  const said = basic ? (password !== null && /^[\x21-\x7e]{1,512}$/.test(password) ? [sent, password] : null) : /^Bearer ([\x21-\x7e]{1,512})$/.exec(sent);
  if (git && !said) return gitText(401, "a request bears a key: the password of Basic, or `Authorization: Bearer <key>` (`git -c http.extraHeader=...`)", { "www-authenticate": 'Basic realm="nv"' });
  // Two `Authorization` headers come as one, joined by `, `, which no key has in it: which of them
  // was meant is not the server's to guess (round 31). (`cf dev` keeps the first alone: Node drops
  // the second before the Worker sees it.)
  if (!said && sent.includes(", ")) return json({ error: "a request bears one key, in one `Authorization: Bearer <key>`" }, 400);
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

/// An owner's or a repository's name: 1 to 100 lowercase letters, digits, `.`, `_` and `-`,
/// starting with a letter, a digit or `_`, not ending with `.`, with no `..`. Nothing in it is
/// folded or normalized into anything else, by a file system or a person (round 30: a name with a
/// NUL, a line end, a zero-width space or 3,000 letters in it made a repository, and `qé` and `qe`
/// with a combining accent were two). A repository in use under a name of ASCII letters of either
/// case, made before names were held to this, is still reached by it: only a new one is refused.
const NAME_PART = /^[a-z0-9_](?:[a-z0-9_.-]{0,98}[a-z0-9_-])?$/;
const OLD_NAME_PART = /^[A-Za-z0-9_](?:[A-Za-z0-9_.-]{0,98}[A-Za-z0-9_-])?$/;
/// The object that knows what each key is in every repository: under a name no repository may
/// have (one has `/`), so that no request reaches it but the grants and revocations above.
const KEY_INDEX = "keys:index";

const NAME_RULE =
  "a repository is named /<owner>/<repo>, each 1 to 100 lowercase letters, digits, `.`, `_` and `-`, starting with a letter, a digit or `_`, not ending with `.`, with no `..`";
function naming(owner: string, repository: string): "new" | "old" | null {
  const parts = [owner, repository];
  if (parts.some((part) => part.includes(".."))) return null;
  if (parts.every((part) => NAME_PART.test(part))) return "new";
  if (parts.every((part) => OLD_NAME_PART.test(part))) return "old";
  return null;
}

/// A position a ref has not come to: refs only go forward, and nobody was told of one past its end
/// (round 32: `after=4294967297` was taken by a push and a log of a ref at position 1).
const pastTheEnd = (seq: number) => `\`after\` is past the end of the ref, which is at position ${seq}`;

/// Whether a key that may do `has` may do `needs`.

/// A refusal Git shows its user: as text, each line after `remote: `.
function gitText(status: number, message: string, headers: Record<string, string> = {}): Response {
  return new Response(`${message}\n`, { status, headers: { "content-type": "text/plain; charset=utf-8", ...headers } });
}

/// How large a request of Git's may be, unpacked: wants and haves, 50 bytes each.
const GIT_REQUEST_MAX = 4 << 20;

/// Git's smart HTTP, reading (`src/git.ts`): `GET info/refs?service=git-upload-pack` and
/// `POST git-upload-pack`, by protocol version 2. A key that may read the repository reads it this
/// way too; Git does not push here.
async function gitAnswer(request: Request, env: Env, repo: DurableObjectStub<Repo>, name: string, named: "new" | "old", what: string, url: URL): Promise<Response> {
  const who = await asker(request, env, true);
  if (who instanceof Response) return who;
  if (named === "old" && !(await repo.inUse())) return gitText(400, NAME_RULE);
  let still: (() => Promise<boolean>) | undefined;
  if (!who.admin) {
    const may = await repo.may(who.hash);
    // A key that opens nothing is one Git should ask again for, as Basic asks.
    if (!may) return gitText(401, `this key opens nothing in ${name}`, { "www-authenticate": 'Basic realm="nv"' });
    if (!enough(may, "read")) return gitText(403, `this key (\`${may}\`) may not read ${name}`);
    still = async () => enough(await repo.may(who.hash), "read");
  }
  const service = what === "info" ? url.searchParams.get("service") : what;
  if (service === "git-receive-pack") {
    return gitText(403, `Git does not push to this server: push with nv (\`nv push\`), from a workspace beside this Git repository (\`nv adopt\`)`);
  }
  if (service !== "git-upload-pack") return gitText(400, "this server speaks Git's smart HTTP alone: `info/refs?service=git-upload-pack`");
  if (!/(^|:)version=2(:|$)/.test(request.headers.get("git-protocol") ?? "")) {
    return gitText(400, "this server speaks version 2 of Git's protocol alone: Git 2.26 or later, or `git -c protocol.version=2`");
  }
  const reading = readingOf(env, repo);
  const headers = { "cache-control": "no-cache" };
  if (what === "info") return new Response(advertisement(), { headers: { ...headers, "content-type": "application/x-git-upload-pack-advertisement" } });
  const result = { ...headers, "content-type": "application/x-git-upload-pack-result" };
  let body = await readBody(request, { ...BODY, max: GIT_REQUEST_MAX }, still);
  const encoding = request.headers.get("content-encoding");
  if (encoding === "gzip") body = await gunzip(body, GIT_REQUEST_MAX);
  else if (encoding !== null && encoding !== "identity") return gitText(415, "a request is sent as it is, or gzipped");
  try {
    const { name: verb, args } = command(body);
    if (verb === "ls-refs") return new Response(await lsRefs(reading, args), { headers: result });
    if (verb === "fetch") return new Response(await fetchPack(reading, args), { headers: result });
    throw new GitRefusal(`this server does not speak \`${verb.slice(0, 64)}\``);
  } catch (error) {
    if (error instanceof GitRefusal) return new Response(refusal(error.message), { headers: result });
    throw error;
  }
}

async function gunzip(bytes: Uint8Array, max: number): Promise<Uint8Array> {
  const reader = new Blob([bytes]).stream().pipeThrough(new DecompressionStream("gzip")).getReader();
  const parts: Uint8Array[] = [];
  let length = 0;
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      length += value.length;
      if (length > max) {
        await reader.cancel();
        throw new BodyRefused(413, `a request of Git's is ${max} bytes at most, unpacked`);
      }
      parts.push(value);
    }
  } catch (error) {
    if (error instanceof BodyRefused) throw error;
    throw new BodyRefused(400, "a request said to be gzipped is not");
  }
  const out = new Uint8Array(length);
  parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
}

/// 1st, 2nd, 3rd, 4th, 11th, 12th, 13th, 21st: a commit's place in a push, as a refusal says it.
function ordinal(n: number): string {
  const teen = n % 100 >= 11 && n % 100 <= 13;
  return `${n}${teen ? "th" : (["th", "st", "nd", "rd"][n % 10] ?? "th")}`;
}

const worker = {
  async fetch(request: Request, given: Env): Promise<Response> {
    const env: Env = { ...given, OBJECTS: answering(given.OBJECTS) };
    const url = new URL(request.url);
    let parts: string[];
    try {
      parts = url.pathname.split("/").filter(Boolean).map(decodeURIComponent);
    } catch {
      return json({ error: "a part of that address is not a well-formed escape" }, 400);
    }
    // `gh`, as it asks a GitHub Enterprise host (`docs/comm.md`, "Through `gh`"): `/api/graphql`
    // and `/api/v3/`, of which only the roots `gh` reads (`meta`, `user`, `repos`) are its, as
    // none of them is an operation here: a repository of the owner `api` is reached as it was.
    if (parts[0] === "api" && (parts.length <= 2 || (parts[1] === "v3" && ["meta", "user", "repos"].includes(parts[2]!)))) {
      const admin = (env as { NV_ADMIN?: string }).NV_ADMIN ?? "";
      if (admin.length < ADMIN_AT_LEAST) return json({ message: `this server was given no key of its own (the secret NV_ADMIN, ${ADMIN_AT_LEAST} characters or more): it takes nothing until it has one` }, 503);
      const repos = env.REPO as unknown as DurableObjectNamespace<Repo>;
      try {
        return await ghAnswer(request, url, {
          stub: (owner, name) => (naming(owner, name) ? repos.get(repos.idFromName(`${owner}/${name}`)) : null),
          index: repos.get(repos.idFromName(KEY_INDEX)),
          read: (placed) => read(env, placed),
          direct: async (c) => {
            const object = await env.OBJECTS.get(`objects/${hex(c.id)}`);
            if (!object) throw new Error(`content ${hex(c.id)} is not in the bucket`);
            return object.body;
          },
          differ: merger,
          self: (asked) => worker.fetch(asked, given),
          body: (asked, max) => readBody(asked, { ...BODY, max }),
          who: async (key) => {
            const hash = await keyHash(key);
            return { admin: hash === (await adminHash(admin)), hash };
          },
        });
      } catch (error) {
        if (error instanceof BodyRefused) return json({ message: error.message }, error.status);
        if (error instanceof Busy || error instanceof Unavailable || passing(error)) {
          return new Response(JSON.stringify({ message: error instanceof Error ? error.message : String(error) }), { status: 503, headers: { "content-type": "application/json", "retry-after": "1" } });
        }
        throw error;
      }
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
    // Git's smart HTTP: `info/refs` and the services, which name nothing after them.
    const git = (request.method === "GET" && what === "info" && arg === "refs") || (request.method === "POST" && (what === "git-upload-pack" || what === "git-receive-pack") && arg === "");
    if (!owner || !repository || !what || (!arg && !git)) return json({ error: "expected /<owner>/<repo>/<operation>/<name>" }, 404);
    const named = naming(owner, repository);
    if (!named) return json({ error: NAME_RULE }, 400);
    // Each parameter said once, but `under`, which names as many directories as a client sees:
    // which of two a request meant is not the server's to guess (round 30: `commits=1&commits=5000`
    // was a push of one commit, and `commits=5000&commits=1` was refused as too many).
    const said_ = new Set<string>();
    for (const key of url.searchParams.keys()) {
      if (key === "under") continue;
      if (said_.has(key)) return json({ error: `a parameter is said once, and \`${key.slice(0, 32)}\` is said more than once` }, 400);
      said_.add(key);
    }
    const takes = PARAMETERS[`${request.method} ${what}`];
    const unknown = takes ? [...new Set(url.searchParams.keys())].find((key) => !takes.includes(key)) : undefined;
    if (takes && unknown !== undefined) {
      return json({ error: `\`${what}\` takes ${takes.length > 0 ? takes.map((t) => `\`${t}\``).join(", ") : "no parameters"}, not \`${unknown.slice(0, 32)}\`` }, 400);
    }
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
    // A sending of a push is named by 16 bytes the pusher chose, in hex: what it may withdraw.
    const sendingSaid = url.searchParams.get("sending");
    if (sendingSaid !== null && !/^[0-9a-f]{32}$/.test(sendingSaid)) return json({ error: "`sending` names a sending of a push: 32 lowercase hex digits" }, 400);
    const sending = sendingSaid === null ? null : unhex(sendingSaid);
    // A switch is on or off, and nothing else (round 32: `stated=yes` was taken for off).
    for (const flag of ["z", "stated", "ff"]) {
      const value = url.searchParams.get(flag);
      if (value !== null && value !== "0" && value !== "1") return json({ error: `\`${flag}\` is 1 or 0` }, 400);
    }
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
      // Each one an id, or the request is refused: one passed over would be answered as one the
      // repository does not have (round 29).
      if (!ids.every((id) => /^[0-9a-f]{64}$/.test(id))) throw new Error("an id is 64 lowercase hex digits, one to a line");
      return ids.map(unhex);
    };
    // The answer to a push that landed: all it missed, however many answers from the repository
    // that takes, made a page at a time as the asker reads it; the commits it sent without their
    // bytes. Where the repository's commits it missed are 16 MiB at most, with the contents they
    // name, as `since` hands them over; where they are more, in JSON alone, which the asker
    // fetches the contents of after (a review of mizchi/newvcs#49: a push from behind forty
    // commits of 4 MiB held them all in the Worker, more than a Worker has).
    const landedAnswer = (result: Landed, sent: { id: Uint8Array }[], own: Set<string>) => {
      const { since: first, again, ...rest } = result;
      // The push's own commits are the last of the ref's; those that landed as they were sent are
      // written from their ids alone (round 29: a push of 80,000 commits read them all back from
      // the repository, to hand them back to the writer that had just sent them). Not where they
      // were on the ref before: the ref may have gone on past them, and all of it is handed over.
      let mine = 0;
      while (!again && mine < result.commits.length && own.has(result.commits[result.commits.length - 1 - mine]!)) mine++;
      const known = result.commits.slice(result.commits.length - mine).map((id, i) => ({ seq: result.seq - mine + 1 + i, id }));
      const after = first.length > 0 ? first[0]!.seq - 1 : result.seq;
      return commitsAnswer(env, repo, arg, {
        after: Math.min(after, result.seq - mine),
        upto: again ? Number.MAX_SAFE_INTEGER : result.seq - mine,
        first,
        budget: Number.MAX_SAFE_INTEGER,
        known: first.length > 0 ? known : [],
        // Landed by an earlier push, the answer says so: the writer is told it was there already,
        // not that it landed now (mizchi/newvcs#85: a fork was told its parent's push was its own).
        rest: () => (again ? { ...rest, again } : rest),
        inline,
        sent: new Set(sent.map((c) => hex(c.id))),
        // Sent again, the answer is the one the push got: what the pusher sent goes by its id
        // alone, wherever the ref has it (seventy-third round: each came back with its bytes).
        has: again ? own : undefined,
        under,
        inlineUpTo: RPC_MAX,
      });
    };
    try {
      if (git) return await gitAnswer(request, env, repo, name, named, what, url);
      // Who asks, before anything is read of what they sent.
      const who = await asker(request, env);
      if (who instanceof Response) return who;
      const reading = async (stub: DurableObjectStub<Repo>) => who.admin || enough(await stub.may(who.hash), "read");
      // Who asks, as the repository's own writes ask again whether they still may: `null` for the server's key.
      const bearer = who.admin ? null : who.hash;
      // A name a new repository may not have names one only where it is in use: asked of it
      // once who asks is known, and without making it.
      if (named === "old" && !(await repo.inUse())) return json({ error: NAME_RULE }, 400);
      if (what === "keys") {
        if (!who.admin) return json({ error: "keys are made and taken back with the server's own key" }, 403);
        if (request.method === "GET" && arg === "all") return json(await repo.granted());
        if (arg === "all" || !/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(arg)) return json({ error: "a key's label is 1 to 64 letters, digits, `.`, `_` and `-`, starts with a letter or a digit, and is not `all`" }, 400);
        // What the server's own key does is recorded as `server`'s: a key given that label would
        // be taken for it, in what it declares, pushes and is said to have sent (fifty-fifth round).
        if (request.method === "POST" && arg.toLowerCase() === "server") return json({ error: "`server` is what the server's own key is recorded as: give this key another label" }, 400);
        // What each key is in every repository: asked before a grant, told after one.
        const index = repos.get(repos.idFromName(KEY_INDEX));
        const settle = async (hash: string | null) => {
          if (hash !== null) await index.settle(hash, name, await repo.may(hash));
        };
        const was = await repo.hashOf(arg);
        if (request.method === "DELETE") {
          const taken = await repo.revoke(arg);
          await settle(was);
          if (!taken) return json({ error: "no key has that label" }, 404);
          // Its tokens for Git's readers are revoked before this is answered (`docs/artifacts.md`).
          // Set to be revoked as it was taken back, those of a request killed here are the alarm's.
          const unconfirmed = await repo.mirrorRevokeStale(arg);
          return unconfirmed > 0 ? json({ revoked: arg, tokens: { unconfirmed } }) : new Response(null, { status: 204 });
        }
        if (request.method !== "POST") return json({ error: "method not allowed" }, 405);
        const may = url.searchParams.get("may") as May | null;
        if (!may || !KINDS.includes(may)) return json({ error: `a key may \`read\`, \`write\`, or be a \`worker\`, a \`checker\`, a \`supervisor\` or a \`commenter\`: ?may=${JSON.stringify(may ?? "").slice(1, -1).slice(0, 64)}` }, 400);
        // A key someone has already, known here by its hash, for a second repository; or a new
        // one, said once in this answer and kept nowhere.
        const known = url.searchParams.get("hash");
        if (known !== null && !/^[0-9a-f]{64}$/.test(known)) return json({ error: "a key's hash is 64 hex digits, as `keys/all` lists it" }, 400);
        // The server's own key is no repository's: granted, it would be taken for a key of one
        // there and in the index of keys, while all it does is still recorded as `server`'s
        // (fifty-eighth round).
        if (known !== null && known === (await adminHash((env as { NV_ADMIN?: string }).NV_ADMIN ?? ""))) {
          return json({ error: "that is the server's own key: it may do everything already, and is granted nothing" }, 400);
        }
        const key = known === null ? `nv_${hex(crypto.getRandomValues(new Uint8Array(32)))}` : null;
        const hash = known ?? (await keyHash(key!));
        const conflicts = await index.claim(hash, name, may);
        if (conflicts.length > 0) {
          return json(
            {
              error: `that key is granted in ${conflicts.join(", ")}: a checker's key runs candidates' code, so it is granted nothing but \`checker\` anywhere, and no other key is made a checker's. Nothing was granted.`,
            },
            409,
          );
        }
        const other = await repo.grant(arg, hash, may);
        await settle(hash);
        if (was !== hash) await settle(was);
        if (other !== null) {
          if (key !== null) throw new Error("a key just made is under another label already");
          return json({ error: `that key is \`${other}\` here already: take it back first, or grant it again as \`${other}\`` }, 409);
        }
        // The tokens of the key the label had are revoked before this is answered.
        const unconfirmed = await repo.mirrorRevokeStale(arg);
        const tokens = unconfirmed > 0 ? { tokens: { unconfirmed } } : {};
        return key === null ? json({ label: arg, may, hash, ...tokens }) : json({ label: arg, may, hash, key, ...tokens });
      }
      // A ref's rule and the policies checks run under are the server's key's to set, as keys are.
      if (what === "rule" || what === "policy") {
        if (!who.admin) return json({ error: `a ref's rule and an approved policy are set with the server's own key` }, 403);
        if (what === "rule") {
          if (!refOk(arg)) return json({ error: "that is not a name for a ref" }, 400);
          if (request.method === "DELETE") return (await repo.setRule(arg, null), new Response(null, { status: 204 }));
          if (request.method !== "POST") return json({ error: "method not allowed" }, 405);
          // Issues and pull requests (`docs/comm.md`): put on a ref with no commit yet.
          if (url.searchParams.get("rule") === COMM) {
            const why = await repo.commRule(arg);
            return why === null ? json({ ref: arg, rule: COMM }) : json({ error: why }, 409);
          }
          if (url.searchParams.get("rule") !== PROMOTED) return json({ error: `the rule a ref may be under is \`${PROMOTED}\` or \`${COMM}\`: ?rule=${PROMOTED}` }, 400);
          if (!(await repo.setRule(arg, PROMOTED))) return json({ error: await repo.unstarted(arg) }, 409);
          return json({ ref: arg, rule: PROMOTED });
        }
        if (!/^[0-9a-f]{64}$/.test(arg)) return json({ error: "a policy is named by its id: 64 lowercase hex digits" }, 400);
        if (request.method === "DELETE") return (await repo.retire(arg)) ? new Response(null, { status: 204 }) : json({ error: "no such policy is approved" }, 404);
        if (request.method !== "POST") return json({ error: "method not allowed" }, 405);
        await repo.approve(arg);
        return json({ policy: arg });
      }
      // The rule of the ref a push or a withdrawal is to, asked once: a write to a ref under the
      // rule `comm` is a comment's, which a commenter's key may make.
      const rule = request.method === "POST" && (what === "push" || what === "withdraw") ? await repo.rule(arg) : null;
      // A push that is meant for a ref under a rule says so, and is refused before its body is
      // read where the ref is not: one made by the server for `gh` lands as an issue's or not at
      // all. Taken away while it is on its way, the rule is asked again where it lands.
      const ruleSaid = what === "push" ? url.searchParams.get("rule") : null;
      if (ruleSaid !== null && ruleSaid !== (rule ?? "none")) return json({ error: `\`${arg}\` is not under the rule \`${ruleSaid.slice(0, 32)}\`` }, 412);
      const writes =
        (request.method === "POST" && (what === "push" || what === "adopt" || what === "scope" || what === "withdraw")) ||
        (request.method === "PUT" && what === "objects") ||
        (request.method === "DELETE" && what === "scope");
      const needs: Need = writes
        ? rule === COMM
          ? "comment"
          : "write"
        : request.method === "POST" && (what === "pin" || what === "promote" || what === "say")
          ? "supervise"
          : request.method === "POST" && what === "check"
            ? "check"
            : "read";
      if (!who.admin) {
        const may = await repo.may(who.hash);
        if (!enough(may, needs)) {
          const not = needs === "write" || needs === "comment" ? "write to it" : needs === "check" ? "record a check in it" : "pin, promote or say anything in it";
          return json({ error: may ? `this key (\`${may}\`) may read ${name} and not ${not}` : `this key opens nothing in ${name}` }, 403);
        }
        still = async () => enough(await repo.may(who.hash), needs);
      }
      // A push to a ref only promotion moves is refused before its body is read, whoever sends it.
      if (request.method === "POST" && what === "push" && rule === PROMOTED) return json({ error: promotedOnly(arg), rule: PROMOTED }, 403);
      const answered = (answer: Answer) => json(answer.body, answer.status);
      const hex64 = (value: string | null) => (value !== null && /^[0-9a-f]{64}$/.test(value) ? value : null);
      const candidateId = () => (/^[1-9][0-9]{0,15}$/.test(arg) ? Number(arg) : null);
      if (what === "pin" && request.method === "POST") {
        const source = url.searchParams.get("from");
        const [commit, expect, policy] = ["commit", "expect", "policy"].map((k) => hex64(url.searchParams.get(k)));
        if (!refOk(arg) || !source || !refOk(source)) return json({ error: "a candidate is pinned for a ref, `from` another ref" }, 400);
        if (!commit || !expect || !policy) return json({ error: "`commit`, `expect` and `policy` are each an id: 64 lowercase hex digits" }, 400);
        const pr = url.searchParams.get("pr");
        if (pr !== null && !/^[1-9][0-9]{0,15}$/.test(pr)) return json({ error: "a pull request is named by its number" }, 400);
        return answered(await repo.pin(who.admin ? null : who.hash, arg, source, commit, expect, policy, pr === null ? null : Number(pr)));
      }
      if (what === "candidate" && request.method === "GET") {
        const id = candidateId();
        return id === null ? json({ error: "a candidate is named by its number" }, 400) : answered(await repo.candidate(id));
      }
      if (what === "check" && request.method === "POST") {
        const id = candidateId();
        const attempt = url.searchParams.get("attempt");
        const policy = hex64(url.searchParams.get("policy"));
        const outcome = url.searchParams.get("outcome");
        if (id === null) return json({ error: "a candidate is named by its number" }, 400);
        if (!attempt || !/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(attempt)) return json({ error: "an attempt is named by 1 to 64 letters, digits, `.`, `_` and `-`" }, 400);
        if (!policy) return json({ error: "`policy` is an id: 64 lowercase hex digits" }, 400);
        if (outcome !== "pass" && outcome !== "fail") return json({ error: "`outcome` is `pass` or `fail`" }, 400);
        return answered(await repo.check(who.admin ? null : who.hash, id, attempt, policy, outcome));
      }
      if (what === "promote" && request.method === "POST") {
        const id = candidateId();
        if (id === null) return json({ error: "a candidate is named by its number" }, 400);
        // A candidate pinned for a pull request lands a `merge` on `comm` as it is promoted: its
        // content is written first, so that nothing names it before it is there.
        const merge = await repo.mergeFileOf(id);
        const staged = merge ? hex(blobId(merge)) : null;
        if (merge) {
          const key = `objects/${staged}`;
          if (!(await env.OBJECTS.head(key))) await env.OBJECTS.put(key, merge);
        }
        return answered(await repo.promote(who.admin ? null : who.hash, id, staged));
      }
      if (what === "say" && request.method === "POST") {
        const about = url.searchParams.get("candidate");
        if (about !== null && !/^[1-9][0-9]{0,15}$/.test(about)) return json({ error: "a candidate is named by its number" }, 400);
        if (!/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(arg)) return json({ error: "what is said is said to a key's label" }, 400);
        const said = await readBody(request, { ...BODY, max: SAY_MAX }, still);
        const text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(said);
        return answered(await repo.say(who.admin ? null : who.hash, arg, about === null ? null : Number(about), text));
      }
      if (what === "provenance" && request.method === "GET") {
        const id = hex64(arg);
        if (!id) return json({ error: "a commit is named by its id: 64 lowercase hex digits" }, 400);
        const found = await repo.provenance(unhex(id));
        return found ? json(found) : json({ error: "no commit was sent here as that id and landed as another, nor landed as that id from another" }, 404);
      }
      // A push not heard back from, asked after by the last commit it sent (`?sent=<id>`) and the
      // sending it named (`?sending=`): landed, or that sending withdrawn so that it never lands.
      // It has no body (seventy-fifth round: one was taken, and passed over).
      if (what === "withdraw") {
        if (request.method !== "POST") return json({ error: "method not allowed" }, 405);
        if (!refOk(arg)) return json({ error: "that is not a name for a ref" }, 400);
        const sent = hex64(url.searchParams.get("sent"));
        if (!sent) return json({ error: "`sent` is the id of the last commit the push sent: 64 lowercase hex digits" }, 400);
        if (!sending) return json({ error: "`sending` names the sending to withdraw, as the push named it: 32 lowercase hex digits" }, 400);
        const length = request.headers.get("content-length");
        if (request.body !== null && length !== "0") return json({ error: "a withdrawal has no body" }, 400);
        const answer = await repo.withdraw(who.admin ? null : who.hash, arg, unhex(sent), sending);
        // Refused for the ref's rule, it says so, as a push's refusal does: it is not the key's.
        if ("error" in answer) return json(answer.rule ? { error: answer.error, rule: answer.rule } : { error: answer.error }, answer.status);
        return json(answer);
      }
      // Which of the commits on a ref the sendings named landed there, by the names a workspace
      // gave its own sendings: what it may take back off the ref as its own (ninety-ninth round).
      // A read: knowing the name of a sending is what it takes to be told about it.
      if (what === "own") {
        if (request.method !== "POST") return json({ error: "method not allowed" }, 405);
        if (!refOk(arg)) return json({ error: "that is not a name for a ref" }, 400);
        const lines = [...new Set(new TextDecoder().decode(await idList(65)).split("\n").filter(Boolean))];
        if (lines.length > IDS_MAX) throw tooMany();
        const sendings = lines.filter((line) => /^[0-9a-f]{32}$/.test(line));
        const ids = lines.filter((line) => /^[0-9a-f]{64}$/.test(line));
        if (sendings.length + ids.length !== lines.length) {
          return json({ error: "one to a line: the name of a sending (32 lowercase hex digits) or a commit's id (64)" }, 400);
        }
        return json({ own: await repo.own(arg, sendings.map(unhex), ids.map(unhex)) });
      }
      if (what === "scope") {
        if (!refOk(arg)) return json({ error: "that is not a name for a ref" }, 400);
        if (request.method === "GET") return json({ ref: arg, held: await repo.scopes(arg) });
        if (request.method === "DELETE") return (await repo.release(who.admin ? null : who.hash, arg), new Response(null, { status: 204 }));
        if (request.method !== "POST") return json({ error: "method not allowed" }, 405);
        const ttlSaid = url.searchParams.get("ttl");
        if (ttlSaid !== null && !/^[1-9][0-9]{0,5}$/.test(ttlSaid)) return json({ error: `\`ttl\` is a number of seconds from 1 to ${SCOPE_TTL_MAX}` }, 400);
        const ttl = ttlSaid === null ? SCOPE_TTL : Number(ttlSaid);
        if (ttl > SCOPE_TTL_MAX) return json({ error: `\`ttl\` is a number of seconds from 1 to ${SCOPE_TTL_MAX}` }, 400);
        const said = await readBody(request, { ...BODY, max: SCOPE_PATHS * (MAX_PATH + 1) }, still);
        let lines: string[];
        try {
          lines = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(said).split("\n");
        } catch {
          return json({ error: "paths are declared as UTF-8 text, one to a line" }, 400);
        }
        if (lines[lines.length - 1] === "") lines.pop();
        const paths = [...new Set(lines)].sort();
        if (paths.length === 0 || paths.length > SCOPE_PATHS) return json({ error: `a declaration names 1 to ${SCOPE_PATHS} paths, one to a line` }, 400);
        const wrong = paths.find((p) => !pathOk(new TextEncoder().encode(p)));
        if (wrong !== undefined) return json({ error: `\`${wrong}\` is not a path a tree may have` }, 400);
        // Nor one a push is refused for: a file Git reads, made a directory (fifty-fifth round).
        for (const path of paths) {
          const said = pathSaid(path);
          if (said) return json({ error: said }, 400);
        }
        return answered(await repo.scope(who.admin ? null : who.hash, arg, paths, ttl));
      }
      if (what === "token") {
        // A read token of the mirror's Artifacts repository, for Git to fetch with: for a key that
        // may read, for an hour, revoked when the key is taken back (`docs/artifacts.md`).
        if (arg !== "read") return json({ error: "a token is `token/read`: a write token is the mirror's own" }, 404);
        if (request.method !== "POST") return json({ error: "a token is asked for with POST" }, 405);
        if (!(await reading(repo))) return json({ error: "this key may not read this repository" }, 403);
        const handed = await repo.mirrorToken(who.admin ? null : who.hash);
        if (handed.kind === "not mirrored") return json({ error: "this repository is not mirrored to Artifacts" }, 404);
        if (handed.kind === "no binding") return json({ error: "this server has no Artifacts binding (`ARTIFACTS`)" }, 503);
        if (handed.kind === "taken back") return json({ error: "this key was taken back, or the mirror set elsewhere, while its token was made" }, 403);
        const answer = json({ remote: handed.remote, token: handed.token, expires: handed.expires });
        answer.headers.set("cache-control", "no-store");
        return answer;
      }
      if (what === "follow") {
        // A Git writer's push to the Artifacts repository the ref is mirrored to, taken in
        // (`docs/artifacts.md`, "Following Git's writes"): a fast-forward of one line, landed
        // through the push route itself.
        if (request.method !== "POST") return json({ error: "a ref is followed with POST" }, 405);
        if (!who.admin) return json({ error: "a ref is followed with the server's own key" }, 403);
        const mirrored = await repo.mirrorFollowing(arg);
        if (!mirrored) return json({ error: `\`${arg}\` is not a ref this repository mirrors to Artifacts` }, 404);
        const admin = (given as { NV_ADMIN?: string }).NV_ADMIN ?? "";
        const path = `/${encodeURIComponent(owner)}/${encodeURIComponent(repository)}/push/${arg.split("/").map(encodeURIComponent).join("/")}`;
        try {
          return json(
            await follow({
              repo,
              r: readingOf(env, repo),
              ref: arg,
              mirror: mirrored,
              target: async () => {
                const handed = await repo.mirrorToken(null);
                if (handed.kind !== "handed") throw new NotFollowed(handed.kind === "no binding" ? 503 : 409, `no token of the mirror's Artifacts repository: ${handed.kind}`);
                return { url: handed.remote, token: handed.token, fetch: (r) => mirrorTransport.fetch(r) };
              },
              readPack,
              land: (body, commits, after) =>
                worker.fetch(new Request(`${url.origin}${path}?after=${after}&commits=${commits}&ff=1`, { method: "POST", headers: { authorization: `Bearer ${admin}` }, body }), given),
            }),
          );
        } catch (error) {
          if (error instanceof NotFollowed) return json({ error: error.message }, error.status);
          throw error;
        }
      }
      if (what === "mirror") {
        // What the mirror to Artifacts has sent, for whoever may read; set, taken back and started
        // again with the server's own key alone (`docs/artifacts.md`, "The mirror").
        if (request.method === "GET" && arg === "all") {
          if (!(await reading(repo))) return json({ error: "this key may not read this repository" }, 403);
          const state = await repo.mirrorState();
          return state ? json(state) : json({ error: "this repository is not mirrored" }, 404);
        }
        if (!who.admin) return json({ error: "a mirror is set, taken back and started again with the server's own key" }, 403);
        if (arg === "all" && request.method === "PUT") {
          const to = url.searchParams.get("to") ?? "";
          if (!MIRROR_NAME.test(to)) return json({ error: "`to` names an Artifacts repository: 1 to 100 letters, digits, `.`, `-` and `_`" }, 400);
          await repo.mirrorSet(to);
          // Tokens of the repository it was set to before are revoked before this is answered.
          const unconfirmed = await repo.mirrorRevokeStale();
          return json({ ...(await repo.mirrorState()), ...(unconfirmed > 0 ? { tokens: { unconfirmed } } : {}) });
        }
        if (arg === "all" && request.method === "DELETE") {
          if (!(await repo.mirrorUnset())) return json({ error: "this repository is not mirrored" }, 404);
          const unconfirmed = await repo.mirrorRevokeStale();
          return unconfirmed > 0 ? json({ tokens: { unconfirmed } }) : new Response(null, { status: 204 });
        }
        // Any ref, `all` too: POST is only ever the start of a ref again.
        if (request.method === "POST") {
          if (!refOk(arg)) return json({ error: "that is not a name for a ref" }, 400);
          const to = url.searchParams.get("to");
          const found = url.searchParams.get("found");
          if (to === null) return json({ error: "a ref's mirror is started again naming where it goes (`to`) and, where it was found moved, at what (`found`: an id, or `none`)" }, 400);
          const started = await repo.mirrorResume(arg, to, found);
          if (started === "not stopped") return json({ error: `the mirror of \`${arg}\` has not stopped` }, 404);
          if (started === "another stop") return json({ error: `the mirror of \`${arg}\` stopped otherwise than \`to\` and \`found\` say: look at it again` }, 409);
          return json(await repo.mirrorState());
        }
        return json({ error: "the mirror is `mirror/all` (GET, PUT ?to=, DELETE) and `mirror/<ref>` (POST, to start it again)" }, 405);
      }
      if (what === "events" && request.method === "GET") {
        if (arg !== "all") return json({ error: "events are read as /events/all?after=<seq>" }, 404);
        const events = await repo.events(Math.max(0, after ?? 0));
        return json({ events, more: events.length === EVENTS_PAGE });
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
          // How many commits it carries, written as a number is written (round 29: `1.0` was
          // taken), and at most `PUSH_COMMITS_MAX`, refused before the body is read.
          const commitsSaid = url.searchParams.get("commits") ?? "1";
          if (!/^[1-9][0-9]{0,15}$/.test(commitsSaid)) return json({ error: "`commits` is how many commits a push carries: a whole number, 1 or more" }, 400);
          const count = Number(commitsSaid);
          if (count > PUSH_COMMITS_MAX) {
            return json({ error: `a push carries at most ${PUSH_COMMITS_MAX.toLocaleString("en-US")} commits: push the first of them, then the rest` }, 413);
          }
          // The commits of the push, oldest first, then the contents they name.
          const pushed = await body();
          const all = frames(pushed);
          if (all.length < count) {
            return json({ error: `a push that says \`commits=${count}\` carries ${count} commits before its contents, and this one carries ${all.length} frames in all` }, 400);
          }
          // Handed to the object as one value of frames, which crosses as its bytes: a view into the
          // request would take the whole request along, and a value for each commit cost more
          // than the commits (round 29: a push of 80,000 small commits, 15 MiB, made workerd hold
          // 450 MB more).
          const chain = framed(all.slice(0, count));
          // Their ids, for an answer that hands them back without their bytes.
          const own = new Set(all.slice(0, count).map((bytes) => hex(idOf(bytes))));
          // Each decoded, and so checked, once here, one at a time: what follows needs only what
          // they set (round 29: every one held decoded, as long as the push took).
          const links: Uint8Array[] = [];
          const dirs: Uint8Array[] = [];
          const files: Uint8Array[] = [];
          const gitReads: { path: string; kind: NonNullable<ReturnType<typeof dotfile>>; id: Uint8Array }[] = [];
          // The directories each commit names, each once: numbered by the one it is in and its
          // name, so that a path costs its own length however deep it is (`DIR_BYTES_MAX`).
          let dirBytes = 0;
          let decoded = 0;
          // How much they say and how many paths they change, read from where each says so before
          // any is decoded: a push past either is refused in the time it takes to read that.
          let changes = 0;
          for (const bytes of all.slice(0, count)) {
            const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
            const parents = bytes.length >= 4 ? view.getUint32(0, true) : 0;
            const at = 4 + 32 * parents;
            if (at + 4 > bytes.length) continue;
            const said = view.getUint32(at, true);
            if (said > COMMIT_SAID_MAX) {
              return json({ error: `a commit's header and message are at most 1 MiB (${COMMIT_SAID_MAX.toLocaleString("en-US")} bytes), and one of these is ${said.toLocaleString("en-US")}` }, 413);
            }
            if (at + 8 + said > bytes.length) continue;
            changes += view.getUint32(at + 4 + said, true);
            if (changes > PUSH_PATHS_MAX) {
              return json({ error: `a push changes at most ${PUSH_PATHS_MAX.toLocaleString("en-US")} paths over all its commits: push fewer commits at a time, or make a commit that changes more as more than one` }, 413);
            }
          }
          // And how many parts their paths have, each name on the way and the file's own, counted
          // from the bytes before anything is decoded: reading a path costs its parts (fifty-sixth
          // round: 38,000 paths 400 deep, under every other bound, held the server 26 s).
          let parts = 0;
          for (const bytes of all.slice(0, count)) {
            parts += partsOf(bytes);
            if (parts > PUSH_PARTS_MAX) {
              return json({ error: `the paths of a push have at most ${PUSH_PARTS_MAX.toLocaleString("en-US")} parts over all its commits, counting each directory on the way and the file's name: push fewer commits at a time, or make a commit that changes more as more than one` }, 413);
            }
          }
          // Of a push to a ref under the rule `comm`, every change, as it comes: a file of an issue
          // or a pull request, added, which is read below.
          const commChanges: { path: string; id: Uint8Array }[] = [];
          const commRefused = (error: string) => json({ error, rule: COMM }, 400);
          for (const [at, bytes] of all.slice(0, count).entries()) {
            const numbered = new Map<string, number>();
            // A refusal names the commit it is of, by its id and its place in the push (hundred
            // and first round: one in a hundred was refused, and nothing said which).
            let commit: ReturnType<typeof decode>;
            try {
              commit = decode(bytes);
            } catch (error) {
              return json({ error: `commit ${hex(idOf(bytes))}, the ${ordinal(at + 1)} of ${count}: ${error instanceof Error ? error.message : String(error)}` }, 400);
            }
            // A merge comes from following a Git writer, for now, which the server's own key asks
            // for: a client sends its merges as one commit on the first parent (`--flatten`), and
            // what the trees of a side line hold is checked where a follow reads them.
            if (commit.parents.length > 1 && bearer !== null) {
              return json({ error: `commit ${hex(idOf(bytes))}, the ${ordinal(at + 1)} of ${count}, is a merge: a merge is taken from the server's own key alone, as following a Git writer lands it` }, 403);
            }
            for (const c of commit.changes) {
              if (rule === COMM) {
                const path = nameText.decode(c.path);
                const wrong = commChange(path, c.entry?.mode ?? null);
                if (wrong) return commRefused(wrong);
                commChanges.push({ path, id: c.entry!.id });
              }
              let parent = 0;
              let start = 0;
              for (let i = 0; i < c.path.length; i++) {
                if (c.path[i] !== 0x2f) continue;
                const key = `${parent}/${nameText.decode(c.path.subarray(start, i))}`;
                let at = numbered.get(key);
                if (at === undefined) {
                  at = numbered.size + 1;
                  numbered.set(key, at);
                  // A directory's path is the path's bytes up to the `/` after it.
                  dirBytes += i;
                  if (dirBytes > DIR_BYTES_MAX) {
                    return json({ error: `the directories a push names come to at most 16 MiB of paths, each counted once in each commit: push fewer of them at a time` }, 413);
                  }
                }
                parent = at;
                start = i + 1;
              }
              if (!c.entry) continue;
              if (c.entry.mode !== MODE_DIR && c.entry.mode !== MODE_GITLINK) files.push(c.entry.id);
              // A link is written where its content says it leads, by every client that syncs: a
              // target no file system takes would leave the ref one nobody can sync (thirteenth round).
              if (c.entry.mode === MODE_LINK) links.push(c.entry.id);
              if (c.entry.mode === MODE_DIR) dirs.push(c.entry.id);
              // A file Git reads, `.gitmodules` or `.gitattributes` (below).
              if ((c.entry.mode & 0o170000) === 0o100000) {
                const path = nameText.decode(c.path);
                const kind = dotfile(path.split("/").pop()!);
                if (kind) gitReads.push({ path, kind, id: c.entry.id });
              }
            }
            // Decoding is work on the one thread every request here shares, as hashing is (below).
            decoded += bytes.length;
            if (decoded >= YIELD_EVERY) {
              decoded = 0;
              await new Promise((done) => setTimeout(done, 0));
            }
          }
          const stated = url.searchParams.get("stated") === "1";
          let attested: Attested | null = null;
          if (stated) {
            const said = all[count];
            if (!said) return json({ error: "a push that states its union paths says what of them" }, 400);
            attested = statement(said);
            if (!attested) return json({ error: "what a push states of its union paths is not well formed" }, 400);
          }
          // A push carries the contents its commits name, what its statement names to merge with,
          // and of a directory it sets whole, the files the repository could not find: no more of
          // them than that, counted before any is hashed (round 39: 200,000 tiny contents nothing
          // named, in 2.6 MB, were each hashed and kept while other repositories waited 6.2 s).
          const statedIds = new Set<string>();
          for (const u of attested?.union ?? []) if (u.base) statedIds.add(u.base.id);
          for (const a of attested?.attributes ?? []) if (a.entry) statedIds.add(a.entry.id);
          const sums = dirs.length > 0 ? await repo.sumsOf(dirs) : new Map<string, { files: number }>();
          const setWhole = dirs.reduce((n, id) => n + (sums.get(hex(id))?.files ?? 0), 0);
          const carried = all.length - count - (stated ? 1 : 0);
          // The files below what it sets whole count once each, not once for each path that holds
          // them (eighty-ninth round), and are asked of only where the push carries more than it
          // names.
          const room = carried > files.length + statedIds.size && dirs.length > 0 ? (await repo.filesBelow(dirs)).files : 0;
          if (carried > files.length + statedIds.size + room) {
            return json({ error: `a push carries only the contents its commits name (${(files.length + statedIds.size).toLocaleString("en-US")} here, and the files of the directories it sets whole), and this one carries ${carried.toLocaleString("en-US")}` }, 413);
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
          // What the repository is to have already, asked of it before anything is written to the
          // bucket: a push refused for it left its contents there (round 31). What it refuses
          // only as it lands (a name beside one the ref has) is asked there, once.
          {
            const sentIds = new Set(contents.map((c) => hex(c.id)));
            // Every one named: by a commit, by the statement, or as a file of a directory set
            // whole (eighty-ninth round: beside a directory set whole, any content was taken, and
            // kept readable by its id).
            {
              const named = new Set(files.map(hex));
              const unnamed = contents.filter((c) => !named.has(hex(c.id)) && !statedIds.has(hex(c.id))).map((c) => c.id);
              const stray = unnamed.length === 0 ? false : dirs.length === 0 || (await repo.filesBelow(dirs, unnamed)).not.length > 0;
              if (stray) return json({ error: "the push carries a content no commit of the push names, nor its statement of union paths, nor a directory it sets whole" }, 400);
            }
            const unsent = new Map<string, Uint8Array>();
            for (const id of files) {
              const key = hex(id);
              if (!sentIds.has(key)) unsent.set(key, id);
            }
            // A push that sends all it names and sets no directory whole asks nothing.
            const lacking = dirs.length > 0 || unsent.size > 0 ? await repo.lacks(framed(dirs), framed([...unsent.values()])) : null;
            if (lacking) return json({ error: lacking }, 400);
          }
          const sentOf = (c: Sent) => (c.raw === undefined ? c.stored : unpack(c.stored, c.raw)!);
          // The links below a directory set whole are checked too, however their contents came:
          // where the directory comes into the ref, not where a content comes in, as the same bytes
          // may be any file's (fourth pass: a note of them refused honest files, and missed adoption).
          // What a push sets whole is bounded as a whole: many directories set to one large tree
          // hold its files many times over (sixth pass: 64 of 2^22 each, in 3 KB).
          if (dirs.length > 0) {
            const total = setWhole;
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
          // Each file of an issue or a pull request read, and held to what a file of its kind may say
          // where it is; a pull request's refs asked of the repository (`docs/comm.md`).
          let comm: CommFiles | null = null;
          if (rule === COMM) {
            comm = {};
            const sent = new Map(contents.map((c) => [hex(c.id), c]));
            const elsewhere = commChanges.filter((f) => !sent.has(hex(f.id)));
            // A content the repository holds is named by its id, which says nothing of its size: each
            // is held to the size of a file here as the repository has it, before it is read.
            const placed = elsewhere.length > 0 ? await repo.where(elsewhere.map((f) => f.id)) : [];
            const sizes = new Map(placed.map((p) => [hex(p.id), p.raw ?? p.length]));
            for (const f of elsewhere) {
              const big = commTooBig(f.path, sizes.get(hex(f.id)) ?? 0);
              if (big) return commRefused(big);
            }
            const stored = placed.length > 0 ? await read(env, placed) : new Map<string, Uint8Array>();
            const refs = new Map<string, boolean>();
            for (const f of commChanges) {
              const here = sent.get(hex(f.id));
              const bytes = here ? sentOf(here) : stored.get(hex(f.id));
              if (!bytes) return json({ error: "the commit names contents this repository was not sent" }, 400);
              const file = commFile(f.path, bytes);
              if (typeof file === "string") return commRefused(file);
              if (file.kind === "open" && commPath(f.path)!.area === "pulls") {
                for (const which of ["head", "base"]) {
                  const named = file.headers[which]!;
                  if (!refs.has(named)) refs.set(named, refOk(named) && (await repo.head(named)) !== null);
                  if (!refs.get(named)) return commRefused(`\`${f.path}\`: its \`${which}\`, \`${named.slice(0, 256)}\`, is not a ref of this repository`);
                }
              }
              comm[f.path] = file;
            }
          }
          // Their links all sound, the directories walked need not be again.
          if (below.walked.length > 0) {
            const sent = new Set(contents.map((c) => hex(c.id)));
            const known = new Set((await repo.where(below.links)).map((c) => hex(c.id)));
            if (below.links.every((id) => sent.has(hex(id)) || known.has(hex(id)))) await repo.linksSound(below.walked);
          }
          // A sending withdrawn before it came is refused before anything of it is written
          // (seventy-fifth round: its contents went into the bucket, and were readable).
          if (await repo.withdrawnPush(arg, sending)) return json({ status: "withdrawn" }, 409);
          // All of them go into the bucket as one object, each as it came: last, once nothing
          // else here can refuse the push.
          const placed: Placed[] = [];
          if (contents.length > 0) {
            const [pack, at] = packed(contents.map((c) => c.stored));
            const packId = hash(pack);
            contents.forEach((c, i) => placed.push({ id: c.id, pack: packId, at: at[i]!, length: c.stored.length, ...(c.raw === undefined ? {} : { raw: c.raw }) }));
            await env.OBJECTS.put(`packs/${hex(packId)}`, pack);
          }
          const result = await repo.push(arg, chain, after, placed, bearer, PAGE, sending, comm, url.searchParams.get("ff") === "1");
          // An `open.md` of a push to a ref under the rule `comm` is numbered as it lands: the
          // answer says each number, the same however often the push is sent.
          if (comm && (result.status === "updated" || result.status === "rebased")) {
            (result as Landed & { numbers?: Record<string, number> }).numbers = await repo.numbered(arg, Object.keys(comm).filter((p) => p.endsWith("/open.md")));
          }
          if (result.status === "moved") return json(result, 409);
          if (result.status === "conflict" && attested && !comm) {
            const merged = await mergeOnServer(env, repo, arg, all.slice(0, count).map((bytes) => bytes.slice()), attested, after, bearer, sending);
            if (merged?.status === "withdrawn") return json(merged, 409);
            if (merged) return landedAnswer(merged, contents, own);
          }
          if (result.status === "conflict" || result.status === "unknown-base" || result.status === "withdrawn") return json(result, 409);
          return landedAnswer(result, contents, own);
        }
        if (what === "locate") {
          const ids = await idList(32);
          if (ids.length % 32 !== 0) return json({ error: "a commit's id is 32 bytes: the body is a whole number of them" }, 400);
          const found = await repo.locate(arg, Array.from({ length: Math.floor(ids.length / 32) }, (_, i) => ids.slice(i * 32, i * 32 + 32)));
          return found ? json(found) : json({ error: "none of these commits is in the ref's history" }, 404);
        }
        // An operation's second part is its name, as the first is (sixty-sixth round: `adopt/<any>`
        // adopted and `fetch/<any>` fetched, where any other name is unknown).
        if (what === "adopt" && arg === "trees") {
          // What is taken over from another repository is read from it: by a key that may.
          // Named as a repository is named, or not named: a source spelled some other way is not
          // taken for none (review of the keys: it went past this check, and was answered).
          const fromSaid = url.searchParams.get("from");
          const source = fromSaid?.match(/^\/([^/]+)\/([^/]+)$/);
          const sourceNamed = source ? naming(source[1]!, source[2]!) : null;
          const sourceRefused = json({ error: `\`from\` names the repository contents are taken over from: ${NAME_RULE}` }, 400);
          if (fromSaid !== null && !sourceNamed) return sourceRefused;
          if (sourceNamed === "old" && !(await repos.get(repos.idFromName(`${source![1]}/${source![2]}`)).inUse())) return sourceRefused;
          const from = source ? `${source[1]}/${source[2]}` : undefined;
          if (from && !(await reading(repos.get(repos.idFromName(from))))) return json({ error: `this key may not read ${from}: nothing is taken over from it` }, 403);
          // Directories, as tree objects. The repository is handed them, and with them every
          // file below that it has already or that the repository `from` has: those change
          // hands as rows of a table, and no content moves. What neither has is named in the
          // answer, for the writer to send. Each tree is checked where it comes in and read from
          // its bytes from then on, and the ids of the files below them are held end to end, 32
          // bytes each (round 30: one directory of 520,000 entries, a tree of 24 MiB, took
          // `workerd` 748 MB more, its entries and their ids each an object or a string of hex).
          // Others are let in before each step that writes, and each asks again whether the key
          // still may (round 30).
          const handed: { id: Uint8Array; bytes: Uint8Array }[] = [];
          for (const bytes of frames(await body())) {
            if (bytes.length > ADOPT_TREE_MAX) {
              return json({ error: `a directory is ${ADOPT_TREE_MAX.toLocaleString("en-US")} bytes at most as a tree object` }, 413);
            }
            handed.push({ id: objectId(KIND_TREE, bytes), bytes });
          }
          // One the repository has already was checked when it came: its bytes are those, and
          // only where its entries begin is read (sixty-fourth round: handed over again, one of
          // 520,000 entries was checked again, 4.5 s while the repository's others waited).
          const had = new Set(await inParts(handed.map((h) => h.id), async (part) => repo.trees(part)));
          const trees: { id: Uint8Array; key: string; tree: Tree }[] = handed.map(({ id, bytes }) => {
            const key = hex(id);
            return { id, key, tree: had.has(key) ? knownTree(bytes) : scanTree(bytes) };
          });
          const given = new Set(trees.map((t) => t.key));
          // Each once: one named twice is not a circle (eighty-fifth round: it was said to be one).
          if (given.size !== trees.length) return json({ error: "a directory is named more than once in these" }, 400);
          const byId = new Map(trees.map((t) => [t.key, t]));
          // No path below these longer than a file system takes, those handed over before
          // included: the longest below each, worked out from the bottom up without recursion.
          const deepest = new Map<string, number>();
          // And how many files each holds, and whether any link is below it: a directory of shared
          // directories can name more files than any client could write (fifth pass: 2^60 in 3 KB),
          // and a push need look for links only where there are some.
          const fileCount = new Map<string, number>();
          const linkBelow = new Map<string, boolean>();
          // Each directory after those below it, as they were worked out.
          const sorted: string[] = [];
          // The directories below these, the links, and how many files.
          const dirsBelow = new Map<string, Uint8Array>();
          const linkIds = new Map<string, Uint8Array>();
          let fileEntries = 0;
          {
            const waiting = new Map<string, number>();
            const above = new Map<string, string[]>();
            for (const t of trees) {
              const inside = new Set<string>();
              for (let i = 0; i < t.tree.length; i++) {
                const mode = t.tree.mode(i);
                if (mode === MODE_LINK && !linkIds.has(hex(t.tree.id(i)))) linkIds.set(hex(t.tree.id(i)), t.tree.id(i).slice());
                if (mode !== MODE_DIR) {
                  if (mode !== MODE_GITLINK) fileEntries++;
                  continue;
                }
                const key = hex(t.tree.id(i));
                if (!dirsBelow.has(key)) dirsBelow.set(key, t.tree.id(i).slice());
                if (byId.has(key) && key !== t.key) inside.add(key);
              }
              waiting.set(t.key, inside.size);
              for (const id of inside) {
                const parents = above.get(id);
                if (parents) parents.push(t.key);
                else above.set(id, [t.key]);
              }
            }
            // What these hold that was handed over before, asked for at once.
            const before = [...dirsBelow].filter(([key]) => !byId.has(key)).map(([, id]) => id);
            const earlier = new Map(await inParts(before, async (part) => (await repo.sumsOf(part)).entries()));
            const ready = [...waiting].filter(([, n]) => n === 0).map(([id]) => id);
            while (ready.length > 0) {
              const id = ready.pop()!;
              const t = byId.get(id)!.tree;
              let longest = 0;
              let count = 0;
              let anyLink = false;
              for (let i = 0; i < t.length; i++) {
                const mode = t.mode(i);
                if (mode === MODE_DIR) {
                  const key = hex(t.id(i));
                  longest = Math.max(longest, t.nameLength(i) + 1 + (deepest.get(key) ?? earlier.get(key)?.deepest ?? 0));
                  const known = fileCount.has(key) ? { files: fileCount.get(key)!, linked: linkBelow.get(key)! } : earlier.get(key);
                  // One handed over before these were counted: its files are not known, and it may hold links.
                  count += known?.files ?? 0;
                  anyLink ||= known?.linked ?? true;
                } else {
                  longest = Math.max(longest, t.nameLength(i));
                  count += 1;
                  anyLink ||= mode === MODE_LINK;
                }
              }
              if (longest > MAX_PATH) return json({ error: "a directory below these has a path longer than a file system takes" }, 400);
              if (count > MAX_FILES) return json({ error: `a directory below these holds more than ${MAX_FILES} files` }, 400);
              deepest.set(id, longest);
              fileCount.set(id, count);
              linkBelow.set(id, anyLink);
              sorted.push(id);
              for (const parent of above.get(id) ?? []) {
                const left = waiting.get(parent)! - 1;
                waiting.set(parent, left);
                if (left === 0) ready.push(parent);
              }
            }
            if (deepest.size !== trees.length) return json({ error: "these directories are each other's, round in a circle" }, 400);
          }
          const outside = [...dirsBelow].filter(([id]) => !given.has(id)).map(([, id]) => id);
          if ((await heldOf(repo, idsEndToEnd(outside))).includes(0) || new Set(await inParts(outside, (part) => repo.trees(part))).size !== outside.length) {
            return json({ error: "a directory below these was not handed over" }, 400);
          }
          // A link below these leads where its content says, for every client that syncs: one no
          // file system can make is refused here, or when its content comes (second pass: a link
          // in a directory set whole got by the check of a commit's own changes).
          const badLink = async (placed: Placed[]) => [...(await read(env, placed)).values()].some((bytes) => !linkOk(bytes));
          const linkRefused = () => json({ error: "a link below these leads nowhere a file system can write: nothing, a NUL, or more than 1,024 bytes" }, 400);
          if (linkIds.size > 0 && (await badLink(await inParts([...linkIds.values()], (part) => repo.where(part))))) return linkRefused();
          // Every file below these, each once, and of them those the repository lacks.
          const everyFile = new Uint8Array(32 * fileEntries);
          {
            let n = 0;
            for (const t of trees) {
              for (let i = 0; i < t.tree.length; i++) {
                const mode = t.tree.mode(i);
                if (mode === MODE_DIR || mode === MODE_GITLINK) continue;
                const at = t.tree.idAt(i);
                everyFile.set(t.tree.bytes.subarray(at, at + 32), 32 * n++);
              }
            }
          }
          const files = uniqueIds(everyFile);
          const held = await heldOf(repo, files);
          // A file is a content: an id this repository holds as a directory is not one (thirty-
          // seventh round: it was taken for held, and nothing was said to be missing).
          const heldIds = picked(files, held, 1);
          const asTrees = Array.from({ length: heldIds.length / 32 }, (_, i) => heldIds.slice(32 * i, 32 * i + 32));
          if ((await inParts(asTrees, (part) => repo.trees(part))).length > 0) return json({ error: "a file below these has a directory's id" }, 400);
          let missing = picked(files, held, 0);
          // And the files below the directories handed over before these that the repository still
          // lacks: a push setting these whole needs them as much (ninetieth round: none of them
          // was named, and the push was then refused for one).
          {
            const lacking: Uint8Array[] = [missing];
            let todo: Uint8Array = idsEndToEnd(outside);
            let seen: Uint8Array = new Uint8Array(0);
            while (todo.length > 0) {
              await letOthersIn();
              const part = await repo.lackingBelow(todo, seen, ADOPT_WALK_ENTRIES);
              lacking.push(part.lacking);
              todo = part.todo;
              seen = part.seen;
            }
            if (lacking.length > 1) missing = uniqueIds(idsEndToEnd(lacking));
            // A link among them taken over is held to what a file system can write, as one in these is.
            if (from && outside.length > 0) for (const link of (await repo.linksBelow(outside)).links) linkIds.set(hex(link), link);
          }
          let adopted = 0;
          const theirs: Spots[] = [];
          if (from && missing.length > 0) {
            const source = repos.get(repos.idFromName(from));
            // A file's content, not a directory: what the source repository was handed as one stays
            // one. Asked of the source by the key as it is now, not as it was before the body came.
            // Each part's answer is in the order it was asked, those the source lacks left out.
            const left: Uint8Array[] = [];
            for (let at = 0; at < missing.length; at += 32 * IDS_PER_CALL) {
              const asked = missing.slice(at, at + 32 * IDS_PER_CALL);
              await letOthersIn();
              const spots = await source.takeOver(bearer, asked);
              const links = placedOf(spots).filter((c) => linkIds.has(hex(c.id)));
              if (links.length > 0 && (await badLink(links))) return linkRefused();
              theirs.push(spots);
              adopted += spots.ids.length / 32;
              left.push(withoutTaken(asked, spots.ids));
            }
            missing = idsEndToEnd(left);
          }
          // Those whose content is still to come are checked when a push sets a directory holding them.
          const known = await heldOf(repo, idsEndToEnd(trees.map((t) => t.id)));
          const fresh = trees.filter((_, i) => known[i] === 0);
          let placedTrees: Placed[] = [];
          if (fresh.length > 0) {
            // Hashed and handed to the bucket where they are in the request, not copied end to end.
            const parts = fresh.map((t) => t.tree.bytes);
            const packing = hasher();
            const at: number[] = [];
            let size = 0;
            for (const part of parts) {
              packing.update(part);
              at.push(size);
              size += part.length;
            }
            const packId = packing.digest();
            const nonEmpty = parts.filter((part) => part.length > 0);
            let next = 0;
            const pack = new ReadableStream<Uint8Array>({
              pull: (controller) => (next < nonEmpty.length ? controller.enqueue(nonEmpty[next++]!) : controller.close()),
            });
            await env.OBJECTS.put(`packs/${hex(packId)}`, pack.pipeThrough(new FixedLengthStream(size)));
            placedTrees = fresh.map((t, i) => ({ id: t.id, pack: packId, at: at[i]!, length: t.tree.bytes.length }));
          }
          // The contents taken over, by a key that still may: rows of a table, whatever comes of
          // the directories.
          for (const spots of theirs) {
            await letOthersIn();
            await repo.placeSpots(spots, bearer);
          }
          // Each of them a directory from now on, with what it holds and how deep it goes, in one
          // step with where it is placed, by a key that still may: a part at a time, those below
          // first, as bytes and numbers (round 29: as objects of their entries, 20 MiB of them was
          // more than may cross to the object, and workerd refused it in its own words).
          const placedAt = new Map(placedTrees.map((p) => [hex(p.id), p.at]));
          const pack = placedTrees[0]?.pack ?? null;
          // One the repository had is noted already, with what it holds and how deep it goes, in
          // the step that made it one (sixty-fourth round: handed over again, its 520,000 entries
          // were written again, most of 4.5 s).
          const order = sorted.filter((key) => !had.has(key));
          for (let from = 0; from < order.length; ) {
            let to = from;
            let bytes = 0;
            while (to < order.length && to - from < ADOPT_PART_TREES && (to === from || bytes + byId.get(order[to]!)!.tree.bytes.length <= ADOPT_PART_BYTES)) {
              bytes += byId.get(order[to]!)!.tree.bytes.length;
              to++;
            }
            const framedTrees = new Uint8Array(bytes + 36 * (to - from));
            const view = new DataView(framedTrees.buffer);
            const notes = new Float64Array((to - from) * ADOPT_NOTES);
            for (let i = 0, at = 0; i < to - from; i++) {
              const key = order[from + i]!;
              const t = byId.get(key)!;
              view.setUint32(at, 32 + t.tree.bytes.length, true);
              framedTrees.set(t.id, at + 4);
              framedTrees.set(t.tree.bytes, at + 36);
              notes.set([deepest.get(key)!, fileCount.get(key)!, linkBelow.get(key)! ? 1 : 0, placedAt.get(key) ?? -1], i * ADOPT_NOTES);
              at += 36 + t.tree.bytes.length;
            }
            await letOthersIn();
            await repo.adoptPart(bearer, pack, framedTrees, notes);
            from = to;
          }
          // The ids still to be sent, written as the answer is read.
          return new Response(streamOf(adoptedJson(adopted, missing)), { headers: { "content-type": "application/json" } });
        }
        if (what === "fetch" && arg === "trees") {
          // These directories and those below them, each read once, as far as one answer goes:
          // what the asker still lacks below them it asks for in another.
          const roots = await hexIds();
          const found = await repo.where(roots);
          const asTrees = await repo.trees(roots);
          if (found.length !== roots.length || asTrees.size !== new Set(roots.map(hex)).size) return json({ error: "no such directory" }, 404);
          return new Response(streamedFrames(null, treesBelow(env, repo, found)));
        }
        if (what === "fetch" && arg === "objects") {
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
          const holding = new Holding();
          return new Response(streamedFrames(head, keptContents(env, found, frames_, holding), holding));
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
          // Into the bucket under the name it claims, as it arrives, hashed on the way: the content
          // is never held whole. That name is shared by every repository, and bytes that turn out
          // not to be what they claim must never have been there: the last piece is held back
          // until the hash is known, and where it is not the id the write never comes to its
          // length and is not made. One the bucket has already is hashed and not written again
          // (thirty-second round: written whole under a name of its own and then deleted where the
          // id was wrong, and twice where it was right).
          const hasher = blobHasher();
          let held: Uint8Array | null = null;
          let mismatched = false;
          const wrong = () => new BodyRefused(400, "the bytes do not hash to that id");
          const hashing = new TransformStream<Uint8Array, Uint8Array>({
            transform(chunk, controller) {
              hasher.update(chunk);
              if (held) controller.enqueue(held);
              held = chunk;
            },
            flush(controller) {
              mismatched = hex(hasher.digest()) !== arg;
              if (mismatched) return controller.error(wrong());
              if (held) controller.enqueue(held);
            },
          });
          const checked = arrival.pipeThrough(hashing);
          try {
            if (await env.OBJECTS.head(key)) {
              // Read to its end, and so hashed; nothing kept of it.
              const reader = checked.getReader();
              while (!(await reader.read()).done);
            } else {
              await env.OBJECTS.put(key, checked.pipeThrough(new FixedLengthStream(length)));
            }
          } catch (error) {
            throw arrival.refused ?? (mismatched ? wrong() : error);
          }
          if (still && !(await still())) throw takenBack();
          await repo.place([{ id, pack: null, at: 0, length }], bearer);
          return new Response(null, { status: 204 });
        }
        const [placed] = await repo.where([id]);
        if (!placed || (await repo.trees([id])).size > 0) return json({ error: "no such object" }, 404);
        if (placed.length === 0) return new Response(new Uint8Array());
        const get = () =>
          placed.pack ? env.OBJECTS.get(`packs/${hex(placed.pack)}`, { range: { offset: placed.at, length: placed.length } }) : env.OBJECTS.get(key);
        if (placed.raw === undefined) {
          const object = await get();
          return object ? new Response(object.body) : json({ error: "no such object" }, 404);
        }
        // Asked for by itself, a content is what it is, however it is kept: one kept as a frame is
        // unpacked in its turn, and handed over a piece at a time as it is read.
        const raw = placed.raw;
        const holding = new Holding();
        await holding.take(raw);
        try {
          const object = await get();
          if (!object) return (holding.end(), json({ error: "no such object" }, 404));
          let content: Uint8Array | null = contentOf(placed, new Uint8Array(await object.arrayBuffer()));
          async function* whole() {
            const bytes = content!;
            content = null;
            yield bytes;
          }
          return new Response(streamOf(whole(), holding).pipeThrough(new FixedLengthStream(raw)));
        } catch (error) {
          holding.end();
          throw error;
        }
      }
      if (request.method !== "GET") return json({ error: "method not allowed" }, 405);
      if (what === "since") {
        // As far as 16 MiB of commits go: where more came after, the ref as it was at the last of
        // them, which is where it was then (`asFarAsHanded`).
        const head = await repo.since(arg, after ?? 0, PAGE);
        if (!head) return json({ error: "no such ref" }, 404);
        if ((after ?? 0) > head.seq) return json({ error: pastTheEnd(head.seq) }, 400);
        return commitsAnswer(env, repo, arg, {
          after: after ?? 0,
          upto: head.seq,
          first: head.since,
          budget: RPC_MAX,
          known: [],
          rest: (last) => (last && last.seq < head.seq ? { tip: last.id, seq: last.seq } : { tip: head.tip, seq: head.seq }),
          inline,
          sent: new Set(),
          under,
          inlineUpTo: RPC_MAX,
        });
      }
      // The issues and pull requests of a ref under the rule `comm`, as they stand: a page of them
      // after a number, or one of them with its files (`docs/comm.md`, "Reading").
      if (what === "comm") {
        const number = url.searchParams.get("number");
        if (number !== null) {
          if (!/^[1-9][0-9]{0,15}$/.test(number)) return json({ error: "`number` is the number of an issue or a pull request" }, 400);
          const item = await repo.commItem(arg, Number(number));
          if (item === undefined) return json({ error: `\`${arg}\` is not under the rule \`${COMM}\`` }, 404);
          return item === null ? json({ error: `no issue or pull request here is numbered ${number}` }, 404) : json(item);
        }
        const state = url.searchParams.get("state");
        const kind = url.searchParams.get("kind");
        if (state !== null && !["open", "closed", "merged"].includes(state)) return json({ error: "`state` is `open`, `closed` or `merged`" }, 400);
        if (kind !== null && !["issue", "pull"].includes(kind)) return json({ error: "`kind` is `issue` or `pull`" }, 400);
        const items = await repo.commItems(arg, Math.max(0, after ?? 0), state, kind);
        if (items === null) return json({ error: `\`${arg}\` is not under the rule \`${COMM}\`` }, 404);
        return json({ items, more: items.length === COMM_PAGE });
      }
      if (what === "refs") {
        const head = await repo.headAndOrigin(arg);
        return head ? json(head) : json({ error: "no such ref" }, 404);
      }
      if (what === "log") {
        const head = await repo.head(arg);
        // As `since` (sixty-seventh round: a ref that does not exist was 200 `[]`, whatever `after` said).
        if (!head) return json({ error: "no such ref" }, 404);
        if ((after ?? 0) > head.seq) return json({ error: pastTheEnd(head.seq) }, 400);
        return new Response(streamOf(logJson(repo, arg, after ?? 0, head.seq)), { headers: { "content-type": "application/json" } });
      }
      if (what === "storage") return json(await repo.storage());
      if (what === "divergent") {
        // As `log` (sixty-eighth round: a ref that does not exist was 200 `[]`).
        if (!(await repo.head(arg))) return json({ error: "no such ref" }, 404);
        return json(await repo.divergent(arg));
      }
      if (what === "commits") {
        const bytes = await repo.commit(unhex(arg));
        return bytes ? new Response(bytes) : json({ error: "no such commit" }, 404);
      }
      // The side commits a merge of a ref brought (`docs/artifacts.md`, "What a merge needs of the
      // nv server"), oldest first, as a sync asks for them before it keeps the merge: a page of
      // `RPC_MAX` bytes at most, and `more` where there are more after it.
      if (what === "sides") {
        if (!/^[0-9a-f]{64}$/.test(arg)) return json({ error: "a merge is named by its id: 64 lowercase hex digits" }, 400);
        const afterSaid = url.searchParams.get("after") ?? "0";
        if (!/^(0|[1-9][0-9]{0,8})$/.test(afterSaid)) return json({ error: "`after` is how many side commits were had: a whole number, 0 or more" }, 400);
        const page = await repo.sidesOf(unhex(arg), Number(afterSaid));
        if (!page) return json({ error: "no such commit" }, 404);
        return json({ sides: page.sides.map((c) => ({ id: c.id, bytes: hex(c.bytes) })), more: page.more });
      }
      return json({ error: `unknown operation ${what}` }, 404);
    } catch (error) {
      if (error instanceof BodyRefused) return json({ error: error.message }, error.status);
      if (error instanceof Busy) return new Response(JSON.stringify({ error: error.message }), { status: 503, headers: { "content-type": "application/json", "retry-after": "5" } });
      if (error instanceof Unavailable || passing(error)) {
        const message = error instanceof Unavailable ? error.message : `the repository's storage could not answer now (${(error as Error).message}): ask again`;
        return new Response(JSON.stringify({ error: message }), { status: 503, headers: { "content-type": "application/json", "retry-after": "1" } });
      }
      // Refused by the repository itself, in the step that would have written: the error crosses
      // to here as its message.
      if (error instanceof Error && error.message.includes(TAKEN_BACK)) return json({ error: TAKEN_BACK }, 403);
      // A ref put under its rule while the push was sent: refused as one sent after (fifty-fifth round: 400).
      if (error instanceof Error && error.message.includes(PROMOTED_ONLY)) return json({ error: error.message, rule: PROMOTED }, 403);
      // Refused for the rule `comm` as it landed: said as the rule's.
      if (error instanceof Error && error.message.includes(COMM_FORBIDDEN)) return json({ error: error.message.replace(COMM_FORBIDDEN, ""), rule: COMM }, 403);
      if (error instanceof Error && error.message.includes(COMM_REFUSED)) return json({ error: error.message.replace(COMM_REFUSED, ""), rule: COMM }, 400);
      return json({ error: String(error instanceof Error ? error.message : error) }, 400);
    }
  },
} satisfies ExportedHandler<Env>;
export default worker;
