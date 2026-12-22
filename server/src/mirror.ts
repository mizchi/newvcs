// The mirror (`docs/artifacts.md`, "The mirror"): the refs of a repository pushed by its object
// to an Artifacts repository, so that Git reads them there. A push that lands marks its ref due
// in the write that moves it, and sets the object's alarm, no sooner than a second after the last
// run; nothing else of the push waits on the mirror. Each run pushes every due ref from what
// Artifacts is known to have (`sent`) to its tip, with `src/gitpush.ts`.
//
// What is kept, for each mirrored ref: `sent`, Git's id of the commit Artifacts is known to have
// there; `sending`, the one push sent and not yet heard `ok` for, as its old value and the commit
// it moves the ref to, written before the push is; `due`, whether the ref moved since; and
// `stopped`, why its mirror stopped (diverged, a commit too large, a refusal), until the server's
// key starts it again.

import type { Sql } from "./live.ts";
import { COMM_REF } from "./comm.ts";
import type { Reading } from "./git.ts";
import { type Limits, pushRef, type Pushed, type Target } from "./gitpush.ts";

/// The most often a repository's refs are pushed to Artifacts: at most one run a second, so that
/// a hundred pushes in a second are one push there.
export const MIRROR_EVERY_MS = 1000;
/// How long a run waits after a run that could not push, the first time; it doubles each time
/// after, to `MIRROR_WAIT_MAX_MS`.
export const MIRROR_WAIT_FIRST_MS = 1000;
export const MIRROR_WAIT_MAX_MS = 10 * 60_000;
/// The longest `Retry-After` is taken for.
export const MIRROR_RETRY_AFTER_MAX_MS = 60 * 60_000;
/// How long a token the mirror pushes with lives, in seconds; it is not used in the last minute.
export const MIRROR_TOKEN_TTL_S = 3600;
const TOKEN_MARGIN_MS = 60_000;
/// How many pushes one run makes at most: a history cut at the limits of one push goes on in the
/// next run.
export const MIRROR_PUSHES_PER_RUN = 8;

/// A name of an Artifacts repository: letters, digits, `.`, `-` and `_`.
export const MIRROR_NAME = /^[A-Za-z0-9._-]{1,100}$/;

/// How the mirror reaches Artifacts: the runtime's `fetch`, or a stand-in's in tests, and the
/// limits of one push where a test sets others.
export const transport: { fetch: (request: Request) => Promise<Response>; limits?: Limits } = {
  fetch: (request) => fetch(request),
};

export const MIRROR_SCHEMA = `
  CREATE TABLE IF NOT EXISTS mirror (one INTEGER PRIMARY KEY CHECK (one = 1), name TEXT NOT NULL, alarm INTEGER, ran INTEGER NOT NULL, wait INTEGER NOT NULL);
  CREATE TABLE IF NOT EXISTS mirror_refs (ref TEXT PRIMARY KEY, sent TEXT, sending_old TEXT, sending_to TEXT, due INTEGER NOT NULL, stopped TEXT) WITHOUT ROWID;
`;

/// What the mirror needs of a Durable Object's storage.
export type MirrorStorage = { sql: Sql; setAlarm(at: number): Promise<void> };

/// Why a ref's mirror stopped.
export type Stopped =
  | { kind: "diverged"; found: string | null }
  | { kind: "too large"; commit: string; limit: "objects" | "bytes" }
  | { kind: "refused"; said: string };

export type MirrorRef = { sent: string | null; due: boolean; stopped: Stopped | null };

type Row = { ref: string; sent: string | null; sending_old: string | null; sending_to: string | null; due: number; stopped: string | null };

/// What the Artifacts binding is asked for (its `Artifacts`, `get` and a repository's `info` and
/// `createToken`): a repository's address, and a token that may push to it.
export type ArtifactsLike = {
  get(name: string): Promise<{ info(): Promise<{ remote: string }>; createToken(scope?: "write" | "read", ttl?: number): Promise<{ plaintext: string; expiresAt: string }> } & Partial<Disposable>>;
};

/// Where the mirror pushes, and the token it pushes with, held in memory alone: never written
/// to storage, a log, an answer or the bucket.
export type Held = { name: string; url: string; token: string; until: number } | null;

function configured(sql: Sql): { name: string; alarm: number | null; ran: number; wait: number } | null {
  return sql.exec<{ name: string; alarm: number | null; ran: number; wait: number }>("SELECT name, alarm, ran, wait FROM mirror").toArray()[0] ?? null;
}

/// How long past the time it was set for an alarm may be and still be taken for one that is to go
/// off: one older than that was written down and never set (the object was killed between the
/// write and setting it), and is set again.
const ALARM_LATE_MS = 60_000;

/// The alarm, set for `at` (or as soon as the interval lets) where it is not set already.
function schedule(s: MirrorStorage, at?: number): void {
  const m = configured(s.sql);
  if (!m || (m.alarm !== null && m.alarm > Date.now() - ALARM_LATE_MS)) return;
  const when = at ?? Math.max(Date.now(), m.ran + MIRROR_EVERY_MS);
  s.sql.exec("UPDATE mirror SET alarm = ?", when);
  void s.setAlarm(when);
}

