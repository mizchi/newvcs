// Against a running server (`pnpm dev`, then `NV_SERVER=http://localhost:PORT node test/e2e.ts`).
//
// First the three outcomes of a push, one by one. Then many writers at once,
// none of whom ever looks at what the others did: each keeps committing on
// top of its own last commit, as an agent in its own workspace would.

import assert from "node:assert/strict";
import { blobIdOf, decode, encode, hex, idOf, unhex, type Commit } from "../src/commit.ts";
import "./key.ts";

const server = process.env.NV_SERVER ?? "http://localhost:8799";
const repo = `t/e2e-${Date.now()}`;
const text = (s: string) => new TextEncoder().encode(s);
/// A push is frames, each a length and bytes: the commit, then the contents it names.
function frame(...parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, part) => n + 4 + part.length, 0));
  let at = 0;
  for (const part of parts) {
    new DataView(out.buffer).setUint32(at, part.length, true);
    out.set(part, at + 4);
    at += 4 + part.length;
  }
  return out;
}

let serial = 0;
/// The contents each commit names: a commit is not taken without them.
const contents = new WeakMap<Uint8Array, Uint8Array[]>();
function commit(parent: string | null, paths: string[], message: string): Uint8Array {
  // What a file holds does not matter to the server, only that it was sent: a fresh content per change.
  const files = paths.map((path) => text(`${path}#${serial++}`));
  const c: Commit = {
    parents: parent ? [unhex(parent)] : [],
    rest: text(`author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\n${message}\n`),
    changes: paths.map((path, i) => ({ path: text(path), entry: { mode: 0o100644, id: blobIdOf(files[i]!) } })),
  };
  const bytes = encode(c);
  contents.set(bytes, files);
  return bytes;
}

type Pushed = { status: string; commit: string; seq?: number; behind?: number; tip?: string; paths?: string[] };
async function push(name: string, ref: string, bytes: Uint8Array): Promise<Pushed> {
  const response = await fetch(`${server}/${name}/push/${ref}`, { method: "POST", body: frame(bytes, ...(contents.get(bytes) ?? [])) });
  return (await response.json()) as Pushed;
}
const get = async (path: string) => (await fetch(`${server}/${path}`)).json();

// ---------------------------------------------------------------- a push of many paths
// The cost of a push grows with its paths, not with their square (twelfth round: 20,000 paths
// took 17 s, 40,000 took 55 s, and every other repository waited). Four times the paths may take
// some more than four times as long, not sixteen.
{
  const timed = async (n: number) => {
    const name = `${repo}-wide-${n}`;
    const paths = Array.from({ length: n }, (_, i) => `d${i % 50}/f${i}.txt`);
    const started = Date.now();
    const pushed = await push(name, "main", commit(null, paths, `${n} paths`));
    assert.equal(pushed.status, "updated");
    return Date.now() - started;
  };
  const [small, large] = [await timed(5_000), await timed(20_000)];
  assert.ok(large < small * 8, `5,000 paths took ${small} ms and 20,000 took ${large} ms`);
  console.log(`one push of 5,000 paths: ${small} ms; of 20,000: ${large} ms`);
}

// ---------------------------------------------------------------- one content asked for many times
// Twelfth round: an id repeated in a fetch was answered once for every repeat, and a 26 KB
// request had 419 MB back. Each content is in the answer once.
{
  const name = `${repo}-repeat`;
  const one = commit(null, ["big.bin"], "one content");
  assert.equal((await push(name, "main", one)).status, "updated");
  const id = hex(decode(one).changes[0]!.entry!.id);
  const answer = new Uint8Array(await (await fetch(`${server}/${name}/fetch/objects`, { method: "POST", body: `${id}\n`.repeat(1000) })).arrayBuffer());
  const view = new DataView(answer.buffer);
  let frames = 0;
  for (let at = 0; at < answer.length; at += 4 + view.getUint32(at, true)) frames += 1;
  assert.equal(frames, 3, "the answer's head, and the content's id and bytes once");
}

