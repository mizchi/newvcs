// Following Git's writes (`docs/artifacts.md`, "Following Git's writes"): a Git writer's push to the
// Artifacts repository a ref is mirrored to, taken in by the nv server when it is a fast-forward of
// one line of commits on what Artifacts was known to have. Against the stand-in made of real Git
// (`./standin.ts`): Git's commits keep their ids on the nv server, and anything else is refused with
// nothing landed.
import assert from "node:assert/strict";
import { writeFileSync, mkdirSync, symlinkSync, chmodSync, rmSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { execFileSync } from "node:child_process";
import { type Asked, binding, GIT_ENV, harness, type Minted } from "./standin.ts";

const { commitShas } = await import("../src/git.ts");
const mirror = await import("../src/mirror.ts");
const follow_ = await import("../src/follow.ts");

const minted: Minted[] = [];
const { ask, dir, git, bare, standIn, nvPush, object, reading } = harness({ ARTIFACTS: binding(minted) });
const asked: Asked[] = [];
mirror.transport.fetch = standIn(asked);

const hexOf = (id: Uint8Array) => Buffer.from(id).toString("hex");
const shaOf = async (name: string, tip: Uint8Array) => (await commitShas(reading(name), tip, [tip])).get(hexOf(tip))!;
const sqlOf = (name: string) => (object(name) as unknown as { ctx: { storage: { sql: { exec(q: string, ...a: unknown[]): { toArray(): Record<string, unknown>[] } } } } }).ctx.storage.sql;
const run = (name: string) => {
  (object(name) as unknown as { ctx: { storage: { alarm: number | null } } }).ctx.storage.alarm = null;
  sqlOf(name).exec("UPDATE mirror SET alarm = ? WHERE alarm > ?", Date.now(), Date.now());
  return (object(name) as unknown as { alarm(): Promise<void> }).alarm();
};
const state = async (name: string) => (await (await ask(`/o/${name}/mirror/all`)).json()) as { refs: Record<string, { sent: string | null; due: boolean; stopped: Record<string, unknown> | null }> };
const tipOf = async (name: string) => (await (await ask(`/o/${name}/refs/main`)).json()) as { tip: string; seq: number };
const follow = (name: string, ref = "main", headers: Record<string, string> = {}) => ask(`/o/${name}/follow/${ref}`, { method: "POST", headers });

/// A repository on the nv server, mirrored, its `main` pushed to the stand-in: the bare repository
/// a Git writer pushes to, and where nv's ref is.
async function mirrored(name: string) {
  const path = bare(name);
  const first = await nvPush(name, "main", [[["a.txt", "a\n"], ["keep/k.txt", "k\n"]], [["a.txt", "a, again\n"], ["b.txt", "b\n"]]]);
  const on = await ask(`/o/${name}/mirror/all?to=${name}`, { method: "PUT" });
  assert.equal(on.status, 200, await on.clone().text());
  await run(name);
  assert.equal(git(["rev-parse", "main"], path), await shaOf(name, first.at.id));
  return { path, at: first.at };
}

let clones = 0;
/// A Git writer's clone of the stand-in's repository.
function writer(path: string): string {
  const work = join(dir, `writer-${++clones}`);
  git(["clone", "-q", "-b", "main", path, work]);
  return work;
}
const put = (work: string, file: string, text: string) => {
  mkdirSync(join(work, file, ".."), { recursive: true });
  writeFileSync(join(work, file), text);
};
const commitAll = (work: string, message: string) => {
  git(["add", "-A"], work);
  git(["commit", "-q", "-m", message], work);
};

test("a Git writer's fast-forward is taken in: nv's ref has Git's commits under Git's ids, and the mirror goes on from there", async () => {
  const { path, at } = await mirrored("ff");
  const work = writer(path);
  put(work, "c.txt", "c\n");
  put(work, "deep/er/d.txt", "d\n");
  commitAll(work, "two files");
  chmodSync(join(work, "c.txt"), 0o755);
  symlinkSync("c.txt", join(work, "link"));
  rmSync(join(work, "b.txt"));
  commitAll(work, "a mode, a link, a removal");
  // A content nv's history has and the tip before did not: Git sends none of it, as it is behind
  // what nv has.
  put(work, "a.txt", "a\n");
  commitAll(work, "a.txt as it first was");
  git(["push", "-q", "origin", "main"], work);
  const gitTip = git(["rev-parse", "main"], path);

  const r = await follow("ff");
  assert.equal(r.status, 200, await r.clone().text());
  const answer = (await r.json()) as { followed: number; tip: string; commit: string };
  assert.equal(answer.followed, 3);
  assert.equal(answer.tip, gitTip);
  const now = await tipOf("ff");
  assert.equal(now.seq, at.seq + 3);
  assert.equal(now.tip, answer.commit);
  // Each commit has Git's id, worked out by the nv server from what it holds.
  const shas = git(["rev-list", "--reverse", `${await shaOf("ff", at.id)}..main`], path).split("\n");
  const ids = ((await (await ask(`/o/ff/log/main?after=${at.seq}`)).json()) as { id: string }[]).map((c) => c.id);
  assert.equal(ids.length, 3);
  for (const [i, id] of ids.entries()) assert.equal(await shaOf("ff", Buffer.from(id, "hex")), shas[i], `commit ${i + 1}`);
  // The mirror knows Artifacts has it, and pushes what nv's writers push next as a fast-forward.
  assert.deepEqual((await state("ff")).refs.main, { sent: gitTip, due: true, stopped: null });
  const next = await nvPush("ff", "main", [[["e.txt", "e\n"]]], { id: Buffer.from(now.tip, "hex"), seq: now.seq });
  await run("ff");
  assert.equal(git(["rev-parse", "main"], path), await shaOf("ff", next.at.id));
  assert.equal(git(["rev-parse", "main~1"], path), gitTip);
  assert.equal(git(["fsck", "--strict", "--no-dangling"], path), "");
  // Followed again, nothing is new.
  const again = await follow("ff");
  assert.equal(again.status, 200);
  assert.equal(((await again.json()) as { followed: number }).followed, 0);
});

test("a ref nv's writers moved past what Artifacts has is not followed: merging is not built, and nothing lands", async () => {
  const { path, at } = await mirrored("moved");
  await nvPush("moved", "main", [[["n.txt", "nv's\n"]]], at);
  const work = writer(path);
  put(work, "g.txt", "git's\n");
  commitAll(work, "git's");
  git(["push", "-q", "origin", "main"], work);
  const before = await tipOf("moved");
  const r = await follow("moved");
  assert.equal(r.status, 409, await r.clone().text());
  assert.match(((await r.json()) as { error: string }).error, /moved past/);
  assert.deepEqual(await tipOf("moved"), before);
});

test("a Git writer's merges are taken in whole: the line of first parents is the ref's, each merge's side commits are its own, and Git's ids are kept", async () => {
  const { path, at } = await mirrored("merges");
  const work = writer(path);
  git(["checkout", "-q", "-b", "side"], work);
  put(work, "s.txt", "s\n");
  commitAll(work, "side one");
  put(work, "s.txt", "s, again\n");
  put(work, "keep/s.txt", "s below\n");
  commitAll(work, "side two");
  git(["checkout", "-q", "main"], work);
  put(work, "m.txt", "m\n");
  commitAll(work, "main");
  git(["merge", "-q", "--no-ff", "-m", "merged", "side"], work);
  put(work, "after.txt", "after\n");
  commitAll(work, "after the merge");
  git(["push", "-q", "origin", "main"], work);
  const gitTip = git(["rev-parse", "main"], path);

  let r = await follow("merges");
  assert.equal(r.status, 200, await r.clone().text());
  assert.equal(((await r.json()) as { followed: number }).followed, 3);
  let now = await tipOf("merges");
  assert.equal(now.seq, at.seq + 3);
  // Git's id of the tip names every commit below it, every parent of each.
  assert.equal(await shaOf("merges", Buffer.from(now.tip, "hex")), gitTip);
  const line = ((await (await ask(`/o/merges/log/main?after=${at.seq}`)).json()) as { id: string }[]).map((c) => c.id);
  const sides = (await (await ask(`/o/merges/sides/${line[1]}`)).json()) as { sides: { id: string }[] };
  assert.equal(sides.sides.length, 2);
  assert.equal(await shaOf("merges", Buffer.from(sides.sides[1]!.id, "hex")), git(["rev-parse", "main~1^2"], path));
  assert.deepEqual((await state("merges")).refs.main, { sent: gitTip, due: true, stopped: null });

  // A second merge, of a line on a side commit the ref has: only what is new comes.
  git(["checkout", "-q", "-b", "again", "side"], work);
  put(work, "t.txt", "t\n");
  commitAll(work, "on the side");
  git(["checkout", "-q", "main"], work);
  git(["merge", "-q", "--no-ff", "-m", "merged again", "again"], work);
  git(["push", "-q", "origin", "main"], work);
  r = await follow("merges");
  assert.equal(r.status, 200, await r.clone().text());
  now = await tipOf("merges");
  assert.equal(await shaOf("merges", Buffer.from(now.tip, "hex")), git(["rev-parse", "main"], path));
  assert.equal(((await (await ask(`/o/merges/sides/${now.tip}`)).json()) as { sides: unknown[] }).sides.length, 1);

  // The mirror goes on from there, as a fast-forward.
  const next = await nvPush("merges", "main", [[["e.txt", "e\n"]]], { id: Buffer.from(now.tip, "hex"), seq: now.seq });
  await run("merges");
  assert.equal(git(["rev-parse", "main"], path), await shaOf("merges", next.at.id));
  assert.equal(git(["fsck", "--strict", "--no-dangling"], path), "");
});

test("a merge whose first parents do not go back to what Artifacts had is not followed, and nothing lands", async () => {
  const { path, at } = await mirrored("first");
  const before = await tipOf("first");
  // A line of the writer's own, on the commit before, that merged the ref in: the ref's commit is
  // its second parent.
  const work = writer(path);
  git(["checkout", "-q", "-b", "topic", (await shaOf("first", at.id)) + "~1"], work);
  put(work, "t.txt", "t\n");
  commitAll(work, "topic");
  git(["merge", "-q", "--no-ff", "-m", "main merged into topic", "main"], work);
  git(["push", "-q", "origin", "topic:main"], work);
  const r = await follow("first");
  assert.equal(r.status, 409, await r.clone().text());
  assert.match(((await r.json()) as { error: string }).error, /first parent/);
  assert.deepEqual(await tipOf("first"), before);
});

test("a side commit whose tree holds two names a case-folding file system takes for one is not followed, and nothing lands", async () => {
  const { path } = await mirrored("folds");
  const before = await tipOf("folds");
  const work = writer(path);
  git(["checkout", "-q", "-b", "side"], work);
  put(work, "Fold.txt", "upper\n");
  put(work, "fold.txt", "lower\n");
  commitAll(work, "two spellings");
  rmSync(join(work, "fold.txt"));
  commitAll(work, "one again");
  git(["checkout", "-q", "main"], work);
  git(["merge", "-q", "--no-ff", "-m", "merged", "side"], work);
  git(["push", "-q", "origin", "main"], work);
  const r = await follow("folds");
  assert.equal(r.status, 409, await r.clone().text());
  assert.match(((await r.json()) as { error: string }).error, /case|one name|fold/);
  assert.deepEqual(await tipOf("folds"), before);
});

test("a history rewritten and a ref taken away are not followed, and nothing lands", async () => {
  const { path, at } = await mirrored("lines");
  const before = await tipOf("lines");
  // A history that does not stand on what Artifacts had.
  let work = writer(path);
  git(["reset", "-q", "--hard", (await shaOf("lines", at.id)) + "~1"], work);
  put(work, "r.txt", "r\n");
  commitAll(work, "rewritten");
  git(["push", "-q", "--force", "origin", "main"], work);
  let r = await follow("lines");
  assert.equal(r.status, 409, await r.clone().text());
  assert.match(((await r.json()) as { error: string }).error, /not on what Artifacts had/);
  assert.deepEqual(await tipOf("lines"), before);
  // Taken away.
  git(["update-ref", "-d", "refs/heads/main"], path);
  r = await follow("lines");
  assert.equal(r.status, 409, await r.clone().text());
  assert.deepEqual(await tipOf("lines"), before);
});

test("a Git commit nv may not take is refused where every push is checked, and nothing of the push lands", async () => {
  const { path } = await mirrored("checked");
  const before = await tipOf("checked");
  // A name a file system takes for another the ref has: `A.TXT` beside `a.txt`.
  let work = writer(path);
  put(work, "fine.txt", "fine\n");
  commitAll(work, "a fine commit first");
  put(work, "A.TXT", "a in capitals\n");
  commitAll(work, "a name the ref has in another case");
  git(["push", "-q", "origin", "main"], work);
  let r = await follow("checked");
  assert.equal(r.status, 409, await r.clone().text());
  assert.match(((await r.json()) as { error: string }).error, /macOS and Windows take for/);
  assert.deepEqual(await tipOf("checked"), before);
  // A name no tree may have: `.nv`.
  git(["push", "-q", "--force", "origin", `${git(["rev-parse", "main~2"], work)}:main`], work);
  work = writer(path);
  put(work, ".nv/x", "x\n");
  commitAll(work, "nv's own name");
  git(["push", "-q", "origin", "main"], work);
  r = await follow("checked");
  assert.equal(r.status, 409, await r.clone().text());
  assert.match(((await r.json()) as { error: string }).error, /name no tree may have/);
  assert.deepEqual(await tipOf("checked"), before);
});

test("a Git commit whose tree nv would not give back is refused before anything is sent to land", async () => {
  const { path } = await mirrored("modes");
  const before = await tipOf("modes");
  const work = writer(path);
  // A file of mode 100664, as Git wrote in its first weeks: nv's tree for it would say 100644.
  const blob = git(["hash-object", "-w", "--stdin"], work);
  const parentTree = git(["rev-parse", "HEAD^{tree}"], work);
  const listed = git(["ls-tree", parentTree], work);
  const tree = execFileSync("git", ["mktree"], { cwd: work, env: GIT_ENV, input: `${listed}\n100664 blob ${blob}\told.txt\n`, encoding: "utf8", timeout: 60_000 }).trim();
  const made = execFileSync("git", ["commit-tree", tree, "-p", "HEAD", "-m", "an old mode"], { cwd: work, env: GIT_ENV, encoding: "utf8", timeout: 60_000 }).trim();
  git(["push", "-q", "origin", `${made}:main`], work);
  const r = await follow("modes");
  assert.equal(r.status, 409, await r.clone().text());
  assert.match(((await r.json()) as { error: string }).error, /not one nv gives back/);
  assert.deepEqual(await tipOf("modes"), before);
});

test("a ref whose mirror stopped as diverged at a Git writer's commit is followed, and its mirror goes on", async () => {
  const { path, at } = await mirrored("stopped");
  const work = writer(path);
  put(work, "w.txt", "w\n");
  commitAll(work, "git's");
  git(["push", "-q", "origin", "main"], work);
  const gitTip = git(["rev-parse", "main"], path);
  // A run finds the ref where nv did not put it.
  sqlOf("stopped").exec("UPDATE mirror_refs SET due = 1");
  await run("stopped");
  assert.deepEqual((await state("stopped")).refs.main!.stopped, { kind: "diverged", found: gitTip });
  const r = await follow("stopped");
  assert.equal(r.status, 200, await r.clone().text());
  assert.equal((await tipOf("stopped")).seq, at.seq + 1);
  assert.deepEqual((await state("stopped")).refs.main, { sent: gitTip, due: true, stopped: null });
  // Stopped where another writer moved it since: that one stop is not taken for this one.
  put(work, "v.txt", "v\n");
  commitAll(work, "git's again");
  git(["push", "-q", "origin", "main"], work);
  sqlOf("stopped").exec("UPDATE mirror_refs SET stopped = ? WHERE ref = 'main'", JSON.stringify({ kind: "refused", said: "something else" }));
  const refused = await follow("stopped");
  assert.equal(refused.status, 409, await refused.clone().text());
  assert.equal((await tipOf("stopped")).seq, at.seq + 1);
});

test("a ref whose mirror stopped as diverged where nv's writers went on is not followed, and stays stopped there", async () => {
  const { path, at } = await mirrored("both");
  const work = writer(path);
  put(work, "w.txt", "w\n");
  commitAll(work, "git's");
  git(["push", "-q", "origin", "main"], work);
  const gitTip = git(["rev-parse", "main"], path);
  await nvPush("both", "main", [[["n.txt", "n\n"]]], at);
  await run("both");
  assert.deepEqual((await state("both")).refs.main!.stopped, { kind: "diverged", found: gitTip });
  assert.equal((await follow("both")).status, 409);
  assert.deepEqual((await state("both")).refs.main!.stopped, { kind: "diverged", found: gitTip });
});

test("following is the server's key's to ask for, of a mirrored repository and ref", async () => {
  await mirrored("who");
  const key = ((await (await ask(`/o/who/keys/w?may=write`, { method: "POST" })).json()) as { key: string }).key;
  assert.equal((await follow("who", "main", { authorization: `Bearer ${key}` })).status, 403);
  assert.equal((await follow("who", "nothere")).status, 404);
  await nvPush("plain", "main", [[["a.txt", "a\n"]]]);
  assert.equal((await follow("plain")).status, 404);
});

test("a push with `ff=1` lands only on the tip, and is refused, unlanded, where the ref moved", async () => {
  const first = await nvPush("ffonly", "main", [[["a.txt", "a\n"]]]);
  await nvPush("ffonly", "main", [[["b.txt", "b\n"]]], first.at);
  const { commit, frame, text } = await import("./standin.ts");
  const late = commit(first.at.id, [["c.txt", "c\n"]], "late");
  const r = await ask(`/o/ffonly/push/main?after=${first.at.seq}&commits=1&ff=1`, { method: "POST", body: frame(late, text("c\n")) });
  assert.equal(r.status, 409, await r.clone().text());
  assert.equal(((await r.json()) as { status: string }).status, "moved");
  assert.equal((await tipOf("ffonly")).seq, 2);
  // A switch is 1 or 0: anything else is refused, not taken for a push that may be rebased.
  for (const said of ["yes", "2", ""]) {
    const bad = await ask(`/o/ffonly/push/main?after=${first.at.seq}&commits=1&ff=${said}`, { method: "POST", body: frame(late, text("c\n")) });
    assert.equal(bad.status, 400, `ff=${said}: ${await bad.clone().text()}`);
  }
  assert.equal((await tipOf("ffonly")).seq, 2);
});

test("a pack that unpacks to more than following holds is refused, and nothing lands", async () => {
  const { path } = await mirrored("large");
  const before = await tipOf("large");
  const work = writer(path);
  put(work, "large.txt", "x".repeat(200_000));
  commitAll(work, "a large file");
  git(["push", "-q", "origin", "main"], work);
  const kept = follow_.FOLLOW_LIMITS.unpacked;
  follow_.FOLLOW_LIMITS.unpacked = 100_000;
  try {
    const r = await follow("large");
    assert.equal(r.status, 409, await r.clone().text());
    assert.match(((await r.json()) as { error: string }).error, /unpacks to more than/);
    assert.deepEqual(await tipOf("large"), before);
  } finally {
    follow_.FOLLOW_LIMITS.unpacked = kept;
  }
  assert.equal((await follow("large")).status, 200);
});

test("a tree that names more paths than a push may have is refused while its changes are worked out", async () => {
  const { path } = await mirrored("wide");
  const before = await tipOf("wide");
  const work = writer(path);
  // Twenty directories, each holding the one below twice: a pack of a few hundred bytes naming
  // 2^20 files. Its changes are refused before they are all worked out.
  const blob = execFileSync("git", ["hash-object", "-w", "--stdin"], { cwd: work, input: "x\n", encoding: "utf8", timeout: 60_000 }).trim();
  let tree = execFileSync("git", ["mktree"], { cwd: work, input: `100644 blob ${blob}\tf\n`, encoding: "utf8", timeout: 60_000 }).trim();
  for (let level = 0; level < 20; level++) {
    tree = execFileSync("git", ["mktree"], { cwd: work, input: `040000 tree ${tree}\ta\n040000 tree ${tree}\tb\n`, encoding: "utf8", timeout: 60_000 }).trim();
  }
  const listed = git(["ls-tree", "HEAD"], work);
  const top = execFileSync("git", ["mktree"], { cwd: work, input: `${listed}\n040000 tree ${tree}\twide\n`, encoding: "utf8", timeout: 60_000 }).trim();
  const made = execFileSync("git", ["commit-tree", top, "-p", "HEAD", "-m", "wide"], { cwd: work, env: GIT_ENV, encoding: "utf8", timeout: 60_000 }).trim();
  git(["push", "-q", "origin", `${made}:main`], work);
  const started = performance.now();
  const r = await follow("wide");
  assert.equal(r.status, 409, await r.clone().text());
  assert.match(((await r.json()) as { error: string }).error, /more than [\d,]+ paths/);
  assert.ok(performance.now() - started < 20_000, `took ${performance.now() - started} ms`);
  assert.deepEqual(await tipOf("wide"), before);
});

test("Artifacts that cannot be reached is answered as worth asking again", async () => {
  await mirrored("unreached");
  const kept = mirror.transport.fetch;
  mirror.transport.fetch = async (request: Request) => {
    if (new URL(request.url).searchParams.get("service") === "git-upload-pack") throw new TypeError("network connection lost");
    return kept(request);
  };
  try {
    const r = await follow("unreached");
    assert.equal(r.status, 503, await r.clone().text());
    assert.match(((await r.json()) as { error: string }).error, /network connection lost/);
  } finally {
    mirror.transport.fetch = kept;
  }
});

test("a mirror run that looked before a follow landed does not stop the ref it followed", async () => {
  const { path } = await mirrored("race");
  const work = writer(path);
  put(work, "g.txt", "g\n");
  commitAll(work, "a Git writer's");
  git(["push", "-q", "origin", "main"], work);
  const gitTip = git(["rev-parse", "main"], path);
  sqlOf("race").exec("UPDATE mirror_refs SET due = 1");
  // The run's look at the refs is held until the follow has landed.
  const kept = mirror.transport.fetch;
  let release!: () => void;
  const held = new Promise<void>((done) => (release = done));
  let looked!: () => void;
  const looking = new Promise<void>((done) => (looked = done));
  mirror.transport.fetch = async (request: Request) => {
    if (new URL(request.url).searchParams.get("service") === "git-receive-pack") {
      looked();
      await held;
    }
    return kept(request);
  };
  try {
    const running = run("race");
    await looking;
    const r = await follow("race");
    assert.equal(r.status, 200, await r.clone().text());
    release();
    await running;
  } finally {
    mirror.transport.fetch = kept;
  }
  assert.deepEqual((await state("race")).refs.main, { sent: gitTip, due: false, stopped: null });
});

test("paths deep enough to have more parts than a push may are refused while their changes are worked out", async () => {
  const { path } = await mirrored("deep");
  const before = await tipOf("deep");
  const work = writer(path);
  // Fifty files under thirty directories: few entries, and 1,550 parts to their paths.
  const blob = execFileSync("git", ["hash-object", "-w", "--stdin"], { cwd: work, input: "x\n", encoding: "utf8", timeout: 60_000 }).trim();
  const files = Array.from({ length: 50 }, (_, i) => `100644 blob ${blob}\tf${i}\n`).join("");
  let tree = execFileSync("git", ["mktree"], { cwd: work, input: files, encoding: "utf8", timeout: 60_000 }).trim();
  for (let level = 0; level < 30; level++) tree = execFileSync("git", ["mktree"], { cwd: work, input: `040000 tree ${tree}\td\n`, encoding: "utf8", timeout: 60_000 }).trim();
  const listed = git(["ls-tree", "HEAD"], work);
  const top = execFileSync("git", ["mktree"], { cwd: work, input: `${listed}\n040000 tree ${tree}\tdeep\n`, encoding: "utf8", timeout: 60_000 }).trim();
  const made = execFileSync("git", ["commit-tree", top, "-p", "HEAD", "-m", "deep"], { cwd: work, env: GIT_ENV, encoding: "utf8", timeout: 60_000 }).trim();
  git(["push", "-q", "origin", `${made}:main`], work);
  const limits = follow_.FOLLOW_LIMITS;
  const kept = limits.parts;
  limits.parts = 1_000;
  try {
    const r = await follow("deep");
    assert.equal(r.status, 409, await r.clone().text());
    assert.match(((await r.json()) as { error: string }).error, /parts/);
    assert.deepEqual(await tipOf("deep"), before);
  } finally {
    limits.parts = kept;
  }
  assert.equal((await follow("deep")).status, 200);
});
