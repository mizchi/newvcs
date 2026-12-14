// Promotion of a candidate (mizchi/newvcs#98): workers push to `dev`, a supervisor pins a commit
// of it as a candidate for `main`, a checker records how the checks went on that very commit, and
// the repository advances `main` to it in one step, only if everything it was pinned with still
// holds. Run through the Worker, as a client asks it, with keys of each kind.
import assert from "node:assert/strict";
import { test } from "node:test";
import { blobIdOf, encode, hex, idOf, type Commit } from "../src/commit.ts";
import { bucket, registerWorkerd, storage, stub } from "./durable.ts";

registerWorkerd();
const { Repo, SCOPE_REFS, CHECKS_SHOWN, LANDINGS_SHOWN } = await import("../src/repo.ts");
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
  // A withdrawal from the ref is taken under its rule: it moves nothing, and a push sent before
  // the rule may still be on its way (seventy-eighth round: refused for the rule, a held sending
  // landed once the rule was taken away, and a workspace whose push was cut short could not
  // leave the ref). What landed is said to have.
  const withdrawn = await ask(`/o/r/withdraw/main?sent=${hex(idOf(base))}&sending=${"ab".repeat(16)}`, { method: "POST", key: worker });
  assert.equal(withdrawn.status, 200);
  assert.deepEqual(await body(withdrawn), { landed: true });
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

