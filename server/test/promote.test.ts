// Promotion of a candidate (mizchi/newvcs#98): workers push to `dev`, a supervisor pins a commit
// of it as a candidate for `main`, a checker records how the checks went on that very commit, and
// the repository advances `main` to it in one step, only if everything it was pinned with still
// holds. Run through the Worker, as a client asks it, with keys of each kind.
import assert from "node:assert/strict";
import { test } from "node:test";
import { blobIdOf, encode, hex, idOf, type Commit } from "../src/commit.ts";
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
  return { ask };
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
const OTHER_POLICY = hex(blobIdOf(text("[checks.unit]\nrun = \"false\"\n")));

type Json = Record<string, unknown>;
const body = async (r: Response) => (await r.json()) as Json;

/// A repository with `main` at one commit and `dev` two commits past it, `main` moved only by
/// promotion, a policy approved, and a key of each kind.
async function team() {
  const { ask } = server();
  const keyOf = async (label: string, may: string) => {
    const made = await ask(`/o/r/keys/${label}?may=${may}`, { method: "POST" });
    assert.equal(made.status, 200, await made.clone().text());
    return (await body(made)).key as string;
  };
  const worker = await keyOf("w1", "worker");
  const checker = await keyOf("c1", "checker");
  const supervisor = await keyOf("s1", "supervisor");
  const a = text("a\n");
  const base = commit(null, [["a", a]], "base");
  assert.equal((await ask("/o/r/push/main?after=0", { method: "POST", body: frame(base, a), key: worker })).status, 200);
  assert.equal((await ask(`/o/r/rule/main?rule=promoted`, { method: "POST" })).status, 200);
  assert.equal((await ask(`/o/r/policy/${POLICY}`, { method: "POST" })).status, 200);
  // `dev` starts on `main`'s commit.
  let parent = idOf(base);
  const dev: Uint8Array[] = [];
  for (let i = 0; i < 2; i++) {
    const content = text(`d${i}\n`);
    const c = commit(parent, [[`d${i}`, content]], `dev ${i}`);
    const pushed = await ask(`/o/r/push/dev?after=${i}`, { method: "POST", body: frame(c, content), key: worker });
    assert.equal(pushed.status, 200, await pushed.clone().text());
    dev.push(c);
    parent = idOf(c);
  }
  const pin = async (c: Uint8Array, init: { expect?: string; policy?: string; key?: string } = {}) =>
    ask(`/o/r/pin/main?from=dev&commit=${hex(idOf(c))}&expect=${init.expect ?? hex(idOf(base))}&policy=${init.policy ?? POLICY}`, { method: "POST", key: init.key ?? supervisor });
  const check = (candidate: unknown, outcome: string, init: { attempt?: string; policy?: string; key?: string } = {}) =>
    ask(`/o/r/check/${candidate}?attempt=${init.attempt ?? "a1"}&policy=${init.policy ?? POLICY}&outcome=${outcome}`, { method: "POST", key: init.key ?? checker });
  const promote = (candidate: unknown, key = supervisor) => ask(`/o/r/promote/${candidate}`, { method: "POST", key });
  const tip = async (ref: string) => (await body(await ask(`/o/r/refs/${ref}`))).tip;
  return { ask, worker, checker, supervisor, base, dev, pin, check, promote, tip };
}

test("a later push to dev does not change the commit pinned, and main lands on exactly it", async () => {
  const t = await team();
  const pinned = await t.pin(t.dev[0]!);
  assert.equal(pinned.status, 200, await pinned.clone().text());
  const candidate = (await body(pinned)).candidate;
  // dev goes on.
  const later = commit(idOf(t.dev[1]!), [["late", text("late\n")]], "later");
  assert.equal((await t.ask("/o/r/push/dev?after=2", { method: "POST", body: frame(later, text("late\n")), key: t.worker })).status, 200);
  assert.equal((await t.check(candidate, "pass")).status, 200);
  const promoted = await t.promote(candidate);
  assert.equal(promoted.status, 200, await promoted.clone().text());
  const receipt = await body(promoted);
  assert.equal(receipt.to, hex(idOf(t.dev[0]!)));
  assert.equal(receipt.from, hex(idOf(t.base)));
  assert.equal(await t.tip("main"), hex(idOf(t.dev[0]!)));
});

