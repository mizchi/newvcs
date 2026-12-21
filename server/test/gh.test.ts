// `gh` against the server as a GitHub Enterprise host (`docs/comm.md`, "Through `gh`"): the
// real `gh`, over https with a certificate made for the test, reading and writing the issues and
// pull requests of a ref under the rule `comm`. Skipped where `gh` or `openssl` is not at hand.
import assert from "node:assert/strict";
import { execFile, execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createServer } from "node:https";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { Readable } from "node:stream";
import { after, before, test } from "node:test";
import { blake3 } from "@noble/hashes/blake3.js";
import { blobIdOf, encode, hex, idOf, type Commit } from "../src/commit.ts";
import { bucket, registerWorkerd, storage, stub } from "./durable.ts";

registerWorkerd();
const { Repo } = await import("../src/repo.ts");
const worker = (await import("../src/index.ts")).default;
const { nodeId } = await import("../src/gh.ts");

const ADMIN = "a-key-of-the-tests-own-not-a-secret";
const has = (cmd: string, args: string[]) => {
  try {
    execFileSync(cmd, args, { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
};
const skip = !has("gh", ["--version"]) || !has("openssl", ["version"]) ? "gh or openssl is not installed" : false;

const objects = new Map<string, object>();
const env = {
  NV_ADMIN: ADMIN,
  OBJECTS: bucket(),
  REPO: {
    idFromName: (name: string) => name,
    get(name: string) {
      let held = objects.get(name);
      if (!held) {
        held = stub(new Repo({ storage: storage() } as never, {} as never));
        objects.set(name, held);
      }
      return held;
    },
  },
};
const ask = (path: string, init: RequestInit & { key?: string } = {}) =>
  worker.fetch(new Request(`http://server${path}`, { ...init, headers: { authorization: `Bearer ${init.key ?? ADMIN}` } }) as never, env as never) as Promise<Response>;

const text = (s: string) => new TextEncoder().encode(s);
const u32 = (n: number) => new Uint8Array(new Uint32Array([n]).buffer);
const frame = (...parts: Uint8Array[]) => {
  const all = parts.flatMap((p) => [u32(p.length), p]);
  const out = new Uint8Array(all.reduce((n, p) => n + p.length, 0));
  all.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
};
const commit = (parent: Uint8Array | null, files: [string, Uint8Array][]) =>
  encode({
    parents: parent ? [parent] : [],
    rest: text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nm\n"),
    changes: files.map(([path, bytes]) => ({ path: text(path), entry: { mode: 0o100644, id: blobIdOf(bytes) } })),
  } satisfies Commit);

let dir = "";
let port = 0;
let server: ReturnType<typeof createServer> | null = null;
const keys: Record<string, string> = {};

before(async () => {
  if (skip) return;
  dir = mkdtempSync(join(tmpdir(), "nv-gh-"));
  execFileSync("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", join(dir, "key.pem"), "-out", join(dir, "cert.pem"), "-days", "1", "-subj", "/CN=localhost", "-addext", "subjectAltName=DNS:localhost,IP:127.0.0.1"], { stdio: "ignore" });
  server = createServer({ key: readFileSync(join(dir, "key.pem")), cert: readFileSync(join(dir, "cert.pem")) }, async (req, res) => {
    try {
      const headers = new Headers();
      for (const [key, value] of Object.entries(req.headers)) {
        if (value === undefined || ["connection", "keep-alive", "transfer-encoding", "host"].includes(key)) continue;
        for (const v of Array.isArray(value) ? value : [value]) headers.append(key, v);
      }
      const body = req.method === "GET" || req.method === "HEAD" ? undefined : (Readable.toWeb(req) as unknown as ReadableStream<Uint8Array>);
      const request = new Request(`https://${req.headers.host}${req.url}`, { method: req.method, headers, body, duplex: "half" } as RequestInit);
      const response = await worker.fetch(request as never, env as never);
      res.writeHead(response.status, Object.fromEntries(response.headers));
      if (response.body) for await (const chunk of response.body as unknown as AsyncIterable<Uint8Array>) res.write(chunk);
      res.end();
    } catch (error) {
      if (process.env.GH_DEBUG) console.error(error);
      if (!res.headersSent) res.writeHead(500, { "content-type": "text/plain" });
      res.end(String(error instanceof Error ? error.stack : error));
    }
  });
  await new Promise<void>((done) => server!.listen(0, "127.0.0.1", done));
  port = (server!.address() as { port: number }).port;
  for (const [label, may] of [["alice", "write"], ["bob", "commenter"], ["carol", "read"]]) {
    const made = await ask(`/o/r/keys/${label}?may=${may}`, { method: "POST" });
    keys[label] = ((await made.json()) as { key: string }).key;
  }
  const a = text("a\n");
  const base = commit(null, [["a", a]]);
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(base, a), key: keys.alice })).status, 200);
  assert.equal((await ask("/o/r/push/feature?after=0", { method: "POST", body: frame(base, a), key: keys.alice })).status, 200);
  assert.equal((await ask("/o/r/rule/comm?rule=comm", { method: "POST" })).status, 200);
});

after(() => {
  server?.close();
  if (dir) rmSync(dir, { recursive: true, force: true });
});

/// `gh` as one key's holder, against this server: what it printed and how it exited.
function gh(key: string, ...args: string[]): Promise<{ code: number; out: string; err: string }> {
  const environment: Record<string, string> = {
    PATH: process.env.PATH ?? "",
    HOME: dir,
    GH_CONFIG_DIR: join(dir, "gh"),
    GH_HOST: `localhost:${port}`,
    GH_ENTERPRISE_TOKEN: key,
    GH_PROMPT_DISABLED: "1",
    GH_NO_UPDATE_NOTIFIER: "1",
    GH_PAGER: "cat",
    NO_COLOR: "1",
    SSL_CERT_FILE: join(dir, "cert.pem"),
    NO_PROXY: "localhost,127.0.0.1",
    no_proxy: "localhost,127.0.0.1",
  };
  return new Promise((done) => {
    execFile("gh", args, { env: environment, timeout: 60_000, cwd: dir }, (error, out, err) => {
      done({ code: error ? ((error as { code?: number }).code ?? 1) : 0, out: String(out), err: String(err) });
    });
  });
}
const ok = async (key: string, ...args: string[]) => {
  const r = await gh(key, ...args);
  assert.equal(r.code, 0, `gh ${args.join(" ")}\n${r.err}${r.out}`);
  return r.out;
};

test("gh opens, lists, shows, comments on, closes and reopens an issue", { skip }, async () => {
  const url = await ok(keys.bob!, "issue", "create", "-R", "o/r", "-t", "it crashes", "-b", "on start");
  assert.equal(url.trim(), `https://localhost:${port}/o/r/issues/1`);
  assert.match(await ok(keys.carol!, "issue", "list", "-R", "o/r"), /^1\tOPEN\tit crashes\t/m);
  await ok(keys.alice!, "issue", "comment", "1", "-R", "o/r", "-b", "me too");
  const shown = await ok(keys.carol!, "issue", "view", "1", "-R", "o/r", "--comments");
  assert.match(shown, /author:\talice/);
  assert.match(shown, /me too/);
  const json = JSON.parse(await ok(keys.carol!, "issue", "view", "1", "-R", "o/r", "--json", "number,title,body,state,author,comments"));
  assert.equal(json.number, 1);
  assert.equal(json.title, "it crashes");
  assert.equal(json.body, "on start");
  assert.equal(json.state, "OPEN");
  assert.equal(json.author.login, "bob");
  assert.deepEqual(json.comments.map((c: { author: { login: string }; body: string }) => [c.author.login, c.body]), [["alice", "me too"]]);
  await ok(keys.bob!, "issue", "close", "1", "-R", "o/r");
  assert.equal(JSON.parse(await ok(keys.carol!, "issue", "view", "1", "-R", "o/r", "--json", "state")).state, "CLOSED");
  assert.equal(await ok(keys.carol!, "issue", "list", "-R", "o/r"), "");
  assert.match(await ok(keys.carol!, "issue", "list", "-R", "o/r", "--state", "closed"), /^1\tCLOSED\tit crashes/m);
  await ok(keys.bob!, "issue", "reopen", "1", "-R", "o/r");
  assert.equal(JSON.parse(await ok(keys.carol!, "issue", "view", "1", "-R", "o/r", "--json", "state")).state, "OPEN");
  // What gh wrote is files on `comm`, landed under the label of the key that asked.
  const item = (await (await ask("/o/r/comm/comm?number=1")).json()) as { files: { kind: string; by: string }[] };
  assert.deepEqual(item.files.map((f) => [f.kind, f.by]), [["open", "bob"], ["comment", "alice"], ["close", "bob"], ["reopen", "bob"]]);
});

/// A label put on an issue as `nv issue label` puts one: a file pushed to `comm`.
async function labelled(number: string, name: string) {
  await landed(number, `kind: label\nname: ${name}\n\n`);
}

/// A file of an issue's, pushed as a client would push it.
async function landed(number: string, content: string) {
  const item = (await (await ask(`/o/r/comm/comm?number=${number}`)).json()) as { dir: string };
  const head = (await (await ask("/o/r/refs/comm")).json()) as { tip: string; seq: number };
  const bytes = text(content);
  const c = encode({
    parents: [new Uint8Array(head.tip.match(/../g)!.map((b) => parseInt(b, 16)))],
    rest: text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nm\n"),
    changes: [{ path: text(`${item.dir}/01JFQ3V8Y6T0G3K2M9B7C5D4E${Math.floor(Math.random() * 10)}.md`), entry: { mode: 0o100644, id: blobIdOf(bytes) } }],
  });
  const pushed = await ask(`/o/r/push/comm?after=${head.seq}`, { method: "POST", body: frame(c, bytes), key: keys.bob });
  assert.equal(pushed.status, 200, await pushed.text());
}

test("gh edits an issue's title, body and labels, of the labels the repository has used", { skip }, async () => {
  const other = (await ok(keys.bob!, "issue", "create", "-R", "o/r", "-t", "labelled elsewhere", "-b", "")).trim().split("/").pop()!;
  // A label no issue has had is not one `gh` can find.
  const unknown = await gh(keys.bob!, "issue", "edit", other, "-R", "o/r", "--add-label", "bug");
  assert.notEqual(unknown.code, 0);
  assert.match(unknown.err, /'bug' not found/);
  await labelled(other, "bug");
  const url = await ok(keys.bob!, "issue", "create", "-R", "o/r", "-t", "first title", "-b", "first body");
  const n = url.trim().split("/").pop()!;
  await ok(keys.bob!, "issue", "edit", n, "-R", "o/r", "--title", "second title", "--body", "second body", "--add-label", "bug");
  const json = JSON.parse(await ok(keys.carol!, "issue", "view", n, "-R", "o/r", "--json", "title,body,labels"));
  assert.equal(json.title, "second title");
  assert.equal(json.body, "second body");
  assert.deepEqual(json.labels.map((l: { name: string }) => l.name), ["bug"]);
  const both = await ok(keys.carol!, "issue", "list", "-R", "o/r", "--label", "bug");
  assert.match(both, new RegExp(`^${n}\\tOPEN\\tsecond title`, "m"));
  assert.match(both, new RegExp(`^${other}\\tOPEN\\tlabelled elsewhere`, "m"));
  await ok(keys.bob!, "issue", "edit", n, "-R", "o/r", "--remove-label", "bug");
  assert.deepEqual(JSON.parse(await ok(keys.carol!, "issue", "view", n, "-R", "o/r", "--json", "labels")).labels, []);
});

test("gh opens, lists, shows, reviews, comments on and closes a pull request", { skip }, async () => {
  const url = await ok(keys.alice!, "pr", "create", "-R", "o/r", "--head", "feature", "--base", "main", "-t", "a change", "-b", "closes nothing");
  const n = url.trim().split("/").pop()!;
  assert.match(url.trim(), new RegExp(`^https://localhost:${port}/o/r/pull/${n}$`));
  assert.match(await ok(keys.carol!, "pr", "list", "-R", "o/r"), new RegExp(`^${n}\\ta change\\tfeature\\tOPEN`, "m"));
  const shown = await ok(keys.carol!, "pr", "view", n, "-R", "o/r");
  assert.match(shown, /title:\ta change/);
  assert.match(shown, /closes nothing/);
  await ok(keys.bob!, "pr", "review", n, "-R", "o/r", "--approve", "-b", "good");
  await ok(keys.bob!, "pr", "comment", n, "-R", "o/r", "-b", "one more thing");
  const json = JSON.parse(await ok(keys.carol!, "pr", "view", n, "-R", "o/r", "--json", "reviews,comments,headRefName,baseRefName,state"));
  assert.equal(json.headRefName, "feature");
  assert.equal(json.baseRefName, "main");
  assert.deepEqual(json.reviews.map((r: { author: { login: string }; state: string; body: string }) => [r.author.login, r.state, r.body]), [["bob", "APPROVED", "good"]]);
  assert.deepEqual(json.comments.map((c: { body: string }) => c.body), ["one more thing"]);
  await ok(keys.alice!, "pr", "close", n, "-R", "o/r");
  assert.equal(JSON.parse(await ok(keys.carol!, "pr", "view", n, "-R", "o/r", "--json", "state")).state, "CLOSED");
});

