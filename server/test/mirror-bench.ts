// What the mirror adds to a push (`node test/mirror-bench.ts [pushes]`): pushes of one commit of
// one content, through the Worker to the repository's object on node, with the repository not
// mirrored and mirrored (no run in between: a push only marks its ref due and sets the alarm).
import { idOf } from "../src/commit.ts";
import { binding, commit, frame, harness, type Minted, text } from "./standin.ts";

const pushes = Number(process.argv[2] ?? 300);
const minted: Minted[] = [];
const { ask } = harness({ ARTIFACTS: binding(minted) });

async function timed(name: string, mirrored: boolean): Promise<number[]> {
  const first = commit(null, [["a", "0\n"]], "first");
  await ask(`/o/${name}/push/main?after=0`, { method: "POST", body: frame(first, text("0\n")) });
  if (mirrored) await ask(`/o/${name}/mirror/all?to=${name}`, { method: "PUT" });
  return run(name, idOf(first), 1);
}

async function run(name: string, parent: Uint8Array, seq: number): Promise<number[]> {
  const times: number[] = [];
  for (let i = 0; i < pushes; i++) {
    const content = `${name} ${i}\n`;
    const c = commit(parent, [[`f${i % 50}`, content]], `push ${i}`);
    const started = performance.now();
    const r = await ask(`/o/${name}/push/main?after=${seq}`, { method: "POST", body: frame(c, text(content)) });
    await r.arrayBuffer();
    times.push(performance.now() - started);
    if (r.status !== 200) throw new Error(`push ${i}: ${r.status}`);
    parent = idOf(c);
    seq++;
  }
  return times;
}

const at = (sorted: number[], q: number) => sorted[Math.min(sorted.length - 1, Math.floor(q * sorted.length))]!;
// Each in turn, twice, so that neither has the warm process to itself.
const all = { off: [] as number[], on: [] as number[] };
for (const round of [1, 2]) {
  all.off.push(...(await timed(`off${round}`, false)));
  all.on.push(...(await timed(`on${round}`, true)));
}
for (const [name, times] of Object.entries(all)) {
  // The first half of each round's pushes left out, as the process warms.
  const sorted = [...times.slice(pushes / 2, pushes), ...times.slice(pushes + pushes / 2)].sort((a, b) => a - b);
  console.log(`${name}: median ${at(sorted, 0.5).toFixed(2)} ms, p90 ${at(sorted, 0.9).toFixed(2)} ms (${sorted.length} pushes)`);
}
