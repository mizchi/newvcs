// Merging a pull request (`docs/comm.md`, "A pull request and the code"): a candidate pinned for
// a pull request of `comm`, from its head for its base, and promoted. In the step that moves the
// base, the server lands a `merge` of its own on `comm`, so that the pull request is merged when
// the base took its head, and not otherwise. Run through the Worker, as a client asks it.
import assert from "node:assert/strict";
import { test } from "node:test";
import { blobIdOf, decode, encode, hex, idOf, type Commit } from "../src/commit.ts";
import { bucket, registerWorkerd, storage, stub } from "./durable.ts";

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
const commit = (parent: Uint8Array | null, files: [string, Uint8Array][], message = "m") =>
  encode({ parents: parent ? [parent] : [], rest: said(message), changes: files.map(([path, bytes]) => ({ path: text(path), entry: { mode: 0o100644, id: blobIdOf(bytes) } })) } satisfies Commit);
const POLICY = hex(blobIdOf(text("[checks.unit]\nrun = \"true\"\n")));
const unhex = (s: string) => new Uint8Array(s.match(/../g)!.map((b) => parseInt(b, 16)));

type Json = Record<string, any>;
const body = async (r: Response) => (await r.json()) as Json;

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

/// `main` at one commit and moved only by promotion, `feature` two commits past it, `comm` under
/// its rule with pull request #1 (`feature` into `main`) and issue #2, a policy approved, and a key
/// of each kind.
async function team() {
  const { ask, env } = server();
  const keyOf = async (label: string, may: string) => {
    const made = await ask(`/o/r/keys/${label}?may=${may}`, { method: "POST" });
    assert.equal(made.status, 200, await made.clone().text());
    return (await body(made)).key as string;
  };
  const writer = await keyOf("w1", "worker");
  const checker = await keyOf("c1", "checker");
  const supervisor = await keyOf("s1", "supervisor");
  const reader = await keyOf("r1", "read");
  const a = text("a\n");
  const base = commit(null, [["a", a]], "base");
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(base, a), key: writer })).status, 200);
  assert.equal((await ask("/o/r/rule/main?rule=promoted", { method: "POST" })).status, 200);
  assert.equal((await ask(`/o/r/policy/${POLICY}`, { method: "POST" })).status, 200);
  let parent = idOf(base);
  const feature: Uint8Array[] = [];
  for (let i = 0; i < 2; i++) {
    const content = text(`f${i}\n`);
    const c = commit(parent, [[`f${i}`, content]], `feature ${i}`);
    const pushed = await ask(`/o/r/push/feature?after=${i}`, { method: "POST", body: frame(c, content), key: writer });
    assert.equal(pushed.status, 200, await pushed.clone().text());
    feature.push(c);
    parent = idOf(c);
  }
  assert.equal((await ask("/o/r/rule/comm?rule=comm", { method: "POST" })).status, 200);
  let tip: Uint8Array | null = null;
  let seq = 0;
  const push = async (files: [string, Uint8Array][], key = writer) => {
    const c = commit(tip, files);
    const r = await ask(`/o/r/push/comm?after=${seq}`, { method: "POST", body: frame(c, ...files.map(([, b]) => b)), key });
    assert.equal(r.status, 200, await r.clone().text());
    const answer = await body(r);
    tip = unhex(answer.commit);
    seq = answer.seq;
    return answer;
  };
  const pull = ulid();
  await push([[`pulls/${pull}/open.md`, file({ kind: "open", title: "add f", head: "feature", base: "main" })]]);
  await push([[`issues/${ulid()}/open.md`, file({ kind: "open", title: "a bug" })]]);
  const pin = (c: Uint8Array, pr: string | null = "1", init: { from?: string; key?: string } = {}) =>
    ask(`/o/r/pin/main?from=${init.from ?? "feature"}&commit=${hex(idOf(c))}&expect=${hex(idOf(base))}&policy=${POLICY}${pr === null ? "" : `&pr=${pr}`}`, {
      method: "POST",
      key: init.key ?? supervisor,
    });
  const check = (candidate: unknown, outcome = "pass") => ask(`/o/r/check/${candidate}?attempt=a1&policy=${POLICY}&outcome=${outcome}`, { method: "POST", key: checker });
  const promote = (candidate: unknown) => ask(`/o/r/promote/${candidate}`, { method: "POST", key: supervisor });
  const tipOf = async (ref: string) => (await body(await ask(`/o/r/refs/${ref}`))).tip;
  const item = async (n: number) => body(await ask(`/o/r/comm/comm?number=${n}`, { key: reader }));
  return { ask, env, writer, checker, supervisor, reader, base, feature, pull, push, pin, check, promote, tipOf, item };
}

