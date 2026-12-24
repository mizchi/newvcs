// Git's smart HTTP, reading (`docs/comm.md`, "Through Git"): `git clone` and `git fetch` from the
// server, by protocol version 2 (`ls-refs` and `fetch`).
//
// Git names everything by SHA-1 and nv by BLAKE3, so Git's names are worked out here, in the
// Worker, which reads the contents: a commit's tree is its parent's with the commit's changes put
// on it, as `manifest::apply` puts them, and a commit, a tree and a content are each hashed as
// `src/git.rs` hashes them. What is worked out is kept in the repository's object (`gitKeep`),
// the first time Git asks for it, oldest commit first: each answer after that reads it.
//
// The pack a fetch is sent holds, for each commit the asker does not have, the commit and every
// tree and content of its tree that its parent's tree does not have at the same path: what a
// commit changed, never the whole tree again. Nothing is a delta.

import { sha1 } from "@noble/hashes/legacy.js";
import { changesOf, gitCommitBytes, hex, parentsOf, restOf } from "./commit.ts";
import { blobHasher, blobId, objectId } from "./hash.ts";
import type { Placed, Repo } from "./repo.ts";
import { KIND_TREE, knownTree, MODE_DIR, MODE_GITLINK } from "./tree.ts";

/// What the Worker hands this module: the repository's object, and the bucket's contents.
export type Reading = {
  repo: DurableObjectStub<Repo>;
  /// The contents of these, as they were kept (a zstd frame unpacked); not hashed yet.
  read(placed: Placed[]): Promise<Map<string, Uint8Array>>;
  /// A content kept by itself, as it is in the bucket.
  direct(placed: Placed): Promise<ReadableStream<Uint8Array>>;
};

const encoder = new TextEncoder();

// --- pkt-line ---------------------------------------------------------------------------------

export const FLUSH = encoder.encode("0000");
export const DELIM = encoder.encode("0001");
/// What one pkt-line holds at most, its four bytes of length included.
const PKT_MAX = 65520;

export function pkt(data: string | Uint8Array): Uint8Array {
  const bytes = typeof data === "string" ? encoder.encode(data) : data;
  if (bytes.length + 4 > PKT_MAX) throw new Error("a pkt-line is longer than Git takes");
  const out = new Uint8Array(bytes.length + 4);
  out.set(encoder.encode((bytes.length + 4).toString(16).padStart(4, "0")));
  out.set(bytes, 4);
  return out;
}

export type Pkt = { kind: "data"; bytes: Uint8Array } | { kind: "flush" } | { kind: "delim" };

/// The pkt-lines of a request, all of them, or what is wrong with it.
export function pkts(bytes: Uint8Array): Pkt[] {
  const out: Pkt[] = [];
  for (let at = 0; at < bytes.length; ) {
    if (at + 4 > bytes.length) throw new GitRefusal("a pkt-line is cut short");
    const head = String.fromCharCode(...bytes.subarray(at, at + 4));
    if (!/^[0-9a-f]{4}$/.test(head)) throw new GitRefusal("a pkt-line's length is four lowercase hex digits");
    const length = parseInt(head, 16);
    if (length === 0) out.push({ kind: "flush" });
    else if (length === 1) out.push({ kind: "delim" });
    else if (length < 4 || at + length > bytes.length) throw new GitRefusal("a pkt-line is cut short");
    else out.push({ kind: "data", bytes: bytes.subarray(at + 4, at + length) });
    at += Math.max(4, length);
  }
  return out;
}

/// What a request did wrong: said to Git as `ERR`, which it shows as the remote's error.
export class GitRefusal extends Error {}

// --- Git's objects -----------------------------------------------------------------------------

const KINDS = { commit: 1, tree: 2, blob: 3 } as const;

export function gitHash(kind: keyof typeof KINDS, bytes: Uint8Array): Uint8Array {
  const h = sha1.create();
  h.update(encoder.encode(`${kind} ${bytes.length}\0`));
  h.update(bytes);
  return h.digest();
}

export const EMPTY_TREE = gitHash("tree", new Uint8Array());
const EMPTY_HEX = hex(EMPTY_TREE);

/// A name's bytes as a string of one character for each byte, which sorts as the bytes do.
const binary = (bytes: Uint8Array) => {
  let s = "";
  for (let i = 0; i < bytes.length; i += 8192) s += String.fromCharCode(...bytes.subarray(i, i + 8192));
  return s;
};
const unbinary = (s: string) => Uint8Array.from(s, (c) => c.charCodeAt(0));

type GitEntry = { mode: number; sha: Uint8Array };

