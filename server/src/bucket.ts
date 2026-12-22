// Reading contents from the bucket: those kept in a pack a span of it at a time, those kept by
// themselves one by one, each unpacked where it was kept as a zstd frame. Shared by the Worker and
// the repository's object (the mirror reads from the bucket in the object, `src/mirror.ts`).
import { hex } from "./commit.ts";
import type { Reading } from "./git.ts";
import type { Placed, Repo } from "./repo.ts";
import { asKept, unpacking } from "./unpack.ts";
import compiledUnpacker from "./unpacker.wasm";

export const SPAN_MAX = 8 << 20;

/// One read of the bucket: the bytes of a pack from `from` to `to`, and the contents in them.
export type Run = { pack: string; from: number; to: number; contents: Placed[] };

/// The reads that bring these contents, those of each pack in the order they are kept in it.
/// Contents kept by themselves (no pack) are not among them: they are fetched each by itself.
export function runsOf(found: Placed[]): Run[] {
  const packs = new Map<string, Placed[]>();
  for (const c of found) {
    if (!c.pack) continue;
    const key = hex(c.pack);
    const wanted = packs.get(key);
    if (wanted) wanted.push(c);
    else packs.set(key, [c]);
  }
  const runs: Run[] = [];
  for (const [pack, wanted] of packs) {
    wanted.sort((a, b) => a.at - b.at);
    let run: Run | null = null;
    for (const c of wanted) {
      const end = c.at + c.length;
      if (run && end - run.from <= SPAN_MAX) {
        run.to = Math.max(run.to, end);
        run.contents.push(c);
      } else {
        run = { pack, from: c.at, to: end, contents: [c] };
        runs.push(run);
      }
    }
  }
  return runs;
}

export const unpack = unpacking(compiledUnpacker);
/// The content these bytes of the bucket are: themselves, or what the frame they are holds.
export function contentOf(c: Placed, stored: Uint8Array): Uint8Array {
  if (c.raw === undefined) return stored;
  const bytes = unpack(asKept(stored), c.raw);
  if (!bytes) throw new Error(`content ${hex(c.id)} is not in the bucket as it was kept`);
  return bytes;
}

/// The contents of these placed ids, from the bucket: those of a pack a span of it at a time, as a
/// fetch reads them (fifty-seventh round: one read for each content of a merge of 1,000 paths).
export async function read(env: { OBJECTS: R2Bucket }, placed: Placed[]): Promise<Map<string, Uint8Array>> {
  const out = new Map<string, Uint8Array>();
  const span = async (run: Run) => {
    // Nothing to read of empty contents: a range of no bytes is one the bucket refuses.
    if (run.to === run.from) {
      for (const c of run.contents) out.set(hex(c.id), contentOf(c, new Uint8Array()));
      return;
    }
    const object = await env.OBJECTS.get(`packs/${run.pack}`, { range: { offset: run.from, length: run.to - run.from } });
    if (!object) throw new Error(`pack ${run.pack} is not in the bucket`);
    const bytes = new Uint8Array(await object.arrayBuffer());
    for (const c of run.contents) out.set(hex(c.id), contentOf(c, bytes.slice(c.at - run.from, c.at - run.from + c.length)));
  };
  const alone = async (c: Placed) => {
    if (c.length === 0) return void out.set(hex(c.id), new Uint8Array());
    const object = await env.OBJECTS.get(`objects/${hex(c.id)}`);
    if (!object) throw new Error(`content ${hex(c.id)} is not in the bucket`);
    out.set(hex(c.id), contentOf(c, new Uint8Array(await object.arrayBuffer())));
  };
  await Promise.all([...runsOf(placed).map(span), ...placed.filter((c) => !c.pack).map(alone)]);
  return out;
}

/// What `src/git.ts` reads a repository by: its object, and the bucket's contents.
export function readingOf(env: { OBJECTS: R2Bucket }, repo: DurableObjectStub<Repo>): Reading {
  return {
    repo,
    read: (placed) => read(env, placed),
    direct: async (c) => {
      const object = await env.OBJECTS.get(`objects/${hex(c.id)}`);
      if (!object) throw new Error(`content ${hex(c.id)} is not in the bucket`);
      return object.body;
    },
  };
}
