// The mirror (`docs/artifacts.md`, "The mirror"): a repository's refs pushed by its object to an
// Artifacts repository, on an alarm, after pushes to the nv server land. Against the stand-in made
// of real Git (`./standin.ts`); each way a run is killed, refused or finds the ref moved.
import assert from "node:assert/strict";
import { test } from "node:test";
import { type Asked, binding, commit, frame, harness, type Minted, text } from "./standin.ts";
import { blobIdOf, encode, idOf } from "../src/commit.ts";

const { commitShas } = await import("../src/git.ts");
const mirror = await import("../src/mirror.ts");

const minted: Minted[] = [];
const { ask, git, bare, standIn, nvPush, object, reading } = harness({ ARTIFACTS: binding(minted) });

const asked: Asked[] = [];
/// What the stand-in is asked, and what it does before it answers: set by each test.
let before: (request: Request) => void = () => {};
let answer: ((request: Request, real: (r: Request) => Promise<Response>) => Promise<Response>) | null = null;
const real = standIn(asked, (r) => before(r));
mirror.transport.fetch = (request: Request) => (answer ? answer(request, real) : real(request));

const shaOf = async (name: string, tip: Uint8Array, id = tip) => (await commitShas(reading(name), tip, [id])).get(Buffer.from(id).toString("hex"))!;
const on = async (name: string) => {
  const r = await ask(`/o/${name}/mirror/all?to=${name}`, { method: "PUT" });
  assert.equal(r.status, 200, await r.clone().text());
  return r.json();
};
const state = async (name: string) => (await (await ask(`/o/${name}/mirror/all`)).json()) as { to: string; refs: Record<string, { sent: string | null; due: boolean; stopped: Record<string, unknown> | null }> };
/// When the object's alarm is set for, or null.
const alarm = (name: string) => (object(name) as unknown as { ctx: { storage: { alarm: number | null } } }).ctx.storage.alarm;
const sqlOf = (name: string) => (object(name) as unknown as { ctx: { storage: { sql: { exec(q: string, ...a: unknown[]): { toArray(): Record<string, unknown>[] } } } } }).ctx.storage.sql;
/// The alarm going off at the time it was set for: the runtime takes it away as it calls the object.
const run = (name: string) => {
  (object(name) as unknown as { ctx: { storage: { alarm: number | null } } }).ctx.storage.alarm = null;
  sqlOf(name).exec("UPDATE mirror SET alarm = ? WHERE alarm > ?", Date.now(), Date.now());
  return (object(name) as unknown as { alarm(): Promise<void> }).alarm();
};
/// When the last run started.
const ran = (name: string) => sqlOf(name).exec("SELECT ran FROM mirror").toArray()[0]!.ran as number;
/// A key of the repository that may read it, and nothing more.
const reader = async (name: string) => `Bearer ${((await (await ask(`/o/${name}/keys/reader?may=read`, { method: "POST" })).json()) as { key: string }).key}`;
const posts = () => asked.filter((a) => a.method === "POST").length;
const events = async (name: string) => ((await (await ask(`/o/${name}/events/all?after=0`)).json()) as { events: { kind: string; [k: string]: unknown }[] }).events;

test("a push that lands makes its ref due, and the run pushes it to the Artifacts repository", async () => {
  const path = bare("one");
  const first = await nvPush("one", "main", [[["a.txt", "a\n"]]]);
  await on("one");
  assert.deepEqual((await state("one")).refs.main, { sent: null, due: true, stopped: null });
  assert.ok(alarm("one") !== null);
  const pushedBefore = posts();
  await run("one");
  assert.equal(posts() - pushedBefore, 1);
  const tip = git(["rev-parse", "main"], path);
  assert.deepEqual((await state("one")).refs.main, { sent: tip, due: false, stopped: null });
  assert.equal(alarm("one"), null);

  // A push after: due again, the alarm no sooner than a second after the last run.
  const at = Date.now();
  const second = await nvPush("one", "main", [[["b.txt", "b\n"]]], first.at);
  assert.equal((await state("one")).refs.main!.due, true);
  assert.ok(alarm("one")! >= ran("one") + mirror.MIRROR_EVERY_MS, `${alarm("one")} is less than a second after the run at ${ran("one")}`);
  assert.ok(alarm("one")! <= at + mirror.MIRROR_EVERY_MS + 50);
  await run("one");
  assert.equal(git(["rev-parse", "main"], path), await shaOf("one", second.at.id));
  assert.equal(git(["fsck", "--strict", "--no-dangling"], path), "");
  // One write token, minted once and held, for the repository it pushes to.
  assert.deepEqual(minted.filter((m) => m.name === "one"), [{ name: "one", scope: "write", ttl: mirror.MIRROR_TOKEN_TTL_S }]);
  for (const a of asked.filter((a) => a.url.startsWith("/git/one.git"))) assert.equal(a.authorization, "Bearer art_v2_one_1");
});