// ---------------------------------------------------------------- pushes refused, over and over
// A ref keeps the last 64 pushes it refused, and no more (#30: each stayed for ever, a row and
// its commits, on a server whose writers are refused all day). What leaves takes its commits
// with it, but for those a push still kept holds, and those a ref took.
{
  const name = `${repo}-aside`;
  const root = await push(name, "main", commit(null, ["shared.txt"], "root"));
  const tip = await push(name, "main", commit(root.commit, ["shared.txt"], "moved on"));
  const chain = async (commits: Uint8Array[]) =>
    (await (await fetch(`${server}/${name}/push/main?commits=${commits.length}`, { method: "POST", body: frame(...commits, ...commits.flatMap((c) => contents.get(c) ?? [])) })).json()) as Pushed;
  const there = async (id: string) => (await fetch(`${server}/${name}/commits/${id}`)).status;
  // The first refused push is two commits; the second is the same two and a third on them.
  const a1 = commit(root.commit, ["a.txt"], "a 1");
  const a2 = commit(hex(idOf(a1)), ["shared.txt"], "a 2");
  const a3 = commit(hex(idOf(a2)), ["a3.txt"], "a 3");
  assert.equal((await chain([a1, a2])).status, "conflict");
  const refused: string[] = [];
  for (let i = 0; i < 62; i++) {
    const one = await push(name, "main", commit(root.commit, ["shared.txt"], `refused ${i}`));
    assert.equal(one.status, "conflict");
    refused.push(one.commit);
  }
  assert.equal((await chain([a1, a2, a3])).status, "conflict");
  const aside = async () => ((await get(`${name}/divergent/main`)) as { id: string }[]).map((x) => x.id);
  assert.equal((await aside()).length, 64);
  // One more, and the oldest leaves: the push of two. Its commits are held by the push of three.
  const more = await push(name, "main", commit(root.commit, ["shared.txt"], "one more"));
  assert.deepEqual(await aside(), [...refused, hex(idOf(a3)), more.commit]);
  assert.deepEqual([await there(hex(idOf(a1))), await there(hex(idOf(a2))), await there(hex(idOf(a3)))], [200, 200, 200]);
  // Another, and the oldest of the single ones leaves with its commit. The ref's own stay.
  await push(name, "main", commit(root.commit, ["shared.txt"], "and another"));
  assert.equal((await aside()).length, 64);
  assert.deepEqual([await there(refused[0]!), await there(refused[1]!), await there(root.commit), await there(tip.commit)], [404, 200, 200, 200]);
  // Refused again, a push is the newest again and not kept twice.
  assert.equal((await chain([a1, a2, a3])).status, "conflict");
  assert.equal((await aside()).at(-1), hex(idOf(a3)));
  assert.equal((await aside()).length, 64);
  assert.deepEqual(await get(`${name}/refs/main`), { tip: tip.commit, seq: 2 });
}