// Sixty-ninth round: a pin from a ref that does not exist answered 409, as if the commit were
// missing from a ref that does; a ref nobody started is not found, as `log` and `since` say.
test("a pin from a ref that does not exist is not found", async () => {
  const t = await team();
  const r = await t.ask(`/o/r/pin/main?from=nope&commit=${hex(idOf(t.dev[1]!))}&expect=${hex(idOf(t.base))}&policy=${POLICY}`, { method: "POST", key: t.supervisor });
  assert.equal(r.status, 404, await r.clone().text());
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

const signed = (parent: Uint8Array, files: [string, Uint8Array][], message: string) =>
  encode({
    parents: [parent],
    rest: text(
      `author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\ngpgsig -----BEGIN PGP SIGNATURE-----\n abc\n -----END PGP SIGNATURE-----\n\n${message}\n`,
    ),
    changes: files.map(([path, bytes]) => ({ path: text(path), entry: { mode: 0o100644, id: blobIdOf(bytes) } })),
  } satisfies Commit);

test("a push put on a newer tip keeps the id it was sent with beside the id it landed as, and what was signed", async () => {
  const t = await team();
  const keyOf = async (label: string) => (await body(await t.ask(`/o/r/keys/${label}?may=worker`, { method: "POST" }))).key as string;
  const w2 = await keyOf("w2");
  // Started on main's commit, two behind dev: put on dev's tip.
  const x = text("x\n");
  const sent = signed(idOf(t.base), [["x", x]], "x");
  const y = text("y\n");
  const next = commit(idOf(sent), [["y", y]], "y");
  const pushed = await t.ask("/o/r/push/dev?after=2&commits=2", { method: "POST", body: frame(sent, next, x, y), key: w2 });
  assert.equal(pushed.status, 200, await pushed.clone().text());
  const answer = await body(pushed);
  assert.equal(answer.status, "rebased");
  const [landedX, landedY] = answer.commits as string[];
  assert.notEqual(landedX, hex(idOf(sent)));
  for (const asked of [hex(idOf(sent)), landedX!]) {
    const got = await t.ask(`/o/r/provenance/${asked}`, { key: t.worker });
    assert.equal(got.status, 200, await got.clone().text());
    const p = await body(got);
    assert.equal(p.submitted, hex(idOf(sent)));
    assert.equal(p.landed, landedX);
    assert.equal(p.ref, "dev");
    assert.equal(p.by, "w2");
    // What was signed is kept, so that the signature can be checked against what it was made over.
    assert.equal(p.signed, true);
    assert.equal(hex(idOf(Uint8Array.from((p.commit as string).match(/../g)!, (h) => parseInt(h, 16)))), hex(idOf(sent)));
  }
  const second = await body(await t.ask(`/o/r/provenance/${hex(idOf(next))}`, { key: t.worker }));
  assert.equal(second.landed, landedY);
  assert.equal(second.signed, false);
  assert.equal(second.commit, undefined);
  // A commit that landed as it was sent has no other id: nothing to say.
  assert.equal((await t.ask(`/o/r/provenance/${hex(idOf(t.dev[0]!))}`, { key: t.worker })).status, 404);
  assert.equal((await t.ask(`/o/r/provenance/zz`, { key: t.worker })).status, 400);
  // Sent again, it is the same push: still one answer for it.
  const again = await body(await t.ask("/o/r/push/dev?after=2&commits=2", { method: "POST", body: frame(sent, next, x, y), key: w2 }));
  assert.deepEqual(again.commits, answer.commits);
});

const wait = (ms: number) => new Promise((done) => setTimeout(done, ms));

// Sixty-ninth round: a declaration on a ref nobody had started (`feat`) was outlived by a push that
// started `FEAT`, which a file system folding case takes for the same ref: the push was told of no
// declaration, and `feat` could not be pushed to after. A ref is started beside the refs declared
// on as it is beside the refs there are.
test("a ref is not started beside one a declaration holds", async () => {
  const t = await team();
  const w2 = (await body(await t.ask(`/o/r/keys/w2?may=worker`, { method: "POST" }))).key as string;
  assert.equal((await t.ask(`/o/r/scope/feat?ttl=60`, { method: "POST", body: "src", key: t.worker })).status, 200);
  const c = commit(idOf(t.base), [["src/a", text("x\n")]], "x");
  const refused = await t.ask("/o/r/push/FEAT?after=0", { method: "POST", body: frame(c, text("x\n")), key: w2 });
  assert.equal(refused.status, 400, await refused.clone().text());
  assert.match((await body(refused)).error as string, /declared/);
  assert.equal((await t.ask(`/o/r/refs/FEAT`)).status, 404);
});

test("a worker declares the paths it works on; another's overlapping declaration is refused until it is released or lapses", async () => {
  const t = await team();
  const w2 = (await body(await t.ask(`/o/r/keys/w2?may=worker`, { method: "POST" }))).key as string;
  const declare = (key: string, paths: string, ttl = 60) => t.ask(`/o/r/scope/dev?ttl=${ttl}`, { method: "POST", body: paths, key });
  const first = await declare(t.worker, "src/a\ndocs/x.md\n");
  assert.equal(first.status, 200, await first.clone().text());
  const held = await body(first);
  assert.deepEqual(held.paths, ["docs/x.md", "src/a"]);
  assert.equal(held.by, "w1");
  // Inside it, above it, or the same in another case: refused, naming who holds it and until when.
  for (const paths of ["src/a/x.rs", "src", "SRC/A", "docs/x.md\nelse"]) {
    const refused = await declare(w2, paths);
    assert.equal(refused.status, 409, paths);
    const why = await body(refused);
    assert.match(why.error as string, /w1/);
    assert.equal((why.held as Json[])[0]!.by, "w1");
  }
  // Beside it is not in it.
  assert.equal((await declare(w2, "src/ab\nsrc/b")).status, 200);
  // Paths no tree may have, or none at all, are not declared.
  for (const paths of ["../x", "", "a//b", ".git/x"]) assert.equal((await declare(w2, paths)).status, 400, paths);
  assert.equal((await t.ask(`/o/r/scope/dev?ttl=0`, { method: "POST", body: "z", key: w2 })).status, 400);
  // A reader may look and may not declare.
  const reader = (await body(await t.ask(`/o/r/keys/rd?may=read`, { method: "POST" }))).key as string;
  assert.equal((await declare(reader, "q")).status, 403);
  const listed = (await body(await t.ask(`/o/r/scope/dev`, { key: reader }))).held as Json[];
  assert.deepEqual(
    listed.map((h) => [h.by, h.path]),
    [
      ["w1", "docs/x.md"],
      ["w1", "src/a"],
      ["w2", "src/ab"],
      ["w2", "src/b"],
    ],
  );
  // A push into what another declared lands, and says whose it is.
  const inside = commit(idOf(t.dev[1]!), [["src/a/f", text("f\n")]], "into w1's");
  const pushed = await body(await t.ask("/o/r/push/dev?after=2", { method: "POST", body: frame(inside, text("f\n")), key: w2 }));
  assert.equal(pushed.status, "updated");
  assert.deepEqual(pushed.scoped, [{ path: "src/a/f", by: "w1", held: "src/a" }]);
  // Released, it is free.
  assert.equal((await t.ask(`/o/r/scope/dev`, { method: "DELETE", key: t.worker })).status, 204);
  assert.equal((await declare(w2, "src/a")).status, 200);
  // Declared again, a label's declaration is what it says now: w2 holds `src/a` alone.
  assert.deepEqual(((await body(await t.ask(`/o/r/scope/dev`))).held as Json[]).map((h) => h.path), ["src/a"]);
  const kinds = ((await body(await t.ask("/o/r/events/all?after=0", { key: t.worker }))).events as Json[]).map((e) => e.kind);
  assert.deepEqual(kinds, ["scoped", "scoped", "released", "scoped"]);
});

test("a declaration nobody acts on lapses; a push by its holder keeps it", async () => {
  const t = await team();
  const w2 = (await body(await t.ask(`/o/r/keys/w2?may=worker`, { method: "POST" }))).key as string;
  const declare = (key: string, paths: string, ttl: number) => t.ask(`/o/r/scope/dev?ttl=${ttl}`, { method: "POST", body: paths, key });
  assert.equal((await declare(t.worker, "src", 2)).status, 200);
  await wait(1200);
  // Its holder pushes: active again.
  const c = commit(idOf(t.dev[1]!), [["src/f", text("f\n")]], "w1 at work");
  assert.equal((await t.ask("/o/r/push/dev?after=2", { method: "POST", body: frame(c, text("f\n")), key: t.worker })).status, 200);
  await wait(1200);
  assert.equal((await declare(w2, "src/g", 60)).status, 409, "held: its holder pushed 1.2 s ago");
  await wait(1600);
  const taken = await declare(w2, "src/g", 60);
  assert.equal(taken.status, 200, await taken.clone().text());
  const events = (await body(await t.ask("/o/r/events/all?after=0", { key: t.worker }))).events as Json[];
  assert.deepEqual(
    events.map((e) => e.kind),
    ["scoped", "lapsed", "scoped"],
  );
  assert.equal(events[1]!.by, "w1");
  assert.deepEqual(events[1]!.paths, ["src"]);
});

test("a declaration is held to what a push is: its ref, its paths, its label; a push sent again says what it said", async () => {
  const t = await team();
  const w2 = (await body(await t.ask(`/o/r/keys/w2?may=worker`, { method: "POST" }))).key as string;
  // The server's own key is recorded under `server`: no other key is given that label.
  assert.equal((await t.ask(`/o/r/keys/server?may=write`, { method: "POST" })).status, 400);
  assert.equal((await t.ask(`/o/r/keys/server?may=write&hash=${"0".repeat(64)}`, { method: "POST" })).status, 400);
  // Nor is the server's own key granted under another label: it would be a repository's key too
  // (fifty-eighth round: granted as a checker, it was then refused anything else anywhere).
  const own = hex(new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(ADMIN))));
  for (const may of ["read", "checker"]) {
    assert.equal((await t.ask(`/o/r/keys/mine?may=${may}&hash=${own}`, { method: "POST" })).status, 400, may);
  }
  assert.equal((await t.ask(`/o/r/keys/mine?may=read&hash=${own.toUpperCase()}`, { method: "POST" })).status, 400);
  // Paths a push is refused, a declaration is: Git's own files are not directories.
  for (const path of [".gitmodules/x", ".gitattributes/x", "a/.GITMODULES/x"]) {
    assert.equal((await t.ask(`/o/r/scope/dev?ttl=60`, { method: "POST", body: path, key: t.worker })).status, 400, path);
  }
  // A ref no push can start, beside `main`, takes no declaration.
  for (const ref of ["MAIN", "main/x"]) {
    assert.equal((await t.ask(`/o/r/scope/${ref}?ttl=60`, { method: "POST", body: "a", key: t.worker })).status, 400, ref);
  }
  // A push into what another declared, sent again: the same answer, the declaration named.
  assert.equal((await t.ask(`/o/r/scope/dev?ttl=60`, { method: "POST", body: "src", key: t.worker })).status, 200);
  const c = commit(idOf(t.dev[1]!), [["src/f", text("f\n")]], "into w1's");
  const first = await body(await t.ask("/o/r/push/dev?after=2", { method: "POST", body: frame(c, text("f\n")), key: w2 }));
  const again = await body(await t.ask("/o/r/push/dev?after=2", { method: "POST", body: frame(c, text("f\n")), key: w2 }));
  assert.equal(again.commit, first.commit);
  assert.deepEqual(first.scoped, [{ path: "src/f", by: "w1", held: "src" }]);
  assert.deepEqual(again.scoped, first.scoped);
});