test("gh is refused what the key may not do, and what this server does not answer, in words", { skip }, async () => {
  const refused = await gh(keys.carol!, "issue", "create", "-R", "o/r", "-t", "x", "-b", "y");
  assert.notEqual(refused.code, 0);
  assert.match(refused.err, /may read o\/r and not write/);
  const nobody = await gh("nv_" + "0".repeat(64), "issue", "list", "-R", "o/r");
  assert.notEqual(nobody.code, 0);
  assert.match(nobody.err, /401|Bad credentials|opens nothing/);
  const other = await gh(keys.carol!, "issue", "list", "-R", "o/elsewhere");
  assert.notEqual(other.code, 0);
  const pull = JSON.parse(await ok(keys.carol!, "pr", "list", "-R", "o/r", "--state", "all", "--json", "number"))[0].number;
  const merge = await gh(keys.alice!, "pr", "merge", String(pull), "-R", "o/r", "--merge");
  assert.notEqual(merge.code, 0);
  // The pull request the tests before closed: only an open one is merged.
  assert.match(merge.err, /#\d+ is closed: only an open pull request is merged/);
  const lock = await gh(keys.alice!, "issue", "lock", "1", "-R", "o/r");
  assert.notEqual(lock.code, 0);
  assert.match(lock.err, /an issue here is not locked/);
});

test("gh merges a pull request by promoting the candidate pinned for it, and only so", { skip }, async () => {
  // `main` moved by promotion alone, `topic` a commit past it, a policy approved, and a worker,
  // a checker and a supervisor.
  const made: Record<string, string> = {};
  for (const [label, may] of [["wendy", "worker"], ["chuck", "checker"], ["sam", "supervisor"]]) {
    const r = await ask(`/o/m/keys/${label}?may=${may}`, { method: "POST" });
    made[label] = ((await r.json()) as { key: string }).key;
  }
  const a = text("a\n");
  const base = commit(null, [["a", a]]);
  assert.equal((await ask("/o/m/push/main?after=0", { method: "POST", body: frame(base, a), key: made.wendy })).status, 200);
  assert.equal((await ask("/o/m/rule/main?rule=promoted", { method: "POST" })).status, 200);
  const b = text("b\n");
  const next = commit(idOf(base), [["b", b]]);
  assert.equal((await ask("/o/m/push/topic?after=0", { method: "POST", body: frame(next, b), key: made.wendy })).status, 200);
  assert.equal((await ask("/o/m/rule/comm?rule=comm", { method: "POST" })).status, 200);
  const policy = hex(blobIdOf(text("[checks.unit]\nrun = \"true\"\n")));
  assert.equal((await ask(`/o/m/policy/${policy}`, { method: "POST" })).status, 200);
  const n = (await ok(made.wendy!, "pr", "create", "-R", "o/m", "--head", "topic", "--base", "main", "-t", "add b", "-b", "")).trim().split("/").pop()!;
  // Nothing pinned for it: nothing to merge, in words, and nothing moves.
  const early = await gh(made.sam!, "pr", "merge", n, "-R", "o/m", "--merge");
  assert.notEqual(early.code, 0);
  assert.match(early.err, new RegExp(`no candidate is pinned for #${n}`));
  const pinned = await ask(`/o/m/pin/main?from=topic&commit=${hex(idOf(next))}&expect=${hex(idOf(base))}&policy=${policy}&pr=${n}`, { method: "POST", key: made.sam });
  assert.equal(pinned.status, 200, await pinned.clone().text());
  const candidate = ((await pinned.json()) as { candidate: number }).candidate;
  // Not checked yet: refused as a promotion would be.
  const unchecked = await gh(made.sam!, "pr", "merge", n, "-R", "o/m", "--merge");
  assert.notEqual(unchecked.code, 0);
  assert.match(unchecked.err, /no check is recorded on the candidate/);
  assert.equal((await ask(`/o/m/check/${candidate}?attempt=a1&policy=${policy}&outcome=pass`, { method: "POST", key: made.chuck })).status, 200);
  // A squash would be other commits than the ones checked.
  const squash = await gh(made.sam!, "pr", "merge", n, "-R", "o/m", "--squash");
  assert.notEqual(squash.code, 0);
  assert.match(squash.err, /as its head is, commit for commit/);
  // A key that may not promote does not merge.
  const worker = await gh(made.wendy!, "pr", "merge", n, "-R", "o/m", "--merge");
  assert.notEqual(worker.code, 0);
  assert.match(worker.err, /may .* not pin, promote or say anything/);
  assert.equal(JSON.parse(await ok(made.wendy!, "pr", "view", n, "-R", "o/m", "--json", "state")).state, "OPEN");
  await ok(made.sam!, "pr", "merge", n, "-R", "o/m", "--merge");
  const view = JSON.parse(await ok(made.wendy!, "pr", "view", n, "-R", "o/m", "--json", "state,mergedAt,closed"));
  assert.equal(view.state, "MERGED");
  assert.equal(view.closed, true);
  assert.ok(Date.parse(view.mergedAt) > 0, JSON.stringify(view));
  assert.equal(((await (await ask("/o/m/refs/main")).json()) as { tip: string }).tip, hex(idOf(next)));
  const rest = JSON.parse(await ok(made.wendy!, "api", `repos/o/m/pulls/${n}`));
  assert.equal(rest.merged, true);
  assert.equal(rest.merged_at, view.mergedAt);
  // Merged, it is not merged again: `gh` says so itself, and the server refuses the mutation.
  const again = await gh(made.sam!, "pr", "merge", n, "-R", "o/m", "--merge");
  assert.match(again.err, /was already merged/);
  const id = JSON.parse(await ok(made.wendy!, "pr", "view", n, "-R", "o/m", "--json", "id")).id;
  const asked = await gh(made.sam!, "api", "graphql", "-f", `query=mutation { mergePullRequest(input: {pullRequestId: "${id}"}) { pullRequest { number } } }`);
  assert.notEqual(asked.code, 0);
  assert.match(asked.err + asked.out, new RegExp(`#${n} is merged: only an open pull request is merged`));
});

test("gh api reads issues over REST", { skip }, async () => {
  const issues = JSON.parse(await ok(keys.carol!, "api", "repos/o/r/issues?state=all"));
  assert.ok(issues.length >= 1);
  const one = issues.find((i: { number: number }) => i.number === 1);
  assert.equal(one.title, "it crashes");
  assert.equal(one.user.login, "bob");
  const comments = JSON.parse(await ok(keys.carol!, "api", "repos/o/r/issues/1/comments"));
  assert.deepEqual(comments.map((c: { body: string; user: { login: string } }) => [c.user.login, c.body]), [["alice", "me too"]]);
  const pulls = JSON.parse(await ok(keys.carol!, "api", "repos/o/r/pulls?state=all"));
  assert.ok(pulls.every((p: { head: { ref: string } }) => p.head.ref === "feature"));
  const status = await gh(keys.carol!, "auth", "status");
  assert.equal(status.code, 0, status.err + status.out);
  assert.match(status.err + status.out, /Logged in to localhost:\d+ account carol/);
});

const ISSUE_FIELDS = "assignees,author,body,closed,closedAt,closedByPullRequestsReferences,comments,createdAt,id,isPinned,labels,milestone,number,projectCards,projectItems,reactionGroups,state,stateReason,title,updatedAt,url";
const PR_FIELDS =
  "additions,assignees,author,autoMergeRequest,baseRefName,baseRefOid,body,changedFiles,closed,closedAt,closingIssuesReferences,comments,createdAt,deletions,fullDatabaseId,headRefName,headRefOid,headRepository,headRepositoryOwner,id,isCrossRepository,isDraft,labels,latestReviews,maintainerCanModify,mergeCommit,mergeStateStatus,mergeable,mergedAt,mergedBy,milestone,number,potentialMergeCommit,projectCards,projectItems,reactionGroups,reviewDecision,reviewRequests,reviews,state,statusCheckRollup,title,updatedAt,url";

test("every field gh lists or shows is answered", { skip }, async () => {
  const issue = (await ok(keys.bob!, "issue", "create", "-R", "o/r", "-t", "fields", "-b", "all of them"))
    .trim()
    .split("/")
    .pop()!;
  const pull = (await ok(keys.alice!, "pr", "create", "-R", "o/r", "--head", "feature", "--base", "main", "-t", "fields too", "-b", "x"))
    .trim()
    .split("/")
    .pop()!;
  const listed = JSON.parse(await ok(keys.carol!, "issue", "list", "-R", "o/r", "--state", "all", "--json", ISSUE_FIELDS));
  const one = listed.find((i: { number: number }) => i.number === Number(issue));
  assert.equal(one.body, "all of them");
  assert.equal(one.author.login, "bob");
  assert.match(one.createdAt, /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/);
  assert.equal(JSON.parse(await ok(keys.carol!, "issue", "view", issue, "-R", "o/r", "--json", ISSUE_FIELDS)).title, "fields");
  const pulls = JSON.parse(await ok(keys.carol!, "pr", "list", "-R", "o/r", "--state", "all", "--json", PR_FIELDS));
  assert.ok(pulls.some((p: { number: number }) => p.number === Number(pull)));
  const viewed = JSON.parse(await ok(keys.carol!, "pr", "view", pull, "-R", "o/r", "--json", PR_FIELDS));
  assert.equal(viewed.headRefName, "feature");
  assert.match(viewed.headRefOid, /^[0-9a-f]{64}$/);
  // The head is the base's own commit: it changes nothing.
  const changed = JSON.parse(await ok(keys.carol!, "pr", "view", pull, "-R", "o/r", "--json", "files,additions,deletions,changedFiles"));
  assert.deepEqual([changed.files, changed.additions, changed.deletions, changed.changedFiles], [[], 0, 0, 0]);
  // Nor has it any commit the base has not.
  assert.deepEqual(JSON.parse(await ok(keys.carol!, "pr", "view", pull, "-R", "o/r", "--json", "commits")).commits, []);
});

const graphql = async (key: string, query: string) => JSON.parse(await ok(key, "api", "graphql", "-f", `query=${query}`));

test("what the review of the gh change found, through gh api", { skip }, async () => {
  const n = (await ok(keys.bob!, "issue", "create", "-R", "o/r", "-t", "reviewed", "-b", "the body")).trim().split("/").pop()!;
  const id = JSON.parse(await ok(keys.carol!, "issue", "view", n, "-R", "o/r", "--json", "id")).id;

  // An edit of a comment that keeps its body keeps it.
  await ok(keys.bob!, "issue", "comment", n, "-R", "o/r", "-b", "said once");
  const comment = ((await (await ask(`/o/r/comm/comm?number=${n}`)).json()) as { files: { path: string; kind: string }[] }).files.find((f) => f.kind === "comment")!;
  await landed(n, `kind: edit\nof: ${comment.path.split("/").pop()}\nbody: kept\n\n`);
  const comments = await graphql(keys.carol!, `{ repository(owner: "o", name: "r") { issue(number: ${n}) { comments(first: 10) { nodes { body } } } } }`);
  assert.deepEqual(comments.data.repository.issue.comments.nodes, [{ body: "said once" }]);

  // Two writes in one document: the second answers what the second wrote.
  const twice = await graphql(keys.bob!, `mutation { a: updateIssue(input: {id: "${id}", body: "first"}) { issue { body } } b: updateIssue(input: {id: "${id}", body: "second"}) { issue { body } } }`);
  assert.deepEqual(twice.data, { a: { issue: { body: "first" } }, b: { issue: { body: "second" } } });

  // The last of what comes after a cursor, in the order asked for.
  const all = (await graphql(keys.carol!, `{ repository(owner: "o", name: "r") { issues(first: 100, states: [OPEN, CLOSED]) { nodes { number } } } }`)).data.repository.issues.nodes.map((i: { number: number }) => i.number);
  assert.ok(all.length >= 4);
  const tail = await graphql(keys.carol!, `{ repository(owner: "o", name: "r") { issues(last: 2, after: "${all[0]}", states: [OPEN, CLOSED]) { nodes { number } } } }`);
  assert.deepEqual(tail.data.repository.issues.nodes.map((i: { number: number }) => i.number), all.slice(-2));

  // A pull request's REST listing by head and by base.
  await ok(keys.alice!, "pr", "create", "-R", "o/r", "--head", "main", "--base", "feature", "-t", "the other way", "-b", "");
  const heads = JSON.parse(await ok(keys.carol!, "api", "repos/o/r/pulls?state=all&head=o:feature"));
  assert.ok(heads.length > 0 && heads.every((p: { head: { ref: string } }) => p.head.ref === "feature"));
  const bases = JSON.parse(await ok(keys.carol!, "api", "repos/o/r/pulls?state=all&base=feature"));
  assert.deepEqual(bases.map((p: { title: string }) => p.title), ["the other way"]);
  assert.deepEqual(JSON.parse(await ok(keys.carol!, "api", "repos/o/r/pulls?state=all&head=someone:feature")), []);

  // A REST change of an issue's state takes its reason, and of its assignees, takes them.
  await ok(keys.bob!, "api", "-X", "PATCH", `repos/o/r/issues/${n}`, "-f", "state=closed", "-f", "state_reason=not_planned", "-f", "assignees[]=bob");
  const after = JSON.parse(await ok(keys.carol!, "api", `repos/o/r/issues/${n}`));
  assert.equal(after.state_reason, "not_planned");
  assert.deepEqual(after.assignees.map((u: { login: string }) => u.login), ["bob"]);
});

test("an issue is not opened on a repository whose comm keeps none, and nothing is written there", { skip }, async () => {
  const a = text("a\n");
  assert.equal((await ask("/o/plain/push/main?after=0", { method: "POST", body: frame(commit(null, [["a", a]]), a) })).status, 200);
  const made = await ask(`/o/plain/keys/dave?may=write`, { method: "POST" });
  const dave = ((await made.json()) as { key: string }).key;
  const opened = await graphql(dave, `mutation { createIssue(input: {repositoryId: "${nodeId("R", ["o", "plain"])}", title: "t", body: "b"}) { issue { number } } }`).catch((e) => ({ errors: [{ message: String(e) }] }));
  assert.match(JSON.stringify(opened.errors), /keeps no issues/);
  const posted = await gh(dave, "api", "-X", "POST", "repos/o/plain/issues", "-f", "title=t");
  assert.notEqual(posted.code, 0);
  // The server's own push for `gh` is held to the rule where it lands, should the rule go on the way.
  const open = text("kind: open\ntitle: t\n\n");
  const c = encode({ parents: [], rest: text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nm\n"), changes: [{ path: text("issues/01JFQ3V8Y6T0G3K2M9B7C5D4E1/open.md"), entry: { mode: 0o100644, id: blobIdOf(open) } }] });
  const held = await ask("/o/plain/push/comm?after=0&rule=comm", { method: "POST", body: frame(c, open), key: dave });
  assert.equal(held.status, 412, await held.clone().text());
  assert.match(await held.text(), /not under the rule `comm`/);
  assert.equal((await ask("/o/plain/refs/comm")).status, 404, "no ref `comm` was made");
});

test("a pull request's commits are counted through the refs its head was started on", async () => {
  const blob = (s: string) => text(`${s}\n`);
  const one = (parent: Uint8Array | null, name: string) => {
    const c = commit(parent, [[name, blob(name)]]);
    return { c, id: idOf(c), body: frame(c, blob(name)) };
  };
  const A = one(null, "a");
  assert.equal((await ask("/o/forks/push/main?after=0", { method: "POST", body: A.body })).status, 200);
  const B = one(A.id, "b");
  const started = await ask("/o/forks/push/first?after=0", { method: "POST", body: B.body });
  assert.equal(started.status, 200, await started.text());
  const C = one(B.id, "c");
  assert.equal((await ask("/o/forks/push/first?after=1", { method: "POST", body: C.body })).status, 200);
  const D = one(C.id, "d");
  assert.equal((await ask("/o/forks/push/second?after=0", { method: "POST", body: D.body })).status, 200);
  const repo = env.REPO.get("o/forks") as { ahead(h: string, b: string, max: number): Promise<number | null> };
  assert.equal(await repo.ahead("second", "main", 100), 3);
  assert.equal(await repo.ahead("first", "main", 100), 2);
  assert.equal(await repo.ahead("main", "second", 100), 0);
});

test("a repository whose owner is `api` is still reached where it was", async () => {
  const a = text("a\n");
  assert.equal((await ask("/api/r/push/main?after=0", { method: "POST", body: frame(commit(null, [["a", a]]), a) })).status, 200);
  const ref = await ask("/api/r/refs/main");
  assert.equal(ref.status, 200, await ref.clone().text());
  assert.equal(((await ref.json()) as { seq: number }).seq, 1);
});

test("a store from before the gh change has its labels and times filled in when it is opened", async () => {
  const kept = storage();
  objects.set("o/old", stub(new Repo({ storage: kept } as never, {} as never)));
  assert.equal((await ask("/o/old/rule/comm?rule=comm", { method: "POST" })).status, 200);
  const open = text("kind: open\ntitle: old\n\nfrom before\n");
  const label = text("kind: label\nname: ancient\n\n");
  const c = encode({
    parents: [],
    rest: text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nm\n"),
    changes: [
      { path: text("issues/01JFQ3V8Y6T0G3K2M9B7C5D4E1/open.md"), entry: { mode: 0o100644, id: blobIdOf(open) } },
      { path: text("issues/01JFQ3V8Y6T0G3K2M9B7C5D4E1/01JFQ3V8Y6T0G3K2M9B7C5D4E2.md"), entry: { mode: 0o100644, id: blobIdOf(label) } },
    ],
  });
  const pushed = await ask("/o/old/push/comm?after=0", { method: "POST", body: frame(c, open, label) });
  assert.equal(pushed.status, 200, await pushed.text());
  // As an older build left it: no table of labels, and items without their times.
  kept.sql.exec("DROP TABLE comm_labels");
  kept.sql.exec("UPDATE comm_items SET item = json_remove(item, '$.at', '$.changed', '$.closedAt', '$.reason')");
  objects.set("o/old", stub(new Repo({ storage: kept } as never, {} as never)));
  const repo = env.REPO.get("o/old") as { commLabels(ref: string): Promise<string[]>; commItem(ref: string, n: number): Promise<{ at?: number; changed?: number }> };
  assert.deepEqual(await repo.commLabels("comm"), ["ancient"]);
  const item = await repo.commItem("comm", 1);
  assert.equal(typeof item.at, "number");
  assert.equal(typeof item.changed, "number");
});

// What a pull request changes, against what Git says of the same history: the same files, in
// the same commits, on both sides; `gh pr diff` printing what `git diff base...head` prints.
type Put = { mode: number; bytes: Uint8Array } | { dir: Record<string, Put> } | { gitlink: string } | null;
/// What Git's diff does by default, set where Git is the oracle, so that a developer's own
/// configuration (`diff.renames=false`, another algorithm) does not change what it says (a
/// review of mizchi/newvcs#110).
const ORACLE_DIFF = [
  ["diff.renames", "true"],
  ["diff.algorithm", "myers"],
  ["diff.noprefix", "false"],
  ["diff.mnemonicPrefix", "false"],
];
const file = (s: string | Uint8Array, mode = 0o100644): Put => ({ mode, bytes: typeof s === "string" ? text(s) : s });
const treeBytes = (entries: [string, number, Uint8Array][]) => {
  const parts = [...entries]
    .sort(([a], [b]) => Buffer.compare(Buffer.from(a), Buffer.from(b)))
    .flatMap(([name, mode, id]) => [u32(mode), u32(text(name).length), text(name), id]);
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
};
/// A directory's tree objects, deepest first, its id, and the contents below it.
function treeOf(dir: Record<string, Put>): { id: Uint8Array; trees: Uint8Array[]; contents: Uint8Array[] } {
  const trees: Uint8Array[] = [];
  const contents: Uint8Array[] = [];
  const entries: [string, number, Uint8Array][] = Object.entries(dir).map(([name, put]) => {
    if (put && "dir" in put) {
      const below = treeOf(put.dir);
      trees.push(...below.trees);
      contents.push(...below.contents);
      return [name, 0o40000, below.id];
    }
    const { mode, bytes } = put as { mode: number; bytes: Uint8Array };
    contents.push(bytes);
    return [name, mode, blobIdOf(bytes)];
  });
  const bytes = treeBytes(entries);
  trees.push(bytes);
  return { id: blake3(Uint8Array.from([2, ...bytes])), trees, contents };
}
let parts = 0;
const padded = (sha: string) => Uint8Array.from([...Buffer.from(sha, "hex"), ...new Uint8Array(12)]);

/// One commit's changes, on the server and in a Git repository.
/// Who made a commit, when, and what it says: the same on both sides, so that Git's ids of the
/// server's commits are the twin's.
type Meta = { name: string; email: string; time: number; tz: string; message: string };
const META: Meta = { name: "t", email: "t@example.com", time: 1, tz: "+0000", message: "m\n" };
const restOf = (m: Meta) => text(`author ${m.name} <${m.email}> ${m.time} ${m.tz}\ncommitter ${m.name} <${m.email}> ${m.time} ${m.tz}\n\n${m.message}`);
async function both(repo: string, ref: string, after: number, parent: Uint8Array | null, gitDir: string, changes: Record<string, Put>, meta: Meta = META): Promise<Uint8Array> {
  const commitChanges: Commit["changes"] = [];
  const contents: Uint8Array[] = [];
  for (const [path, put] of Object.entries(changes)) {
    const at = join(gitDir, path);
    rmSync(at, { recursive: true, force: true });
    execFileSync("git", ["-C", gitDir, "rm", "-r", "-q", "--cached", "--ignore-unmatch", "--", path]);
    if (put === null) {
      commitChanges.push({ path: text(path), entry: null });
    } else if ("gitlink" in put) {
      execFileSync("git", ["-C", gitDir, "update-index", "--add", "--cacheinfo", `160000,${put.gitlink},${path}`]);
      // An empty directory where it is, as a submodule not checked out has.
      mkdirSync(at, { recursive: true });
      commitChanges.push({ path: text(path), entry: { mode: 0o160000, id: padded(put.gitlink) } });
    } else if ("dir" in put) {
      const t = treeOf(put.dir);
      // The files below are the repository's before the directory is set whole.
      const held = encode({ parents: [], rest: text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nm\n"), changes: t.contents.map((b, i) => ({ path: text(`p${i}`), entry: { mode: 0o100644, id: blobIdOf(b) } })) });
      assert.equal((await ask(`/${repo}/push/parts${++parts}?after=0`, { method: "POST", body: frame(held, ...t.contents) })).status, 200);
      const adopted = await ask(`/${repo}/adopt/trees`, { method: "POST", body: frame(...t.trees) });
      assert.equal(adopted.status, 200, await adopted.clone().text());
      const write = (prefix: string, dir: Record<string, Put>) => {
        for (const [name, p] of Object.entries(dir)) {
          if (p && "dir" in p) write(`${prefix}/${name}`, p.dir);
          else writeGit(gitDir, `${prefix}/${name}`, p as { mode: number; bytes: Uint8Array });
        }
      };
      write(path, put.dir);
      commitChanges.push({ path: text(path), entry: { mode: 0o40000, id: t.id } });
    } else {
      writeGit(gitDir, path, put);
      commitChanges.push({ path: text(path), entry: { mode: put.mode, id: blobIdOf(put.bytes) } });
      contents.push(put.bytes);
    }
  }
  execFileSync("git", ["-C", gitDir, "add", "-A"]);
  const who = { GIT_AUTHOR_NAME: meta.name, GIT_AUTHOR_EMAIL: meta.email, GIT_AUTHOR_DATE: `@${meta.time} ${meta.tz}` };
  const env = { ...process.env, ...who, GIT_COMMITTER_NAME: meta.name, GIT_COMMITTER_EMAIL: meta.email, GIT_COMMITTER_DATE: `@${meta.time} ${meta.tz}` };
  execFileSync("git", ["-C", gitDir, "commit", "-q", "--allow-empty", "--allow-empty-message", "--cleanup=verbatim", "--no-verify", "-F", "-"], { input: meta.message, env });
  const c = encode({ parents: parent ? [parent] : [], rest: restOf(meta), changes: commitChanges });
  const pushed = await ask(`/${repo}/push/${ref}?after=${after}`, { method: "POST", body: frame(c, ...contents) });
  assert.equal(pushed.status, 200, await pushed.clone().text());
  return idOf(c);
}
function writeGit(gitDir: string, path: string, put: { mode: number; bytes: Uint8Array }) {
  const at = join(gitDir, path);
  mkdirSync(dirname(at), { recursive: true });
  rmSync(at, { recursive: true, force: true });
  if (put.mode === 0o120000) symlinkSync(new TextDecoder().decode(put.bytes), at);
  else writeFileSync(at, put.bytes, { mode: put.mode === 0o100755 ? 0o755 : 0o644 });
}

const lines = (n: number, change: Record<number, string> = {}) => Array.from({ length: n }, (_, i) => `${change[i + 1] ?? `line ${i + 1}`}\n`).join("");
const binary = Uint8Array.from([0, 1, 2, 3, 0, 255, 10]);
const sub = "1234567890abcdef1234567890abcdef12345678";

test("a pull request's diff is Git's diff of its head against where it left its base", { skip: skip || (!has("git", ["--version"]) ? "git is not installed" : false) }, async () => {
  const gitDir = join(dir, "twin");
  mkdirSync(gitDir);
  execFileSync("git", ["init", "-q", "-b", "main", gitDir]);
  for (const [k, v] of [["user.name", "t"], ["user.email", "t@example.com"], ["core.autocrlf", "false"], ...ORACLE_DIFF]) execFileSync("git", ["-C", gitDir, "config", k, v]);
  assert.equal((await ask("/o/d/rule/comm?rule=comm", { method: "POST" })).status, 200);
  const vendor1 = { "x.rs": file("fn x() {}\n"), tool: file("#!/bin/sh\necho 1\n", 0o100755), sub: { dir: { "y.rs": file("fn y() {}\n") } } };
  const B0 = await both("o/d", "main", 0, null, gitDir, {
    "keep.txt": file("same\n"),
    "edit.txt": file(lines(40)),
    "gone.txt": file("bye\n"),
    "run.sh": file("echo\n"),
    "bin.dat": file(binary),
    link: file("edit.txt", 0o120000),
    typed: file("a file\n"),
    "name with space.txt": file("one\n"),
    "ünï.txt": file("uni\n"),
    "noeol.txt": file("a\nb"),
    module: { gitlink: sub },
    "vendor/lib": { dir: vendor1 },
  });
  execFileSync("git", ["-C", gitDir, "branch", "topic"]);
  // The base moves on with something the head never had: not in the diff.
  await both("o/d", "main", 1, B0, gitDir, { "keep.txt": file("changed on main\n") });
  execFileSync("git", ["-C", gitDir, "checkout", "-q", "topic"]);
  const T1 = await both("o/d", "topic", 0, B0, gitDir, {
    "edit.txt": file(lines(40, { 3: "third", 38: "thirty-eighth" })),
    "gone.txt": null,
    "run.sh": file("echo\n", 0o100755),
    "bin.dat": file(Uint8Array.from([...binary, 0])),
    "new.txt": file("brand new\n"),
    link: file("new.txt", 0o120000),
    typed: file("keep.txt", 0o120000),
    "name with space.txt": file("two\n"),
    "ünï.txt": file("üni\n"),
    "noeol.txt": file("a\nc"),
    module: { gitlink: "abcdef1234567890abcdef1234567890abcdef12" },
    "vendor/lib": { dir: { ...vendor1, sub: { dir: { "y.rs": file("fn y() { 1 }\n") } }, "z.rs": file("fn z() {}\n") } },
  });
  // A file below a directory set whole, changed on its own after it.
  await both("o/d", "topic", 1, T1, gitDir, { "vendor/lib/tool": file("#!/bin/sh\necho 2\n", 0o100755), "vendor/lib/x.rs": file("fn x() { 2 }\n") });
  const made = await ask(`/o/d/keys/dee?may=write`, { method: "POST" });
  const dee = ((await made.json()) as { key: string }).key;
  const n = (await ok(dee, "pr", "create", "-R", "o/d", "--head", "topic", "--base", "main", "-t", "many kinds", "-b", "")).trim().split("/").pop()!;

  const git = (...args: string[]) => execFileSync("git", ["-C", gitDir, "-c", "core.quotePath=true", ...args], { encoding: "utf8" });
  const expected = git("diff", "--no-color", "--no-ext-diff", "main...topic");
  assert.equal(await ok(dee, "pr", "diff", n, "-R", "o/d", "--color", "never"), expected);
  // `gh` takes the names from the diff's headers: a file become a link, removed and added, as
  // GitHub's diff has it too, is named twice.
  const named = (await ok(dee, "pr", "diff", n, "-R", "o/d", "--name-only")).split("\n");
  assert.deepEqual([...new Set(named)].join("\n"), git("diff", "--name-only", "main...topic"));

  // Lines added and removed, a file at a time and in all, as `--numstat` counts them (a file Git
  // counts in bytes as none).
  const numstat = git("diff", "--numstat", "main...topic")
    .trim()
    .split("\n")
    .map((l) => l.split("\t"))
    .map(([a, d, p]) => ({ path: p!, additions: a === "-" ? 0 : Number(a), deletions: d === "-" ? 0 : Number(d) }));
  const viewed = JSON.parse(await ok(dee, "pr", "view", n, "-R", "o/d", "--json", "files,additions,deletions,changedFiles"));
  const unquoted = (p: string) => (p.startsWith('"') ? (JSON.parse(p.replace(/\\([0-7]{3})/g, (_, o) => `\\u00${parseInt(o, 8).toString(16).padStart(2, "0")}`)) as string) : p);
  const latin = (p: string) => Buffer.from(unquoted(p), "latin1").toString("utf8");
  const want = numstat.map((f) => ({ ...f, path: latin(f.path) }));
  assert.deepEqual(
    viewed.files.map((f: { path: string; additions: number; deletions: number }) => ({ path: f.path, additions: f.additions, deletions: f.deletions })),
    want,
  );
  assert.equal(viewed.changedFiles, want.length);
  assert.equal(viewed.additions, want.reduce((n, f) => n + f.additions, 0));
  assert.equal(viewed.deletions, want.reduce((n, f) => n + f.deletions, 0));

  // The same over REST, a page at a time, each file with its hunks and its Git id.
  const first = JSON.parse(await ok(dee, "api", `repos/o/d/pulls/${n}/files?per_page=5`));
  const rest = JSON.parse(await ok(dee, "api", `repos/o/d/pulls/${n}/files?per_page=5&page=2`));
  const third = JSON.parse(await ok(dee, "api", `repos/o/d/pulls/${n}/files?per_page=5&page=3`));
  const all = [...first, ...rest, ...third];
  assert.deepEqual(all.map((f: { filename: string }) => f.filename), want.map((f) => f.path));
  const edit = all.find((f: { filename: string }) => f.filename === "edit.txt");
  assert.equal(edit.status, "modified");
  assert.equal(edit.sha, git("rev-parse", "topic:edit.txt").trim());
  assert.equal(edit.changes, 4);
  assert.equal(`${edit.patch}\n`, expected.slice(expected.indexOf("@@", expected.indexOf("a/edit.txt")), expected.indexOf("diff --git", expected.indexOf("a/edit.txt"))));
  assert.deepEqual(
    Object.fromEntries(all.map((f: { filename: string; status: string }) => [f.filename, f.status])),
    Object.fromEntries(want.map((f) => [f.path, f.path === "gone.txt" ? "removed" : ["new.txt", "vendor/lib/z.rs"].includes(f.path) ? "added" : ["run.sh", "typed"].includes(f.path) ? "changed" : "modified"])),
  );
  assert.equal(all.find((f: { filename: string }) => f.filename === "bin.dat").patch, undefined);
  const pull = JSON.parse(await ok(dee, "api", `repos/o/d/pulls/${n}`));
  assert.deepEqual([pull.changed_files, pull.additions, pull.deletions], [viewed.changedFiles, viewed.additions, viewed.deletions]);
  const diff = await gh(dee, "api", `repos/o/d/pulls/${n}`, "-H", "Accept: application/vnd.github.v3.diff");
  assert.equal(diff.out, expected);
});

test("a pull request's commits are Git's, and its patches are git format-patch's", { skip: skip || (!has("git", ["--version"]) ? "git is not installed" : false) }, async () => {
  const gitDir = join(dir, "twin-commits");
  mkdirSync(gitDir);
  execFileSync("git", ["init", "-q", "-b", "main", gitDir]);
  // Unsigned, as the server's commits are: a signature is part of what Git's id is of.
  for (const [k, v] of [["user.name", "t"], ["user.email", "t@example.com"], ["core.autocrlf", "false"], ...ORACLE_DIFF, ["commit.gpgsign", "false"]]) execFileSync("git", ["-C", gitDir, "config", k, v]);
  assert.equal((await ask("/o/p/rule/comm?rule=comm", { method: "POST" })).status, 200);
  const B0 = await both("o/p", "main", 0, null, gitDir, {
    "edit.txt": file(lines(40)),
    "run.sh": file("echo\n"),
    typed: file("a file\n"),
    "gone.txt": file("bye\n"),
    "noeol.txt": file("a\nb"),
    module: { gitlink: sub },
    "vendor/lib": { dir: { "x.rs": file("fn x() {}\n") } },
  });
  execFileSync("git", ["-C", gitDir, "branch", "topic"]);
  await both("o/p", "main", 1, B0, gitDir, { "edit.txt": file(lines(40, { 1: "first on main" })) });
  execFileSync("git", ["-C", gitDir, "checkout", "-q", "topic"]);
  const by = (name: string, email: string, time: number, tz: string, message: string): Meta => ({ name, email, time, tz, message });
  const steps: [Record<string, Put>, Meta][] = [
    // A name and a subject Git writes in RFC 2047's words, folded; a body that is not ASCII.
    [{ "edit.txt": file(lines(40, { 3: "third" })) }, by("Jöhn Dœ", "j@example.org", 1_700_000_100, "-0130", "Ünïcode subject that is fairly long so that it will need folding past the column limit of seventy-eight\n\nbody line ü\n")],
    // A subject of two lines, made one; spaces at the ends of lines; blank lines kept and dropped.
    [{ "run.sh": file("echo\n", 0o100755) }, by("Dr. Who, Jr.", "who@example.org", 1_700_000_200, "+0900", "mode   \nsecond line of subject\n\n\n  body with trailing spaces   \n\n\nmore\n\n")],
    // Nothing changed: a patch with no diff.
    [{}, by("t", "t@example.com", 1_700_000_300, "+0000", "\n\nempty after blank lines\n")],
    // A long name in quotes, folded; a long subject folded at its spaces.
    [{ "noeol.txt": file("a\nc") }, by('An Extraordinarily "Long" Author Name With \\ Many Words (and specials) In It', "long@example.org", 1_700_000_400, "-0800", `${"w ".repeat(50).trim()}\n`)],
    // Every kind of change at once, a long name in the stat, and a bar that has to be scaled.
    [
      {
        typed: file("edit.txt", 0o120000),
        "gone.txt": null,
        "new file.txt": file("brand new\n"),
        "ünï.txt": file("uni\n"),
        module: { gitlink: "abcdef1234567890abcdef1234567890abcdef12" },
        "vendor/lib": { dir: { "x.rs": file("fn x() { 1 }\n"), "y.rs": file("fn y() {}\n") } },
        "a/very/long/path/name/that/goes/on/and/on/past/the/column/the/stat/gives/names.txt": file(lines(120)),
      },
      by("t", "t@example.com", 1_700_000_500, "+0000", "many kinds\n\nFrom here a line starts with From\n\x1b[1mbold\x1b[m\n"),
    ],
    // Words that look like RFC 2047's own are written in its words.
    [{ "edit.txt": file(lines(40, { 3: "third", 5: "fifth" })) }, by("t", "t@example.com", 1_700_000_600, "+0000", "a =?x?q?y?= trick\tand a tab\n")],
  ];
  // Enough of them that their numbers have two digits.
  for (let i = 0; i < 5; i++) steps.push([{ [`count${i}.txt`]: file(`${i}\n`) }, by("t", "t@example.com", 1_700_001_000 + i, "+0000", `count ${i}\n`)]);
  const ids: Uint8Array[] = [];
  for (const [changes, meta] of steps) ids.push(await both("o/p", "topic", ids.length, ids.at(-1) ?? B0, gitDir, changes, meta));
  const made = await ask(`/o/p/keys/pat?may=write`, { method: "POST" });
  const pat = ((await made.json()) as { key: string }).key;
  const n = (await ok(pat, "pr", "create", "-R", "o/p", "--head", "topic", "--base", "main", "-t", "commits", "-b", "")).trim().split("/").pop()!;

  const git = (...args: string[]) => execFileSync("git", ["-C", gitDir, "-c", "core.quotePath=true", ...args], { encoding: "utf8" });
  // The patches, as Git makes them of the same history, without Git's version under each.
  assert.equal(await ok(pat, "pr", "diff", n, "-R", "o/p", "--patch", "--color", "never"), git("format-patch", "--stdout", "--no-signature", "main..topic"));
  const patch = await gh(pat, "api", `repos/o/p/pulls/${n}`, "-H", "Accept: application/vnd.github.v3.patch");
  assert.equal(patch.out, git("format-patch", "--stdout", "--no-signature", "main..topic"));

  // The commits, oldest first: nv's ids, and what Git says of each.
  const logged = git("log", "--reverse", "--format=%s%x01%b%x01%an%x01%ae%x01%at%x01%ct%x02", "main..topic")
    .split("\x02")
    .slice(0, -1)
    .map((entry) => entry.replace(/^\n/, "").split("\x01"));
  const at = (s: string) => new Date(Number(s) * 1000).toISOString().replace(/\.000Z$/, "Z");
  const viewed = JSON.parse(await ok(pat, "pr", "view", n, "-R", "o/p", "--json", "commits")).commits;
  assert.deepEqual(
    viewed.map((c: { oid: string; messageHeadline: string; messageBody: string; authoredDate: string; committedDate: string; authors: { name: string; email: string }[] }) => [
      c.oid,
      c.messageHeadline,
      c.messageBody,
      c.authoredDate,
      c.committedDate,
      c.authors.map((a) => [a.name, a.email]),
    ]),
    // `gh` shows an escape as `^[`, so that what it prints moves no terminal.
    logged.map(([s, b, an, ae, aT, cT], i) => [Buffer.from(ids[i]!).toString("hex"), s, b!.replace(/\n+$/, "").replaceAll("\x1b", "^["), at(aT!), at(cT!), [[an, ae]]]),
  );
  const counted = await graphql(pat, `{ repository(owner: "o", name: "p") { pullRequest(number: ${n}) { commits(last: 2) { totalCount nodes { commit { oid messageHeadline } } } } } }`);
  assert.deepEqual(counted.data.repository.pullRequest.commits, {
    totalCount: steps.length,
    nodes: logged.slice(-2).map(([s], i) => ({ commit: { oid: Buffer.from(ids[steps.length - 2 + i]!).toString("hex"), messageHeadline: s } })),
  });

  // How many there are, in the pull request itself, as `git rev-list --count` says (hundred and
  // first round: not said).
  assert.equal(JSON.parse(await ok(pat, "api", `repos/o/p/pulls/${n}`)).commits, Number(git("rev-list", "--count", "main..topic").trim()));

  // Over REST, a page at a time: each commit's message as it was written, and its parent.
  const listed = [
    ...JSON.parse(await ok(pat, "api", `repos/o/p/pulls/${n}/commits?per_page=6`)),
    ...JSON.parse(await ok(pat, "api", `repos/o/p/pulls/${n}/commits?per_page=6&page=2`)),
  ];
  assert.deepEqual(
    listed.map((c: { sha: string; parents: { sha: string }[]; commit: { message: string; author: { name: string; email: string; date: string } } }) => [c.sha, c.parents.map((p) => p.sha), c.commit.message, c.commit.author.name, c.commit.author.date]),
    steps.map(([, meta], i) => [Buffer.from(ids[i]!).toString("hex"), [Buffer.from(i === 0 ? B0 : ids[i - 1]!).toString("hex")], meta.message.replaceAll("\x1b", "^["), meta.name, at(String(meta.time))]),
  );
});

test("a pull request's moves are paired as Git pairs them, and its attributes read as Git reads them", { skip: skip || (!has("git", ["--version"]) ? "git is not installed" : false) }, async () => {
  const gitDir = join(dir, "twin-moves");
  mkdirSync(gitDir);
  execFileSync("git", ["init", "-q", "-b", "main", gitDir]);
  for (const [k, v] of [["user.name", "t"], ["user.email", "t@example.com"], ["core.autocrlf", "false"], ...ORACLE_DIFF, ["commit.gpgsign", "false"]]) execFileSync("git", ["-C", gitDir, "config", k, v]);
  assert.equal((await ask("/o/mv/rule/comm?rule=comm", { method: "POST" })).status, 200);
  const B0 = await both("o/mv", "main", 0, null, gitDir, {
    "a.txt": file(lines(50)),
    "d/x": file(lines(30, { 1: "x" })),
    "old/name.txt": file("the same bytes\n"),
    "my file.txt": file(lines(20, { 1: "spaced" })),
    "p/q/r.txt": file(lines(25, { 1: "deep" })),
    "big.txt": file(lines(60, { 1: "big" })),
    l: file("a.txt", 0o120000),
    "notes.dat": file("notes\n"),
    "bin/t.txt": file("text\n"),
    "sub/s.txt": file("sub\n"),
    "plain.txt": file("plain\n"),
    "link.dat": file("a.txt", 0o120000),
    "kind.dat": file("kind\n"),
    "same.dat": file("plain.txt"),
  });
  execFileSync("git", ["-C", gitDir, "branch", "topic"]);
  execFileSync("git", ["-C", gitDir, "branch", "attrs"]);
  execFileSync("git", ["-C", gitDir, "checkout", "-q", "topic"]);
  // Moved, as a commit each and then as the whole: with an edit, with a change of mode, to a name
  // of the same bytes as another added, as a link, with a space, a level deeper; and one removed
  // and one added that are not alike.
  const T1 = await both("o/mv", "topic", 0, B0, gitDir, { "a.txt": null, "b.txt": file(lines(50, { 7: "seven" })), "d/x": null, "e/x": file(lines(30, { 1: "x" }), 0o100755) }, { ...META, message: "move two\n" });
  const T2 = await both("o/mv", "topic", 1, T1, gitDir, {
    "old/name.txt": null,
    "other.txt": file("the same bytes\n"),
    "new/name.txt": file("the same bytes\n"),
    l: null,
    l2: file("a.txt", 0o120000),
    "my file.txt": null,
    "your file.txt": file(lines(20, { 1: "spaced", 2: "two" })),
    "p/q/r.txt": null,
    "p/s/r.txt": file(lines(25, { 1: "deep" })),
    "big.txt": null,
    "small.txt": file("small\n"),
  }, { ...META, message: "move more\n" });
  void T2;
  const made = await ask(`/o/mv/keys/mover?may=write`, { method: "POST" });
  const mover = ((await made.json()) as { key: string }).key;
  const n = (await ok(mover, "pr", "create", "-R", "o/mv", "--head", "topic", "--base", "main", "-t", "moves", "-b", "")).trim().split("/").pop()!;
  const git = (...args: string[]) => execFileSync("git", ["-C", gitDir, "-c", "core.quotePath=true", ...args], { encoding: "utf8" });
  const expected = git("diff", "--no-color", "--no-ext-diff", "main...topic");
  assert.match(expected, /rename from a.txt\nrename to b.txt/);
  assert.equal(await ok(mover, "pr", "diff", n, "-R", "o/mv", "--color", "never"), expected);
  assert.equal(await ok(mover, "pr", "diff", n, "-R", "o/mv", "--patch"), git("format-patch", "--stdout", "--no-signature", "main..topic"));
  // A file moved is one file, under its new name, with what was its name.
  const files = JSON.parse(await ok(mover, "api", `repos/o/mv/pulls/${n}/files`));
  const renamed = Object.fromEntries(files.filter((f: { status: string }) => f.status === "renamed").map((f: { filename: string; previous_filename: string }) => [f.filename, f.previous_filename]));
  const said = Object.fromEntries(
    git("diff", "--name-status", "main...topic")
      .trim()
      .split("\n")
      .map((l) => l.split("\t"))
      .filter(([status]) => status!.startsWith("R"))
      .map(([, from, to]) => [to, from]),
  );
  assert.deepEqual(renamed, said);
  assert.equal(files.length, git("diff", "--name-only", "main...topic").trim().split("\n").length);
  const viewed = JSON.parse(await ok(mover, "pr", "view", n, "-R", "o/mv", "--json", "files,changedFiles"));
  assert.equal(viewed.changedFiles, files.length);
  const kinds = await graphql(mover, `{ repository(owner: "o", name: "mv") { pullRequest(number: ${n}) { files(first: 100) { nodes { path changeType } } } } }`);
  assert.equal(kinds.data.repository.pullRequest.files.nodes.find((f: { path: string }) => f.path === "b.txt").changeType, "RENAMED");

  // What `.gitattributes` says at the head: changes not shown as lines (`-diff`, `binary`, in
  // the top file and below), a stat in bytes, and patches Git would write as binary refused.
  execFileSync("git", ["-C", gitDir, "checkout", "-q", "attrs"]);
  const A1 = await both("o/mv", "attrs", 0, B0, gitDir, {
    ".gitattributes": file("*.dat -diff\nbin/* binary\n"),
    "sub/.gitattributes": file("*.txt -diff\n"),
    "notes.dat": file("notes, more\n"),
    "bin/t.txt": file("text, more\n"),
    "sub/s.txt": file("sub, more\n"),
    "plain.txt": file("plain, more\n"),
    // What Git reads attributes for is a file's contents: a link under `-diff` is still shown as
    // its target, and a file become a link is the file removed, as binary, and the link added (a
    // review of mizchi/newvcs#110).
    "link.dat": file("b.txt", 0o120000),
    "kind.dat": file("plain.txt", 0o120000),
  });
  void A1;
  const a = (await ok(mover, "pr", "create", "-R", "o/mv", "--head", "attrs", "--base", "main", "-t", "attrs", "-b", "")).trim().split("/").pop()!;
  const attributed = git("diff", "--no-color", "--no-ext-diff", "main...attrs");
  assert.match(attributed, /Binary files a\/notes.dat and b\/notes.dat differ/);
  assert.match(attributed, /\+\+\+ b\/link.dat\n@@ -1 \+1 @@\n-a.txt/);
  assert.match(attributed, /Binary files a\/kind.dat and \/dev\/null differ\n.*\n.*\n.*\n--- \/dev\/null\n\+\+\+ b\/kind.dat/);
  assert.equal(await ok(mover, "pr", "diff", a, "-R", "o/mv", "--color", "never"), attributed);
  const counted = JSON.parse(await ok(mover, "pr", "view", a, "-R", "o/mv", "--json", "files"));
  assert.deepEqual(
    counted.files.map((f: { path: string; additions: number; deletions: number }) => [f.path, f.additions, f.deletions]),
    git("diff", "--numstat", "main...attrs").trim().split("\n").map((l) => l.split("\t")).map(([x, y, p]) => [p, x === "-" ? 0 : Number(x), y === "-" ? 0 : Number(y)]),
  );
  const refused = await gh(mover, "pr", "diff", a, "-R", "o/mv", "--patch");
  assert.notEqual(refused.code, 0);
  assert.match(refused.err, /`bin\/t.txt` is binary: Git gives it as a binary patch, which is not made here/);

  // A file become a link of the same bytes is still the file removed, as binary, and the link
  // added: Git writes a binary patch of it (a review of mizchi/newvcs#110: it was taken for a
  // file whose contents are as they were).
  execFileSync("git", ["-C", gitDir, "checkout", "-q", "main"]);
  execFileSync("git", ["-C", gitDir, "checkout", "-q", "-b", "same"]);
  const S1 = await both("o/mv", "same", 0, B0, gitDir, { ".gitattributes": file("*.dat -diff\n"), "same.dat": file("plain.txt", 0o120000) });
  const s = (await ok(mover, "pr", "create", "-R", "o/mv", "--head", "same", "--base", "main", "-t", "same", "-b", "")).trim().split("/").pop()!;
  assert.match(git("format-patch", "--stdout", "--no-signature", "main..same"), /GIT binary patch/);
  const sameDiff = git("diff", "--no-color", "--no-ext-diff", "main...same");
  assert.equal(await ok(mover, "pr", "diff", s, "-R", "o/mv", "--color", "never"), sameDiff);
  const same = await gh(mover, "pr", "diff", s, "-R", "o/mv", "--patch");
  assert.notEqual(same.code, 0);
  assert.match(same.err, /`same.dat` is binary: Git gives it as a binary patch, which is not made here/);

  // The rules a diff is read by are those of the commit its changes were read at, though the
  // head moved on in between (a review of mizchi/newvcs#110: they were read at the newest).
  const kept = Repo.prototype.pullChanges;
  let raced = false;
  Repo.prototype.pullChanges = async function (this: InstanceType<typeof Repo>, ...args: Parameters<typeof kept>) {
    const said = kept.apply(this, args);
    if (!raced) {
      raced = true;
      await both("o/mv", "same", 1, S1, gitDir, { ".gitattributes": file("") });
    }
    return said;
  } as unknown as typeof kept;
  try {
    assert.equal(await ok(mover, "pr", "diff", s, "-R", "o/mv", "--color", "never"), sameDiff);
  } finally {
    Repo.prototype.pullChanges = kept;
  }
  assert.ok(raced);
});

test("a diff not worked out is refused in words, and how much it changes is not said", { skip }, async () => {
  assert.equal((await ask("/o/u/rule/comm?rule=comm", { method: "POST" })).status, 200);
  const a = text("a\n");
  const A = commit(null, [["a", a]]);
  assert.equal((await ask("/o/u/push/main?after=0", { method: "POST", body: frame(A, a) })).status, 200);
  const b = text("b\n");
  assert.equal((await ask("/o/u/push/lonely?after=0", { method: "POST", body: frame(commit(null, [["b", b]]), b) })).status, 200);
  // As many files as are listed and one more, all of one content.
  const many = commit(idOf(A), Array.from({ length: 3_001 }, (_, i) => [`many/${i}`, b] as [string, Uint8Array]));
  assert.equal((await ask("/o/u/push/wide?after=0", { method: "POST", body: frame(many, b) })).status, 200);
  const made = await ask(`/o/u/keys/uma?may=write`, { method: "POST" });
  const uma = ((await made.json()) as { key: string }).key;
  const lonely = (await ok(uma, "pr", "create", "-R", "o/u", "--head", "lonely", "--base", "main", "-t", "unrelated", "-b", "")).trim().split("/").pop()!;
  const wide = (await ok(uma, "pr", "create", "-R", "o/u", "--head", "wide", "--base", "main", "-t", "wide", "-b", "")).trim().split("/").pop()!;
  for (const [n, why] of [
    [lonely, /`lonely` and `main` have no commit in common/],
    [wide, /changes more than 3,000 files/],
  ] as const) {
    const diff = await gh(uma, "pr", "diff", n, "-R", "o/u");
    assert.notEqual(diff.code, 0);
    assert.match(diff.err, why);
    const files = await gh(uma, "pr", "view", n, "-R", "o/u", "--json", "files");
    assert.notEqual(files.code, 0);
    assert.match(files.err, why);
    const listed = await gh(uma, "api", `repos/o/u/pulls/${n}/files`);
    assert.notEqual(listed.code, 0);
    assert.match(listed.err + listed.out, why);
    const pull = JSON.parse(await ok(uma, "api", `repos/o/u/pulls/${n}`));
    assert.deepEqual([pull.additions, pull.deletions, pull.changed_files], [null, null, null]);
    const counted = await graphql(uma, `{ repository(owner: "o", name: "u") { pullRequest(number: ${n}) { additions deletions changedFiles } } }`);
    assert.deepEqual(counted.data.repository.pullRequest, { additions: null, deletions: null, changedFiles: null });
  }
  // Its commits as patches are not made where its diff is not, nor where Git's would hold a
  // binary patch; its commits are listed all the same, those of a head with nothing in common
  // with the base too, as Git's `main..lonely` lists them.
  const patch = await gh(uma, "pr", "diff", wide, "-R", "o/u", "--patch");
  assert.notEqual(patch.code, 0);
  assert.match(patch.err, /the pull request's commits change more than 3,000 files: their patches are not worked out here/);
  const bin = Uint8Array.from([0, 1, 2]);
  assert.equal((await ask("/o/u/push/binary?after=0", { method: "POST", body: frame(commit(idOf(A), [["b.bin", bin]]), bin) })).status, 200);
  const binary = (await ok(uma, "pr", "create", "-R", "o/u", "--head", "binary", "--base", "main", "-t", "binary", "-b", "")).trim().split("/").pop()!;
  const binaryPatch = await gh(uma, "pr", "diff", binary, "-R", "o/u", "--patch");
  assert.notEqual(binaryPatch.code, 0);
  assert.match(binaryPatch.err, /`b.bin` is binary: Git gives it as a binary patch, which is not made here/);
  assert.equal((await ok(uma, "pr", "diff", binary, "-R", "o/u")).includes("Binary files /dev/null and b/b.bin differ"), true);
  for (const [n, count] of [[wide, 1], [lonely, 1], [binary, 1]] as const) {
    assert.equal(JSON.parse(await ok(uma, "pr", "view", n, "-R", "o/u", "--json", "commits")).commits.length, count);
  }
  const rootPatch = await ok(uma, "pr", "diff", lonely, "-R", "o/u", "--patch");
  assert.match(rootPatch, /^From [0-9a-f]{40} Mon Sep 17 00:00:00 2001\n[^]*\ndiff --git a\/b b\/b\nnew file mode 100644\n/);
  // The files of an issue are not asked for under `pulls`.
  const issue = (await ok(uma, "issue", "create", "-R", "o/u", "-t", "an issue", "-b", "")).trim().split("/").pop()!;
  const notPull = await gh(uma, "api", `repos/o/u/pulls/${issue}/files`);
  assert.notEqual(notPull.code, 0);
  assert.match(notPull.err + notPull.out, /is an issue/);
});

test("what a pull request's diff and patches cost is bounded by what they would show, not by what was sent", { skip }, async () => {
  assert.equal((await ask("/o/cost/rule/comm?rule=comm", { method: "POST" })).status, 200);
  const x = text("x\n");
  const A = commit(null, [["f", x]]);
  assert.equal((await ask("/o/cost/push/main?after=0", { method: "POST", body: frame(A, x) })).status, 200);
  const made = await ask(`/o/cost/keys/cost?may=commenter`, { method: "POST" });
  const k = ((await made.json()) as { key: string }).key;
  const open = async (head: string) => (await ok(k, "pr", "create", "-R", "o/cost", "--head", head, "--base", "main", "-t", head, "-b", "")).trim().split("/").pop()!;
  const rest = text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nm\n");

  // A directory set whole whose trees are each other twice over: a million paths from 21 trees
  // (the server adversary of the hundred and first round: 4 s for each read, and at four million
  // a read key's GET ran the runtime out of memory). Refused once as many directories as are
  // opened are opened, not once all of them are.
  const trees: Uint8Array[] = [];
  let t = treeBytes([["f", 0o100644, blobIdOf(x)]]);
  let id = blake3(Uint8Array.from([2, ...t]));
  trees.push(t);
  for (let i = 0; i < 20; i++) {
    t = treeBytes([
      ["a", 0o40000, id],
      ["b", 0o40000, id],
    ]);
    id = blake3(Uint8Array.from([2, ...t]));
    trees.push(t);
  }
  assert.equal((await ask("/o/cost/adopt/trees", { method: "POST", body: frame(...trees) })).status, 200);
  const bomb = encode({ parents: [idOf(A)], rest, changes: [{ path: text("bomb"), entry: { mode: 0o40000, id } }] } satisfies Commit);
  assert.equal((await ask("/o/cost/push/bomb?after=0", { method: "POST", body: frame(bomb) })).status, 200);
  const b = await open("bomb");
  for (const args of [["api", `repos/o/cost/pulls/${b}/files`], ["pr", "diff", b, "-R", "o/cost", "--patch"]]) {
    const started = performance.now();
    const said = await gh(k, ...args);
    assert.notEqual(said.code, 0);
    assert.match(said.err + said.out, /in more than 4,096 directories/);
    assert.ok(performance.now() - started < 1500, `${args.join(" ")} took ${performance.now() - started} ms`);
  }

  // One content of 400 kB in 100 files, and two such flipped in 100 commits: each a little
  // over a megabyte sent, and 40 and 80 MB to compare and show (the same round: a patch of 101 MB
  // from 660 kB, and no end to it). Counted as often as it is compared.
  const big = (c: string) => text(`${c.repeat(99)}\n`.repeat(4000));
  const [p, q] = [big("p"), big("q")];
  const many = commit(idOf(A), Array.from({ length: 100 }, (_, i) => [`same/${i}`, p] as [string, Uint8Array]));
  assert.equal((await ask("/o/cost/push/many?after=0", { method: "POST", body: frame(many, p) })).status, 200);
  const m = await open("many");
  const diff = await gh(k, "pr", "diff", m, "-R", "o/cost");
  assert.notEqual(diff.code, 0);
  assert.match(diff.err, /the pull request changes more than 32 MiB of files: what it changes is not worked out here/);
  let parent = idOf(A);
  for (let i = 0; i < 100; i++) {
    const c = commit(parent, [["flip", i % 2 === 0 ? p : q]]);
    assert.equal((await ask(`/o/cost/push/flip?after=${i}`, { method: "POST", body: frame(c, ...(i < 2 ? [i % 2 === 0 ? p : q] : [])) })).status, 200);
    parent = idOf(c);
  }
  const f = await open("flip");
  assert.match(await ok(k, "pr", "diff", f, "-R", "o/cost"), /^diff --git a\/flip b\/flip\n/);
  const patch = await gh(k, "pr", "diff", f, "-R", "o/cost", "--patch");
  assert.notEqual(patch.code, 0);
  assert.match(patch.err, /the pull request's commits change more than 32 MiB of files: their patches are not worked out here/);

  // The rules a file is read by are its own directories' `.gitattributes`, read again for each
  // file, and counted as often (a review of mizchi/newvcs#110: every directory's were read for
  // every file, and not counted). Fifty of 100 kB, each over two files of its own, are 10 MB;
  // one of a megabyte at the top, over forty files, is more than 32 MiB.
  const rules = (head: string) => text(`${head}*.dat -diff\n${"# padding\n".repeat(10_000)}`);
  const spread: [string, Uint8Array][] = [];
  for (let i = 0; i < 50; i++) spread.push([`d${i}/.gitattributes`, rules(`# ${i}\n`)], [`d${i}/f.dat`, text(`f ${i}\n`)]);
  const spreadCommit = commit(idOf(A), spread);
  assert.equal((await ask("/o/cost/push/spread?after=0", { method: "POST", body: frame(spreadCommit, ...spread.map(([, b]) => b)) })).status, 200);
  const sp = await open("spread");
  const spreadFiles = JSON.parse(await ok(k, "pr", "view", sp, "-R", "o/cost", "--json", "files")).files as { path: string; additions: number }[];
  assert.equal(spreadFiles.length, 100);
  assert.deepEqual(spreadFiles.find((f) => f.path === "d0/f.dat"), { path: "d0/f.dat", additions: 0, deletions: 0, changeType: "ADDED" });
  assert.equal(spreadFiles.find((f) => f.path === "d0/.gitattributes")!.additions, 10_002);
  const top = text(`*.dat -diff\n${"# padding\n".repeat(100_000)}`);
  const heavy: [string, Uint8Array][] = [[".gitattributes", top], ...Array.from({ length: 40 }, (_, i) => [`h${i}.dat`, text(`h ${i}\n`)] as [string, Uint8Array])];
  assert.equal((await ask("/o/cost/push/heavy?after=0", { method: "POST", body: frame(commit(idOf(A), heavy), ...heavy.map(([, b]) => b)) })).status, 200);
  const h = await open("heavy");
  const heavyDiff = await gh(k, "pr", "diff", h, "-R", "o/cost");
  assert.notEqual(heavyDiff.code, 0);
  assert.match(heavyDiff.err, /the pull request changes more than 32 MiB of files and of the rules they are read by: what it changes is not worked out here/);
});

/// GraphQL straight to the Worker, as `gh` sends it, timed.
async function direct(key: string, query: string): Promise<{ answer: { data?: any; errors?: { message: string }[] }; ms: number }> {
  const started = performance.now();
  const r = await worker.fetch(new Request("https://server/api/graphql", { method: "POST", headers: { authorization: `token ${key}`, "content-type": "application/json" }, body: JSON.stringify({ query }) }) as never, env as never);
  const answer = (await r.json()) as { data?: any; errors?: { message: string }[] };
  return { answer, ms: performance.now() - started };
}

test("what one GraphQL request asks of issues and pull requests is worked out once, and as far as one request may", { skip }, async () => {
  assert.equal((await ask("/o/many/rule/comm?rule=comm", { method: "POST" })).status, 200);
  const made = await ask(`/o/many/keys/many?may=commenter`, { method: "POST" });
  const k = ((await made.json()) as { key: string }).key;
  const id = nodeId("R", ["o", "many"]);
  for (let i = 0; i < 60; i++) {
    const { answer } = await direct(k, `mutation { createIssue(input: {repositoryId: "${id}", title: "i${i}", body: ""}) { issue { number } } }`);
    assert.equal(answer.errors, undefined, JSON.stringify(answer.errors));
  }
  // A hundred listings in each of 60 issues, all of them the same (the server adversary of the
  // hundred and first round: 10,000 of them took 7 s, and held the repository the while).
  const aliases = Array.from({ length: 100 }, (_, i) => `l${i}: repository { issues(first: 1) { totalCount } }`).join(" ");
  const listings = { n: 0 };
  const kept = Repo.prototype.commList;
  Repo.prototype.commList = function (this: InstanceType<typeof Repo>, ...args: Parameters<typeof kept>) {
    listings.n++;
    return kept.apply(this, args);
  };
  try {
    const wide = await direct(k, `{ repository(owner: "o", name: "many") { issues(first: 100) { nodes { ${aliases} } } } }`);
    assert.equal(wide.answer.errors, undefined);
    assert.equal(wide.answer.data.repository.issues.nodes[59].l99.issues.totalCount, 60);
  } finally {
    Repo.prototype.commList = kept;
  }
  assert.equal(listings.n, 2);

  // Pull requests of one head 3,000 commits ahead, into five bases where it started and once more
  // into the first: each comparison once, and no more than 10,000 commits gone over in all, as one
  // pull request may have (the same round: 20 of 9,900 commits held the repository 23 s).
  const x = text("x\n");
  const A = commit(null, [["f", x]]);
  for (const ref of ["main", "b1", "b2", "b3", "b4"]) assert.equal((await ask(`/o/many/push/${ref}?after=0`, { method: "POST", body: frame(A, x) })).status, 200);
  let parent = idOf(A);
  for (let i = 0; i < 3000; i++) {
    const c = commit(parent, [["n", text(`${i}\n`)]]);
    assert.equal((await ask(`/o/many/push/long?after=${i}`, { method: "POST", body: frame(c, text(`${i}\n`)) })).status, 200);
    parent = idOf(c);
  }
  for (const base of ["main", "b1", "b2", "b3", "b4", "main"]) {
    const { answer } = await direct(k, `mutation { createPullRequest(input: {repositoryId: "${id}", baseRefName: "${base}", headRefName: "long", title: "t", body: ""}) { pullRequest { number } } }`);
    assert.equal(answer.errors, undefined, JSON.stringify(answer.errors));
  }
  // How many commits the repository goes over for a request, counted where it goes over them.
  const walked = { n: 0 };
  const countingOf = async <T,>(run: () => Promise<T>): Promise<T> => {
    const kept = { changes: Repo.prototype.pullChanges, commits: Repo.prototype.pullCommits, ahead: Repo.prototype.ahead };
    Repo.prototype.pullChanges = function (this: InstanceType<typeof Repo>, ...args: Parameters<typeof kept.changes>) {
      const said = kept.changes.apply(this, args);
      walked.n += said.walked;
      return said;
    };
    Repo.prototype.pullCommits = function (this: InstanceType<typeof Repo>, ...args: Parameters<typeof kept.commits>) {
      const said = kept.commits.apply(this, args);
      walked.n += said.walked;
      return said;
    };
    Repo.prototype.ahead = function (this: InstanceType<typeof Repo>, ...args: Parameters<typeof kept.ahead>) {
      const said = kept.ahead.apply(this, args);
      walked.n += said ?? args[2] + 1;
      return said;
    };
    walked.n = 0;
    try {
      return await run();
    } finally {
      Object.assign(Repo.prototype, { pullChanges: kept.changes, pullCommits: kept.commits, ahead: kept.ahead });
    }
  };
  const counting = (query: string) => countingOf(() => direct(k, query));
  const all = await counting(`{ repository(owner: "o", name: "many") { pullRequests(first: 10) { nodes { number baseRefName changedFiles commits(first: 1) { totalCount } } } } }`);
  const nodes = all.answer.data.repository.pullRequests.nodes as { baseRefName: string; changedFiles: number | null; commits: { totalCount: number } | null }[];
  // A comparison is its diff and its commits, 3,000 commits gone over for each: the first takes
  // 6,000 of the request's 10,000, the second's diff 3,000 more, and its commits are stopped at
  // the 1,000 left; past that each is said where it is asked, and the last is the first again.
  assert.deepEqual(
    nodes.map((n) => [n.baseRefName, n.changedFiles, n.commits?.totalCount ?? null]),
    [
      ["main", 1, 3000],
      ["b1", 1, null],
      ["b2", null, null],
      ["b3", null, null],
      ["b4", null, null],
      ["main", 1, 3000],
    ],
  );
  assert.match(all.answer.errors![0]!.message, /this request has gone over 10,000 commits of pull requests, as many as one may: ask for fewer at once/);
  assert.ok(walked.n <= 10_001, `${walked.n} commits gone over in one request`);
  // How many commits a pull request has, and its last, where they are not listed: counted within
  // the same 10,000, once however often it is asked (a review of mizchi/newvcs#110: each alias
  // counted another 3,000).
  const lasts = await counting(`{ repository(owner: "o", name: "many") { pullRequests(first: 10) { nodes { changedFiles a: commits(last: 1) { totalCount } b: commits(last: 1) { totalCount } } } } }`);
  assert.ok(walked.n <= 10_001, `${walked.n} commits gone over in one request`);
  const counted = (lasts.answer.data.repository.pullRequests.nodes as { a: { totalCount: number } | null; b: { totalCount: number } | null }[]).map((n) => [n.a?.totalCount ?? null, n.b?.totalCount ?? null]);
  // The first is listed whole; the second's diff and listing leave nothing to count it with.
  assert.deepEqual(counted.slice(0, 2), [
    [3000, 3000],
    [null, null],
  ]);
  // A pull request read through REST is its diff and how many commits it has: the diff has gone
  // over them, and they are not gone over again (a review of mizchi/newvcs#110: 6,000 for 3,000).
  const first = (nodes as unknown as { number: number }[])[0]!.number;
  const pulled = await countingOf(async () => {
    const said = await worker.fetch(new Request(`https://server/api/v3/repos/o/many/pulls/${first}`, { headers: { authorization: `token ${k}` } }) as never, env as never);
    return (await said.json()) as { commits: number | null; changed_files: number | null };
  });
  assert.deepEqual([pulled.commits, pulled.changed_files], [3000, 1]);
  assert.ok(walked.n <= 3_001, `${walked.n} commits gone over for one pull request`);

  // A listing asked again after a write in the same request is what is there after it (a review
  // of mizchi/newvcs#110: the second count was the first).
  const twice = await direct(
    k,
    `mutation { a: createIssue(input: {repositoryId: "${id}", title: "a", body: ""}) { issue { repository { issues(first: 1) { totalCount } } } } b: createIssue(input: {repositoryId: "${id}", title: "b", body: ""}) { issue { repository { issues(first: 1) { totalCount } } } } }`,
  );
  assert.equal(twice.answer.errors, undefined, JSON.stringify(twice.answer.errors));
  assert.deepEqual([twice.answer.data.a.issue.repository.issues.totalCount, twice.answer.data.b.issue.repository.issues.totalCount], [61, 62]);
});

test("what the viewer may do to an issue and a comment is what the server lets its key do", { skip }, async () => {
  // Hundred and first round: every key was told it could update and minimize anything, a reader's
  // too. Issue 1 is bob's (a commenter's key), and its first comment alice's (a writer's).
  const made = await ask(`/o/r/keys/dave?may=commenter`, { method: "POST" });
  const dave = ((await made.json()) as { key: string }).key;
  const query = `{ repository(owner: "o", name: "r") { issue(number: 1) { viewerCanUpdate viewerDidAuthor comments(first: 1) { nodes { viewerCanUpdate viewerCanMinimize viewerDidAuthor } } } } }`;
  const flags = async (key: string) => {
    const { answer } = await direct(key, query);
    assert.equal(answer.errors, undefined, JSON.stringify(answer.errors));
    const issue = answer.data.repository.issue;
    const comment = issue.comments.nodes[0];
    return [issue.viewerCanUpdate, issue.viewerDidAuthor, comment.viewerCanUpdate, comment.viewerCanMinimize, comment.viewerDidAuthor];
  };
  assert.deepEqual(await flags(keys.carol!), [false, false, false, false, false]);
  assert.deepEqual(await flags(keys.bob!), [true, true, false, true, false]);
  assert.deepEqual(await flags(dave), [false, false, false, true, false]);
  assert.deepEqual(await flags(keys.alice!), [true, false, true, true, true]);
});

test("a key that opens nothing in a repository is not told whether it is there", { skip }, async () => {
  // Hundred and first round: "this key opens nothing in o/x" was said only of a repository that
  // was there, and "Could not resolve" of one that was not.
  assert.equal((await ask(`/o/hidden1/keys/someone?may=read`, { method: "POST" })).status, 200);
  const said = async (name: string) => {
    const { answer } = await direct(keys.bob!, `{ repository(owner: "o", name: "${name}") { name } }`);
    const rest = await worker.fetch(new Request(`https://server/api/v3/repos/o/${name}/issues`, { headers: { authorization: `token ${keys.bob!}` } }) as never, env as never);
    return [answer.errors?.map((e) => e.message.replaceAll(name, "NAME")), rest.status, (await rest.text()).replaceAll(name, "NAME")];
  };
  assert.deepEqual(await said("hidden1"), await said("absent1"));
});

test("a page asked of a REST listing that is not a whole number is refused, and one far past the end is empty", { skip }, async () => {
  // Hundred and first round: `per_page=1.5` and `page=1e300` were a 500 from the database.
  const rest = (path: string) => worker.fetch(new Request(`https://server/api/v3/repos/o/r/${path}`, { headers: { authorization: `token ${keys.carol!}` } }) as never, env as never);
  for (const asked of ["per_page=1.5", "per_page=-1", "per_page=x", "page=0.5", "page=1e300", "page=-3"]) {
    for (const path of ["issues", "pulls"]) {
      const r = await rest(`${path}?state=all&${asked}`);
      assert.equal(r.status, 422, `${path}?${asked}: ${await r.clone().text()}`);
      assert.match(((await r.json()) as { message: string }).message, /whole number/);
    }
  }
  for (const path of ["issues", "pulls"]) {
    const far = await rest(`${path}?state=all&page=99999999999999999`);
    assert.equal(far.status, 200, await far.clone().text());
    assert.deepEqual(await far.json(), []);
  }
});

test("a page of a connection says where it is, as GitHub says it, and `first` with `last` is refused", { skip }, async () => {
  // Hundred and first round: `last` pages said there was a next page and no previous one, the start
  // cursor was never said, and `first` with `last` answered as if `last` were not there.
  assert.equal((await ask("/o/pages/rule/comm?rule=comm", { method: "POST" })).status, 200);
  const made = await ask(`/o/pages/keys/pager?may=commenter`, { method: "POST" });
  const k = ((await made.json()) as { key: string }).key;
  for (let i = 0; i < 5; i++) {
    const r = await worker.fetch(new Request("https://server/api/v3/repos/o/pages/issues", { method: "POST", headers: { authorization: `token ${k}`, "content-type": "application/json" }, body: JSON.stringify({ title: `i${i}` }) }) as never, env as never);
    assert.equal(r.status, 201, await r.text());
  }
  const page = async (args: string, on = "issues") => {
    const { answer } = await direct(k, `{ repository(owner: "o", name: "pages") { ${on}(${args}) { nodes { number } pageInfo { startCursor endCursor hasNextPage hasPreviousPage } } } }`);
    if (answer.errors) return answer.errors.map((e) => e.message);
    const c = answer.data.repository[on];
    return { numbers: c.nodes.map((n: { number: number }) => n.number), ...c.pageInfo };
  };
  const all = ((await page("first: 100, states: [OPEN, CLOSED]")) as { numbers: number[] }).numbers;
  assert.ok(all.length >= 4, `${all}`);
  const at = (i: number) => String(all.at(i));
  assert.deepEqual(await page("last: 2, states: [OPEN, CLOSED]"), { numbers: all.slice(-2), startCursor: at(-2), endCursor: at(-1), hasNextPage: false, hasPreviousPage: true });
  assert.deepEqual(await page(`first: 2, after: "${all[0]}", states: [OPEN, CLOSED]`), { numbers: all.slice(1, 3), startCursor: at(1), endCursor: at(2), hasNextPage: true, hasPreviousPage: true });
  assert.deepEqual(await page(`first: 100, states: [OPEN, CLOSED]`), { numbers: all, startCursor: at(0), endCursor: at(-1), hasNextPage: false, hasPreviousPage: false });
  assert.deepEqual(await page(`last: 1, after: "${all[0]}", states: [OPEN, CLOSED]`), { numbers: all.slice(-1), startCursor: at(-1), endCursor: at(-1), hasNextPage: false, hasPreviousPage: true });
  assert.deepEqual(await page("first: 3, last: 1"), ["Passing both `first` and `last` to paginate the `issues` connection is not supported."]);
  const comments = await direct(k, `{ repository(owner: "o", name: "pages") { issue(number: 1) { comments(first: 1, last: 1) { totalCount } } } }`);
  assert.deepEqual(comments.answer.errors?.map((e) => e.message), ["Passing both `first` and `last` to paginate the `comments` connection is not supported."]);
});

test("a GraphQL request over the bound is told the bound, and a key asked of a kind there is not is told what it asked", { skip }, async () => {
  // Hundred and first round: "Problems parsing JSON" for a body over the bound, and `?may=` without
  // the value that was sent.
  const big = JSON.stringify({ query: `{ viewer { login } }`, variables: { x: "x".repeat(5 << 20) } });
  for (const length of [true, false]) {
    const body = length ? big : new ReadableStream({ start: (c) => (c.enqueue(new TextEncoder().encode(big)), c.close()) });
    const r = await worker.fetch(new Request("https://server/api/graphql", { method: "POST", headers: { authorization: `token ${keys.carol!}`, "content-type": "application/json" }, body, duplex: "half" } as RequestInit) as never, env as never);
    assert.equal(r.status, 413, await r.clone().text());
    assert.match(((await r.json()) as { message: string }).message, /1,048,576 bytes at most|at most/);
  }
  const wrong = await ask(`/o/r/keys/eve?may=owner`, { method: "POST" });
  assert.equal(wrong.status, 400);
  assert.match(((await wrong.json()) as { error: string }).error, /\?may=owner/);
});

test("a file's mode is shown as Git shows it, and a submodule at the all-zero id has no `index` line", { skip }, async () => {
  // Hundred and first round (the oracle tester): a tree Git wrote with mode 100664, as old
  // histories have, was shown as 100664, and a change of 100644 to 100664 alone as a change of
  // mode, where Git reads every regular file's mode as 100644 or 100755 (`canon_mode`) and shows
  // nothing; and a submodule at the all-zero id had `index 0000000..0000000`, which Git omits.
  assert.equal((await ask("/o/modes/rule/comm?rule=comm", { method: "POST" })).status, 200);
  const a = text("a\n");
  const base = commit(null, [["a", a]]);
  assert.equal((await ask("/o/modes/push/main?after=0", { method: "POST", body: frame(base, a) })).status, 200);
  const m = text("b\n");
  const rest = text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nmodes\n");
  const head = encode({
    parents: [idOf(base)],
    rest,
    changes: [
      { path: text("a"), entry: { mode: 0o100664, id: blobIdOf(a) } },
      { path: text("m"), entry: { mode: 0o100664, id: blobIdOf(m) } },
      { path: text("s"), entry: { mode: 0o160000, id: new Uint8Array(32) } },
    ],
  });
  assert.equal((await ask("/o/modes/push/topic?after=0", { method: "POST", body: frame(head, m) })).status, 200);
  const made = await ask(`/o/modes/keys/moe?may=write`, { method: "POST" });
  const moe = ((await made.json()) as { key: string }).key;
  const n = (await ok(moe, "pr", "create", "-R", "o/modes", "--head", "topic", "--base", "main", "-t", "modes", "-b", "")).trim().split("/").pop()!;
  // As `git diff main...topic` and `git format-patch` print them for the same trees.
  const expected = [
    "diff --git a/m b/m",
    "new file mode 100644",
    "index 0000000..6178079",
    "--- /dev/null",
    "+++ b/m",
    "@@ -0,0 +1 @@",
    "+b",
    "diff --git a/s b/s",
    "new file mode 160000",
    "--- /dev/null",
    "+++ b/s",
    "@@ -0,0 +1 @@",
    "+Subproject commit 0000000000000000000000000000000000000000",
    "",
  ].join("\n");
  assert.equal(await ok(moe, "pr", "diff", n, "-R", "o/modes", "--color", "never"), expected);
  const patch = await ok(moe, "pr", "diff", n, "-R", "o/modes", "--patch");
  assert.match(patch, / m \| 1 \+\n s \| 1 \+\n 2 files changed, 2 insertions\(\+\)\n create mode 100644 m\n create mode 160000 s\n/);
  assert.ok(patch.endsWith(expected + "-- \n2.0.0\n\n") || patch.includes(expected), patch);
  const files = JSON.parse(await ok(moe, "api", `repos/o/modes/pulls/${n}/files`));
  assert.deepEqual(files.map((f: { filename: string }) => f.filename), ["m", "s"]);
  const viewed = JSON.parse(await ok(moe, "pr", "view", n, "-R", "o/modes", "--json", "changedFiles,additions"));
  assert.deepEqual([viewed.changedFiles, viewed.additions], [2, 2]);
});

test("an author's date Git will not write a patch for is refused in words, and one gh cannot read is null", { skip }, async () => {
  // Hundred and first round (the oracle tester): `59 -2359` is before 1970 where it was made, and
  // Git's format-patch dies on it, where a patch was written; a date past the year 275,760 was
  // said to be "no author Git can read", and its author was lost; and a date in the year 10,000
  // was `+010000-…`, which gh cannot parse, and no commit of the pull request was shown.
  assert.equal((await ask("/o/dates/rule/comm?rule=comm", { method: "POST" })).status, 200);
  const a = text("a\n");
  const base = commit(null, [["a", a]]);
  assert.equal((await ask("/o/dates/push/main?after=0", { method: "POST", body: frame(base, a) })).status, 200);
  const made = await ask(`/o/dates/keys/dot?may=write`, { method: "POST" });
  const dot = ((await made.json()) as { key: string }).key;
  const pull = async (ref: string, date: string) => {
    const b = text(`${ref}\n`);
    const head = encode({ parents: [idOf(base)], rest: text(`author t <t@example.com> ${date}\ncommitter t <t@example.com> 1 +0000\n\nm\n`), changes: [{ path: text("a"), entry: { mode: 0o100644, id: blobIdOf(b) } }] });
    assert.equal((await ask(`/o/dates/push/${ref}?after=0`, { method: "POST", body: frame(head, b) })).status, 200);
    return (await ok(dot, "pr", "create", "-R", "o/dates", "--head", ref, "--base", "main", "-t", ref, "-b", "")).trim().split("/").pop()!;
  };
  const before = await pull("before", "59 -2359");
  const refused = await gh(dot, "pr", "diff", before, "-R", "o/dates", "--patch");
  assert.notEqual(refused.code, 0);
  assert.match(refused.err, /before 1970 where it was made \(`59 -2359`\): Git's format-patch will not write it/);
  const far = await pull("far", "8640000000001 +0000");
  const farPatch = await gh(dot, "pr", "diff", far, "-R", "o/dates", "--patch");
  assert.notEqual(farPatch.code, 0);
  assert.match(farPatch.err, /past the year 275,760/);
  assert.doesNotMatch(farPatch.err, /no author Git can read/);
  // The last second there is, in a zone east of Greenwich: past it where it was made (a review of
  // mizchi/newvcs#110: its date was `undefined, NaN undefined NaN`).
  const edge = await pull("edge", "8640000000000 +0100");
  const edgePatch = await gh(dot, "pr", "diff", edge, "-R", "o/dates", "--patch");
  assert.notEqual(edgePatch.code, 0);
  assert.match(edgePatch.err, /past the year 275,760 \(`8640000000000 \+0100`\)/);
  const listed = JSON.parse(await ok(dot, "api", `repos/o/dates/pulls/${far}/commits`));
  assert.deepEqual(listed[0].commit.author, { name: "t", email: "t@example.com", date: null });
  const late = await pull("late", "253402300800 +0000");
  // gh reads a date that is not there as no date, and shows the commit.
  const shown = JSON.parse(await ok(dot, "pr", "view", late, "-R", "o/dates", "--json", "commits"));
  assert.equal(shown.commits.length, 1);
  const iso = await graphql(dot, `{ repository(owner: "o", name: "dates") { pullRequest(number: ${late}) { commits(first: 1) { nodes { commit { authoredDate committedDate } } } } } }`);
  assert.deepEqual(iso.data.repository.pullRequest.commits.nodes[0].commit, { authoredDate: null, committedDate: "1970-01-01T00:00:01Z" });
  assert.match(await ok(dot, "pr", "diff", late, "-R", "o/dates", "--patch"), /\nDate: Sat, 1 Jan 10000 00:00:00 \+0000\n/);
});

test("the directories a pull request's rules are found in are read as far as one answer may", { skip }, async () => {
  // A review of mizchi/newvcs#110: the trees that hold the rules of a diff, where a directory was
  // set whole, were read however large they were. Three of 6 MB each, with a file below each that
  // the pull request changes, are 18 MB of trees for one answer.
  assert.equal((await ask("/o/wide/rule/comm?rule=comm", { method: "POST" })).status, 200);
  const x = text("x\n");
  const rules = text("f -diff\n");
  const A = commit(null, [
    ["top", x],
    ["rules", rules],
  ]);
  const first = await ask("/o/wide/push/main?after=0", { method: "POST", body: frame(A, x, rules) });
  assert.equal(first.status, 200, await first.clone().text());
  const made = await ask(`/o/wide/keys/wide?may=commenter`, { method: "POST" });
  const k = ((await made.json()) as { key: string }).key;
  const sub = treeBytes([["f", 0o100644, blobIdOf(x)]]);
  const subId = blake3(Uint8Array.from([2, ...sub]));
  const wide = (n: number) => {
    const entries: [string, number, Uint8Array][] = [
      [".gitattributes", 0o100644, blobIdOf(rules)],
      ["sub", 0o40000, subId],
    ];
    for (let i = 0; i < 27_000; i++) entries.push([`${String(n)}${"n".repeat(190)}${String(i).padStart(6, "0")}`, 0o100644, blobIdOf(x)]);
    const bytes = treeBytes(entries);
    return { bytes, id: blake3(Uint8Array.from([2, ...bytes])) };
  };
  const dirs = [wide(1), wide(2), wide(3)];
  assert.ok(dirs[0]!.bytes.length > 6_000_000);
  assert.equal((await ask("/o/wide/adopt/trees", { method: "POST", body: frame(sub) })).status, 200);
  for (const d of dirs) assert.equal((await ask("/o/wide/adopt/trees", { method: "POST", body: frame(d.bytes) })).status, 200);
  const rest = text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nm\n");
  const set = encode({ parents: [idOf(A)], rest, changes: dirs.map((d, i) => ({ path: text(`w${i}`), entry: { mode: 0o40000, id: d.id } })) } satisfies Commit);
  assert.equal((await ask("/o/wide/push/main?after=1", { method: "POST", body: frame(set) })).status, 200);
  const y = text("y\n");
  const pull = async (ref: string, n: number) => {
    const head = encode({ parents: [idOf(set)], rest, changes: Array.from({ length: n }, (_, i) => ({ path: text(`w${i}/sub/f`), entry: { mode: 0o100644, id: blobIdOf(y) } })) } satisfies Commit);
    assert.equal((await ask(`/o/wide/push/${ref}?after=0`, { method: "POST", body: frame(head, y) })).status, 200);
    return (await ok(k, "pr", "create", "-R", "o/wide", "--head", ref, "--base", "main", "-t", ref, "-b", "")).trim().split("/").pop()!;
  };
  // One is read, and its rules apply.
  const one = await pull("one", 1);
  assert.match(await ok(k, "pr", "diff", one, "-R", "o/wide"), /Binary files a\/w0\/sub\/f and b\/w0\/sub\/f differ/);
  // Three are past what one answer may read.
  const three = await pull("three", 3);
  const said = await gh(k, "pr", "diff", three, "-R", "o/wide");
  assert.notEqual(said.code, 0);
  assert.match(said.err, /the pull request changes files in directories of more than 16 MiB: what it changes is not worked out here/);
});

test("the rules of a deep path are looked up once a directory, not once a directory for each below it", { skip }, async () => {
  // A review of mizchi/newvcs#110: each directory's `.gitattributes` on the way to a file 400
  // levels down looked up every directory above it again, 80,000 lookups for one file.
  const kept = storage();
  const asked = { on: false, n: 0 };
  const exec = kept.sql.exec.bind(kept.sql);
  kept.sql.exec = <T>(query: string, ...args: unknown[]) => {
    if (asked.on && /FROM (path_index|tree_entries)/.test(query)) asked.n++;
    return exec<T>(query, ...args);
  };
  objects.set("o/deep", stub(new Repo({ storage: kept } as never, {} as never)));
  const tracked = Repo.prototype.pullAttributes;
  Repo.prototype.pullAttributes = function (this: InstanceType<typeof Repo>, ...args: Parameters<typeof tracked>) {
    asked.on = true;
    try {
      return tracked.apply(this, args);
    } finally {
      asked.on = false;
    }
  };
  try {
    assert.equal((await ask("/o/deep/rule/comm?rule=comm", { method: "POST" })).status, 200);
    const path = `${"d/".repeat(400)}f`;
    const [a, b] = [text("a\n"), text("b\n")];
    const base = commit(null, [[path, a]]);
    assert.equal((await ask("/o/deep/push/main?after=0", { method: "POST", body: frame(base, a) })).status, 200);
    assert.equal((await ask("/o/deep/push/topic?after=0", { method: "POST", body: frame(commit(idOf(base), [[path, b]]), b) })).status, 200);
    const made = await ask(`/o/deep/keys/deep?may=write`, { method: "POST" });
    const k = ((await made.json()) as { key: string }).key;
    const n = (await ok(k, "pr", "create", "-R", "o/deep", "--head", "topic", "--base", "main", "-t", "deep", "-b", "")).trim().split("/").pop()!;
    assert.match(await ok(k, "pr", "diff", n, "-R", "o/deep", "--color", "never"), /-a\n\+b\n/);
    assert.ok(asked.n > 0 && asked.n <= 4 * 401, `${asked.n} lookups for 401 directories`);
  } finally {
    Repo.prototype.pullAttributes = tracked;
  }
});

test("a connection asked for its nodes with no page size gives a page of 100, as its nodes are counted", { skip }, async () => {
  // A review of mizchi/newvcs#110: such a connection was counted as 100 nodes before the query
  // ran, and gave every one it had when it ran.
  assert.equal((await ask("/o/paged/rule/comm?rule=comm", { method: "POST" })).status, 200);
  const made = await ask(`/o/paged/keys/paged?may=commenter`, { method: "POST" });
  const k = ((await made.json()) as { key: string }).key;
  const opened = await direct(k, `mutation { createIssue(input: {repositoryId: "${nodeId("R", ["o", "paged"])}", title: "t", body: ""}) { issue { id } } }`);
  const id = opened.answer.data.createIssue.issue.id as string;
  const comments = Array.from({ length: 150 }, (_, i) => `c${i}: addComment(input: {subjectId: "${id}", body: "${i}"}) { clientMutationId }`).join(" ");
  assert.equal((await direct(k, `mutation { ${comments} }`)).answer.errors, undefined);
  const page = await direct(k, `{ repository(owner: "o", name: "paged") { issue(number: 1) { comments { totalCount pageInfo { hasNextPage endCursor } nodes { body } } } } }`);
  assert.equal(page.answer.errors, undefined, JSON.stringify(page.answer.errors));
  const got = page.answer.data.repository.issue.comments;
  assert.equal(got.totalCount, 150);
  assert.equal(got.nodes.length, 100);
  assert.equal(got.pageInfo.hasNextPage, true);
  const rest = await direct(k, `{ repository(owner: "o", name: "paged") { issue(number: 1) { comments(after: "${got.pageInfo.endCursor}") { nodes { body } } } } }`);
  assert.equal(rest.answer.data.repository.issue.comments.nodes.length, 50);

  // The repository's labels are read once for a request, however many times they are asked for
  // (the same review: a hundred aliases of them read the whole list a hundred times).
  const kept = Repo.prototype.commLabels;
  let reads = 0;
  Repo.prototype.commLabels = function (this: InstanceType<typeof Repo>, ...args: Parameters<typeof kept>) {
    reads++;
    return kept.apply(this, args);
  };
  try {
    const aliased = Array.from({ length: 50 }, (_, i) => `l${i}: labels { totalCount nodes { name } }`).join(" ");
    const labels = await direct(k, `{ repository(owner: "o", name: "paged") { ${aliased} } }`);
    assert.equal(labels.answer.errors, undefined, JSON.stringify(labels.answer.errors));
  } finally {
    Repo.prototype.commLabels = kept;
  }
  assert.equal(reads, 1);

  // Issues, pull requests and a search asked for their nodes with neither give the same page of
  // 100 (a review of mizchi/newvcs#110: they gave none), and only how many there are where that is
  // all that is asked.
  const more = Array.from({ length: 120 }, (_, i) => `i${i}: createIssue(input: {repositoryId: "${nodeId("R", ["o", "paged"])}", title: "${i}", body: ""}) { clientMutationId }`).join(" ");
  assert.equal((await direct(k, `mutation { ${more} }`)).answer.errors, undefined);
  const lists = await direct(
    k,
    `{ repository(owner: "o", name: "paged") { issues { totalCount pageInfo { hasNextPage } nodes { number } } pullRequests { nodes { number } } counted: issues { totalCount } } search(type: ISSUE, query: "repo:o/paged is:issue") { issueCount edges { node { ... on Issue { number } } } } }`,
  );
  assert.equal(lists.answer.errors, undefined, JSON.stringify(lists.answer.errors));
  const listed = lists.answer.data.repository;
  assert.deepEqual([listed.issues.totalCount, listed.issues.nodes.length, listed.issues.pageInfo.hasNextPage, listed.pullRequests.nodes.length, listed.counted.totalCount], [121, 100, true, 0, 121]);
  assert.deepEqual([lists.answer.data.search.issueCount, lists.answer.data.search.edges.length], [121, 100]);
});
