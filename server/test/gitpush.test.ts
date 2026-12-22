// Pushing a ref to a Git server (`src/gitpush.ts`, `docs/artifacts.md`, "The mirror"), against a
// stand-in for Cloudflare Artifacts made of real Git: a bare repository answered by
// `git http-backend`, as Artifacts answers `receive-pack` version 1. Git is the oracle: what it
// keeps of a push is read back with Git, and its ids are the ones the nv server gives a fetch.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import { blobIdOf, encode, type Commit, idOf } from "../src/commit.ts";
import { bucket, registerWorkerd, storage, stub } from "./durable.ts";

registerWorkerd();
const { Repo } = await import("../src/repo.ts");
const index = await import("../src/index.ts");
const worker = index.default;
const { readingOf } = index;
const { commitShas } = await import("../src/git.ts");
const { pushRef, PLAN_COMMITS } = await import("../src/gitpush.ts");

const ADMIN = "a-key-of-the-tests-own-not-a-secret";
const objects = new Map<string, object>();
const env = {
  NV_ADMIN: ADMIN,
  OBJECTS: bucket(),
  REPO: {
    idFromName: (name: string) => name,
    get(name: string) {
      let held = objects.get(name);
      if (!held) objects.set(name, (held = stub(new Repo({ storage: storage() } as never, {} as never))));
      return held;
    },
  },
};
const ask = (path: string, init: RequestInit = {}) =>
  worker.fetch(new Request(`http://server${path}`, { ...init, headers: { authorization: `Bearer ${ADMIN}` } }) as never, env as never) as Promise<Response>;

const dir = mkdtempSync(join(tmpdir(), "nv-gitpush-"));
after(() => rmSync(dir, { recursive: true, force: true }));

const GIT_ENV = {
  ...process.env,
  GIT_CONFIG_GLOBAL: "/dev/null",
  GIT_CONFIG_SYSTEM: "/dev/null",
  GIT_TERMINAL_PROMPT: "0",
  GIT_AUTHOR_NAME: "t",
  GIT_AUTHOR_EMAIL: "t@example.com",
  GIT_AUTHOR_DATE: "@1 +0000",
  GIT_COMMITTER_NAME: "t",
  GIT_COMMITTER_EMAIL: "t@example.com",
  GIT_COMMITTER_DATE: "@1 +0000",
};
const git = (args: string[], cwd = dir) => execFileSync("git", args, { cwd, env: GIT_ENV, encoding: "utf8", timeout: 60_000 }).trim();

/// A bare repository that takes pushes over HTTP, as Artifacts does.
function bare(name: string): string {
  const path = join(dir, `${name}.git`);
  git(["init", "-q", "--bare", path]);
  git(["config", "http.receivepack", "true"], path);
  return path;
}

type Asked = { method: string; url: string; authorization: string | null };

/// `git http-backend` answering requests for the repositories under `dir`, as a `fetch` the push
/// client is handed. `before` runs before each request is answered, and may change what Git holds.
function standIn(asked: Asked[], before: (request: Request) => void = () => {}) {
  return async (request: Request): Promise<Response> => {
    const url = new URL(request.url);
    asked.push({ method: request.method, url: url.pathname + url.search, authorization: request.headers.get("authorization") });
    before(request);
    const body = request.body ? new Uint8Array(await request.arrayBuffer()) : new Uint8Array();
    const child = spawn("git", ["http-backend"], {
      env: {
        ...GIT_ENV,
        GIT_PROJECT_ROOT: dir,
        GIT_HTTP_EXPORT_ALL: "1",
        PATH_INFO: url.pathname.replace(/^\/git/, ""),
        QUERY_STRING: url.search.slice(1),
        REQUEST_METHOD: request.method,
        CONTENT_TYPE: request.headers.get("content-type") ?? "",
        CONTENT_LENGTH: String(body.length),
        REMOTE_USER: "t",
        REMOTE_ADDR: "127.0.0.1",
      },
    });
    const out: Buffer[] = [];
    child.stdout.on("data", (b: Buffer) => out.push(b));
    // `http-backend` answers a GET without reading what it is sent, and may be gone before the
    // empty body is written: what it answers is what counts.
    child.stdin.on("error", () => {});
    child.stdin.end(body);
    await new Promise((done) => child.on("close", done));
    const all = Buffer.concat(out);
    const split = all.indexOf("\r\n\r\n");
    const headers = new Headers();
    let status = 200;
    for (const header of all.subarray(0, split).toString().split("\r\n")) {
      const [key, ...rest] = header.split(": ");
      if (key!.toLowerCase() === "status") status = parseInt(rest.join(": "), 10);
      else headers.append(key!, rest.join(": "));
    }
    return new Response(all.subarray(split + 4), { status, headers });
  };
}

