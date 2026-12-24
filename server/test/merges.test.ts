// A ref that holds merges (`docs/artifacts.md`, "What a merge needs of the nv server"): a merge is
// a commit of more than one parent, its changes against the first. The ref's line is its first
// parents; a merge brings the commits of the lines it merged (its side commits) in the same push,
// down to commits the ref already has. Taken from the server's own key alone, for now: what
// brings merges is following a Git writer.
import assert from "node:assert/strict";
import { test } from "node:test";
import { harness, commit, frame, text } from "./standin.ts";

const { encode, idOf, blobIdOf, decode } = await import("../src/commit.ts");

const { ask, nvPush, reading } = harness();
const { commitShas } = await import("../src/git.ts");
const hexOf = (id: Uint8Array) => Buffer.from(id).toString("hex");
const tipOf = async (name: string) => (await (await ask(`/o/${name}/refs/main`)).json()) as { tip: string; seq: number };
const logOf = async (name: string, after = 0) => ((await (await ask(`/o/${name}/log/main?after=${after}`)).json()) as { seq: number; id: string }[]).map((s) => s.id);
const rest = text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nmerged\n");
const merge = (parents: Uint8Array[], changes: [string, string | null][]) =>
  encode({
    parents,
    rest,
    changes: changes.map(([path, content]) => ({ path: text(path), entry: content === null ? null : { mode: 0o100644, id: blobIdOf(text(content)) } })),
  });
const push = (name: string, after: number, commits: Uint8Array[], contents: string[], headers: Record<string, string> = {}, more = "") =>
  ask(`/o/${name}/push/main?after=${after}&commits=${commits.length}${more}`, { method: "POST", body: frame(...commits, ...contents.map(text)), headers });

/// A ref of two commits, and on its tip a side line of two and a line commit, merged.
async function merged(name: string) {
  const base = await nvPush(name, "main", [[["a.txt", "a\n"]], [["b.txt", "b\n"]]]);
  const s = base.at.id;
  const x1 = commit(s, [["side.txt", "x1\n"]], "side one");
  const x2 = commit(idOf(x1), [["side.txt", "x2\n"]], "side two");
  const y = commit(s, [["a.txt", "a, on the line\n"]], "on the line");
  // Against its first parent (y): what the side line changed.
  const m = merge([idOf(y), idOf(x2)], [["side.txt", "x2\n"]]);
  return { base, s, x1, x2, y, m };
}

test("a merge pushed with its side commits lands: the ref's line is its first parents, and the side commits are the merge's", async () => {
  const { base, x1, x2, y, m } = await merged("kept");
  const r = await push("kept", base.at.seq, [x1, x2, y, m], ["x1\n", "x2\n", "a, on the line\n"]);
  assert.equal(r.status, 200, await r.clone().text());
  assert.deepEqual(await tipOf("kept"), { tip: hexOf(idOf(m)), seq: base.at.seq + 2 });
  assert.deepEqual(await logOf("kept", base.at.seq), [hexOf(idOf(y)), hexOf(idOf(m))]);
  // The side commits, oldest first, as they were sent.
  const sides = await ask(`/o/kept/sides/${hexOf(idOf(m))}`);
  assert.equal(sides.status, 200, await sides.clone().text());
  const said = (await sides.json()) as { sides: { id: string; bytes: string }[] };
  assert.deepEqual(
    said.sides.map((s) => s.id),
    [hexOf(idOf(x1)), hexOf(idOf(x2))],
  );
  assert.deepEqual(said.sides.map((s) => Buffer.from(s.bytes, "hex")), [Buffer.from(x1), Buffer.from(x2)]);
  // A commit of the line has none.
  assert.deepEqual(((await (await ask(`/o/kept/sides/${hexOf(idOf(y))}`)).json()) as { sides: unknown[] }).sides, []);
  // A key that may read another repository may not read them.
  await nvPush("elsewhere", "main", [[["e.txt", "e\n"]]]);
  const theirs = ((await (await ask(`/o/elsewhere/keys/r?may=read`, { method: "POST" })).json()) as { key: string }).key;
  assert.equal((await ask(`/o/kept/sides/${hexOf(idOf(m))}`, { headers: { authorization: `Bearer ${theirs}` } })).status, 403);
  // Nor is a merge the ref does not have one of the repository's.
  assert.equal((await ask(`/o/kept/sides/${"ab".repeat(32)}`)).status, 404);
  // A merge already the ref's, pushed again, is the answer it got.
  const again = await push("kept", base.at.seq, [x1, x2, y, m], ["x1\n", "x2\n", "a, on the line\n"]);
  assert.equal(again.status, 200, await again.clone().text());
  assert.deepEqual(await tipOf("kept"), { tip: hexOf(idOf(m)), seq: base.at.seq + 2 });
  // A later merge of a line on a side commit the ref has: that one is not sent again, and one sent
  // again is not the new merge's.
  const x3 = commit(idOf(x2), [["side.txt", "x3\n"]], "side three");
  const m3 = merge([idOf(m), idOf(x3)], [["side.txt", "x3\n"]]);
  const later = await push("kept", base.at.seq + 2, [x2, x3, m3], ["x2\n", "x3\n"]);
  assert.equal(later.status, 200, await later.clone().text());
  assert.deepEqual(((await (await ask(`/o/kept/sides/${hexOf(idOf(m3))}`)).json()) as { sides: { id: string }[] }).sides.map((s) => s.id), [hexOf(idOf(x3))]);
});

