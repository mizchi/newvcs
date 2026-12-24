// One repository: the part of it that has to be agreed on.
//
// Objects are immutable and named by their hash, so any number of writers
// can store them at once. What cannot be written at once is a ref: which
// commit a branch is at. A Durable Object runs one request at a time and its
// SQLite writes are synchronous, so a push is serialised here with no lock,
// no quorum round and no retry loop.
//
// A push hands over one commit. A commit is a list of changed paths on a
// parent, so the three outcomes need nothing but the paths:
//
// - The ref is at the commit's parent: the ref moves to the commit.
// - The ref has moved on, and nothing since touched the commit's paths: the
//   same changes are put on the new tip (only the parent, and so the id,
//   differs) and the ref moves there. The writer need not try again.
// - Something since touched the same paths: the commit is kept as a
//   divergence of the ref, for whoever resolves it. The push is not lost,
//   and the ref does not move.
//
// "Since" is answered from one table: for each path, the position in the
// ref's history at which it last changed. A push looks up its own paths and
// their parent directories, whatever the distance between its base and the
// tip, so a writer a million commits behind costs what one at the tip does.

import { DurableObject } from "cloudflare:workers";
import { changesOf, type Commit, decode, encode, folded, gitCommitBytes, hex, MAX_PATH, MODE_LINK, movedOnto, nameText, parentOf, parentsOf as everyParent, pathOk, refBeside, restOf, unsigned } from "./commit.ts";
import { eachEntry, MAX_FILES, MODE_DIR, MODE_GITLINK } from "./tree.ts";
import { foldChanged, LIVE, refoldLive, spellChange, spellSets, type Sql, unspell } from "./live.ts";
import { TAKEN_BACK } from "./body.ts";
import { RPC_MAX, unframed } from "./steps.ts";
import { blobId, objectId } from "./hash.ts";
import { type ArtifactsLike, type Held, MIRROR_SCHEMA, mirrorDue, mirrorFollowed, mirrorFollowing, mirrorLanded, mirrorResume, mirrorRetire, mirrorRevokeStale, mirrorRun, mirrorSeen, mirrorSet, mirrorState, type MirrorStorage, mirrorToken, mirrorUnset, nextWake, type Stopped } from "./mirror.ts";
import { readingOf } from "./bucket.ts";
import { COMM, COMM_REF, commChange, commFile, commPath, type CommFiles, type CommItem, fold, mergeFile, ulidOf } from "./comm.ts";

/// A commit's id, by the compiled BLAKE3: the JavaScript one is a twentieth of the speed, and a
/// commit of a large message or many paths was hashed several times at that speed (round 32: 0.6 s
/// a MiB of message).
const idOf = (encoded: Uint8Array) => objectId(3, encoded);

/// What a key may do in a repository. Writing includes reading.
/// What a key may do. `read` and `write` as ever; and for a team that promotes candidates
/// (mizchi/newvcs#98), a `worker` writes as `write` does, a `checker` records how checks went, and
/// a `supervisor` pins candidates, promotes them and says what is to be repaired. Each reads.
/// How deep a line of refs, each started on the one before, may go: as far as a clone follows
/// (`whole_history_at` in the client).
/// How many of a candidate's checks its answer shows: the newest.
export const CHECKS_SHOWN = 1024;
/// How many landings of one commit, and how many places it was sent on to, provenance lists: the
/// first of them, with how many there are (sixty-seventh round: 6,000 refs made 2.23 MB of them).
export const LANDINGS_SHOWN = 64;
export const STARTS_MAX = 64;

/// `commenter` reads, and writes a ref under the rule `comm` and nothing else (`docs/comm.md`).
export type May = "read" | "write" | "worker" | "checker" | "supervisor" | "commenter";
export const KINDS: readonly May[] = ["read", "write", "worker", "checker", "supervisor", "commenter"];
/// What a request asks to do. `comment` is a write to a ref under the rule `comm`.
export type Need = "read" | "write" | "check" | "supervise" | "comment";

/// Whether what a key may do is enough for what it asks.
export const enough = (has: May | null, needs: Need) =>
  has !== null &&
  (needs === "read" ||
    (needs === "write" && (has === "write" || has === "worker")) ||
    (needs === "comment" && (has === "write" || has === "worker" || has === "commenter")) ||
    (needs === "check" && has === "checker") ||
    (needs === "supervise" && has === "supervisor"));

/// An answer of the promotion's: what to say, and the status to say it with.
export type Answer = { status: number; body: Record<string, unknown> };
const refusal = (status: number, error: string): Answer => ({ status, body: { error } });
/// Said at the end of what a ref under the rule `comm` refuses, so that the Worker answers it as the
/// rule's refusal.
export const COMM_REFUSED = " (the rule `comm`)";
/// The same, refused for what the key that pushed may do: answered 403, not 400.
export const COMM_FORBIDDEN = " (the rule `comm`, for this key)";
/// How many issues and pull requests a listing holds at most.
export const COMM_PAGE = 1000;
/// The rule of a ref that only promotion moves.
export const PROMOTED = "promoted";
/// How many commits one push carries at most. What a push makes the repository do while every
/// other request of it waits, and what it holds meanwhile, grows with its commits (round 29: a push
/// of 80,000 small commits, 15 MiB, held the repository for 20 s on `cf dev`, and made workerd
/// hold 470 MB more where a deployed Worker has 128 MB). The client refuses to send more, and says
/// how to make fewer.
export const PUSH_COMMITS_MAX = 4096;

/// How many paths one push changes at most, over all its commits. The repository writes rows for
/// each while every other request of it waits, and on `cf dev` every other request of the server
/// (round 32: one commit of 300,000 paths held it 44.7 s). A tree of 91,497 files is one push; a
/// commit that sets more is made as more than one, or sets a directory whole (`nv link`). The
/// client sends history in pushes within it (`PUSH_PATHS_MAX`, `src/remote.rs`).
export const PUSH_PATHS_MAX = 100_000;

/// What a page of a merge's side commits holds at most (`sidesOf`): handed over in hex, in JSON,
/// it is twice that.
export const SIDES_PAGE = 4 << 20;

/// How many parts the paths of one push have at most, over all its commits: each directory on the
/// way and the file's own name. Reading a path, and landing it, costs its parts; a push of 100,000
/// paths ten deep is within it. The client sends history in pushes within it (`src/remote.rs`).
export const PUSH_PARTS_MAX = 1_000_000;

/// The parts of the paths a commit, as sent, changes, read from where each says how long it is:
/// nothing decoded or checked, and a commit cut short counts what it has.
export function partsOf(bytes: Uint8Array): number {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let at = 0;
  const u32 = () => (at + 4 <= bytes.length ? view.getUint32((at += 4) - 4, true) : -1);
  const parents = u32();
  if (parents < 0) return 0;
  at += 32 * parents;
  const said = u32();
  if (said < 0) return 0;
  at += said;
  let parts = 0;
  for (let n = u32(); n > 0; n--) {
    const length = u32();
    if (length < 0 || at + length > bytes.length) return parts;
    parts += 1;
    for (let i = at; i < at + length; i++) if (bytes[i] === 0x2f) parts += 1;
    at += length;
    if (at >= bytes.length) return parts;
    const kind = bytes[at]!;
    at += kind === 0 ? 1 : 1 + 4 + 32;
  }
  return parts;
}

export const PROMOTED_ONLY = "moves only by promotion: push to another ref, and have a candidate of it pinned and promoted";
/// Why a candidate is too far ahead to be promoted in one step, and what to do.
const farther = (ref: string, commits: number, what = `${PUSH_COMMITS_MAX.toLocaleString("en-US")} commits`) =>
  `a promotion takes what a push may, at most ${what}, and this candidate is ${commits.toLocaleString("en-US")} commits past \`${ref}\`'s tip: pin one nearer first`;
export const promotedOnly = (ref: string) => `\`${ref}\` ${PROMOTED_ONLY}`;
/// How many parents an encoded commit names: its first four bytes.
const parentsOf = (bytes: Uint8Array) => new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength).getUint32(0, true);
const unhexId = (h: string) => Uint8Array.from(h.match(/../g)!.map((b) => parseInt(b, 16)));
/// The most bytes of what a supervisor says to a worker.
export const SAY_MAX = 4096;
/// The most events one read hands over.
export const EVENTS_PAGE = 1000;
export type Step = { seq: number; id: string; bytes: Uint8Array };
/// Where a file's content is in the bucket: at `at` in the pack `pack`, or
/// in an object of its own when `pack` is null.
/// Where a content is in the bucket: in a pack, from `at`, `length` bytes; or by itself. `raw`,
/// where those bytes are a zstd frame a client sent: how large the content is that it holds.
export type Placed = { id: Uint8Array; pack: Uint8Array | null; at: number; length: number; raw?: number };
/// Where many contents are, as bytes and numbers rather than an object each, to cross between the
/// Worker and an object: the ids end to end, 32 bytes each; their packs the same way (zeros for
/// one kept by itself); and four numbers for each: whether it is in a pack (1) or not (0), where
/// in it, how many bytes, and how large it is unpacked (-1 where it is kept as it is).
export type Spots = { ids: Uint8Array; packs: Uint8Array; nums: Float64Array };

export function spotsOf(placed: Placed[]): Spots {
  const spots = { ids: new Uint8Array(32 * placed.length), packs: new Uint8Array(32 * placed.length), nums: new Float64Array(4 * placed.length) };
  placed.forEach((c, i) => {
    spots.ids.set(c.id, 32 * i);
    if (c.pack) spots.packs.set(c.pack, 32 * i);
    spots.nums.set([c.pack ? 1 : 0, c.at, c.length, c.raw ?? -1], 4 * i);
  });
  return spots;
}

export function placedOf(spots: Spots, from = 0, to = spots.ids.length / 32): Placed[] {
  const out: Placed[] = [];
  for (let i = from; i < to; i++) {
    const [inPack, at, length, raw] = spots.nums.subarray(4 * i, 4 * i + 4);
    out.push({
      id: spots.ids.slice(32 * i, 32 * i + 32),
      pack: inPack === 1 ? spots.packs.slice(32 * i, 32 * i + 32) : null,
      at: at!,
      length: length!,
      ...(raw! >= 0 ? { raw: raw! } : {}),
    });
  }
  return out;
}
/// A push that landed: `merged` names the paths the server merged by union, if it did.
/// `again`: the commits were on the ref before this push, which the ref may have gone on past; the
/// Worker does not hand it on.
export type Landed = {
  status: "updated" | "rebased";
  commit: string;
  commits: string[];
  seq: number;
  behind: number;
  since: Step[];
  merged?: string[];
  again?: true;
  /// With `again`: the commits were landed by another sending, not this one, which carried the same
  /// commit objects (ninety-eighth round: two writers of one identity made one commit object in one
  /// second; the second's push was answered as if it had landed it, and it took the other's change
  /// back off the ref as its own).
  theirs?: true;
  /// Paths the push changed that another key's live declaration holds (`scope`): said, not refused.
  scoped?: Scoped[];
  /// Why the mirror of the ref to Artifacts stopped, where it did (`src/mirror.ts`): the push
  /// landed all the same.
  mirror?: { stopped: Stopped };
};
/// A path a push changed, the key whose declaration holds it, and the path declared.
export type Scoped = { path: string; by: string; held: string };
export type PushResult =
  | Landed
  | { status: "conflict"; commit: string; tip: string; paths: string[]; behind: number }
  | { status: "unknown-base"; tip: string | null }
  | { status: "withdrawn" }
  /// Asked to land only on the ref's tip (`ff`), and the ref was elsewhere: nothing landed.
  | { status: "moved"; tip: string | null };

/// Who sent a push, and each of its commits as it was sent: what `accept` keeps beside a commit
/// that lands as another, and asks declarations about.
/// Who sent a push, and of a ref under the rule `comm`, what each of its files says.
type Sender = { submitted: (i: number) => Uint8Array; asker: string | null; comm?: CommFiles };

/// How long a declaration of paths holds when its holder neither pushes nor declares again, in
/// seconds, unless it says; and the longest it may say.
export const SCOPE_TTL = 1800;
export const SCOPE_TTL_MAX = 86400;
/// The most paths one declaration names.
export const SCOPE_PATHS = 256;
/// The most refs one label holds declarations on at once: what a label holds is what taking its
/// key back lets go of in one step (sixty-third round: 6,000 refs of 256 paths held the
/// repository 4.3 s).
export const SCOPE_REFS = 64;

/// A path's entry, as a pusher states it and as the server knows it.
export type Stated = { mode: number; id: string };
/// What a path of a pull request was or is: nothing, or an entry; a file found in a directory set
/// whole has `within`, the tree whose entry says its mode.
export type PullSide = { mode: number; id: string; within: string | null } | null;
export type PullChange = { path: string; old: PullSide; new: PullSide };
/// Where the head of a pull request was when what it changes was read: its ref and how far.
export type PullAt = { ref: string; hi: number };
/// What a pusher says of the paths it changes that `.gitattributes` merges by union: each one's
/// entry at the push's base, and the `.gitattributes` files above it there (`null`: none).
export type Attested = { union: { path: string; base: Stated | null }[]; attributes: { path: string; entry: Stated | null }[] };
/// What a merge on the server needs, all of it checked: for each path, the entry at the push's
/// base, the ref's at its tip, and the push's in each of its commits (`null`: not changed there).
export type UnionPlan = {
  tip: string;
  tipSeq: number;
  /// `base` is `null` for a path new on both sides: merged on nothing, as Git merges it.
  paths: { path: string; mode: number; base: string | null; theirs: string; chain: (string | null)[] }[];
  attributes: { dir: string; id: string }[];
  contents: Placed[];
};

const decoder = nameText;
const encoder = new TextEncoder();
const REGULAR = [0o100644, 0o100755, 0o100664];
const attributesAt = (dir: string) => (dir ? `${dir}/.gitattributes` : ".gitattributes");

/// How many pushes a ref keeps of those it refused: the newest. A refused push is its writer's
/// to merge and send again; what is kept here is for whoever wants to see what was refused, and
/// a ref with writers at work all day refuses all day.
const ASIDE = 64;
/// How many bytes of the paths a refused push clashed on are kept with it, as JSON: the first of
/// them, and how many there were. All of them are in its commits, which are kept too; what a ref
/// keeps aside is then 64 pushes of 64 KiB at most, one value however many paths each clashed on
/// (round 30: seven refusals on 5,000 paths of 1 KB each were past the 32 MiB that may cross from
/// here, and `divergent` was workerd's error until 64 newer refusals pushed them out; one on more
/// than 2 MB of paths was past what a row holds).
export const ASIDE_PATHS_MAX = 64 << 10;
/// How many commits of a ref's history one answer from here lists (`log`): a page of the answer,
/// well under what may cross, however long the history is.
export const LOG_PAGE = 8192;
/// How many values one statement of a Durable Object's SQLite binds at most.
const PARAMS_MAX = 100;

/// The first of `paths` that fit in `ASIDE_PATHS_MAX` bytes as JSON, at least one.
function keptOf(paths: string[]): string[] {
  const kept: string[] = [];
  let size = 2;
  for (const path of paths) {
    const more = JSON.stringify(path).length + 1;
    if (kept.length > 0 && size + more > ASIDE_PATHS_MAX) break;
    // One path is 1,024 bytes at most, and so well under the bound by itself.
    kept.push(path);
    size += more;
  }
  return kept;
}
/// The most of a commit one row holds: a Durable Object's SQLite takes a row of 2 MB at most, and
/// a commit may be larger (twenty-third round: one of 4 MB was refused by SQLite, with its words).
/// The rest is in `commit_parts`, in order.
export const ROW_MAX = 1 << 20;
/// What the Worker says of each directory of an adoption's part: its longest path, how many files
/// it holds, whether a link may be below it (1) or not (0), and where it is in the pack (-1: it
/// was placed before).
export const ADOPT_NOTES = 4;
/// What is asked of a ref by every reading of a path in it.
type RefFacts = { indexed: boolean; started: () => { origin: string; seq: number } | null; startedUnknown: () => boolean };