const text = (s: string) => new TextEncoder().encode(s);
const u32 = (n: number) => new Uint8Array(new Uint32Array([n]).buffer);
const cat = (...parts: Uint8Array[]) => {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
};
const frame = (...parts: Uint8Array[]) => cat(...parts.flatMap((p) => [u32(p.length), p]));
type Change = [string, string | null];
const commit = (parent: Uint8Array | null, changes: Change[], message: string) =>
  encode({
    parents: parent ? [parent] : [],
    rest: text(`author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\n${message}\n`),
    changes: changes.map(([path, content]) => ({ path: text(path), entry: content === null ? null : { mode: 0o100644, id: blobIdOf(text(content)) } })),
  } satisfies Commit);

/// Commits pushed to the nv server, each on the one before: their ids, oldest first.
async function nvPush(repo: string, ref: string, steps: Change[][], on: { id: Uint8Array | null; seq: number } = { id: null, seq: 0 }) {
  let parent = on.id;
  const commits: Uint8Array[] = [];
  const contents = new Map<string, Uint8Array>();
  for (const [i, changes] of steps.entries()) {
    const c = commit(parent, changes, `commit ${on.seq + i + 1}`);
    commits.push(c);
    parent = idOf(c);
    for (const [, content] of changes) if (content !== null) contents.set(content, text(content));
  }
  const r = await ask(`/o/${repo}/push/${ref}?after=${on.seq}&commits=${commits.length}`, { method: "POST", body: frame(...commits, ...contents.values()) });
  assert.equal(r.status, 200, await r.clone().text());
  return { ids: commits.map(idOf), at: { id: parent!, seq: on.seq + commits.length } };
}

const reading = (name: string) => readingOf(env as never, env.REPO.get(`o/${name}`) as never);
const shaOf = async (name: string, tip: Uint8Array, id = tip) => (await commitShas(reading(name), tip, [id])).get(Buffer.from(id).toString("hex"))!;
const target = (name: string, asked: Asked[], before?: (request: Request) => void) => ({
  url: `https://artifacts.example/git/${name}.git`,
  token: "art_v2_a-token-of-the-tests-own",
  fetch: standIn(asked, before),
});

test("one commit is pushed to an empty repository with the id the nv server gives a fetch", async () => {
  const { ids } = await nvPush("one", "main", [[["a.txt", "a\n"], ["d/e.txt", "deep\n"]]]);
  const path = bare("one");
  const asked: Asked[] = [];
  const sending: [string | null, string][] = [];
  const pushed = await pushRef(reading("one"), target("one", asked), "main", null, ids[0]!, { sending: async (old, to) => void sending.push([old, to]) });
  const sha = await shaOf("one", ids[0]!);
  assert.deepEqual(pushed, { kind: "ok", sha, tip: true });
  assert.equal(git(["rev-parse", "refs/heads/main"], path), sha);
  assert.equal(git(["show", "main:d/e.txt"], path), "deep");
  assert.equal(git(["fsck", "--strict", "--no-dangling"], path), "");
  // The ref is said to be moving before it is moved, and every request bears the token.
  assert.deepEqual(sending, [[null, sha]]);
  assert.deepEqual(
    asked.map((a) => [a.method, a.url]),
    [
      ["GET", "/git/one.git/info/refs?service=git-receive-pack"],
      ["POST", "/git/one.git/git-receive-pack"],
    ],
  );
  for (const a of asked) assert.equal(a.authorization, "Bearer art_v2_a-token-of-the-tests-own");
});