test("a ref with no commit is not put under a rule, and a rule that lands while a push is sent refuses it as before", async () => {
  const t = await team();
  const empty = await t.ask(`/o/r/rule/rel?rule=promoted`, { method: "POST" });
  assert.equal(empty.status, 409, await empty.clone().text());
  // A push whose body is still coming when its ref is put under the rule.
  let send!: (bytes: Uint8Array | null) => void;
  const stream = new ReadableStream<Uint8Array>({
    start(controller) {
      send = (bytes) => (bytes ? controller.enqueue(bytes) : controller.close());
    },
  });
  const c = commit(idOf(t.dev[1]!), [["late", text("late\n")]], "late");
  const pushing = t.ask("/o/r/push/dev?after=2", { method: "POST", body: stream, duplex: "half", key: t.worker } as RequestInit & { key: string });
  await wait(50);
  assert.equal((await t.ask(`/o/r/rule/dev?rule=promoted`, { method: "POST" })).status, 200);
  send(frame(c, text("late\n")));
  send(null);
  const refused = await pushing;
  assert.equal(refused.status, 403, await refused.clone().text());
});

test("a key taken back lets go of what it declared", async () => {
  // Fifty-sixth round: a revoked worker's declaration held for its whole time, refusing everyone,
  // and nobody could let it go but a key granted the label again.
  const t = await team();
  const w2 = (await body(await t.ask(`/o/r/keys/w2?may=worker`, { method: "POST" }))).key as string;
  assert.equal((await t.ask(`/o/r/scope/dev?ttl=86400`, { method: "POST", body: "src", key: t.worker })).status, 200);
  assert.equal((await t.ask(`/o/r/keys/w1`, { method: "DELETE" })).status, 204);
  assert.deepEqual((await body(await t.ask(`/o/r/scope/dev`))).held, []);
  assert.equal((await t.ask(`/o/r/scope/dev?ttl=60`, { method: "POST", body: "src", key: w2 })).status, 200);
  const events = ((await body(await t.ask("/o/r/events/all?after=0", { key: w2 }))).events as Json[]).filter((e) => e.kind === "released");
  assert.deepEqual(events.map((e) => [e.by, e.paths]), [["w1", ["src"]]]);
});