test("a merge whose side commits are not all in the push, or that stand on what the ref does not have, is refused, and nothing lands", async () => {
  const { base, x1, x2, y, m } = await merged("partial");
  const before = await tipOf("partial");
  // The side line's first commit left out.
  let r = await push("partial", base.at.seq, [x2, y, m], ["x2\n", "a, on the line\n"]);
  assert.equal(r.status, 400, await r.clone().text());
  assert.match(((await r.json()) as { error: string }).error, /side|parent/);
  // A side line on a commit nobody has.
  const elsewhere = commit(new Uint8Array(32).fill(7), [["side.txt", "x\n"]], "elsewhere");
  const m2 = merge([idOf(y), idOf(elsewhere)], [["side.txt", "x\n"]]);
  r = await push("partial", base.at.seq, [elsewhere, y, m2], ["x\n", "a, on the line\n"]);
  assert.equal(r.status, 400, await r.clone().text());
  // A side commit whose content was not sent.
  r = await push("partial", base.at.seq, [x1, x2, y, m], ["x2\n", "a, on the line\n"]);
  assert.equal(r.status, 400, await r.clone().text());
  // A commit of the push that nothing on the line names.
  const stray = commit(base.at.id, [["stray.txt", "s\n"]], "stray");
  r = await push("partial", base.at.seq, [stray, x1, x2, y, m], ["s\n", "x1\n", "x2\n", "a, on the line\n"]);
  assert.equal(r.status, 400, await r.clone().text());
  assert.deepEqual(await tipOf("partial"), before);
});

test("a merge of a parent twice, or of no line, is not a commit", async () => {
  const { y } = await merged("twice");
  assert.throws(() => decode(merge([idOf(y), idOf(y)], [])), /twice/);
});

test("a merge is taken from the server's own key alone, for now", async () => {
  const { base, x1, x2, y, m } = await merged("whose");
  const key = ((await (await ask(`/o/whose/keys/w?may=write`, { method: "POST" })).json()) as { key: string }).key;
  const r = await push("whose", base.at.seq, [x1, x2, y, m], ["x1\n", "x2\n", "a, on the line\n"], { authorization: `Bearer ${key}` });
  assert.equal(r.status, 403, await r.clone().text());
  assert.match(((await r.json()) as { error: string }).error, /merge/);
  assert.deepEqual(await tipOf("whose"), { tip: hexOf(base.at.id), seq: base.at.seq });
});

