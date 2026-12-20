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
  for (const [k, v] of [["user.name", "t"], ["user.email", "t@example.com"], ["core.autocrlf", "false"]]) execFileSync("git", ["-C", gitDir, "config", k, v]);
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
  for (const [k, v] of [["user.name", "t"], ["user.email", "t@example.com"], ["core.autocrlf", "false"], ["commit.gpgsign", "false"]]) execFileSync("git", ["-C", gitDir, "config", k, v]);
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

  const git = (...args: string[]) => execFileSync("git", ["-C", gitDir, "-c", "core.quotePath=true", "-c", "diff.renames=false", ...args], { encoding: "utf8" });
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