test("a ref with merges is pushed with every parent, and its side commits with it", async () => {
  const path = bare("merges");
  const base = await nvPush("merges", "main", [[["a.txt", "a\n"]]]);
  await on("merges");
  await run("merges");
  const s = base.at.id;
  const x = commit(s, [["side.txt", "x\n"]], "side");
  const y = commit(s, [["a.txt", "a, on the line\n"]], "on the line");
  const m = encode({ parents: [idOf(y), idOf(x)], rest: text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nmerged\n"), changes: [{ path: text("side.txt"), entry: { mode: 0o100644, id: blobIdOf(text("x\n")) } }] });
  const r = await ask(`/o/merges/push/main?after=1&commits=3`, { method: "POST", body: frame(x, y, m, text("x\n"), text("a, on the line\n")) });
  assert.equal(r.status, 200, await r.clone().text());
  await run("merges");
  assert.equal(git(["rev-parse", "main"], path), await shaOf("merges", idOf(m)));
  assert.equal(git(["rev-parse", "main^2"], path), await shaOf("merges", idOf(m), idOf(x)));
  assert.equal(git(["rev-parse", "main^1"], path), await shaOf("merges", idOf(m), idOf(y)));
  assert.equal(git(["fsck", "--strict", "--no-dangling"], path), "");
});

test("pushes that land before a run are one push to Artifacts, and comm is not mirrored", async () => {
  const path = bare("many");
  let at = await nvPush("many", "main", [[["a.txt", "a\n"]]]);
  // `comm` holds issues and pull requests, read through `gh`: never mirrored, set or pushed to.
  const notes = await nvPush("many", "comm", [[["notes.txt", "n\n"]]]);
  await on("many");
  await nvPush("many", "comm", [[["notes.txt", "m\n"]]], notes.at);
  for (let i = 0; i < 5; i++) at = await nvPush("many", "main", [[[`f${i}`, `${i}\n`]]], at.at);
  const pushedBefore = posts();
  await run("many");
  assert.equal(posts() - pushedBefore, 1);
  assert.equal(git(["rev-list", "--count", "main"], path), "6");
  assert.deepEqual(Object.keys((await state("many")).refs), ["main"]);
  assert.equal(git(["for-each-ref", "--format=%(refname)"], path), "refs/heads/main");
});

test("a ref that moves while a run pushes it stays due, and the alarm is set for the next run", async () => {
  const path = bare("during");
  const first = await nvPush("during", "main", [[["a.txt", "a\n"]]]);
  await on("during");
  let later: Awaited<ReturnType<typeof nvPush>> | null = null;
  answer = async (request, real) => {
    if (request.method === "POST" && !later) later = await nvPush("during", "main", [[["b.txt", "b\n"]]], first.at);
    return real(request);
  };
  await run("during");
  answer = null;
  assert.equal(git(["rev-parse", "main"], path), await shaOf("during", first.at.id));
  assert.equal((await state("during")).refs.main!.due, true);
  assert.ok(alarm("during") !== null);
  await run("during");
  assert.equal(git(["rev-parse", "main"], path), await shaOf("during", later!.at.id));
  assert.equal((await state("during")).refs.main!.due, false);
});

test("a push whose answer was lost is taken as landed from the advertisement, and not sent again", async () => {
  const path = bare("lost");
  await nvPush("lost", "main", [[["a.txt", "a\n"]]]);
  await on("lost");
  // Artifacts takes the push; the answer never comes back.
  answer = async (request, real) => {
    const r = await real(request);
    if (request.method === "POST") throw new Error("the connection was reset");
    return r;
  };
  await run("lost");
  answer = null;
  const tip = git(["rev-parse", "main"], path);
  const s = (await state("lost")).refs.main!;
  assert.equal(s.sent, null);
  assert.equal(s.due, true);
  // Asked again later, not at once.
  assert.ok(alarm("lost")! > Date.now());
  const pushedBefore = posts();
  await run("lost");
  assert.equal(posts() - pushedBefore, 0);
  assert.deepEqual((await state("lost")).refs.main, { sent: tip, due: false, stopped: null });
});

test("a ref somebody else moved, even back to an older commit of nv's, is diverged: nothing is pushed until the server's key says so", async () => {
  const path = bare("back");
  const first = await nvPush("back", "main", [[["a.txt", "a\n"]], [["a.txt", "b\n"]]]);
  await on("back");
  await run("back");
  const older = await shaOf("back", first.at.id, first.ids[0]!);
  git(["update-ref", "refs/heads/main", older], path);
  const more = await nvPush("back", "main", [[["c.txt", "c\n"]]], first.at);
  const pushedBefore = posts();
  await run("back");
  assert.equal(posts() - pushedBefore, 0);
  assert.equal(git(["rev-parse", "main"], path), older);
  const s = (await state("back")).refs.main!;
  assert.deepEqual(s.stopped, { kind: "diverged", found: older });
  assert.ok((await events("back")).some((e) => e.kind === "mirror" && e.ref === "main" && e.to === "back" && (e.stopped as { kind: string }).kind === "diverged"));
  // The push answer says so too, and a run while it is stopped pushes nothing.
  const after = await nvPush("back", "main", [[["d.txt", "d\n"]]], more.at);
  assert.deepEqual((after.answer.mirror as { stopped: unknown }).stopped, { kind: "diverged", found: older });
  await run("back");
  assert.equal(posts() - pushedBefore, 0);

  // Only the server's key starts it again, from where the ref was found.
  const read = await reader("back");
  assert.equal((await ask(`/o/back/mirror/main?to=back&found=${older}`, { method: "POST", headers: { authorization: read } })).status, 403);
  assert.equal((await ask(`/o/back/mirror/all`, { headers: { authorization: read } })).status, 200);
  // It names the destination and the commit found there, as the server's key saw them: a stop
  // other than the one looked at is not started again.
  assert.equal((await ask(`/o/back/mirror/main`, { method: "POST" })).status, 400);
  assert.equal((await ask(`/o/back/mirror/main?to=elsewhere&found=${older}`, { method: "POST" })).status, 409);
  assert.equal((await ask(`/o/back/mirror/main?to=back&found=${"0".repeat(40)}`, { method: "POST" })).status, 409);
  assert.equal((await ask(`/o/back/mirror/main?to=back&found=none`, { method: "POST" })).status, 409);
  assert.ok((await state("back")).refs.main!.stopped);
  assert.equal((await ask(`/o/back/mirror/main?to=back&found=${older}`, { method: "POST" })).status, 200);
  await run("back");
  assert.equal(git(["rev-parse", "main"], path), await shaOf("back", after.at.id));
  assert.deepEqual((await state("back")).refs.main, { sent: git(["rev-parse", "main"], path), due: false, stopped: null });
});

test("a busy Artifacts is asked again after Retry-After, and the ref stays due", async () => {
  bare("busy");
  const busy = await nvPush("busy", "main", [[["a.txt", "a\n"]]]);
  await on("busy");
  answer = async (request, real) => (request.method === "POST" ? new Response(`{"errors":[{"code":10401}]}`, { status: 503, headers: { "retry-after": "30" } }) : real(request));
  const at = Date.now();
  await run("busy");
  answer = null;
  const s = (await state("busy")).refs.main!;
  assert.deepEqual(s, { sent: null, due: true, stopped: null });
  assert.ok(alarm("busy")! >= at + 30_000 && alarm("busy")! <= Date.now() + 30_000, `${alarm("busy")}`);
  // A push meanwhile does not bring it forward.
  const waiting = alarm("busy");
  await nvPush("busy", "main", [[["b.txt", "b\n"]]], busy.at);
  assert.equal(alarm("busy"), waiting);
  await run("busy");
  assert.equal((await state("busy")).refs.main!.due, false);
});

test("a commit past a push's limits stops the ref's mirror there, and says which", async () => {
  const path = bare("big");
  const { at } = await nvPush("big", "main", [[["a", "1\n"], ["b", "2\n"], ["c", "3\n"], ["d", "4\n"], ["e", "5\n"]]]);
  await on("big");
  mirror.transport.limits = { objects: 4, bytes: 64 << 20 };
  try {
    await run("big");
  } finally {
    mirror.transport.limits = undefined;
  }
  assert.deepEqual((await state("big")).refs.main!.stopped, { kind: "too large", commit: await shaOf("big", at.id), limit: "objects" });
  assert.equal(git(["for-each-ref"], path), "");
  assert.ok((await events("big")).some((e) => e.kind === "mirror" && (e.stopped as { kind: string }).kind === "too large"));
});

test("a mirror is set and taken back with the server's key alone, and a run after it is taken back does nothing", async () => {
  bare("off");
  await nvPush("off", "main", [[["a.txt", "a\n"]]]);
  const read = await reader("off");
  assert.equal((await ask(`/o/off/mirror/all?to=off`, { method: "PUT", headers: { authorization: read } })).status, 403);
  assert.equal((await ask(`/o/off/mirror/all`, { method: "DELETE", headers: { authorization: read } })).status, 403);
  assert.equal((await ask(`/o/off/mirror/all?to=a/b`, { method: "PUT" })).status, 400);
  await on("off");
  assert.equal((await ask(`/o/off/mirror/all`, { method: "DELETE" })).status, 204);
  const pushedBefore = asked.length;
  await run("off");
  assert.equal(asked.length, pushedBefore);
  assert.equal((await ask(`/o/off/mirror/all`)).status, 404);
});

test("an alarm written down and never set, the object killed before it was, is set by the next push", async () => {
  const path = bare("lapsed");
  const first = await nvPush("lapsed", "main", [[["a.txt", "a\n"]]]);
  await on("lapsed");
  // Killed after the write and before the alarm: the table says one is set, and none is.
  const o = object("lapsed") as unknown as { ctx: { storage: { alarm: number | null; sql: { exec(q: string, ...a: unknown[]): unknown } } } };
  o.ctx.storage.sql.exec("UPDATE mirror SET alarm = ?", Date.now() - 2 * 60_000);
  o.ctx.storage.alarm = null;
  const more = await nvPush("lapsed", "main", [[["b.txt", "b\n"]]], first.at);
  assert.ok(alarm("lapsed") !== null);
  await run("lapsed");
  assert.equal(git(["rev-parse", "main"], path), await shaOf("lapsed", more.at.id));
});

test("a busy answer to the advertisement after a lost answer keeps what was sent: the next run finds it landed", async () => {
  const path = bare("adlost");
  await nvPush("adlost", "main", [[["a.txt", "a\n"]]]);
  await on("adlost");
  answer = async (request, real) => {
    const r = await real(request);
    if (request.method === "POST") throw new Error("the connection was reset");
    return r;
  };
  await run("adlost");
  answer = async () => new Response("busy", { status: 503 });
  await run("adlost");
  answer = null;
  await run("adlost");
  assert.deepEqual((await state("adlost")).refs.main, { sent: git(["rev-parse", "main"], path), due: false, stopped: null });
});

test("Retry-After: 0 is no sooner than a second after the run", async () => {
  bare("zero");
  await nvPush("zero", "main", [[["a.txt", "a\n"]]]);
  await on("zero");
  answer = async () => new Response("busy", { status: 503, headers: { "retry-after": "0" } });
  await run("zero");
  answer = null;
  assert.ok(alarm("zero")! >= ran("zero") + mirror.MIRROR_EVERY_MS, `${alarm("zero")} vs ${ran("zero")}`);
});

test("a push that lands while a run waits on a busy Artifacts does not hold the run to sooner than Retry-After", async () => {
  bare("late");
  const first = await nvPush("late", "main", [[["a.txt", "a\n"]]]);
  await on("late");
  answer = async () => {
    await nvPush("late", "main", [[["b.txt", "b\n"]]], first.at);
    return new Response("busy", { status: 503, headers: { "retry-after": "30" } });
  };
  const at = Date.now();
  await run("late");
  answer = null;
  assert.ok(alarm("late")! >= at + 30_000, `${alarm("late")} is sooner than ${at + 30_000}`);
});

test("a ref named `all` is started again like any other", async () => {
  const path = bare("refall");
  await nvPush("refall", "all", [[["a.txt", "a\n"]]]);
  await on("refall");
  git(["update-ref", "refs/heads/all", git(["commit-tree", "4b825dc642cb6eb9a060e54bf8d69288fbee4904", "-m", "theirs"], path)], path);
  await run("refall");
  const found = (await state("refall")).refs.all!.stopped as { found: string };
  assert.equal((await ask(`/o/refall/mirror/all?to=refall&found=${found.found}`, { method: "POST" })).status, 200);
  assert.equal((await state("refall")).refs.all!.stopped, null);
});

test("a ref named `__proto__` is in the mirror's state like any other", async () => {
  bare("proto");
  await nvPush("proto", "__proto__", [[["a.txt", "a\n"]]]);
  await on("proto");
  assert.deepEqual(Object.keys((await state("proto")).refs), ["__proto__"]);
});

test("a mirror set elsewhere while a run talks to Artifacts: the run sends nothing more, and what it heard is not taken for the new one", async () => {
  bare("from");
  bare("to");
  await nvPush("from", "main", [[["a.txt", "a\n"]]]);
  await on("from");
  // Retargeted while the advertisement is asked: no push is sent to the old one.
  answer = async (request, real) => {
    if (request.method === "GET") await ask(`/o/from/mirror/all?to=to`, { method: "PUT" });
    return real(request);
  };
  let pushedBefore = posts();
  await run("from");
  assert.equal(posts() - pushedBefore, 0);
  assert.deepEqual((await state("from")).refs.main, { sent: null, due: true, stopped: null });

  // Retargeted while the push is answered: the answer is the old one's, not the new one's.
  await ask(`/o/from/mirror/all?to=from`, { method: "PUT" });
  answer = async (request, real) => {
    const r = await real(request);
    if (request.method === "POST") await ask(`/o/from/mirror/all?to=to`, { method: "PUT" });
    return r;
  };
  pushedBefore = posts();
  await run("from");
  answer = null;
  assert.equal(posts() - pushedBefore, 1);
  assert.deepEqual((await state("from")).refs.main, { sent: null, due: true, stopped: null });

  // Taken back while the advertisement is asked: nothing sent, nothing kept.
  answer = async (request, real) => {
    if (request.method === "GET") await ask(`/o/from/mirror/all`, { method: "DELETE" });
    return real(request);
  };
  pushedBefore = posts();
  await run("from");
  answer = null;
  assert.equal(posts() - pushedBefore, 0);
  assert.equal((await ask(`/o/from/mirror/all`)).status, 404);
});

test("a push sent again after its answer was lost says the mirror stopped, and sets an alarm that was lost", async () => {
  const path = bare("replay");
  const first = await nvPush("replay", "main", [[["a.txt", "a\n"]]]);
  await on("replay");
  await run("replay");
  git(["update-ref", "refs/heads/main", git(["commit-tree", "4b825dc642cb6eb9a060e54bf8d69288fbee4904", "-m", "theirs"], path)], path);
  const second = await nvPush("replay", "main", [[["b.txt", "b\n"]]], first.at);
  await run("replay");
  assert.ok((await state("replay")).refs.main!.stopped);
  const again = await nvPush("replay", "main", [[["b.txt", "b\n"]]], first.at);
  assert.equal(again.answer.commit, second.answer.commit);
  assert.ok((again.answer.mirror as { stopped: unknown } | undefined)?.stopped, JSON.stringify(again.answer));

  // Started again, and the alarm lost: a push sent again sets it.
  const found = (await state("replay")).refs.main!.stopped as { found: string };
  assert.equal((await ask(`/o/replay/mirror/main?to=replay&found=${found.found}`, { method: "POST" })).status, 200);
  sqlOf("replay").exec("UPDATE mirror SET alarm = ?", Date.now() - 2 * 60_000);
  (object("replay") as unknown as { ctx: { storage: { alarm: number | null } } }).ctx.storage.alarm = null;
  await nvPush("replay", "main", [[["b.txt", "b\n"]]], first.at);
  assert.ok(alarm("replay") !== null);
});
