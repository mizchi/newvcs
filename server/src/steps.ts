// The commits a ref went through, handed from the repository's object to the Worker in pages: a
// value that crosses between them is 32 MiB at most, and a history can be larger than that.
import type { Step } from "./repo.ts";

/// The most bytes of commits one answer from the repository's object holds, but for one commit
/// that is larger by itself: well under the 32 MiB that may cross, for what goes with them.
export const RPC_MAX = 16 * 1024 * 1024;

/// All the commits after position `after` up to `end`, the first of them in `first` as the object
/// answered: the rest asked for from where each answer stopped. Nothing is asked where nothing was
/// handed over, which is where nothing was asked for or nothing came after `after`.
export async function allSteps(
  repo: { stepsAfter(ref: string, after: number, upto: number): Step[] | Promise<Step[]> },
  ref: string,
  after: number,
  first: Step[],
  end: number,
): Promise<Step[]> {
  if (first.length === 0) return first;
  const all = [...first];
  for (let at = all[all.length - 1]!.seq; at < end; ) {
    const page = await repo.stepsAfter(ref, at, end);
    if (page.length === 0) break;
    all.push(...page);
    at = page[page.length - 1]!.seq;
  }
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
