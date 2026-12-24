// Following Git's writes (`docs/artifacts.md`, "Following Git's writes"): a ref of the Artifacts
// repository a ref is mirrored to, moved there by a Git writer, taken in by the nv server. This is
// the second and third parts of the order of work: a fast-forward of what Artifacts was known to
// have (`sent`) along first parents, with the commits its merges brought, taken in where nv's ref
// is still there. Anything else leaves the ref as it is; a merge of nv's ref and Git's is the next
// part.
//
// What is read from Artifacts is read as a push to the nv server is: the pack in WebAssembly
// (`packread.ts`), each object named by what it holds; the changes of each commit from its tree and
// its parent's (`treediff.ts`). Git's commits keep Git's ids: each is made an nv commit of its
// parent, the paths it changed and the rest of Git's commit as it is, and before anything is sent
// on, Git's tree and Git's id are worked out again from that commit by the server's own derivation
// (`Deriving`, which a fetch and the mirror use), and must be Git's. Then the commits land through
// the push route itself, where every commit is checked, asked to land on the ref's tip and nowhere
// else (`ff`).

import { encode, hex, idOf, unhex } from "./commit.ts";
import { cat, commitShas, Deriving, FLUSH, gitHash, pkt, type Reading } from "./git.ts";
import { advertisedRefs, type Target } from "./gitpush.ts";
import { blobId } from "./hash.ts";
import { type GitObject, PackRefusal, type reading as packReading } from "./packread.ts";
import { PUSH_PARTS_MAX, PUSH_PATHS_MAX } from "./repo.ts";
import { TooManyChanges, treeChanges } from "./treediff.ts";
import { MODE_DIR, MODE_GITLINK } from "./tree.ts";

/// The most a pack fetched from Artifacts may be: what a push to the nv server may carry
/// (`BODY.max`). A history whose pack is larger is not taken in at once (`docs/artifacts.md`).
export const FOLLOW_PACK_MAX = 32 << 20;
/// What following holds of a pack at once: every object of it, unpacked, is kept until the pack is
/// read to its end, so the pack reader's own limit (256 MiB) is lowered here. With the pack (32 MiB)
/// and the push made of it (32 MiB), that is what a Worker's 128 MB has room for, less what the
/// reader takes to make a delta; the deployment check may lower it (`docs/artifacts.md`).
/// And what the changes of its commits may come to: as many paths as a push may change, with as
/// many parts as a push's paths may have, and entries of trees read on the way to them, so that a small pack of trees that name each other
/// many times over is refused while it is read, not once its millions of paths are listed.
export const FOLLOW_LIMITS = { unpacked: 48 << 20, paths: PUSH_PATHS_MAX, parts: PUSH_PARTS_MAX, entries: 4 * PUSH_PATHS_MAX };
/// How long one request to Artifacts, and the reading of its answer, is waited for.
export const FOLLOW_WAIT_MS = 120_000;

/// Why a ref was not followed, and the status the asker is answered with: 409 for what Artifacts
/// holds (nothing lands), 502 for an answer of Artifacts that is not Git's, 503 for one worth
/// asking again.
export class NotFollowed extends Error {
  readonly status: 404 | 409 | 502 | 503;
  constructor(status: 404 | 409 | 502 | 503, message: string) {
    super(message);
    this.status = status;
  }
}

const decoder = new TextDecoder();
const said = (s: string) => s.replace(/[\x00-\x1f\x7f]+/g, " ").trim().slice(0, 300);

/// An answer of Artifacts, read to its end within `max` bytes and `wait` milliseconds.
async function asked(to: Target, url: string, init: RequestInit, max: number, wait: number): Promise<{ response: Response; bytes: Uint8Array }> {
  const send = to.fetch ?? ((request: Request) => fetch(request));
  const timer = new AbortController();
  const held = setTimeout(() => timer.abort(), wait);
  try {
    const response = await send(new Request(url, { ...init, headers: { ...(init.headers ?? {}), authorization: `Bearer ${to.token}` }, signal: timer.signal }));
    const parts: Uint8Array[] = [];
    let length = 0;
    if (response.body) {
      const reader = response.body.getReader();
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        length += value.length;
        if (length > max) {
          await reader.cancel();
          throw new NotFollowed(409, `Artifacts answered with more than ${max.toLocaleString("en-US")} bytes: a history this large is not taken in at once`);
        }
        parts.push(value);
      }
    }
    if (response.status === 408 || response.status === 429 || response.status >= 500) throw new NotFollowed(503, `Artifacts is busy (${response.status}): ${said(decoder.decode(cat(...parts)))}`);
    if (!response.ok) throw new NotFollowed(502, `Artifacts refused (${response.status}): ${said(decoder.decode(cat(...parts)))}`);
    return { response, bytes: cat(...parts) };
  } catch (error) {
    if (error instanceof NotFollowed) throw error;
    if (timer.signal.aborted) throw new NotFollowed(503, `Artifacts did not answer within ${wait} ms`);
    throw new NotFollowed(503, `Artifacts could not be reached: ${said((error as Error).message ?? String(error))}`);
  } finally {
    clearTimeout(held);
  }
}