test("a label granted a new key lets go of what its old key declared", async () => {
  // Sixty-second round: a new grant takes the key it replaced back "as by revoke", but what the
  // label declared stayed, held by the new key, with no event, and others were refused the path.
  const t = await team();
  const w2 = (await body(await t.ask(`/o/r/keys/w2?may=worker`, { method: "POST" }))).key as string;
  assert.equal((await t.ask(`/o/r/scope/dev?ttl=86400`, { method: "POST", body: "src", key: t.worker })).status, 200);
  assert.equal((await t.ask(`/o/r/keys/w1?may=worker`, { method: "POST" })).status, 200);
  assert.deepEqual((await body(await t.ask(`/o/r/scope/dev`))).held, []);
  assert.equal((await t.ask(`/o/r/scope/dev?ttl=60`, { method: "POST", body: "src", key: w2 })).status, 200);
  const events = ((await body(await t.ask("/o/r/events/all?after=0", { key: w2 }))).events as Json[]).filter((e) => e.kind === "released");
  assert.deepEqual(events.map((e) => [e.by, e.paths]), [["w1", ["src"]]]);
});

test("a label granted again, its own key now unable to write, lets go of what it declared", async () => {
  // Sixty-fifth round: granted again with its own key's hash as `read` or `supervisor`, the label
  // kept its declarations, which its key could no longer let go of, and others were refused the
  // paths until they lapsed.
  for (const may of ["read", "supervisor"]) {
    const t = await team();
    const w2 = (await body(await t.ask(`/o/r/keys/w2?may=worker`, { method: "POST" }))).key as string;
    assert.equal((await t.ask(`/o/r/scope/dev?ttl=86400`, { method: "POST", body: "src", key: t.worker })).status, 200);
    const hash = hex(new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(t.worker))));
    assert.equal((await t.ask(`/o/r/keys/w1?may=${may}&hash=${hash}`, { method: "POST" })).status, 200);
    assert.deepEqual((await body(await t.ask(`/o/r/scope/dev`))).held, [], may);
    assert.equal((await t.ask(`/o/r/scope/dev?ttl=60`, { method: "POST", body: "src", key: w2 })).status, 200, may);
    const events = ((await body(await t.ask("/o/r/events/all?after=0", { key: w2 }))).events as Json[]).filter((e) => e.kind === "released");
    assert.deepEqual(events.map((e) => [e.by, e.paths]), [["w1", ["src"]]], may);
  }
});

