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
  CREATE TABLE IF NOT EXISTS mirror (one INTEGER PRIMARY KEY CHECK (one = 1), name TEXT NOT NULL, epoch TEXT NOT NULL, alarm INTEGER, ran INTEGER NOT NULL, wait INTEGER NOT NULL);
  CREATE TABLE IF NOT EXISTS mirror_refs (ref TEXT PRIMARY KEY, sent TEXT, sending_old TEXT, sending_to TEXT, due INTEGER NOT NULL, stopped TEXT) WITHOUT ROWID;
  CREATE TABLE IF NOT EXISTS mirror_tokens (id TEXT PRIMARY KEY, name TEXT NOT NULL, label TEXT NOT NULL, hash TEXT NOT NULL, expires INTEGER NOT NULL, retry INTEGER, wait INTEGER NOT NULL) WITHOUT ROWID;
  CREATE INDEX IF NOT EXISTS mirror_tokens_by_label ON mirror_tokens (label);
  CREATE INDEX IF NOT EXISTS mirror_tokens_by_expiry ON mirror_tokens (expires);
  CREATE INDEX IF NOT EXISTS mirror_tokens_by_retry ON mirror_tokens (retry) WHERE retry IS NOT NULL;
`;

/// What the mirror needs of a Durable Object's storage: its tables, and `wake`, which sets the
/// object's one alarm for the soonest of what is waited for (`nextWake`).
export type MirrorStorage = { sql: Sql; wake(): void };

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
  get(name: string): Promise<
    {
      info(): Promise<{ remote: string }>;
      createToken(scope?: "write" | "read", ttl?: number): Promise<{ id: string; plaintext: string; expiresAt: string }>;
      revokeToken(tokenOrId: string): Promise<boolean>;
    } & Partial<Disposable>
  >;
};

/// Where the mirror pushes, and the token it pushes with, held in memory alone: never written
/// to storage, a log, an answer or the bucket.
export type Held = { name: string; url: string; token: string; until: number } | null;

/// The mirror as set: where to, and `epoch`, which a mirror set to another repository, or taken
/// back and set again, does not share with the one before. A run holds to the epoch it started in:
/// once it is not the mirror's, the run sends nothing more and writes nothing of what it heard, so
/// that what one Artifacts repository answered is never taken for another's.
type Configured = { name: string; epoch: string; alarm: number | null; ran: number; wait: number };
function configured(sql: Sql): Configured | null {
  return sql.exec<Configured>("SELECT name, epoch, alarm, ran, wait FROM mirror").toArray()[0] ?? null;
}

/// How long past the time it was set for an alarm may be and still be taken for one that is to go
/// off: one older than that was written down and never set (the object was killed between the
/// write and setting it), and is set again.
const ALARM_LATE_MS = 60_000;

/// The alarm, set where it is not set already, as soon as the interval lets; or, by a run that has
/// to wait (`at`), set for then whatever was set while it ran: a push that landed meanwhile does
/// not bring it forward, and neither does a `Retry-After` shorter than the interval.
function schedule(s: MirrorStorage, at?: number, m: Configured | null = configured(s.sql)): void {
  if (!m || (at === undefined && m.alarm !== null && m.alarm > Date.now() - ALARM_LATE_MS)) return;
  const when = Math.max(at ?? 0, Date.now(), m.ran + MIRROR_EVERY_MS);
  s.sql.exec("UPDATE mirror SET alarm = ?", when);
  s.wake();
}

/// When the object's alarm is to go off: the soonest of the mirror's run and a revoke to try again.
export function nextWake(sql: Sql): number | null {
  const at = sql
    .exec<{ at: number | null }>("SELECT min(at) AS at FROM (SELECT alarm AS at FROM mirror WHERE alarm IS NOT NULL UNION ALL SELECT retry AS at FROM mirror_tokens WHERE retry IS NOT NULL)")
    .toArray()[0]?.at;
  return at ?? null;
}

/// Whether the alarm that went off is the mirror's: its time has come, or it was lost.
export function mirrorDue(sql: Sql): boolean {
  const m = configured(sql);
  return m !== null && (m.alarm === null || m.alarm <= Date.now());
}

/// The repository mirrored to the Artifacts repository `name`, every ref of `refs` but `comm`
/// due. Named again with another name, all it knew of the one before is let go.
export function mirrorSet(s: MirrorStorage, name: string, refs: string[]): void {
  const was = configured(s.sql);
  if (was && was.name !== name) s.sql.exec("DELETE FROM mirror_refs");
  if (!was) s.sql.exec("INSERT INTO mirror (one, name, epoch, alarm, ran, wait) VALUES (1, ?, ?, NULL, 0, 0)", name, crypto.randomUUID());
  else if (was.name !== name) s.sql.exec("UPDATE mirror SET name = ?, epoch = ?, wait = 0", name, crypto.randomUUID());
  for (const ref of refs) markDue(s.sql, ref);
  mirrorRetire(s);
  schedule(s);
}

/// The mirror taken back: nothing is kept of it, and an alarm that goes off finds nothing to do. A
/// run under way sends nothing more, and a pack it is sending is cut short (`going`); a push whose
/// pack was sent whole before may still land.
export function mirrorUnset(s: MirrorStorage): boolean {
  const was = configured(s.sql) !== null;
  s.sql.exec("DELETE FROM mirror");
  s.sql.exec("DELETE FROM mirror_refs");
  mirrorRetire(s);
  return was;
}

function markDue(sql: Sql, ref: string): void {
  if (ref === COMM_REF) return;
  sql.exec("INSERT INTO mirror_refs (ref, sent, sending_old, sending_to, due, stopped) VALUES (?, NULL, NULL, NULL, 1, NULL) ON CONFLICT (ref) DO UPDATE SET due = 1", ref);
}

/// A ref moved: due, in the write that moved it, where the repository is mirrored. What its
/// mirror stopped for, if it did, for the answer of the push.
export function mirrorLanded(s: MirrorStorage, ref: string): Stopped | null {
  const m = ref === COMM_REF ? null : configured(s.sql);
  if (!m) return null;
  markDue(s.sql, ref);
  const stopped = stoppedOf(s.sql, ref);
  // Due and not stopped: something is due.
  if (!stopped) schedule(s, undefined, m);
  return stopped;
}

function stoppedOf(sql: Sql, ref: string): Stopped | null {
  const stopped = sql.exec<{ stopped: string | null }>("SELECT stopped FROM mirror_refs WHERE ref = ?", ref).toArray()[0]?.stopped;
  return stopped ? (JSON.parse(stopped) as Stopped) : null;
}

/// A push to the ref answered again, as it landed before: what its mirror stopped for, and the
/// alarm set where something is due and the alarm was lost.
export function mirrorSeen(s: MirrorStorage, ref: string): Stopped | null {
  const m = ref === COMM_REF ? null : configured(s.sql);
  if (!m) return null;
  if (s.sql.exec("SELECT 1 FROM mirror_refs WHERE due = 1 AND stopped IS NULL LIMIT 1").toArray().length > 0) schedule(s, undefined, m);
  return stoppedOf(s.sql, ref);
}

/// The mirror and each of its refs, or null where the repository is not mirrored.
export function mirrorState(sql: Sql): { to: string; refs: Record<string, MirrorRef> } | null {
  const m = configured(sql);
  if (!m) return null;
  // Each ref an entry of its own, `__proto__` too.
  const refs: Record<string, MirrorRef> = Object.fromEntries(
    sql
      .exec<Row>("SELECT ref, sent, sending_old, sending_to, due, stopped FROM mirror_refs ORDER BY ref")
      .toArray()
      .map((r) => [r.ref, { sent: r.sent, due: r.due === 1, stopped: r.stopped ? (JSON.parse(r.stopped) as Stopped) : null }]),
  );
  return { to: m.name, refs };
}

/// A stopped ref's mirror started again, by the server's key: from where the ref was found, if it
/// was found moved (the push from there is held to being a fast-forward), or from where it was.
/// The key names the stop it looked at: the Artifacts repository (`to`), and for a ref found moved,
/// what it was found at (`found`, or "none" where it was taken away). A stop other than that one,
/// of another repository the mirror was set to since or found at another commit, is not started.
export function mirrorResume(s: MirrorStorage, ref: string, to: string, found: string | null): "started" | "not stopped" | "another stop" {
  const m = configured(s.sql);
  const row = s.sql.exec<Row>("SELECT ref, sent, sending_old, sending_to, due, stopped FROM mirror_refs WHERE ref = ?", ref).toArray()[0];
  if (!m || !row?.stopped) return "not stopped";
  const stopped = JSON.parse(row.stopped) as Stopped;
  if (m.name !== to) return "another stop";
  if (stopped.kind === "diverged" && (found === null || (stopped.found ?? "none") !== found)) return "another stop";
  const sent = stopped.kind === "diverged" ? stopped.found : row.sent;
  s.sql.exec("UPDATE mirror_refs SET sent = ?, sending_old = NULL, sending_to = NULL, stopped = NULL, due = 1 WHERE ref = ?", sent, ref);
  schedule(s);
  return "started";
}

/// What following a ref needs of its mirror (`src/follow.ts`): where it goes, what Artifacts is
/// known to have, whether a push of the mirror's is on its way, and why it stopped, if it did.
export function mirrorFollowing(sql: Sql, ref: string): { to: string; sent: string | null; sending: boolean; stopped: Stopped | null } | null {
  const m = configured(sql);
  const row = m && ref !== COMM_REF ? sql.exec<Row>("SELECT ref, sent, sending_old, sending_to, due, stopped FROM mirror_refs WHERE ref = ?", ref).toArray()[0] : undefined;
  if (!m || !row) return null;
  return { to: m.name, sent: row.sent, sending: row.sending_to !== null, stopped: row.stopped ? (JSON.parse(row.stopped) as Stopped) : null };
}

/// A Git writer's commits taken in: Artifacts has the ref at `now`, which the nv ref has too. Only
/// where nothing changed since following looked (the mirror's repository, `was`, no push of the
/// mirror's on its way, and no stop but a ref found moved); the ref is due, so that what nv's
/// writers pushed meanwhile goes on from there.
export function mirrorFollowed(s: MirrorStorage, ref: string, to: string, was: string, now: string): boolean {
  const seen = mirrorFollowing(s.sql, ref);
  if (!seen || seen.to !== to || seen.sent !== was || seen.sending || (seen.stopped && seen.stopped.kind !== "diverged")) return false;
  s.sql.exec("UPDATE mirror_refs SET sent = ?, stopped = NULL, due = 1 WHERE ref = ?", now, ref);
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
  const refs = s.sql.exec<{ ref: string }>("SELECT ref FROM mirror_refs WHERE due = 1 AND stopped IS NULL ORDER BY ref").toArray();
  // Nothing due: no token is minted for it, and the time of the last run stays.
  if (refs.length === 0) return void s.sql.exec("UPDATE mirror SET alarm = NULL");
  s.sql.exec("UPDATE mirror SET alarm = NULL, ran = ?", Date.now());
  const going = () => configured(s.sql)?.epoch === m.epoch;
  let waitFor: number | null = null;
  const backoff = () => Math.min(MIRROR_WAIT_MAX_MS, m.wait > 0 ? 2 * m.wait : MIRROR_WAIT_FIRST_MS);
  let pushes = 0;
  try {
    const target = await targetOf(artifacts, m.name, held);
    for (const { ref } of refs) {
      for (;;) {
        if (pushes >= MIRROR_PUSHES_PER_RUN || !going()) break;
        const step = await pushOnce(s, r, target, ref, going, (body) => told({ ...body, to: m.name }));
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
    // Set elsewhere or taken back meanwhile: the mirror as it is now has its own alarm.
    if (!going()) return;
    // Nothing is known of what happened (a token not minted, a push that threw): it is asked again
    // after a wait, and `sending`, if it was written, says what to look for.
    console.error(`the mirror to ${m.name} did not run: ${(error as Error).message}`);
    waitFor = backoff();
  }
  if (!going()) return;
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
  going: () => boolean,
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
  // Whether what the run read of the ref is what it is now: a follow (`mirrorFollowed`) can move
  // `sent` while the run waits on Artifacts, and an answer to a push from the old one is not the
  // ref's any more. Each write below comes in the same turn as this check, with no wait between.
  const stale = () => {
    const now = sql.exec<{ sent: string | null; stopped: string | null }>("SELECT sent, stopped FROM mirror_refs WHERE ref = ?", ref).toArray()[0];
    return !now || now.sent !== row.sent || now.stopped !== null;
  };
  let sent = false;
  let pushed: Pushed;
  try {
    pushed = await pushRef(r, target, ref, row.sent, new Uint8Array(at.tip), {
      limits: transport.limits,
      going,
      sending: async (old, to) => {
        if (!going()) throw new Stopping();
        if (stale()) throw new Stale();
        sql.exec("UPDATE mirror_refs SET sending_old = ?, sending_to = ? WHERE ref = ?", old, to, ref);
        sent = true;
      },
    });
  } catch (error) {
    if (error instanceof Stale) return { pushed: false, again: true };
    throw error;
  }
  // What this Artifacts repository answered is not the mirror's to write, once it is set elsewhere.
  if (!going()) throw new Stopping();
  // Nor once the ref was followed meanwhile: the ref is pushed again from where it is now. (Then
  // no push of this run's was sent: a follow is refused while one is on its way.)
  if (stale()) return { pushed: false, again: true };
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
      // `sending` is kept: busy may be the answer to the advertisement, which says nothing of a push
      // sent before, and a gateway's busy answer to a push does not say Git did not take it. The
      // next advertisement says: at `sent`, the push is sent again; at `sending`, it landed.
      return { pushed: sent, wait: pushed.retryAfter === null ? null : Math.min(MIRROR_RETRY_AFTER_MAX_MS, pushed.retryAfter * 1000) };
  }
}

/// A push of a ref whose mirror was followed while the push was planned.
class Stale extends Error {}

/// A run of a mirror that was set elsewhere or taken back while it ran.
class Stopping extends Error {
  constructor() {
    super("the mirror was set elsewhere or taken back");
  }
}

// --- Tokens for Git's readers ---------------------------------------------------------------------
//
// A key that may read a mirrored repository is handed a `read` token of its Artifacts repository,
// for an hour. Artifacts checks its own token, not the key, so the object keeps each token's id
// (never the token) with the label and the hash of the key it was handed to, and the repository it
// is of. A token whose key is not under its label any more, or whose repository is not the
// mirror's, is stale, and is revoked before the change that made it so is answered. A revoke
// Artifacts does not confirm keeps the id, is tried again on the alarm, and is said.

/// How long a token handed to a Git reader lives, in seconds.
export const READ_TOKEN_TTL_S = 3600;
/// What the server's own key is recorded as: no key of a repository has the label.
const SERVER = "server";

export type Handed =
  | { kind: "handed"; remote: string; token: string; expires: string }
  | { kind: "not mirrored" }
  | { kind: "no binding" }
  | { kind: "taken back" };

/// Whether the key a token was handed to is still under its label: the server's own key always is.
function holds(sql: Sql, label: string, hash: string): boolean {
  return label === SERVER || sql.exec("SELECT 1 FROM keys WHERE label = ? AND hash = ?", label, hash).toArray().length > 0;
}

/// A read token for the key of `hash` (null: the server's own key), of the mirror's repository.
export async function mirrorToken(s: MirrorStorage, artifacts: ArtifactsLike | undefined, hash: string | null): Promise<Handed> {
  const m = configured(s.sql);
  if (!m) return { kind: "not mirrored" };
  if (!artifacts) return { kind: "no binding" };
  const label = hash === null ? SERVER : s.sql.exec<{ label: string }>("SELECT label FROM keys WHERE hash = ?", hash).toArray()[0]?.label;
  if (label === undefined) return { kind: "taken back" };
  const of = hash ?? SERVER;
  const repo = await artifacts.get(m.name);
  let remote: string;
  let minted: { id: string; plaintext: string; expiresAt: string };
  try {
    remote = (await repo.info()).remote;
    minted = await repo.createToken("read", READ_TOKEN_TTL_S);
  } finally {
    repo[Symbol.dispose]?.();
  }
  const expires = Date.parse(minted.expiresAt);
  s.sql.exec("DELETE FROM mirror_tokens WHERE expires <= ?", Date.now());
  s.sql.exec(
    "INSERT OR REPLACE INTO mirror_tokens (id, name, label, hash, expires, retry, wait) VALUES (?, ?, ?, ?, ?, NULL, 0)",
    minted.id,
    m.name,
    label,
    of,
    Number.isNaN(expires) ? Date.now() + READ_TOKEN_TTL_S * 1000 : expires,
  );
  // Taken back, given another key, or the mirror set elsewhere while it was minted: revoked, and
  // not handed out.
  if (configured(s.sql)?.name !== m.name || !holds(s.sql, label, of)) {
    await mirrorRevokeStale(s, artifacts, { label });
    return { kind: "taken back" };
  }
  return { kind: "handed", remote, token: minted.plaintext, expires: minted.expiresAt };
}

/// Each token that is stale from now on set to be revoked: its key is no longer under its label
/// (taken back, or the label given another key), or its repository is not the mirror's (taken back
/// or set elsewhere). Called in the write that makes it so, so that a request killed before the
/// revoke leaves it to the alarm; and once set, it is revoked whatever comes after (the key granted
/// again as itself, the mirror set to its repository again), as the answer said it would be.
export function mirrorRetire(s: MirrorStorage): void {
  const set = s.sql
    .exec(
      `UPDATE mirror_tokens AS t SET retry = ?1, wait = 0
       WHERE t.retry IS NULL
         AND (t.name IS NOT (SELECT name FROM mirror) OR (t.label != ?2 AND NOT EXISTS (SELECT 1 FROM keys k WHERE k.label = t.label AND k.hash = t.hash)))
       RETURNING id`,
      Date.now() + MIRROR_WAIT_FIRST_MS,
      SERVER,
    )
    .toArray();
  if (set.length > 0) s.wake();
}

/// The tokens set to be revoked, revoked, and those past their time let go of: how many Artifacts
/// did not confirm. Those are kept, and tried again on the alarm, after a wait that doubles. Asked
/// for one `label`, only its tokens are tried (a key taken back or replaced); `due`, only those
/// whose time to be tried again has come (the alarm).
export async function mirrorRevokeStale(s: MirrorStorage, artifacts: ArtifactsLike | undefined, which: { label?: string; due?: boolean } = {}): Promise<number> {
  const sql = s.sql;
  const now = Date.now();
  sql.exec("DELETE FROM mirror_tokens WHERE expires <= ?", now);
  mirrorRetire(s);
  type Row = { id: string; name: string; wait: number };
  const set: Row[] = which.due
    ? sql.exec<Row>("SELECT id, name, wait FROM mirror_tokens WHERE retry IS NOT NULL AND retry <= ? ORDER BY retry", now).toArray()
    : which.label !== undefined
      ? sql.exec<Row>("SELECT id, name, wait FROM mirror_tokens WHERE label = ? AND retry IS NOT NULL ORDER BY id", which.label).toArray()
      : sql.exec<Row>("SELECT id, name, wait FROM mirror_tokens WHERE retry IS NOT NULL ORDER BY id").toArray();
  let unconfirmed = 0;
  for (const t of set) {
    let revoked = false;
    try {
      if (artifacts) {
        const repo = await artifacts.get(t.name);
        try {
          revoked = await repo.revokeToken(t.id);
        } finally {
          repo[Symbol.dispose]?.();
        }
      }
    } catch (error) {
      console.error(`a token of ${t.name} was not revoked: ${(error as Error).message}`);
    }
    if (revoked) {
      sql.exec("DELETE FROM mirror_tokens WHERE id = ?", t.id);
      continue;
    }
    // Gone meanwhile: revoked by the alarm, or by a request, while this one asked.
    const wait = Math.min(MIRROR_WAIT_MAX_MS, t.wait > 0 ? 2 * t.wait : MIRROR_WAIT_FIRST_MS);
    if (sql.exec("UPDATE mirror_tokens SET retry = ?, wait = ? WHERE id = ? RETURNING id", Date.now() + wait, wait, t.id).toArray().length > 0) unconfirmed++;
  }
  if (unconfirmed > 0) s.wake();
  return unconfirmed;
}