test("a history is pushed, then what came after it, sending only what the ref did not have", async () => {
  const first = await nvPush("hist", "main", [[["a.txt", "1\n"]], [["b.txt", "2\n"]], [["d/c.txt", "3\n"]]]);
  const path = bare("hist");
  const asked: Asked[] = [];
  const one = await pushRef(reading("hist"), target("hist", asked), "main", null, first.at.id!);
  assert.equal(one.kind, "ok");
  const sent = await shaOf("hist", first.at.id!);
  assert.equal(git(["rev-list", "--count", "main"], path), "3");
  const more = await nvPush("hist", "main", [[["a.txt", "4\n"]], [["d/c.txt", null]]], first.at);
  const objectsBefore = Number(git(["count-objects", "-v"], path).match(/in-pack: (\d+)/)?.[1] ?? 0) + Number(git(["count-objects", "-v"], path).match(/^count: (\d+)/m)![1]);
  const two = await pushRef(reading("hist"), target("hist", asked), "main", sent, more.at.id!);
  const tip = await shaOf("hist", more.at.id!);
  assert.deepEqual(two, { kind: "ok", sha: tip, tip: true });
  assert.equal(git(["rev-list", "--count", "main"], path), "5");
  assert.equal(git(["rev-parse", "main~2"], path), sent);
  assert.equal(git(["ls-tree", "-r", "--name-only", "main"], path), "a.txt\nb.txt");
  assert.equal(git(["fsck", "--strict", "--no-dangling"], path), "");
  // Two commits, the root tree of each and the one content that changed: nothing the ref had.
  const objectsAfter = Number(git(["count-objects", "-v"], path).match(/in-pack: (\d+)/)?.[1] ?? 0) + Number(git(["count-objects", "-v"], path).match(/^count: (\d+)/m)![1]);
  assert.equal(objectsAfter - objectsBefore, 5);
});

test("a ref that is not where it was left is not pushed to", async () => {
  const { ids, at } = await nvPush("moved", "main", [[["a.txt", "a\n"]], [["a.txt", "b\n"]]]);
  const path = bare("moved");
  const first = await shaOf("moved", at.id!, ids[0]!);
  await pushRef(reading("moved"), target("moved", []), "main", null, ids[0]!);
  // Somebody else moves it, here to a commit of their own.
  const work = join(dir, "moved-work");
  git(["clone", "-q", "-b", "main", path, work]);
  git(["commit", "-q", "--allow-empty", "-m", "theirs"], work);
  git(["push", "-q", "origin", "HEAD:main"], work);
  const theirs = git(["rev-parse", "HEAD"], work);
  const asked: Asked[] = [];
  let said = false;
  const pushed = await pushRef(reading("moved"), target("moved", asked), "main", first, at.id!, { sending: async () => void (said = true) });
  assert.deepEqual(pushed, { kind: "moved", found: theirs });
  assert.equal(git(["rev-parse", "main"], path), theirs);
  // Nothing was sent, and nothing was said to be.
  assert.deepEqual(asked.map((a) => a.method), ["GET"]);
  assert.equal(said, false);
  // A ref there is where none was left is moved too.
  assert.deepEqual(await pushRef(reading("moved"), target("moved", []), "main", null, at.id!), { kind: "moved", found: theirs });
});