/// A Git tree's entries by name.
export function parseGitTree(bytes: Uint8Array): Map<string, GitEntry> {
  const out = new Map<string, GitEntry>();
  for (let at = 0; at < bytes.length; ) {
    const space = bytes.indexOf(0x20, at);
    const nul = bytes.indexOf(0, space);
    if (space < 0 || nul < 0 || nul + 21 > bytes.length) throw new Error("a Git tree kept here is cut short");
    const mode = parseInt(String.fromCharCode(...bytes.subarray(at, space)), 8);
    out.set(binary(bytes.subarray(space + 1, nul)), { mode, sha: bytes.slice(nul + 1, nul + 21) });
    at = nul + 21;
  }
  return out;
}

/// A Git tree's bytes (`git::git_tree_of`): its entries in Git's order, a directory's name taken
/// as if it ended in `/`.
export function gitTreeBytes(entries: Map<string, GitEntry>): Uint8Array {
  const sorted = [...entries].map(([name, e]) => ({ name, e, key: e.mode === MODE_DIR ? `${name}/` : name }));
  sorted.sort((a, b) => (a.key < b.key ? -1 : a.key > b.key ? 1 : 0));
  const parts = sorted.map(({ name, e }) => {
    const head = encoder.encode(`${e.mode.toString(8)} `);
    const nameBytes = unbinary(name);
    const out = new Uint8Array(head.length + nameBytes.length + 21);
    out.set(head);
    out.set(nameBytes, head.length);
    out.set(e.sha, head.length + nameBytes.length + 1);
    return out;
  });
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
}

const same = (a: Uint8Array, b: Uint8Array) => a.length === b.length && a.every((x, i) => x === b[i]);

// --- Working Git's names out -------------------------------------------------------------------

/// How many commits are worked out between two writes to the repository's object.
const COMMITS_PER_ROUND = 256;
/// How many bytes of contents are read from the bucket at once to be hashed.
const READ_AT_ONCE = 16 << 20;
/// A content over this, kept by itself, is hashed as it streams from the bucket, never held.
const STREAM_OVER = 1 << 20;
/// The Git trees held in memory at most, in bytes: past it they are read again as needed.
const TREES_HELD = 32 << 20;
/// How many ids one call to the repository's object names.
const IDS_PER_CALL = 4096;

type Named = { id: Uint8Array; sha: Uint8Array; kind: number; tree?: Uint8Array };

export class Deriving {
  readonly r: Reading;
  /// Git trees by id, held or made here.
  private trees = new Map<string, Uint8Array>();
  private held = 0;
  /// Made here and not kept yet.
  private made = new Map<string, Uint8Array>();
  private named: Named[] = [];
  /// Git's ids of contents and of directories set whole, by nv's.
  private blobs = new Map<string, Uint8Array>();
  private dirs = new Map<string, Uint8Array>();

  constructor(r: Reading) {
    this.r = r;
  }

  private hold(sha: Uint8Array, bytes: Uint8Array) {
    this.trees.set(hex(sha), bytes);
    this.held += bytes.length;
  }

  /// Each of these trees held, read from the repository's object as needed.
  async load(shas: Uint8Array[]): Promise<void> {
    // What was held is let go between loads, never in the middle of one.
    if (this.held > TREES_HELD) {
      this.trees.clear();
      this.held = 0;
    }
    const wanted = [...new Map(shas.filter((s) => !this.trees.has(hex(s)) && hex(s) !== EMPTY_HEX && !this.made.has(hex(s))).map((s) => [hex(s), s])).values()];
    for (let from = 0; from < wanted.length; ) {
      const got = await this.r.repo.gitTrees(wanted.slice(from, from + IDS_PER_CALL));
      got.forEach((bytes, i) => this.hold(wanted[from + i]!, bytes));
      from += got.length;
    }
  }

  tree(sha: Uint8Array): Uint8Array {
    const key = hex(sha);
    if (key === EMPTY_HEX) return new Uint8Array();
    const bytes = this.made.get(key) ?? this.trees.get(key);
    if (!bytes) throw new Error(`Git's tree ${key} was not read`);
    return bytes;
  }

  private make(entries: Map<string, GitEntry>): Uint8Array {
    const bytes = gitTreeBytes(entries);
    const sha = gitHash("tree", bytes);
    if (!this.made.has(hex(sha))) this.made.set(hex(sha), bytes);
    return sha;
  }