/// Where `refs/heads/<ref>` is in Artifacts, as `upload-pack` advertises it, or null.
export async function lookAt(to: Target, ref: string, wait = FOLLOW_WAIT_MS): Promise<{ found: string | null; capabilities: Set<string> }> {
  const base = to.url.replace(/\/+$/, "");
  const { response, bytes } = await asked(to, `${base}/info/refs?service=git-upload-pack`, {}, 4 << 20, wait);
  const type = response.headers.get("content-type");
  if (type !== "application/x-git-upload-pack-advertisement") throw new NotFollowed(502, `Artifacts answered the refs with ${said(type ?? "no content type")}, not Git's advertisement`);
  const ad = advertisedRefs(bytes, "git-upload-pack");
  if (typeof ad === "string") throw new NotFollowed(502, `Artifacts: ${ad}`);
  for (const c of ad.capabilities) {
    if (c.startsWith("object-format=") && c !== "object-format=sha1") throw new NotFollowed(502, `Artifacts names objects by ${said(c.slice("object-format=".length))}, not SHA-1`);
  }
  return { found: ad.refs.get(`refs/heads/${ref}`) ?? null, capabilities: ad.capabilities };
}

/// The pack of what `want` has that `have` does not, from `upload-pack` version 1: not thin, so
/// that every delta in it stands on an object it holds.
export async function fetchPack(to: Target, want: string, have: string | null, capabilities: Set<string>, wait = FOLLOW_WAIT_MS): Promise<Uint8Array> {
  const base = to.url.replace(/\/+$/, "");
  const asking = [...["ofs-delta", "no-progress"].filter((c) => capabilities.has(c)), "agent=nv"];
  const body = cat(pkt(`want ${want} ${asking.join(" ")}\n`), FLUSH, ...(have ? [pkt(`have ${have}\n`)] : []), pkt("done\n"));
  const { response, bytes } = await asked(
    to,
    `${base}/git-upload-pack`,
    { method: "POST", headers: { "content-type": "application/x-git-upload-pack-request", accept: "application/x-git-upload-pack-result" }, body },
    FOLLOW_PACK_MAX,
    wait,
  );
  const type = response.headers.get("content-type");
  if (type !== "application/x-git-upload-pack-result") throw new NotFollowed(502, `Artifacts answered the fetch with ${said(type ?? "no content type")}, not a pack`);
  // One line, `NAK` or `ACK <have>`, and then the pack.
  const length = parseInt(decoder.decode(bytes.subarray(0, 4)), 16);
  const line = Number.isNaN(length) || length < 4 ? "" : decoder.decode(bytes.subarray(4, length));
  if (line !== "NAK\n" && line !== `ACK ${have}\n`) throw new NotFollowed(502, `Artifacts did not answer the fetch as Git's upload-pack does: ${said(line || decoder.decode(bytes.subarray(0, 40)))}`);
  return bytes.subarray(length);
}

/// What is to land: nv's commits made of Git's, each after what it stands on (a merge's side
/// commits before it), the contents they name that the repository does not have, and how many of
/// the commits are the ref's line.
export type TakenIn = { commits: Uint8Array[]; contents: Uint8Array[]; line: number };

type GitCommit = { tree: string; parents: string[]; rest: Uint8Array };

/// A Git commit's tree, parents, and what follows them, as Git wrote it.
function gitCommit(bytes: Uint8Array): GitCommit {
  let at = 0;
  const line = () => {
    const end = bytes.indexOf(0x0a, at);
    if (end < 0) return null;
    const text = decoder.decode(bytes.subarray(at, end));
    return { text, next: end + 1 };
  };
  const first = line();
  const tree = first && /^tree ([0-9a-f]{40})$/.exec(first.text)?.[1];
  if (!first || !tree) throw new NotFollowed(409, "a commit of Artifacts does not begin with its tree");
  at = first.next;
  const parents: string[] = [];
  for (;;) {
    const l = line();
    const parent = l && /^parent ([0-9a-f]{40})$/.exec(l.text)?.[1];
    if (!l || !parent) break;
    parents.push(parent);
    at = l.next;
  }
  return { tree, parents, rest: bytes.subarray(at) };
}