test("a label holds declarations on a bounded number of refs, so taking its key back costs a bounded step", async () => {
  // Sixty-third round: a key declared 256 paths on each of 6,000 refs nobody pushed to; none of
  // them lapsed, and taking the key back let go of 1.5 million in one step, the repository held
  // for 4.3 s. What has lapsed does not count, and is let go of, with its event, when it is asked.
  const t = await team();
  const declare = (ref: string, ttl = 60) => t.ask(`/o/r/scope/${ref}?ttl=${ttl}`, { method: "POST", body: "src", key: t.worker });
  for (let i = 0; i < SCOPE_REFS; i++) assert.equal((await declare(`d${i}`, i < 2 ? 3 : 60)).status, 200, `d${i}`);
  const refused = await declare(`d${SCOPE_REFS}`);
  assert.equal(refused.status, 409, await refused.clone().text());
  assert.match((await body(refused)).error as string, new RegExp(`${SCOPE_REFS} refs`));
  // Declared again where it holds already: what it says now.
  assert.equal((await declare("d5")).status, 200);
  // Released on one, it may declare on another.
  assert.equal((await t.ask(`/o/r/scope/d5`, { method: "DELETE", key: t.worker })).status, 204);
  assert.equal((await declare(`d${SCOPE_REFS}`)).status, 200);
  // Lapsed on two refs nobody touched: those are let go of, and two more may be declared.
  assert.equal((await declare(`d${SCOPE_REFS + 1}`)).status, 409);
  await wait(3200);
  assert.equal((await declare(`d${SCOPE_REFS + 1}`)).status, 200);
  assert.equal((await declare(`d${SCOPE_REFS + 2}`)).status, 200);
  assert.equal((await declare(`d${SCOPE_REFS + 3}`)).status, 409);
  const lapsed = ((await body(await t.ask("/o/r/events/all?after=0", { key: t.worker }))).events as Json[]).filter((e) => e.kind === "lapsed");
  assert.deepEqual(lapsed.map((e) => [e.ref, e.by, e.paths]).sort(), [["d0", "w1", ["src"]], ["d1", "w1", ["src"]]]);
});

test("a ref that differs from one here only in case is not told to push its first commit", async () => {
  // Sixty-second round: `pin/MAIN` and `rule/MAIN` beside `main` said "push its first one", which
  // no push can: a push to `MAIN` is refused for its case.
  const t = await team();
  for (const asked of [
    t.ask(`/o/r/pin/MAIN?from=dev&commit=${hex(idOf(t.dev[0]!))}&expect=${hex(idOf(t.base))}&policy=${POLICY}`, { method: "POST", key: t.supervisor }),
    t.ask(`/o/r/rule/MAIN?rule=promoted`, { method: "POST" }),
  ]) {
    const refused = await asked;
    assert.equal(refused.status, 409);
    const said = (await body(refused)).error as string;
    assert.ok(said.includes("only in case") && !said.includes("push its first"), said);
  }
});