  /// Git's ids of these contents, each read from the bucket and hashed once, ever.
  async blobsOf(ids: Uint8Array[]): Promise<void> {
    const asked = [...new Map(ids.filter((id) => !this.blobs.has(hex(id))).map((id) => [hex(id), id])).values()];
    for (let from = 0; from < asked.length; from += IDS_PER_CALL) {
      const part = asked.slice(from, from + IDS_PER_CALL);
      for (const k of await this.r.repo.gitKnown(part)) this.blobs.set(k.id, k.sha);
      const unknown = part.filter((id) => !this.blobs.has(hex(id)));
      if (unknown.length === 0) continue;
      const placed = await this.r.repo.where(unknown);
      if (placed.length < unknown.length) {
        const have = new Set(placed.map((p) => hex(p.id)));
        throw new Error(`content ${hex(unknown.find((id) => !have.has(hex(id)))!)} is not in this repository`);
      }
      const streamed = placed.filter(streams);
      for (const group of readTogether(placed.filter((c) => !streams(c)))) {
        const read = await this.r.read(group);
        for (const c of group) this.blob(c.id, read.get(hex(c.id))!);
      }
      for (const c of streamed) {
        const git = sha1.create();
        const own = blobHasher();
        git.update(encoder.encode(`blob ${c.length}\0`));
        let seen = 0;
        const reader = (await this.r.direct(c)).getReader();
        for (;;) {
          const { done, value } = await reader.read();
          if (done) break;
          git.update(value);
          own.update(value);
          seen += value.length;
        }
        if (seen !== c.length || hex(own.digest()) !== hex(c.id)) throw new Error(`content ${hex(c.id)} is not in the bucket as it was kept`);
        this.blobs.set(hex(c.id), git.digest());
        this.named.push({ id: c.id, sha: this.blobs.get(hex(c.id))!, kind: 1 });
      }
    }
  }

  private blob(id: Uint8Array, bytes: Uint8Array) {
    if (hex(blobId(bytes)) !== hex(id)) throw new Error(`content ${hex(id)} is not in the bucket as it was kept`);
    const sha = gitHash("blob", bytes);
    this.blobs.set(hex(id), sha);
    this.named.push({ id, sha, kind: 1 });
  }

  /// Git's ids of these directories set whole (nv's trees, from the bucket), and of all below them.
  async dirsOf(ids: Uint8Array[]): Promise<void> {
    const kept = new Map<string, Uint8Array>();
    const files: Uint8Array[] = [];
    let level = [...new Map(ids.filter((id) => !this.dirs.has(hex(id))).map((id) => [hex(id), id])).values()];
    while (level.length > 0) {
      for (let from = 0; from < level.length; from += IDS_PER_CALL) {
        for (const k of await this.r.repo.gitKnown(level.slice(from, from + IDS_PER_CALL))) if (k.kind === 2) this.dirs.set(k.id, k.sha);
      }
      level = level.filter((id) => !this.dirs.has(hex(id)) && !kept.has(hex(id)));
      const next = new Map<string, Uint8Array>();
      for (let from = 0; from < level.length; from += IDS_PER_CALL) {
        const part = level.slice(from, from + IDS_PER_CALL);
        const placed = await this.r.repo.where(part);
        if (placed.length < part.length) throw new Error("a directory set whole is not in this repository");
        const read = await this.r.read(placed);
        for (const id of part) {
          const bytes = read.get(hex(id))!;
          if (hex(objectId(KIND_TREE, bytes)) !== hex(id)) throw new Error(`directory ${hex(id)} is not in the bucket as it was kept`);
          kept.set(hex(id), bytes);
          const tree = knownTree(bytes);
          for (let i = 0; i < tree.length; i++) {
            const mode = tree.mode(i);
            if (mode === MODE_DIR) {
              const child = tree.id(i).slice();
              if (!this.dirs.has(hex(child)) && !kept.has(hex(child))) next.set(hex(child), child);
            } else if (mode !== MODE_GITLINK) files.push(tree.id(i).slice());
          }
        }
      }
      level = [...next.values()];
    }
    await this.blobsOf(files);
    const build = (id: string): Uint8Array => {
      const known = this.dirs.get(id);
      if (known) return known;
      const tree = knownTree(kept.get(id)!);
      const entries = new Map<string, GitEntry>();
      for (let i = 0; i < tree.length; i++) entries.set(binary(tree.name(i)), this.entryOf(tree.mode(i), tree.id(i), build));
      const sha = this.make(entries);
      this.dirs.set(id, sha);
      this.named.push({ id: unhexed(id), sha, kind: 2 });
      return sha;
    };
    for (const id of kept.keys()) build(id);
  }

  private entryOf(mode: number, id: Uint8Array, dir: (id: string) => Uint8Array = (k) => this.dirs.get(k)!): GitEntry {
    if (mode === MODE_DIR) return { mode, sha: dir(hex(id)) };
    if (mode === MODE_GITLINK) return { mode, sha: id.slice(0, 20) };
    const sha = this.blobs.get(hex(id));
    if (!sha) throw new Error(`content ${hex(id)} has no Git id`);
    return { mode, sha };
  }