export class Repo extends DurableObject<Env> {
  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    // A repository nobody was given yet has nothing stored, and asking whether a key opens it
    // (`may`) stores nothing: whoever has no key cannot make the server keep anything, not even
    // an empty repository under every name they can think of.
    if (ctx.storage.sql.exec("SELECT 1 FROM sqlite_master WHERE name = 'refs' ").toArray().length > 0) this.schema();
  }

  /// Whether the tables are there. Every way in but `may` sees to it that they are.
  private made = false;

  private schema(): void {
    if (this.made) return;
    this.made = true;
    // Whether the store is older than the table of labels, and the times an item keeps (`gh`).
    const labelsKept = this.ctx.storage.sql.exec("SELECT 1 FROM sqlite_master WHERE name = 'comm_labels'").toArray().length > 0;
    this.ctx.storage.sql.exec(`
      CREATE TABLE IF NOT EXISTS refs (name TEXT PRIMARY KEY, tip BLOB NOT NULL, seq INTEGER NOT NULL);
      CREATE TABLE IF NOT EXISTS history (ref TEXT NOT NULL, seq INTEGER NOT NULL, id BLOB NOT NULL, PRIMARY KEY (ref, seq));
      CREATE INDEX IF NOT EXISTS history_by_id ON history (ref, id);
      CREATE INDEX IF NOT EXISTS history_by_commit ON history (id);
      CREATE TABLE IF NOT EXISTS ref_origin (ref TEXT PRIMARY KEY, origin TEXT NOT NULL, seq INTEGER NOT NULL) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS changed (ref TEXT NOT NULL, path TEXT NOT NULL, seq INTEGER NOT NULL, PRIMARY KEY (ref, path)) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS commits (id BLOB PRIMARY KEY, bytes BLOB NOT NULL);
      CREATE TABLE IF NOT EXISTS commit_parts (id BLOB NOT NULL, n INTEGER NOT NULL, bytes BLOB NOT NULL, PRIMARY KEY (id, n)) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS divergent (ref TEXT NOT NULL, id BLOB NOT NULL, onto BLOB NOT NULL, paths TEXT NOT NULL);
      CREATE TABLE IF NOT EXISTS landed (ref TEXT NOT NULL, sent BLOB NOT NULL, landed BLOB NOT NULL, moved INTEGER NOT NULL, PRIMARY KEY (ref, sent)) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS placed (id BLOB PRIMARY KEY, pack BLOB, at INTEGER NOT NULL, length INTEGER NOT NULL) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS trees (id BLOB PRIMARY KEY) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS tree_entries (tree BLOB NOT NULL, name TEXT NOT NULL, child BLOB NOT NULL, dir INTEGER NOT NULL, PRIMARY KEY (tree, name)) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS tree_depth (id BLOB PRIMARY KEY, deepest INTEGER NOT NULL) WITHOUT ROWID;
      ${LIVE}
      CREATE TABLE IF NOT EXISTS path_index (ref TEXT NOT NULL, path TEXT NOT NULL, seq INTEGER NOT NULL, mode INTEGER, id BLOB, PRIMARY KEY (ref, path, seq)) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS indexed (ref TEXT PRIMARY KEY, since INTEGER NOT NULL);
      CREATE TABLE IF NOT EXISTS spelled_from_start (ref TEXT PRIMARY KEY) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS links_awaited (id BLOB PRIMARY KEY) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS tree_links (tree BLOB NOT NULL, child BLOB NOT NULL, PRIMARY KEY (tree, child)) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS tree_files (id BLOB PRIMARY KEY, files INTEGER NOT NULL, linked INTEGER NOT NULL) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS ref_dirs (ref TEXT NOT NULL, path TEXT NOT NULL, files INTEGER NOT NULL, PRIMARY KEY (ref, path)) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS links_checked (id BLOB PRIMARY KEY) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS trees_whole (id BLOB PRIMARY KEY) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS landed_merged (ref TEXT NOT NULL, sent BLOB NOT NULL, paths TEXT NOT NULL, PRIMARY KEY (ref, sent)) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS landed_scoped (ref TEXT NOT NULL, sent BLOB NOT NULL, said TEXT NOT NULL, PRIMARY KEY (ref, sent)) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS withdrawn_sendings (ref TEXT NOT NULL, sent BLOB NOT NULL, sending BLOB NOT NULL, PRIMARY KEY (ref, sent, sending)) WITHOUT ROWID;
      CREATE INDEX IF NOT EXISTS withdrawn_by_sending ON withdrawn_sendings (ref, sending);
      CREATE TABLE IF NOT EXISTS sent_by (ref TEXT NOT NULL, id BLOB NOT NULL, sending BLOB NOT NULL, PRIMARY KEY (ref, id, sending)) WITHOUT ROWID;
      CREATE INDEX IF NOT EXISTS sent_by_sending ON sent_by (ref, sending);
      CREATE TABLE IF NOT EXISTS landed_count (ref TEXT NOT NULL, sent BLOB NOT NULL, count INTEGER NOT NULL, PRIMARY KEY (ref, sent)) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS framed (id BLOB PRIMARY KEY, raw INTEGER NOT NULL) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS aside (ref TEXT NOT NULL, sent BLOB NOT NULL, id BLOB NOT NULL, PRIMARY KEY (ref, sent, id)) WITHOUT ROWID;
      CREATE INDEX IF NOT EXISTS aside_by_id ON aside (id);
      CREATE TABLE IF NOT EXISTS sides (ref TEXT NOT NULL, merge BLOB NOT NULL, n INTEGER NOT NULL, id BLOB NOT NULL, PRIMARY KEY (ref, merge, n)) WITHOUT ROWID;
      CREATE INDEX IF NOT EXISTS sides_by_id ON sides (ref, id);
      CREATE INDEX IF NOT EXISTS sides_by_commit ON sides (id);
      CREATE INDEX IF NOT EXISTS sides_by_merge ON sides (merge, ref, n);
      CREATE TABLE IF NOT EXISTS keys (label TEXT PRIMARY KEY, hash TEXT NOT NULL UNIQUE, may TEXT NOT NULL, made INTEGER NOT NULL) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS ref_rules (ref TEXT PRIMARY KEY, rule TEXT NOT NULL) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS policies (id TEXT PRIMARY KEY, made INTEGER NOT NULL) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS candidates (id INTEGER PRIMARY KEY AUTOINCREMENT, ref TEXT NOT NULL, source TEXT NOT NULL, commit_id TEXT NOT NULL, expect TEXT NOT NULL, policy TEXT NOT NULL, by TEXT NOT NULL, at INTEGER NOT NULL, pr INTEGER);
      CREATE TABLE IF NOT EXISTS checks (candidate INTEGER NOT NULL, attempt TEXT NOT NULL, policy TEXT NOT NULL, outcome TEXT NOT NULL, checker TEXT NOT NULL, key TEXT, at INTEGER NOT NULL, PRIMARY KEY (candidate, attempt));
      CREATE TABLE IF NOT EXISTS promotions (candidate INTEGER PRIMARY KEY, receipt TEXT NOT NULL);
      CREATE TABLE IF NOT EXISTS stale (candidate INTEGER PRIMARY KEY);
      CREATE TABLE IF NOT EXISTS events (seq INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, at INTEGER NOT NULL, body TEXT NOT NULL);
      CREATE TABLE IF NOT EXISTS provenance (landed BLOB PRIMARY KEY, submitted BLOB NOT NULL, ref TEXT NOT NULL, seq INTEGER NOT NULL, by TEXT NOT NULL, at INTEGER NOT NULL, signed BLOB) WITHOUT ROWID;
      CREATE INDEX IF NOT EXISTS provenance_submitted ON provenance (submitted);
      CREATE TABLE IF NOT EXISTS comm_items (ref TEXT NOT NULL, number INTEGER NOT NULL, dir TEXT NOT NULL, item TEXT NOT NULL, state TEXT NOT NULL, kind TEXT NOT NULL, PRIMARY KEY (ref, number)) WITHOUT ROWID;
      CREATE UNIQUE INDEX IF NOT EXISTS comm_items_dir ON comm_items (ref, dir);
      CREATE TABLE IF NOT EXISTS comm_files (ref TEXT NOT NULL, path TEXT NOT NULL, number INTEGER NOT NULL, seq INTEGER NOT NULL, kind TEXT NOT NULL, by TEXT NOT NULL, at INTEGER NOT NULL, PRIMARY KEY (ref, path)) WITHOUT ROWID;
      CREATE INDEX IF NOT EXISTS comm_files_number ON comm_files (ref, number, seq, path);
      CREATE TABLE IF NOT EXISTS comm_labels (ref TEXT NOT NULL, name TEXT NOT NULL, PRIMARY KEY (ref, name)) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS scopes (ref TEXT NOT NULL, by TEXT NOT NULL, path TEXT NOT NULL, ttl INTEGER NOT NULL, active INTEGER NOT NULL, PRIMARY KEY (ref, by, path)) WITHOUT ROWID;
      CREATE INDEX IF NOT EXISTS scopes_by ON scopes (by, ref);
      CREATE TABLE IF NOT EXISTS git_of (id BLOB PRIMARY KEY, sha BLOB NOT NULL, kind INTEGER NOT NULL, tree BLOB) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS git_named (sha BLOB PRIMARY KEY, id BLOB NOT NULL, kind INTEGER NOT NULL) WITHOUT ROWID;
      CREATE TABLE IF NOT EXISTS git_trees (sha BLOB NOT NULL, n INTEGER NOT NULL, bytes BLOB NOT NULL, PRIMARY KEY (sha, n)) WITHOUT ROWID;
      ${MIRROR_SCHEMA}
    `);
    // Made by an older build, once: the labels its issues have now are the ones known, and an
    // item's times are those of its files, as they landed (the reason of a close is not read).
    if (!labelsKept) {
      const sql = this.ctx.storage.sql;
      sql.exec("INSERT OR IGNORE INTO comm_labels (ref, name) SELECT i.ref, j.value FROM comm_items i, json_each(i.item, '$.labels') j");
      sql.exec(
        `UPDATE comm_items SET item = json_set(item,
           '$.at', (SELECT min(f.at) FROM comm_files f WHERE f.ref = comm_items.ref AND f.number = comm_items.number),
           '$.changed', (SELECT max(f.at) FROM comm_files f WHERE f.ref = comm_items.ref AND f.number = comm_items.number),
           '$.closedAt', CASE WHEN state = 'open' THEN NULL ELSE (SELECT max(f.at) FROM comm_files f WHERE f.ref = comm_items.ref AND f.number = comm_items.number AND f.kind IN ('close', 'merge')) END,
           '$.reason', NULL)
         WHERE json_type(item, '$.at') IS NULL`,
      );
    }
    // A candidate made by an older build was pinned for no pull request.
    if (this.ctx.storage.sql.exec("SELECT 1 FROM pragma_table_info('candidates') WHERE name = 'pr'").toArray().length === 0) {
      this.ctx.storage.sql.exec("ALTER TABLE candidates ADD COLUMN pr INTEGER");
    }
    // The spellings of a ref kept under an older fold than this build's are folded again.
    refoldLive(this.ctx.storage.sql as unknown as Sql);
    // And the paths each ref changed, by their folded spelling.
    foldChanged(this.ctx.storage.sql as unknown as Sql);
  }

  /// What the bearer of a key may do here: the key is known by its hash, never kept itself.
  may(hash: string): May | null {
    if (!this.made) return null;
    const [row] = this.ctx.storage.sql.exec("SELECT may FROM keys WHERE hash = ?", hash).toArray();
    return row ? (row.may as May) : null;
  }

  /// A key under a label, in place of the one the label had: the old one opens nothing from here on.
  /// A key is under one label: granted under a second, it would take the first one's place unsaid,
  /// and the first could no longer be taken back (twenty-second round). The label it has already,
  /// where it has another, and nothing is granted.
  grant(label: string, hash: string, may: May): string | null {
    this.schema();
    const sql = this.ctx.storage.sql;
    const [other] = sql.exec<{ label: string }>("SELECT label FROM keys WHERE hash = ? AND label != ?", hash, label).toArray();
    if (other) return other.label;
    return this.ctx.storage.transactionSync(() => {
      // The key it replaces is taken back as by `revoke`, and what it declared let go of with it
      // (sixty-second round: the declarations stayed, held by the new key, with no event).
      // So is it where the label's key may no longer write, and so could never let it go itself
      // (sixty-fifth round: granted again with its own key as `read` or `supervisor`, its
      // declarations held others off the paths until they lapsed).
      const [old] = sql.exec<{ hash: string }>("SELECT hash FROM keys WHERE label = ?", label).toArray();
      if (old && (old.hash !== hash || !enough(may, "write"))) this.letGoOf(label);
      sql.exec("INSERT OR REPLACE INTO keys (label, hash, may, made) VALUES (?, ?, ?, ?)", label, hash, may, Date.now());
      // The old key's tokens for Git's readers set to be revoked in this write (`docs/artifacts.md`).
      mirrorRetire(this.mirrorStore());
      return null;
    });
  }

  /// Let go of what a label declared, each with an event, as a release is.
  private letGoOf(label: string): void {
    const sql = this.ctx.storage.sql;
    const held = sql.exec<{ ref: string; path: string }>("SELECT ref, path FROM scopes WHERE by = ? ORDER BY ref, path", label).toArray();
    sql.exec("DELETE FROM scopes WHERE by = ?", label);
    const byRef = new Map<string, string[]>();
    for (const { ref, path } of held) byRef.set(ref, [...(byRef.get(ref) ?? []), path]);
    for (const [ref, paths] of byRef) this.event("released", { ref, by: label, paths });
  }

  /// The hash of the key a label has here, if it has one.
  hashOf(label: string): string | null {
    if (!this.made) return null;
    const [row] = this.ctx.storage.sql.exec<{ hash: string }>("SELECT hash FROM keys WHERE label = ?", label).toArray();
    return row?.hash ?? null;
  }

  /// On the one object that holds every repository's grants (`KEY_INDEX`): a key's grants are all a
  /// checker's or none of them is. A check runs a candidate's code with a checker's key, so that
  /// key may do nothing anywhere that the code should not (fifty-second round: a key that was a
  /// checker in one repository was a supervisor in another, and nothing asked). What is claimed
  /// is claimed before the repository grants it, in one step with the look at what conflicts, and
  /// let go of after: a grant cut short or refused leaves a claim that refuses more, never less.
  /// The repositories whose grants of the key conflict, or none.
  claim(hash: string, repo: string, may: May): string[] {
    const sql = this.ctx.storage.sql;
    sql.exec("CREATE TABLE IF NOT EXISTS claims (hash TEXT NOT NULL, repo TEXT NOT NULL, may TEXT NOT NULL, PRIMARY KEY (hash, repo, may)) WITHOUT ROWID");
    const checker = may === "checker";
    // The repository asked of too: a checker's key granted again there under its own label, as
    // something else, is a checker's key made something else (fifty-fourth round: it became a
    // supervisor's in its own repository, and so could be one anywhere).
    const conflicts = sql
      .exec<{ repo: string; may: string }>("SELECT DISTINCT repo, may FROM claims WHERE hash = ?", hash)
      .toArray()
      .filter((row) => (row.may === "checker") !== checker)
      .map((row) => `${row.repo} (\`${row.may}\`)`);
    if (conflicts.length > 0) return [...new Set(conflicts)].sort();
    sql.exec("INSERT OR IGNORE INTO claims (hash, repo, may) VALUES (?, ?, ?)", hash, repo, may);
    return [];
  }

  /// What a key is in a repository now that the repository has said (`null`: nothing): every
  /// other claim of it there goes.
  settle(hash: string, repo: string, may: May | null): void {
    const sql = this.ctx.storage.sql;
    sql.exec("CREATE TABLE IF NOT EXISTS claims (hash TEXT NOT NULL, repo TEXT NOT NULL, may TEXT NOT NULL, PRIMARY KEY (hash, repo, may)) WITHOUT ROWID");
    sql.exec("DELETE FROM claims WHERE hash = ? AND repo = ? AND may != ?", hash, repo, may ?? "");
  }

  /// Refuse, as a key taken back, a request whose key no longer may do what it asks. Asked in the
  /// same synchronous step as the write it guards, so that a key taken back before the write is
  /// refused by it, however long the request took to get here (twenty-second round: a push whose
  /// body had come, checked, landed after its key was taken back). `null` is the server's own key.
  private hold(asker: string | null, needs: Need): void {
    if (asker !== null && !enough(this.may(asker), needs)) throw new Error(TAKEN_BACK);
  }

  /// A push its workspace did not hear back from, asked after by the last commit it sent and the
  /// sending it named: whether it landed, and where it did not, that that sending never will,
  /// whenever it comes (seventy-fourth round: sent again as it was noted, a commit taken back
  /// since landed on the ref). In one step with every landing, so that a sending still on its way
  /// either landed before or is refused after. Only that sending: the same commit pushed again,
  /// by the workspace or by any other, is another (seventy-fifth round: withdrawn by its commit,
  /// it was refused for ever, to everyone, and a key that writes could withdraw a push of
  /// somebody else's whose id it had seen; a sending's name is the pusher's to know).
  withdraw(
    asker: string | null,
    ref: string,
    sent: Uint8Array,
    sending: Uint8Array,
  ): { landed: true } | { withdrawn: true; onRef?: true } | { error: string; status: number; rule?: string } {
    this.schema();
    return this.ctx.storage.transactionSync(() => {
      // What may push to the ref may withdraw what it sent there: a commenter's key on a ref under
      // the rule `comm`, decided here, with the rule as it is now.
      this.hold(asker, this.rule(ref) === COMM ? "comment" : "write");
      const sql = this.ctx.storage.sql;
      // Under a rule too: a withdrawal moves nothing, and a sending made before the rule may still
      // be on its way, to land once the rule is taken away (seventy-eighth round: refused for the
      // rule, the workspace that sent it could neither know nor see to it that it never lands).
      if (sql.exec("SELECT 1 FROM refs WHERE name = ?", ref).toArray().length === 0) {
        for (const { name: other } of sql.exec<{ name: string }>("SELECT name FROM refs").toArray()) {
          const why = refBeside(ref, other);
          if (why) return { error: why, status: 400 };
        }
      }
      // Landed, by this push or as part of a longer one, or as the ref's own: on the ref (seventy-
      // fifth round: a commit in the middle of a push that landed was answered withdrawn).
      // Or made again on a newer tip, under another id (seventy-sixth round: a commit of a push
      // that landed rebased was answered withdrawn).
      const onRef =
        sql.exec("SELECT 1 FROM landed WHERE ref = ? AND sent = ?", ref, sent).toArray().length > 0 ||
        // Not the parent a ref's first commit brings along at position 0: nothing landed it on this
        // ref (ninety-seventh round: a sending that sent nothing was told it had landed it).
        sql.exec("SELECT 1 FROM history WHERE ref = ? AND id = ? AND seq > 0", ref, sent).toArray().length > 0 ||
        sql.exec("SELECT 1 FROM provenance WHERE submitted = ? AND ref = ?", sent, ref).toArray().length > 0;
      // By that sending, or by one nothing was noted of: landed. By others only, the commit is
      // theirs on the ref and this sending did not land (ninety-sixth round: two writers of one
      // identity made one commit object in one second; the second's push landed it, and the first,
      // which had taken it back, was told its own push had landed, and took the other's change
      // off the ref).
      // A sending that landed is landed, by whichever of its commits it is asked after: the first
      // of a push may be another writer's, landed before it (ninety-ninth round: answered
      // withdrawn, the sending that had landed the rest was refused when it was sent again).
      if (sql.exec("SELECT 1 FROM sent_by WHERE ref = ? AND sending = ? LIMIT 1", ref, sending).toArray().length > 0) return { landed: true as const };
      if (onRef) {
        const by = sql.exec<{ sending: ArrayBuffer }>("SELECT sending FROM sent_by WHERE ref = ? AND id = ?", ref, sent).toArray();
        if (by.length === 0 || by.some((row) => hex(new Uint8Array(row.sending)) === hex(sending))) return { landed: true as const };
      }
      sql.exec("INSERT OR IGNORE INTO withdrawn_sendings (ref, sent, sending) VALUES (?, ?, ?)", ref, sent, sending);
      if (onRef) return { withdrawn: true as const, onRef: true as const };
      // Refused as a conflict and kept aside, its answer lost: taken back, it is not kept aside
      // either (seventy-sixth round: its commits stayed readable as a conflict of the ref's).
      this.dropAside(ref, sent);
      return { withdrawn: true as const };
    });
  }

  /// A push answered as one that landed before: said to be another sending's where its last commit
  /// was landed by sendings this one is not among. One nothing was noted of (the server's own, or
  /// a push that named no sending) is not said to be anyone's.
  private whose(ref: string, sent: Uint8Array, sending: Uint8Array | null, landed: PushResult): PushResult {
    if (landed.status !== "updated" && landed.status !== "rebased") return landed;
    // Answered again as it landed: with what its mirror stopped for, as the first answer had it,
    // and the mirror's alarm set if it was lost.
    const stopped = mirrorSeen(this.mirrorStore(), ref);
    const result: PushResult = stopped ? { ...landed, mirror: { stopped } } : landed;
    if (sending === null) return result;
    const by = this.ctx.storage.sql.exec<{ sending: ArrayBuffer }>("SELECT sending FROM sent_by WHERE ref = ? AND id = ?", ref, sent).toArray();
    if (by.length === 0 || by.some((row) => hex(new Uint8Array(row.sending)) === hex(sending))) return result;
    return { ...result, theirs: true };
  }

  /// Which of `ids`, as the ref has them, one of `sendings` landed on it: sent as they are, or
  /// made again on a newer tip under ids of the server's making. A workspace asks this of the
  /// commits it would take back off the ref as its own (ninety-ninth round: taken from what it had
  /// sent, a commit another writer had landed before it, on that ref or on another, was taken
  /// back, and that writer's change with it). A sending withdrawn landed nothing.
  own(ref: string, sendings: Uint8Array[], ids: Uint8Array[]): string[] {
    this.schema();
    const sql = this.ctx.storage.sql;
    const mine = new Set(sendings.map(hex));
    const by = (id: Uint8Array | ArrayBuffer) =>
      sql.exec<{ sending: ArrayBuffer }>("SELECT sending FROM sent_by WHERE ref = ? AND id = ?", ref, id).toArray().some((row) => mine.has(hex(new Uint8Array(row.sending))));
    return ids
      .filter((id) => {
        if (sql.exec("SELECT 1 FROM history WHERE ref = ? AND id = ?", ref, id).toArray().length === 0) return false;
        if (by(id)) return true;
        const from = sql.exec<{ submitted: ArrayBuffer }>("SELECT submitted FROM provenance WHERE landed = ? AND ref = ?", id, ref).toArray()[0];
        return from !== undefined && by(from.submitted);
      })
      .map(hex);
  }

  /// A push whose first commits the ref had already landed the rest: how many, kept, so that sent
  /// again with all of them it gets the same commits (ninety-ninth round: it was told it had
  /// landed them all, the other writer's among them).
  private landedPart(ref: string, sent: Uint8Array, from: number, count: number, result: PushResult): PushResult {
    if (from > 0 && (result.status === "updated" || result.status === "rebased")) {
      this.ctx.storage.sql.exec("INSERT OR REPLACE INTO landed_count (ref, sent, count) VALUES (?, ?, ?)", ref, sent, count);
    }
    return result;
  }

  /// Which sending landed each commit of a push, by the id it was sent under: a withdrawal is
  /// answered for its own sending, not for another writer's push of the same commit object. One
  /// row for each commit sent, as the history has.
  private sentBy(ref: string, chain: Uint8Array[], sending: Uint8Array | null, result: PushResult): PushResult {
    if (sending === null || (result.status !== "updated" && result.status !== "rebased")) return result;
    const per = PARAMS_MAX - 2;
    for (let from = 0; from < chain.length; from += per) {
      const part = chain.slice(from, from + per);
      this.ctx.storage.sql.exec(
        `INSERT OR IGNORE INTO sent_by (ref, id, sending) VALUES ${part.map((_, i) => `(?1, ?${i + 3}, ?2)`).join(", ")}`,
        ref,
        sending,
        ...part.map((bytes) => idOf(bytes)),
      );
    }
    return result;
  }

  /// Whether a sending was withdrawn: asked before what it carries goes into the bucket, and again
  /// as it would land. A push that names no sending is never withdrawn. The whole sending, by
  /// whichever of its commits it was withdrawn (seventy-sixth round: withdrawn by a commit in its
  /// middle, it landed).
  withdrawnPush(ref: string, sending: Uint8Array | null): boolean {
    if (sending === null) return false;
    this.schema();
    return this.ctx.storage.sql.exec("SELECT 1 FROM withdrawn_sendings WHERE ref = ? AND sending = ?", ref, sending).toArray().length > 0;
  }

  /// Whether there was a key under that label to take back.
  /// What the label declared is let go with it, each with an event, as a release is (fifty-sixth
  /// round: a declaration of a key taken back held for its whole time, and nobody could let it go).
  revoke(label: string): boolean {
    this.schema();
    return this.ctx.storage.transactionSync(() => {
      const sql = this.ctx.storage.sql;
      if (sql.exec("DELETE FROM keys WHERE label = ?", label).rowsWritten === 0) return false;
      this.letGoOf(label);
      // Its tokens for Git's readers set to be revoked in this write (`docs/artifacts.md`).
      mirrorRetire(this.mirrorStore());
      return true;
    });
  }

  /// The labels, what each may do, and the hash its key is known by. Not the keys: nobody has
  /// those but who was given them.
  granted(): { label: string; may: May; hash: string; made: number }[] {
    this.schema();
    return this.ctx.storage.sql.exec("SELECT label, may, hash, made FROM keys ORDER BY label").toArray() as { label: string; may: May; hash: string; made: number }[];
  }

  /// Whether anything was ever kept here: a ref, a key or a content. Asked without making the
  /// tables, so that asking does not make a repository in use: the Worker asks it of a repository
  /// whose name is no longer one a new repository may have (round 30).
  inUse(): boolean {
    const sql = this.ctx.storage.sql;
    const tables = new Set(sql.exec<{ name: string }>("SELECT name FROM sqlite_master WHERE type = 'table'").toArray().map((r) => r.name));
    return ["refs", "keys", "placed"].some((table) => tables.has(table) && sql.exec(`SELECT 1 FROM ${table} LIMIT 1`).toArray().length > 0);
  }

  /// Whether a path changed on the ref after position `since`, each path asked once.
  private movedSince(ref: string, since: number): (path: string) => boolean {
    const sql = this.ctx.storage.sql;
    const seen = new Map<string, boolean>();
    return (path) => {
      let moved = seen.get(path);
      if (moved === undefined) {
        moved = sql.exec("SELECT 1 FROM changed WHERE ref = ? AND path = ? AND seq > ?", ref, path, since).toArray().length > 0;
        seen.set(path, moved);
      }
      return moved;
    };
  }

  /// Whether `holds` is true of a directory above a path: each directory asked once, and a path
  /// looks no higher than the first directory above it that was looked at before (sixtieth round:
  /// every directory of every path asked, and named again, 1,000 union paths 500 directories deep
  /// held every repository for 13 s; a plain push of 1,990 of them put on a moved tip 9 s).
  private static above(holds: (dir: string) => boolean): (path: string) => boolean {
    // Whether it is true of the directory or of one above it.
    const known = new Map<string, boolean>();
    return (path) => {
      const fresh: string[] = [];
      let answer = false;
      for (let i = path.lastIndexOf("/"); i > 0; i = path.lastIndexOf("/", i - 1)) {
        const dir = path.slice(0, i);
        const was = known.get(dir);
        if (was !== undefined) {
          answer = was;
          break;
        }
        fresh.push(dir);
      }
      for (let n = fresh.length - 1; n >= 0; n--) {
        answer = answer || holds(fresh[n]!);
        known.set(fresh[n]!, answer);
      }
      return answer;
    };
  }

  /// The paths of `mine` that changed after position `since`, or that a
  /// change after it sits above or below. Of those it sets (`sets`), also one that a change after
  /// it has under another spelling, of the path or of a directory on its way: to a file system that
  /// folds case, the same file or directory, which the commit's parent had as the ref changed it
  /// (eighty-seventh round: checked only on the tip, `readme` beside its parent's `README` landed
  /// where the ref had removed `README` since). A removal under another spelling is no clash: it is
  /// of a path the commit's parent did not have, refused as such when it lands.
  private clashes(ref: string, mine: string[], since: number, sets: Set<string>): string[] {
    const sql = this.ctx.storage.sql;
    const moved = (path: string) => sql.exec("SELECT 1 FROM changed WHERE ref = ? AND path = ? AND seq > ?", ref, path, since).toArray().length > 0;
    const dirMoved = Repo.above(this.movedSince(ref, since));
    // Directories asked of already, with nothing under another spelling: those above them too.
    const asked = new Set<string>();
    // One statement for the path, any spelling, and the directories on its way not asked of yet,
    // under another spelling: `changed_folded` has a row for every directory on the way of a path
    // changed, so a change below the path is one of its rows too.
    const folds = (path: string) => {
      const dirs: string[] = [];
      for (let i = path.lastIndexOf("/"); i > 0; i = path.lastIndexOf("/", i - 1)) {
        const dir = path.slice(0, i);
        if (asked.has(dir)) break;
        dirs.push(dir);
      }
      for (let from = 0; from === 0 || from < dirs.length; from += (PARAMS_MAX - 3) >> 1) {
        const part = dirs.slice(from, from + ((PARAMS_MAX - 3) >> 1));
        // Each spelling a lookup of its own by the key: one OR of them was answered by reading every
        // row the ref had changed (eighty-eighth round: 8,000 clashing paths behind 8,000 changes
        // took 11 s, and every repository waited).
        const one = (folded: string, other: string) => `EXISTS (SELECT 1 FROM changed_folded WHERE ref = ?1 AND folded = ${folded} AND seq > ?2${other})`;
        const terms = [...(from === 0 ? [one("?3", "")] : []), ...part.map((_, i) => one(`?${2 * i + 4}`, ` AND path != ?${2 * i + 5}`))];
        const found = sql
          .exec(
            `SELECT 1 WHERE ${terms.join(" OR ")}`,
            ref,
            since,
            folded(path),
            ...part.flatMap((dir) => [folded(dir), dir]),
          )
          .toArray().length > 0;
        if (found) return true;
        for (const dir of part) asked.add(dir);
      }
      return false;
    };
    return mine.filter((path) => {
      if (sets.has(path)) {
        if (folds(path)) return true;
      } else if (moved(path)) return true;
      // A file where this push has a directory...
      if (dirMoved(path)) return true;
      if (sets.has(path)) return false;
      // ...or anything inside a directory where this push has a file. `0` is the character after `/`.
      return sql.exec("SELECT 1 FROM changed WHERE ref = ? AND path > ? AND path < ? AND seq > ? LIMIT 1", ref, path + "/", path + "0", since).toArray().length > 0;
    });
  }

  /// The commits the ref went through after position `after`, up to `upto`: as many as one answer
  /// from here may hold (`RPC_MAX`), and at least one. The Worker asks again from the last of them
  /// for the rest (`allSteps`): a value handed to it is 32 MiB at most (twenty-third round: a
  /// history of nine 4 MB commits could no longer be read from before them, nor pushed onto).
  private steps(ref: string, after: number, upto = Number.MAX_SAFE_INTEGER, budget = RPC_MAX): Step[] {
    const out: Step[] = [];
    let size = 0;
    for (let from = after; ; ) {
      const rows = this.ctx.storage.sql
        .exec<{ seq: number; id: ArrayBuffer; bytes: ArrayBuffer }>(
          "SELECT h.seq AS seq, h.id AS id, c.bytes AS bytes FROM history h JOIN commits c ON c.id = h.id WHERE h.ref = ? AND h.seq > ? AND h.seq <= ? ORDER BY h.seq LIMIT 256",
          ref,
          from,
          upto,
        )
        .toArray();
      for (const r of rows) {
        const id = new Uint8Array(r.id);
        const bytes = this.joined(id, new Uint8Array(r.bytes));
        if (out.length > 0 && size + bytes.length > budget) return out;
        out.push({ seq: r.seq, id: hex(id), bytes });
        size += bytes.length;
      }
      if (rows.length < 256) return out;
      from = rows[rows.length - 1]!.seq;
    }
  }

  /// What `steps` hands over, for the Worker to ask again from where an answer stopped: `budget`
  /// bytes of commits at most, and at least one.
  stepsAfter(ref: string, after: number, upto: number, budget = RPC_MAX): Step[] {
    this.schema();
    return this.steps(ref, after, upto, Math.min(budget, RPC_MAX));
  }

  /// Keep a commit, once: as much of it as a row holds, and the rest in parts.
  private putCommit(id: Uint8Array, bytes: Uint8Array): void {
    const sql = this.ctx.storage.sql;
    // Kept already, it is kept whole: one statement asks and writes.
    if (sql.exec("INSERT OR IGNORE INTO commits (id, bytes) VALUES (?, ?)", id, bytes.slice(0, ROW_MAX)).rowsWritten === 0) return;
    for (let n = 1; n * ROW_MAX < bytes.length; n++) {
      sql.exec("INSERT OR REPLACE INTO commit_parts (id, n, bytes) VALUES (?, ?, ?)", id, n, bytes.slice(n * ROW_MAX, (n + 1) * ROW_MAX));
    }
  }

  /// A commit whole, from its first row: one that fills the row may have more. One kept before
  /// commits were kept in parts is whole in its row, however large.
  private joined(id: Uint8Array, first: Uint8Array): Uint8Array {
    if (first.length < ROW_MAX) return first;
    const parts = this.ctx.storage.sql.exec<{ bytes: ArrayBuffer }>("SELECT bytes FROM commit_parts WHERE id = ? ORDER BY n", id).toArray();
    if (parts.length === 0) return first;
    const out = new Uint8Array(first.length + parts.reduce((n, p) => n + p.bytes.byteLength, 0));
    out.set(first);
    let at = first.length;
    for (const p of parts) {
      out.set(new Uint8Array(p.bytes), at);
      at += p.bytes.byteLength;
    }
    return out;
  }

  /// Everything between reading the ref and moving it is synchronous: no
  /// other push can run in between. `after`, if given, asks for the commits
  /// the ref went through since that position, so that the writer is caught
  /// up by the same answer.
  ///
  /// A push is a chain of commits, each on the one before, and it lands
  /// whole or not at all. What it is checked against is everything the ref
  /// took since the chain's base: checking each commit against its own
  /// parent would let the second of two overwrite what landed while the
  /// writer was away, since by then its parent is the tip.
  ///
  /// Sent again, a push that landed gets the answer it got: a writer that
  /// never heard back can simply repeat it.
  push(
    ref: string,
    chainIn: Uint8Array | Uint8Array[],
    after: number | null,
    contents: Placed[] = [],
    asker: string | null = null,
    page = RPC_MAX,
    sending: Uint8Array | null = null,
    comm: CommFiles | null = null,
    ff = false,
  ): PushResult {
    this.schema();
    const sql = this.ctx.storage.sql;
    // Handed over as one value of frames, the commits cross as their bytes, not as a value for
    // each (round 29: a push of 80,000 small commits).
    let chain = chainIn instanceof Uint8Array ? unframed(chainIn) : chainIn;
    if (chain.length === 0) throw new Error("a push carries a commit");
    // Each decoded once, here, and only what it changes kept of it, not the commit (round 29: a
    // push of many commits held every one decoded for as long as it took to land; decoded again
    // where it was read, a commit of 1,000 paths took 11% longer to push).
    // The ref's line is the last commit's first parents, as far as the push goes; any other
    // commit of the push is a side commit, of a line one of the line's merges merged.
    const decodedAll = chain.map((bytes) => {
      const commit = decode(bytes);
      return { id: idOf(bytes), parents: commit.parents, changes: commit.changes };
    });
    const indexOf = new Map(decodedAll.map((c, i) => [hex(c.id), i]));
    const onLine = new Set<number>();
    for (let i: number | undefined = chain.length - 1; i !== undefined; ) {
      onLine.add(i);
      const parent: Uint8Array | undefined = decodedAll[i]!.parents[0];
      const next: number | undefined = parent ? indexOf.get(hex(parent)) : undefined;
      if (next !== undefined && next >= i) throw new Error("the commits of a push come oldest first: each after the commits it stands on");
      i = next;
    }
    const lineAt = [...onLine].sort((a, b) => a - b);
    // Each side commit after what it stands on in the push, and named by a merge of the line or by
    // a side commit after it: nothing is in a push that the line does not reach.
    const sideAt = decodedAll.flatMap((_, i) => (onLine.has(i) ? [] : [i]));
    const reached = new Set<number>();
    for (let k = lineAt.length - 1; k >= 0; k--) {
      const seen = [...decodedAll[lineAt[k]!]!.parents.slice(1)];
      while (seen.length > 0) {
        const at = indexOf.get(hex(seen.pop()!));
        if (at === undefined || onLine.has(at) || reached.has(at)) continue;
        reached.add(at);
        seen.push(...decodedAll[at]!.parents);
      }
    }
    for (const i of sideAt) {
      if (!reached.has(i)) throw new Error("a commit of the push is neither on the line its last commit ends nor on a line one of its merges merged");
      for (const p of decodedAll[i]!.parents) {
        const at = indexOf.get(hex(p));
        if (at !== undefined && at >= i) throw new Error("the commits of a push come oldest first: each after the commits it stands on");
      }
    }
    // Which merge of the line brought each side commit: the first, oldest first, whose other
    // parents reach it.
    const sidesOfLine = new Map<number, number[]>();
    {
      const taken = new Set<number>();
      for (const k of lineAt) {
        const mine: number[] = [];
        const seen = [...decodedAll[k]!.parents.slice(1)];
        while (seen.length > 0) {
          const at = indexOf.get(hex(seen.pop()!));
          if (at === undefined || onLine.has(at) || taken.has(at)) continue;
          taken.add(at);
          mine.push(at);
          seen.push(...decodedAll[at]!.parents);
        }
        if (mine.length > 0) sidesOfLine.set(k, mine.sort((a, b) => a - b));
      }
    }
    // The parents a merge names, and those side commits stand on, that the push does not bring:
    // the ref's, asked where the ref is read.
    const outside = new Map<string, Uint8Array>();
    for (const i of [...sideAt, ...lineAt]) {
      const named = onLine.has(i) ? decodedAll[i]!.parents.slice(1) : decodedAll[i]!.parents;
      for (const p of named) if (!indexOf.has(hex(p))) outside.set(hex(p), p);
    }
    for (const i of sideAt) if (decodedAll[i]!.parents.length === 0) throw new Error("a side commit of a push stands on nothing: a line a merge merges stands on the ref's history");
    const sideChanges = sideAt.flatMap((i) => decodedAll[i]!.changes);
    const sideFrames = (k: number) => (sidesOfLine.get(k) ?? []).map((i) => ({ id: decodedAll[i]!.id, bytes: chain[i]! }));
    const lineFrames = lineAt.map((i) => chain[i]!);
    const lineSides = lineAt.map((k) => sideFrames(k));
    chain = lineFrames;
    const parents: (Uint8Array | null)[] = lineAt.map((i) => decodedAll[i]!.parents[0] ?? null);
    const changesOf: Commit["changes"][] = lineAt.map((i) => decodedAll[i]!.changes);
    // The first commits of the chain the ref has already, as they are: a fork pushes the commits
    // the workspace it was made from pushed too. What lands is the rest, on the last of them
    // (twenty-third round: refused, as if those commits' changes were someone else's).
    const onRef = (bytes: Uint8Array) => sql.exec("SELECT 1 FROM history WHERE ref = ? AND id = ?", ref, idOf(bytes)).toArray().length > 0;
    let had = 0;
    while (had < chain.length && onRef(chain[had]!)) had++;
    const all = chain;
    const from = had > 0 && had < chain.length ? had : 0;
    chain = chain.slice(from);
    const sidesFrom = lineSides.slice(from);
    const first = { parents: parents[from] ? [parents[from]!] : [] };
    const pathSet = new Set<string>();
    // A change may set a whole directory. Its files are not in the commit, so the
    // repository has to have been handed the directory first (`adopt`).
    const dirs: Uint8Array[] = [];
    const dirPaths: { length: number; id: Uint8Array }[] = [];
    const files: Uint8Array[] = [];
    // What side commits name is held to what the line's is: sent, or the repository's.
    for (const c of sideChanges) {
      if (c.entry?.mode === MODE_DIR) throw new Error("a side commit of a push sets a directory whole: only a commit of the ref's own line may");
      if (c.entry && c.entry.mode !== MODE_GITLINK) files.push(c.entry.id);
    }
    for (const changes of changesOf.slice(from)) {
      for (const c of changes) {
        pathSet.add(decoder.decode(c.path));
        if (c.entry?.mode === MODE_DIR) {
          dirs.push(c.entry.id);
          dirPaths.push({ length: c.path.length, id: c.entry.id });
        } else if (c.entry && c.entry.mode !== MODE_GITLINK) files.push(c.entry.id);
      }
    }
    const paths = [...pathSet];
    const setPaths = new Set(changesOf.slice(from).flatMap((changes) => changes.flatMap((c) => (c.entry ? [decoder.decode(c.path)] : []))));
    const sent = idOf(chain[chain.length - 1]!);
    return this.ctx.storage.transactionSync(() => {
      const rule = this.rule(ref);
      // A push to a ref under the rule `comm` was checked for it by the Worker, file by file, and
      // one to any other ref was not: the rule set or taken away while it was on its way, it is
      // sent again rather than landed as what it was not checked as.
      if ((rule === COMM) !== (comm !== null)) {
        throw new Error(
          rule === COMM
            ? `\`${ref}\` was put under the rule \`comm\` while this push was on its way: send it again${COMM_REFUSED}`
            : `\`${ref}\` is no longer under the rule \`comm\`: send the push again`,
        );
      }
      this.hold(asker, rule === COMM ? "comment" : "write");
      // A ref only promotion moves is moved by nothing else, whoever asks: asked again here, in
      // the step that would write, as the rule may have been set since the Worker asked.
      if (rule === PROMOTED) throw new Error(promotedOnly(ref));
      // A merge of no new commits is a merge all the same.
      if (rule === COMM && decodedAll.some((c) => c.parents.length > 1)) throw new Error(`\`${ref}\` is under the rule \`comm\`, which takes no merge${COMM_REFUSED}`);
      // Withdrawn by the workspace that sent it, which never heard back: it does not land, and
      // what it carried is not the repository's (seventy-fifth round: it was, readable by id).
      // The same sending landed before is answered as it was, below; withdrawn, it never landed.
      if (this.withdrawnPush(ref, sending)) return { status: "withdrawn" };
      // The contents are in the bucket already. Whatever becomes of the commits, the repository has them.
      this.place(contents);
      if (this.where(dirs).length !== dirs.length || this.trees(dirs).size !== new Set(dirs.map(hex)).size) {
        throw new Error("the commit sets a directory this repository was not handed");
      }
      // Whole: every file below it sent, as a file; and no path below it, from where it is set,
      // longer than a file system takes.
      this.whole(dirs);
      // Each tree asked once, however many paths set it.
      const depth = new Map<string, number>();
      for (const d of dirPaths) {
        const key = hex(d.id);
        let deepest = depth.get(key);
        if (deepest === undefined) depth.set(key, (deepest = this.deepest(d.id)));
        if (d.length + 1 + deepest > MAX_PATH) throw new Error("the commit sets a directory where paths below it grow longer than a file system takes");
      }
      // Nor may a ref name contents nobody sent: whoever synced next could not, and nobody after them.
      const given = new Set(this.where(files).map((c) => hex(c.id)));
      if (files.some((id) => !given.has(hex(id)))) throw new Error("the commit names contents this repository was not sent");
      // A file is a file: a directory handed over is not a file's content.
      if (this.trees(files).size > 0) throw new Error("the commit gives a file the id of a directory");
      const at = sql.exec<{ tip: ArrayBuffer; seq: number }>("SELECT tip, seq FROM refs WHERE name = ?", ref).toArray()[0];
      // Asked for what came after a position the ref has not come to: nobody was told of one.
      if (after !== null && after > (at?.seq ?? 0)) throw new Error(`\`after\` is past the end of the ref, which is at position ${at?.seq ?? 0}`);
      const tip = at ? new Uint8Array(at.tip) : null;
      const since = () => (after === null ? [] : this.steps(ref, after, Number.MAX_SAFE_INTEGER, Math.min(page, RPC_MAX)));
      // A ref that is started stands beside the others as Git could hold them: a name is not
      // also a directory of names, and two that a file system folding case takes for one are
      // not two refs (twelfth round).
      if (!at) {
        for (const { name: other } of sql.exec<{ name: string }>("SELECT name FROM refs").toArray()) {
          const why = refBeside(ref, other);
          if (why) throw new Error(why);
        }
        // Nor beside a ref nobody has started but a declaration holds: the declaration would hold
        // nothing that ref's pushes do (sixty-ninth round: `FEAT` started beside a declared `feat`).
        const declared = sql
          .exec<{ ref: string }>("SELECT DISTINCT ref FROM scopes WHERE ref != ? AND active + ttl * 1000 >= ?", ref, Date.now())
          .toArray();
        for (const { ref: other } of declared) {
          const why = refBeside(ref, other);
          if (why) throw new Error(`${why} (\`${other}\` is declared on, and has no commit yet)`);
        }
      }
      // Started on a commit one of the repository's refs holds, it holds what that commit holds,
      // and is checked against it from its first push on (round 31: `readme` landed beside
      // `README` as a new ref's first commit, and the pushes after it were checked against what
      // the ref itself had added). One the repository has but on no ref (a push kept aside) has a
      // tree nothing here says. And one it was never given is no base at all: answered as a push
      // to a ref that never was at its base is (round 32: begun on one, a ref was checked against
      // nothing, took `a` beside the `A` of a commit named first and given after, and stood on
      // another repository's commit). A workspace on history from elsewhere sends that history.
      const startedOn = !at && first.parents[0] ? this.originOf(first.parents[0]) : null;
      // A ref is not started deeper in a line of refs started on refs than a clone follows
      // (sixty-fifth round: a ref 66 deep was taken, and no new workspace could take it).
      if (startedOn && this.startDepth(startedOn.ref) >= STARTS_MAX) {
        throw new Error(
          `\`${startedOn.ref}\` is the last of ${STARTS_MAX} refs each started on the one before, as deep as a new workspace follows: start \`${ref}\` on a commit of a ref nearer the first, or push the history it stands on to it`,
        );
      }
      if (!at && first.parents[0] && !startedOn) {
        if (this.commit(first.parents[0]) !== null) {
          throw new Error("the push starts the ref on a commit this repository has on none of its refs (a push kept aside): start it on a commit a ref has, or push that commit itself");
        }
        return { status: "unknown-base", tip: null };
      }
      // What a merge's lines stand on and the push does not bring is the ref's: on its line, or a
      // side commit of a merge on it, through the refs it was started on (or is being started on)
      // up to where it was.
      // Worked out only for a push with a merge: one without asks nothing more (`repo.test.ts`).
      let line: { ref: string; lo: number; hi: number }[] | undefined;
      const ofTheRef = (id: Uint8Array) =>
        (line ??= at ? this.lineOf(ref)! : startedOn ? this.lineFrom(startedOn.ref, startedOn.seq) : []).some(
          (s) =>
            sql
              .exec(
                "SELECT 1 FROM history WHERE ref = ?1 AND id = ?2 AND seq BETWEEN ?3 AND ?4 UNION ALL SELECT 1 FROM sides x JOIN history h ON h.ref = x.ref AND h.id = x.merge WHERE x.ref = ?1 AND x.id = ?2 AND h.seq BETWEEN ?3 AND ?4 LIMIT 1",
                s.ref,
                id,
                s.lo,
                s.hi,
              )
              .toArray().length > 0,
        );
      if (outside.size > 0) {
        for (const p of outside.values()) {
          const had = ofTheRef(p);
          if (!had) throw new Error(`a merge of the push names ${hex(p)} as a parent, or a line it merges stands on it, and it is neither in the push nor of the ref: a merge brings its side commits down to commits the ref has`);
        }
      }

      // A side commit the push brings that the ref has already, there too, is the ref's: kept again
      // as the merge's, a Git walk of the ref took it for a commit seen and left out what it stands
      // on (a review of mizchi/newvcs#117).
      const sidesKept = sideAt.length === 0 ? sidesFrom : sidesFrom.map((group) => group.filter((c) => !ofTheRef(c.id)));

      // Landed before, as it was or moved: the same answer again, and whether this sending landed it.
      const again = at ? this.landedBefore(ref, sent, first, chain.length, since) : null;
      if (again) return this.whose(ref, sent, sending, again);

      // Every one of them is on the ref already, though not from this push: the ref has them.
      if (had === all.length && at) {
        const seq = sql.exec<{ seq: number }>("SELECT seq FROM history WHERE ref = ? AND id = ?", ref, sent).toArray()[0]!.seq;
        return this.whose(ref, sent, sending, { status: "updated", commit: hex(sent), commits: all.map((c) => hex(idOf(c))), seq, behind: 0, since: since(), again: true });
      }

      // Under the rule `comm`, nothing but new files of issues and pull requests, each beside what
      // opened it: asked here, against the ref as it is, in the step that lands the push.
      if (rule === COMM) this.commChecks(ref, at !== undefined, first.parents.length > 0, changesOf.slice(from), comm!, asker);

      const parent = first.parents[0] ?? null;
      const accept = (onto: Uint8Array | null, status: "updated" | "rebased", behind: number): PushResult =>
        this.landedPart(ref, sent, from, chain.length, this.sentBy(ref, chain, sending, this.accept(
          ref,
          at ?? null,
          parent,
          startedOn,
          chain.length,
          (i, previous) => {
            if (!previous || status !== "rebased") return chain[i]!;
            // The parent, and a signature made over the old one dropped, as Git's rebase drops
            // it (round 32): nothing else changes.
            if (parents[from + i]) return movedOnto(chain[i]!, previous);
            const commit = decode(chain[i]!);
            return encode({ ...commit, rest: unsigned(commit.rest), parents: [previous, ...commit.parents.slice(1)] });
          },
          (i) => changesOf[from + i]!,
          onto,
          status,
          behind,
          sent,
          since,
          { submitted: (i) => chain[i]!, asker, ...(comm ? { comm } : {}) },
          (i) => sidesKept[i]!,
        )));
      // A new ref starts wherever its first commit says.
      if (!tip || !at || (parent && hex(parent) === hex(tip))) {
        if (ff && (!tip || !at)) return { status: "moved", tip: null };
        return accept(null, "updated", 0);
      }
      // Asked to land on the tip and nowhere else (a Git writer's commits followed, which keep
      // Git's ids): not rebased, not kept aside.
      if (ff) return { status: "moved", tip: hex(tip) };

      // The ref has moved on. Where was it when this chain was started?
      let base = 0;
      // With no parent, it stands before everything: on a ref started on another's commit, that is
      // below the start, where this ref's history does not reach (seventy-seventh round: checked
      // against the ref's own commits alone, it landed over a file the history below the start
      // had changed). Refused as a push on a parent below the start is.
      if (!parent && this.startedFrom(ref)) return { status: "unknown-base", tip: hex(tip) };
      if (parent) {
        const known = sql.exec<{ seq: number }>("SELECT seq FROM history WHERE ref = ? AND id = ?", ref, parent).toArray()[0];
        if (!known) return { status: "unknown-base", tip: hex(tip) };
        base = known.seq;
      }
      const behind = at.seq - base;
      const clash = this.clashes(ref, paths, base, setPaths);
      if (clash.length > 0) {
        // Kept aside once, however often it is sent, and the newest of those kept.
        this.dropAside(ref, sent);
        for (const bytes of [...sidesKept.flat().map((c) => c.bytes), ...chain]) {
          this.putCommit(idOf(bytes), bytes);
          sql.exec("INSERT OR IGNORE INTO aside (ref, sent, id) VALUES (?, ?, ?)", ref, sent, idOf(bytes));
        }
        sql.exec("INSERT INTO divergent (ref, id, onto, paths) VALUES (?, ?, ?, ?)", ref, sent, tip, JSON.stringify({ paths: keptOf(clash), clashes: clash.length }));
        // And the oldest make way: a ref whose writers are refused all day does not grow by it.
        const old = sql.exec<{ id: ArrayBuffer }>("SELECT id FROM divergent WHERE ref = ? ORDER BY rowid DESC LIMIT -1 OFFSET ?", ref, ASIDE).toArray();
        for (const row of old) this.dropAside(ref, new Uint8Array(row.id));
        return { status: "conflict", commit: hex(sent), tip: hex(tip), paths: clash, behind };
      }
      // Nothing in the way: the same changes, on the tip.
      // A side commit, or a merge's other parent, that is a commit of this push's line would name a
      // commit the rebase gives another id: such a push lands on the tip, where it was made, or not
      // at all.
      const rewritten = new Set(chain.map((c) => hex(idOf(c))));
      const standsOnLine =
        sidesKept.flat().some((c) => everyParent(c.bytes).some((p) => rewritten.has(hex(p)))) || chain.some((c) => everyParent(c).slice(1).some((p) => rewritten.has(hex(p))));
      if (standsOnLine) return { status: "moved", tip: hex(tip) };
      return accept(tip, "rebased", behind);
    });
  }

  /// A push kept aside leaves: its row, and those of its commits that no other push kept aside
  /// holds and no ref took. One kept before commits were noted leaves its commits where they are.
  private dropAside(ref: string, sent: Uint8Array): void {
    const sql = this.ctx.storage.sql;
    const held = sql.exec<{ id: ArrayBuffer }>("SELECT id FROM aside WHERE ref = ? AND sent = ?", ref, sent).toArray();
    sql.exec("DELETE FROM aside WHERE ref = ? AND sent = ?", ref, sent);
    sql.exec("DELETE FROM divergent WHERE ref = ? AND id = ?", ref, sent);
    for (const row of held) {
      sql.exec(
        "DELETE FROM commits WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM aside WHERE id = ?1) AND NOT EXISTS (SELECT 1 FROM refs JOIN history ON history.ref = refs.name AND history.id = ?1) AND NOT EXISTS (SELECT 1 FROM sides WHERE id = ?1)",
        row.id,
      );
      sql.exec("DELETE FROM commit_parts WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM commits WHERE id = ?1)", row.id);
    }
  }

  /// Put commits on the ref: `bytes(i, previous)` is the i-th as it lands, on `previous`.
  private accept(
    ref: string,
    at: { tip: ArrayBuffer; seq: number } | null,
    parent: Uint8Array | null,
    startedOn: { ref: string; seq: number } | null,
    count: number,
    bytes: (i: number, previous: Uint8Array | null) => Uint8Array,
    changesOf: (i: number) => Commit["changes"],
    onto: Uint8Array | null,
    status: "updated" | "rebased",
    behind: number,
    sent: Uint8Array,
    since: () => Step[],
    from: Sender | null = null,
    sidesOf: (i: number) => { id: Uint8Array; bytes: Uint8Array }[] = () => [],
  ): PushResult {
    const sql = this.ctx.storage.sql;
    let seq = at?.seq ?? 0;
    // A ref's first commit brings its parent along as position 0, so that
    // a workspace still on that parent can find itself in the history.
    if (!at && parent) sql.exec("INSERT INTO history (ref, seq, id) VALUES (?, 0, ?)", ref, parent);
    // And what that parent holds: the spellings of its tree, as the ref it is on had them then.
    if (!at && parent && startedOn) this.startOn(ref, startedOn);
    // A ref started from nothing has had every path it holds spelled in \`live\` (one started on a
    // parent, or before that table, has not): a removal on it is of a path it holds.
    if (!at && !parent) sql.exec("INSERT OR IGNORE INTO spelled_from_start (ref) VALUES (?)", ref);
    // What the ref is, asked once: whether every path it holds is spelled, whether it is in the
    // index, and whether it has anything below links or set whole, so that a ref with neither is
    // not asked again for each path (a push of one file ran 27 statements, where one before these
    // tables ran 15, each while every other writer of the repository waits).
    const [has] = sql
      .exec<{ spelled: number; indexed: number; unspelled: number; dirs: number; scoped: number }>(
        `SELECT EXISTS (SELECT 1 FROM spelled_from_start WHERE ref = ?1) AS spelled, EXISTS (SELECT 1 FROM indexed WHERE ref = ?1) AS indexed,
           EXISTS (SELECT 1 FROM live_unspelled WHERE ref = ?1) AS unspelled, EXISTS (SELECT 1 FROM ref_dirs WHERE ref = ?1) AS dirs,
           EXISTS (SELECT 1 FROM scopes WHERE ref = ?1) AS scoped`,
        ref,
      )
      .toArray();
    const spelled = has?.spelled === 1;
    // Every change to every path from here on is in `path_index`: what a merge on the server
    // reads a path's entry at a push's base from. A ref older than the index is not merged on.
    if (has?.indexed !== 1) sql.exec("INSERT OR IGNORE INTO indexed (ref, since) VALUES (?, ?)", ref, seq);
    const linked = { unspelled: has?.unspelled === 1 };
    let dirsHeld = has?.dirs === 1;
    const filesOf = new Map<string, number>();
    let setDir = false;
    // Who sent it, by label, asked only where it is needed: a commit that did not land as it was
    // sent, or a ref with paths declared.
    let by: string | null = null;
    const sender = () => (by ??= this.labelOf(from!.asker));
    const scoped = from !== null && has?.scoped === 1;
    const touched: string[] = [];
    const ids: Uint8Array[] = [];
    const commLanded: { seq: number; paths: string[] }[] = [];
    let previous = onto;
    for (let i = 0; i < count; i++) {
      const encoded = bytes(i, previous);
      // Decoded where it was taken: put on another parent, only the parent differs.
      const landed = { changes: changesOf(i) };
      const id = idOf(encoded);
      seq += 1;
      // The side commits a merge brought, before the merge that names them: the merge's, as it lands.
      for (const [n, side] of sidesOf(i).entries()) {
        // One the ref has, sent again, is the merge's that brought it, or on the line.
        if (sql.exec("SELECT 1 FROM sides WHERE ref = ?1 AND id = ?2 UNION ALL SELECT 1 FROM history WHERE ref = ?1 AND id = ?2 LIMIT 1", ref, side.id).toArray().length > 0) continue;
        this.putCommit(side.id, side.bytes);
        sql.exec("INSERT OR IGNORE INTO sides (ref, merge, n, id) VALUES (?, ?, ?, ?)", ref, id, n, side.id);
      }
      this.putCommit(id, encoded);
      sql.exec("INSERT INTO history (ref, seq, id) VALUES (?, ?, ?)", ref, seq, id);
      // Made again on a newer tip, a commit is not the one its writer sent, nor what a signature
      // was made over: both ids are kept, and the commit as it was sent where a signature was
      // dropped from it (mizchi/newvcs#98). Only the parent and the signature differ, so a
      // commit that lost nothing but its parent is as long as it was.
      // A commit that lands as it was sent is the very bytes it came as, and is not hashed again.
      const submitted = from?.submitted(i);
      if (submitted !== undefined && submitted !== encoded) {
        const sentId = idOf(submitted);
        if (hex(sentId) !== hex(id)) {
          sql.exec(
            "INSERT OR IGNORE INTO provenance (landed, submitted, ref, seq, by, at, signed) VALUES (?, ?, ?, ?, ?, ?, ?)",
            id,
            sentId,
            ref,
            seq,
            sender(),
            Date.now(),
            // As long as it was sent, a parent added aside (one put on a tip with none had none).
            submitted.length + 32 * (parentsOf(encoded) - parentsOf(submitted)) !== encoded.length ? submitted : null,
          );
        }
      }
      // Spelled first, what is refused refused before anything is written of it (twenty-fifth round:
      // 200,000 removals of paths that never were were each indexed before the first was refused).
      // What the commit removes goes before what it sets, as it is one change of the files: in the
      // order of their paths, `README` set before `readme` removed was refused for a spelling the
      // commit removes, and `a/y` removed after `a` set took the spelling `a` with the directory
      // it emptied, letting `A` in beside it (round 18).
      for (const c of landed.changes) if (!c.entry) this.spell(ref, decoder.decode(c.path), null, spelled, linked);
      // What it sets, together: each name asked once, and a hundred at a time (round 31).
      const sets = landed.changes.flatMap((c) => (c.entry ? [{ path: decoder.decode(c.path), entry: c.entry }] : []));
      spellSets(sql as unknown as Sql, ref, sets, (tree) => this.entriesOf(tree), linked);
      // Where each changed, and to what, as many rows to a statement as it binds.
      const paths = landed.changes.map((c) => decoder.decode(c.path));
      if (scoped) touched.push(...paths);
      if (from?.comm) commLanded.push({ seq, paths });
      for (let from = 0; from < paths.length; from += PARAMS_MAX - 2) {
        const part = paths.slice(from, from + PARAMS_MAX - 2);
        sql.exec(
          `INSERT INTO changed (ref, path, seq) VALUES ${part.map((_, i) => `(?1, ?${i + 3}, ?2)`).join(", ")} ON CONFLICT (ref, path) DO UPDATE SET seq = excluded.seq`,
          ref,
          seq,
          ...part,
        );
      }
      // And by how a file system that folds case spells them, with each directory on their way.
      const onTheWay = [...new Set(paths.flatMap((path) => path.split("/").map((_, n, parts) => parts.slice(0, n + 1).join("/"))))];
      const twice = Math.floor((PARAMS_MAX - 2) / 2);
      for (let from = 0; from < onTheWay.length; from += twice) {
        const part = onTheWay.slice(from, from + twice);
        sql.exec(
          `INSERT INTO changed_folded (ref, folded, path, seq) VALUES ${part.map((_, i) => `(?1, ?${2 * i + 3}, ?${2 * i + 4}, ?2)`).join(", ")} ON CONFLICT (ref, folded, path) DO UPDATE SET seq = excluded.seq`,
          ref,
          seq,
          ...part.flatMap((path) => [folded(path), path]),
        );
      }
      const per = Math.floor((PARAMS_MAX - 2) / 3);
      for (let from = 0; from < paths.length; from += per) {
        const part = landed.changes.slice(from, from + per);
        sql.exec(
          `INSERT OR REPLACE INTO path_index (ref, path, seq, mode, id) VALUES ${part.map((_, i) => `(?1, ?${3 * i + 3}, ?2, ?${3 * i + 4}, ?${3 * i + 5})`).join(", ")}`,
          ref,
          seq,
          ...part.flatMap((c, i) => [paths[from + i]!, c.entry?.mode ?? null, c.entry?.id ?? null]),
        );
      }
      // What the ref holds set whole, by where: a change at a path, or above what is set, ends it
      // there. Taken out by the table's key: one statement with `OR` read every directory the ref
      // held set whole, for each change (eightieth round: 40,000 directories set whole in one push
      // held every repository for 62 s). What this commit sets is written after, as many rows to a
      // statement as it binds: no path of one commit is below another, so none of them is what
      // another of its changes takes out.
      const set: { path: string; files: number }[] = [];
      for (const c of landed.changes) {
        const path = decoder.decode(c.path);
        if (dirsHeld) this.dropDirs(ref, path);
        if (c.entry?.mode === MODE_DIR) {
          const key = hex(c.entry.id);
          let files = filesOf.get(key);
          if (files === undefined) filesOf.set(key, (files = this.sums(c.entry.id)?.files ?? 0));
          set.push({ path, files });
        }
      }
      for (let from = 0; from < set.length; from += Math.floor((PARAMS_MAX - 1) / 2)) {
        const part = set.slice(from, from + Math.floor((PARAMS_MAX - 1) / 2));
        sql.exec(`INSERT INTO ref_dirs (ref, path, files) VALUES ${part.map((_, i) => `(?1, ?${2 * i + 2}, ?${2 * i + 3})`).join(", ")}`, ref, ...part.flatMap((d) => [d.path, d.files]));
      }
      if (set.length > 0) {
        dirsHeld = true;
        setDir = true;
      }
      ids.push(id);
      previous = id;
    }
    // All a ref holds set whole is bounded as one directory is: pushes one after another, each
    // setting a large directory under one more name, grew it without end (seventh pass: 2^22 files
    // more for each push of 160 bytes). Over it, nothing of the push is taken. Only a push that
    // sets a directory makes it more.
    const held = setDir ? (sql.exec<{ files: number | null }>("SELECT SUM(files) AS files FROM ref_dirs WHERE ref = ?", ref).toArray()[0]?.files ?? 0) : 0;
    if (held > MAX_FILES) throw new Error(`the directories set whole on this ref would hold more than ${MAX_FILES} files`);
    if (from?.comm) this.commFold(ref, commLanded, from.comm, sender());
    const last = ids[ids.length - 1]!;
    sql.exec("INSERT INTO refs (name, tip, seq) VALUES (?, ?, ?) ON CONFLICT (name) DO UPDATE SET tip = excluded.tip, seq = excluded.seq", ref, last, seq);
    // Due to be mirrored, in this write: the push waits on nothing more of the mirror.
    const mirrorStopped = mirrorLanded(this.mirrorStore(), ref);
    sql.exec("INSERT OR REPLACE INTO landed (ref, sent, landed, moved) VALUES (?, ?, ?, ?)", ref, sent, last, status === "rebased" ? 1 : 0);
    const said = scoped ? this.scopedBy(ref, sender(), touched) : [];
    if (said.length > 0) sql.exec("INSERT OR REPLACE INTO landed_scoped (ref, sent, said) VALUES (?, ?, ?)", ref, sent, JSON.stringify(said));
    return { status, commit: hex(last), commits: ids.map(hex), seq, behind, since: since(), ...(said.length > 0 ? { scoped: said } : {}), ...(mirrorStopped ? { mirror: { stopped: mirrorStopped } } : {}) };
  }

  /// Take out what `ref` holds set whole at `path` and below it: two statements, each answered by
  /// the table's key, so that it costs what is there and not all the ref holds set whole.
  private dropDirs(ref: string, path: string): void {
    const sql = this.ctx.storage.sql;
    sql.exec("DELETE FROM ref_dirs WHERE ref = ? AND path = ?", ref, path);
    sql.exec("DELETE FROM ref_dirs WHERE ref = ? AND path > ? AND path < ?", ref, path + "/", path + "0");
  }

  /// How many refs a ref stands on, each started on the next: 0 for one started on nothing.
  private startDepth(ref: string): number {
    const sql = this.ctx.storage.sql;
    let depth = 0;
    for (let at = ref; depth <= STARTS_MAX; depth++) {
      const [started] = sql.exec<{ origin: string }>("SELECT origin FROM ref_origin WHERE ref = ?", at).toArray();
      if (!started) break;
      at = started.origin;
    }
    return depth;
  }

  /// Where a commit is that a new ref starts on: a ref that holds it after its start, and at which
  /// position. Of several, one whose every path is spelled, and then the one that has gone least
  /// far past it since, as what it changed since is what is taken back (`startOn`).
  /// Whether `ref` was started on a commit of another ref's.
  private startedFrom(ref: string): boolean {
    return this.ctx.storage.sql.exec("SELECT 1 FROM ref_origin WHERE ref = ?", ref).toArray().length > 0;
  }

  private originOf(id: Uint8Array): { ref: string; seq: number } | null {
    const rows = this.ctx.storage.sql
      .exec<{ ref: string; seq: number; tip: number; held: number }>(
        `SELECT h.ref AS ref, h.seq AS seq, r.seq AS tip, EXISTS (SELECT 1 FROM spelled_from_start s WHERE s.ref = h.ref) AS held
         FROM history h JOIN refs r ON r.name = h.ref WHERE h.id = ? AND h.seq > 0`,
        id,
      )
      .toArray();
    rows.sort((a, b) => b.held - a.held || a.tip - a.seq - (b.tip - b.seq) || (a.ref < b.ref ? -1 : 1));
    return rows[0] ? { ref: rows[0].ref, seq: rows[0].seq } : null;
  }

  /// Start `ref` as what `origin.ref` held at position `origin.seq`: its spellings, the
  /// directories below a link not spelled yet, and what it holds set whole, copied; and then, of
  /// every path the other ref changed after that position, what is there now taken back and what
  /// was there then put back. Every check of a push to the new ref then holds as it does on the
  /// ref it was started from (round 31).
  ///
  /// It costs the spellings the other ref holds, copied by SQLite in one statement each, and the
  /// paths it changed since: a ref is started once, and a push to it costs its own paths after.
  /// Where what the other ref held then cannot be known (its paths were not all spelled, or not
  /// all indexed, from its start), the new ref has what can be, and a removal on it is not held
  /// to it.
  private startOn(ref: string, origin: { ref: string; seq: number }): void {
    const sql = this.ctx.storage.sql;
    const from = origin.ref;
    sql.exec("INSERT OR REPLACE INTO ref_origin (ref, origin, seq) VALUES (?, ?, ?)", ref, from, origin.seq);
    sql.exec("INSERT OR IGNORE INTO live (ref, folded, path) SELECT ?, folded, path FROM live WHERE ref = ?", ref, from);
    sql.exec("INSERT OR IGNORE INTO live_unspelled (ref, path, tree) SELECT ?, path, tree FROM live_unspelled WHERE ref = ?", ref, from);
    sql.exec("INSERT OR IGNORE INTO ref_dirs (ref, path, files) SELECT ?, path, files FROM ref_dirs WHERE ref = ?", ref, from);
    let known = sql.exec("SELECT 1 FROM spelled_from_start WHERE ref = ?", from).toArray().length > 0;
    const moved = sql.exec<{ path: string }>("SELECT path FROM changed WHERE ref = ? AND seq > ?", from, origin.seq).toArray().map((r) => r.path);
    if (moved.length > 0) {
      const raw = sql as unknown as Sql;
      // Taken back, every one of them first, as a commit's removals go before what it sets.
      for (const path of moved) {
        unspell(raw, ref, path, true);
        this.dropDirs(ref, path);
      }
      // Then each as it was, once for a path and all below it: what the change that last set it or
      // a directory above it left there, and every change below it after that one, in order.
      let above: string | null = null;
      for (const path of [...moved].sort((a, b) => (a.replaceAll("/", "\0") < b.replaceAll("/", "\0") ? -1 : 1))) {
        if (above !== null && path.startsWith(`${above}/`)) continue;
        above = path;
        if (!this.spellAt(ref, from, path, origin.seq)) known = false;
      }
      // And a file above one of them that a change below it made a directory since: it went with
      // what was below it, and is put back as it was (eighty-second round: `a`, made a directory by
      // a change to `a/D`, was forgotten, and the new ref took `A` beside it).
      const looked = new Set<string>();
      for (const path of moved) {
        const parts = path.split("/");
        for (let n = 1; n < parts.length; n++) {
          const dir = parts.slice(0, n).join("/");
          if (looked.has(dir)) continue;
          looked.add(dir);
          if (sql.exec("SELECT 1 FROM live WHERE ref = ? AND path = ? LIMIT 1", ref, dir).toArray().length > 0) continue;
          const was = this.entryOf(from, dir, origin.seq);
          if (was === undefined) known = false;
          else if (was && was.mode !== MODE_DIR) {
            for (let k = 1; k <= n; k++) {
              const name = parts.slice(0, k).join("/");
              sql.exec("INSERT OR IGNORE INTO live (ref, folded, path) VALUES (?, ?, ?)", ref, folded(name), name);
            }
          }
        }
      }
    }
    // Every path it holds spelled, a removal on it is of one of them.
    if (known) sql.exec("INSERT OR IGNORE INTO spelled_from_start (ref) VALUES (?)", ref);
  }

  /// Spell on `ref` what `path`, and all below it, was at position `seq` of `from`: its name and the
  /// directories on its way, for a directory set whole its entries (those that are directories to
  /// be spelled in their turn), and then each change `from` made below it after the one that set
  /// it, in order (eighty-second round: a ref started on a commit below a directory its origin had
  /// made a file since held what was below the directory as the link that set it, or nothing,
  /// and forgot the files changed there one by one: it took `L/d/Z` beside `L/d/z`). False where
  /// what was there cannot be known.
  private spellAt(ref: string, from: string, path: string, seq: number, depth = 0): boolean {
    const sql = this.ctx.storage.sql;
    const [indexed] = sql.exec<{ since: number }>("SELECT since FROM indexed WHERE ref = ?", from).toArray();
    if (!indexed || indexed.since !== 0) return false;
    const parts = path.split("/");
    let at = -1;
    // Whether the change at `at` set the path, or a directory above it, rather than removed it.
    let setAt = false;
    for (let n = 1; n <= parts.length; n++) {
      const [row] = sql
        .exec<{ seq: number; mode: number | null }>("SELECT seq, mode FROM path_index WHERE ref = ? AND path = ? AND seq <= ? ORDER BY seq DESC LIMIT 1", from, parts.slice(0, n).join("/"), seq)
        .toArray();
      if (row && row.seq > at) {
        at = row.seq;
        setAt = row.mode !== null;
      } else if (row && row.seq === at && row.mode !== null) setAt = true;
    }
    let known = true;
    if (at < 0) {
      // Nothing of `from` set it: what `from` was started on, or nothing at all.
      const [started] = sql.exec<{ origin: string; seq: number }>("SELECT origin, seq FROM ref_origin WHERE ref = ?", from).toArray();
      if (started && depth < 64) known = this.spellAt(ref, started.origin, path, started.seq, depth + 1);
      else if (sql.exec("SELECT 1 FROM history WHERE ref = ? AND seq = 0", from).toArray().length > 0) known = false;
    } else {
      const was = this.entryOf(from, path, seq);
      if (was === undefined) return false;
      if (was) {
        const spelled = (name: string) => sql.exec("INSERT OR IGNORE INTO live (ref, folded, path) VALUES (?, ?, ?)", ref, folded(name), name);
        for (let n = 1; n <= parts.length; n++) spelled(parts.slice(0, n).join("/"));
        if (was.mode === MODE_DIR) {
          if (was.set) sql.exec("INSERT OR REPLACE INTO ref_dirs (ref, path, files) VALUES (?, ?, ?)", ref, path, this.sums(was.id)?.files ?? 0);
          for (const row of sql.exec<{ name: string; child: ArrayBuffer; dir: number }>("SELECT name, child, dir FROM tree_entries WHERE tree = ?", was.id).toArray()) {
            spelled(`${path}/${row.name}`);
            if (row.dir === 1) sql.exec("INSERT OR REPLACE INTO live_unspelled (ref, path, tree) VALUES (?, ?, ?)", ref, `${path}/${row.name}`, row.child);
          }
        }
      }
    }
    // A change below it in the commit that set it came after the setting, but for a removal: a
    // commit's removals go before what it sets (eighty-third round: `N/D` made a file where `N/D/x`
    // was removed, in one commit, was forgotten when the removal was put back after it).
    const below = sql
      .exec<{ path: string; seq: number; mode: number | null; id: ArrayBuffer | null }>(
        "SELECT path, seq, mode, id FROM path_index WHERE ref = ? AND path > ? AND path < ? AND seq >= ? AND seq <= ? ORDER BY seq, mode IS NOT NULL, length(path)",
        from,
        `${path}/`,
        `${path}0`,
        Math.max(at, 0),
        seq,
      )
      .toArray();
    const raw = sql as unknown as Sql;
    for (const change of below) {
      if (setAt && change.seq === at && change.mode === null) continue;
      const entry = change.mode === null || change.id === null ? null : { mode: change.mode, id: new Uint8Array(change.id) };
      spellChange(raw, ref, change.path, entry, false, (tree) => this.entriesOf(tree));
      this.dropDirs(ref, change.path);
      if (entry?.mode === MODE_DIR) sql.exec("INSERT OR REPLACE INTO ref_dirs (ref, path, files) VALUES (?, ?, ?)", ref, change.path, this.sums(entry.id)?.files ?? 0);
    }
    return known;
  }

  /// What `entryOf` asks of a ref whatever the path: whether the index of it is whole, where it
  /// was started, and whether it was started on a commit before where it was first noted, each
  /// asked once it is needed. Held for the length of one reading of many paths (`sides`), which
  /// writes nothing.
  private held: Map<string, RefFacts> | null = null;
  /// The last change at or before a position to a path, and a tree's entry of a name, as
  /// `entryOf` finds them, for the same length: the paths read share the directories above them
  /// (a review of mizchi/newvcs#110: each directory's `.gitattributes` on the way to a file 400
  /// levels down looked up every directory above it again).
  private heldLast: Map<string, unknown> | null = null;
  private heldOr<T>(key: string, find: () => T): T {
    if (!this.heldLast) return find();
    if (this.heldLast.has(key)) return this.heldLast.get(key) as T;
    const found = find();
    this.heldLast.set(key, found);
    return found;
  }
  private factsOf(ref: string): RefFacts {
    const known = this.held?.get(ref);
    if (known) return known;
    const sql = this.ctx.storage.sql;
    let started: [{ origin: string; seq: number } | null] | undefined;
    let unknown: boolean | undefined;
    const facts: RefFacts = {
      indexed: sql.exec<{ since: number }>("SELECT since FROM indexed WHERE ref = ?", ref).toArray()[0]?.since === 0,
      started: () => (started ??= [sql.exec<{ origin: string; seq: number }>("SELECT origin, seq FROM ref_origin WHERE ref = ?", ref).toArray()[0] ?? null])[0],
      startedUnknown: () => (unknown ??= sql.exec("SELECT 1 FROM history WHERE ref = ? AND seq = 0", ref).toArray().length > 0),
    };
    this.held?.set(ref, facts);
    return facts;
  }

  /// What `path` was at position `seq` of `ref`: the last change at or before it to the path or to a
  /// directory above it says, and below a directory set whole, the directory's tree; where the
  /// ref's own history says nothing, what the ref was started on. `null` where nothing was there,
  /// `undefined` where it cannot be known. `set` where the path itself was set as a directory.
  private entryOf(ref: string, path: string, seq: number, depth = 0): { mode: number; id: Uint8Array; set: boolean; within?: Uint8Array } | null | undefined {
    const sql = this.ctx.storage.sql;
    const facts = this.factsOf(ref);
    if (!facts.indexed) return undefined;
    const parts = path.split("/");
    let best: { n: number; seq: number; mode: number | null; id: ArrayBuffer | null } | null = null;
    for (let n = 1, prefix = parts[0]!; n <= parts.length; prefix += `/${parts[n]}`, n++) {
      const row = this.heldOr(`p\0${ref}\0${seq}\0${prefix}`, () =>
        sql
          .exec<{ seq: number; mode: number | null; id: ArrayBuffer | null }>(
            "SELECT seq, mode, id FROM path_index WHERE ref = ? AND path = ? AND seq <= ? ORDER BY seq DESC LIMIT 1",
            ref,
            prefix,
            seq,
          )
          .toArray()[0],
      );
      // Of a change to a directory and one below it in the same commit, the one below came after.
      if (row && (!best || row.seq >= best.seq)) best = { n, ...row };
    }
    // A path set below a file since makes that file a directory without the commit saying so, and
    // what was below may have gone again since (eighty-fifth round: a ref started on such a commit
    // held the file once the ref it came from had changed something below it later).
    const setBelow = (after: number) =>
      sql.exec("SELECT 1 FROM path_index WHERE ref = ? AND path > ? AND path < ? AND seq > ? AND seq <= ? LIMIT 1", ref, `${path}/`, `${path}0`, after, seq).toArray().length > 0;
    if (!best) {
      const started = facts.started();
      if (started && depth < 64) {
        const there = this.entryOf(started.origin, path, started.seq, depth + 1);
        return there && there.mode !== MODE_DIR && setBelow(-1) ? null : there;
      }
      // A ref started on nothing has its whole history in the index; one started on a commit
      // before where it started was noted does not.
      return facts.startedUnknown() ? undefined : null;
    }
    if (best.mode === null || best.id === null) return null;
    let entry: { mode: number; id: Uint8Array; set: boolean; within?: Uint8Array } = { mode: best.mode, id: new Uint8Array(best.id), set: best.n === parts.length && best.mode === MODE_DIR };
    for (let n = best.n; n < parts.length; n++) {
      if (entry.mode !== MODE_DIR) return null;
      const [tree, name] = [entry.id, parts[n]!];
      const row = this.heldOr(`t\0${hex(tree)}\0${name}`, () => sql.exec<{ child: ArrayBuffer; dir: number }>("SELECT child, dir FROM tree_entries WHERE tree = ? AND name = ?", tree, name).toArray()[0]);
      if (!row) return null;
      // A file's mode is not kept in the table: `within` names the tree that has it.
      entry = { mode: row.dir === 1 ? MODE_DIR : row.dir === 2 ? MODE_GITLINK : 0o100644, id: new Uint8Array(row.child), set: false, ...(row.dir === 0 ? { within: entry.id } : {}) };
    }
    return entry.mode !== MODE_DIR && setBelow(best.seq) ? null : entry;
  }

  /// The entry `path` had at position `seq` of the ref, as far as the index knows: `undefined`
  /// where no change to it at or before `seq` is in it.
  private entryAt(ref: string, path: string, seq: number): { mode: number; id: Uint8Array } | null | undefined {
    const row = this.ctx.storage.sql
      .exec<{ mode: number | null; id: ArrayBuffer | null }>("SELECT mode, id FROM path_index WHERE ref = ? AND path = ? AND seq <= ? ORDER BY seq DESC LIMIT 1", ref, path, seq)
      .toArray()[0];
    if (!row) return undefined;
    return row.mode === null || row.id === null ? null : { mode: row.mode, id: new Uint8Array(row.id) };
  }

  /// Whether a push refused for clashing only on paths `.gitattributes` merges by union can be
  /// merged here, and with what: every entry checked against the ref's own history where it has
  /// one, and taken from the pusher where the path is as it was before the ref began (nothing
  /// the pusher says can lose a line of anyone else's: a union keeps both sides). A reason in
  /// words where it cannot be.
  unionPlan(ref: string, chain: Uint8Array[], attested: Attested): UnionPlan | { why: string } {
    this.schema();
    const sql = this.ctx.storage.sql;
    // A chain that begins with commits the ref has is put on the ref without them (`push`), and
    // is merged here only from where it is its own: its writer's sync merges it.
    if (sql.exec("SELECT 1 FROM history WHERE ref = ? AND id = ?", ref, idOf(chain[0]!)).toArray().length > 0) return { why: "the push begins with commits the ref has" };
    const commits = chain.map(decode);
    const at = sql.exec<{ tip: ArrayBuffer; seq: number }>("SELECT tip, seq FROM refs WHERE name = ?", ref).toArray()[0];
    const parent = commits[0]?.parents[0];
    if (!at || !parent) return { why: "no ref, or a chain with no base" };
    const known = sql.exec<{ seq: number }>("SELECT seq FROM history WHERE ref = ? AND id = ?", ref, parent).toArray()[0];
    if (!known) return { why: "the base is not on the ref" };
    const base = known.seq;
    const indexed = sql.exec<{ since: number }>("SELECT since FROM indexed WHERE ref = ?", ref).toArray()[0];
    if (!indexed || indexed.since !== 0) return { why: "the ref began before its paths were indexed" };
    // A ref whose first commit had no parent has its whole history in the index: a path with no
    // change in it at the base was not there, and is not the pusher's to say. Only below a
    // directory set whole, whose files are not listed one by one, is the index silent.
    const whole = sql.exec("SELECT 1 FROM history WHERE ref = ? AND seq = 0", ref).toArray().length === 0;
    // A ref started on another ref's commit has that commit's history behind it, and the server
    // has it (thirty-seventh round: the pusher's word was taken there, and a base with another
    // writer's line in it dropped the line).
    const setWhole = Repo.above((dir) => this.entryAt(ref, dir, base)?.mode === MODE_DIR);
    const movedAfter = this.movedSince(ref, base);
    const movedAbove = Repo.above(movedAfter);
    const atBase = (path: string) => {
      const found = this.entryAt(ref, path, base);
      if (found !== undefined) return found;
      if (!whole) {
        const was = this.entryOf(ref, path, base);
        return was && { mode: was.mode, id: was.id };
      }
      return setWhole(path) ? undefined : null;
    };
    const paths = [...new Set(commits.flatMap((c) => c.changes.map((x) => decoder.decode(x.path))))];
    const clash = this.clashes(ref, paths, base, new Set(commits.flatMap((c) => c.changes.flatMap((x) => (x.entry ? [decoder.decode(x.path)] : [])))));
    const stated = new Map(attested.union.map((u) => [u.path, u.base]));
    const statedAttributes = new Map(attested.attributes.map((a) => [a.path, a.entry]));
    if (stated.size !== attested.union.length || statedAttributes.size !== attested.attributes.length) return { why: "a path stated twice" };
    const sameAs = (entry: { mode: number; id: Uint8Array } | null, said: Stated | null | undefined) =>
      said !== undefined && (entry === null ? said === null : said !== null && said.mode === entry.mode && said.id === hex(entry.id));
    const unhexed = (said: Stated) => {
      if (!/^[0-9a-f]{64}$/.test(said.id) || !REGULAR.includes(said.mode)) throw new Error("a stated entry is not a file's");
      return { mode: said.mode, id: Uint8Array.from(said.id.match(/../g)!.map((b) => parseInt(b, 16))) };
    };
    const plan: UnionPlan = { tip: hex(new Uint8Array(at.tip)), tipSeq: at.seq, paths: [], attributes: [], contents: [] };
    // Each commit's changes by path, looked up once each (fifty-seventh round: a scan of every
    // commit's changes for every path held the server for the square of the paths, 20 s for 1,000).
    const byPath = commits.map((c) => new Map(c.changes.map((x) => [decoder.decode(x.path), x])));
    const wanted: Uint8Array[] = [];
    const dirs = new Set<string>();
    for (const path of clash) {
      if (!stated.has(path)) return { why: `${path} is not stated as merged by union` };
      if (!pathOk(encoder.encode(path))) return { why: "a path no tree may have" };
      // The path itself moved, as a file, and nothing above or below it did.
      const theirs = this.entryAt(ref, path, at.seq);
      if (!theirs || !REGULAR.includes(theirs.mode)) return { why: `${path} is not a file on the ref` };
      const above = movedAbove(path);
      const below = sql.exec("SELECT 1 FROM changed WHERE ref = ? AND path > ? AND path < ? AND seq > ? LIMIT 1", ref, path + "/", path + "0", base).toArray().length > 0;
      if (above || below) return { why: `a directory moved at ${path}` };
      // Its entry at the base: the ref's word where it has one, the pusher's where it has none.
      const indexedBase = atBase(path);
      const said = stated.get(path) ?? null;
      if (indexedBase !== undefined && !sameAs(indexedBase, said)) return { why: `${path} was not at the base what the push says` };
      // New on both sides: merged on nothing, as Git and a sync merge it (third pass of the
      // thirteenth round: 8 of 1,100 union pushes were refused for it). Only where the ref's
      // history says it was not there, or is silent, which the check above has made sure of.
      const baseEntry = said === null ? null : unhexed(said);
      const changes = byPath.map((changed) => changed.get(path));
      if (changes.some((c) => c && (!c.entry || c.entry.mode !== theirs.mode))) return { why: `${path} is removed or changes mode` };
      if (baseEntry && baseEntry.mode !== theirs.mode) return { why: `${path} changes mode` };
      plan.paths.push({ path, mode: theirs.mode, base: baseEntry && hex(baseEntry.id), theirs: hex(theirs.id), chain: changes.map((c) => (c?.entry ? hex(c.entry.id) : null)) });
      wanted.push(...(baseEntry ? [baseEntry.id] : []), theirs.id, ...changes.flatMap((c) => (c?.entry ? [c.entry.id] : [])));
      // Its directories, up to the first one another path named.
      for (let i = path.lastIndexOf("/"); i > 0; i = path.lastIndexOf("/", i - 1)) {
        const dir = path.slice(0, i);
        if (dirs.has(dir)) break;
        dirs.add(dir);
      }
      dirs.add("");
    }
    // The rules are the ones the pusher started from, and still the ref's: where they moved since
    // the base, or move in the push, they are not the pusher's to state.
    for (const dir of dirs) {
      const file = attributesAt(dir);
      if (!statedAttributes.has(file)) return { why: `${file} is not stated` };
      if (paths.includes(file)) return { why: `the push changes ${file}` };
      if (movedAfter(file)) return { why: `${file} changed on the ref since the base` };
      const indexedRule = atBase(file);
      const said = statedAttributes.get(file) ?? null;
      if (indexedRule !== undefined && !sameAs(indexedRule, said)) return { why: `${file} was not at the base what the push says` };
      if (said) {
        const entry = unhexed(said);
        plan.attributes.push({ dir, id: hex(entry.id) });
        wanted.push(entry.id);
      }
    }
    // Every content read for the merge is one this repository was given.
    // Each once, however many paths and commits have it.
    const distinct = [...new Map(wanted.map((id) => [hex(id), id])).values()];
    const found = this.where(distinct);
    if (found.length !== distinct.length) return { why: "a content the merge needs was not sent" };
    plan.contents = found;
    return plan;
  }

  /// Land what the server merged for a push: `merged` is the push's chain made again on the tip
  /// the plan was made at, with the union paths' merged contents, which are in `contents`.
  /// `{ moved: true }` if the ref moved since, for the merge to be made again.
  /// The answer a push of `sent` to `ref` was given when it landed, given again: as it was or
  /// moved, how far behind it was, what the server merged of it, and whose declarations it went
  /// into. `null` where it has not landed.
  private landedBefore(ref: string, sent: Uint8Array, first: { parents: Uint8Array[] }, length: number, since: () => Step[]): PushResult | null {
    const sql = this.ctx.storage.sql;
    const before = sql.exec<{ landed: ArrayBuffer; moved: number }>("SELECT landed, moved FROM landed WHERE ref = ? AND sent = ?", ref, sent).toArray()[0];
    if (!before) return null;
    // As many as it landed: sent again with the commits before them the ref had already, it gets
    // the same commits (ninety-ninth round: it was told it had landed them all).
    const counted = sql.exec<{ count: number }>("SELECT count FROM landed_count WHERE ref = ? AND sent = ?", ref, sent).toArray()[0];
    const chain = { length: counted ? Math.min(counted.count, length) : length };
    const landed = new Uint8Array(before.landed);
    const seq = sql.exec<{ seq: number }>("SELECT seq FROM history WHERE ref = ? AND id = ?", ref, landed).toArray()[0]!.seq;
    const ids = sql.exec<{ id: ArrayBuffer }>("SELECT id FROM history WHERE ref = ? AND seq > ? AND seq <= ? ORDER BY seq", ref, seq - chain.length, seq).toArray();
    // How far behind it was, as it was told the first time: from where its base was to where
    // the chain was put (twelfth round: sent again, it was told 0).
    const parent = first.parents[0];
    // A chain with no parent was put on the tip as from the ref's start, as the first time.
    const base = parent ? sql.exec<{ seq: number }>("SELECT seq FROM history WHERE ref = ? AND id = ?", ref, parent).toArray()[0]?.seq : 0;
    const behind = before.moved && base !== undefined ? Math.max(0, seq - chain.length - base) : 0;
    // And what the server merged of it, as it was told the first time (thirteenth round).
    const merged = sql.exec<{ paths: string }>("SELECT paths FROM landed_merged WHERE ref = ? AND sent = ?", ref, sent).toArray()[0];
    // And whose declarations it went into, as it was told then (fifty-fifth round: sent again,
    // the answer named none, and a writer that had not heard the first never learned of them).
    const scopedThen = sql.exec<{ said: string }>("SELECT said FROM landed_scoped WHERE ref = ? AND sent = ?", ref, sent).toArray()[0];
    return {
      status: before.moved ? "rebased" : "updated",
      commit: hex(landed),
      commits: ids.map((r) => hex(new Uint8Array(r.id))),
      seq,
      behind,
      since: since(),
      ...(merged ? { merged: JSON.parse(merged.paths) as string[] } : {}),
      ...(scopedThen ? { scoped: JSON.parse(scopedThen.said) as Scoped[] } : {}),
      again: true,
    };
  }

  landMerged(
    ref: string,
    chain: Uint8Array[],
    merged: Uint8Array[],
    tipSeq: number,
    unionPaths: string[],
    contents: Placed[],
    after: number | null,
    asker: string | null = null,
    page = RPC_MAX,
    sending: Uint8Array | null = null,
  ): PushResult | { moved: true } {
    this.schema();
    const sql = this.ctx.storage.sql;
    const commits = chain.map(decode);
    const remade = merged.map(decode);
    const sent = idOf(chain[chain.length - 1]!);
    // The same commits, but for the parents and the union paths' contents, which the repository has.
    const union = new Set(unionPaths);
    if (remade.length !== commits.length) throw new Error("a merge on the server is a chain as long as the push");
    remade.forEach((commit, i) => {
      const was = commits[i]!;
      // Unsigned, as a commit put on a newer tip is (`unsigned`): a signature is made over the
      // parent and the tree (a review of the thirty-second round's pull request: held to the
      // signed header, a signed push that needed a union merge was refused).
      if (hex(commit.rest) !== hex(unsigned(was.rest)) || commit.changes.length !== was.changes.length) throw new Error("a merge on the server changed more than contents");
      commit.changes.forEach((c, j) => {
        const w = was.changes[j]!;
        if (hex(c.path) !== hex(w.path)) throw new Error("a merge on the server changed a path");
        const same = (c.entry === null && w.entry === null) || (c.entry && w.entry && c.entry.mode === w.entry.mode && hex(c.entry.id) === hex(w.entry.id));
        if (!same && !union.has(decoder.decode(c.path))) throw new Error("a merge on the server changed a path that is not merged by union");
      });
    });
    // Refused as it lands (the key taken back meanwhile, a name the ref has in another spelling),
    // the push is refused, and not left kept aside as the conflict the merge was for (seventy-
    // fourth round: answered 403 or 400, it stayed in `divergent`, its commits readable).
    try {
      return this.landMergedNow(ref, chain, merged, commits, remade, sent, tipSeq, unionPaths, contents, after, asker, page, sending);
    } catch (e) {
      this.ctx.storage.transactionSync(() => this.dropAside(ref, sent));
      throw e;
    }
  }

  private landMergedNow(
    ref: string,
    chain: Uint8Array[],
    merged: Uint8Array[],
    commits: Commit[],
    remade: Commit[],
    sent: Uint8Array,
    tipSeq: number,
    unionPaths: string[],
    contents: Placed[],
    after: number | null,
    asker: string | null,
    page: number,
    sending: Uint8Array | null,
  ): PushResult | { moved: true } {
    const sql = this.ctx.storage.sql;
    return this.ctx.storage.transactionSync(() => {
      if (this.rule(ref) === COMM) throw new Error(`a ref under the rule \`comm\` is not merged on: its files are new, and none is two writers'${COMM_REFUSED}`);
      this.hold(asker, "write");
      // The same push, sent again while this one was being merged, may have landed first: it is
      // not merged and landed a second time, and this one gets its answer (fifty-ninth round: sent
      // eight times at once, it landed eight times, each told another id).
      const again = this.landedBefore(ref, sent, commits[0]!, chain.length, () =>
        after === null ? [] : this.steps(ref, after, Number.MAX_SAFE_INTEGER, Math.min(page, RPC_MAX)),
      );
      if (again) return this.whose(ref, sent, sending, again);
      // Withdrawn while it was merged: not landed, and not kept aside as the conflict it was.
      if (this.withdrawnPush(ref, sending)) {
        this.dropAside(ref, sent);
        return { status: "withdrawn" as const };
      }
      const at = sql.exec<{ tip: ArrayBuffer; seq: number }>("SELECT tip, seq FROM refs WHERE name = ?", ref).toArray()[0];
      if (!at || at.seq !== tipSeq) return { moved: true as const };
      this.place(contents);
      remade.forEach((commit, i) => {
        const on = i === 0 ? new Uint8Array(at.tip) : idOf(merged[i - 1]!);
        if (commit.parents.length !== 1 || hex(commit.parents[0]!) !== hex(on)) throw new Error("a merge on the server is a chain on the tip");
      });
      const ids = remade.flatMap((c) => c.changes.flatMap((x) => (x.entry ? [x.entry.id] : [])));
      if (new Set(this.where(ids).map((c) => hex(c.id))).size !== new Set(ids.map(hex)).size) throw new Error("a merged content is not in the repository");
      const base = sql.exec<{ seq: number }>("SELECT seq FROM history WHERE ref = ? AND id = ?", ref, commits[0]!.parents[0]!).toArray()[0]!.seq;
      const result = this.accept(
        ref,
        at,
        commits[0]!.parents[0] ?? null,
        null,
        remade.length,
        (i) => merged[i]!,
        (i) => remade[i]!.changes,
        new Uint8Array(at.tip),
        "rebased",
        at.seq - base,
        sent,
        () => (after === null ? [] : this.steps(ref, after, Number.MAX_SAFE_INTEGER, Math.min(page, RPC_MAX))),
        { submitted: (i) => chain[i]!, asker },
      );
      this.sentBy(ref, chain, sending, result);
      if (result.status === "rebased" || result.status === "updated") {
        // Landed, it is no longer a push kept aside.
        this.dropAside(ref, sent);
        sql.exec("INSERT OR REPLACE INTO landed_merged (ref, sent, paths) VALUES (?, ?, ?)", ref, sent, JSON.stringify(unionPaths));
      }
      return result;
    });
  }

  /// Keep the spellings of the ref's paths up to date with one change, and refuse one a file
  /// system that folds case would take for a path the ref has under another spelling: on macOS
  /// one would be written on, or through, the other, and no one could sync the ref there. The
  /// directories on the way count, and so do the entries of a directory set whole.
  private spell(ref: string, path: string, entry: { mode: number; id: Uint8Array } | null, held: boolean, linked: { unspelled: boolean }): void {
    const sql = this.ctx.storage.sql as unknown as Sql;
    spellChange(sql, ref, path, entry, held, (tree) => this.entriesOf(tree), linked);
  }

  /// The entries of a tree the repository holds, as the spellings of a ref take them.
  private entriesOf(tree: Uint8Array): { name: string; child: Uint8Array; dir: boolean }[] {
    return this.ctx.storage.sql
      .exec<{ name: string; child: ArrayBuffer; dir: number }>("SELECT name, child, dir FROM tree_entries WHERE tree = ?", tree)
      .toArray()
      .map((row) => ({ name: row.name, child: new Uint8Array(row.child), dir: row.dir === 1 }));
  }

  /// Refuse, of directories to be set whole, one with a file below it this repository was not
  /// sent, or whose entry for a file holds a directory's id. Walked without recursion.
  private whole(dirs: Uint8Array[]): void {
    const sql = this.ctx.storage.sql;
    const seen = new Set<string>();
    const walked: Uint8Array[] = [];
    const todo = [...dirs];
    while (todo.length > 0) {
      const dir = todo.pop()!;
      if (seen.has(hex(dir))) continue;
      seen.add(hex(dir));
      // Found whole before, it is whole still: what the repository was sent it keeps (fifth pass:
      // a directory set again unchanged was walked again).
      if (sql.exec("SELECT 1 FROM trees_whole WHERE id = ?", dir).toArray().length > 0) continue;
      walked.push(dir);
      for (const row of sql.exec<{ child: ArrayBuffer; dir: number }>("SELECT child, dir FROM tree_entries WHERE tree = ?", dir).toArray()) {
        const child = new Uint8Array(row.child);
        if (row.dir === 1) {
          if (this.trees([child]).size === 0) throw new Error("the commit sets a directory with a directory below it this repository was not handed");
          todo.push(child);
        } else if (row.dir === 0) {
          if (this.where([child]).length === 0) throw new Error("the commit sets a directory with a file below it this repository was not sent");
          if (this.trees([child]).size > 0) throw new Error("the commit sets a directory whose entry for a file holds a directory's id");
        }
      }
    }
    for (const id of walked) sql.exec("INSERT OR IGNORE INTO trees_whole (id) VALUES (?)", id);
  }

  /// The longest path below a directory handed over, from its top.
  deepest(id: Uint8Array): number {
    this.schema();
    return this.ctx.storage.sql.exec<{ deepest: number }>("SELECT deepest FROM tree_depth WHERE id = ?", id).toArray()[0]?.deepest ?? 0;
  }

  /// Note what a directory handed over holds, read from its tree object an entry at a time, and the
  /// longest path below it.
  private describe(id: Uint8Array, bytes: Uint8Array, deepest: number, files: number, linked: boolean): void {
    const sql = this.ctx.storage.sql;
    sql.exec("INSERT OR REPLACE INTO tree_files (id, files, linked) VALUES (?, ?, ?)", id, files, linked ? 1 : 0);
    // Written as many rows to a statement as it binds: a statement for each entry was most of what
    // an adoption of one directory of 520,000 cost on `cf dev` (round 30).
    const rows: unknown[] = [];
    const write = () => {
      if (rows.length === 0) return;
      sql.exec(`INSERT OR IGNORE INTO tree_entries (tree, name, child, dir) VALUES ${Array.from({ length: rows.length / 4 }, () => "(?, ?, ?, ?)").join(", ")}`, ...rows);
      rows.length = 0;
    };
    eachEntry(bytes, (name, child, mode) => {
      if (mode === MODE_LINK) sql.exec("INSERT OR IGNORE INTO tree_links (tree, child) VALUES (?, ?)", id, child);
      // Another repository's commit is neither: nothing below it is this repository's to have.
      rows.push(id, name, child, mode === MODE_GITLINK ? 2 : mode === MODE_DIR ? 1 : 0);
      if (rows.length + 4 > PARAMS_MAX) write();
    });
    write();
    sql.exec("INSERT OR REPLACE INTO tree_depth (id, deepest) VALUES (?, ?)", id, deepest);
  }

  /// Note where contents are. One that is placed already stays where it is.
  place(contents: Placed[], asker: string | null = null): void {
    this.schema();
    this.hold(asker, "write");
    const sql = this.ctx.storage.sql;
    for (const c of contents) {
      // How it is kept goes with where it is kept: of a content placed already, neither changes.
      if (sql.exec("INSERT OR IGNORE INTO placed (id, pack, at, length) VALUES (?, ?, ?, ?)", c.id, c.pack, c.at, c.length).rowsWritten === 0) continue;
      if (c.raw !== undefined) sql.exec("INSERT INTO framed (id, raw) VALUES (?, ?)", c.id, c.raw);
    }
  }

  /// Why a push that sets these directories and names these contents it does not send cannot land
  /// here, or `null`: asked before its contents are written to the bucket, so that one refused
  /// for it leaves nothing there (round 31). Each list is one value of frames, as a push's commits
  /// are. The push asks again as it lands, in the step that writes.
  lacks(dirsFramed: Uint8Array, filesFramed: Uint8Array): string | null {
    this.schema();
    const dirs = unframed(dirsFramed);
    const files = unframed(filesFramed);
    if (this.where(dirs).length !== dirs.length || this.trees(dirs).size !== new Set(dirs.map(hex)).size) {
      return "the commit sets a directory this repository was not handed";
    }
    if (this.where(files).length !== files.length) return "the commit names contents this repository was not sent";
    if (this.trees(files).size > 0) return "the commit gives a file the id of a directory";
    return null;
  }

  /// For each of these directories handed over: how many files it holds, whether a link may be
  /// below it, and its longest path. One handed over before files were counted is counted now,
  /// once, from what it was described as, and taken to hold links, as nothing noted them then
  /// (sixth pass: such a directory counted as none, and bounded nothing built on it). One call for
  /// all of them: an adopt asked once for each, and paid a round trip each time.
  sumsOf(ids: Uint8Array[]): Map<string, { files: number; linked: boolean; deepest: number }> {
    this.schema();
    const sql = this.ctx.storage.sql;
    const out = new Map<string, { files: number; linked: boolean; deepest: number }>();
    const stack: { id: Uint8Array; children: Uint8Array[] | null }[] = ids.map((id) => ({ id, children: null }));
    while (stack.length > 0) {
      const top = stack[stack.length - 1]!;
      const key = hex(top.id);
      if (out.has(key)) {
        stack.pop();
        continue;
      }
      const known = this.sums(top.id);
      if (known) {
        out.set(key, { ...known, deepest: this.deepest(top.id) });
        stack.pop();
        continue;
      }
      // Not a directory handed over at all: nothing to count, and nothing to note of it.
      if (this.trees([top.id]).size === 0) {
        out.set(key, { files: 0, linked: true, deepest: 0 });
        stack.pop();
        continue;
      }
      if (top.children === null) {
        const rows = sql.exec<{ child: ArrayBuffer; dir: number }>("SELECT child, dir FROM tree_entries WHERE tree = ?", top.id).toArray();
        top.children = rows.filter((r) => r.dir === 1).map((r) => new Uint8Array(r.child));
        (top as { files?: number }).files = rows.filter((r) => r.dir !== 1).length;
        for (const child of top.children) if (!out.has(hex(child))) stack.push({ id: child, children: null });
        continue;
      }
      let files = (top as { files?: number }).files ?? 0;
      for (const child of top.children) files += out.get(hex(child))?.files ?? 0;
      sql.exec("INSERT OR REPLACE INTO tree_files (id, files, linked) VALUES (?, ?, 1)", top.id, files);
      out.set(key, { files, linked: true, deepest: this.deepest(top.id) });
      stack.pop();
    }
    return out;
  }

  /// How many files a directory handed over holds, and whether a link is below it; `null` for one
  /// handed over before these were counted.
  sums(id: Uint8Array): { files: number; linked: boolean } | null {
    this.schema();
    const row = this.ctx.storage.sql.exec<{ files: number; linked: number }>("SELECT files, linked FROM tree_files WHERE id = ?", id).toArray()[0];
    return row ? { files: row.files, linked: row.linked === 1 } : null;
  }

  /// The contents of every link below these directories, walked as `whole` walks them: what a
  /// push that sets one of them has to hold to what a link may be, however the content came.
  linksBelow(dirs: Uint8Array[]): { links: Uint8Array[]; walked: Uint8Array[] } {
    this.schema();
    const sql = this.ctx.storage.sql;
    const seen = new Set<string>();
    const found = new Map<string, Uint8Array>();
    const walked: Uint8Array[] = [];
    const todo = [...dirs];
    while (todo.length > 0) {
      const dir = todo.pop()!;
      if (seen.has(hex(dir))) continue;
      seen.add(hex(dir));
      // Nothing to look for below one with no link anywhere in it, nor below one whose links were
      // found sound when it was set before: a link's content is what its id says (fifth pass: every
      // tree of a large directory was walked at each push that set it).
      if (this.sums(dir)?.linked === false) continue;
      if (sql.exec("SELECT 1 FROM links_checked WHERE id = ?", dir).toArray().length > 0) continue;
      walked.push(dir);
      for (const row of sql.exec<{ child: ArrayBuffer }>("SELECT child FROM tree_links WHERE tree = ?", dir).toArray()) {
        const child = new Uint8Array(row.child);
        found.set(hex(child), child);
      }
      for (const row of sql.exec<{ child: ArrayBuffer }>("SELECT child FROM tree_entries WHERE tree = ? AND dir = 1", dir).toArray()) {
        todo.push(new Uint8Array(row.child));
      }
    }
    return { links: [...found.values()], walked };
  }

  /// What a push that sets these directories whole may carry beside what its commits name: the
  /// files of the distinct directories below them, each directory once however many paths hold it
  /// (eighty-ninth round: counted once per path, one link to 3,000 directories of the same tree of
  /// 64 files made room for 192,000 contents nothing named). `files` is how many there are; `not`,
  /// those of `ids` that are not one of them.
  filesBelow(dirs: Uint8Array[], ids: Uint8Array[] = []): { files: number; not: Uint8Array[] } {
    this.schema();
    const sql = this.ctx.storage.sql;
    const wanted = new Map(ids.map((id) => [hex(id), id]));
    const seen = new Set<string>();
    const todo = [...dirs];
    let files = 0;
    while (todo.length > 0) {
      const dir = todo.pop()!;
      if (seen.has(hex(dir))) continue;
      seen.add(hex(dir));
      for (const row of sql.exec<{ child: ArrayBuffer; dir: number }>("SELECT child, dir FROM tree_entries WHERE tree = ?", dir).toArray()) {
        const child = new Uint8Array(row.child);
        if (row.dir === 1) todo.push(child);
        else {
          files++;
          wanted.delete(hex(child));
        }
      }
    }
    return { files, not: [...wanted.values()] };
  }

  /// Of the files below these directories, those this repository lacks, each once, from those not
  /// known whole: a directory at a time, until about `budget` entries were read, with the
  /// directories still to walk and those walked, ids end to end, for the next call to go on from
  /// (ninetieth round: an adoption of a directory holding one handed over before named none of the
  /// files below that one as missing, and a push setting it whole was refused for them).
  lackingBelow(todoIds: Uint8Array, seenIds: Uint8Array, budget: number): { lacking: Uint8Array; todo: Uint8Array; seen: Uint8Array } {
    this.schema();
    const sql = this.ctx.storage.sql;
    const split = (ids: Uint8Array) => Array.from({ length: ids.length / 32 }, (_, i) => ids.slice(32 * i, 32 * i + 32));
    const todo = split(todoIds);
    const seen = new Map(split(seenIds).map((id) => [hex(id), id]));
    const lacking = new Map<string, Uint8Array>();
    let read = 0;
    while (todo.length > 0 && read < budget) {
      const dir = todo.pop()!;
      if (seen.has(hex(dir))) continue;
      seen.set(hex(dir), dir);
      if (sql.exec("SELECT 1 FROM trees_whole WHERE id = ?", dir).toArray().length > 0) continue;
      for (const row of sql.exec<{ child: ArrayBuffer; dir: number }>("SELECT child, dir FROM tree_entries WHERE tree = ?", dir).toArray()) {
        read++;
        const child = new Uint8Array(row.child);
        if (row.dir === 1) todo.push(child);
        else if (row.dir === 0 && !lacking.has(hex(child)) && this.where([child]).length === 0) lacking.set(hex(child), child);
      }
    }
    const endToEnd = (ids: Iterable<Uint8Array>) => {
      const list = [...ids];
      const out = new Uint8Array(32 * list.length);
      list.forEach((id, i) => out.set(id, 32 * i));
      return out;
    };
    return { lacking: endToEnd(lacking.values()), todo: endToEnd(todo), seen: endToEnd(seen.values()) };
  }

  /// Note directories whose links below were all found sound.
  linksSound(dirs: Uint8Array[]): void {
    this.schema();
    for (const id of dirs) this.ctx.storage.sql.exec("INSERT OR IGNORE INTO links_checked (id) VALUES (?)", id);
  }

  /// Directories handed over, a part of an adoption at a time: each tree, where it is placed in
  /// `pack` if it is new, what it holds, and that it is a tree. One step, so that nobody sees a
  /// tree placed and not yet known for one (twenty-second round: a push in between gave a file a
  /// directory's id). The Worker hands over the parts those below first, so that a directory known
  /// here has every directory below it known too, whatever part a request got to.
  ///
  /// The trees come as bytes, each a frame of its id and the tree object, and what the Worker
  /// worked out of them as numbers, four for each (`ADOPT_NOTES`): handed over as objects of their
  /// entries, they were 1.5 to 3 times their bytes as they crossed, and an adoption of 20 MiB was
  /// past the 32 MiB that may cross (round 29). Read here as the Worker checked them.
  adoptPart(asker: string | null, pack: Uint8Array | null, trees: Uint8Array, notes: Float64Array): void {
    this.schema();
    const view = new DataView(trees.buffer, trees.byteOffset, trees.byteLength);
    const parsed: { id: Uint8Array; bytes: Uint8Array }[] = [];
    for (let at = 0; at < trees.length; ) {
      const length = view.getUint32(at, true);
      parsed.push({ id: trees.slice(at + 4, at + 36), bytes: trees.subarray(at + 36, at + 4 + length) });
      at += 4 + length;
    }
    if (notes.length !== parsed.length * ADOPT_NOTES) throw new Error("an adoption's part says what it does not hold");
    const placed: Placed[] = [];
    parsed.forEach(({ id, bytes }, i) => {
      const at = notes[i * ADOPT_NOTES + 3]!;
      if (at < 0) return;
      if (!pack) throw new Error("an adoption's part places a tree in no pack");
      placed.push({ id, pack, at, length: bytes.length });
    });
    this.ctx.storage.transactionSync(() => {
      this.hold(asker, "write");
      this.markTrees(parsed.map((t) => t.id));
      this.place(placed);
      parsed.forEach(({ id, bytes }, i) => {
        const n = i * ADOPT_NOTES;
        this.describe(id, bytes, notes[n]!, notes[n + 1]!, notes[n + 2] === 1);
      });
    });
  }

  /// Of these ids, where the contents are that are files and not directories: for another
  /// repository to take over, by a key that reads this one now (twenty-second round: the key was
  /// asked before the request's body came, and a key taken back meanwhile still took them). The ids
  /// come end to end, 32 bytes each, and where they are goes back as bytes and numbers (`Spots`):
  /// round 30, an adoption of 520,000 files handed over and back as a value each.
  takeOver(asker: string | null, ids: Uint8Array): Spots {
    this.schema();
    if (asker !== null && !enough(this.may(asker), "read")) throw new Error(TAKEN_BACK);
    const sql = this.ctx.storage.sql;
    const found: Placed[] = [];
    for (let at = 0; at + 32 <= ids.length; at += 32) {
      const id = ids.slice(at, at + 32);
      if (sql.exec("SELECT 1 FROM trees WHERE id = ?", id).toArray().length > 0) continue;
      const [placed] = this.where([id]);
      if (placed) found.push(placed);
    }
    return spotsOf(found);
  }

  /// Of these ids, end to end, 32 bytes each: 1 for each this repository has a content for, 0 for
  /// the others. One value each way, whatever the ids are (round 30: each id a value of its own, and
  /// each place found an object, as an adoption asked for 520,000 of them).
  holding(ids: Uint8Array): Uint8Array {
    this.schema();
    const sql = this.ctx.storage.sql;
    const out = new Uint8Array(Math.floor(ids.length / 32));
    // Asked of SQLite a hundred at a time, as many as one statement binds.
    for (let from = 0; from < out.length; from += PARAMS_MAX) {
      const to = Math.min(out.length, from + PARAMS_MAX);
      const asked = Array.from({ length: to - from }, (_, i) => ids.slice(32 * (from + i), 32 * (from + i) + 32));
      const found = new Set(
        sql
          .exec<{ id: ArrayBuffer }>(`SELECT id FROM placed WHERE id IN (${asked.map(() => "?").join(",")})`, ...asked)
          .toArray()
          .map((r) => hex(new Uint8Array(r.id))),
      );
      asked.forEach((id, i) => (out[from + i] = found.has(hex(id)) ? 1 : 0));
    }
    return out;
  }

  /// Note where contents are, as `takeOver` hands them over (`place`).
  placeSpots(spots: Spots, asker: string | null = null): void {
    this.place(placedOf(spots), asker);
  }

  /// Note that these objects are directories: handed over as trees, and read as trees.
  markTrees(ids: Uint8Array[]): void {
    this.schema();
    for (const id of ids) this.ctx.storage.sql.exec("INSERT OR IGNORE INTO trees (id) VALUES (?)", id);
  }

  /// Of these ids, the ones this repository was handed as directories.
  trees(ids: Uint8Array[]): Set<string> {
    this.schema();
    const found = new Set<string>();
    // Each id once, and as many to a statement as it binds (round 31: a push of 50,000 paths that
    // named one content asked for it 50,000 times).
    const distinct = [...new Map(ids.map((id) => [hex(id), id])).values()];
    for (let from = 0; from < distinct.length; from += PARAMS_MAX) {
      const part = distinct.slice(from, from + PARAMS_MAX);
      for (const row of this.ctx.storage.sql.exec<{ id: ArrayBuffer }>(`SELECT id FROM trees WHERE id IN (${part.map(() => "?").join(", ")})`, ...part).toArray()) {
        found.add(hex(new Uint8Array(row.id)));
      }
    }
    return found;
  }

  /// Where each of these contents is, for those this repository has: one for each id asked for,
  /// in the order asked, each asked of SQLite once.
  where(ids: Uint8Array[]): Placed[] {
    this.schema();
    const distinct = [...new Map(ids.map((id) => [hex(id), id])).values()];
    const at = new Map<string, Omit<Placed, "id">>();
    for (let from = 0; from < distinct.length; from += PARAMS_MAX) {
      const part = distinct.slice(from, from + PARAMS_MAX);
      const rows = this.ctx.storage.sql
        .exec<{ id: ArrayBuffer; pack: ArrayBuffer | null; at: number; length: number; raw: number | null }>(
          `SELECT placed.id AS id, placed.pack AS pack, placed.at AS at, placed.length AS length, framed.raw AS raw FROM placed LEFT JOIN framed ON framed.id = placed.id WHERE placed.id IN (${part.map(() => "?").join(", ")})`,
          ...part,
        )
        .toArray();
      for (const row of rows) {
        at.set(hex(new Uint8Array(row.id)), { pack: row.pack ? new Uint8Array(row.pack) : null, at: row.at, length: row.length, ...(row.raw === null ? {} : { raw: row.raw }) });
      }
    }
    const found: Placed[] = [];
    for (const id of ids) {
      const place = at.get(hex(id));
      if (place) found.push({ id, ...place, pack: place.pack && place.pack.slice() });
    }
    return found;
  }

  /// What the repository has: `bytes` as the bucket holds them, `raw` as they are unpacked.
  storage(): { contents: number; packs: number; direct: number; bytes: number; raw: number } {
    this.schema();
    const row = this.ctx.storage.sql
      .exec<{ contents: number; packs: number; direct: number; bytes: number; raw: number }>(
        `SELECT COUNT(*) AS contents, COUNT(DISTINCT placed.pack) AS packs, SUM(placed.pack IS NULL) AS direct, COALESCE(SUM(placed.length), 0) AS bytes,
                COALESCE(SUM(COALESCE(framed.raw, placed.length)), 0) AS raw
         FROM placed LEFT JOIN framed ON framed.id = placed.id`,
      )
      .toArray()[0]!;
    return { contents: row.contents, packs: row.packs, direct: row.direct ?? 0, bytes: row.bytes, raw: row.raw };
  }

  head(ref: string): { tip: string; seq: number } | null {
    this.schema();
    const at = this.ctx.storage.sql.exec<{ tip: ArrayBuffer; seq: number }>("SELECT tip, seq FROM refs WHERE name = ?", ref).toArray()[0];
    return at ? { tip: hex(new Uint8Array(at.tip)), seq: at.seq } : null;
  }

  /// Where the ref is, and, for one started on a commit another ref holds, which ref and at what
  /// position: the history a workspace with no commit takes first, as that ref's (fifty-first
  /// round: a ref begun on `main`'s tip could not be cloned).
  headAndOrigin(ref: string): { tip: string; seq: number; origin?: { ref: string; seq: number } } | null {
    const head = this.head(ref);
    if (!head) return null;
    const [started] = this.ctx.storage.sql.exec<{ origin: string; seq: number }>("SELECT origin, seq FROM ref_origin WHERE ref = ?", ref).toArray();
    return started ? { ...head, origin: { ref: started.origin, seq: started.seq } } : head;
  }

  /// The ref's tip and the commits it went through after position `after`.
  since(ref: string, after: number, budget = RPC_MAX): { tip: string; seq: number; since: Step[] } | null {
    this.schema();
    const head = this.head(ref);
    return head ? { ...head, since: this.steps(ref, after, Number.MAX_SAFE_INTEGER, Math.min(budget, RPC_MAX)) } : null;
  }

  /// The first of `ids` that the ref's history holds, and its position.
  /// A workspace sends its newest commits first and learns where it stands.
  locate(ref: string, ids: Uint8Array[]): { id: string; seq: number } | null {
    this.schema();
    for (const id of ids) {
      const row = this.ctx.storage.sql.exec<{ seq: number }>("SELECT seq FROM history WHERE ref = ? AND id = ?", ref, id).toArray()[0];
      if (row) return { id: hex(id), seq: row.seq };
    }
    return null;
  }

  /// The commits of the ref's history after position `after` up to `upto`, `limit` of them at
  /// most (`LOG_PAGE`): the Worker asks again from the last of them for the rest.
  log(ref: string, after: number, upto = Number.MAX_SAFE_INTEGER, limit = LOG_PAGE): { seq: number; id: string }[] {
    this.schema();
    const rows = this.ctx.storage.sql.exec<{ seq: number; id: ArrayBuffer }>(
      "SELECT seq, id FROM history WHERE ref = ? AND seq > ? AND seq <= ? ORDER BY seq LIMIT ?",
      ref,
      after,
      upto,
      Math.max(1, Math.min(limit, LOG_PAGE)),
    );
    return rows.toArray().map((r) => ({ seq: r.seq, id: hex(new Uint8Array(r.id)) }));
  }

  /// The pushes the ref keeps aside, oldest first: each with the first of the paths it clashed on
  /// and how many there were. One kept before only the first were kept has all of them in its row,
  /// and is answered as the others are.
  /// The rule a ref is under, if any: `promoted` for one only a promotion moves.
  rule(ref: string): string | null {
    if (!this.made) return null;
    return this.ctx.storage.sql.exec<{ rule: string }>("SELECT rule FROM ref_rules WHERE ref = ?", ref).toArray()[0]?.rule ?? null;
  }

  /// Why a ref with no commit is not put under a rule: no commit yet, or none it could have, beside
  /// a ref here that a push to it is refused for (sixty-second round: `MAIN` beside `main` was told
  /// to push its first commit, which no push can).
  unstarted(ref: string): string {
    this.schema();
    for (const { name: other } of this.ctx.storage.sql.exec<{ name: string }>("SELECT name FROM refs").toArray()) {
      const why = refBeside(ref, other);
      if (why) return why;
    }
    return `\`${ref}\` has no commit yet: push its first one before it is under a rule`;
  }

  /// Put a ref under the rule `comm`, which holds issues and pull requests and nothing else: only
  /// one with no commit yet, so that every file it ever holds is one checked as it came. Why not,
  /// in words, where it is not.
  commRule(ref: string): string | null {
    this.schema();
    const sql = this.ctx.storage.sql;
    return this.ctx.storage.transactionSync(() => {
      if (this.rule(ref) === COMM) return null;
      if (sql.exec("SELECT 1 FROM refs WHERE name = ?", ref).toArray().length > 0) {
        return `\`${ref}\` has commits already: the rule \`comm\` is put on a ref with none, which then holds issues and pull requests and nothing else`;
      }
      for (const { name: other } of sql.exec<{ name: string }>("SELECT name FROM refs").toArray()) {
        const why = refBeside(ref, other);
        if (why) return why;
      }
      sql.exec("INSERT OR REPLACE INTO ref_rules (ref, rule) VALUES (?, ?)", ref, COMM);
      return null;
    });
  }

  /// What a push to a ref under the rule `comm` may change, against the ref as it is: each path a
  /// plain file of an issue or a pull request that the ref never had, once, with what the Worker
  /// read of it; and each but an `open.md` beside one the ref has or the push adds.
  ///
  /// An edit is of a file beside it, and a key that may not write edits only what it wrote itself:
  /// it may hide another's, as GitHub's triage does, and never rewrite it (hundred and first round:
  /// a commenter's key retitled another's issue, which went on showing under that other's name).
  private commChecks(ref: string, started: boolean, parented: boolean, commits: Commit["changes"][], comm: CommFiles, asker: string | null): void {
    const sql = this.ctx.storage.sql;
    const refuse = (why: string) => {
      throw new Error(`${why}${COMM_REFUSED}`);
    };
    const writes = asker === null || enough(this.may(asker), "write");
    let label: string | undefined;
    const whose = (path: string) => sql.exec<{ by: string }>("SELECT by FROM comm_files WHERE ref = ? AND path = ?", ref, path).toArray()[0]?.by ?? null;
    if (!started && parented) refuse("a ref under the rule `comm` starts from nothing: its first commit has no parent");
    const had = (path: string) => sql.exec("SELECT 1 FROM path_index WHERE ref = ? AND path = ? LIMIT 1", ref, path).toArray().length > 0;
    // An event is beside an `open.md` that landed before it, in an earlier commit or in its own,
    // where the open is taken first: never one of a later commit, which the fold, commit by commit,
    // would not have met yet, nor would anyone numbering from the ref's history.
    const added = new Set<string>();
    for (const changes of commits) {
      const here: string[] = [];
      for (const c of changes) {
        const path = decoder.decode(c.path);
        const wrong = commChange(path, c.entry?.mode ?? null);
        if (wrong) refuse(wrong);
        if (added.has(path) || had(path)) refuse(`\`${path}\` is there already: a push to a ref under the rule \`comm\` only adds files, and never changes one`);
        if (!comm[path]) refuse(`\`${path}\` was not read as the push came`);
        added.add(path);
        here.push(path);
      }
      for (const path of here) {
        const where = commPath(path)!;
        if (where.name === "open") continue;
        const open = `${where.area}/${where.id}/open.md`;
        if (!added.has(open) && !had(open)) refuse(`\`${path}\` is beside no \`${open}\` that landed before it or in the same commit`);
        const file = comm[path]!;
        if (file.kind === "review") {
          // Of a commit the pull request's head has, as it stands: not of one it never had.
          const opened = comm[open];
          const head = added.has(open) && opened ? (opened.headers.head ?? null) : this.commHeadOf(ref, `${where.area}/${where.id}`);
          // Its tip, or a commit that landed on it: a head started on another ref's tip has that tip
          // and none landed yet.
          const known = head !== null && (this.head(head)?.tip === file.headers.commit || sql.exec("SELECT 1 FROM history WHERE ref = ? AND id = ? LIMIT 1", head, unhexId(file.headers.commit!)).toArray().length > 0);
          if (!known) refuse(`\`${path}\`: \`${file.headers.commit}\` is not a commit of \`${head ?? "its head"}\`, the pull request's head`);
          continue;
        }
        if (file.kind !== "edit") continue;
        const of = `${where.area}/${where.id}/${file.headers.of!}`;
        // Of this push (before it, or in its own commit, as an event beside an open is): this key's.
        if (added.has(of) && of !== path) continue;
        const by = whose(of);
        if (by === null) refuse(`\`${path}\`: \`of\` names no file beside it that landed before it`);
        if (writes) continue;
        label ??= this.labelOf(asker);
        if (by !== label) throw new Error(`\`${path}\`: \`${label}\` may edit only what it wrote, and \`${of}\` is \`${by}\`'s: a key that may write edits anyone's${COMM_FORBIDDEN}`);
      }
    }
  }

  /// The head a pull request was opened with, by its directory.
  private commHeadOf(ref: string, dir: string): string | null {
    const [row] = this.ctx.storage.sql.exec<{ item: string }>("SELECT item FROM comm_items WHERE ref = ? AND dir = ?", ref, dir).toArray();
    return row ? ((JSON.parse(row.item) as CommItem).head ?? null) : null;
  }

  /// The files of a push that landed on a ref under the rule `comm`, folded into the items they
  /// are of, in the order they landed: commit by commit, and within one its `open.md` files first,
  /// then the rest, each in the order of their paths. An `open.md` is numbered as it comes. Each
  /// file is kept with the label of the key that landed it. Costs the push's files, not how many
  /// items the ref has.
  private commFold(ref: string, landed: { seq: number; paths: string[] }[], comm: CommFiles, by: string): void {
    const sql = this.ctx.storage.sql;
    const at = Date.now();
    let next = (sql.exec<{ n: number | null }>("SELECT MAX(number) AS n FROM comm_items WHERE ref = ?", ref).toArray()[0]?.n ?? 0) + 1;
    const items = new Map<string, CommItem>();
    const itemOf = (dir: string) => {
      let item = items.get(dir);
      if (!item) {
        const [row] = sql.exec<{ item: string }>("SELECT item FROM comm_items WHERE ref = ? AND dir = ?", ref, dir).toArray();
        if (!row) throw new Error(`\`${dir}\` was never opened${COMM_REFUSED}`);
        items.set(dir, (item = JSON.parse(row.item) as CommItem));
      }
      return item;
    };
    for (const { seq, paths } of landed) {
      const opens = paths.filter((p) => commPath(p)!.name === "open").sort();
      const rest = paths.filter((p) => commPath(p)!.name !== "open").sort();
      for (const path of [...opens, ...rest]) {
        const where = commPath(path)!;
        const file = comm[path]!;
        const dir = `${where.area}/${where.id}`;
        let item: CommItem;
        if (where.name === "open") {
          item = {
            number: next++,
            kind: where.area === "issues" ? "issue" : "pull",
            dir,
            title: file.headers.title ?? "",
            state: "open",
            labels: [],
            assignees: [],
            head: file.headers.head ?? null,
            base: file.headers.base ?? null,
            by,
            opened: seq,
            updated: seq,
            comments: 0,
            at,
            changed: at,
            closedAt: null,
            reason: null,
          };
          items.set(dir, item);
        } else {
          item = itemOf(dir);
          fold(item, file, seq, at);
          if (file.kind === "label") sql.exec("INSERT OR IGNORE INTO comm_labels (ref, name) VALUES (?, ?)", ref, file.headers.name!);
        }
        sql.exec("INSERT INTO comm_files (ref, path, number, seq, kind, by, at) VALUES (?, ?, ?, ?, ?, ?, ?)", ref, path, item.number, seq, file.kind, by, at);
      }
    }
    for (const item of items.values()) {
      sql.exec(
        "INSERT OR REPLACE INTO comm_items (ref, number, dir, item, state, kind) VALUES (?, ?, ?, ?, ?, ?)",
        ref,
        item.number,
        item.dir,
        JSON.stringify(item),
        item.state,
        item.kind,
      );
    }
  }

  /// The numbers of these `open.md` files of a ref under the rule `comm`, those that landed.
  numbered(ref: string, paths: string[]): Record<string, number> {
    this.schema();
    const out: Record<string, number> = {};
    for (const path of paths) {
      const [row] = this.ctx.storage.sql.exec<{ number: number }>("SELECT number FROM comm_files WHERE ref = ? AND path = ?", ref, path).toArray();
      if (row) out[path] = row.number;
    }
    return out;
  }

  /// The issues and pull requests of a ref under the rule `comm`, as they stand, after a number and
  /// a page at a time; `null` for a ref that is not under it.
  commItems(ref: string, after: number, state: string | null, kind: string | null): CommItem[] | null {
    this.schema();
    if (this.rule(ref) !== COMM) return null;
    return this.ctx.storage.sql
      .exec<{ item: string }>(
        "SELECT item FROM comm_items WHERE ref = ?1 AND number > ?2 AND (?3 IS NULL OR state = ?3) AND (?4 IS NULL OR kind = ?4) ORDER BY number LIMIT ?5",
        ref,
        after,
        state,
        kind,
        COMM_PAGE,
      )
      .toArray()
      .map((row) => JSON.parse(row.item) as CommItem);
  }

  /// One of them, with each of its files in the order they landed: who landed it, when, and the
  /// id of its content. `undefined` for a ref that is not under the rule, `null` for no such number.
  commItem(ref: string, number: number): (CommItem & { files: Record<string, unknown>[] }) | null | undefined {
    this.schema();
    if (this.rule(ref) !== COMM) return undefined;
    const sql = this.ctx.storage.sql;
    const [row] = sql.exec<{ item: string }>("SELECT item FROM comm_items WHERE ref = ? AND number = ?", ref, number).toArray();
    if (!row) return null;
    const files = sql
      .exec<{ path: string; seq: number; kind: string; by: string; at: number; id: ArrayBuffer }>(
        `SELECT f.path, f.seq, f.kind, f.by, f.at, p.id FROM comm_files f JOIN path_index p ON p.ref = f.ref AND p.path = f.path AND p.seq = f.seq
         WHERE f.ref = ? AND f.number = ? ORDER BY f.seq, f.path NOT LIKE '%/open.md', f.path`,
        ref,
        number,
      )
      .toArray()
      .map(({ id, ...f }) => ({ ...f, id: hex(new Uint8Array(id)) }));
    return { ...(JSON.parse(row.item) as CommItem), files };
  }

  /// A page of the issues or the pull requests of a ref under the rule `comm`, as `gh` asks for
  /// them: in some states, newest or oldest first from past a number, and where asked, only those
  /// with a label, opened by a label or assigned to one; with how many there are in all. Those of
  /// a label, an author or an assignee, and the count, are found by looking at every item of the
  /// kind (`docs/comm.md`, "Through `gh`"). `null` for a ref that is not under the rule.
  commList(
    ref: string,
    q: {
      kind: "issue" | "pull" | null;
      states: string[];
      desc: boolean;
      from: number | null;
      skip?: number;
      first: number;
      label: string | null;
      by: string | null;
      assignee: string | null;
      head?: string | null;
      base?: string | null;
      /// Which way from `from` the page goes, where not the way it is taken (`desc`): newest
      /// first, or oldest.
      after?: boolean;
    },
  ): { items: CommItem[]; more: boolean; total: number } | null {
    this.schema();
    if (this.rule(ref) !== COMM) return null;
    const sql = this.ctx.storage.sql;
    const where = ["ref = ?", `state IN (${q.states.map(() => "?").join(", ") || "NULL"})`];
    const args: unknown[] = [ref, ...q.states];
    if (q.kind !== null) (where.push("kind = ?"), args.push(q.kind));
    if (q.head) (where.push("json_extract(item, '$.head') = ?"), args.push(q.head));
    if (q.base) (where.push("json_extract(item, '$.base') = ?"), args.push(q.base));
    if (q.label !== null) (where.push("EXISTS (SELECT 1 FROM json_each(item, '$.labels') WHERE value = ?)"), args.push(q.label));
    if (q.assignee !== null) (where.push("EXISTS (SELECT 1 FROM json_each(item, '$.assignees') WHERE value = ?)"), args.push(q.assignee));
    if (q.by !== null) (where.push("json_extract(item, '$.by') = ?"), args.push(q.by));
    const total = sql.exec<{ n: number }>(`SELECT COUNT(*) AS n FROM comm_items WHERE ${where.join(" AND ")}`, ...args).toArray()[0]!.n;
    const page = q.from === null ? where : [...where, (q.after ?? q.desc) ? "number < ?" : "number > ?"];
    const pageArgs = q.from === null ? args : [...args, q.from];
    const rows = sql
      .exec<{ item: string }>(`SELECT item FROM comm_items WHERE ${page.join(" AND ")} ORDER BY number ${q.desc ? "DESC" : "ASC"} LIMIT ? OFFSET ?`, ...pageArgs, q.first + 1, q.skip ?? 0)
      .toArray()
      .map((row) => JSON.parse(row.item) as CommItem);
    return { items: rows.slice(0, q.first), more: rows.length > q.first, total };
  }

  /// How many commits of `head`'s line `base` does not have: counted back from `head`'s tip to
  /// the first `base`'s line has, at most `max` of them (`null` past that, or for a ref that is
  /// not). A ref started on another's commit goes on in that one, from where it was started, for
  /// both.
  ahead(head: string, base: string, max: number): number | null {
    this.schema();
    const sql = this.ctx.storage.sql;
    const heads = this.lineOf(head);
    const bases = this.lineOf(base);
    if (!heads || !bases) return null;
    const onBase = (id: ArrayBuffer) => bases.some((s) => sql.exec("SELECT 1 FROM history WHERE ref = ? AND id = ? AND seq BETWEEN ? AND ? LIMIT 1", s.ref, id, s.lo, s.hi).toArray().length > 0);
    let n = 0;
    for (const s of heads) {
      for (const row of sql.exec<{ id: ArrayBuffer }>("SELECT id FROM history WHERE ref = ? AND seq BETWEEN ? AND ? ORDER BY seq DESC LIMIT ?", s.ref, s.lo, s.hi, max + 1 - n).toArray()) {
        if (onBase(row.id)) return n;
        if (++n > max) return null;
      }
    }
    return n;
  }

  /// What a pull request of `head` into `base` changes, as Git's `base...head` has it: each path
  /// the commits of `head` that `base` does not have changed, and each directory above one, with
  /// what it was where `head` left `base` (the newest commit of `head`'s line on `base`'s) and
  /// what it is at `head`'s tip. A directory set whole is said as its tree, for the asker to
  /// open; a file found in one has `within`, the tree whose entry has its mode. Refused, in
  /// words, where the two share no commit, where `head` has more than `maxCommits` commits or
  /// its commits change more than `maxPaths` paths, and where what a path was is not known.
  /// Each answer says how many commits it went over (`walked`), for the asker to count.
  pullChanges(head: string, base: string, maxCommits: number, maxPaths: number): ({ changes: PullChange[]; at: PullAt } | { why: string }) & { walked: number } {
    this.schema();
    const found = this.aheadOf(head, base, maxCommits);
    if ("why" in found) return found;
    const { ahead, left, tip } = found;
    const walked = ahead.length;
    if (!left) return { why: `\`${head}\` and \`${base}\` have no commit in common: there is nothing to compare its changes with`, walked };
    const paths = new Set<string>();
    for (const c of ahead) {
      const bytes = this.commit(new Uint8Array(c.id));
      if (!bytes) return { why: "a commit of the pull request's head is not in the repository", walked };
      if (!this.pathsOf(bytes, paths, maxPaths)) return { why: `the commits of \`${head}\` change more than ${maxPaths.toLocaleString("en-US")} paths: what they change is not worked out here`, walked };
    }
    const said = this.sides(paths, left, tip);
    return "why" in said ? { ...said, walked } : { ...said, at: tip, walked };
  }

  /// What `.gitattributes` is in each of `dirs` (`""` for the top) where the head of a pull
  /// request was when its changes were read (`at`, as `pullChanges` and `pullCommits` say it),
  /// as `pullChanges` says a side, where there is one: the rules a diff of a pull request is read
  /// by, as Git reads those of the files checked out. Refused, in words, where it is not known.
  pullAttributes(at: PullAt, dirs: string[]): { files: { dir: string; side: PullSide }[] } | { why: string } {
    this.schema();
    const files: { dir: string; side: PullSide }[] = [];
    this.held = new Map();
    this.heldLast = new Map();
    try {
      for (const dir of new Set(dirs)) {
        const path = dir === "" ? ".gitattributes" : `${dir}/.gitattributes`;
        const e = this.entryOf(at.ref, path, at.hi);
        if (e === undefined) return { why: `what \`${path}\` is is not known to this server: the history of \`${at.ref}\` before it was first pushed here is not in its index` };
        if (e && e.mode !== MODE_DIR) files.push({ dir, side: { mode: e.mode, id: hex(e.id), within: e.within ? hex(e.within) : null } });
      }
    } finally {
      this.held = null;
      this.heldLast = null;
    }
    return { files };
  }

  /// The commits of a pull request of `head` into `base`, as Git's `base..head` has them: those of
  /// `head`'s line that `base`'s does not have, oldest first, each with its id, its parent's and
  /// what Git's commit says after its tree and parents. With `maxPaths`, each with what it
  /// changes against its parent, as `pullChanges` says it, all of them changing at most
  /// `maxPaths` paths. Refused, in words, past `maxCommits` commits.
  pullCommits(
    head: string,
    base: string,
    maxCommits: number,
    maxPaths: number | null,
  ): ({ commits: { id: string; parent: string | null; rest: Uint8Array; changes: PullChange[] | null }[]; at: PullAt } | { why: string }) & { walked: number } {
    this.schema();
    const found = this.aheadOf(head, base, maxCommits);
    if ("why" in found) return found;
    const walked = found.ahead.length;
    const sql = this.ctx.storage.sql;
    const commits: { id: string; parent: string | null; rest: Uint8Array; changes: PullChange[] | null }[] = [];
    let counted = 0;
    for (const c of [...found.ahead].reverse()) {
      const bytes = this.commit(new Uint8Array(c.id));
      if (!bytes) return { why: "a commit of the pull request's head is not in the repository", walked };
      const parent = parentOf(bytes);
      let changes: PullChange[] | null = null;
      if (maxPaths !== null) {
        const paths = new Set<string>();
        if (!this.pathsOf(bytes, paths, maxPaths - counted)) return { why: `the commits of \`${head}\` change more than ${maxPaths.toLocaleString("en-US")} paths: what they change is not worked out here`, walked };
        counted += paths.size;
        // Where its parent is: the commit before it on its ref, or where the ref was started.
        let before: { ref: string; seq: number } | null = null;
        if (parent) {
          if (c.seq > 1) before = { ref: c.ref, seq: c.seq - 1 };
          else {
            const started = sql.exec<{ origin: string; seq: number }>("SELECT origin, seq FROM ref_origin WHERE ref = ?", c.ref).toArray()[0];
            before = started ? { ref: started.origin, seq: started.seq } : { ref: c.ref, seq: 0 };
          }
        }
        const said = this.sides(paths, before, { ref: c.ref, hi: c.seq });
        if ("why" in said) return { ...said, walked };
        changes = said.changes;
      }
      commits.push({ id: hex(new Uint8Array(c.id)), parent: parent ? hex(parent) : null, rest: restOf(bytes).slice(), changes });
    }
    return { commits, at: found.tip, walked };
  }

  /// The commits of `head`'s line that `base`'s does not have, newest first, where they are, and
  /// where `head` left `base` (none where the two share no commit).
  private aheadOf(
    head: string,
    base: string,
    maxCommits: number,
  ): { ahead: { ref: string; seq: number; id: ArrayBuffer }[]; left: { ref: string; seq: number } | null; tip: { ref: string; hi: number } } | { why: string; walked: number } {
    const sql = this.ctx.storage.sql;
    const heads = this.lineOf(head);
    const bases = this.lineOf(base);
    if (!heads) return { why: `there is no ref \`${head}\``, walked: 0 };
    if (!bases) return { why: `there is no ref \`${base}\``, walked: 0 };
    const onBase = (id: ArrayBuffer) => bases.some((s) => sql.exec("SELECT 1 FROM history WHERE ref = ? AND id = ? AND seq BETWEEN ? AND ? LIMIT 1", s.ref, id, s.lo, s.hi).toArray().length > 0);
    const ahead: { ref: string; seq: number; id: ArrayBuffer }[] = [];
    let left: { ref: string; seq: number } | null = null;
    found: for (const s of heads) {
      for (const row of sql.exec<{ seq: number; id: ArrayBuffer }>("SELECT seq, id FROM history WHERE ref = ? AND seq BETWEEN ? AND ? ORDER BY seq DESC LIMIT ?", s.ref, s.lo, s.hi, maxCommits + 1 - ahead.length).toArray()) {
        if (onBase(row.id)) {
          left = { ref: s.ref, seq: row.seq };
          break found;
        }
        ahead.push({ ref: s.ref, seq: row.seq, id: row.id });
        if (ahead.length > maxCommits) return { why: `\`${head}\` has more than ${maxCommits.toLocaleString("en-US")} commits \`${base}\` does not: what they change is not worked out here`, walked: ahead.length };
      }
    }
    return { ahead, left, tip: heads[0]! };
  }

  /// Each path a commit changed, and each directory above one, into `paths`: `false` past `most`.
  private pathsOf(bytes: Uint8Array, paths: Set<string>, most: number): boolean {
    for (const change of changesOf(bytes)) {
      const parts = nameText.decode(change.path).split("/");
      for (let n = 1; n <= parts.length; n++) paths.add(parts.slice(0, n).join("/"));
      if (paths.size > most) return false;
    }
    return true;
  }

  /// What each of `paths` was at `was` (nothing at all where `was` is none: a commit with no
  /// parent) and is at `is`.
  private sides(paths: Set<string>, was: { ref: string; seq: number } | null, is: { ref: string; hi: number }): { changes: PullChange[] } | { why: string } {
    const side = (e: { mode: number; id: Uint8Array; within?: Uint8Array } | null): PullSide => (e ? { mode: e.mode, id: hex(e.id), within: e.within ? hex(e.within) : null } : null);
    const changes: PullChange[] = [];
    this.held = new Map();
    this.heldLast = new Map();
    try {
      for (const path of paths) {
        const before = was ? this.entryOf(was.ref, path, was.seq) : null;
        const after = this.entryOf(is.ref, path, is.hi);
        if (before === undefined || after === undefined) return { why: `what \`${path}\` was is not known to this server: the history of \`${before === undefined ? was!.ref : is.ref}\` before it was first pushed here is not in its index` };
        changes.push({ path, old: side(before), new: side(after) });
      }
    } finally {
      this.held = null;
      this.heldLast = null;
    }
    return { changes };
  }

  /// Where a ref's line lies, newest first: the ref up to its tip, and each ref it was started on,
  /// up to where it was started.
  private lineOf(ref: string): { ref: string; lo: number; hi: number }[] | null {
    const [tip] = this.ctx.storage.sql.exec<{ seq: number }>("SELECT seq FROM refs WHERE name = ?", ref).toArray();
    return tip ? this.lineFrom(ref, tip.seq) : null;
  }

  /// Where the line lies of a ref up to position `seq`, newest first, as `lineOf`.
  private lineFrom(ref: string, seq: number): { ref: string; lo: number; hi: number }[] {
    const sql = this.ctx.storage.sql;
    const segments: { ref: string; lo: number; hi: number }[] = [];
    let at: { ref: string; seq: number } | undefined = { ref, seq };
    for (let n = 0; at && n <= STARTS_MAX + 1; n++) {
      segments.push({ ref: at.ref, lo: 1, hi: at.seq });
      const started: { origin: string; seq: number } | undefined = sql.exec<{ origin: string; seq: number }>("SELECT origin, seq FROM ref_origin WHERE ref = ?", at.ref).toArray()[0];
      at = started ? { ref: started.origin, seq: started.seq } : undefined;
    }
    return segments;
  }

  /// The labels ever put on an issue or a pull request of a ref under the rule `comm`, by name.
  commLabels(ref: string): string[] | null {
    this.schema();
    if (this.rule(ref) !== COMM) return null;
    return this.ctx.storage.sql.exec<{ name: string }>("SELECT name FROM comm_labels WHERE ref = ? ORDER BY name", ref).toArray().map((r) => r.name);
  }

  /// The label a key has here, if it has one.
  labelFor(hash: string): string | null {
    this.schema();
    return this.ctx.storage.sql.exec<{ label: string }>("SELECT label FROM keys WHERE hash = ?", hash).toArray()[0]?.label ?? null;
  }

  /// On the object that holds every repository's grants (`KEY_INDEX`): the repositories a key is
  /// granted in, at most `max` of them.
  reposOf(hash: string, max: number): string[] {
    const sql = this.ctx.storage.sql;
    sql.exec("CREATE TABLE IF NOT EXISTS claims (hash TEXT NOT NULL, repo TEXT NOT NULL, may TEXT NOT NULL, PRIMARY KEY (hash, repo, may)) WITHOUT ROWID");
    return sql.exec<{ repo: string }>("SELECT DISTINCT repo FROM claims WHERE hash = ? ORDER BY repo LIMIT ?", hash, max).toArray().map((r) => r.repo);
  }

  /// On the object that holds every repository's grants (`KEY_INDEX`): whether a key is granted
  /// anything anywhere, asked before the body of a request that names its repository inside it is
  /// read (`/api/graphql`).
  known(hash: string): boolean {
    const sql = this.ctx.storage.sql;
    sql.exec("CREATE TABLE IF NOT EXISTS claims (hash TEXT NOT NULL, repo TEXT NOT NULL, may TEXT NOT NULL, PRIMARY KEY (hash, repo, may)) WITHOUT ROWID");
    return sql.exec("SELECT 1 FROM claims WHERE hash = ? LIMIT 1", hash).toArray().length > 0;
  }

  /// Put a ref under a rule, or take it from under one (`null`). A ref with no commit is not put
  /// under one: nothing could start it then, neither a push nor a pin (fifty-fifth round).
  setRule(ref: string, rule: string | null): boolean {
    if (rule === COMM) return this.commRule(ref) === null;
    this.schema();
    const sql = this.ctx.storage.sql;
    return this.ctx.storage.transactionSync(() => {
      if (rule === null) {
        sql.exec("DELETE FROM ref_rules WHERE ref = ?", ref);
        return true;
      }
      if (sql.exec("SELECT 1 FROM refs WHERE name = ?", ref).toArray().length === 0) return false;
      sql.exec("INSERT OR REPLACE INTO ref_rules (ref, rule) VALUES (?, ?)", ref, rule);
      return true;
    });
  }

  /// Approve a check policy, by its id; or take the approval back, which leaves every candidate
  /// pinned under it stale.
  approve(policy: string): void {
    this.schema();
    this.ctx.storage.sql.exec("INSERT OR IGNORE INTO policies (id, made) VALUES (?, ?)", policy, Date.now());
  }
  /// Stale is for good: the policy approved again is approved for candidates pinned from then on
  /// (fiftieth round: a pass recorded while it was retired promoted a candidate once it was back).
  retire(policy: string): boolean {
    this.schema();
    return this.ctx.storage.transactionSync(() => {
      const sql = this.ctx.storage.sql;
      sql.exec("INSERT OR IGNORE INTO stale (candidate) SELECT id FROM candidates WHERE policy = ? AND id NOT IN (SELECT candidate FROM promotions)", policy);
      return sql.exec("DELETE FROM policies WHERE id = ?", policy).rowsWritten > 0;
    });
  }

  /// Why a candidate pinned under `policy` can no longer be checked or promoted, if it cannot.
  private staleness(id: number, policy: string): string | null {
    const sql = this.ctx.storage.sql;
    if (sql.exec("SELECT 1 FROM stale WHERE candidate = ?", id).toArray().length > 0) return `the policy ${policy} was retired after the candidate was pinned: the candidate is stale. Pin it again`;
    if (sql.exec("SELECT 1 FROM policies WHERE id = ?", policy).toArray().length === 0) return `the policy ${policy} is no longer approved: the candidate is stale`;
    return null;
  }

  /// Who a key is, by the label it was granted under; the server's own key is `server`.
  private labelOf(asker: string | null): string {
    if (asker === null) return "server";
    return this.ctx.storage.sql.exec<{ label: string }>("SELECT label FROM keys WHERE hash = ?", asker).toArray()[0]?.label ?? "?";
  }

  // --- The mirror to Artifacts (`src/mirror.ts`) ------------------------------------------------

  /// Where the mirror pushes, and the token it pushes with: in memory alone.
  private mirrorHeld: { target: Held } = { target: null };

  /// The mirror's tables, and its alarm: set once the write that asks for it is done, as a push
  /// marks its ref due inside the transaction that lands it, for the soonest of what is waited for.
  /// An alarm set for a write that was rolled back finds nothing due, and does nothing.
  private mirrorStore(): MirrorStorage {
    const sql = this.ctx.storage.sql as unknown as Sql;
    return {
      sql,
      wake: () =>
        queueMicrotask(() => {
          const at = nextWake(sql);
          if (at !== null) void this.ctx.storage.setAlarm(at);
        }),
    };
  }

  private get artifacts(): ArtifactsLike | undefined {
    return (this.env as { ARTIFACTS?: ArtifactsLike }).ARTIFACTS;
  }

  /// A read token of the mirror's Artifacts repository for the key of `hash`, or for the server's
  /// own key (null).
  mirrorToken(hash: string | null): ReturnType<typeof mirrorToken> {
    this.schema();
    return mirrorToken(this.mirrorStore(), this.artifacts, hash);
  }

  /// The tokens of keys taken back or replaced, and of a mirror taken back or set elsewhere,
  /// revoked: how many Artifacts did not confirm.
  mirrorRevokeStale(label?: string): Promise<number> {
    this.schema();
    return mirrorRevokeStale(this.mirrorStore(), this.artifacts, { label });
  }

  /// The repository mirrored to the Artifacts repository `name`: each of its refs due.
  mirrorSet(name: string): void {
    this.schema();
    const refs = this.ctx.storage.sql.exec<{ name: string }>("SELECT name FROM refs ORDER BY name").toArray().map((r) => r.name);
    mirrorSet(this.mirrorStore(), name, refs);
    this.mirrorHeld.target = null;
  }

  mirrorUnset(): boolean {
    this.schema();
    this.mirrorHeld.target = null;
    return mirrorUnset(this.mirrorStore());
  }

  mirrorState(): ReturnType<typeof mirrorState> {
    this.schema();
    return mirrorState(this.ctx.storage.sql as unknown as Sql);
  }

  /// What following `ref` needs of its mirror (`src/follow.ts`).
  mirrorFollowing(ref: string): ReturnType<typeof mirrorFollowing> {
    this.schema();
    return mirrorFollowing(this.ctx.storage.sql as unknown as Sql, ref);
  }

  /// A Git writer's commits taken in: Artifacts has `ref` at `now`, where it had it at `was`.
  mirrorFollowed(ref: string, to: string, was: string, now: string): boolean {
    this.schema();
    return mirrorFollowed(this.mirrorStore(), ref, to, was, now);
  }

  mirrorResume(ref: string, to: string, found: string | null): ReturnType<typeof mirrorResume> {
    this.schema();
    return mirrorResume(this.mirrorStore(), ref, to, found);
  }

  /// The alarm: revokes to try again, and the mirror's run once its time has come. Set for the
  /// soonest of them, it goes off for one before the other's time, which then waits.
  async alarm(): Promise<void> {
    this.schema();
    const store = this.mirrorStore();
    await mirrorRevokeStale(store, this.artifacts, { due: true });
    if (mirrorDue(store.sql)) {
      const reading = readingOf(this.env, this as unknown as DurableObjectStub<Repo>);
      await mirrorRun(store, reading, this.artifacts, this.mirrorHeld, (body) => void this.event("mirror", body));
    }
    store.wake();
  }

  /// An event, numbered in the order the repository took it: what a worker reads from its cursor.
  private event(kind: string, body: Record<string, unknown>): number {
    const sql = this.ctx.storage.sql;
    sql.exec("INSERT INTO events (kind, at, body) VALUES (?, ?, ?)", kind, Date.now(), JSON.stringify(body));
    return sql.exec<{ seq: number }>("SELECT last_insert_rowid() AS seq").toArray()[0]!.seq;
  }

  /// Where a commit is on a ref's history, if it is there.
  private seqOn(ref: string, id: Uint8Array): number | null {
    return this.ctx.storage.sql.exec<{ seq: number }>("SELECT seq FROM history WHERE ref = ? AND id = ?", ref, id).toArray()[0]?.seq ?? null;
  }

  /// Pin `commit` of `source` as a candidate for `ref`: the exact commit, the tip `ref` is expected
  /// to be at when it is promoted, and the check policy it is to pass under. A later push to
  /// `source` is not this candidate; it is a later one's to pin. Pinned for pull request `pr` of
  /// `comm`, open, from its head and for its base, its promotion merges it.
  pin(asker: string | null, ref: string, source: string, commit: string, expect: string, policy: string, pr: number | null = null): Answer {
    this.schema();
    return this.ctx.storage.transactionSync(() => {
      this.hold(asker, "supervise");
      const sql = this.ctx.storage.sql;
      if (ref === source) return refusal(400, "a candidate comes from another ref than the one it is promoted to");
      if (this.rule(ref) === COMM) return refusal(409, `\`${ref}\` is under the rule \`comm\`: only pushes of new files of issues and pull requests move it`);
      if (sql.exec("SELECT 1 FROM policies WHERE id = ?", policy).toArray().length === 0) return refusal(409, `the check policy ${policy} is not approved here`);
      if (pr !== null) {
        const wrong = this.unmergeable(pr, source, ref);
        if (wrong) return wrong;
      }
      const at = sql.exec<{ tip: ArrayBuffer }>("SELECT tip FROM refs WHERE name = ?", ref).toArray()[0];
      if (!at) return refusal(409, this.unstarted(ref));
      if (hex(new Uint8Array(at.tip)) !== expect) return refusal(409, `\`${ref}\` is at ${hex(new Uint8Array(at.tip))}, not at the ${expect} expected`);
      // A source nobody started is not found, as `log` and `since` say (sixty-ninth round: 409).
      if (sql.exec("SELECT 1 FROM refs WHERE name = ?", source).toArray().length === 0) return refusal(404, `there is no ref \`${source}\` here to pin a candidate from`);
      const to = this.seqOn(source, unhexId(commit));
      if (to === null) return refusal(409, `${commit} is not on \`${source}\``);
      const from = this.seqOn(source, unhexId(expect));
      if (from === null || from >= to) return refusal(409, `${commit} is not ahead of \`${ref}\` on \`${source}\`: \`${ref}\`'s tip is not below it there`);
      // A promotion is one step of the repository, as a push is, and takes no more than one.
      if (to - from > PUSH_COMMITS_MAX) return refusal(413, farther(ref, to - from));
      const by = this.labelOf(asker);
      // Asked again as it was, by the same supervisor, it is answered as it was: the candidate it
      // made, while that one stands (not stale, not promoted), and no second event (sixty-fourth
      // round: a pin sent twice made two candidates, and checkers checked one commit twice).
      const was = sql
        .exec<{ id: number }>(
          "SELECT id FROM candidates WHERE ref = ? AND source = ? AND commit_id = ? AND expect = ? AND policy = ? AND by = ? AND pr IS ? AND id NOT IN (SELECT candidate FROM stale) AND id NOT IN (SELECT candidate FROM promotions) ORDER BY id DESC LIMIT 1",
          ref,
          source,
          commit,
          expect,
          policy,
          by,
          pr,
        )
        .toArray()[0];
      if (was) return { status: 200, body: { candidate: was.id, ref, source, commit, expect, policy, by, pr, again: true } };
      sql.exec("INSERT INTO candidates (ref, source, commit_id, expect, policy, by, at, pr) VALUES (?, ?, ?, ?, ?, ?, ?, ?)", ref, source, commit, expect, policy, by, Date.now(), pr);
      const candidate = sql.exec<{ id: number }>("SELECT last_insert_rowid() AS id").toArray()[0]!.id;
      const pinned = { candidate, ref, source, commit, expect, policy, by, pr };
      const seq = this.event("pinned", pinned);
      return { status: 200, body: { ...pinned, event: seq } };
    });
  }

  /// Why pull request `pr` of `comm` is not one a candidate from `source` for `ref` merges, or
  /// `null`: it is one, open, with that head and that base.
  private unmergeable(pr: number, source: string, ref: string): Answer | null {
    const [row] = this.ctx.storage.sql.exec<{ item: string }>("SELECT item FROM comm_items WHERE ref = ? AND number = ?", COMM_REF, pr).toArray();
    if (!row || this.rule(COMM_REF) !== COMM) return refusal(404, `there is no pull request #${pr} here`);
    const item = JSON.parse(row.item) as CommItem;
    if (item.kind !== "pull") return refusal(409, `#${pr} is an issue: a candidate merges a pull request`);
    if (item.state !== "open") return refusal(409, `#${pr} is ${item.state}: a candidate merges a pull request that is open`);
    if (item.head !== source || item.base !== ref) return refusal(409, `#${pr} is \`${item.head}\` into \`${item.base}\`, and this candidate is \`${source}\` for \`${ref}\``);
    // Merged says the head was checked into the base: of a base that any key that writes may move,
    // it would not be so (the rule taken off since the pin included).
    if (this.rule(ref) !== PROMOTED) return refusal(409, `\`${ref}\` is not under the rule \`${PROMOTED}\`: a pull request is merged onto a ref only promotion moves`);
    return null;
  }

  /// The file of the `merge` that promoting this candidate lands on `comm`, where it was pinned for
  /// a pull request and is not promoted yet: what the Worker writes before it asks for the promotion.
  mergeFileOf(id: number): Uint8Array | null {
    this.schema();
    const sql = this.ctx.storage.sql;
    const [c] = sql.exec<{ ref: string; commit_id: string; pr: number | null }>("SELECT ref, commit_id, pr FROM candidates WHERE id = ?", id).toArray();
    if (!c || c.pr === null || sql.exec("SELECT 1 FROM promotions WHERE candidate = ?", id).toArray().length > 0) return null;
    return mergeFile(id, c.commit_id, c.ref);
  }

  /// The newest candidate pinned for a pull request and not promoted: the one merging it promotes.
  candidateFor(pr: number): { candidate: number; commit: string } | null {
    this.schema();
    const [c] = this.ctx.storage.sql
      .exec<{ id: number; commit_id: string }>("SELECT id, commit_id FROM candidates WHERE pr = ? AND id NOT IN (SELECT candidate FROM promotions) ORDER BY id DESC LIMIT 1", pr)
      .toArray();
    return c ? { candidate: c.id, commit: c.commit_id } : null;
  }

  /// A candidate as it was pinned, the checks recorded on it, and its promotion if it had one.
  candidate(id: number): Answer {
    this.schema();
    const sql = this.ctx.storage.sql;
    const c = sql.exec("SELECT id, ref, source, commit_id, expect, policy, by, at, pr FROM candidates WHERE id = ?", id).toArray()[0];
    if (!c) return refusal(404, "no such candidate");
    // The newest checks, in the order they were recorded, and how many there are: what one answer
    // carries is bounded however many attempts a checker records (sixty-sixth round).
    const checks = sql
      .exec("SELECT attempt, policy, outcome, checker, at FROM (SELECT rowid AS r, * FROM checks WHERE candidate = ? ORDER BY rowid DESC LIMIT ?) ORDER BY r", id, CHECKS_SHOWN)
      .toArray();
    const checked = sql.exec<{ n: number }>("SELECT count(*) AS n FROM checks WHERE candidate = ?", id).toArray()[0]!.n;
    const promoted = sql.exec<{ receipt: string }>("SELECT receipt FROM promotions WHERE candidate = ?", id).toArray()[0];
    const { commit_id, ...rest } = c as Record<string, unknown>;
    return { status: 200, body: { ...rest, commit: commit_id, checks, checked, promoted: promoted ? JSON.parse(promoted.receipt) : null } };
  }

  /// How one attempt to check a candidate went. Under the policy the candidate was pinned with, or
  /// not at all; an attempt is recorded once, and recorded again only as it was.
  check(asker: string | null, id: number, attempt: string, policy: string, outcome: "pass" | "fail"): Answer {
    this.schema();
    return this.ctx.storage.transactionSync(() => {
      this.hold(asker, "check");
      const sql = this.ctx.storage.sql;
      const c = sql.exec<{ policy: string }>("SELECT policy FROM candidates WHERE id = ?", id).toArray()[0];
      if (!c) return refusal(404, "no such candidate");
      if (c.policy !== policy) return refusal(409, `the candidate is to be checked under the policy ${c.policy}, not ${policy}`);
      // Asked again as it was recorded, it is answered as it was, whatever the policy's state is
      // now (fifty-sixth round: "stale" while the policy was retired, 200 once it was approved).
      const was = sql.exec<{ outcome: string }>("SELECT outcome FROM checks WHERE candidate = ? AND attempt = ?", id, attempt).toArray()[0];
      if (was) {
        if (was.outcome !== outcome) return refusal(409, `the attempt ${attempt} is recorded already, as ${was.outcome}`);
        return { status: 200, body: { candidate: id, attempt, policy, outcome, again: true } };
      }
      const stale = this.staleness(id, c.policy);
      if (stale) return refusal(409, stale);
      // A promoted candidate's commit is on the ref: a check of it now would be recorded on a
      // promotion that cannot be taken back (fifty-third round: one promoted before its policy was
      // retired took new checks once the policy was approved again).
      if (sql.exec("SELECT 1 FROM promotions WHERE candidate = ?", id).toArray().length > 0) return refusal(409, `candidate ${id} was promoted: no check is recorded on it after that`);
      const checker = this.labelOf(asker);
      sql.exec("INSERT INTO checks (candidate, attempt, policy, outcome, checker, key, at) VALUES (?, ?, ?, ?, ?, ?, ?)", id, attempt, policy, outcome, checker, asker, Date.now());
      const recorded = { candidate: id, attempt, policy, outcome, checker };
      const seq = this.event("checked", recorded);
      return { status: 200, body: { ...recorded, event: seq } };
    });
  }

  /// Advance the candidate's ref to the candidate's exact commit, in one step: the last check
  /// recorded on it passed, under its policy, by a checker that still may check; the policy is
  /// still approved; the ref is at the tip it was pinned expecting; and the commits from there to
  /// the candidate are a line, each on the one before. A candidate promoted before is answered
  /// with the receipt it had.
  /// `staged` is the content of the candidate's `merge` as the Worker wrote it to the bucket first,
  /// or `null` where it found none to write.
  promote(asker: string | null, id: number, staged: string | null = null): Answer {
    this.schema();
    return this.ctx.storage.transactionSync(() => {
      this.hold(asker, "supervise");
      const sql = this.ctx.storage.sql;
      const c = sql
        .exec<{ ref: string; source: string; commit_id: string; expect: string; policy: string; pr: number | null }>("SELECT ref, source, commit_id, expect, policy, pr FROM candidates WHERE id = ?", id)
        .toArray()[0];
      if (!c) return refusal(404, "no such candidate");
      const done = sql.exec<{ receipt: string }>("SELECT receipt FROM promotions WHERE candidate = ?", id).toArray()[0];
      if (done) return { status: 200, body: JSON.parse(done.receipt) as Record<string, unknown> };
      // Pinned for a pull request between the Worker's look and now: its `merge` was not written,
      // and nothing names a content before it is kept.
      if (c.pr !== null && staged !== hex(blobId(mergeFile(id, c.commit_id, c.ref)))) {
        return refusal(409, "the `merge` of this candidate was not written before it was to be promoted: ask again");
      }
      const stale = this.staleness(id, c.policy);
      if (stale) return refusal(409, stale);
      const last = sql.exec<{ outcome: string; policy: string; key: string | null; attempt: string }>("SELECT outcome, policy, key, attempt FROM checks WHERE candidate = ? ORDER BY rowid DESC LIMIT 1", id).toArray()[0];
      if (!last) return refusal(409, "no check is recorded on the candidate: it stays where it is until one passes");
      if (last.outcome !== "pass") return refusal(409, `the last check recorded on the candidate (${last.attempt}) did not pass`);
      if (last.policy !== c.policy) return refusal(409, "the last check recorded on the candidate was under another policy");
      if (last.key !== null && !enough(this.may(last.key), "check")) return refusal(409, "the key that recorded the passing check may no longer check: check it again");
      const at = sql.exec<{ tip: ArrayBuffer; seq: number }>("SELECT tip, seq FROM refs WHERE name = ?", c.ref).toArray()[0];
      if (!at || hex(new Uint8Array(at.tip)) !== c.expect) return refusal(409, `\`${c.ref}\` is no longer at ${c.expect}: pin a candidate on where it is now`);
      const from = this.seqOn(c.source, unhexId(c.expect));
      const to = this.seqOn(c.source, unhexId(c.commit_id));
      if (from === null || to === null || from >= to) return refusal(409, `the candidate is not ahead of \`${c.ref}\` on \`${c.source}\``);
      // No more than a push takes (fifty-sixth round: a promotion of 65,536 commits held every
      // request for 42 s), counted before a commit is decoded.
      if (to - from > PUSH_COMMITS_MAX) return refusal(413, farther(c.ref, to - from));
      // Its pull request still open, as it was pinned: closed since, nothing moves.
      if (c.pr !== null) {
        const wrong = this.unmergeable(c.pr, c.source, c.ref);
        if (wrong) return wrong;
      }
      const ids = sql.exec<{ id: ArrayBuffer }>("SELECT id FROM history WHERE ref = ? AND seq > ? AND seq <= ? ORDER BY seq", c.source, from, to).toArray();
      const chain: Uint8Array[] = [];
      const changes: Commit["changes"][] = [];
      let previous: Uint8Array = unhexId(c.expect);
      let [paths, parts] = [0, 0];
      for (const row of ids) {
        const bytes = this.commit(new Uint8Array(row.id));
        if (!bytes) return refusal(409, "a commit between the tip and the candidate is not here");
        parts += partsOf(bytes);
        if (parts > PUSH_PARTS_MAX) return refusal(413, farther(c.ref, ids.length, `${PUSH_PARTS_MAX.toLocaleString("en-US")} parts of paths`));
        const decoded = decode(bytes);
        if (!decoded.parents[0] || hex(decoded.parents[0]) !== hex(previous)) return refusal(409, "the commits up to the candidate are not a line from the tip: it is not a fast-forward");
        paths += decoded.changes.length;
        if (paths > PUSH_PATHS_MAX) return refusal(413, farther(c.ref, ids.length, `${PUSH_PATHS_MAX.toLocaleString("en-US")} paths`));
        chain.push(bytes);
        changes.push(decoded.changes);
        previous = idOf(bytes);
      }
      // Each merge's side commits go with it, as the source holds them.
      const sidesAt = ids.map((row) =>
        sql
          .exec<{ id: ArrayBuffer }>("SELECT id FROM sides WHERE ref = ? AND merge = ? ORDER BY n", c.source, row.id)
          .toArray()
          .map((side) => ({ id: new Uint8Array(side.id), bytes: this.commit(new Uint8Array(side.id))! })),
      );
      const landed = this.accept(c.ref, at, unhexId(c.expect), null, chain.length, (i) => chain[i]!, (i) => changes[i]!, null, "updated", 0, previous, () => [], null, (i) => sidesAt[i]!);
      if (landed.status !== "updated" || landed.commit !== c.commit_id) throw new Error("a promotion landed on another commit than the candidate's");
      const merged = c.pr === null ? null : this.landMerge(id, c.pr, c.commit_id, c.ref);
      const receipt = { candidate: id, ref: c.ref, from: c.expect, to: c.commit_id, seq: landed.seq, by: this.labelOf(asker), policy: c.policy, pr: c.pr, merged };
      const seq = this.event("promoted", receipt);
      const answer = { ...receipt, event: seq };
      sql.exec("INSERT INTO promotions (candidate, receipt) VALUES (?, ?)", id, JSON.stringify(answer));
      return { status: 200, body: answer };
    });
  }

  /// The `merge` of pull request `pr` landed on `comm`, by the server, in the step of the promotion
  /// that moved its base to `commit`: one commit on the tip `comm` has, adding one file, whose
  /// content the Worker wrote before it asked (`mergeFileOf`), folded as a push's files are.
  private landMerge(candidate: number, pr: number, commit: string, base: string): { ref: string; commit: string; path: string } {
    const sql = this.ctx.storage.sql;
    const at = sql.exec<{ tip: ArrayBuffer; seq: number }>("SELECT tip, seq FROM refs WHERE name = ?", COMM_REF).toArray()[0];
    const [row] = sql.exec<{ dir: string }>("SELECT dir FROM comm_items WHERE ref = ? AND number = ?", COMM_REF, pr).toArray();
    if (!at || !row) throw new Error(`the pull request #${pr} merged is not on \`${COMM_REF}\``);
    const bytes = mergeFile(candidate, commit, base);
    const now = Date.now();
    const path = `${row.dir}/${ulidOf(now, crypto.getRandomValues(new Uint8Array(10)))}.md`;
    // Read as every file of `comm` is: what the server writes, it can read.
    const file = commFile(path, bytes, true);
    if (typeof file === "string") throw new Error(file);
    const content = blobId(bytes);
    sql.exec("INSERT OR IGNORE INTO placed (id, pack, at, length) VALUES (?, NULL, 0, ?)", content, bytes.length);
    const seconds = Math.floor(now / 1000);
    const rest = new TextEncoder().encode(`author nv <nv@comm.invalid> ${seconds} +0000\ncommitter nv <nv@comm.invalid> ${seconds} +0000\n\nmerge #${pr}\n`);
    const tip = new Uint8Array(at.tip);
    const changes: Commit["changes"] = [{ path: new TextEncoder().encode(path), entry: { mode: 0o100644, id: content } }];
    const made = encode({ parents: [tip], rest, changes });
    const landed = this.accept(COMM_REF, at, tip, null, 1, () => made, () => changes, null, "updated", 0, idOf(made), () => [], {
      submitted: () => made,
      asker: null,
      comm: { [path]: file },
    });
    if (landed.status !== "updated") throw new Error("the merge did not land on `comm`");
    return { ref: COMM_REF, commit: landed.commit, path };
  }

  /// Something a supervisor says to a worker (by its key's label), about a candidate or not: what
  /// to repair, as an event the worker reads from its cursor.
  say(asker: string | null, to: string, candidate: number | null, text: string): Answer {
    this.schema();
    return this.ctx.storage.transactionSync(() => {
      this.hold(asker, "supervise");
      if (candidate !== null && this.ctx.storage.sql.exec("SELECT 1 FROM candidates WHERE id = ?", candidate).toArray().length === 0) return refusal(404, "no such candidate");
      const said = { to, candidate, text, by: this.labelOf(asker) };
      return { status: 200, body: { ...said, event: this.event("said", said) } };
    });
  }

  /// The events after `after`, in order, at most a page of them.
  events(after: number, limit = EVENTS_PAGE): { seq: number; kind: string; at: number }[] {
    this.schema();
    return this.ctx.storage.sql
      .exec<{ seq: number; kind: string; at: number; body: string }>("SELECT seq, kind, at, body FROM events WHERE seq > ? ORDER BY seq LIMIT ?", after, limit)
      .toArray()
      .map(({ body, ...row }) => ({ ...(JSON.parse(body) as Record<string, unknown>), ...row }));
  }

  /// Where a commit came from: the id it was sent with and the id it landed as, whichever is
  /// asked, and the commit as it was sent where a signature was dropped from it. `null` for a
  /// commit that landed as it was sent, or that this repository was never sent.
  provenance(id: Uint8Array): Record<string, unknown> | null {
    this.schema();
    type Row = { landed: ArrayBuffer; submitted: ArrayBuffer; ref: string; seq: number; by: string; at: number; signed: ArrayBuffer | null };
    const sql = this.ctx.storage.sql;
    const columns = "landed, submitted, ref, seq, by, at, signed";
    // Where it landed, if that is what is asked; else the first of its landings, the same every
    // time; and beside it every landing of what was sent (fifty-sixth round: a commit sent to two
    // refs was known by its id as one of them, whichever).
    const [asLanded] = sql.exec<Row>(`SELECT ${columns} FROM provenance WHERE landed = ?`, id).toArray();
    const submitted = asLanded ? asLanded.submitted : id;
    const all = sql.exec<Row>(`SELECT ${columns} FROM provenance WHERE submitted = ? ORDER BY at, ref, seq LIMIT ?`, submitted, LANDINGS_SHOWN).toArray();
    const row = asLanded ?? all[0];
    if (!row) return null;
    const count = (of: ArrayBuffer | Uint8Array) => sql.exec<{ n: number }>("SELECT count(*) AS n FROM provenance WHERE submitted = ?", of).toArray()[0]?.n ?? 0;
    const next = asLanded ? sql.exec<Row>(`SELECT ${columns} FROM provenance WHERE submitted = ? ORDER BY at, ref, seq LIMIT ?`, id, LANDINGS_SHOWN).toArray() : [];
    return {
      submitted: hex(new Uint8Array(row.submitted)),
      landed: hex(new Uint8Array(row.landed)),
      ref: row.ref,
      seq: row.seq,
      by: row.by,
      at: row.at,
      signed: row.signed !== null,
      ...(row.signed !== null ? { commit: hex(new Uint8Array(row.signed)) } : {}),
      landings: all.map((l) => ({ landed: hex(new Uint8Array(l.landed)), ref: l.ref, seq: l.seq, by: l.by, at: l.at })),
      landingsCount: all.length < LANDINGS_SHOWN ? all.length : count(submitted),
      // A landing that was itself sent on, by a writer that had synced it, and landed as yet
      // another: where it went next (sixty-fourth round: asked of it, only how it came was said).
      sentCount: next.length < LANDINGS_SHOWN ? next.length : count(id),
      sent: next.map((l) => ({
        landed: hex(new Uint8Array(l.landed)),
        ref: l.ref,
        seq: l.seq,
        by: l.by,
        at: l.at,
      })),
    };
  }


  /// Declarations on a ref whose holders have been idle past their time are let go, each with an
  /// event: what lapses is said where a worker reads, as a release is.
  private lapse(ref: string, now: number): void {
    const sql = this.ctx.storage.sql;
    const gone = sql.exec<{ by: string; path: string }>("SELECT by, path FROM scopes WHERE ref = ? AND active + ttl * 1000 < ? ORDER BY by, path", ref, now).toArray();
    if (gone.length === 0) return;
    sql.exec("DELETE FROM scopes WHERE ref = ? AND active + ttl * 1000 < ?", ref, now);
    const byLabel = new Map<string, string[]>();
    for (const { by, path } of gone) byLabel.set(by, [...(byLabel.get(by) ?? []), path]);
    for (const [by, paths] of byLabel) this.event("lapsed", { ref, by, paths });
  }

  /// A label's declarations, on any ref, whose time is past are let go, each ref's with an event,
  /// as `lapse` lets go of a ref's: one on a ref nobody touches still lapses when its holder
  /// declares again.
  private lapseOf(by: string, now: number): void {
    const sql = this.ctx.storage.sql;
    const gone = sql.exec<{ ref: string; path: string }>("SELECT ref, path FROM scopes WHERE by = ? AND active + ttl * 1000 < ? ORDER BY ref, path", by, now).toArray();
    if (gone.length === 0) return;
    sql.exec("DELETE FROM scopes WHERE by = ? AND active + ttl * 1000 < ?", by, now);
    const byRef = new Map<string, string[]>();
    for (const { ref, path } of gone) byRef.set(ref, [...(byRef.get(ref) ?? []), path]);
    for (const [ref, paths] of byRef) this.event("lapsed", { ref, by, paths });
  }

  /// The live declarations of other labels than `by` that hold any of `paths`, folded as a file
  /// system that does not tell case apart takes them.
  private heldAgainst(ref: string, by: string, paths: string[], now: number): { path: string; by: string; held: string; until: number }[] {
    const rows = this.ctx.storage.sql
      .exec<{ by: string; path: string; ttl: number; active: number }>("SELECT by, path, ttl, active FROM scopes WHERE ref = ? AND by != ? AND active + ttl * 1000 >= ? ORDER BY by, path", ref, by, now)
      .toArray();
    if (rows.length === 0) return [];
    // Each declared path by its folded spelling, and each directory above one: a path is then
    // asked about itself and the directories on its way, and costs its own depth, not how much is
    // declared (fifty-fifth round: every path pushed was compared with every path declared, and
    // 15,360 declared made a push of 100,000 paths take 38 s, the server held all along).
    type Held = (typeof rows)[number];
    const exact = new Map<string, Held[]>();
    const above = new Map<string, Held[]>();
    const add = (map: Map<string, Held[]>, key: string, h: Held) => {
      const list = map.get(key);
      if (list) list.push(h);
      else map.set(key, [h]);
    };
    for (const h of rows) {
      const fold = folded(h.path);
      add(exact, fold, h);
      for (let i = fold.indexOf("/"); i >= 0; i = fold.indexOf("/", i + 1)) add(above, fold.slice(0, i), h);
    }
    const out: { path: string; by: string; held: string; until: number }[] = [];
    const said = (path: string, list: Held[] | undefined) => {
      for (const h of list ?? []) out.push({ path, by: h.by, held: h.path, until: h.active + h.ttl * 1000 });
    };
    for (const path of paths) {
      const fold = folded(path);
      said(path, exact.get(fold));
      said(path, above.get(fold));
      for (let i = fold.indexOf("/"); i >= 0; i = fold.indexOf("/", i + 1)) said(path, exact.get(fold.slice(0, i)));
    }
    return out;
  }

  /// After a push by `by`: what it changed that another's declaration holds, and its own
  /// declaration on the ref kept, as its holder is at work.
  private scopedBy(ref: string, by: string, paths: string[]): Scoped[] {
    const now = Date.now();
    this.lapse(ref, now);
    this.ctx.storage.sql.exec("UPDATE scopes SET active = ? WHERE ref = ? AND by = ?", now, ref, by);
    return this.heldAgainst(ref, by, [...new Set(paths)], now).map(({ path, by, held }) => ({ path, by, held }));
  }

  /// Declare the paths the bearer of a key works on in a ref, in place of what it declared there
  /// before: refused while another key's declaration holds one of them, or a directory above or
  /// below one. It holds for `ttl` seconds after its holder last declared or pushed to the ref.
  scope(asker: string | null, ref: string, paths: string[], ttl: number): Answer {
    this.schema();
    const sql = this.ctx.storage.sql;
    return this.ctx.storage.transactionSync(() => {
      this.hold(asker, "write");
      const by = this.labelOf(asker);
      // On a ref a push could be to: one beside another as Git cannot hold them is none, and a
      // declaration there holds nothing anyone pushes (fifty-fifth round: `MAIN` beside `main`).
      if (sql.exec("SELECT 1 FROM refs WHERE name = ?", ref).toArray().length === 0) {
        for (const { name: other } of sql.exec<{ name: string }>("SELECT name FROM refs").toArray()) {
          const why = refBeside(ref, other);
          if (why) return { status: 400, body: { error: why } };
        }
      }
      const now = Date.now();
      this.lapse(ref, now);
      this.lapseOf(by, now);
      const [{ n: elsewhere }] = sql.exec<{ n: number }>("SELECT COUNT(DISTINCT ref) AS n FROM scopes WHERE by = ? AND ref != ?", by, ref).toArray() as [{ n: number }];
      if (elsewhere >= SCOPE_REFS) {
        return { status: 409, body: { error: `${by} holds declarations on ${elsewhere} refs, and a label holds them on at most ${SCOPE_REFS} refs at once: nothing was declared; release one first` } };
      }
      const held = this.heldAgainst(ref, by, paths, now);
      if (held.length > 0) {
        const first = held[0]!;
        return {
          status: 409,
          body: { error: `\`${first.held}\` is declared by ${first.by} until ${new Date(first.until).toISOString()}: nothing was declared`, held },
        };
      }
      sql.exec("DELETE FROM scopes WHERE ref = ? AND by = ?", ref, by);
      for (const path of paths) sql.exec("INSERT INTO scopes (ref, by, path, ttl, active) VALUES (?, ?, ?, ?, ?)", ref, by, path, ttl, now);
      const declared = { ref, by, paths, ttl, until: now + ttl * 1000 };
      return { status: 200, body: { ...declared, event: this.event("scoped", declared) } };
    });
  }

  /// Let go of what the bearer of a key declared in a ref.
  release(asker: string | null, ref: string): void {
    this.schema();
    const sql = this.ctx.storage.sql;
    this.ctx.storage.transactionSync(() => {
      this.hold(asker, "write");
      const by = this.labelOf(asker);
      const now = Date.now();
      this.lapse(ref, now);
      const paths = sql.exec<{ path: string }>("SELECT path FROM scopes WHERE ref = ? AND by = ? ORDER BY path", ref, by).toArray().map((r) => r.path);
      if (paths.length === 0) return;
      sql.exec("DELETE FROM scopes WHERE ref = ? AND by = ?", ref, by);
      this.event("released", { ref, by, paths });
    });
  }

  /// The declarations that hold on a ref now. Read, not written: one that lapsed and was not yet
  /// let go is left out, and let go by the next write.
  scopes(ref: string): { by: string; path: string; until: number }[] {
    this.schema();
    return this.ctx.storage.sql
      .exec<{ by: string; path: string; ttl: number; active: number }>("SELECT by, path, ttl, active FROM scopes WHERE ref = ? AND active + ttl * 1000 >= ? ORDER BY by, path", ref, Date.now())
      .toArray()
      .map((r) => ({ by: r.by, path: r.path, until: r.active + r.ttl * 1000 }));
  }

  divergent(ref: string): { id: string; onto: string; paths: string[]; clashes: number }[] {
    this.schema();
    const rows = this.ctx.storage.sql.exec<{ id: ArrayBuffer; onto: ArrayBuffer; paths: string }>("SELECT id, onto, paths FROM divergent WHERE ref = ? ORDER BY rowid", ref);
    return rows.toArray().map((r) => {
      const kept = JSON.parse(r.paths) as string[] | { paths: string[]; clashes: number };
      const [paths, clashes] = Array.isArray(kept) ? [kept, kept.length] : [kept.paths, kept.clashes];
      return { id: hex(new Uint8Array(r.id)), onto: hex(new Uint8Array(r.onto)), paths: keptOf(paths), clashes };
    });
  }

  // Git's names for what the repository holds (`docs/comm.md`, "Through Git"): worked out by the
  // Worker, which reads the contents, the first time Git asks, and kept here. A commit's is kept
  // only once its parent's is, so the commits of a line that have one are its oldest.

  /// The refs and their tips, for Git's `ls-refs`.
  gitRefs(): { name: string; tip: Uint8Array }[] {
    if (!this.made) return [];
    return this.ctx.storage.sql
      .exec<{ name: string; tip: ArrayBuffer }>("SELECT name, tip FROM refs ORDER BY name")
      .toArray()
      .map((r) => ({ name: r.name, tip: new Uint8Array(r.tip) }));
  }

  /// Where a commit's line lies, newest first: each ref it goes through and the positions there.
  /// A ref started on another's commit goes on in that one, from where it was started.
  private chain(id: Uint8Array): { ref: string; lo: number; hi: number }[] {
    const sql = this.ctx.storage.sql;
    let at: { ref: string; seq: number } | undefined = sql.exec<{ ref: string; seq: number }>("SELECT ref, seq FROM history WHERE id = ? AND seq > 0 LIMIT 1", id).toArray()[0];
    const segments: { ref: string; lo: number; hi: number }[] = [];
    for (let n = 0; at && n <= STARTS_MAX + 1; n++) {
      segments.push({ ref: at.ref, lo: 1, hi: at.seq });
      const started: { origin: string; seq: number } | undefined = sql.exec<{ origin: string; seq: number }>("SELECT origin, seq FROM ref_origin WHERE ref = ?", at.ref).toArray()[0];
      at = started ? { ref: started.origin, seq: started.seq } : undefined;
    }
    return segments;
  }

  private at(ref: string, seq: number): Uint8Array {
    const row = this.ctx.storage.sql.exec<{ id: ArrayBuffer }>("SELECT id FROM history WHERE ref = ? AND seq = ?", ref, seq).toArray()[0];
    if (!row) throw new Error(`the history of \`${ref}\` has nothing at ${seq}`);
    return new Uint8Array(row.id);
  }

  /// The oldest commits of the line `tip` ends that have no Git id yet, `limit` of them at most and
  /// `budget` bytes, in order; and the Git ids of the commit they stand on and of its tree.
  /// Each merge's side commits that have none come before it, and `known` has the Git ids of what
  /// they all stand on that has them.
  gitPending(
    tip: Uint8Array,
    limit: number,
    budget = RPC_MAX / 2,
  ): { base: { sha: Uint8Array; tree: Uint8Array } | null; commits: { id: Uint8Array; bytes: Uint8Array }[]; known: { id: string; sha: Uint8Array; tree: Uint8Array }[] } {
    this.schema();
    const sql = this.ctx.storage.sql;
    const lacking: { ref: string; id: Uint8Array }[] = [];
    let base: { sha: Uint8Array; tree: Uint8Array } | null = null;
    for (const { ref, lo, hi } of this.chain(tip)) {
      const [known] = sql
        .exec<{ seq: number | null }>(
          "SELECT max(h.seq) AS seq FROM history h JOIN git_of g ON g.id = h.id WHERE h.ref = ? AND h.seq BETWEEN ? AND ?",
          ref,
          lo,
          hi,
        )
        .toArray();
      const from = known?.seq ?? lo - 1;
      for (const row of sql.exec<{ id: ArrayBuffer }>("SELECT id FROM history WHERE ref = ? AND seq > ? AND seq <= ? ORDER BY seq DESC", ref, from, hi).toArray()) {
        lacking.push({ ref, id: new Uint8Array(row.id) });
      }
      if (known?.seq != null) {
        const row = sql.exec<{ sha: ArrayBuffer; tree: ArrayBuffer }>("SELECT sha, tree FROM git_of WHERE id = ?", this.at(ref, known.seq)).toArray()[0]!;
        base = { sha: new Uint8Array(row.sha), tree: new Uint8Array(row.tree) };
        break;
      }
    }
    const commits: { id: Uint8Array; bytes: Uint8Array }[] = [];
    let spent = 0;
    const take = (id: Uint8Array) => {
      const bytes = this.commit(id);
      if (!bytes) throw new Error(`commit ${hex(id)} is on a ref and not here`);
      if (commits.length >= limit || (commits.length > 0 && spent + bytes.length > budget)) return false;
      spent += bytes.length;
      commits.push({ id, bytes });
      return true;
    };
    fill: for (let i = lacking.length - 1; i >= 0; i--) {
      const { ref, id } = lacking[i]!;
      const sides = sql
        .exec<{ id: ArrayBuffer }>("SELECT s.id AS id FROM sides s WHERE s.ref = ? AND s.merge = ? AND NOT EXISTS (SELECT 1 FROM git_of g WHERE g.id = s.id) ORDER BY s.n", ref, id)
        .toArray();
      for (const side of sides) if (!take(new Uint8Array(side.id))) break fill;
      if (!take(id)) break;
    }
    // What they stand on, of what is not among them: every parent, of each.
    const among = new Set(commits.map((c) => hex(c.id)));
    const below = commits.flatMap((c) => everyParent(c.bytes)).filter((p) => !among.has(hex(p)));
    const known = this.gitKnown(below).flatMap((k) => (k.tree ? [{ id: k.id, sha: k.sha, tree: k.tree }] : []));
    return { base, commits, known };
  }

  /// What Git calls each of these, of those that have a Git id: a content (1), a directory set
  /// whole (2) or a commit (3, with its tree).
  gitKnown(ids: Uint8Array[]): { id: string; sha: Uint8Array; kind: number; tree: Uint8Array | null }[] {
    this.schema();
    const out: { id: string; sha: Uint8Array; kind: number; tree: Uint8Array | null }[] = [];
    const distinct = [...new Map(ids.map((id) => [hex(id), id])).values()];
    for (let from = 0; from < distinct.length; from += PARAMS_MAX) {
      const part = distinct.slice(from, from + PARAMS_MAX);
      const rows = this.ctx.storage.sql.exec<{ id: ArrayBuffer; sha: ArrayBuffer; kind: number; tree: ArrayBuffer | null }>(
        `SELECT id, sha, kind, tree FROM git_of WHERE id IN (${part.map(() => "?").join(", ")})`,
        ...part,
      ).toArray();
      for (const r of rows) out.push({ id: hex(new Uint8Array(r.id)), sha: new Uint8Array(r.sha), kind: r.kind, tree: r.tree ? new Uint8Array(r.tree) : null });
    }
    return out;
  }

  /// The commits and contents these Git ids name, of those the repository has.
  gitNamed(shas: Uint8Array[]): { sha: string; id: Uint8Array; kind: number }[] {
    this.schema();
    const out: { sha: string; id: Uint8Array; kind: number }[] = [];
    const distinct = [...new Map(shas.map((sha) => [hex(sha), sha])).values()];
    for (let from = 0; from < distinct.length; from += PARAMS_MAX) {
      const part = distinct.slice(from, from + PARAMS_MAX);
      const rows = this.ctx.storage.sql.exec<{ sha: ArrayBuffer; id: ArrayBuffer; kind: number }>(
        `SELECT sha, id, kind FROM git_named WHERE sha IN (${part.map(() => "?").join(", ")})`,
        ...part,
      ).toArray();
      for (const r of rows) out.push({ sha: hex(new Uint8Array(r.sha)), id: new Uint8Array(r.id), kind: r.kind });
    }
    return out;
  }

  /// Git's trees by their ids, in the order asked, up to `budget` bytes (one at least): the asker
  /// asks again for the rest.
  gitTrees(shas: Uint8Array[], budget = RPC_MAX / 2): Uint8Array[] {
    this.schema();
    const out: Uint8Array[] = [];
    let spent = 0;
    for (const sha of shas) {
      const parts = this.ctx.storage.sql.exec<{ bytes: ArrayBuffer }>("SELECT bytes FROM git_trees WHERE sha = ? ORDER BY n", sha).toArray();
      if (parts.length === 0) throw new Error(`Git's tree ${hex(sha)} is not here`);
      const length = parts.reduce((n, p) => n + p.bytes.byteLength, 0);
      if (out.length > 0 && spent + length > budget) break;
      if (length > RPC_MAX) throw new Error(`Git's tree ${hex(sha)} is ${length} bytes, more than one answer holds`);
      const bytes = new Uint8Array(length);
      parts.reduce((at, p) => (bytes.set(new Uint8Array(p.bytes), at), at + p.bytes.byteLength), 0);
      out.push(bytes);
      spent += length;
    }
    return out;
  }

  /// Keep Git's ids: contents and directories set whole first, then trees, then commits, so that
  /// nothing names what is not kept.
  gitKeep(named: { id: Uint8Array; sha: Uint8Array; kind: number; tree?: Uint8Array }[], trees: { sha: Uint8Array; bytes: Uint8Array }[]): void {
    this.schema();
    const sql = this.ctx.storage.sql;
    // All of it or none: a tree is taken as kept by its first part, so a tree whose later parts
    // did not go in would be kept cut short.
    this.ctx.storage.transactionSync(() => {
      for (const { sha, bytes } of trees) {
        if (sql.exec("SELECT 1 FROM git_trees WHERE sha = ? AND n = 0", sha).toArray().length > 0) continue;
        for (let n = 0; n === 0 || n * ROW_MAX < bytes.length; n++) {
          sql.exec("INSERT OR IGNORE INTO git_trees (sha, n, bytes) VALUES (?, ?, ?)", sha, n, bytes.slice(n * ROW_MAX, (n + 1) * ROW_MAX));
        }
      }
      for (const { id, sha, kind, tree } of [...named].sort((a, b) => a.kind - b.kind)) {
        if (kind === 3 && !tree) throw new Error("a commit's Git id is kept with its tree's");
        sql.exec("INSERT OR IGNORE INTO git_of (id, sha, kind, tree) VALUES (?, ?, ?, ?)", id, sha, kind, tree ?? null);
        if (kind !== 2) sql.exec("INSERT OR IGNORE INTO git_named (sha, id, kind) VALUES (?, ?, ?)", sha, id, kind);
      }
    });
  }

  /// The commits Git is to be sent for `wants`, newest first, each with Git's ids of it, of its
  /// tree, and of its parent's tree (zeros for none): every commit of their lines down to one of
  /// the lines of `haves` (the commits the asker has).
  gitWalk(wants: Uint8Array[], haves: Uint8Array[]): { shas: Uint8Array; trees: Uint8Array; parents: Uint8Array; ids: Uint8Array; sides: Uint8Array } {
    this.schema();
    const sql = this.ctx.storage.sql;
    const had = haves.flatMap((h) => this.chain(h));
    const reach = new Map<string, number>();
    for (const { ref, hi } of had) reach.set(ref, Math.max(reach.get(ref) ?? 0, hi));
    const theirs = (id: Uint8Array) =>
      had.length > 0 &&
      sql
        .exec<{ ref: string; seq: number }>("SELECT ref, seq FROM history WHERE id = ? AND seq > 0", id)
        .toArray()
        .some((p) => had.some((s) => s.ref === p.ref && s.lo <= p.seq && p.seq <= s.hi));
    const seen = new Set<string>();
    const sent: Uint8Array[] = [];
    // Which of them are side commits, sent with the merge that brought them, after it.
    const side: boolean[] = [];
    for (const want of wants) {
      walk: for (const { ref, lo, hi } of this.chain(want)) {
        const stop = reach.get(ref) ?? 0;
        for (let seq = hi; seq >= Math.max(lo, stop + 1); seq--) {
          const id = this.at(ref, seq);
          if (seen.has(hex(id)) || theirs(id)) break walk;
          seen.add(hex(id));
          sent.push(id);
          side.push(false);
          for (const row of sql.exec<{ id: ArrayBuffer }>("SELECT id FROM sides WHERE ref = ? AND merge = ? ORDER BY n DESC", ref, id).toArray()) {
            const s = new Uint8Array(row.id);
            if (seen.has(hex(s))) continue;
            seen.add(hex(s));
            sent.push(s);
            side.push(true);
          }
        }
        if (stop >= lo) break;
      }
    }
    const out = {
      ids: new Uint8Array(32 * sent.length),
      shas: new Uint8Array(20 * sent.length),
      trees: new Uint8Array(20 * sent.length),
      parents: new Uint8Array(20 * sent.length),
      sides: Uint8Array.from(side, (s) => (s ? 1 : 0)),
    };
    const gitOf = (id: Uint8Array) => {
      const row = sql.exec<{ sha: ArrayBuffer; tree: ArrayBuffer }>("SELECT sha, tree FROM git_of WHERE id = ?", id).toArray()[0];
      if (!row) throw new Error(`commit ${hex(id)} has no Git id yet`);
      return { sha: new Uint8Array(row.sha), tree: new Uint8Array(row.tree) };
    };
    sent.forEach((id, i) => {
      const { sha, tree } = gitOf(id);
      out.ids.set(id, 32 * i);
      out.shas.set(sha, 20 * i);
      out.trees.set(tree, 20 * i);
      const parent = parentOf(this.commit(id)!);
      if (parent) out.parents.set(gitOf(parent).tree, 20 * i);
    });
    return out;
  }

  /// Git's commits, as Git has them, for these commits that have Git ids: up to `budget` bytes,
  /// one at least.
  gitCommits(ids: Uint8Array[], budget = RPC_MAX / 2): Uint8Array[] {
    this.schema();
    const sql = this.ctx.storage.sql;
    const out: Uint8Array[] = [];
    let spent = 0;
    for (const id of ids) {
      const bytes = this.commit(id);
      const own = sql.exec<{ tree: ArrayBuffer }>("SELECT tree FROM git_of WHERE id = ? AND kind = 3", id).toArray()[0];
      if (!bytes || !own) throw new Error(`commit ${hex(id)} has no Git id yet`);
      const parentShas = everyParent(bytes).map((parent) => {
        const row = sql.exec<{ sha: ArrayBuffer }>("SELECT sha FROM git_of WHERE id = ?", parent).toArray()[0];
        if (!row) throw new Error(`commit ${hex(parent)} has no Git id yet`);
        return new Uint8Array(row.sha);
      });
      const git = gitCommitBytes(new Uint8Array(own.tree), parentShas, restOf(bytes));
      if (out.length > 0 && spent + git.length > budget) break;
      spent += git.length;
      out.push(git);
    }
    return out;
  }

  /// The side commits a merge of one of the refs brought, oldest first, after the `after` first:
  /// `SIDES_PAGE` bytes of them at most, and one at least. Null for a commit the repository does not
  /// have; nothing for one with none.
  sidesOf(merge: Uint8Array, after: number): { sides: { id: string; bytes: Uint8Array }[]; more: boolean } | null {
    this.schema();
    const sql = this.ctx.storage.sql;
    if (sql.exec("SELECT 1 FROM commits WHERE id = ?", merge).toArray().length === 0) return null;
    const rows = sql
      .exec<{ id: ArrayBuffer }>("SELECT id FROM sides WHERE merge = ? AND ref = (SELECT ref FROM sides WHERE merge = ? LIMIT 1) ORDER BY n LIMIT -1 OFFSET ?", merge, merge, after)
      .toArray();
    const sides: { id: string; bytes: Uint8Array }[] = [];
    let spent = 0;
    for (const row of rows) {
      const id = new Uint8Array(row.id);
      const bytes = this.commit(id)!;
      if (sides.length > 0 && spent + bytes.length > SIDES_PAGE) return { sides, more: true };
      spent += bytes.length;
      sides.push({ id: hex(id), bytes });
    }
    return { sides, more: false };
  }

  commit(id: Uint8Array): Uint8Array | null {
    this.schema();
    const row = this.ctx.storage.sql.exec<{ bytes: ArrayBuffer }>("SELECT bytes FROM commits WHERE id = ?", id).toArray()[0];
    return row ? this.joined(id, new Uint8Array(row.bytes)) : null;
  }
}
