// Where the time of one large push goes, on node (`node test/push-bench.ts [paths] [depth]`):
// decoding it, and the repository's step that lands it.
import { decode, encode, idOf } from "../src/commit.ts";
import { registerWorkerd, storage } from "./durable.ts";

registerWorkerd();
const { Repo } = await import("../src/repo.ts");
const n = Number(process.argv[2] ?? 100_000);
const depth = Number(process.argv[3] ?? 1);
const text = (s: string) => new TextEncoder().encode(s);
const id = new Uint8Array(32).fill(5);
const rest = text("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nm\n");
const dirs = "a/".repeat(Math.max(0, depth - 1));
const bytes = encode({ parents: [], rest, changes: Array.from({ length: n }, (_, i) => ({ path: text(`${dirs}d${i % 100}/f${i}`), entry: { mode: 0o100644, id } })) });
const r = new Repo({ storage: storage() } as never, {} as never);
r.place([{ id, pack: new Uint8Array(32).fill(1), at: 0, length: 1 }]);
let t = performance.now();
decode(bytes);
const decoded = performance.now() - t;
t = performance.now();
const out = r.push("main", [bytes], null, []);
const pushed = performance.now() - t;
// The statements of a push of one path after it, and how long each took.
const sql = (r as unknown as { ctx: { storage: { sql: { exec: (...a: unknown[]) => unknown } } } }).ctx.storage.sql;
const exec = sql.exec;
const spent = new Map<string, number>();
sql.exec = (...args: unknown[]) => {
  const started = performance.now();
  const result = exec.apply(sql, args);
  const key = String(args[0]).replace(/\s+/g, " ").slice(0, 100);
  spent.set(key, (spent.get(key) ?? 0) + performance.now() - started);
  return result;
};
t = performance.now();
const next = encode({ parents: [idOf(bytes)], rest, changes: [{ path: text(`${dirs}d0/f0`), entry: { mode: 0o100644, id } }] });
r.push("main", [next], null, []);
const after = performance.now() - t;
t = performance.now();
const third = encode({ parents: [idOf(next)], rest, changes: [{ path: text(`${dirs}d1/f1`), entry: { mode: 0o100644, id } }] });
r.push("main", [third], null, []);
const again = performance.now() - t;
sql.exec = exec;
for (const [k, ms] of [...spent].sort((a, b) => b[1] - a[1]).slice(0, 4)) console.log(`${ms.toFixed(1)} ms ${k}`);
console.log(`${n} paths at depth ${depth}, ${bytes.length} bytes: ${out.status}; decode ${decoded.toFixed(0)} ms, push ${pushed.toFixed(0)} ms, a push of one path after ${after.toFixed(1)} ms, and another ${again.toFixed(1)} ms`);
