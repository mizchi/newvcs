// Git's smart HTTP (`src/git.ts`), with real Git as the client and as the oracle: a history pushed
// as nv pushes it is cloned by Git with the ids Git gives the same commits made by itself, and
// what Git may not do, or says wrongly, is refused in words Git shows.
import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Readable } from "node:stream";
import { after, test } from "node:test";
import { blobIdOf, encode, type Commit, unhex } from "../src/commit.ts";
import { bucket, registerWorkerd, storage, stub } from "./durable.ts";

registerWorkerd();
const { Repo } = await import("../src/repo.ts");
const worker = (await import("../src/index.ts")).default;
const { command, GitRefusal, pkt, FLUSH, DELIM, gitHash } = await import("../src/git.ts");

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
const ask = (path: string, init: RequestInit & { headers?: Record<string, string> } = {}) =>
  worker.fetch(new Request(`http://server${path}`, { ...init, headers: { authorization: `Bearer ${ADMIN}`, ...init.headers } }) as never, env as never) as Promise<Response>;

// The Worker on a port of its own, for Git.
const http = createServer(async (req, res) => {
  const headers = new Headers();
  for (const [key, value] of Object.entries(req.headers)) {
    if (value === undefined || ["connection", "keep-alive", "transfer-encoding", "host"].includes(key)) continue;
    for (const v of Array.isArray(value) ? value : [value]) headers.append(key, v);
  }
  const body = req.method === "GET" ? undefined : (Readable.toWeb(req) as unknown as ReadableStream<Uint8Array>);
  try {
    const response = await worker.fetch(new Request(`http://localhost${req.url}`, { method: req.method, headers, body, duplex: "half" } as RequestInit) as never, env as never);
    res.writeHead(response.status, Object.fromEntries(response.headers));
    if (response.body) for await (const chunk of response.body as unknown as AsyncIterable<Uint8Array>) res.write(chunk);
    res.end();
  } catch (error) {
    if (!res.headersSent) res.writeHead(500, { "content-type": "text/plain" });
    res.end(String(error));
  }
});
await new Promise<void>((done) => http.listen(0, "127.0.0.1", done));
const port = (http.address() as { port: number }).port;
const dir = mkdtempSync(join(tmpdir(), "nv-git-"));
after(() => {
  http.close();
  rmSync(dir, { recursive: true, force: true });
});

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
/// Git, run without holding the server this process answers it from.
const git = (args: string[], cwd = dir) =>
  new Promise<{ code: number; out: string }>((done) => {
    execFile("git", args, { cwd, env: GIT_ENV, timeout: 60_000 }, (error, stdout, stderr) =>
      done({ code: error ? ((error as { code?: number }).code ?? 1) : 0, out: `${stdout}${stderr}` }),
    );
  });
const ok = async (args: string[], cwd = dir) => {
  const { code, out } = await git(args, cwd);
  assert.equal(code, 0, `git ${args.join(" ")}: ${out}`);
  return out;
};
const bearer = ["-c", `http.extraHeader=Authorization: Bearer ${ADMIN}`];

const text = (s: string) => new TextEncoder().encode(s);
const u32 = (n: number) => new Uint8Array(new Uint32Array([n]).buffer);
const cat = (...parts: Uint8Array[]) => {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
};
const frame = (...parts: Uint8Array[]) => cat(...parts.flatMap((p) => [u32(p.length), p]));
const said = (message: string) => text(`author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\n${message}\n`);
type Change = [string, string | null, number?];
const commit = (parent: Uint8Array | null, changes: Change[], message: string) =>
  encode({
    parents: parent ? [parent] : [],
    rest: said(message),
    changes: changes.map(([path, content, mode]) => ({ path: text(path), entry: content === null ? null : { mode: mode ?? 0o100644, id: blobIdOf(text(content)) } })),
  } satisfies Commit);
const { idOf } = await import("../src/commit.ts");

/// Push commits made of `steps` to `/<repo>/push/<ref>`, each on the one before.
async function push(repo: string, ref: string, steps: { changes: Change[]; message: string }[], on: { id: Uint8Array | null; seq: number } = { id: null, seq: 0 }) {
  let parent = on.id;
  const commits: Uint8Array[] = [];
  const contents = new Map<string, Uint8Array>();
  for (const s of steps) {
    const c = commit(parent, s.changes, s.message);
    commits.push(c);
    parent = idOf(c);
    for (const [, content] of s.changes) if (content !== null) contents.set(content, text(content));
  }
  const r = await ask(`/${repo}/push/${ref}?after=${on.seq}&commits=${commits.length}`, { method: "POST", body: frame(...commits, ...contents.values()) });
  assert.equal(r.status, 200, await r.clone().text());
  return { id: parent!, seq: on.seq + commits.length };
}