test("a ref moved between the look and the push is refused by Git, and stays as the other writer left it", async () => {
  const { ids, at } = await nvPush("race", "main", [[["a.txt", "a\n"]], [["a.txt", "b\n"]]]);
  const path = bare("race");
  const first = await shaOf("race", at.id!, ids[0]!);
  await pushRef(reading("race"), target("race", []), "main", null, ids[0]!);
  const work = join(dir, "race-work");
  git(["clone", "-q", "-b", "main", path, work]);
  git(["commit", "-q", "--allow-empty", "-m", "theirs"], work);
  const theirs = git(["rev-parse", "HEAD"], work);
  // The other writer's push lands after the advertisement was read and before ours is sent.
  const pushed = await pushRef(
    reading("race"),
    target("race", [], (request) => {
      if (request.method === "POST") git(["push", "-q", "origin", "HEAD:main"], work);
    }),
    "main",
    first,
    at.id!,
  );
  assert.equal(pushed.kind, "refused", JSON.stringify(pushed));
  assert.equal(git(["rev-parse", "main"], path), theirs);
});

test("a push past the limits of one is cut at a commit, and a commit past them alone is not sent", async () => {
  const steps: Change[][] = Array.from({ length: 6 }, (_, i) => [[`f${i}.txt`, `${i}\n`]]);
  const { ids, at } = await nvPush("cut", "main", steps);
  const path = bare("cut");
  // A commit, its root tree and one content: three objects each, so a push of seven takes two.
  const limits = { objects: 7, bytes: 64 << 20 };
  const one = await pushRef(reading("cut"), target("cut", []), "main", null, at.id!, { limits });
  const second = await shaOf("cut", at.id!, ids[1]!);
  assert.deepEqual(one, { kind: "ok", sha: second, tip: false });
  assert.equal(git(["rev-parse", "main"], path), second);
  const two = await pushRef(reading("cut"), target("cut", []), "main", second, at.id!, { limits });
  assert.deepEqual(two, { kind: "ok", sha: await shaOf("cut", at.id!, ids[3]!), tip: false });
  const three = await pushRef(reading("cut"), target("cut", []), "main", (two as { sha: string }).sha, at.id!, { limits });
  assert.deepEqual(three, { kind: "ok", sha: await shaOf("cut", at.id!), tip: true });
  assert.equal(git(["rev-list", "--count", "main"], path), "6");
  assert.equal(git(["fsck", "--strict", "--no-dangling"], path), "");

  // A commit that alone is past the limit stops there, and says which limit and which commit.
  const big = await nvPush("big", "main", [[["a", "1\n"], ["b", "2\n"], ["c", "3\n"], ["d", "4\n"], ["e", "5\n"], ["f", "6\n"]]]);
  bare("big");
  const asked: Asked[] = [];
  const refused = await pushRef(reading("big"), target("big", asked), "main", null, big.at.id!, { limits });
  assert.deepEqual(refused, { kind: "too large", commit: await shaOf("big", big.at.id!), limit: "objects" });
  assert.deepEqual(asked.map((a) => a.method), ["GET"]);
  const bytes = await pushRef(reading("big"), target("big", []), "main", null, big.at.id!, { limits: { objects: 50_000, bytes: 100 } });
  assert.deepEqual(bytes, { kind: "too large", commit: await shaOf("big", big.at.id!), limit: "bytes" });
});

test("a server that is busy, limits the asker or refuses it is said to, with how long to wait", async () => {
  const { at } = await nvPush("busy", "main", [[["a.txt", "a\n"]]]);
  const answering = (status: number, headers: Record<string, string> = {}) => ({
    url: "https://artifacts.example/git/busy.git",
    token: "t",
    fetch: async () => new Response(`{"errors":[{"code":10401,"message":"busy"}]}`, { status, headers }),
  });
  assert.deepEqual(await pushRef(reading("busy"), answering(503, { "retry-after": "7" }), "main", null, at.id!), {
    kind: "unavailable",
    status: 503,
    retryAfter: 7,
    said: `{"errors":[{"code":10401,"message":"busy"}]}`,
  });
  assert.deepEqual(await pushRef(reading("busy"), answering(429), "main", null, at.id!), {
    kind: "unavailable",
    status: 429,
    retryAfter: null,
    said: `{"errors":[{"code":10401,"message":"busy"}]}`,
  });
  assert.deepEqual(await pushRef(reading("busy"), answering(403), "main", null, at.id!), {
    kind: "refused",
    said: `403: {"errors":[{"code":10401,"message":"busy"}]}`,
  });
});