test("a failed, missing, mismatched or stale-policy check leaves main where it is", async () => {
  const t = await team();
  const main = hex(idOf(t.base));
  // Nothing recorded (a check that was interrupted).
  const none = (await body(await t.pin(t.dev[1]!))).candidate;
  assert.equal((await t.promote(none)).status, 409);
  // A failed check.
  assert.equal((await t.check(none, "fail")).status, 200);
  assert.equal((await t.promote(none)).status, 409);
  // A pass after the failure, as a later attempt, is what counts.
  // A check recorded under another policy than the candidate's is refused as it comes.
  const mismatched = await t.check(none, "pass", { attempt: "a2", policy: OTHER_POLICY });
  assert.equal(mismatched.status, 409);
  assert.equal((await t.promote(none)).status, 409);
  // A policy taken back after the check passed: the candidate is stale.
  assert.equal((await t.check(none, "pass", { attempt: "a3" })).status, 200);
  assert.equal((await t.ask(`/o/r/policy/${POLICY}`, { method: "DELETE" })).status, 204);
  assert.equal((await t.promote(none)).status, 409);
  assert.equal(await t.tip("main"), main);
  // A pin under a policy nobody approved is refused.
  assert.equal((await t.pin(t.dev[1]!, { policy: OTHER_POLICY })).status, 409);
  // And a pin that expects a tip main is not at.
  assert.equal((await t.ask(`/o/r/policy/${POLICY}`, { method: "POST" })).status, 200);
  assert.equal((await t.pin(t.dev[1]!, { expect: hex(idOf(t.dev[0]!)) })).status, 409);
  assert.equal(await t.tip("main"), main);
});

test("a candidate a retired policy made stale stays stale when the policy is approved again", async () => {
  // Fiftieth round: no check was refused while the policy was retired, and once it was approved
  // again a pass recorded meanwhile promoted the candidate.
  const t = await team();
  const main = hex(idOf(t.base));
  const stale = (await body(await t.pin(t.dev[1]!))).candidate;
  assert.equal((await t.ask(`/o/r/policy/${POLICY}`, { method: "DELETE" })).status, 204);
  assert.equal((await t.check(stale, "pass")).status, 409);
  assert.equal((await t.ask(`/o/r/policy/${POLICY}`, { method: "POST" })).status, 200);
  assert.equal((await t.check(stale, "pass", { attempt: "a2" })).status, 409);
  assert.equal((await t.promote(stale)).status, 409);
  assert.equal(await t.tip("main"), main);
  // One pinned since is a candidate like any other.
  const fresh = (await body(await t.pin(t.dev[1]!))).candidate;
  assert.equal((await t.check(fresh, "pass")).status, 200);
  assert.equal((await t.promote(fresh)).status, 200);
  assert.equal(await t.tip("main"), hex(idOf(t.dev[1]!)));
});

test("a promoted candidate takes no check after, retired policy or not", async () => {
  // Fifty-third round: a candidate promoted before its policy was retired was left out of what the
  // retirement made stale, and once the policy was approved again it took new checks, a fail
  // recorded on a commit that was already on main among them.
  const t = await team();
  const n = (await body(await t.pin(t.dev[1]!))).candidate;
  assert.equal((await t.check(n, "pass")).status, 200);
  const receipt = await body(await t.promote(n));
  assert.equal((await t.check(n, "fail", { attempt: "after" })).status, 409);
  // What was recorded before is answered as it was: a retry of a lost answer.
  assert.equal((await t.check(n, "pass")).status, 200);
  assert.equal((await t.ask(`/o/r/policy/${POLICY}`, { method: "DELETE" })).status, 204);
  assert.equal((await t.ask(`/o/r/policy/${POLICY}`, { method: "POST" })).status, 200);
  const late = await t.check(n, "fail", { attempt: "late" });
  assert.equal(late.status, 409);
  assert.match(String((await body(late)).error ?? ""), /promoted/);
  // And its promotion is still the receipt it had.
  assert.deepEqual(await body(await t.promote(n)), receipt);
  const events = (await body(await t.ask("/o/r/events/all?after=0", { key: t.worker }))).events as Json[];
  assert.equal(events.filter((e) => e.kind === "checked").length, 1);
});