test("a check asked again as it was is answered as it was, whatever the policy is now", async () => {
  // Fifty-sixth round: a repeated check whose answer was lost got 409 "stale" while the policy was
  // retired, and 200 once it was approved again.
  const t = await team();
  const n = (await body(await t.pin(t.dev[1]!))).candidate;
  const first = await body(await t.check(n, "pass"));
  assert.equal((await t.promote(n)).status, 200);
  assert.equal((await t.ask(`/o/r/policy/${POLICY}`, { method: "DELETE" })).status, 204);
  const again = await t.check(n, "pass");
  assert.equal(again.status, 200, await again.clone().text());
  const answer = await body(again);
  assert.equal(answer.again, true);
  assert.equal(answer.outcome, first.outcome);
  // Not as it was: refused, as before.
  assert.equal((await t.check(n, "fail")).status, 409);
});

test("a promotion takes no more than a push may: a candidate further ahead is refused, a nearer one lands", async () => {
  // Fifty-sixth round: a promotion took in all a candidate had, one step of the repository holding
  // every other request for as long as that took (42 s for 65,536 commits).
  const t = await team();
  let parent = idOf(t.dev[1]!);
  let after = 2;
  const pushed: Uint8Array[] = [];
  for (const count of [4096, 1]) {
    const commits: Uint8Array[] = [];
    const contents: Uint8Array[] = [];
    for (let i = 0; i < count; i++) {
      const content = text(`m${pushed.length}\n`);
      const c = commit(parent, [[`m/${pushed.length}`, content]], `more ${pushed.length}`);
      commits.push(c);
      contents.push(content);
      pushed.push(c);
      parent = idOf(c);
    }
    const r = await t.ask(`/o/r/push/dev?after=${after}&commits=${count}`, { method: "POST", body: frame(...commits, ...contents), key: t.worker });
    assert.equal(r.status, 200, await r.clone().text());
    after += count;
  }
  // 4,099 commits past main's tip (two on dev, then 4,097): more than a push carries.
  const far = await t.pin(pushed[pushed.length - 1]!);
  assert.equal(far.status, 413, await far.clone().text());
  assert.match(String((await body(far)).error), /4,096 commits/);
  // 4,096 past it: as much as a push, and it lands.
  const near = (await body(await t.pin(pushed[4093]!))).candidate;
  assert.equal((await t.check(near, "pass")).status, 200);
  const promoted = await t.promote(near);
  assert.equal(promoted.status, 200, await promoted.clone().text());
  assert.equal(await t.tip("main"), hex(idOf(pushed[4093]!)));
});

test("a push has at most a million parts of paths, each name on the way counted, and is refused before it is read", async () => {
  // Fifty-sixth round: 38,000 paths 400 deep, under every other bound, held the server 26 s.
  const t = await team();
  const content = text("deep\n");
  const deep = (n: number) => commit(idOf(t.dev[1]!), Array.from({ length: n }, (_, i) => [`${"d/".repeat(399)}f${i}`, content] as [string, Uint8Array]), "deep");
  const over = await t.ask("/o/r/push/dev?after=2", { method: "POST", body: frame(deep(2_501), content), key: t.worker });
  assert.equal(over.status, 413, await over.clone().text());
  assert.match(String((await body(over)).error), /1,000,000 parts/);
  const within = await t.ask("/o/r/push/dev?after=2", { method: "POST", body: frame(deep(2_500), content), key: t.worker });
  assert.equal(within.status, 200, await within.clone().text());
});

