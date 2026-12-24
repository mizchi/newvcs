// Pushing a ref of the nv server to a Git server: `receive-pack` version 1 over smart HTTP, as
// Cloudflare Artifacts takes it (`docs/artifacts.md`, "The mirror"). The first step of the
// mirror, and nothing of the mirror yet: what is pushed, from where and when is the caller's.
//
// The pack is the one a fetch from the nv server is sent (`src/git.ts`): what each commit since
// the old value changed, never the whole tree, nothing as a delta. The push names the old value,
// so a Git server that checks it under the ref's lock, as Git's own `receive-pack` does, moves
// the ref only from where it was left; and the advertisement is read first, so a ref that is not
// there is not pushed to at all.

import { hex, unhex } from "./commit.ts";
import { cat, commitShas, Deriving, FLUSH, pack, pkt, pkts, plan, type Planned, type Reading } from "./git.ts";

/// Where a ref is pushed: a repository's smart HTTP address and a token for it, sent as a bearer.
/// `fetch` is the runtime's, or a stand-in's in tests.
export type Target = { url: string; token: string; fetch?: (request: Request) => Promise<Response> };

/// What one push may hold at most, as Artifacts takes it (`docs/artifacts.md`): its bytes, and its
/// objects.
export type Limits = { bytes: number; objects: number };
export const ARTIFACTS_LIMITS: Limits = { bytes: 64 << 20, objects: 50_000 };

export type Pushed =
  /// The ref was moved to `sha`: the tip asked for, or a commit on the way where the push was cut.
  | { kind: "ok"; sha: string; tip: boolean }
  /// The ref is not where the push would move it from: at `found`, or not there (null).
  | { kind: "moved"; found: string | null }
  /// The commit that would be pushed next is past a limit by itself.
  | { kind: "too large"; commit: string; limit: "objects" | "bytes" }
  /// The server is busy, limits the asker or ran out of time: worth asking again, after
  /// `retryAfter` seconds where it says.
  | { kind: "unavailable"; status: number; retryAfter: number | null; said: string }
  /// The push was refused, or the answer is not one that says it landed.
  | { kind: "refused"; said: string };

/// How long one request to the Git server is waited for, in milliseconds ("nothing waits without
/// end"): an answer whole, a push's pack sent included.
export const PUSH_WAIT_MS = 120_000;

export type PushOptions = {
  limits?: Limits;
  /// How many commits are planned at once, at most: fewer than `PLAN_COMMITS`, never more.
  chunk?: number;
  wait?: number;
  /// Told the old value and the commit the ref is about to be moved to, before the push is sent,
  /// and only if it is (`sending`, `docs/artifacts.md`).
  sending?: (old: string | null, to: string) => Promise<void>;
  /// Asked before each part of the pack is sent: false ends the upload there, before its last
  /// byte, so that Git takes none of it, and the push throws.
  going?: () => boolean;
};

const ZEROS = "0".repeat(40);
const AGENT = "agent=nv";
const decoder = new TextDecoder();

/// What a server said, as one line short enough to keep.
const said = (s: string) => s.replace(/[\x00-\x1f\x7f]+/g, " ").trim().slice(0, 1000);

class Answered extends Error {
  readonly pushed: Pushed;
  constructor(pushed: Pushed) {
    super(pushed.kind);
    this.pushed = pushed;
  }
}

/// A refusal, or something worth asking again for, from an answer that is not a success.
function failed(response: Response, bytes: Uint8Array): Pushed {
  const body = said(decoder.decode(bytes));
  const { status } = response;
  if (status === 408 || status === 429 || status >= 500) return { kind: "unavailable", status, retryAfter: retryAfter(response.headers.get("retry-after")), said: body };
  return { kind: "refused", said: `${status}: ${body}` };
}

function retryAfter(value: string | null): number | null {
  if (value === null) return null;
  if (/^\d+$/.test(value.trim())) return Number(value.trim());
  const at = Date.parse(value);
  return Number.isNaN(at) ? null : Math.max(0, Math.ceil((at - Date.now()) / 1000));
}

