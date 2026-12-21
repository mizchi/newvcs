// Issues and pull requests on a ref of their own (`docs/comm.md`): a ref under the rule `comm`
// takes only new files under `issues/<id>/` and `pulls/<id>/`, each a header and a body, numbers
// what opens an issue or a pull request as it lands, keeps who landed each file, and answers a
// listing folded from what landed. Run through the Worker, as a client asks it.
import assert from "node:assert/strict";
import { test } from "node:test";
import { blobIdOf, encode, hex, idOf, type Commit } from "../src/commit.ts";
import { bucket, registerWorkerd, storage, stub } from "./durable.ts";
import { commFile } from "../src/comm.ts";

registerWorkerd();
const { Repo } = await import("../src/repo.ts");
const worker = (await import("../src/index.ts")).default;

const ADMIN = "a-key-of-the-tests-own-not-a-secret";

function server() {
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
  return { ask, env };
}

const text = (s: string) => new TextEncoder().encode(s);
const u32 = (n: number) => new Uint8Array(new Uint32Array([n]).buffer);
const cat = (...parts: Uint8Array[]) => {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
};
const frame = (...parts: Uint8Array[]) => cat(...parts.flatMap((p) => [u32(p.length), p]));
const said = (message: string) => text(`author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\n${message}\n`);
type Change = [string, Uint8Array | null, number?];
const commit = (parent: Uint8Array | null, changes: Change[], message = "m") =>
  encode({
    parents: parent ? [parent] : [],
    rest: said(message),
    changes: changes.map(([path, bytes, mode]) => ({ path: text(path), entry: bytes === null ? null : { mode: mode ?? 0o100644, id: blobIdOf(bytes) } })),
  } satisfies Commit);

type Json = Record<string, any>;
const body = async (r: Response) => (await r.json()) as Json;

/// A ULID-shaped name, distinct for each call: 26 characters of Crockford base 32.
let made = 0;
const ALPHABET = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
function ulid(): string {
  let n = ++made;
  let out = "";
  for (let i = 0; i < 25; i++) {
    out = ALPHABET[n % 32] + out;
    n = Math.floor(n / 32);
  }
  return `0${out}`;
}
const file = (headers: Record<string, string>, text_ = "") => text(`${Object.entries(headers).map(([k, v]) => `${k}: ${v}`).join("\n")}\n\n${text_}`);

/// A repository whose `comm` is under the rule, `main` has a commit, and a key of each kind.
async function repository() {
  const { ask, env } = server();
  const keyOf = async (label: string, may: string) => {
    const made = await ask(`/o/r/keys/${label}?may=${may}`, { method: "POST" });
    assert.equal(made.status, 200, await made.clone().text());
    return (await body(made)).key as string;
  };
  const writer = await keyOf("alice", "write");
  const commenter = await keyOf("bob", "commenter");
  const reader = await keyOf("carol", "read");
  const a = text("a\n");
  const base = commit(null, [["a", a]], "base");
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(base, a), key: writer })).status, 200);
  const ruled = await ask("/o/r/rule/comm?rule=comm", { method: "POST" });
  assert.equal(ruled.status, 200, await ruled.clone().text());
  assert.deepEqual(await body(ruled), { ref: "comm", rule: "comm" });
  // The ref's tip as a pusher last saw it, and its position.
  let tip: Uint8Array | null = null;
  let seq = 0;
  /// Push one commit of these files on the tip this test last saw (or on `on`).
  const push = async (files: [string, Uint8Array | null, number?][], key = commenter, on: { parent: Uint8Array | null; after: number } = { parent: tip, after: seq }) => {
    const c = commit(on.parent, files);
    const contents = files.flatMap(([, bytes]) => (bytes ? [bytes] : []));
    const r = await ask(`/o/r/push/comm?after=${on.after}`, { method: "POST", body: frame(c, ...contents), key });
    if (r.status === 200) {
      const answer = await body(r.clone());
      tip = new Uint8Array((answer.commit as string).match(/../g)!.map((b) => parseInt(b, 16)));
      seq = answer.seq;
    }
    return r;
  };
  const issue = (title: string, text_ = "") => file({ kind: "open", title }, text_);
  return { ask, env, writer, commenter, reader, push, issue, base, at: () => ({ parent: tip, after: seq }) };
}