test("Git clones a history pushed as nv pushes it, with the ids Git gives the same commits", async () => {
  const steps: { changes: Change[]; message: string }[] = [
    { changes: [["a.txt", "a\n"], ["d/e/f.txt", "deep\n"], ["run", "#!/bin/sh\n", 0o100755], ["link", "a.txt", 0o120000]], message: "first" },
    { changes: [["d/e/f.txt", null], ["d/g.txt", "g\n"], ["run", "#!/bin/sh\n", 0o100644], ["sub", "", 0o160000]], message: "second" },
    { changes: [["a.txt", null], ["d/g.txt", null], ["run", null], ["link", null], ["sub", null]], message: "nothing left" },
    { changes: [["a", "a file\n"]], message: "again" },
    { changes: [["a", null], ["a/b", "now a directory\n"]], message: "file to directory" },
  ];
  // A gitlink's id is Git's id of another repository's commit, padded.
  const gitlink = "0123456789abcdef0123456789abcdef01234567";
  steps[1]!.changes[3] = ["sub", gitlink, 0o160000];
  const commits: Uint8Array[] = [];
  let parent: Uint8Array | null = null;
  const contents = new Map<string, Uint8Array>();
  for (const s of steps) {
    const c = encode({
      parents: parent ? [parent] : [],
      rest: said(s.message),
      changes: s.changes.map(([path, content, mode]) => ({
        path: text(path),
        entry: content === null ? null : { mode: mode ?? 0o100644, id: mode === 0o160000 ? cat(unhex(content), new Uint8Array(12)) : blobIdOf(text(content)) },
      })),
    });
    commits.push(c);
    parent = idOf(c);
    for (const [, content, mode] of s.changes) if (content !== null && mode !== 0o160000) contents.set(content, text(content));
  }
  const r = await ask(`/o/hist/push/main?after=0&commits=${commits.length}`, { method: "POST", body: frame(...commits, ...contents.values()) });
  assert.equal(r.status, 200, await r.clone().text());

  // The same history, made by Git.
  const oracle = join(dir, "oracle");
  await ok(["init", "-q", "-b", "main", oracle]);
  const sh = (script: string) => new Promise<void>((done, fail) => execFile("sh", ["-ec", script], { cwd: oracle, env: GIT_ENV }, (e, _o, err) => (e ? fail(new Error(err)) : done())));
  await sh(`printf 'a\\n' > a.txt && mkdir -p d/e && printf 'deep\\n' > d/e/f.txt && printf '#!/bin/sh\\n' > run && chmod +x run && ln -s a.txt link && git add -A && git commit -q -m first`);
  await sh(`git rm -q d/e/f.txt && mkdir -p d && printf 'g\\n' > d/g.txt && chmod -x run && git add -A && git update-index --add --cacheinfo 160000,${gitlink},sub && git commit -q -m second`);
  await sh(`git rm -rq --cached . && rm -rf a.txt d run link && git commit -q --allow-empty -m 'nothing left'`);
  await sh(`printf 'a file\\n' > a && git add a && git commit -q -m again`);
  await sh(`git rm -q a && mkdir a && printf 'now a directory\\n' > a/b && git add a && git commit -q -m 'file to directory'`);

  await ok([...bearer, "clone", "-q", `http://127.0.0.1:${port}/o/hist`, "clone"]);
  assert.equal(await ok(["-C", "clone", "log", "--format=%H %T %s"]), await ok(["-C", oracle, "log", "--format=%H %T %s"]));
  await ok(["-C", "clone", "fsck", "--strict", "--no-dangling"]);
  assert.equal(readFileSync(join(dir, "clone/a/b"), "utf8"), "now a directory\n");
  // The commit that left nothing has Git's empty tree.
  assert.equal((await ok(["-C", "clone", "rev-parse", "HEAD~2^{tree}"])).trim(), "4b825dc642cb6eb9a060e54bf8d69288fbee4904");

  // A ref started on main's third commit, fetched by a clone that has main: only what it adds comes.
  await push("o/hist", "side", [{ changes: [["side.txt", "side\n"]], message: "side" }], { id: idOf(commits[2]!), seq: 0 });
  const before = await ok(["-C", "clone", "count-objects"]);
  assert.match(before, /^0 objects/);
  await ok([...bearer, "-C", "clone", "fetch", "-q", "origin", "side"]);
  assert.match(await ok(["-C", "clone", "count-objects"]), /^3 objects/);
  await ok(["-C", "clone", "fsck", "--strict", "--no-dangling"]);
  assert.equal((await ok(["-C", "clone", "rev-parse", "FETCH_HEAD~1"])).trim(), (await ok(["-C", oracle, "rev-parse", "HEAD~2"])).trim());
});