type Advertised = { refs: Map<string, string>; capabilities: Set<string> };

/// The refs and capabilities of `info/refs?service=git-receive-pack`, protocol version 1.
function advertised(bytes: Uint8Array): Advertised {
  const ad = advertisedRefs(bytes, "git-receive-pack");
  if (typeof ad === "string") throw new Answered({ kind: "refused", said: ad });
  return ad;
}

/// The refs and capabilities of `info/refs?service=<service>`, protocol version 1, or what is
/// wrong with it.
export function advertisedRefs(bytes: Uint8Array, service: "git-receive-pack" | "git-upload-pack"): Advertised | string {
  let all;
  try {
    all = pkts(bytes);
  } catch (error) {
    return `the refs it advertised are not pkt-lines: ${(error as Error).message}`;
  }
  const lines = all.map((p) => (p.kind === "data" ? decoder.decode(p.bytes) : p.kind));
  if (lines[0] !== `# service=${service}\n` || lines[1] !== "flush" || lines.at(-1) !== "flush" || lines.slice(2, -1).some((l) => l === "flush" || l === "delim")) {
    return `it does not advertise refs as Git's ${service.slice(4)} does`;
  }
  const refs = new Map<string, string>();
  let capabilities = new Set<string>();
  for (const [i, l] of lines.slice(2, -1).entries()) {
    const [head, caps] = l.replace(/\n$/, "").split("\0", 2) as [string, string | undefined];
    const m = /^([0-9a-f]{40}) (\S+)$/.exec(head);
    if (!m || (i === 0) !== (caps !== undefined)) return `a ref it advertised is not one: ${said(l).slice(0, 200)}`;
    if (caps !== undefined) capabilities = new Set(caps.split(" ").filter(Boolean));
    if (m[2] !== "capabilities^{}") refs.set(m[2]!, m[1]!);
  }
  return { refs, capabilities };
}

/// The most one object may come to in a pack: its head and its bytes as zlib holds them, stored
/// or deflated, at their worst.
const entryBound = (n: number) => 10 + n + 5 * Math.ceil(Math.max(n, 1) / 16384) + 16;
/// A pack's head and its SHA-1.
const PACK_FRAME = 12 + 20;

/// How many commits are planned at once, at most, to size a push: what is planned is held, and a
/// history of thousands of commits planned whole would not fit in a Worker.
export const PLAN_COMMITS = 64;