/// Git's commits from `sent` to `found` made nv's, on `on` (nv's commit Git names `sent`). The
/// ref's line is `found`'s first parents back to `sent`; the other parents of a merge on it bring
/// the commits of the pack they reach, down to commits nv has, as the merge's side commits. Each
/// is held to giving back Git's tree and id, every parent named.
export async function takeIn(r: Reading, objects: Map<string, GitObject>, sent: string, found: string, on: Uint8Array): Promise<TakenIn> {
  const commitAt = (sha: string) => {
    const o = objects.get(sha);
    if (!o) return null;
    if (o.kind !== "commit") throw new NotFollowed(409, `${sha} is a ${o.kind}, where a commit was named`);
    return gitCommit(o.bytes);
  };
  // The line, newest first, back to `sent`.
  const line: { sha: string; commit: GitCommit }[] = [];
  for (let at = found; at !== sent; ) {
    const commit = commitAt(at);
    if (!commit || commit.parents.length === 0) {
      throw new NotFollowed(409, `${found} is not on what Artifacts had of the ref (${sent}) by its first parents: only a fast-forward along them is followed`);
    }
    line.push({ sha: at, commit });
    at = commit.parents[0]!;
  }
  line.reverse();
  const onLine = new Set(line.map((c) => c.sha));

  // Each merge's side commits, parents first: those of the pack its other parents reach that no
  // merge before it brought. What they stand on outside the pack is nv's.
  const order: { sha: string; commit: GitCommit; side: boolean }[] = [];
  const brought = new Set<string>();
  const outside = new Set<string>([sent]);
  for (const c of line) {
    for (const p of c.commit.parents.slice(1)) {
      const stack: { sha: string; open: boolean }[] = [{ sha: p, open: false }];
      while (stack.length > 0) {
        const top = stack.pop()!;
        if (top.open) {
          order.push({ sha: top.sha, commit: commitAt(top.sha)!, side: true });
          continue;
        }
        if (top.sha === sent || onLine.has(top.sha) || brought.has(top.sha)) continue;
        const commit = commitAt(top.sha);
        if (!commit) {
          outside.add(top.sha);
          continue;
        }
        if (commit.parents.length === 0) throw new NotFollowed(409, `${c.sha} merges a history that has no commit in common with the ref's (${top.sha} stands on nothing): it is not followed`);
        brought.add(top.sha);
        stack.push({ sha: top.sha, open: true }, ...[...commit.parents].reverse().map((sha) => ({ sha, open: false })));
      }
    }
    order.push({ ...c, side: false });
  }

  // nv's commits for what they stand on outside the pack, and Git's trees of them.
  const of = new Map<string, { id: Uint8Array; tree: string }>();
  {
    const [base] = await r.repo.gitKnown([on]);
    if (!base?.tree) throw new NotFollowed(409, `nv's commit for ${sent} has no Git tree worked out`);
    of.set(sent, { id: on, tree: hex(base.tree) });
    const others = [...outside].filter((sha) => sha !== sent);
    const named = others.length > 0 ? (await r.repo.gitNamed(others.map(unhex))).filter((n) => n.kind === 3) : [];
    const trees = new Map((named.length > 0 ? await r.repo.gitKnown(named.map((n) => n.id)) : []).map((k) => [k.id, k.tree]));
    for (const n of named) {
      const tree = trees.get(hex(n.id));
      if (tree) of.set(n.sha, { id: n.id, tree: hex(tree) });
    }
    for (const sha of others) {
      if (!of.has(sha)) throw new NotFollowed(409, `a merge of Artifacts' \`${found}\` stands on ${sha}, which is neither in the pack nor a commit of this repository`);
    }
  }

  const d = new Deriving(r);
  const treeOf = async (sha: string) => {
    const o = objects.get(sha);
    if (o) {
      if (o.kind !== "tree") throw new NotFollowed(409, `${sha} is a ${o.kind}, where a tree was named`);
      return o.bytes;
    }
    const [bytes] = await r.repo.gitTrees([unhex(sha)]);
    if (!bytes) throw new NotFollowed(409, `the tree ${sha} is neither in the pack nor in this repository`);
    return bytes;
  };
  // A content the pack does not have is one nv's history has, behind `sent`.
  const known = async (shas: string[]) => {
    const out = new Map<string, Uint8Array>();
    const named = shas.length > 0 ? await r.repo.gitNamed(shas.map(unhex)) : [];
    for (const n of named) if (n.kind === 1) out.set(n.sha, n.id);
    return out;
  };

  const commits: Uint8Array[] = [];
  const contents = new Map<string, Uint8Array>();
  const budget = { paths: FOLLOW_LIMITS.paths, parts: FOLLOW_LIMITS.parts, entries: FOLLOW_LIMITS.entries };
  for (const { sha, commit, side } of order) {
    const parents = commit.parents.map((p) => of.get(p)!);
    const parentTree = parents[0]!.tree;
    // A side commit's tree is held to having one name for each file a case-folding file system
    // can tell apart, in each directory it changes: the push holds the ref's line to that.
    const raw = await treeChanges(treeOf, parentTree, commit.tree, budget, { folds: side }).catch((error: unknown) => {
      if (error instanceof TooManyChanges) {
        throw new NotFollowed(409, `the commits from ${sent} to ${found} change more than ${FOLLOW_LIMITS.paths.toLocaleString("en-US")} paths, of more than ${FOLLOW_LIMITS.parts.toLocaleString("en-US")} parts (each directory on the way and the file's name), or read more than ${FOLLOW_LIMITS.entries.toLocaleString("en-US")} entries of trees on the way to them: a history this large is not taken in at once`);
      }
      throw error instanceof NotFollowed ? error : new NotFollowed(409, `${sha}: ${(error as Error).message}`);
    });
    const blobs = raw.filter((c) => c.status !== "D" && c.newMode !== "160000");
    const elsewhere = await known(blobs.filter((c) => !objects.has(c.newId)).map((c) => c.newId));
    const changes = [];
    const gitChanges = [];
    for (const c of raw) {
      const path = Uint8Array.from(c.path, (ch) => ch.charCodeAt(0));
      if (c.status === "D") {
        changes.push({ path, entry: null });
        gitChanges.push({ path, entry: null });
        continue;
      }
      const mode = parseInt(c.newMode, 8);
      let id: Uint8Array;
      if (mode === MODE_GITLINK) id = cat(unhex(c.newId), new Uint8Array(12));
      else {
        const o = objects.get(c.newId);
        if (o) {
          if (o.kind !== "blob") throw new NotFollowed(409, `${c.newId} is a ${o.kind}, where a file was named`);
          id = blobId(o.bytes);
          contents.set(hex(id), o.bytes);
        } else {
          const had = elsewhere.get(c.newId);
          if (!had) throw new NotFollowed(409, `${sha}: the content ${c.newId} of \`${decoder.decode(path)}\` is neither in the pack nor in this repository`);
          id = had;
        }
      }
      if (mode === MODE_DIR) throw new NotFollowed(409, `${sha}: a change of a directory as a whole`);
      changes.push({ path, entry: { mode, id } });
      gitChanges.push({ path, entry: { mode, sha: unhex(c.newId) } });
    }
    // Git's tree and Git's id, worked out again from what nv will hold.
    const sorted = gitChanges.sort((a, b) => compareBytes(a.path, b.path));
    const tree = (await d.apply(parentTree === EMPTY_TREE ? null : unhex(parentTree), sorted)) ?? unhex(EMPTY_TREE);
    if (hex(tree) !== commit.tree) {
      throw new NotFollowed(409, `${sha}: its tree ${commit.tree} is not one nv gives back (a mode or an order Git does not write today), and nv's would be ${hex(tree)}`);
    }
    const gitBytes = cat(new TextEncoder().encode(`tree ${commit.tree}\n${commit.parents.map((p) => `parent ${p}\n`).join("")}`), commit.rest);
    if (hex(gitHash("commit", gitBytes)) !== sha) throw new NotFollowed(409, `${sha}: its commit object is not one nv gives back`);
    const encoded = encode({ parents: parents.map((p) => p.id), rest: commit.rest.slice(), changes });
    commits.push(encoded);
    of.set(sha, { id: idOf(encoded), tree: commit.tree });
  }
  return { commits, contents: [...contents.values()], line: line.length };
}