test("a key goes as Basic's password, and with none Git is asked for one", async () => {
  await push("o/keys", "main", [{ changes: [["f", "f\n"]], message: "one" }]);
  const made = await ask("/o/keys/keys/reader?may=read", { method: "POST" });
  const key = ((await made.json()) as { key: string }).key;
  const refused = await ask("/o/keys/info/refs?service=git-upload-pack", { headers: { authorization: "" } });
  assert.equal(refused.status, 401);
  assert.match(refused.headers.get("www-authenticate") ?? "", /^Basic/);
  assert.notEqual((await git(["ls-remote", `http://127.0.0.1:${port}/o/keys`])).code, 0);
  assert.match(await ok(["ls-remote", `http://anyone:${key}@127.0.0.1:${port}/o/keys`]), /refs\/heads\/main/);
  // A key that opens nothing is asked again for, as Basic asks.
  const wrong = await ask("/o/keys/info/refs?service=git-upload-pack", { headers: { authorization: `Basic ${btoa("x:nv_wrong")}`, "git-protocol": "version=2" } });
  assert.equal(wrong.status, 401);
  // Taken back, it is refused by the next request.
  assert.equal((await ask("/o/keys/keys/reader", { method: "DELETE" })).status, 204);
  assert.notEqual((await git(["ls-remote", `http://anyone:${key}@127.0.0.1:${port}/o/keys`])).code, 0);
});

test("what Git may not do here, or says wrongly, is refused in words Git shows", async () => {
  await push("o/no", "main", [{ changes: [["f", "f\n"]], message: "one" }]);
  const v2 = { "git-protocol": "version=2" };
  const plain = async (r: Response, status: number, words: RegExp) => {
    assert.equal(r.status, status);
    assert.match(r.headers.get("content-type") ?? "", /^text\/plain/);
    assert.match(await r.text(), words);
  };
  await plain(await ask("/o/no/info/refs?service=git-receive-pack", { headers: v2 }), 403, /nv push/);
  await plain(await ask("/o/no/git-receive-pack", { method: "POST", headers: v2, body: FLUSH }), 403, /nv push/);
  await plain(await ask("/o/no/info/refs", { headers: v2 }), 400, /smart HTTP/);
  await plain(await ask("/o/no/info/refs?service=git-upload-pack"), 400, /version 2/);
  assert.equal((await ask("/o/no/info/refs?service=git-upload-pack&x=1", { headers: v2 })).status, 400);
  // And Git, made to speak version 0, is told.
  const { code, out } = await git([...bearer, "-c", "protocol.version=0", "ls-remote", `http://127.0.0.1:${port}/o/no`]);
  assert.notEqual(code, 0);
  assert.match(out, /version 2/);

  const command_ = async (body: Uint8Array) => {
    const r = await ask("/o/no/git-upload-pack", { method: "POST", headers: v2, body });
    assert.equal(r.status, 200, await r.clone().text());
    return new TextDecoder().decode(new Uint8Array(await r.arrayBuffer()));
  };
  assert.match(await command_(cat(pkt("command=push\n"), FLUSH)), /^....ERR .*`push`/);
  assert.match(await command_(text("zzzz")), /^....ERR .*four lowercase hex/);
  assert.match(await command_(cat(pkt("command=fetch\n"), DELIM, pkt(`want ${"1".repeat(40)}\n`), pkt("done\n"), FLUSH)), /^....ERR upload-pack: not our ref/);
  assert.match(await command_(cat(pkt("command=fetch\n"), DELIM, pkt(`want ${"1".repeat(40)}\n`), pkt("deepen 1\n"), FLUSH)), /^....ERR .*deepen 1/);
  assert.match(await command_(cat(pkt("command=ls-refs\n"), pkt("object-format=sha256\n"), FLUSH)), /^....ERR .*SHA-1/);
  // Gzipped, as Git sends a large request, it is read unpacked; and refused where it is not gzip.
  const zipped = new Uint8Array(await new Response(new Blob([cat(pkt("command=ls-refs\n"), FLUSH)]).stream().pipeThrough(new CompressionStream("gzip"))).arrayBuffer());
  const r = await ask("/o/no/git-upload-pack", { method: "POST", headers: { ...v2, "content-encoding": "gzip" }, body: zipped });
  assert.match(new TextDecoder().decode(new Uint8Array(await r.arrayBuffer())), /refs\/heads\/main/);
  assert.equal((await ask("/o/no/git-upload-pack", { method: "POST", headers: { ...v2, "content-encoding": "gzip" }, body: text("not gzip") })).status, 400);
});

test("a command is a name, what it says of itself, and its arguments, ended once", () => {
  assert.deepEqual(command(cat(pkt("command=fetch\n"), pkt("agent=git/2\n"), DELIM, pkt("done\n"), FLUSH)), { name: "fetch", capabilities: ["agent=git/2"], args: ["done"] });
  assert.throws(() => command(cat(pkt("command=fetch\n"), DELIM, pkt("done\n"))), GitRefusal);
  assert.throws(() => command(cat(pkt("command=fetch\n"), FLUSH, FLUSH)), GitRefusal);
  assert.throws(() => command(cat(pkt("agent=x\n"), FLUSH)), GitRefusal);
  assert.equal(Buffer.from(gitHash("tree", new Uint8Array())).toString("hex"), "4b825dc642cb6eb9a060e54bf8d69288fbee4904");
});
