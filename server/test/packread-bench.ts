// What reading a pack costs in the Worker (`node test/packread-bench.ts <git repository> [ranges]`):
// packs Git makes of the repository's history, each range as `git rev-list` takes it (by default
// the last 1, 10 and 100 commits and the whole history), read by `packread.ts` in node's
// WebAssembly. For each: the pack's size, its objects, what they unpack to, the time, and the
// memory the reader's instance grew to.
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { PackRefusal, reading } from "../src/packread.ts";

const repo = process.argv[2];
if (!repo) throw new Error("name a Git repository");
const ranges = process.argv.length > 3 ? process.argv.slice(3) : ["HEAD~1..HEAD", "HEAD~10..HEAD", "HEAD~100..HEAD", "HEAD"];
const Module = WebAssembly.Module as unknown as new (bytes: Uint8Array) => WebAssembly.Module;
const wasm = readFileSync(join(import.meta.dirname, "../src/packreader.wasm"));
const readPack = reading(new Module(wasm));

// The instance's memory, seen by wrapping the one `reading` makes.
let memory: WebAssembly.Memory | undefined;
const Instance = WebAssembly.Instance;
(WebAssembly as { Instance: unknown }).Instance = function (module: WebAssembly.Module, imports?: WebAssembly.Imports) {
  const made = new Instance(module, imports);
  memory = made.exports.memory as WebAssembly.Memory;
  return made;
};

const mb = (n: number) => `${(n / 1048576).toFixed(1)} MB`;
console.log(`packreader.wasm: ${wasm.length} bytes`);
for (const range of ranges) {
  const revs = range.includes("..") ? range.split("..").reverse().map((r, i) => (i === 1 ? `^${r}` : r)).join("\n") : range;
  const pack = new Uint8Array(execFileSync("git", ["-C", repo, "pack-objects", "--stdout", "--revs", "-q", "--delta-base-offset"], { input: `${revs}\n`, maxBuffer: 1 << 30 }));
  const started = performance.now();
  let objects = 0;
  let bytes = 0;
  let said = "";
  try {
    const r = readPack(pack);
    for (;;) {
      const next = r.next();
      if (next.done) {
        said = `unpacked ${mb(next.value)}`;
        break;
      }
      objects++;
      bytes += next.value.bytes.length;
    }
  } catch (e) {
    if (!(e instanceof PackRefusal)) throw e;
    said = `refused: ${e.message}`;
  }
  const ms = performance.now() - started;
  console.log(`${range}: pack ${mb(pack.length)}, ${objects} objects of ${mb(bytes)}, ${ms.toFixed(0)} ms, memory ${mb(memory!.buffer.byteLength)}; ${said}`);
}