test("a commit sent to two refs and put on a newer tip on each is known by its id as both landings", async () => {
  // Fifty-sixth round: asked by the id it was sent with, provenance named one of them, whichever.
  const t = await team();
  const w2 = (await body(await t.ask(`/o/r/keys/w2?may=worker`, { method: "POST" }))).key as string;
  const f = text("f\n");
  const first = commit(idOf(t.base), [["f", f]], "feat");
  assert.equal((await t.ask("/o/r/push/feat?after=0", { method: "POST", body: frame(first, f), key: w2 })).status, 200);
  const x = text("x\n");
  const sent = commit(idOf(t.base), [["x", x]], "x");
  const onDev = (await body(await t.ask("/o/r/push/dev?after=2", { method: "POST", body: frame(sent, x), key: w2 }))).commits as string[];
  const onFeat = (await body(await t.ask("/o/r/push/feat?after=1", { method: "POST", body: frame(sent, x), key: w2 }))).commits as string[];
  assert.notEqual(onDev[0], onFeat[0]);
  for (let i = 0; i < 3; i++) {
    const p = await body(await t.ask(`/o/r/provenance/${hex(idOf(sent))}`, { key: t.worker }));
    assert.equal(p.ref, "dev", "the first landing, every time");
    assert.deepEqual((p.landings as Json[]).map((l) => [l.ref, l.landed]), [["dev", onDev[0]], ["feat", onFeat[0]]]);
  }
  // Asked by where it landed, that landing, and the others beside it.
  const byFeat = await body(await t.ask(`/o/r/provenance/${onFeat[0]}`, { key: t.worker }));
  assert.equal(byFeat.ref, "feat");
  assert.equal((byFeat.landings as Json[]).length, 2);
});

test("a commit sent to more refs than are shown lists the first of its landings and says how many there are", async () => {
  // Sixty-seventh round: provenance listed every landing, 2.23 MB for 6,000 refs, and would pass
  // the 32 MiB that may cross from the object at some 90,000.
  const t = await team();
  const x = text("x\n");
  const sent = commit(idOf(t.base), [["x", x]], "x");
  const n = LANDINGS_SHOWN + 3;
  const landed: string[] = [];
  for (let i = 0; i < n; i++) {
    const f = text(`f${i}\n`);
    const first = commit(idOf(t.base), [[`f${i}`, f]], `feat ${i}`);
    assert.equal((await t.ask(`/o/r/push/r${i}?after=0`, { method: "POST", body: frame(first, f), key: t.worker })).status, 200);
    const on = await t.ask(`/o/r/push/r${i}?after=1`, { method: "POST", body: frame(sent, x), key: t.worker });
    assert.equal(on.status, 200, await on.clone().text());
    landed.push(((await body(on)).commits as string[])[0]!);
  }
  for (const asked of [hex(idOf(sent)), landed[n - 1]!]) {
    const p = await body(await t.ask(`/o/r/provenance/${asked}`, { key: t.worker }));
    assert.equal((p.landings as Json[]).length, LANDINGS_SHOWN, asked);
    assert.equal(p.landingsCount, n, asked);
    assert.equal(p.landed, asked === landed[n - 1] ? landed[n - 1] : landed[0]);
  }
});

test("a commit that landed as another and was then sent on itself names where it went next", async () => {
  // Sixty-fourth round: X landed on dev as X', a writer that synced dev sent X' to feat, where it
  // landed as X''; asked of X', provenance said only that X had landed as it on dev.
  const t = await team();
  const f = text("f\n");
  const onFeat = commit(idOf(t.dev[1]!), [["f", f]], "feat");
  assert.equal((await t.ask("/o/r/push/feat?after=0", { method: "POST", body: frame(onFeat, f), key: t.worker })).status, 200);
  const x = text("x\n");
  const sent = commit(idOf(t.dev[0]!), [["x", x]], "x");
  const landed = (await body(await t.ask("/o/r/push/dev?after=1", { method: "POST", body: frame(sent, x), key: t.worker }))).commits as string[];
  const since = (await body(await t.ask("/o/r/since/dev?after=0", { key: t.worker }))).since as Json[];
  const bytes = Uint8Array.from((since.find((c) => c.id === landed[0])!.bytes as string).match(/../g)!.map((b) => parseInt(b, 16)));
  const again = (await body(await t.ask("/o/r/push/feat?after=1", { method: "POST", body: frame(bytes, x), key: t.worker }))).commits as string[];
  assert.notEqual(again[0], landed[0]);
  const p = await body(await t.ask(`/o/r/provenance/${landed[0]}`, { key: t.worker }));
  assert.equal(p.submitted, hex(idOf(sent)));
  assert.equal(p.ref, "dev");
  assert.deepEqual((p.sent as Json[]).map((l) => [l.ref, l.landed]), [["feat", again[0]]]);
  // One that was never sent on has nothing there.
  const other = await body(await t.ask(`/o/r/provenance/${again[0]}`, { key: t.worker }));
  assert.equal(other.submitted, landed[0]);
  assert.deepEqual(other.sent, []);
});