/// The repository mirrored to the Artifacts repository `name`, every ref of `refs` but `comm`
/// due. Named again with another name, all it knew of the one before is let go.
export function mirrorSet(s: MirrorStorage, name: string, refs: string[]): void {
  const was = configured(s.sql);
  if (was && was.name !== name) s.sql.exec("DELETE FROM mirror_refs");
  if (!was) s.sql.exec("INSERT INTO mirror (one, name, alarm, ran, wait) VALUES (1, ?, NULL, 0, 0)", name);
  else s.sql.exec("UPDATE mirror SET name = ?", name);
  for (const ref of refs) markDue(s.sql, ref);
  schedule(s);
}

/// The mirror taken back: nothing is kept of it, and an alarm that goes off finds nothing to do.
export function mirrorUnset(s: MirrorStorage): boolean {
  const was = configured(s.sql) !== null;
  s.sql.exec("DELETE FROM mirror");
  s.sql.exec("DELETE FROM mirror_refs");
  return was;
}

function markDue(sql: Sql, ref: string): void {
  if (ref === COMM_REF) return;
  sql.exec("INSERT INTO mirror_refs (ref, sent, sending_old, sending_to, due, stopped) VALUES (?, NULL, NULL, NULL, 1, NULL) ON CONFLICT (ref) DO UPDATE SET due = 1", ref);
}

/// A ref moved: due, in the write that moved it, where the repository is mirrored. What its
/// mirror stopped for, if it did, for the answer of the push.
export function mirrorLanded(s: MirrorStorage, ref: string): Stopped | null {
  if (ref === COMM_REF || !configured(s.sql)) return null;
  markDue(s.sql, ref);
  schedule(s);
  const stopped = s.sql.exec<{ stopped: string | null }>("SELECT stopped FROM mirror_refs WHERE ref = ?", ref).toArray()[0]?.stopped;
  return stopped ? (JSON.parse(stopped) as Stopped) : null;
}

/// The mirror and each of its refs, or null where the repository is not mirrored.
export function mirrorState(sql: Sql): { to: string; refs: Record<string, MirrorRef> } | null {
  const m = configured(sql);
  if (!m) return null;
  const refs: Record<string, MirrorRef> = {};
  for (const r of sql.exec<Row>("SELECT ref, sent, sending_old, sending_to, due, stopped FROM mirror_refs ORDER BY ref").toArray()) {
    refs[r.ref] = { sent: r.sent, due: r.due === 1, stopped: r.stopped ? (JSON.parse(r.stopped) as Stopped) : null };
  }
  return { to: m.name, refs };
}

/// A stopped ref's mirror started again, by the server's key: from where the ref was found, if it
/// was found moved (the push from there is held to being a fast-forward), or from where it was.
/// False where the ref is not mirrored or was not stopped.
export function mirrorResume(s: MirrorStorage, ref: string): boolean {
  const row = s.sql.exec<Row>("SELECT ref, sent, sending_old, sending_to, due, stopped FROM mirror_refs WHERE ref = ?", ref).toArray()[0];
  if (!row?.stopped) return false;
  const stopped = JSON.parse(row.stopped) as Stopped;
  const sent = stopped.kind === "diverged" ? stopped.found : row.sent;
  s.sql.exec("UPDATE mirror_refs SET sent = ?, sending_old = NULL, sending_to = NULL, stopped = NULL, due = 1 WHERE ref = ?", sent, ref);
  schedule(s);
  return true;
}

/// One run of the mirror, as the alarm goes off: each due ref pushed, until a push is refused for
/// being busy (the run ends, and the alarm is set for after `Retry-After` or a wait that doubles)
/// or the pushes of one run are made. `held` is where the token is kept between runs; `told` is
/// told of a ref whose mirror stopped.
export async function mirrorRun(
  s: MirrorStorage,
  r: Reading,
  artifacts: ArtifactsLike | undefined,
  held: { target: Held },
  told: (body: Record<string, unknown>) => void,
): Promise<void> {
  const m = configured(s.sql);
  if (!m) return;
  s.sql.exec("UPDATE mirror SET alarm = NULL, ran = ?", Date.now());
  let waitFor: number | null = null;
  const backoff = () => Math.min(MIRROR_WAIT_MAX_MS, m.wait > 0 ? 2 * m.wait : MIRROR_WAIT_FIRST_MS);
  let pushes = 0;
  try {
    const target = await targetOf(artifacts, m.name, held);
    const refs = s.sql.exec<{ ref: string }>("SELECT ref FROM mirror_refs WHERE due = 1 AND stopped IS NULL ORDER BY ref").toArray();
    for (const { ref } of refs) {
      for (;;) {
        if (pushes >= MIRROR_PUSHES_PER_RUN) break;
        const step = await pushOnce(s, r, target, ref, told);
        pushes += step.pushed ? 1 : 0;
        if (step.wait !== undefined) {
          waitFor = step.wait ?? backoff();
          break;
        }
        if (!step.again) break;
      }
      if (waitFor !== null || pushes >= MIRROR_PUSHES_PER_RUN) break;
    }
  } catch (error) {
    // Nothing is known of what happened (a token not minted, a push that threw): it is asked again
    // after a wait, and `sending`, if it was written, says what to look for.
    console.error(`the mirror to ${m.name} did not run: ${(error as Error).message}`);
    waitFor = backoff();
  }
  if (waitFor !== null) {
    s.sql.exec("UPDATE mirror SET wait = ?", waitFor);
    schedule(s, Date.now() + waitFor);
    return;
  }
  s.sql.exec("UPDATE mirror SET wait = 0");
  if (s.sql.exec("SELECT 1 FROM mirror_refs WHERE due = 1 AND stopped IS NULL LIMIT 1").toArray().length > 0) schedule(s);
}

