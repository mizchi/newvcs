// What following a Git writer's push costs (`node test/follow-bench.ts [files] [rounds]`): a
// repository of `files` files on the nv server, mirrored to the stand-in, and a Git writer's push
// of 1, 10 and 100 commits of one file each, taken in by `follow`. Each follow is timed through the
// Worker on node: the look at the stand-in's refs, the fetch of the pack (`git http-backend`
// answering), reading it, working out the changes and Git's ids, and landing the commits.
import { execFileSync } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { binding, GIT_ENV, harness, type Minted } from "./standin.ts";

const files = Number(process.argv[2] ?? 1000);
const rounds = Number(process.argv[3] ?? 5);
const minted: Minted[] = [];
const { ask, dir, git, bare, nvPush, object, standIn } = harness({ ARTIFACTS: binding(minted) });
// Loaded after the stand-in, which teaches node to load the Worker's WebAssembly.
const { transport } = await import("../src/mirror.ts");
transport.fetch = standIn([]);

const run = (name: string) => (object(name) as unknown as { alarm(): Promise<void> }).alarm();

const name = "bench";
const path = bare(name);
const all: [string, string][] = Array.from({ length: files }, (_, i) => [`d${i % 40}/f${i}.txt`, `${i}\n`]);
await nvPush(name, "main", [all]);
await ask(`/o/${name}/mirror/all?to=${name}`, { method: "PUT" });
await run(name);
const work = join(dir, "writer");
git(["clone", "-q", "-b", "main", path, work]);

let n = 0;
console.log(`a tree of ${files} files, ${rounds} rounds of each`);
for (const commits of [1, 10, 100]) {
  const times: number[] = [];
  for (let round = 0; round < rounds; round++) {
    for (let c = 0; c < commits; c++) {
      const i = n % files;
      const file = join(work, `d${i % 40}`, `f${i}.txt`);
      mkdirSync(join(file, ".."), { recursive: true });
      writeFileSync(file, `edit ${n}\n`);
      execFileSync("git", ["commit", "-q", "-am", `edit ${n++}`], { cwd: work, env: GIT_ENV, timeout: 60_000 });
    }
    git(["push", "-q", "origin", "main"], work);
    const started = performance.now();
    const r = await ask(`/o/${name}/follow/main`, { method: "POST" });
    const answer = (await r.json()) as { followed?: number; error?: string };
    times.push(performance.now() - started);
    if (r.status !== 200 || answer.followed !== commits) throw new Error(`follow: ${r.status} ${JSON.stringify(answer)}`);
  }
  times.sort((a, b) => a - b);
  console.log(`${commits} commits: median ${times[Math.floor(times.length / 2)]!.toFixed(1)} ms (${times.map((t) => t.toFixed(0)).join(", ")})`);
}

// A merge of a side line of 10 commits, each of one file, on a line commit of its own: 1 commit of
// the ref's line and the 10 it brought, against the 10 commits of the line above.
{
  const times: number[] = [];
  for (let round = 0; round < rounds; round++) {
    git(["checkout", "-q", "-b", `side-${round}`], work);
    for (let c = 0; c < 10; c++) {
      const i = n % files;
      writeFileSync(join(work, `d${i % 40}`, `f${i}.txt`), `edit ${n}\n`);
      execFileSync("git", ["commit", "-q", "-am", `side edit ${n++}`], { cwd: work, env: GIT_ENV, timeout: 60_000 });
    }
    git(["checkout", "-q", "main"], work);
    const i = n % files;
    writeFileSync(join(work, `d${i % 40}`, `f${i}.txt`), `edit ${n}\n`);
    execFileSync("git", ["commit", "-q", "-am", `line edit ${n++}`], { cwd: work, env: GIT_ENV, timeout: 60_000 });
    git(["merge", "-q", "--no-ff", "-m", `merge ${round}`, `side-${round}`], work);
    git(["push", "-q", "origin", "main"], work);
    const started = performance.now();
    const r = await ask(`/o/${name}/follow/main`, { method: "POST" });
    const answer = (await r.json()) as { followed?: number; error?: string };
    times.push(performance.now() - started);
    if (r.status !== 200 || answer.followed !== 2) throw new Error(`follow: ${r.status} ${JSON.stringify(answer)}`);
  }
  times.sort((a, b) => a - b);
  console.log(`a merge of 10: median ${times[Math.floor(times.length / 2)]!.toFixed(1)} ms (${times.map((t) => t.toFixed(0)).join(", ")})`);
}