// ---------------------------------------------------------------- a push of several commits
{
  const name = `${repo}-chain`;
  const chain = async (ref: string, commits: Uint8Array[]): Promise<Pushed & { commits?: string[] }> => {
    const response = await fetch(`${server}/${name}/push/${ref}?commits=${commits.length}`, { method: "POST", body: frame(...commits, ...commits.flatMap((c) => contents.get(c) ?? [])) });
    return (await response.json()) as Pushed & { commits?: string[] };
  };
  const idHex = (bytes: Uint8Array) => hex(idOf(bytes));
  const root = await push(name, "main", commit(null, ["README.md", "shared.txt"], "root"));
  // Ann changes the shared file. Bob, who has not seen that, made two commits: the second changes it too.
  const ann = await push(name, "main", commit(root.commit, ["shared.txt"], "ann"));
  const bob1 = commit(root.commit, ["b.txt"], "bob 1");
  const bob2 = commit(idHex(bob1), ["shared.txt"], "bob 2");
  const refused = await chain("main", [bob1, bob2]);
  // Neither lands: the first alone would have been fine, but a push is whole.
  assert.deepEqual([refused.status, refused.paths], ["conflict", ["shared.txt"]]);
  assert.deepEqual(await get(`${name}/refs/main`), { tip: ann.commit, seq: 2 });
  // Sent again it is refused again, and kept aside once.
  await chain("main", [bob1, bob2]);
  assert.equal(((await get(`${name}/divergent/main`)) as unknown[]).length, 1);

  // Two commits that touch nothing the ref took meanwhile both land, the second on the first as moved.
  const cat1 = commit(root.commit, ["c1.txt"], "cat 1");
  const cat2 = commit(idHex(cat1), ["c2.txt", "c1.txt"], "cat 2");
  const moved = await chain("main", [cat1, cat2]);
  assert.deepEqual([moved.status, moved.seq, moved.commits?.length], ["rebased", 4, 2]);
  const second = decode(new Uint8Array(await (await fetch(`${server}/${name}/commits/${moved.commit}`)).arrayBuffer()));
  assert.equal(hex(second.parents[0]!), moved.commits![0]);
  const firstMoved = decode(new Uint8Array(await (await fetch(`${server}/${name}/commits/${moved.commits![0]}`)).arrayBuffer()));
  assert.equal(hex(firstMoved.parents[0]!), ann.commit);

  // The writer never heard back and sends it again: the same answer, and nothing lands twice.
  const again = await chain("main", [cat1, cat2]);
  // `behind` included (twelfth round: 1 the first time, 0 when sent again).
  assert.deepEqual([again.status, again.commit, again.seq, again.commits, again.behind], [moved.status, moved.commit, moved.seq, moved.commits, moved.behind]);
  assert.ok((moved.behind ?? 0) > 0);
  // And one with no parent, which is put on the tip as if from the ref's start.
  const orphans = `${name}-orphan`;
  await push(orphans, "main", commit(null, ["start.txt"], "start"));
  const orphan = commit(null, ["orphan.txt"], "orphan");
  const orphanFirst = await push(orphans, "main", orphan);
  const orphanAgain = await push(orphans, "main", orphan);
  assert.equal(orphanFirst.status, "rebased");
  assert.deepEqual([orphanAgain.commit, orphanAgain.behind], [orphanFirst.commit, orphanFirst.behind]);
  assert.deepEqual(await get(`${name}/refs/main`), { tip: moved.commit, seq: 4 });
  assert.equal(((await get(`${name}/divergent/main`)) as unknown[]).length, 1);
  // The same for one taken as it was.
  const dan = commit(moved.commit, ["d.txt"], "dan");
  const taken = await push(name, "main", dan);
  assert.deepEqual([(await push(name, "main", dan)).commit, ((await get(`${name}/refs/main`)) as { seq: number }).seq], [taken.commit, 5]);
  // Sent again, the commits it sent come back by their ids alone, as the first answer has them
  // (seventy-third round: the answer to a push sent again carried every one of them, bytes and all).
  const sentAfter = async () => {
    const response = await fetch(`${server}/${name}/push/main?after=4&commits=1`, { method: "POST", body: frame(dan, ...(contents.get(dan) ?? [])) });
    const answer = (await response.json()) as { since?: { id: string; bytes?: string }[] };
    return (answer.since ?? []).filter((step) => step.id === taken.commit).map((step) => step.bytes !== undefined);
  };
  assert.deepEqual(await sentAfter(), [false]);

  // A ref started by several commits holds all of them, and where they started from.
  const s1 = commit(root.commit, ["s1.txt"], "start 1");
  const s2 = commit(idHex(s1), ["s2.txt"], "start 2");
  const started = await chain("fresh", [s1, s2]);
  assert.deepEqual([started.status, started.seq], ["updated", 2]);
  assert.deepEqual(((await get(`${name}/log/fresh?after=-1`)) as { id: string }[]).map((entry) => entry.id), [root.commit, idHex(s1), idHex(s2)]);
  // Commits that are not a chain are not a push.
  assert.equal((await fetch(`${server}/${name}/push/main?commits=2`, { method: "POST", body: frame(s2, s1) })).status, 400);
}