test("two promotions from the same tip advance main once; a retry gets the same receipt", async () => {
  const t = await team();
  const one = (await body(await t.pin(t.dev[0]!))).candidate;
  const two = (await body(await t.pin(t.dev[1]!))).candidate;
  assert.equal((await t.check(one, "pass")).status, 200);
  assert.equal((await t.check(two, "pass")).status, 200);
  const [first, second] = await Promise.all([t.promote(one), t.promote(two)]);
  const statuses = [first.status, second.status].sort();
  assert.deepEqual(statuses, [200, 409]);
  const won = first.status === 200 ? one : two;
  const receipt = await body(first.status === 200 ? first : second);
  // The winner's response was lost: asked again, the same receipt, and one promotion event.
  const again = await t.promote(won);
  assert.equal(again.status, 200);
  assert.deepEqual(await body(again), receipt);
  const events = (await body(await t.ask("/o/r/events/all?after=0", { key: t.worker }))).events as Json[];
  assert.equal(events.filter((e) => e.kind === "promoted").length, 1);
});

test("keys do what their kind may: no worker push to main, no check from a revoked checker", async () => {
  const t = await team();
  const onMain = commit(idOf(t.base), [["x", text("x\n")]], "straight to main");
  const refused = await t.ask("/o/r/push/main?after=1", { method: "POST", body: frame(onMain, text("x\n")), key: t.worker });
  assert.equal(refused.status, 403);
  assert.match(((await body(refused)).error as string) ?? "", /promot/);
  // Not even the server's own key moves a ref that only promotion moves.
  assert.equal((await t.ask("/o/r/push/main?after=1", { method: "POST", body: frame(onMain, text("x\n")) })).status, 403);
  // A worker neither pins, nor checks, nor promotes; a checker does not pin or promote.
  assert.equal((await t.pin(t.dev[0]!, { key: t.worker })).status, 403);
  const candidate = (await body(await t.pin(t.dev[0]!))).candidate;
  assert.equal((await t.check(candidate, "pass", { key: t.worker })).status, 403);
  assert.equal((await t.check(candidate, "pass", { key: t.supervisor })).status, 403);
  assert.equal((await t.promote(candidate, t.checker)).status, 403);
  assert.equal((await t.promote(candidate, t.worker)).status, 403);
  // A checker taken back records nothing.
  assert.equal((await t.ask("/o/r/keys/c1", { method: "DELETE" })).status, 204);
  assert.equal((await t.check(candidate, "pass")).status, 403);
  assert.equal((await t.promote(candidate)).status, 409);
});

test("a pass recorded by a checker since taken back does not promote", async () => {
  const t = await team();
  const candidate = (await body(await t.pin(t.dev[0]!))).candidate;
  assert.equal((await t.check(candidate, "pass")).status, 200);
  assert.equal((await t.ask("/o/r/keys/c1", { method: "DELETE" })).status, 204);
  assert.equal((await t.promote(candidate)).status, 409);
});