  /// The tree `sha` with these changes put on it (`manifest::apply_dir`), `null` for nothing left.
  async apply(sha: Uint8Array | null, changes: { path: Uint8Array; entry: GitEntry | null }[]): Promise<Uint8Array | null> {
    if (changes.length === 0) return sha;
    if (sha) await this.load([sha]);
    const dir = sha ? parseGitTree(this.tree(sha)) : new Map<string, GitEntry>();
    const groups = new Map<string, { own?: GitEntry | null; nested: { path: Uint8Array; entry: GitEntry | null }[] }>();
    for (const c of changes) {
      const slash = c.path.indexOf(0x2f);
      const name = binary(slash < 0 ? c.path : c.path.subarray(0, slash));
      let group = groups.get(name);
      if (!group) groups.set(name, (group = { nested: [] }));
      if (slash < 0) group.own = c.entry;
      else group.nested.push({ path: c.path.subarray(slash + 1), entry: c.entry });
    }
    for (const [name, { own, nested }] of groups) {
      let below: Uint8Array | null;
      if (own) {
        if (own.mode === MODE_DIR && nested.length > 0) below = own.sha;
        else {
          dir.set(name, own);
          continue;
        }
      } else if (own === null) {
        dir.delete(name);
        below = null;
      } else {
        const e = dir.get(name);
        below = e && e.mode === MODE_DIR ? e.sha : null;
      }
      if (nested.length === 0) continue;
      const made = await this.apply(below, nested);
      if (made) dir.set(name, { mode: MODE_DIR, sha: made });
      else dir.delete(name);
    }
    if (dir.size === 0) return null;
    return this.make(dir);
  }

  /// Work out the Git ids of every commit of the line `tip` ends that has none, and of the side
  /// commits its merges brought, each after what it stands on. A commit's tree is its first
  /// parent's with its changes; its Git commit names every parent by Git's id.
  async commitsTo(tip: Uint8Array): Promise<void> {
    for (;;) {
      const { commits, known } = await this.r.repo.gitPending(tip, COMMITS_PER_ROUND);
      if (commits.length === 0) return;
      const changes = commits.map((c) => changesOf(c.bytes));
      const all = changes.flat().flatMap((c) => (c.entry ? [c.entry] : []));
      await this.dirsOf(all.filter((e) => e.mode === MODE_DIR).map((e) => e.id.slice()));
      await this.blobsOf(all.filter((e) => e.mode !== MODE_DIR && e.mode !== MODE_GITLINK).map((e) => e.id.slice()));
      const of = new Map(known.map((k) => [k.id, { sha: k.sha, tree: k.tree }]));
      const gitOf = (c: Uint8Array, p: Uint8Array) => {
        const k = of.get(hex(p));
        if (!k) throw new Error(`commit ${hex(c)} does not stand where its line says: ${hex(p)} has no Git id`);
        return k;
      };
      for (let i = 0; i < commits.length; i++) {
        const c = commits[i]!;
        const parents = parentsOf(c.bytes);
        const first = parents[0] ? gitOf(c.id, parents[0]).tree : null;
        const on = first && hex(first) !== EMPTY_HEX ? first : null;
        const sorted = [...changes[i]!].sort((a, b) => compare(a.path, b.path));
        const root = await this.apply(
          on,
          sorted.map((ch) => ({ path: ch.path, entry: ch.entry ? this.entryOf(ch.entry.mode, ch.entry.id) : null })),
        );
        const tree = root ?? EMPTY_TREE;
        if (!root) this.made.set(EMPTY_HEX, new Uint8Array());
        const sha = gitHash("commit", gitCommitBytes(tree, parents.map((p) => gitOf(c.id, p).sha), restOf(c.bytes)));
        this.named.push({ id: c.id, sha, kind: 3, tree });
        of.set(hex(c.id), { sha, tree });
      }
      await this.keep();
    }
  }

  /// Keep what was worked out: contents, directories and trees in parts, the commits last.
  async keep(): Promise<void> {
    const trees = [...this.made].map(([key, bytes]) => ({ sha: unhexed(key), bytes }));
    const named = this.named.filter((n) => n.kind !== 3);
    const commits = this.named.filter((n) => n.kind === 3);
    let part: { sha: Uint8Array; bytes: Uint8Array }[] = [];
    let bytes = 0;
    for (const t of trees) {
      if (part.length > 0 && bytes + t.bytes.length > 4 << 20) {
        await this.r.repo.gitKeep([], part);
        [part, bytes] = [[], 0];
      }
      part.push(t);
      bytes += t.bytes.length;
    }
    for (let from = 0; from < named.length; from += IDS_PER_CALL) await this.r.repo.gitKeep(named.slice(from, from + IDS_PER_CALL), from === 0 ? part : []);
    if (named.length === 0 && part.length > 0) await this.r.repo.gitKeep([], part);
    for (let from = 0; from < commits.length; from += IDS_PER_CALL) await this.r.repo.gitKeep(commits.slice(from, from + IDS_PER_CALL), []);
    for (const [key, bytes] of this.made) this.hold(unhexed(key), bytes);
    this.made.clear();
    this.named = [];
  }
}