const EMPTY_TREE = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// Paths in the order of their bytes, as the derivation takes changes.
function compareBytes(a: Uint8Array, b: Uint8Array): number {
  for (let i = 0; i < Math.min(a.length, b.length); i++) if (a[i] !== b[i]) return a[i]! - b[i]!;
  return a.length - b.length;
}

/// Every object of a pack, read whole before any is taken: a pack can be refused after objects of
/// it came out.
export function objectsOf(read: ReturnType<typeof packReading>, pack: Uint8Array): Map<string, GitObject> {
  const out = new Map<string, GitObject>();
  try {
    for (const o of read(pack, { unpacked: FOLLOW_LIMITS.unpacked })) out.set(o.id, o);
  } catch (error) {
    if (error instanceof PackRefusal) throw new NotFollowed(409, `the pack Artifacts sent is not taken: ${error.message}`);
    throw error;
  }
  return out;
}

/// What following a ref is given: the repository and what it reads, the ref and its mirror, the
/// address of Artifacts and a token that reads it, the pack reader, and the push route of the nv
/// server itself, which lands the commits after `after` with `ff`.
export type Following = {
  repo: Reading["repo"];
  r: Reading;
  ref: string;
  mirror: { to: string; sent: string | null; sending: boolean; stopped: { kind: string } | null };
  target: () => Promise<Target>;
  readPack: ReturnType<typeof packReading>;
  land: (body: Uint8Array, commits: number, after: number) => Promise<Response>;
};