// ---------------------------------------------------------------- outcomes
{
  const root = await push(repo, "main", commit(null, ["README.md"], "root"));
  assert.equal(root.status, "updated");

  // Two writers start from the root. The first to arrive moves the ref.
  const b = await push(repo, "main", commit(root.commit, ["src/b.ts"], "b"));
  assert.deepEqual([b.status, b.seq], ["updated", 2]);
  // The second touched other paths: its changes are put on the new tip, and it is told the new id.
  const c = await push(repo, "main", commit(root.commit, ["src/c.ts", "docs/c.md"], "c"));
  assert.deepEqual([c.status, c.seq, c.behind], ["rebased", 3, 1]);
  const moved = decode(new Uint8Array(await (await fetch(`${server}/${repo}/commits/${c.commit}`)).arrayBuffer()));
  assert.equal(hex(moved.parents[0]!), b.commit);
  assert.deepEqual(moved.changes.map((ch) => new TextDecoder().decode(ch.path)), ["src/c.ts", "docs/c.md"]);

  // A third, also from the root, touched a path that has changed since: kept aside, ref unmoved.
  const d = await push(repo, "main", commit(root.commit, ["src/b.ts", "src/d.ts"], "d"));
  assert.deepEqual([d.status, d.paths, d.tip], ["conflict", ["src/b.ts"], c.commit]);
  // So is one that wants a file where there is now a directory's content, or the reverse.
  const e = await push(repo, "main", commit(root.commit, ["docs"], "e"));
  assert.deepEqual([e.status, e.paths], ["conflict", ["docs"]]);
  assert.deepEqual(await get(`${repo}/refs/main`), { tip: c.commit, seq: 3 });
  assert.deepEqual(((await get(`${repo}/divergent/main`)) as { id: string }[]).map((x) => x.id), [d.commit, e.commit]);

  // A commit on something the ref never was is refused.
  const stray = await push(repo, "main", commit("ab".repeat(32), ["x"], "stray"));
  assert.equal(stray.status, "unknown-base");
  // Refs are independent.
  assert.equal((await push(repo, "other", commit(null, ["src/b.ts"], "other"))).status, "updated");
  console.log("outcomes: updated, rebased, conflict, unknown-base all as specified");
}

// -------------------------------------------------------------- many writers
async function storm(writers: number, each: number, sharedEvery: number) {
  const name = `${repo}-storm-${writers}-${sharedEvery}`;
  const root = await push(name, "main", commit(null, ["README.md"], "root"));
  const tally: Record<string, number> = {};
  const latencies: number[] = [];
  const started = performance.now();
  await Promise.all(
    Array.from({ length: writers }, async (_, w) => {
      // Never fetches: its base is the last commit of its own the server accepted.
      let base = root.commit;
      for (let i = 0; i < each; i++) {
        const shared = sharedEvery > 0 && i % sharedEvery === sharedEvery - 1;
        const paths = shared ? ["shared/config.json"] : [`agents/${w}/file-${i % 7}.ts`];
        const t = performance.now();
        const result = await push(name, "main", commit(base, paths, `w${w} #${i}`));
        latencies.push(performance.now() - t);
        tally[result.status] = (tally[result.status] ?? 0) + 1;
        if (result.status === "updated" || result.status === "rebased") base = result.commit;
      }
    }),
  );
  const seconds = (performance.now() - started) / 1000;

  // The ref's history is one line: each commit's parent is the commit before it.
  const head = (await get(`${name}/refs/main`)) as { tip: string; seq: number };
  const log = (await get(`${name}/log/main?after=0`)) as { seq: number; id: string }[];
  const accepted = (tally.updated ?? 0) + (tally.rebased ?? 0);
  assert.equal(log.length, accepted + 1);
  assert.deepEqual(log.map((l) => l.seq), Array.from({ length: log.length }, (_, i) => i + 1));
  assert.equal(log.at(-1)!.id, head.tip);
  for (const i of [1, Math.floor(log.length / 2), log.length - 1]) {
    const bytes = new Uint8Array(await (await fetch(`${server}/${name}/commits/${log[i]!.id}`)).arrayBuffer());
    assert.equal(hex(idOf(bytes)), log[i]!.id);
    assert.equal(hex(decode(bytes).parents[0]!), log[i - 1]!.id);
  }
  // Nothing was dropped unsaid: every push is in the history or was refused, and of those refused
  // the ref keeps the newest 64.
  const aside = ((await get(`${name}/divergent/main`)) as unknown[]).length;
  assert.equal(aside, Math.min(tally.conflict ?? 0, 64));
  assert.equal(accepted + (tally.conflict ?? 0), writers * each);

  latencies.sort((a, b) => a - b);
  const pct = (p: number) => latencies[Math.floor((latencies.length - 1) * p)]!.toFixed(1);
  console.log(
    `${writers} writers x ${each} pushes${sharedEvery ? `, every ${sharedEvery}th on a shared file` : ", disjoint paths"}: ` +
      `${(writers * each / seconds).toFixed(0)} pushes/s, p50 ${pct(0.5)} ms, p99 ${pct(0.99)} ms; ` +
      Object.entries(tally).map(([k, v]) => `${v} ${k}`).join(", "),
  );
}

await storm(1, 400, 0);
await storm(16, 100, 0);
await storm(64, 50, 0);
await storm(16, 100, 10);
console.log("history linear, ids verified, no push lost");