test("a merge pushed behind the tip is rebased onto it on its first parent, its side commits kept", async () => {
  const { base, x1, x2, y, m } = await merged("behind");
  const other = await nvPush("behind", "main", [[["c.txt", "c\n"]]], base.at);
  const r = await push("behind", base.at.seq, [x1, x2, y, m], ["x1\n", "x2\n", "a, on the line\n"]);
  assert.equal(r.status, 200, await r.clone().text());
  const answer = (await r.json()) as { status: string; commit: string };
  assert.equal(answer.status, "rebased");
  const tip = await tipOf("behind");
  assert.equal(tip.seq, other.at.seq + 2);
  const landed = decode(new Uint8Array(await (await ask(`/o/behind/commits/${tip.tip}`)).arrayBuffer()));
  assert.equal(landed.parents.length, 2);
  assert.equal(hexOf(landed.parents[1]!), hexOf(idOf(x2)));
  const sides = (await (await ask(`/o/behind/sides/${tip.tip}`)).json()) as { sides: { id: string }[] };
  assert.deepEqual(
    sides.sides.map((s) => s.id),
    [hexOf(idOf(x1)), hexOf(idOf(x2))],
  );
});

test("a merge's side commits are handed over a page at a time, each page saying whether more come", async () => {
  const base = await nvPush("paged", "main", [[["a.txt", "a\n"]]]);
  const long = (n: number) => text(`author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\n${String(n).repeat(1_000_000)}\n`);
  const sides: Uint8Array[] = [];
  let on = base.at.id;
  for (let n = 1; n <= 6; n++) {
    const c = encode({ parents: [on], rest: long(n), changes: [{ path: text("side.txt"), entry: { mode: 0o100644, id: blobIdOf(text(`${n}\n`)) } }] });
    sides.push(c);
    on = idOf(c);
  }
  const m = merge([base.at.id, on], [["side.txt", "6\n"]]);
  // A merge on the tip, its first parent the tip itself.
  const r = await push("paged", base.at.seq, [...sides, m], ["1\n", "2\n", "3\n", "4\n", "5\n", "6\n"]);
  assert.equal(r.status, 200, await r.clone().text());
  const pages: { sides: { id: string }[]; more: boolean }[] = [];
  for (let after = 0; ; ) {
    const page = (await (await ask(`/o/paged/sides/${hexOf(idOf(m))}?after=${after}`)).json()) as { sides: { id: string }[]; more: boolean };
    pages.push(page);
    after += page.sides.length;
    if (!page.more) break;
  }
  assert.deepEqual(pages.map((p) => p.sides.length), [4, 2]);
  assert.deepEqual(pages.flatMap((p) => p.sides.map((s) => s.id)), sides.map((s) => hexOf(idOf(s))));
  for (const bad of ["-1", "x", "01"]) assert.equal((await ask(`/o/paged/sides/${hexOf(idOf(m))}?after=${bad}`)).status, 400, bad);
});

test("a merge whose side commits stand on the push's own line is not rebased: it lands on the tip or not at all", async () => {
  const base = await nvPush("own-line", "main", [[["a.txt", "a\n"]]]);
  const y = commit(base.at.id, [["a.txt", "a, on the line\n"]], "on the line");
  const x = commit(idOf(y), [["side.txt", "x\n"]], "side, on the line's commit");
  const m = merge([idOf(y), idOf(x)], [["side.txt", "x\n"]]);
  await nvPush("own-line", "main", [[["c.txt", "c\n"]]], base.at);
  const before = await tipOf("own-line");
  const r = await push("own-line", base.at.seq, [y, x, m], ["a, on the line\n", "x\n"]);
  assert.equal(r.status, 409, await r.clone().text());
  assert.equal(((await r.json()) as { status: string }).status, "moved");
  assert.deepEqual(await tipOf("own-line"), before);
});

test("comm takes no merge, not even one that brings nothing", async () => {
  await nvPush("talk", "main", [[["a.txt", "a\n"]]]);
  const ruled = await ask(`/o/talk/rule/comm?rule=comm`, { method: "POST" });
  assert.equal(ruled.status, 200, await ruled.clone().text());
  const issue = "issues/01ARZ3NDEKTSV4RRFFQ69G5FAV";
  const base = await nvPush("talk", "comm", [[[`${issue}/open.md`, "kind: open\ntitle: t\n\nit breaks\n"]]]);
  const second = await nvPush("talk", "comm", [[[`${issue}/01ARZ3NDEKTSV4RRFFQ69G5FAW.md`, "kind: comment\n\nme too\n"]]], base.at);
  const m = merge([second.at.id, base.at.id], []);
  const r = await ask(`/o/talk/push/comm?after=${second.at.seq}&commits=1`, { method: "POST", body: frame(m) });
  assert.ok(r.status === 400 || r.status === 403, `${r.status} ${await r.clone().text()}`);
  assert.match(((await r.json()) as { error: string }).error, /merge/);
  assert.equal(((await (await ask(`/o/talk/refs/comm`)).json()) as { tip: string }).tip, hexOf(second.at.id));
});