const streams = (c: Placed) => !c.pack && c.raw === undefined && c.length > STREAM_OVER;

/// Contents read together, held together: as much as `READ_AT_ONCE` once unpacked, or one content
/// by itself. A content kept as a zstd frame is counted at what it unpacks to, not what is stored.
export function readTogether(placed: Placed[], budget = READ_AT_ONCE): Placed[][] {
  const out: Placed[][] = [];
  let group: Placed[] = [];
  let bytes = 0;
  for (const c of placed) {
    const held = c.raw ?? c.length;
    if (group.length > 0 && bytes + held > budget) {
      out.push(group);
      group = [];
      bytes = 0;
    }
    group.push(c);
    bytes += held;
  }
  if (group.length > 0) out.push(group);
  return out;
}

function compare(a: Uint8Array, b: Uint8Array): number {
  for (let i = 0; i < Math.min(a.length, b.length); i++) if (a[i] !== b[i]) return a[i]! - b[i]!;
  return a.length - b.length;
}

function unhexed(text: string): Uint8Array {
  const out = new Uint8Array(text.length / 2);
  for (let i = 0; i < out.length; i++) out[i] = parseInt(text.slice(2 * i, 2 * i + 2), 16);
  return out;
}

// --- The pack ----------------------------------------------------------------------------------

/// A pack entry's head: its kind and how large it is unpacked.
function entryHead(kind: number, size: number): Uint8Array {
  const out: number[] = [];
  let byte = (kind << 4) | (size & 0x0f);
  let rest = Math.floor(size / 16);
  while (rest > 0) {
    out.push(byte | 0x80);
    byte = rest & 0x7f;
    rest = Math.floor(rest / 128);
  }
  out.push(byte);
  return Uint8Array.from(out);
}

function adler32(bytes: Uint8Array): number {
  let a = 1;
  let b = 0;
  for (let i = 0; i < bytes.length; ) {
    const end = Math.min(bytes.length, i + 5552);
    for (; i < end; i++) {
      a += bytes[i]!;
      b += a;
    }
    a %= 65521;
    b %= 65521;
  }
  return ((b << 16) | a) >>> 0;
}

/// Bytes as zlib holds them without compressing them: what is cheaper than a compressor for a
/// small object.
function stored(bytes: Uint8Array): Uint8Array {
  const blocks = Math.max(1, Math.ceil(bytes.length / 65535));
  const out = new Uint8Array(2 + 5 * blocks + bytes.length + 4);
  out.set([0x78, 0x01]);
  let at = 2;
  for (let n = 0; n < blocks; n++) {
    const part = bytes.subarray(n * 65535, (n + 1) * 65535);
    out[at] = n === blocks - 1 ? 1 : 0;
    out[at + 1] = part.length & 0xff;
    out[at + 2] = part.length >> 8;
    out[at + 3] = ~part.length & 0xff;
    out[at + 4] = (~part.length >> 8) & 0xff;
    out.set(part, at + 5);
    at += 5 + part.length;
  }
  new DataView(out.buffer).setUint32(at, adler32(bytes));
  return out;
}

const COMPRESS_FROM = 256;

async function zlib(bytes: Uint8Array): Promise<Uint8Array> {
  if (bytes.length < COMPRESS_FROM) return stored(bytes);
  const stream = new Blob([bytes]).stream().pipeThrough(new CompressionStream("deflate"));
  return new Uint8Array(await new Response(stream).arrayBuffer());
}

/// What a fetch is sent: Git's ids of its commits (and nv's, to read them), of its trees, and the
/// placed contents.
export type Planned = { commits: Uint8Array[]; trees: Uint8Array[]; blobs: Placed[]; blobShas: Uint8Array[]; treeSizes: number[] };