test("a pin asked again as it was is answered as it was, with no second candidate", async () => {
  // Sixty-fourth round: the same pin sent twice made candidates 1 and 2, and two `pinned` events,
  // so that checkers following the events checked one commit twice.
  const t = await team();
  const first = await body(await t.pin(t.dev[0]!));
  const again = await t.pin(t.dev[0]!);
  assert.equal(again.status, 200, await again.clone().text());
  const second = await body(again);
  assert.equal(second.candidate, first.candidate);
  assert.equal(second.again, true);
  const events = (await body(await t.ask("/o/r/events/all?after=0", { key: t.worker }))).events as Json[];
  assert.equal(events.filter((e) => e.kind === "pinned").length, 1);
  // Another commit, or another policy, is another candidate.
  const other = await body(await t.pin(t.dev[1]!));
  assert.notEqual(other.candidate, first.candidate);
});

test("what a candidate answers is bounded however many checks it has, and says how many", async () => {
  // Sixty-sixth round: a candidate's answer listed every check recorded on it, about 200 bytes
  // each, so that checks enough made it more than may cross from the repository's object.
  const t = await team();
  const candidate = (await body(await t.pin(t.dev[0]!))).candidate;
  const many = CHECKS_SHOWN + 6;
  for (let i = 0; i < many; i++) assert.equal((await t.check(candidate, i === many - 1 ? "pass" : "fail", { attempt: `a${i}` })).status, 200);
  const read = await body(await t.ask(`/o/r/candidate/${candidate}`, { key: t.worker }));
  const checks = read.checks as Json[];
  assert.equal(checks.length, CHECKS_SHOWN);
  assert.equal(read.checked, many);
  // The newest are the ones shown, in the order they were recorded.
  assert.equal(checks[0]!.attempt, `a${many - CHECKS_SHOWN}`);
  assert.equal(checks.at(-1)!.attempt, `a${many - 1}`);
  assert.equal((await t.promote(candidate)).status, 200);
});

test("a sending withdrawn while a ref is under its rule does not land once the rule is taken away", async () => {
  const t = await team();
  const content = text("held\n");
  const held = commit(idOf(t.base), [["h", content]], "held");
  const sending = "cd".repeat(16);
  const withdrawn = await t.ask(`/o/r/withdraw/main?sent=${hex(idOf(held))}&sending=${sending}`, { method: "POST", key: t.worker });
  assert.equal(withdrawn.status, 200, await withdrawn.clone().text());
  assert.deepEqual(await body(withdrawn), { withdrawn: true });
  assert.equal((await t.ask(`/o/r/rule/main`, { method: "DELETE" })).status, 204);
  const arrived = await t.ask(`/o/r/push/main?after=1&sending=${sending}`, { method: "POST", body: frame(held, content), key: t.worker });
  assert.equal(arrived.status, 409, await arrived.clone().text());
  assert.equal((await body(arrived)).status, "withdrawn");
  assert.equal(await t.tip("main"), hex(idOf(t.base)));
  // A key that may only read withdraws nothing.
  const reader = (await body(await t.ask(`/o/r/keys/r1?may=read`, { method: "POST" }))).key as string;
  const refused = await t.ask(`/o/r/withdraw/main?sent=${hex(idOf(held))}&sending=${"ef".repeat(16)}`, { method: "POST", key: reader });
  assert.equal(refused.status, 403);
});