test("an answer that is not Git's is refused, not taken for a push that landed", async () => {
  const { at } = await nvPush("liar", "main", [[["a.txt", "a\n"]]]);
  bare("liar");
  const real = standIn([]);
  const lying = (answer: Uint8Array) => ({
    url: "https://artifacts.example/git/liar.git",
    token: "t",
    fetch: async (request: Request) => (request.method === "GET" ? real(request) : new Response(answer, { headers: { "content-type": "application/x-git-receive-pack-result" } })),
  });
  const pkt = (s: string) => text(`${(s.length + 4).toString(16).padStart(4, "0")}${s}`);
  for (const answer of [
    text(""),
    cat(pkt("unpack ok\n"), text("0000")),
    cat(pkt("unpack ok\n"), pkt("ok refs/heads/other\n"), text("0000")),
    cat(pkt("unpack index-pack failed\n"), pkt("ok refs/heads/main\n"), text("0000")),
    cat(pkt("unpack ok\n"), pkt("ok refs/heads/main\n")),
    text("zzzz"),
  ]) {
    const pushed = await pushRef(reading("liar"), lying(answer), "main", null, at.id!);
    assert.equal(pushed.kind, "refused", `${new TextDecoder().decode(answer)}: ${JSON.stringify(pushed)}`);
  }
});

test("a server that does not answer is waited for within a limit, and said to be unavailable", async () => {
  const { at } = await nvPush("silent", "main", [[["a.txt", "a\n"]]]);
  const silent = {
    url: "https://artifacts.example/git/silent.git",
    token: "t",
    fetch: (request: Request) =>
      new Promise<Response>((_, fail) => request.signal.addEventListener("abort", () => fail(request.signal.reason))),
  };
  const started = Date.now();
  const pushed = await pushRef(reading("silent"), silent, "main", null, at.id!, { wait: 200 });
  assert.deepEqual(pushed, { kind: "unavailable", status: 0, retryAfter: null, said: "no answer within 200 ms" });
  assert.ok(Date.now() - started < 5_000);
});

test("a tip behind the ref, or off its line, is not pushed: only a fast-forward is", async () => {
  const { ids, at } = await nvPush("behind", "main", [[["a.txt", "a\n"]], [["a.txt", "b\n"]]]);
  const path = bare("behind");
  await pushRef(reading("behind"), target("behind", []), "main", null, at.id!);
  const tip = await shaOf("behind", at.id!);
  const asked: Asked[] = [];
  const back = await pushRef(reading("behind"), target("behind", asked), "main", tip, ids[0]!);
  assert.equal(back.kind, "refused", JSON.stringify(back));
  assert.match((back as { said: string }).said, /not ahead/);
  // A line of its own, from no parent, is not ahead of the ref either.
  const other = await nvPush("behind", "other", [[["z.txt", "z\n"]]]);
  const off = await pushRef(reading("behind"), target("behind", asked), "main", tip, other.at.id!);
  assert.equal(off.kind, "refused", JSON.stringify(off));
  assert.match((off as { said: string }).said, /not ahead/);
  assert.deepEqual(asked.map((a) => a.method), ["GET", "GET"]);
  assert.equal(git(["rev-parse", "main"], path), tip);
});