export async function plan(d: Deriving, wants: Uint8Array[], haves: Uint8Array[]): Promise<Planned> {
  const walk = await d.r.repo.gitWalk(wants, haves);
  const count = walk.ids.length / 32;
  const commits = Array.from({ length: count }, (_, i) => walk.ids.slice(32 * i, 32 * i + 32));
  const trees: Uint8Array[] = [];
  const treeSet = new Set<string>();
  const treeSizes: number[] = [];
  // A tree is sent once, but looked through once for each tree it is compared with: what it has
  // that one does not, another may have, and the first look may have been the one that was spared.
  const looked = new Set<string>();
  const blobShas: Uint8Array[] = [];
  const blobSet = new Set<string>();
  const none = new Uint8Array(20);
  let queue: [Uint8Array, Uint8Array | null][] = [];
  for (let i = 0; i < count; i++) {
    const parent = walk.parents.slice(20 * i, 20 * i + 20);
    queue.push([walk.trees.slice(20 * i, 20 * i + 20), same(parent, none) ? null : parent]);
  }
  while (queue.length > 0) {
    await d.load(queue.flatMap(([a, b]) => (b ? [a, b] : [a])));
    const next: [Uint8Array, Uint8Array | null][] = [];
    for (const [a, b] of queue) {
      if (b && same(a, b)) continue;
      const pair = b ? `${hex(a)} ${hex(b)}` : hex(a);
      if (looked.has(pair)) continue;
      looked.add(pair);
      if (!treeSet.has(hex(a))) {
        treeSet.add(hex(a));
        trees.push(a);
        treeSizes.push(d.tree(a).length);
      }
      const theirs = b ? parseGitTree(d.tree(b)) : new Map<string, GitEntry>();
      for (const [name, e] of parseGitTree(d.tree(a))) {
        const t = theirs.get(name);
        if (t && same(t.sha, e.sha)) continue;
        if (e.mode === MODE_DIR) next.push([e.sha, t && t.mode === MODE_DIR ? t.sha : null]);
        else if (e.mode !== MODE_GITLINK && !blobSet.has(hex(e.sha))) {
          blobSet.add(hex(e.sha));
          blobShas.push(e.sha);
        }
      }
    }
    queue = next;
  }
  const ids: Uint8Array[] = [];
  for (let from = 0; from < blobShas.length; from += IDS_PER_CALL) {
    const part = blobShas.slice(from, from + IDS_PER_CALL);
    const named = new Map((await d.r.repo.gitNamed(part)).map((n) => [n.sha, n.id]));
    for (const sha of part) {
      const id = named.get(hex(sha));
      if (!id) throw new Error(`Git's blob ${hex(sha)} names no content here`);
      ids.push(id);
    }
  }
  const blobs: Placed[] = [];
  for (let from = 0; from < ids.length; from += IDS_PER_CALL) blobs.push(...(await d.r.repo.where(ids.slice(from, from + IDS_PER_CALL))));
  if (blobs.length < ids.length) throw new Error("a content Git is to be sent is not in this repository");
  return { commits, trees, blobs, blobShas, treeSizes };
}

/// The pack, a piece at a time, its SHA-1 last.
export async function* pack(d: Deriving, planned: Planned): AsyncGenerator<Uint8Array> {
  const sum = sha1.create();
  const out = (bytes: Uint8Array) => (sum.update(bytes), bytes);
  const head = new Uint8Array(12);
  head.set(encoder.encode("PACK"));
  const view = new DataView(head.buffer);
  view.setUint32(4, 2);
  view.setUint32(8, planned.commits.length + planned.trees.length + planned.blobs.length);
  yield out(head);
  const whole = async (kind: number, bytes: Uint8Array) => {
    const z = await zlib(bytes);
    const h = entryHead(kind, bytes.length);
    const entry = new Uint8Array(h.length + z.length);
    entry.set(h);
    entry.set(z, h.length);
    return out(entry);
  };
  for (let from = 0; from < planned.commits.length; ) {
    const got = await d.r.repo.gitCommits(planned.commits.slice(from, from + IDS_PER_CALL));
    for (const bytes of got) yield await whole(KINDS.commit, bytes);
    from += got.length;
  }
  for (let from = 0; from < planned.trees.length; ) {
    const part = planned.trees.slice(from, from + IDS_PER_CALL);
    const asked = part.filter((s) => hex(s) !== EMPTY_HEX);
    const got = asked.length > 0 ? await d.r.repo.gitTrees(asked) : [];
    // As many of the part as were handed over, in order; the empty tree is no one's to hand over.
    let taken = 0;
    for (const sha of part) {
      if (hex(sha) === EMPTY_HEX) {
        yield await whole(KINDS.tree, new Uint8Array());
      } else if (taken < got.length) {
        const bytes = got[taken++]!;
        if (hex(gitHash("tree", bytes)) !== hex(sha)) throw new Error(`Git's tree ${hex(sha)} is not as it was kept`);
        yield await whole(KINDS.tree, bytes);
      } else break;
      from++;
    }
  }
  for (const c of planned.blobs.filter(streams)) {
    {
      yield out(entryHead(KINDS.blob, c.length));
      const own = blobHasher();
      const reader = (await d.r.direct(c)).pipeThrough(
        new TransformStream<Uint8Array, Uint8Array>({ transform: (chunk, to) => (own.update(chunk), to.enqueue(chunk)) }),
      ).pipeThrough(new CompressionStream("deflate")).getReader();
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        yield out(value);
      }
      if (hex(own.digest()) !== hex(c.id)) throw new Error(`content ${hex(c.id)} is not in the bucket as it was kept`);
    }
  }
  for (const group of readTogether(planned.blobs.filter((c) => !streams(c)))) {
    const read = await d.r.read(group);
    for (const c of group) {
      const content = read.get(hex(c.id))!;
      if (hex(blobId(content)) !== hex(c.id)) throw new Error(`content ${hex(c.id)} is not in the bucket as it was kept`);
      yield await whole(KINDS.blob, content);
    }
  }
  yield sum.digest();
}