const refused = async (r: Response, status: number, words: RegExp) => {
  const answer = await body(r);
  assert.equal(r.status, status, JSON.stringify(answer));
  assert.match(answer.error, words);
  return answer;
};

test("an issue opened on comm is numbered as it lands, and the answer says the number", async () => {
  const t = await repository();
  const id = ulid();
  const r = await t.push([[`issues/${id}/open.md`, t.issue("first", "it breaks")]]);
  assert.equal(r.status, 200, await r.clone().text());
  assert.deepEqual((await body(r)).numbers, { [`issues/${id}/open.md`]: 1 });
  // Issues and pull requests are counted together, in the order they land, and within one
  // commit in the order of their paths.
  const [p, q] = [ulid(), ulid()];
  const both = await t.push([
    [`pulls/${p}/open.md`, file({ kind: "open", title: "a change", head: "main", base: "main" })],
    [`issues/${q}/open.md`, t.issue("second")],
  ]);
  assert.equal(both.status, 200, await both.clone().text());
  assert.deepEqual((await body(both)).numbers, { [`issues/${q}/open.md`]: 2, [`pulls/${p}/open.md`]: 3 });
});

test("two writers commenting on one issue from the same tip both land", async () => {
  const t = await repository();
  const id = ulid();
  assert.equal((await t.push([[`issues/${id}/open.md`, t.issue("x")]])).status, 200);
  const on = t.at();
  const one = await t.push([[`issues/${id}/${ulid()}.md`, file({ kind: "comment" }, "one")]], t.commenter, on);
  const two = await t.push([[`issues/${id}/${ulid()}.md`, file({ kind: "comment" }, "two")]], t.writer, on);
  assert.equal(one.status, 200, await one.clone().text());
  assert.equal(two.status, 200, await two.clone().text());
  assert.equal((await body(two)).status, "rebased");
});