const refused = async (r: Response, status: number, words: RegExp) => {
  const answer = await body(r);
  assert.equal(r.status, status, JSON.stringify(answer));
  assert.match(answer.error, words);
  return answer;
};

test("a candidate pinned for a pull request and promoted merges it, in the step that moves its base", async () => {
  const t = await team();
  const pinned = await t.pin(t.feature[1]!);
  assert.equal(pinned.status, 200, await pinned.clone().text());
  const candidate = await body(pinned);
  assert.equal(candidate.pr, 1);
  assert.equal((await body(await t.ask(`/o/r/candidate/${candidate.candidate}`))).pr, 1);
  assert.equal((await t.check(candidate.candidate)).status, 200);
  const comm = await t.tipOf("comm");
  const promoted = await t.promote(candidate.candidate);
  assert.equal(promoted.status, 200, await promoted.clone().text());
  const receipt = await body(promoted);
  assert.equal(receipt.pr, 1);
  assert.equal(receipt.to, hex(idOf(t.feature[1]!)));
  assert.equal(await t.tipOf("main"), hex(idOf(t.feature[1]!)));
  // `comm` took one commit, on the tip it had, written by the server under the label `server`.
  const merged = receipt.merged as Json;
  assert.equal(merged.ref, "comm");
  assert.equal(await t.tipOf("comm"), merged.commit);
  const landed = decode((await (await t.ask(`/o/r/commits/${merged.commit}`, { key: t.reader })).bytes()) as Uint8Array);
  assert.equal(hex(landed.parents[0]!), comm);
  assert.equal(landed.changes.length, 1);
  assert.match(new TextDecoder().decode(landed.changes[0]!.path), new RegExp(`^pulls/${t.pull}/[0-7][0-9A-HJKMNP-TV-Z]{25}\\.md$`));
  assert.equal(new TextDecoder().decode(landed.changes[0]!.path), merged.path);
  // The pull request reads as merged, and its `merge` says which candidate and commit.
  const item = await t.item(1);
  assert.equal(item.state, "merged");
  assert.equal(typeof item.closedAt, "number");
  const last = item.files[item.files.length - 1];
  assert.deepEqual({ path: last.path, kind: last.kind, by: last.by }, { path: merged.path, kind: "merge", by: "server" });
  const content = await (await t.ask(`/o/r/objects/${last.id}`, { key: t.reader })).text();
  assert.equal(content, `kind: merge\ncandidate: ${candidate.candidate}\ncommit: ${hex(idOf(t.feature[1]!))}\nbase: main\n\n`);
  // Asked again, the same receipt, and `comm` does not move.
  assert.deepEqual(await body(await t.promote(candidate.candidate)), receipt);
  assert.equal(await t.tipOf("comm"), merged.commit);
  assert.equal((await t.item(1)).files.length, item.files.length);
  // A merged pull request takes no other candidate.
  await refused(await t.pin(t.feature[1]!), 409, /#1 is merged/);
});

test("a candidate is pinned for a pull request only from its head and for its base, while it is open", async () => {
  const t = await team();
  await refused(await t.pin(t.feature[0]!, "2"), 409, /#2 is an issue/);
  await refused(await t.pin(t.feature[0]!, "3"), 404, /no pull request #3/);
  await refused(await t.pin(t.feature[0]!, "0"), 400, /pull request is named by its number/);
  await refused(await t.pin(t.feature[0]!, "x"), 400, /pull request is named by its number/);
  // From another ref than its head.
  const c = commit(idOf(t.base), [["o", text("o\n")]], "other");
  assert.equal((await t.ask("/o/r/push/other?after=0", { method: "POST", body: frame(c, text("o\n")), key: t.writer })).status, 200);
  await refused(await t.pin(c, "1", { from: "other" }), 409, /#1 is `feature` into `main`/);
  // Closed, it takes none.
  await t.push([[`pulls/${t.pull}/${ulid()}.md`, file({ kind: "close" })]]);
  await refused(await t.pin(t.feature[0]!), 409, /#1 is closed/);
  // Pinned without one, a candidate merges nothing.
  const plain = await t.pin(t.feature[0]!, null);
  assert.equal(plain.status, 200);
  const pinned = await body(plain);
  assert.equal(pinned.pr, null);
  const n = pinned.candidate;
  assert.equal((await t.check(n)).status, 200);
  const comm = await t.tipOf("comm");
  const receipt = await body(await t.promote(n));
  assert.equal(receipt.pr, null);
  assert.equal(receipt.merged, null);
  assert.equal(await t.tipOf("comm"), comm);
});

test("a pull request closed after its candidate was pinned is not merged, and its base does not move", async () => {
  const t = await team();
  const n = (await body(await t.pin(t.feature[1]!))).candidate;
  assert.equal((await t.check(n)).status, 200);
  await t.push([[`pulls/${t.pull}/${ulid()}.md`, file({ kind: "close" })]]);
  const comm = await t.tipOf("comm");
  await refused(await t.promote(n), 409, /#1 is closed/);
  assert.equal(await t.tipOf("main"), hex(idOf(t.base)));
  assert.equal(await t.tipOf("comm"), comm);
  // Reopened, the same candidate merges it.
  await t.push([[`pulls/${t.pull}/${ulid()}.md`, file({ kind: "reopen" })]]);
  const promoted = await t.promote(n);
  assert.equal(promoted.status, 200, await promoted.clone().text());
  assert.equal((await t.item(1)).state, "merged");
});

test("a push of a merge is still refused: only the server writes one", async () => {
  const t = await team();
  const c = commit(unhex(await t.tipOf("comm")), [[`pulls/${t.pull}/${ulid()}.md`, file({ kind: "merge", candidate: "1", commit: "0".repeat(64), base: "main" })]]);
  const r = await t.ask("/o/r/push/comm?after=2", { method: "POST", body: frame(c, file({ kind: "merge", candidate: "1", commit: "0".repeat(64), base: "main" })), key: t.writer });
  await refused(r, 400, /written by the server alone/);
});

test("candidates pinned by a build before pull requests were merged take the column on, as pinned for none", () => {
  const held = storage();
  held.sql.exec(
    "CREATE TABLE candidates (id INTEGER PRIMARY KEY AUTOINCREMENT, ref TEXT NOT NULL, source TEXT NOT NULL, commit_id TEXT NOT NULL, expect TEXT NOT NULL, policy TEXT NOT NULL, by TEXT NOT NULL, at INTEGER NOT NULL)",
  );
  held.sql.exec("INSERT INTO candidates (ref, source, commit_id, expect, policy, by, at) VALUES ('main', 'feature', ?, ?, ?, 'server', 1)", "a".repeat(64), "b".repeat(64), POLICY);
  const repo = new Repo({ storage: held } as never, {} as never);
  const c = repo.candidate(1);
  assert.equal(c.status, 200, JSON.stringify(c.body));
  assert.equal(c.body.pr, null);
  assert.equal(repo.mergeFileOf(1), null);
  assert.equal(repo.candidateFor(1), null);
});

test("a pull request is merged only onto a ref that promotion alone moves, at the pin and at the promotion", async () => {
  const t = await team();
  const pinned = await t.pin(t.feature[1]!);
  assert.equal(pinned.status, 200, await pinned.clone().text());
  const candidate = (await body(pinned)).candidate;
  assert.equal((await t.check(candidate)).status, 200);
  // The rule taken off `main` after the pin: anyone who writes could move it, and a merge onto it
  // would say the head was checked into a base that is not checked.
  assert.equal((await t.ask("/o/r/rule/main", { method: "DELETE" })).status, 204);
  const comm = await t.tipOf("comm");
  await refused(await t.promote(candidate), 409, /`main` is not under the rule `promoted`/);
  assert.equal(await t.tipOf("main"), hex(idOf(t.base)));
  assert.equal(await t.tipOf("comm"), comm);
  assert.equal((await t.item(1)).state, "open");
  await refused(await t.pin(t.feature[1]!), 409, /`main` is not under the rule `promoted`/);
});

test("a candidate pinned for a pull request is not promoted without its merge written first", async () => {
  // The Worker writes the merge's content for the candidate it found; a candidate that was not
  // there then (pinned and checked between the two steps) is promoted without it.
  const t = await team();
  const pinned = await body(await t.pin(t.feature[1]!));
  assert.equal((await t.check(pinned.candidate)).status, 200);
  const repo = t.env.REPO.get("o/r") as unknown as { promote(asker: string | null, id: number, staged: string | null): Promise<{ status: number; body: Json }> };
  const comm = await t.tipOf("comm");
  const answer = await repo.promote(null, pinned.candidate, null);
  assert.equal(answer.status, 409, JSON.stringify(answer.body));
  assert.match(answer.body.error, /was not written before/);
  assert.equal(await t.tipOf("main"), hex(idOf(t.base)));
  assert.equal(await t.tipOf("comm"), comm);
  // Through the Worker, which writes it first, it is promoted.
  assert.equal((await t.promote(pinned.candidate)).status, 200);
});
