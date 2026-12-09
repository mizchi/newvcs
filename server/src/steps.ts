// The commits a ref went through, handed from the repository's object to the Worker in pages: a
// value that crosses between them is 32 MiB at most, and a history can be larger than that.
import type { Step } from "./repo.ts";

/// The most bytes of commits one answer from the repository's object holds, but for one commit
/// that is larger by itself: well under the 32 MiB that may cross, for what goes with them.
export const RPC_MAX = 16 * 1024 * 1024;

/// The commits after position `after` up to `end`, a page at a time as the object hands them over:
/// `first` as it answered, then the rest asked for from where each answer stopped. Nothing is asked
/// where nothing was handed over, which is where nothing was asked for or nothing came after
/// `after`. Each page is asked for only once the one before was taken: whoever takes them one by
/// one holds one page at a time.
export async function* pagesOf(
  repo: { stepsAfter(ref: string, after: number, upto: number, budget?: number): Step[] | Promise<Step[]> },
  ref: string,
  first: Step[],
  end: number,
  budget = RPC_MAX,
): AsyncGenerator<Step[]> {
  if (first.length === 0) return;
  let at = first[first.length - 1]!.seq;
  yield first;
  while (at < end) {
    const page = await repo.stepsAfter(ref, at, end, budget);
    if (page.length === 0) break;
    at = page[page.length - 1]!.seq;
    yield page;
  }
}

/// Values end to end as frames, each a little-endian u32 of its length and its bytes: what the
/// Worker hands the repository's object where it has many (the commits of a push), as one value
/// that crosses as its bytes.
export function framedAll(parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + 4 + p.length, 0));
  const view = new DataView(out.buffer);
  let at = 0;
  for (const part of parts) {
    view.setUint32(at, part.length, true);
    out.set(part, at + 4);
    at += 4 + part.length;
  }
  return out;
}

/// The values of `framedAll`, each a view of `bytes`.
export function unframed(bytes: Uint8Array): Uint8Array[] {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const out: Uint8Array[] = [];
  for (let at = 0; at < bytes.length; ) {
    if (at + 4 > bytes.length) throw new Error("a frame is cut short");
    const length = view.getUint32(at, true);
    if (at + 4 + length > bytes.length) throw new Error("a frame is cut short");
    out.push(bytes.subarray(at + 4, at + 4 + length));
    at += 4 + length;
  }
  return out;
}

/// Whether `first` holds every commit up to `end`: no page is left to ask for.
export const wholeIn = (first: Step[], end: number) => first.length === 0 || first[first.length - 1]!.seq >= end;

/// All the commits after position `after` up to `end`, at once (`pagesOf`).
export async function allSteps(
  repo: { stepsAfter(ref: string, after: number, upto: number): Step[] | Promise<Step[]> },
  ref: string,
  _after: number,
  first: Step[],
  end: number,
): Promise<Step[]> {
  const all: Step[] = [];
  for await (const page of pagesOf(repo, ref, first, end)) all.push(...page);
  return all;
}

/// The answer to `since`: as much as one answer from the repository holds. Where more came after
/// it, the ref as it was at the last commit handed over, which is where it was then: the next
/// `since` goes on from there, and a client that takes it stands on a commit of the ref's line.
/// One answer of every commit, however large the history, was more than a Worker holds.
export function asFarAsHanded<T extends { tip: string; seq: number; since: Step[] }>(head: T): T {
  const end = head.since[head.since.length - 1];
  return end && end.seq < head.seq ? { ...head, tip: end.id, seq: end.seq } : head;
}