/// The address of the Artifacts repository and a token for it: the one held, until a minute before
/// it expires.
async function targetOf(artifacts: ArtifactsLike | undefined, name: string, held: { target: Held }): Promise<Target> {
  const now = Date.now();
  if (!held.target || held.target.name !== name || held.target.until - TOKEN_MARGIN_MS <= now) {
    if (!artifacts) throw new Error("this server has no Artifacts binding (`ARTIFACTS`)");
    const repo = await artifacts.get(name);
    try {
      const { remote } = await repo.info();
      const token = await repo.createToken("write", MIRROR_TOKEN_TTL_S);
      const until = Date.parse(token.expiresAt);
      held.target = { name, url: remote, token: token.plaintext, until: Number.isNaN(until) ? now + MIRROR_TOKEN_TTL_S * 1000 : until };
    } finally {
      repo[Symbol.dispose]?.();
    }
  }
  return { url: held.target.url, token: held.target.token, fetch: (request) => transport.fetch(request) };
}

/// One push of a ref, and what it leaves to do: push it again (`again`: cut at the limits, or a
/// lost `ok` found), wait (`wait`: for so many milliseconds, or null for the doubling wait), or
/// nothing more for now.
async function pushOnce(
  s: MirrorStorage,
  r: Reading,
  target: Target,
  ref: string,
  told: (body: Record<string, unknown>) => void,
): Promise<{ pushed: boolean; again?: boolean; wait?: number | null }> {
  const sql = s.sql;
  const row = sql.exec<Row>("SELECT ref, sent, sending_old, sending_to, due, stopped FROM mirror_refs WHERE ref = ?", ref).toArray()[0];
  const at = sql.exec<{ tip: ArrayBuffer; seq: number }>("SELECT tip, seq FROM refs WHERE name = ?", ref).toArray()[0];
  if (!row || row.stopped || !at) {
    if (row && !at) sql.exec("UPDATE mirror_refs SET due = 0 WHERE ref = ?", ref);
    return { pushed: false };
  }
  const stop = (stopped: Stopped) => {
    sql.exec("UPDATE mirror_refs SET stopped = ?, sending_old = NULL, sending_to = NULL WHERE ref = ?", JSON.stringify(stopped), ref);
    told({ ref, stopped });
    return { pushed: false };
  };
  let sent = false;
  const pushed: Pushed = await pushRef(r, target, ref, row.sent, new Uint8Array(at.tip), {
    limits: transport.limits,
    sending: async (old, to) => {
      sql.exec("UPDATE mirror_refs SET sending_old = ?, sending_to = ? WHERE ref = ?", old, to, ref);
      sent = true;
    },
  });
  switch (pushed.kind) {
    case "ok": {
      // Due no more only where the ref has not moved since the run looked.
      const done = pushed.tip ? sql.exec<{ seq: number }>("SELECT seq FROM refs WHERE name = ?", ref).toArray()[0]?.seq === at.seq : false;
      sql.exec("UPDATE mirror_refs SET sent = ?, sending_old = NULL, sending_to = NULL, due = CASE WHEN ? THEN 0 ELSE due END WHERE ref = ?", pushed.sha, done ? 1 : 0, ref);
      return { pushed: sent, again: !pushed.tip };
    }
    case "moved":
      // The one push this run's ref is known to have sent, landed and not heard of: nv's own.
      // Anything else there was put there by somebody else, an older commit of nv's included.
      if (row.sending_to !== null && row.sending_old === row.sent && pushed.found === row.sending_to) {
        sql.exec("UPDATE mirror_refs SET sent = ?, sending_old = NULL, sending_to = NULL WHERE ref = ?", pushed.found, ref);
        return { pushed: false, again: true };
      }
      return stop({ kind: "diverged", found: pushed.found });
    case "too large":
      return stop({ kind: "too large", commit: pushed.commit, limit: pushed.limit });
    case "refused":
      return stop({ kind: "refused", said: pushed.said });
    case "unavailable":
      // An answer that says the push was not taken lets `sending` go; no answer at all keeps it,
      // to be looked for in the next run.
      if (pushed.status !== 0) sql.exec("UPDATE mirror_refs SET sending_old = NULL, sending_to = NULL WHERE ref = ?", ref);
      return { pushed: sent, wait: pushed.retryAfter === null ? null : Math.min(MIRROR_RETRY_AFTER_MAX_MS, pushed.retryAfter * 1000) };
  }
}