// --- The protocol ------------------------------------------------------------------------------

const AGENT = "agent=nv";

/// The answer to `GET info/refs?service=git-upload-pack`, with protocol version 2.
export function advertisement(): Uint8Array {
  return cat(pkt("# service=git-upload-pack\n"), FLUSH, pkt("version 2\n"), pkt(`${AGENT}\n`), pkt("ls-refs\n"), pkt("fetch\n"), pkt("object-format=sha1\n"), FLUSH);
}

export function cat(...parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
}

const line = (bytes: Uint8Array) => new TextDecoder().decode(bytes).replace(/\n$/, "");

/// A command of protocol version 2: its name, what it says of itself, and its arguments.
export function command(body: Uint8Array): { name: string; capabilities: string[]; args: string[] } {
  const all = pkts(body);
  let at = 0;
  const capabilities: string[] = [];
  let name: string | null = null;
  for (; at < all.length && all[at]!.kind === "data"; at++) {
    const text = line((all[at] as { bytes: Uint8Array }).bytes);
    if (text.startsWith("command=")) {
      if (name !== null) throw new GitRefusal("a request names one command");
      name = text.slice("command=".length);
    } else capabilities.push(text);
  }
  if (name === null) throw new GitRefusal("a request names its command (`command=`)");
  const args: string[] = [];
  if (all[at]?.kind === "delim") {
    for (at++; at < all.length && all[at]!.kind === "data"; at++) args.push(line((all[at] as { bytes: Uint8Array }).bytes));
  }
  if (all[at]?.kind !== "flush" || at !== all.length - 1) throw new GitRefusal("a request ends in a flush-pkt, after its arguments");
  for (const c of capabilities) {
    if (c.startsWith("object-format=") && c !== "object-format=sha1") throw new GitRefusal("this server names objects by SHA-1 alone");
  }
  return { name, capabilities, args };
}

/// The refs, `refs/heads/<name>` to Git, and HEAD, which is `main` where there is one.
export async function lsRefs(r: Reading, args: string[]): Promise<Uint8Array> {
  let symrefs = false;
  const prefixes: string[] = [];
  for (const arg of args) {
    if (arg === "symrefs") symrefs = true;
    else if (arg === "peel" || arg === "unborn") continue;
    else if (arg.startsWith("ref-prefix ")) prefixes.push(arg.slice("ref-prefix ".length));
    else throw new GitRefusal(`ls-refs takes no \`${arg.slice(0, 64)}\``);
  }
  const all = await r.repo.gitRefs();
  const wanted = (name: string) => prefixes.length === 0 || prefixes.some((p) => name.startsWith(p));
  // Only the refs asked for are worked out: one that cannot be is no reason not to name another.
  const head = all.find((ref) => ref.name === "main") ?? all[0];
  const named = all.filter(({ name }) => wanted(`refs/heads/${name}`));
  const tips = [...(head && wanted("HEAD") ? [head.tip] : []), ...named.map((ref) => ref.tip)];
  const d = new Deriving(r);
  for (const tip of tips) await d.commitsTo(tip);
  const known = new Map<string, Uint8Array>();
  for (let from = 0; from < tips.length; from += IDS_PER_CALL) {
    for (const k of await r.repo.gitKnown(tips.slice(from, from + IDS_PER_CALL))) known.set(k.id, k.sha);
  }
  const out: Uint8Array[] = [];
  if (head && wanted("HEAD")) out.push(pkt(`${hex(known.get(hex(head.tip))!)} HEAD${symrefs ? ` symref-target:refs/heads/${head.name}` : ""}\n`));
  for (const { name, tip } of named) out.push(pkt(`${hex(known.get(hex(tip))!)} refs/heads/${name}\n`));
  out.push(FLUSH);
  return cat(...out);
}