test("a long history is sized a part at a time, never planned whole", async () => {
  const steps: Change[][] = Array.from({ length: 40 }, (_, i) => [[`f${i}.txt`, `${i}\n`]]);
  const { ids, at } = await nvPush("long", "main", steps);
  const path = bare("long");
  const repo = env.REPO.get("o/long") as Record<string, unknown>;
  // What the planning asks for at once; the pack, sent once the push is, reads what it holds.
  let most = 0;
  let sending = false;
  const watched = new Proxy(repo, {
    get(o, key) {
      const value = o[key as string];
      if (key === "gitTrees") return (shas: Uint8Array[]) => ((most = sending ? most : Math.max(most, shas.length)), (value as (s: Uint8Array[]) => unknown).call(o, shas));
      return typeof value === "function" ? value.bind(o) : value;
    },
  });
  const r = { ...reading("long"), repo: watched as never };
  const pushed = await pushRef(r, target("long", [], (request) => void (sending ||= request.method === "POST")), "main", null, at.id!, {
    limits: { objects: 50, bytes: 64 << 20 },
    chunk: 8,
  });
  // Sixteen commits of three objects each fit in fifty.
  assert.deepEqual(pushed, { kind: "ok", sha: await shaOf("long", at.id!, ids[15]!), tip: false });
  assert.equal(git(["rev-list", "--count", "main"], path), "16");
  assert.equal(git(["fsck", "--strict", "--no-dangling"], path), "");
  // Eight commits' root trees and the one each stands on.
  assert.ok(most <= 16, `${most} trees were asked for at once`);
});

test("a ref left at a Git commit two nv commits give is pushed on from the one on the tip's line", async () => {
  // Two nv commits on one parent, one of them setting a file to what it already was: one tree,
  // one Git commit. The one Git's id is first worked out for is not on the line being pushed.
  const base = await nvPush("twin", "main", [[["a.txt", "a\n"], ["b.txt", "b\n"]]]);
  const twin = commit(base.at.id, [["a.txt", "x\n"], ["b.txt", "b\n"]], "commit 2");
  assert.equal((await ask(`/o/twin/push/other?after=0&commits=1`, { method: "POST", body: frame(twin, text("x\n"), text("b\n")) })).status, 200);
  const mine = await nvPush("twin", "main", [[["a.txt", "x\n"]], [["c.txt", "c\n"]]], base.at);
  const shared = await shaOf("twin", idOf(twin));
  assert.equal(await shaOf("twin", mine.at.id!, mine.ids[0]!), shared);
  const path = bare("twin");
  assert.equal((await pushRef(reading("twin"), target("twin", []), "main", null, mine.ids[0]!)).kind, "ok");
  const pushed = await pushRef(reading("twin"), target("twin", []), "main", shared, mine.at.id!);
  assert.deepEqual(pushed, { kind: "ok", sha: await shaOf("twin", mine.at.id!), tip: true });
  assert.equal(git(["rev-list", "--count", "main"], path), "3");
  assert.equal(git(["fsck", "--strict", "--no-dangling"], path), "");
});

test("a part asked to be larger than PLAN_COMMITS is planned as PLAN_COMMITS", async () => {
  const steps: Change[][] = Array.from({ length: 80 }, (_, i) => [[`f${i}.txt`, `${i}\n`]]);
  const { at } = await nvPush("capped", "main", steps);
  bare("capped");
  const repo = env.REPO.get("o/capped") as Record<string, unknown>;
  let most = 0;
  let sending = false;
  const watched = new Proxy(repo, {
    get(o, key) {
      const value = o[key as string];
      if (key === "gitTrees") return (shas: Uint8Array[]) => ((most = sending ? most : Math.max(most, shas.length)), (value as (s: Uint8Array[]) => unknown).call(o, shas));
      return typeof value === "function" ? value.bind(o) : value;
    },
  });
  const r = { ...reading("capped"), repo: watched as never };
  const pushed = await pushRef(r, target("capped", [], (request) => void (sending ||= request.method === "POST")), "main", null, at.id!, { chunk: 1024 });
  assert.deepEqual(pushed, { kind: "ok", sha: await shaOf("capped", at.id!), tip: true });
  // Sixty-four commits' root trees, and the one the oldest of them stands on.
  assert.ok(most <= PLAN_COMMITS + 1, `${most} trees were asked for at once`);
});