test("a merge promoted to another ref takes its side commits with it, and Git's ids are worked out there", async () => {
  const base = await nvPush("prom", "main", [[["a.txt", "a\n"]]]);
  assert.equal((await ask(`/o/prom/rule/main?rule=promoted`, { method: "POST" })).status, 200);
  const policy = hexOf(blobIdOf(text("[checks.unit]\nrun = \"true\"\n")));
  assert.equal((await ask(`/o/prom/policy/${policy}`, { method: "POST" })).status, 200);
  // `dev` starts on `main`'s commit, and a merge lands on it.
  const x = commit(base.at.id, [["side.txt", "x\n"]], "side");
  const y = commit(base.at.id, [["b.txt", "b\n"]], "on the line");
  const m = merge([idOf(y), idOf(x)], [["side.txt", "x\n"]]);
  const r = await ask(`/o/prom/push/dev?after=0&commits=3`, { method: "POST", body: frame(x, y, m, text("x\n"), text("b\n")) });
  assert.equal(r.status, 200, await r.clone().text());
  const pinned = await ask(`/o/prom/pin/main?from=dev&commit=${hexOf(idOf(m))}&expect=${hexOf(base.at.id)}&policy=${policy}`, { method: "POST" });
  assert.equal(pinned.status, 200, await pinned.clone().text());
  const candidate = ((await pinned.json()) as { candidate: unknown }).candidate;
  assert.equal((await ask(`/o/prom/check/${candidate}?attempt=a1&policy=${policy}&outcome=pass`, { method: "POST" })).status, 200);
  const promoted = await ask(`/o/prom/promote/${candidate}`, { method: "POST" });
  assert.equal(promoted.status, 200, await promoted.clone().text());
  // Worked out from `main` alone, before `dev` ever was.
  const tip = ((await (await ask(`/o/prom/refs/main`)).json()) as { tip: string }).tip;
  assert.equal(tip, hexOf(idOf(m)));
  const shas = await commitShas(reading("prom"), idOf(m), [idOf(m), idOf(x)]);
  assert.equal(shas.size, 2);
});

test("a side commit the ref has on the line it was started on is not kept as the merge's: a Git walk of the ref goes on below it", async () => {
  const r = await nvPush("inh", "main", [[["r.txt", "r\n"]]]);
  const a = commit(r.at.id, [["a.txt", "a\n"]], "a");
  const b = commit(idOf(a), [["b.txt", "b\n"]], "b");
  const landed = await push("inh", r.at.seq, [a, b], ["a\n", "b\n"]);
  assert.equal(landed.status, 200, await landed.clone().text());
  // `dev` starts on `main`'s `b` with a merge of `a`, which `main` has, sent again with it.
  const m = merge([idOf(b), idOf(a)], []);
  const pushed = await ask(`/o/inh/push/dev?after=0&commits=2`, { method: "POST", body: frame(a, m, text("a\n")) });
  assert.equal(pushed.status, 200, await pushed.clone().text());
  assert.deepEqual(((await (await ask(`/o/inh/sides/${hexOf(idOf(m))}`)).json()) as { sides: unknown[] }).sides, [], "`a` is the line's, not the merge's");
  // A fresh Git reader of `dev` is handed every commit down to the first.
  const reader = reading("inh");
  await commitShas(reader, idOf(m), [idOf(m)]);
  const walk = await reader.repo.gitWalk([idOf(m)], []);
  const ids = new Set(Array.from({ length: walk.ids.length / 32 }, (_, k) => hexOf(walk.ids.subarray(32 * k, 32 * k + 32))));
  for (const c of [m, b, a]) assert.ok(ids.has(hexOf(idOf(c))));
  assert.ok(ids.has(hexOf(r.at.id)), "the walk stopped above the first commit");
});