/// The answer to `fetch`: what is acknowledged, then the pack, multiplexed on band 1.
export async function fetchPack(r: Reading, args: string[]): Promise<ReadableStream<Uint8Array>> {
  const wants: string[] = [];
  const haves: string[] = [];
  let done = false;
  for (const arg of args) {
    const [word, value] = arg.split(" ", 2) as [string, string | undefined];
    if ((word === "want" || word === "have") && value !== undefined && /^[0-9a-f]{40}$/.test(value)) (word === "want" ? wants : haves).push(value);
    else if (arg === "done") done = true;
    else if (["thin-pack", "no-progress", "include-tag", "ofs-delta"].includes(arg)) continue;
    else throw new GitRefusal(`this server does not take \`${arg.slice(0, 64)}\` in a fetch`);
  }
  if (wants.length === 0) throw new GitRefusal("a fetch wants something");
  const named = new Map((await namedOf(r, [...wants, ...haves])).map((n) => [n.sha, n]));
  const wanted: Uint8Array[] = [];
  for (const w of wants) {
    const n = named.get(w);
    if (!n || n.kind !== 3) throw new GitRefusal(`upload-pack: not our ref ${w}`);
    wanted.push(n.id);
  }
  const common = haves.filter((h) => named.get(h)?.kind === 3);
  const d = new Deriving(r);
  const planned = await plan(
    d,
    wanted,
    common.map((h) => named.get(h)!.id),
  );
  const head: Uint8Array[] = [];
  if (!done) {
    head.push(pkt("acknowledgments\n"));
    if (common.length === 0) head.push(pkt("NAK\n"));
    for (const h of common) head.push(pkt(`ACK ${h}\n`));
    head.push(pkt("ready\n"), DELIM);
  }
  head.push(pkt("packfile\n"));
  const parts = sideband(cat(...head), pack(d, planned));
  return new ReadableStream<Uint8Array>({
    async pull(controller) {
      const { done, value } = await parts.next();
      if (done) controller.close();
      else controller.enqueue(value);
    },
    async cancel() {
      await parts.return(undefined);
    },
  });
}

/// Git's ids of these commits of the line `tip` ends, worked out where they are not yet (each
/// commit of the line before them too) and kept, as a fetch works them out.
export async function commitShas(r: Reading, tip: Uint8Array, ids: Uint8Array[]): Promise<Map<string, string>> {
  await new Deriving(r).commitsTo(tip);
  const out = new Map<string, string>();
  for (let from = 0; from < ids.length; from += IDS_PER_CALL) {
    for (const k of await r.repo.gitKnown(ids.slice(from, from + IDS_PER_CALL))) if (k.kind === 3) out.set(k.id, hex(k.sha));
  }
  for (const id of ids) if (!out.has(hex(id))) throw new Error(`commit ${hex(id)} has no Git id after its line was worked out`);
  return out;
}

async function namedOf(r: Reading, shas: string[]) {
  const out: { sha: string; id: Uint8Array; kind: number }[] = [];
  const all = [...new Set(shas)].map(unhexed);
  for (let from = 0; from < all.length; from += IDS_PER_CALL) out.push(...(await r.repo.gitNamed(all.slice(from, from + IDS_PER_CALL))));
  return out;
}

/// What is to be sent, as pkt-lines of band 1 of up to a pkt-line's worth each; an error met on
/// the way as band 3, after which nothing more comes.
async function* sideband(head: Uint8Array, data: AsyncGenerator<Uint8Array>): AsyncGenerator<Uint8Array> {
  yield head;
  const room = PKT_MAX - 5;
  let held: Uint8Array[] = [];
  let length = 0;
  const band = (bytes: Uint8Array) => pkt(cat(Uint8Array.of(1), bytes));
  try {
    for await (const piece of data) {
      for (let at = 0; at < piece.length; ) {
        const take = Math.min(room - length, piece.length - at);
        held.push(piece.subarray(at, at + take));
        length += take;
        at += take;
        if (length === room) {
          yield band(cat(...held));
          [held, length] = [[], 0];
        }
      }
    }
    if (length > 0) yield band(cat(...held));
    yield FLUSH;
  } catch (error) {
    yield pkt(cat(Uint8Array.of(3), encoder.encode(`${error instanceof Error ? error.message : String(error)}\n`.slice(0, 1000))));
  }
}

/// A refusal as Git reads one in the answer to a command.
export const refusal = (message: string) => cat(pkt(`ERR ${message.replace(/[\x00-\x1f\x7f]/g, " ").slice(0, 1000)}\n`), FLUSH);