/// The ref followed, where Artifacts has it at a fast-forward of what it was known to have and nv's
/// ref is still there: how many commits landed, Git's id of Artifacts' tip, and nv's.
export async function follow(f: Following): Promise<{ followed: number; tip: string; commit?: string; seq?: number }> {
  const { to, sent, sending, stopped } = f.mirror;
  if (stopped && stopped.kind !== "diverged") throw new NotFollowed(409, `the mirror of \`${f.ref}\` stopped (${stopped.kind}): start it again before following it`);
  if (sending) throw new NotFollowed(503, `a push of the mirror's to \`${f.ref}\` is on its way: follow the ref once it is answered`);
  if (sent === null) throw new NotFollowed(409, `Artifacts has not been sent \`${f.ref}\` yet: there is nothing it is known to have to follow from`);
  const head = await f.repo.head(f.ref);
  if (!head) throw new NotFollowed(404, `\`${f.ref}\` is not a ref of this repository`);
  const tip = unhex(head.tip);
  const tipSha = (await commitShas(f.r, tip, [tip])).get(head.tip)!;
  const target = await f.target();
  const { found, capabilities } = await lookAt(target, f.ref);
  if (found === null) throw new NotFollowed(409, `Artifacts has no \`${f.ref}\`: a ref taken away is not followed`);
  // Where nv's ref already is: nothing to take in, and the mirror told, where it was not.
  if (found === tipSha) {
    if (found !== sent) await f.repo.mirrorFollowed(f.ref, to, sent, found);
    return { followed: 0, tip: found };
  }
  if (tipSha !== sent) {
    throw new NotFollowed(409, `nv's \`${f.ref}\` moved past what Artifacts had (${sent}), and a Git writer moved it to ${found}: merging the two is not built yet`);
  }
  const objects = objectsOf(f.readPack, await fetchPack(target, found, sent, capabilities));
  const taken = await takeIn(f.r, objects, sent, found, tip);
  const body = framedAll([...taken.commits, ...taken.contents]);
  if (body.length > FOLLOW_PACK_MAX) {
    throw new NotFollowed(409, `the ${taken.commits.length} commits from ${sent} to ${found} carry more than a push may (${FOLLOW_PACK_MAX.toLocaleString("en-US")} bytes): a history this large is not taken in at once`);
  }
  const landed = await f.land(body, taken.commits.length, head.seq);
  const answer = (await landed.json()) as { status?: string; error?: string; commit?: string; seq?: number };
  if (landed.status === 409 && answer.status === "moved") throw new NotFollowed(409, `nv's \`${f.ref}\` moved while ${found} was taken in: nothing of it landed`);
  if (!landed.ok) throw new NotFollowed(landed.status >= 500 ? 503 : 409, `what Artifacts has of \`${f.ref}\` is not taken: ${answer.error ?? answer.status ?? landed.status}`);
  await f.repo.mirrorFollowed(f.ref, to, sent, found);
  return { followed: taken.line, tip: found, commit: answer.commit!, seq: answer.seq! };
}

/// Frames end to end: a little-endian u32 of each one's length, and its bytes.
function framedAll(parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + 4 + p.length, 0));
  let at = 0;
  for (const p of parts) {
    new DataView(out.buffer).setUint32(at, p.length, true);
    out.set(p, at + 4);
    at += 4 + p.length;
  }
  return out;
}