test("a push to comm that is not a new file of an issue or a pull request is refused, and nothing of it is kept", async () => {
  const t = await repository();
  const id = ulid();
  const open = t.issue("x");
  assert.equal((await t.push([[`issues/${id}/open.md`, open]])).status, 200);
  const on = t.at();
  const cases: [string, Change[], RegExp][] = [
    ["code", [["src/a.rs", text("fn main() {}\n")]], /issues\/<id>\/|pulls\/<id>\//],
    ["a name that is not an id", [["issues/42/open.md", t.issue("y")]], /issues\/<id>\//],
    ["an event that is not .md", [[`issues/${id}/${ulid()}.txt`, file({ kind: "comment" })]], /issues\/<id>\//],
    ["a change to a file that is there", [[`issues/${id}/open.md`, t.issue("rewritten")]], /only adds|is there already/],
    ["a removal", [[`issues/${id}/open.md`, null]], /removes nothing|only adds/],
    ["a link", [[`issues/${id}/${ulid()}.md`, text("open.md"), 0o120000]], /plain file/],
    ["an executable", [[`issues/${id}/${ulid()}.md`, file({ kind: "comment" }), 0o100755]], /plain file/],
    ["an event of no issue", [[`issues/${ulid()}/${ulid()}.md`, file({ kind: "comment" })]], /open\.md/],
    ["an open that is not open.md", [[`issues/${id}/${ulid()}.md`, t.issue("again")]], /`open`.*open\.md/],
    ["an open.md of another kind", [[`issues/${ulid()}/open.md`, file({ kind: "comment" })]], /open\.md.*`open`/],
    ["a merge from a client", [[`issues/${id}/${ulid()}.md`, file({ kind: "merge", commit: "0".repeat(64) })]], /server/],
    ["no kind", [[`issues/${id}/${ulid()}.md`, text("just text\n")]], /kind/],
    ["an open with no title", [[`issues/${ulid()}/open.md`, file({ kind: "open" })]], /title/],
    ["a header said twice", [[`issues/${id}/${ulid()}.md`, text("kind: comment\nkind: comment\n\nx")]], /twice/],
    ["a NUL in a header", [[`issues/${id}/${ulid()}.md`, text("kind: comment\nreply-to: a\0b\n\nx")]], /NUL|UTF-8/],
    ["a header that is not UTF-8", [[`issues/${id}/${ulid()}.md`, cat(text("kind: comment\nx: "), new Uint8Array([0xff]), text("\n\nx"))]], /UTF-8/],
    ["a file over 64 KiB", [[`issues/${id}/${ulid()}.md`, file({ kind: "comment" }, "x".repeat(64 << 10))]], /64 KiB/],
    ["a pull of a ref that is not here", [[`pulls/${ulid()}/open.md`, file({ kind: "open", title: "p", head: "nowhere", base: "main" })]], /`nowhere`/],
    ["a pull with no base", [[`pulls/${ulid()}/open.md`, file({ kind: "open", title: "p", head: "main" })]], /base/],
    ["a review on an issue", [[`issues/${id}/${ulid()}.md`, file({ kind: "review", verdict: "approve", commit: "0".repeat(64) })]], /review/],
    ["an edit of nothing", [[`issues/${id}/${ulid()}.md`, file({ kind: "edit" })]], /`of`/],
  ];
  for (const [what, changes, words] of cases) {
    const r = await t.push(changes, t.writer, on);
    const answer = await refused(r, 400, words).catch((e) => assert.fail(`${what}: ${e.message}`));
    assert.equal(answer.rule, "comm", what);
  }
  // The same path twice in one push, in two commits.
  const path = `issues/${id}/${ulid()}.md`;
  const first = commit(on.parent, [[path, file({ kind: "comment" }, "1")]]);
  const second = commit(idOf(first), [[path, file({ kind: "comment" }, "2")]]);
  const twice = await t.ask(`/o/r/push/comm?after=${on.after}&commits=2`, { method: "POST", body: frame(first, second, file({ kind: "comment" }, "1"), file({ kind: "comment" }, "2")), key: t.writer });
  await refused(twice, 400, /only adds|is there already|twice/);
  // None of them moved the ref.
  const head = await body(await t.ask("/o/r/refs/comm"));
  assert.equal(head.seq, on.after);
});

test("a commenter's key writes comm and nothing else, and a reader's writes nothing", async () => {
  const t = await repository();
  const a = text("b\n");
  const code = commit(idOf(t.base), [["b", a]]);
  await refused(await t.ask("/o/r/push/main?after=1", { method: "POST", body: frame(code, a), key: t.commenter }), 403, /commenter/);
  const id = ulid();
  await refused(await t.push([[`issues/${id}/open.md`, t.issue("x")]], t.reader), 403, /may read/);
  assert.equal((await t.push([[`issues/${id}/open.md`, t.issue("x")]], t.commenter)).status, 200);
  // It reads, as any key of the repository does.
  assert.equal((await t.ask("/o/r/refs/main", { key: t.commenter })).status, 200);
  // A ref that is not under the rule is not one it writes, whatever its name.
  await refused(await t.ask("/o/r/push/other?after=0", { method: "POST", body: frame(commit(null, [[`issues/${id}/open.md`, t.issue("x")]]), t.issue("x")), key: t.commenter }), 403, /commenter/);
});

test("a push sent again gets the numbers it got", async () => {
  const t = await repository();
  const id = ulid();
  const open = t.issue("x");
  const c = commit(null, [[`issues/${id}/open.md`, open]]);
  const first = await t.ask("/o/r/push/comm?after=0", { method: "POST", body: frame(c, open), key: t.commenter });
  assert.equal(first.status, 200, await first.clone().text());
  const again = await t.ask("/o/r/push/comm?after=0", { method: "POST", body: frame(c, open), key: t.commenter });
  assert.equal(again.status, 200, await again.clone().text());
  assert.deepEqual((await body(again)).numbers, { [`issues/${id}/open.md`]: 1 });
});

test("the rule comm is put on a ref with no commit, and not on one that holds code", async () => {
  const t = await repository();
  await refused(await t.ask("/o/r/rule/main?rule=comm", { method: "POST" }), 409, /comm/);
  // Nor started on another ref's commit: what it holds would be code.
  assert.equal((await t.ask("/o/r/rule/talk?rule=comm", { method: "POST" })).status, 200);
  const id = ulid();
  const open = t.issue("x");
  const on = commit(idOf(t.base), [[`issues/${id}/open.md`, open]]);
  await refused(await t.ask("/o/r/push/talk?after=0", { method: "POST", body: frame(on, open), key: t.writer }), 400, /starts from nothing/);
  // A pin of a candidate for it is refused: only pushes of its files move it.
  assert.equal((await t.ask(`/o/r/policy/${"ab".repeat(32)}`, { method: "POST" })).status, 200);
  assert.equal((await t.push([[`issues/${id}/open.md`, open]])).status, 200);
  const tip = (await body(await t.ask("/o/r/refs/comm"))).tip;
  await refused(await t.ask(`/o/r/pin/comm?from=main&commit=${hex(idOf(t.base))}&expect=${tip}&policy=${"ab".repeat(32)}`, { method: "POST" }), 409, /comm/);
});

test("a push checked before the ref was put under the rule does not land on it", async () => {
  const { env } = server();
  const repo = env.REPO.get("o/r") as any;
  assert.equal(await repo.setRule("comm", "comm"), true);
  const id = ulid();
  const open = text("kind: open\ntitle: x\n\n");
  const c = commit(null, [[`issues/${id}/open.md`, open]]);
  const placed = [{ id: blobIdOf(open), pack: null, at: 0, length: open.length }];
  await assert.rejects(Promise.resolve().then(() => repo.push("comm", [c], 0, placed, null)), /under the rule `comm`/);
});

test("the listing folds what landed, and each file says who landed it", async () => {
  const t = await repository();
  const [i, p] = [ulid(), ulid()];
  assert.equal((await t.push([[`issues/${i}/open.md`, t.issue("crash on start", "steps")]], t.commenter)).status, 200);
  assert.equal((await t.push([[`pulls/${p}/open.md`, file({ kind: "open", title: "fix crash", head: "main", base: "main" })]], t.writer)).status, 200);
  const [c1, e1, l1, x1] = [ulid(), ulid(), ulid(), ulid()];
  assert.equal(
    (
      await t.push([
        [`issues/${i}/${c1}.md`, file({ kind: "comment" }, "me too")],
        [`issues/${i}/${e1}.md`, file({ kind: "edit", of: "open.md", title: "crash on start-up" }, "steps, better")],
        [`issues/${i}/${l1}.md`, file({ kind: "label", name: "bug" })],
        [`issues/${i}/${x1}.md`, file({ kind: "close" })],
      ], t.writer)
    ).status,
    200,
  );
  const listed = await t.ask("/o/r/comm/comm", { key: t.reader });
  assert.equal(listed.status, 200, await listed.clone().text());
  const { items } = await body(listed);
  assert.deepEqual(
    items.map((x: Json) => ({ number: x.number, kind: x.kind, title: x.title, state: x.state, labels: x.labels, by: x.by, comments: x.comments })),
    [
      { number: 1, kind: "issue", title: "crash on start-up", state: "closed", labels: ["bug"], by: "bob", comments: 1 },
      { number: 2, kind: "pull", title: "fix crash", state: "open", labels: [], by: "alice", comments: 0 },
    ],
  );
  assert.deepEqual((await body(await t.ask("/o/r/comm/comm?state=open"))).items.map((x: Json) => x.number), [2]);
  const one = await body(await t.ask("/o/r/comm/comm?number=1", { key: t.reader }));
  assert.equal(one.number, 1);
  assert.deepEqual(
    one.files.map((f: Json) => ({ path: f.path, kind: f.kind, by: f.by })),
    [
      { path: `issues/${i}/open.md`, kind: "open", by: "bob" },
      ...[
        [c1, "comment"],
        [e1, "edit"],
        [l1, "label"],
        [x1, "close"],
      ]
        .sort()
        .map(([n, kind]) => ({ path: `issues/${i}/${n}.md`, kind, by: "alice" })),
    ],
  );
  // Each with the id of its content, which the repository hands over by it.
  const content = await t.ask(`/o/r/objects/${one.files[0].id}`, { key: t.reader });
  assert.equal(await content.text(), "kind: open\ntitle: crash on start\n\nsteps");
  await refused(await t.ask("/o/r/comm/comm?number=9"), 404, /no issue or pull request/);
  await refused(await t.ask("/o/r/comm/main"), 404, /not under the rule/);
});

test("a file of comm that names a large content the repository has is refused before the content is read", async () => {
  const t = await repository();
  // A content of the code, far over what a file of an issue may be, which a commenter's key can
  // name by its id without sending it.
  const big = text(`${"x".repeat(200 << 10)}\n`);
  const code = commit(idOf(t.base), [["big", big]]);
  assert.equal((await t.ask("/o/r/push/main?after=1", { method: "POST", body: frame(code, big), key: t.writer })).status, 200);
  const id = ulid();
  const c = commit(null, [[`issues/${id}/open.md`, big]]);
  const gets: string[] = [];
  const get = t.env.OBJECTS.get.bind(t.env.OBJECTS);
  t.env.OBJECTS.get = ((key: string, options?: unknown) => (gets.push(key), get(key, options as never))) as typeof t.env.OBJECTS.get;
  await refused(await t.ask("/o/r/push/comm?after=0", { method: "POST", body: frame(c), key: t.commenter }), 400, /64 KiB|65536|at most/);
  assert.deepEqual(gets, [], "the content was read before its size was looked at");
});

test("a file of comm beside an open.md of a later commit of the same push is refused, not taken and then failed", async () => {
  const t = await repository();
  const id = ulid();
  const on = t.at();
  const comment = file({ kind: "comment" }, "early");
  const open = t.issue("late");
  const first = commit(on.parent, [[`issues/${id}/${ulid()}.md`, comment]]);
  const second = commit(idOf(first), [[`issues/${id}/open.md`, open]]);
  const r = await t.ask(`/o/r/push/comm?after=${on.after}&commits=2`, { method: "POST", body: frame(first, second, comment, open), key: t.commenter });
  const answer = await refused(r, 400, /beside no/);
  assert.equal(answer.rule, "comm");
  // In one commit, the order of the files does not matter: the open.md is taken first.
  const both = commit(on.parent, [[`issues/${id}/${ulid()}.md`, comment], [`issues/${id}/open.md`, open]]);
  const ok = await t.ask(`/o/r/push/comm?after=${on.after}`, { method: "POST", body: frame(both, comment, open), key: t.commenter });
  assert.equal(ok.status, 200, await ok.clone().text());
  const item = await body(await t.ask("/o/r/comm/comm?number=1"));
  assert.equal(item.comments, 1);
});

test("a commenter's key withdraws what it sent to comm", async () => {
  const t = await repository();
  const id = ulid();
  const c = commit(null, [[`issues/${id}/open.md`, t.issue("x")]]);
  const r = await t.ask(`/o/r/withdraw/comm?sent=${hex(idOf(c))}&sending=${"cd".repeat(16)}`, { method: "POST", key: t.commenter });
  assert.equal(r.status, 200, await r.clone().text());
  assert.deepEqual(await body(r), { withdrawn: true });
  // A reader's key withdraws nothing.
  await refused(await t.ask(`/o/r/withdraw/comm?sent=${hex(idOf(c))}&sending=${"ce".repeat(16)}`, { method: "POST", key: t.reader }), 403, /may read/);
});

test("a commenter's key edits what it wrote and not what another key wrote; a writer's edits either", async () => {
  // Hundred and first round: a commenter's key retitled another's issue and rewrote another's
  // comment, and the listing went on showing them under the key that wrote them first.
  const t = await repository();
  const made = await t.ask(`/o/r/keys/dave?may=commenter`, { method: "POST" });
  assert.equal(made.status, 200, await made.clone().text());
  const other = (await body(made)).key as string;
  const [i, c] = [ulid(), ulid()];
  assert.equal((await t.push([[`issues/${i}/open.md`, t.issue("bob's")]], t.commenter)).status, 200);
  assert.equal((await t.push([[`issues/${i}/${c}.md`, file({ kind: "comment" }, "bob says")]], t.commenter)).status, 200);
  const on = t.at();
  for (const target of ["open.md", `${c}.md`]) {
    const edit = file({ kind: "edit", of: target, title: "dave's now" }, "rewritten");
    await refused(await t.push([[`issues/${i}/${ulid()}.md`, edit]], other, on), 403, /`dave`.*may edit only what it wrote|wrote/);
  }
  // An edit of a file that is nowhere names nothing to edit.
  await refused(await t.push([[`issues/${i}/${ulid()}.md`, file({ kind: "edit", of: `${ulid()}.md` }, "x")]], t.writer, on), 400, /names no file/);
  // Its own comment, and one it adds in the same push, a commenter's key edits.
  const mine = ulid();
  const own = await t.push([
    [`issues/${i}/${mine}.md`, file({ kind: "comment" }, "dave says")],
    [`issues/${i}/${ulid()}.md`, file({ kind: "edit", of: `${mine}.md` }, "dave said")],
  ], other, on);
  assert.equal(own.status, 200, await own.clone().text());
  // Hiding another's comment is a commenter's (as GitHub's triage hides it).
  assert.equal((await t.push([[`issues/${i}/${ulid()}.md`, file({ kind: "hide", of: `${c}.md` })]], other)).status, 200);
  // The writer's key edits anyone's.
  assert.equal((await t.push([[`issues/${i}/${ulid()}.md`, file({ kind: "edit", of: "open.md", title: "alice's title" })]], t.writer)).status, 200);
  const one = await body(await t.ask("/o/r/comm/comm?number=1"));
  assert.equal(one.title, "alice's title");
});

test("a kind the server does not know is refused, and a review is of a commit on the pull request's head", async () => {
  // Hundred and first round: `kind: merged`, `kind: zzz` and the like were kept for good, for a
  // later version to give them a meaning; and a review of any commit counted as one of the pull's.
  const t = await repository();
  const [i, p] = [ulid(), ulid()];
  assert.equal((await t.push([[`issues/${i}/open.md`, t.issue("x")], [`pulls/${p}/open.md`, file({ kind: "open", title: "p", head: "main", base: "main" })]])).status, 200);
  const on = t.at();
  for (const kind of ["merged", "promoted", "pin", "delete", "transfer", "zzz"]) {
    await refused(await t.push([[`issues/${i}/${ulid()}.md`, file({ kind })]], t.writer, on), 400, new RegExp(`\`${kind}\` is not a kind this server knows`));
  }
  const nowhere = "ab".repeat(32);
  await refused(await t.push([[`pulls/${p}/${ulid()}.md`, file({ kind: "review", verdict: "approve", commit: nowhere })]], t.commenter, on), 400, /not a commit of `main`/);
  const head = hex(idOf(t.base));
  const r = await t.push([[`pulls/${p}/${ulid()}.md`, file({ kind: "review", verdict: "approve", commit: head })]], t.commenter, on);
  assert.equal(r.status, 200, await r.clone().text());

  // A head started on another ref's tip has that commit on its line still once it moves on (a
  // review of mizchi/newvcs#110: only the head ref's own commits and its tip were taken).
  const b = text("b\n");
  const moved = commit(idOf(t.base), [["b", b]], "on topic");
  assert.equal((await t.ask("/o/r/push/topic?after=0", { method: "POST", body: frame(moved, b), key: t.writer })).status, 200);
  const q = ulid();
  assert.equal((await t.push([[`pulls/${q}/open.md`, file({ kind: "open", title: "q", head: "topic", base: "main" })]])).status, 200);
  const inherited = await t.push([[`pulls/${q}/${ulid()}.md`, file({ kind: "review", verdict: "approve", commit: head })]]);
  assert.equal(inherited.status, 200, await inherited.clone().text());
  const own = await t.push([[`pulls/${q}/${ulid()}.md`, file({ kind: "review", verdict: "approve", commit: hex(idOf(moved)) })]]);
  assert.equal(own.status, 200, await own.clone().text());
  // And a commit of another ref that the head never had is not one of its.
  const c = text("c\n");
  const elsewhere = commit(idOf(t.base), [["c", c]], "elsewhere");
  assert.equal((await t.ask("/o/r/push/other?after=0", { method: "POST", body: frame(elsewhere, c), key: t.writer })).status, 200);
  await refused(await t.push([[`pulls/${q}/${ulid()}.md`, file({ kind: "review", verdict: "approve", commit: hex(idOf(elsewhere)) })]]), 400, /not a commit of `topic`/);
});

test("a file of a kind this server does not know is refused as it comes, and passed over as it is read", () => {
  // A review of mizchi/newvcs#110: the allowlist was applied to what is read from `comm` as well,
  // and one such file kept by a server before it made the whole issue unreadable.
  const path = `issues/${ulid()}/${ulid()}.md`;
  const bytes = new TextEncoder().encode("kind: zzz\n\nbody\n");
  assert.match(String(commFile(path, bytes)), /`zzz` is not a kind this server knows/);
  assert.deepEqual(commFile(path, bytes, true), { kind: "zzz", headers: {} });
});