test("a worker reads promotion and repair events in order from its cursor", async () => {
  const t = await team();
  const candidate = (await body(await t.pin(t.dev[0]!))).candidate;
  assert.equal((await t.check(candidate, "fail")).status, 200);
  const repair = await t.ask(`/o/r/say/w1?candidate=${candidate}`, { method: "POST", body: "unit failed on d0: fix it", key: t.supervisor });
  assert.equal(repair.status, 200, await repair.clone().text());
  const first = (await body(await t.ask("/o/r/events/all?after=0", { key: t.worker }))).events as Json[];
  assert.deepEqual(
    first.map((e) => e.kind),
    ["pinned", "checked", "said"],
  );
  const cursor = first[first.length - 1]!.seq as number;
  assert.equal(first[2]!.to, "w1");
  assert.equal(first[2]!.text, "unit failed on d0: fix it");
  // Reconnecting from the cursor: only what came after, in order.
  assert.equal((await t.check(candidate, "pass", { attempt: "a2" })).status, 200);
  assert.equal((await t.promote(candidate)).status, 200);
  const next = (await body(await t.ask(`/o/r/events/all?after=${cursor}`, { key: t.worker }))).events as Json[];
  assert.deepEqual(
    next.map((e) => e.kind),
    ["checked", "promoted"],
  );
  assert.ok((next[0]!.seq as number) > cursor && (next[1]!.seq as number) > (next[0]!.seq as number));
  // A worker may not say anything to others.
  assert.equal((await t.ask("/o/r/say/w1", { method: "POST", body: "hi", key: t.worker })).status, 403);
});

test("a checker's key is granted nothing else, in any repository", async () => {
  const { ask } = server();
  const grant = (repo: string, label: string, may: string, hash?: string) =>
    ask(`/o/${repo}/keys/${label}?may=${may}${hash ? `&hash=${hash}` : ""}`, { method: "POST" });
  const revoke = (repo: string, label: string) => ask(`/o/${repo}/keys/${label}`, { method: "DELETE" });
  const made = await grant("r", "c", "checker");
  assert.equal(made.status, 200, await made.clone().text());
  const checker = (await body(made)).hash as string;
  // Granted again under its own label in its own repository, as something else: refused too, and
  // it stays a checker (fifty-fourth round: it became a supervisor's key in o/r, and then one
  // anywhere).
  for (const may of ["supervisor", "worker", "write", "read"]) {
    const again = await grant("r", "c", may, checker);
    assert.equal(again.status, 409, `${may}: ${await again.clone().text()}`);
  }
  assert.equal((await grant("r7", "s", "supervisor", checker)).status, 409);
  // Promoting elsewhere with a key that runs candidates' code here: refused, and says where.
  const elsewhere = await grant("r2", "s", "supervisor", checker);
  assert.equal(elsewhere.status, 409, await elsewhere.clone().text());
  assert.match((await body(elsewhere)).error as string, /o\/r\b/);
  for (const may of ["read", "write", "worker"]) assert.equal((await grant("r2", "s", may, checker)).status, 409, may);
  // A checker in both is a checker.
  assert.equal((await grant("r2", "c", "checker", checker)).status, 200);
  // And the other way: a supervisor's key is not made a checker's anywhere.
  const sup = (await body(await grant("r3", "s", "supervisor"))).hash as string;
  assert.equal((await grant("r", "c2", "checker", sup)).status, 409);
  // A grant refused in the repository itself (the key has another label there) leaves the key what it is.
  assert.equal((await grant("r", "other", "supervisor", checker)).status, 409);
  assert.equal((await grant("r4", "s", "supervisor", checker)).status, 409);
  // Taken back everywhere, the key is free to be something else.
  assert.equal((await revoke("r", "c")).status, 204);
  assert.equal((await grant("r4", "s", "supervisor", checker)).status, 409, "still a checker in o/r2");
  assert.equal((await revoke("r2", "c")).status, 204);
  assert.equal((await grant("r4", "s", "supervisor", checker)).status, 200);
  // A label given a new key lets go of the old one.
  const fresh = (await body(await grant("r5", "x", "checker"))).hash as string;
  assert.equal((await grant("r5", "x", "checker")).status, 200);
  assert.equal((await grant("r6", "s", "supervisor", fresh)).status, 200);
});