/// Pushes `tip`, a commit of the nv repository `r` reads, to `refs/heads/<ref>` of `to`, from
/// `old` (Git's id of the commit the ref was left at, or null where there was none). A push past
/// `limits` is cut at the last commit that fits, which the answer names: the caller pushes on
/// from there.
export async function pushRef(r: Reading, to: Target, ref: string, old: string | null, tip: Uint8Array, options: PushOptions = {}): Promise<Pushed> {
  const limits = options.limits ?? ARTIFACTS_LIMITS;
  const wait = options.wait ?? PUSH_WAIT_MS;
  const send = to.fetch ?? ((request: Request) => fetch(request));
  // Each request, and the reading of its answer, within `wait`.
  const ask = async (url: string, init: RequestInit = {}) => {
    const timer = new AbortController();
    const held = setTimeout(() => timer.abort(), wait);
    try {
      const response = await send(new Request(url, { ...init, signal: timer.signal }));
      return { response, bytes: new Uint8Array(await response.arrayBuffer()) };
    } catch (error) {
      if (timer.signal.aborted) throw new Answered({ kind: "unavailable", status: 0, retryAfter: null, said: `no answer within ${wait} ms` });
      throw error;
    } finally {
      clearTimeout(held);
    }
  };
  const base = to.url.replace(/\/+$/, "");
  const name = `refs/heads/${ref}`;
  const headers = { authorization: `Bearer ${to.token}` };
  try {
    const tipSha = (await commitShas(r, tip, [tip])).get(hex(tip))!;
    const looked = await ask(`${base}/info/refs?service=git-receive-pack`, { headers });
    if (!looked.response.ok) return failed(looked.response, looked.bytes);
    const type = looked.response.headers.get("content-type");
    if (type !== "application/x-git-receive-pack-advertisement") {
      return { kind: "refused", said: `it answered the refs with ${said(type ?? "no content type")}, not Git's advertisement` };
    }
    const { refs, capabilities } = advertised(looked.bytes);
    const found = refs.get(name) ?? null;
    if (found !== old) return { kind: "moved", found };
    if (old === tipSha) return { kind: "ok", sha: tipSha, tip: true };
    if (!capabilities.has("report-status")) return { kind: "refused", said: "it does not report what a push did (`report-status`)" };
    for (const c of capabilities) {
      if (c.startsWith("object-format=") && c !== "object-format=sha1") return { kind: "refused", said: `it names objects by ${said(c.slice("object-format=".length))}, not SHA-1` };
    }

    // What is pushed: the tip, or the last commit on the way to it that fits.
    const haves: Uint8Array[] = [];
    if (old !== null) {
      const [known] = await r.repo.gitNamed([unhex(old)]);
      if (!known || known.kind !== 3) throw new Error(`the ref was left at ${old}, which names no commit of this repository`);
      haves.push(known.id);
    }
    const d = new Deriving(r);
    const walk = await r.repo.gitWalk([tip], haves);
    const count = walk.ids.length / 32;
    // Oldest first, the ref's line alone: the side commits its merges brought go with them.
    let line = Array.from({ length: count }, (_, i) => ({ id: walk.ids.slice(32 * (count - 1 - i), 32 * (count - i)), sha: hex(walk.shas.slice(20 * (count - 1 - i), 20 * (count - i))), side: walk.sides[count - 1 - i] === 1 })).filter((c) => !c.side);
    // Two nv commits can be one Git commit (one sets a file to what it was, or a directory to
    // what its files were), and Git's id names only the first worked out: where that one is off
    // the tip's line, the walk went past the other, which the ref was left at, and goes on from it.
    const twin = old === null ? -1 : line.findLastIndex((c) => c.sha === old);
    if (twin >= 0) {
      haves.splice(0, haves.length, line[twin]!.id);
      line = line.slice(twin + 1);
    }
    if (line.length === 0) return { kind: "refused", said: `${tipSha} is not ahead of ${old}, where the ref is: only a fast-forward is pushed` };
    // The oldest stands on the old value, or on nothing where there was none: else the ref would
    // be moved off its line.
    const [oldest] = await r.repo.gitCommits([line[0]!.id]);
    const parent = /^tree [0-9a-f]{40}\n(?:parent ([0-9a-f]{40})\n)?/.exec(decoder.decode(oldest!.subarray(0, 120)))?.[1] ?? null;
    if (parent !== old) return { kind: "refused", said: `${tipSha} is not ahead of ${old ?? "nothing"}, where the ref is: only a fast-forward is pushed` };

    // The commits that fit, oldest first, a part at a time: a part that does not fit is halved
    // until one commit is left, and one commit that does not is where the push stops. What each
    // part adds is counted once: a tree or a content the parts before it have is not.
    const chosen: Planned = { commits: [], trees: [], blobs: [], blobShas: [], treeSizes: [] };
    const seen = new Set<string>();
    let [objects, bytes] = [0, PACK_FRAME];
    const most = Math.min(PLAN_COMMITS, Math.max(1, options.chunk ?? PLAN_COMMITS));
    let n = most;
    let from = 0;
    while (from < line.length) {
      n = Math.min(n, line.length - from);
      const part = await plan(d, [line[from + n - 1]!.id], from === 0 ? haves : [line[from - 1]!.id]);
      const trees = part.trees.flatMap((t, i) => (seen.has(`t${hex(t)}`) ? [] : [{ t, size: part.treeSizes[i]! }]));
      const blobs = part.blobs.filter((c) => !seen.has(`b${hex(c.id)}`));
      let added = 0;
      for (let at = 0; at < part.commits.length; ) {
        const got = await r.repo.gitCommits(part.commits.slice(at));
        for (const b of got) added += entryBound(b.length);
        at += got.length;
      }
      for (const { size } of trees) added += entryBound(size);
      for (const c of blobs) added += entryBound(c.raw ?? c.length);
      const more = part.commits.length + trees.length + blobs.length;
      const over = objects + more > limits.objects ? ("objects" as const) : bytes + added > limits.bytes ? ("bytes" as const) : null;
      if (over) {
        if (n > 1) {
          n >>= 1;
          continue;
        }
        if (from === 0) return { kind: "too large", commit: line[0]!.sha, limit: over };
        break;
      }
      chosen.commits.push(...part.commits);
      for (const { t, size } of trees) (seen.add(`t${hex(t)}`), chosen.trees.push(t), chosen.treeSizes.push(size));
      for (const c of blobs) (seen.add(`b${hex(c.id)}`), chosen.blobs.push(c));
      [objects, bytes] = [objects + more, bytes + added];
      from += n;
      n = Math.min(most, 2 * n);
    }
    const at = from - 1;
    const target = line[at]!.sha;
    await options.sending?.(old, target);

    const asked = [...["report-status", "atomic", "object-format=sha1"].filter((c) => capabilities.has(c)), AGENT];
    const head = cat(pkt(`${old ?? ZEROS} ${target} ${name}\0${asked.join(" ")}\n`), FLUSH);
    const parts = pack(d, chosen);
    let headSent = false;
    const body = new ReadableStream<Uint8Array>({
      async pull(controller) {
        if (!headSent) {
          headSent = true;
          return controller.enqueue(head);
        }
        if (options.going && !options.going()) {
          await parts.return(undefined);
          return controller.error(new Error("the push was stopped while its pack was sent"));
        }
        const { done, value } = await parts.next();
        if (done) controller.close();
        else controller.enqueue(value);
      },
      async cancel() {
        await parts.return(undefined);
      },
    });
    const answer = await ask(`${base}/git-receive-pack`, {
      method: "POST",
      headers: { ...headers, "content-type": "application/x-git-receive-pack-request", accept: "application/x-git-receive-pack-result" },
      body,
      duplex: "half",
    } as RequestInit);
    if (!answer.response.ok) return failed(answer.response, answer.bytes);
    const report = reported(answer.bytes, name);
    return report ?? { kind: "ok", sha: target, tip: at === line.length - 1 };
  } catch (error) {
    if (error instanceof Answered) return error.pushed;
    throw error;
  }
}

/// What `report-status` says of the push: nothing where the ref was moved, or why it was not.
function reported(bytes: Uint8Array, name: string): Pushed | null {
  let all;
  try {
    all = pkts(bytes);
  } catch (error) {
    return { kind: "refused", said: `its report is not pkt-lines: ${(error as Error).message}` };
  }
  const lines = all.map((p) => (p.kind === "data" ? decoder.decode(p.bytes).replace(/\n$/, "") : `(${p.kind})`));
  const whole = lines.join("; ");
  if (lines.length !== 3 || lines[2] !== "(flush)") return { kind: "refused", said: `its report is not one of a push of one ref: ${said(whole)}` };
  if (lines[0] !== "unpack ok") return { kind: "refused", said: said(lines[0]!.replace(/^unpack /, "the pack was not taken: ")) };
  if (lines[1] === `ok ${name}`) return null;
  if (lines[1]!.startsWith(`ng ${name} `)) return { kind: "refused", said: said(lines[1]!.slice(`ng ${name} `.length)) };
  return { kind: "refused", said: `its report names another ref: ${said(whole)}` };
}
