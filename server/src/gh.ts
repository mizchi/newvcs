// `gh` against the server as a GitHub Enterprise host (`docs/comm.md`, "Through `gh`"): the
// GraphQL `gh` sends to `/api/graphql`, and the REST it reads at `/api/v3/`, answered from the
// issues and pull requests of the ref `comm`. Every read is of what the repository folded and of
// the files that landed; every write is a file on `comm`, in a commit the server makes and lands
// through its own push, under the key that asked, so that it is checked, numbered and labelled as
// any push to `comm` is. What GitHub has and `comm` does not (milestones, projects, reactions,
// checks) is answered as there being none of it; what cannot be answered truly is refused, in
// words, before anything is written.
import { execute, GraphQLError, type FieldDef, type Info, type Schema } from "./graphql.ts";
import { blobIdOf, encode, hex, parentOf, restOf, unhex } from "./commit.ts";
import { commFile, type CommItem } from "./comm.ts";
import { enough, type May, type Placed, type Repo } from "./repo.ts";
import { diffBytes, type Differ, type FileDiff, type PullDiff, pullCommitDiffs, pullDiff, PULL_COMMITS_MAX, Refused } from "./pulldiff.ts";
import { isoOf, headline, patches, said } from "./formatpatch.ts";
import { commitShas } from "./git.ts";

/// The ref `gh` reads and writes: the one `nv issue` and `nv pr` use.
export const GH_REF = "comm";
/// The most a GraphQL request may be: a query, and a body of 64 KiB written out in JSON.
const GRAPHQL_MAX = 1 << 20;
/// The most a REST request's body may be.
const REST_MAX = 512 << 10;
/// The most repositories looked in for a key's label, to say who it is (`viewer`, `/user`).
const VIEWER_REPOS = 16;
/// The most commits of a pull request's head that are counted: past it, how many is not said.
/// The most files or commits of a pull request listed over REST in a page, as GitHub lists them.
const FILES_PAGE_MAX = 100;
/// What `gh` is told this server is, at `/api/v3/meta`: a version of GitHub Enterprise Server
/// whose requests are the ones answered here (no projects of the first kind, the search syntax of
/// before 3.18).
export const GHES_VERSION = "3.17.0";

/// What the Worker lends this module.
export type Host = {
  /// A repository's object, by its owner and name; `null` for a name no repository may have.
  stub(owner: string, name: string): DurableObjectStub<Repo> | null;
  /// The object that knows every key's grants.
  index: DurableObjectStub<Repo>;
  read(placed: Placed[]): Promise<Map<string, Uint8Array>>;
  /// A content kept by itself, as it is in the bucket.
  direct(placed: Placed): Promise<ReadableStream<Uint8Array>>;
  /// Git's line diff, from the merger.
  differ: Differ;
  /// The Worker itself, for the push a write becomes.
  self(request: Request): Promise<Response>;
  body(request: Request, max: number): Promise<Uint8Array>;
  /// Who a key is: the server's own, or one known by its hash.
  who(key: string): Promise<{ admin: boolean; hash: string }>;
};

type Who = { admin: boolean; hash: string; key: string };
type PullCommit = { id: string; parent: string | null; rest: Uint8Array };
type RepoAt = { owner: string; name: string; full: string; stub: DurableObjectStub<Repo>; may: May | "admin"; label: string };
/// Whether the asker may edit what `by` wrote: a key that may write edits anyone's, one that may
/// comment only its own (as the server refuses the rest).
const mayEdit = (r: RepoAt, by: string) => r.may === "admin" || enough(r.may, "write") || (enough(r.may, "comment") && by === r.label);
type File = { name: string; kind: string; headers: Record<string, string>; body: string; by: string; at: number };
type Full = { item: CommItem; open: File; body: string; edited: File | null; comments: File[]; reviews: File[]; bodies: Map<string, File>; hidden: Map<string, File> };

const iso = (ms: number | null | undefined) => (typeof ms === "number" ? new Date(ms).toISOString().replace(/\.\d{3}Z$/, "Z") : null);
const once = <T>(f: () => Promise<T>) => {
  let p: Promise<T> | null = null;
  return () => (p ??= f());
};
const b64 = (s: string) => btoa(String.fromCharCode(...new TextEncoder().encode(s))).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
const unb64 = (s: string) => {
  const bin = atob(s.replaceAll("-", "+").replaceAll("_", "/"));
  return new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(Uint8Array.from(bin, (c) => c.charCodeAt(0)));
};

/// An id of `gh`'s: a kind, and what names the thing, in base64 of JSON.
export function nodeId(kind: string, parts: (string | number)[]): string {
  return `${kind}_${b64(JSON.stringify(parts))}`;
}
function fromId(id: unknown, kinds: string[]): { kind: string; parts: (string | number)[] } {
  const bad = () => new GraphQLError(`Could not resolve to a node with the global id of '${String(id).slice(0, 128)}'`, "NOT_FOUND");
  if (typeof id !== "string" || id.length > 4096) throw bad();
  const at = id.indexOf("_");
  const kind = id.slice(0, at);
  if (at < 0 || !kinds.includes(kind)) throw bad();
  let parts: unknown;
  try {
    parts = JSON.parse(unb64(id.slice(at + 1)));
  } catch {
    throw bad();
  }
  if (!Array.isArray(parts) || parts.length > 4 || !parts.every((p) => typeof p === "string" || (typeof p === "number" && Number.isSafeInteger(p)))) throw bad();
  return { kind, parts };
}

/// A file's header lines and its body: the header up to the first empty line, as `commFile`
/// reads it, and every byte after that line.
function split(path: string, bytes: Uint8Array): { kind: string; headers: Record<string, string>; body: string } | null {
  // Read as it is on `comm`, where each file was checked as it came in: a `merge` there is the
  // server's own, as no other writer's is taken.
  const file = commFile(path, bytes, true);
  if (typeof file === "string") return null;
  let at = -1;
  for (let i = 0; i < bytes.length; i++) {
    if (bytes[i] === 0x0a && (i === 0 || bytes[i - 1] === 0x0a)) {
      at = i + 1;
      break;
    }
  }
  const body = at < 0 ? "" : new TextDecoder().decode(bytes.subarray(at));
  return { ...file, body };
}

/// One header line's value: one line, not empty, as a file of `comm` holds it.
function line(what: string, value: unknown, max = 1024): string {
  if (typeof value !== "string" || value === "" || /[\r\n\0]/.test(value) || [...value].length > max) {
    throw new GraphQLError(`${what} is one line of 1 to ${max} characters`, "UNPROCESSABLE");
  }
  return value;
}
function fileOf(headers: [string, string][], body: string): Uint8Array {
  return new TextEncoder().encode(`${headers.map(([k, v]) => `${k}: ${v}\n`).join("")}\n${body}`);
}
function text(what: string, value: unknown): string {
  if (value === null || value === undefined) return "";
  if (typeof value !== "string") throw new GraphQLError(`${what} is a string`, "UNPROCESSABLE");
  return value;
}

/// 26 characters of Crockford base 32: the time in milliseconds, then 80 random bits.
function ulid(): string {
  const ALPHABET = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
  let n = (BigInt(Date.now()) & 0xffffffffffffn) << 80n;
  const random = crypto.getRandomValues(new Uint8Array(10));
  for (let i = 0; i < 10; i++) n |= BigInt(random[i]!) << BigInt(8 * (9 - i));
  let out = "";
  for (let i = 25; i >= 0; i--) out += ALPHABET[Number((n >> BigInt(5 * i)) & 31n)];
  return out;
}

/// What one request asks, with what it has found so far.
class Ask {
  private repos = new Map<string, Promise<RepoAt>>();
  private fulls = new Map<string, Promise<Full>>();
  private diffs = new Map<string, Promise<PullDiff | Refused>>();
  private listed = new Map<string, Promise<PullCommit[] | Refused>>();
  private counted = new Map<string, Promise<number | null | Refused>>();
  private lists = new Map<string, Promise<unknown>>();
  /// A listing, once for the request for what it asks (hundred and first round: the same listing
  /// asked for in each of a hundred issues, a hundred times over, held the repository 7 s).
  listOnce<T>(key: unknown[], run: () => Promise<T>): Promise<T> {
    const said = JSON.stringify(key);
    let found = this.lists.get(said);
    if (!found) this.lists.set(said, (found = run()));
    return found as Promise<T>;
  }
  readonly host: Host;
  readonly who: Who;
  readonly origin: string;
  constructor(host: Host, who: Who, origin: string) {
    this.host = host;
    this.who = who;
    this.origin = origin;
  }

  /// A repository this key reads, or for `comment`, writes issues in.
  async repo(owner: unknown, name: unknown, need: "read" | "comment" = "read"): Promise<RepoAt> {
    if (typeof owner !== "string" || typeof name !== "string") throw new GraphQLError("A repository is named by its owner and its name", "UNPROCESSABLE");
    const full = `${owner}/${name}`;
    let found = this.repos.get(full);
    if (!found) {
      found = (async () => {
        const stub = this.host.stub(owner, name);
        // Said alike of a repository that is not there and of one this key opens nothing in, so
        // that a key learns nothing of repositories it may not read (hundred and first round).
        const missing = new GraphQLError(`Could not resolve to a Repository with the name '${full}': this key opens nothing there, if it is there.`, "NOT_FOUND");
        if (!stub) throw missing;
        if (this.who.admin) {
          if (!(await stub.inUse())) throw missing;
          return { owner, name, full, stub, may: "admin" as const, label: "server" };
        }
        const may = await stub.may(this.who.hash);
        if (!may) throw missing;
        return { owner, name, full, stub, may, label: (await stub.labelFor(this.who.hash)) ?? "?" };
      })();
      this.repos.set(full, found);
    }
    const r = await found;
    if (need === "comment" && r.may !== "admin" && !enough(r.may, "comment")) throw new GraphQLError(`this key (\`${r.may}\`) may read ${full} and not write to it`, "FORBIDDEN");
    return r;
  }

  /// An issue or a pull request by its number, as the repository folded it.
  async item(r: RepoAt, number: unknown): Promise<CommItem & { files: { path: string; kind: string; by: string; at: number; id: string }[] }> {
    if (typeof number !== "number" || !Number.isSafeInteger(number) || number < 1) throw new GraphQLError("A number is a whole number, 1 or more", "UNPROCESSABLE");
    const found = await r.stub.commItem(GH_REF, number);
    if (found === undefined) throw notKept(r);
    if (found === null) throw new GraphQLError(`Could not resolve to an issue or pull request with the number of ${number}.`, "NOT_FOUND");
    return found as never;
  }

  /// How many commits of pull requests this request has gone over, and the last of what goes
  /// over them: one after another, so that each knows what those before it went over.
  private walked = 0;
  private walking: Promise<unknown> = Promise.resolve();
  /// Something that goes over the commits of a pull request, once as many as one pull request
  /// may have have been gone over in this request no more (hundred and first round: twenty pull
  /// requests of 9,900 commits each, in one listing, held the repository 23 s).
  private walk<T>(run: (left: number) => Promise<T>, walked: (t: T) => number): Promise<T | Refused> {
    const next = this.walking.then(async () => {
      const over = () => new Refused(`this request has gone over ${PULL_COMMITS_MAX.toLocaleString("en-US")} commits of pull requests, as many as one may: ask for fewer at once`);
      // What is left of the request's commits is all the next one may go over, said before it
      // starts (a review of mizchi/newvcs#110: each was given the whole of it, and one request
      // went over nearly twice as many).
      const left = PULL_COMMITS_MAX - this.walked;
      if (left <= 0) return over();
      try {
        const got = await run(left);
        this.walked += walked(got);
        return got;
      } catch (error) {
        if (!(error instanceof Refused)) throw error;
        this.walked += error.walked;
        // Stopped for what was left of the request, not for what one pull request may have.
        if (left < PULL_COMMITS_MAX && error.walked > left) return Object.assign(over(), { walked: error.walked });
        return error;
      }
    });
    this.walking = next.catch(() => {});
    return next;
  }

  /// What a pull request changes, worked out once for the request for its head and base;
  /// `Refused` where it is not worked out, with why.
  diff(r: RepoAt, it: CommItem): Promise<PullDiff | Refused> {
    const key = JSON.stringify([r.full, it.head, it.base]);
    let found = this.diffs.get(key);
    if (!found) {
      found = this.walk(
        (left) => pullDiff({ stub: r.stub, read: (placed) => this.host.read(placed) }, this.host.differ, it.head!, it.base!, left),
        (d) => d.walked,
      );
      this.diffs.set(key, found);
    }
    return found;
  }

  /// The commits of a pull request, oldest first, as Git's `base..head` has them; `Refused` past
  /// as many as are worked out.
  commits(r: RepoAt, it: CommItem): Promise<PullCommit[] | Refused> {
    const key = JSON.stringify([r.full, it.head, it.base]);
    let found = this.listed.get(key);
    if (!found) {
      found = this.walk(
        async (left) => {
          const said = await r.stub.pullCommits(it.head!, it.base!, left, null);
          if ("why" in said) throw Object.assign(new Refused(said.why), { walked: said.walked });
          return { commits: said.commits as PullCommit[], walked: said.walked };
        },
        (c) => c.walked,
      ).then((c) => (c instanceof Refused ? c : c.commits));
      this.listed.set(key, found);
    }
    return found;
  }

  /// How many commits of `head` its base does not have, as Git's `rev-list --count base..head`
  /// says, once for the request and within what is left of its commits (a review of
  /// mizchi/newvcs#110: counted outside them, once for each alias); `null` past as many as one
  /// pull request may have.
  ahead(r: RepoAt, it: CommItem): Promise<number | null | Refused> {
    const key = JSON.stringify([r.full, it.head, it.base]);
    let found = this.counted.get(key);
    if (!found) {
      found = this.walk(
        async (left) => {
          const n = await r.stub.ahead(it.head!, it.base!, left);
          if (n === null) throw Object.assign(new Refused(`\`${it.head}\` has more than ${left.toLocaleString("en-US")} commits \`${it.base}\` does not`), { walked: left + 1 });
          return n;
        },
        (n) => n,
      ).then((n) => (n instanceof Refused && n.message.startsWith(`\`${it.head}\` has more than`) ? null : n));
      this.counted.set(key, found);
    }
    return found;
  }

  /// A pull request's commits as patches, as `git format-patch --stdout --no-signature
  /// base..head` writes them; `Refused` where they are not made.
  async patch(r: RepoAt, it: CommItem): Promise<Uint8Array | Refused> {
    const made = await this.walk(
      (left) => this.patchNow(r, it, left),
      (p) => p.walked,
    );
    return made instanceof Refused ? made : made.bytes;
  }

  private async patchNow(r: RepoAt, it: CommItem, left: number): Promise<{ bytes: Uint8Array; walked: number }> {
    const reader = { stub: r.stub, read: (placed: Placed[]) => this.host.read(placed) };
    const { commits, walked } = await pullCommitDiffs(reader, this.host.differ, it.head!, it.base!, left);
    if (commits.length === 0) return { bytes: new Uint8Array(), walked };
    try {
      const reading = { repo: r.stub, read: (placed: Placed[]) => this.host.read(placed), direct: (placed: Placed) => this.host.direct(placed) };
      const shas = await commitShas(reading, unhex(commits.at(-1)!.id), commits.map((c) => unhex(c.id)));
      const bytes = patches(
        this.host.differ,
        commits.map((c) => ({ sha: shas.get(c.id)!, rest: c.rest, files: c.files })),
      );
      return { bytes, walked };
    } catch (error) {
      if (error instanceof Refused) error.walked = walked;
      throw error;
    }
  }

  /// One whole, with what each of its files says: its contents read from the bucket and each held
  /// to its id before it is used.
  full(r: RepoAt, number: number): Promise<Full> {
    const key = `${r.full}#${number}`;
    let found = this.fulls.get(key);
    if (!found) {
      found = (async () => {
        const item = await this.item(r, number);
        const ids = [...new Set(item.files.map((f) => f.id))];
        const placed = ids.length > 0 ? await r.stub.where(ids.map(unhex)) : [];
        const bytes = await this.host.read(placed as Placed[]);
        const files: File[] = [];
        for (const f of item.files) {
          const content = bytes.get(f.id);
          if (!content || hex(blobIdOf(content)) !== f.id) throw new Error(`the content of ${f.path} is not ${f.id}`);
          const said = split(f.path, content);
          if (!said) throw new Error(`${f.path} is not a file of an issue or a pull request`);
          files.push({ name: f.path.split("/").pop()!.replace(/\.md$/, ""), kind: said.kind, headers: said.headers, body: said.body, by: f.by, at: f.at });
        }
        const open = files.find((f) => f.name === "open")!;
        const bodies = new Map<string, File>();
        const hidden = new Map<string, File>();
        let body = open.body;
        let edited: File | null = null;
        for (const f of files) {
          if (f.kind === "edit" && f.headers.of === "open.md") {
            if (f.headers.body !== "kept") body = f.body;
            edited = f;
          } else if (f.kind === "edit" && f.headers.body !== "kept") bodies.set(f.headers.of!.replace(/\.md$/, ""), f);
          else if (f.kind === "hide") hidden.set(f.headers.of!.replace(/\.md$/, ""), f);
        }
        return { item, open, body, edited, comments: files.filter((f) => f.kind === "comment"), reviews: files.filter((f) => f.kind === "review"), bodies, hidden };
      })();
      this.fulls.set(key, found);
    }
    return found;
  }

  /// Files landed on `comm` in one commit, made on its tip and sent to the server's own push with
  /// the asking key: checked, numbered and labelled as any push. Sent again on where the ref is
  /// then, where it was put back while this was on its way. The numbers of what it opened.
  async land(r: RepoAt, files: [string, Uint8Array][], message: string): Promise<Record<string, number>> {
    for (let tries = 0; ; tries++) {
      const head = await r.stub.head(GH_REF);
      const now = Math.floor(Date.now() / 1000);
      const rest = new TextEncoder().encode(`author nv <nv@comm.invalid> ${now} +0000\ncommitter nv <nv@comm.invalid> ${now} +0000\n\n${message}\n`);
      const commit = encode({ parents: head ? [unhex(head.tip)] : [], rest, changes: files.map(([path, bytes]) => ({ path: new TextEncoder().encode(path), entry: { mode: 0o100644, id: blobIdOf(bytes) } })) });
      const parts = [commit, ...files.map(([, b]) => b)];
      const body = new Uint8Array(parts.reduce((n, p) => n + 4 + p.length, 0));
      let at = 0;
      for (const p of parts) {
        new DataView(body.buffer).setUint32(at, p.length, true);
        body.set(p, at + 4);
        at += 4 + p.length;
      }
      const pushed = await this.host.self(
        new Request(`https://nv.internal/${encodeURIComponent(r.owner)}/${encodeURIComponent(r.name)}/push/${GH_REF}?after=${head?.seq ?? 0}&rule=comm`, {
          method: "POST",
          headers: { authorization: `Bearer ${this.who.key}`, "content-type": "application/octet-stream" },
          body,
        }),
      );
      const said = (await pushed.json().catch(() => ({}))) as { error?: string; numbers?: Record<string, number> };
      if (pushed.status === 200) {
        // What was read of an issue, or listed, before it was written to is not what it is now
        // (a review of mizchi/newvcs#110: a listing asked again after a write was the one before).
        this.fulls.clear();
        this.lists.clear();
        return said.numbers ?? {};
      }
      if (pushed.status === 409 && tries < 4) continue;
      throw new GraphQLError(said.error ?? `the push was refused (${pushed.status})`, pushed.status === 403 ? "FORBIDDEN" : "UNPROCESSABLE");
    }
  }

  /// Who the key is: its label, where it has the same one in every repository it opens.
  async viewer(): Promise<string> {
    if (this.who.admin) return "server";
    const repos = await this.host.index.reposOf(this.who.hash, VIEWER_REPOS + 1);
    if (repos.length > VIEWER_REPOS) throw new GraphQLError(`who this key is is its label in each repository it opens, and it opens more than ${VIEWER_REPOS}: ask of one`, "UNPROCESSABLE");
    const labels = new Map<string, string>();
    for (const full of repos) {
      const [owner, name] = full.split("/");
      const label = await this.host.stub(owner!, name!)?.labelFor(this.who.hash);
      if (label) labels.set(full, label);
    }
    const names = [...new Set(labels.values())];
    if (names.length === 1) return names[0]!;
    if (names.length === 0) throw new GraphQLError("this key opens nothing here", "FORBIDDEN");
    throw new GraphQLError(`this key has a label of its own in each repository it opens (${[...labels].map(([r, l]) => `\`${l}\` in ${r}`).join(", ")}), and so is no one person here: ask of one`, "UNPROCESSABLE");
  }

  /// The labels a repository's issues have used, read once for the request however often they are
  /// asked for (a review of mizchi/newvcs#110: a hundred aliases read them a hundred times).
  labels(r: RepoAt): Promise<string[]> {
    return this.listOnce(["labels", r.full], async () => {
      const names = await r.stub.commLabels(GH_REF);
      if (names === null) throw notKept(r);
      return names;
    });
  }
}

const notKept = (r: RepoAt) => new GraphQLError(`${r.full} keeps no issues: its ref \`${GH_REF}\` is not under the rule \`comm\` (\`nv team rule <url> comm comm\`)`, "NOT_FOUND");

// --- What is answered, as GitHub's objects ---------------------------------------------------

function user(a: Ask, login: string) {
  return { __typename: "User", id: nodeId("U", [login]), login, name: null, databaseId: null, email: "", company: null, url: `${a.origin}/${login}`, avatarUrl: "", resourcePath: `/${login}`, isViewer: false };
}

function label(a: Ask, r: RepoAt, name: string) {
  return { __typename: "Label", id: nodeId("LA", [r.owner, r.name, name]), name, description: null, color: "ededed", url: `${a.origin}/${r.full}/labels/${encodeURIComponent(name)}`, isDefault: false };
}

const pageInfo = (hasNextPage: boolean, endCursor: string | null, hasPreviousPage = false, startCursor: string | null = null) => ({ hasNextPage, endCursor, hasPreviousPage, startCursor });
const empty = () => ({ nodes: [], edges: [], totalCount: 0, pageInfo: pageInfo(false, null) });

/// A list in memory as a connection: `first` or `last`, `after` or `before` a position in it,
/// and with neither a page of 100, as a query's nodes are counted before it runs (a review of
/// mizchi/newvcs#110: every one was given). Only the nodes of the page are made (`make`).
const PAGE_DEFAULT = 100;
/// A listing's arguments with the page of 100 it is counted as where its nodes are asked for with
/// neither `first` nor `last`; none where only how many there are is.
const paged = (args: Record<string, unknown>, info: Info): Record<string, unknown> =>
  (args.first ?? null) === null && (args.last ?? null) === null && info.nodes ? { ...args, first: PAGE_DEFAULT } : args;
function conn<T, U = T>(all: T[], args: Record<string, unknown>, make: (t: T) => U = (t) => t as unknown as U) {
  const at = (c: unknown) => (typeof c === "string" && /^[0-9]{1,9}$/.test(c) ? Number(c) : null);
  let from = 0;
  let to = all.length;
  const after = at(args.after);
  const before = at(args.before);
  if (after !== null) from = Math.max(from, after + 1);
  if (before !== null) to = Math.min(to, before);
  const first = count(args.first);
  const last = count(args.last);
  if (first !== null) to = Math.min(to, from + first);
  if (last !== null) from = Math.max(from, to - last);
  if (first === null && last === null) to = Math.min(to, from + PAGE_DEFAULT);
  const nodes = all.slice(from, Math.max(from, to)).map(make);
  return {
    nodes,
    edges: nodes.map((node, i) => ({ node, cursor: String(from + i) })),
    totalCount: all.length,
    pageInfo: pageInfo(to < all.length, nodes.length > 0 ? String(to - 1) : null, from > 0, nodes.length > 0 ? String(from) : null),
  };
}

function count(v: unknown): number | null {
  if (v === null || v === undefined) return null;
  if (typeof v !== "number" || !Number.isSafeInteger(v) || v < 0 || v > 100) throw new GraphQLError("`first` and `last` are whole numbers from 0 to 100", "UNPROCESSABLE");
  return v;
}

function commentObject(a: Ask, r: RepoAt, full: Full, f: File) {
  const edit = full.bodies.get(f.name);
  const hidden = full.hidden.get(f.name);
  const n = full.item.number;
  return {
    __typename: "IssueComment",
    id: nodeId("IC", [r.owner, r.name, n, f.name]),
    databaseId: null,
    author: user(a, f.by),
    editor: edit ? user(a, edit.by) : null,
    authorAssociation: f.by === "server" ? "OWNER" : "COLLABORATOR",
    body: edit ? edit.body : f.body,
    bodyText: edit ? edit.body : f.body,
    createdAt: iso(f.at),
    updatedAt: iso(edit?.at ?? f.at),
    lastEditedAt: iso(edit?.at),
    publishedAt: iso(f.at),
    includesCreatedEdit: edit !== undefined,
    isMinimized: hidden !== undefined,
    minimizedReason: hidden ? (hidden.headers.reason ?? "hidden").toLowerCase() : null,
    reactionGroups: [],
    url: `${a.origin}/${r.full}/${full.item.kind === "pull" ? "pull" : "issues"}/${n}#issuecomment-${f.name}`,
    viewerDidAuthor: f.by === r.label,
    viewerCanUpdate: mayEdit(r, f.by),
    viewerCanDelete: false,
    viewerCanMinimize: r.may === "admin" || enough(r.may, "comment"),
    viewerCanReact: false,
    replyTo: f.headers["reply-to"] ?? null,
  };
}

const VERDICTS: Record<string, string> = { approve: "APPROVED", "request-changes": "CHANGES_REQUESTED", comment: "COMMENTED" };

function reviewObject(a: Ask, r: RepoAt, full: Full, f: File) {
  const n = full.item.number;
  return {
    __typename: "PullRequestReview",
    id: nodeId("PRR", [r.owner, r.name, n, f.name]),
    databaseId: null,
    author: user(a, f.by),
    authorAssociation: f.by === "server" ? "OWNER" : "COLLABORATOR",
    body: f.body,
    bodyText: f.body,
    state: VERDICTS[f.headers.verdict!] ?? "COMMENTED",
    submittedAt: iso(f.at),
    createdAt: iso(f.at),
    commit: { __typename: "Commit", oid: f.headers.commit, statusCheckRollup: null },
    reactionGroups: [],
    includesCreatedEdit: false,
    url: `${a.origin}/${r.full}/pull/${n}#pullrequestreview-${f.name}`,
  };
}

/// The reviews that stand: each author's last.
function latest(full: Full): File[] {
  const by = new Map<string, File>();
  for (const f of full.reviews) if (f.headers.verdict !== "comment" || !by.has(f.by)) by.set(f.by, f);
  return [...by.values()];
}

function repoObject(a: Ask, r: RepoAt): Record<string, unknown> {
  const listing = (kind: "issue" | "pull") => (said: Record<string, unknown>, _a: Ask, info: Info) => {
    const args = paged(said, info);
    return a.listOnce([r.full, kind, args], () => list(a, r, kind, args));
  };
  const itemOf = (kind: "issue" | "pull" | null) => async (args: Record<string, unknown>) => {
    const item = await a.item(r, args.number);
    if (kind !== null && item.kind !== kind) {
      throw new GraphQLError(`Could not resolve to ${kind === "issue" ? "an Issue" : "a PullRequest"} with the number of ${item.number}: #${item.number} is ${item.kind === "issue" ? "an issue" : "a pull request"}.`, "NOT_FOUND");
    }
    return itemObject(a, r, item);
  };
  return {
    __typename: "Repository",
    id: nodeId("R", [r.owner, r.name]),
    databaseId: null,
    name: r.name,
    nameWithOwner: r.full,
    owner: { __typename: "User", id: nodeId("U", [r.owner]), login: r.owner, name: null, url: `${a.origin}/${r.owner}` },
    url: `${a.origin}/${r.full}`,
    sshUrl: null,
    description: null,
    homepageUrl: null,
    hasIssuesEnabled: async () => (await r.stub.rule(GH_REF)) === "comm",
    hasWikiEnabled: false,
    hasProjectsEnabled: false,
    hasDiscussionsEnabled: false,
    isPrivate: true,
    isArchived: false,
    isFork: false,
    isEmpty: false,
    isMirror: false,
    isTemplate: false,
    isInOrganization: false,
    visibility: "PRIVATE",
    viewerPermission: r.may === "admin" ? "ADMIN" : enough(r.may, "write") ? "WRITE" : enough(r.may, "comment") ? "TRIAGE" : "READ",
    viewerCanAdminister: r.may === "admin",
    defaultBranchRef: async () => ((await r.stub.head("main")) ? refObject(r, "main") : null),
    parent: null,
    templateRepository: null,
    mergeCommitAllowed: false,
    rebaseMergeAllowed: false,
    squashMergeAllowed: false,
    deleteBranchOnMerge: false,
    issue: itemOf("issue"),
    pullRequest: itemOf("pull"),
    issueOrPullRequest: itemOf(null),
    issues: listing("issue"),
    pullRequests: listing("pull"),
    labels: async (args: Record<string, unknown>) => {
      let names = await a.labels(r);
      if (typeof args.query === "string" && args.query !== "") names = names.filter((n) => n.toLowerCase().includes((args.query as string).toLowerCase()));
      return conn(names, args, (n) => label(a, r, n));
    },
    label: async (args: Record<string, unknown>) => ((await a.labels(r)).includes(args.name as string) ? label(a, r, args.name as string) : null),
    milestones: empty,
    projects: empty,
    projectsV2: empty,
    assignableUsers: () => {
      throw new GraphQLError("who may be assigned is the keys of the repository, and those are listed with the server's own key: assign with `nv issue assign`", "FORBIDDEN");
    },
    mentionableUsers: () => {
      throw new GraphQLError("who may be mentioned is the keys of the repository, and those are listed with the server's own key", "FORBIDDEN");
    },
    pullRequestTemplates: [],
    issueTemplates: [],
  };
}

function refObject(r: RepoAt, name: string) {
  return {
    __typename: "Ref",
    id: nodeId("REF", [r.owner, r.name, name]),
    name,
    prefix: "refs/heads/",
    target: async () => ({ __typename: "Commit", oid: (await r.stub.head(name))?.tip ?? null, statusCheckRollup: null }),
  };
}

function itemObject(a: Ask, r: RepoAt, it: CommItem): Record<string, unknown> {
  const pull = it.kind === "pull";
  const full = once(() => a.full(r, it.number));
  const url = `${a.origin}/${r.full}/${pull ? "pull" : "issues"}/${it.number}`;
  const shared = {
    __typename: pull ? "PullRequest" : "Issue",
    id: nodeId(pull ? "PR" : "I", [r.owner, r.name, it.number]),
    databaseId: null,
    fullDatabaseId: null,
    number: it.number,
    title: it.title,
    url,
    resourcePath: `/${r.full}/${pull ? "pull" : "issues"}/${it.number}`,
    state: it.state.toUpperCase(),
    closed: it.state !== "open",
    createdAt: iso(it.at),
    updatedAt: iso(it.changed),
    closedAt: it.state === "open" ? null : iso(it.closedAt),
    lastEditedAt: async () => iso((await full()).edited?.at),
    body: async () => (await full()).body,
    bodyText: async () => (await full()).body,
    author: user(a, it.by),
    editor: async () => {
      const e = (await full()).edited;
      return e ? user(a, e.by) : null;
    },
    authorAssociation: it.by === "server" ? "OWNER" : "COLLABORATOR",
    includesCreatedEdit: async () => (await full()).edited !== null,
    labels: (args: Record<string, unknown>) => conn(it.labels, args, (n) => label(a, r, n)),
    assignees: (args: Record<string, unknown>) => conn(it.assignees, args, (n) => user(a, n)),
    assignedActors: (args: Record<string, unknown>) => conn(it.assignees, args, (n) => user(a, n)),
    comments: async (args: Record<string, unknown>) => {
      const f = await full();
      return conn(f.comments, args, (c) => commentObject(a, r, f, c));
    },
    milestone: null,
    projectCards: empty,
    projectItems: empty,
    reactionGroups: [],
    locked: false,
    activeLockReason: null,
    viewerDidAuthor: it.by === r.label,
    viewerCanUpdate: mayEdit(r, it.by),
    repository: repoObject(a, r),
  };
  if (!pull) {
    return {
      ...shared,
      stateReason: it.state === "closed" ? (it.reason ? it.reason.toUpperCase().replaceAll("-", "_") : "COMPLETED") : null,
      isPinned: false,
      closedByPullRequestsReferences: empty,
    };
  }
  const head = it.head!;
  const base = it.base!;
  const tip = (ref: string) => async () => (await r.stub.head(ref))?.tip ?? null;
  return {
    ...shared,
    headRefName: head,
    baseRefName: base,
    headRefOid: tip(head),
    baseRefOid: tip(base),
    headRef: async () => ((await r.stub.head(head)) ? refObject(r, head) : null),
    baseRef: async () => ((await r.stub.head(base)) ? refObject(r, base) : null),
    headRepository: { __typename: "Repository", id: nodeId("R", [r.owner, r.name]), name: r.name, nameWithOwner: r.full },
    headRepositoryOwner: { __typename: "User", id: nodeId("U", [r.owner]), login: r.owner, name: null },
    isCrossRepository: false,
    isDraft: false,
    maintainerCanModify: false,
    merged: it.state === "merged",
    mergedAt: it.state === "merged" ? iso(it.closedAt) : null,
    mergedBy: null,
    mergeCommit: null,
    potentialMergeCommit: null,
    mergeable: "UNKNOWN",
    mergeStateStatus: "UNKNOWN",
    autoMergeRequest: null,
    isInMergeQueue: false,
    isMergeQueueEnabled: false,
    // What it changes is its head against where the head left its base, as Git's `base...head`;
    // where that is not worked out, how many lines and files is not said, and which files is
    // refused in words (`docs/comm.md`).
    additions: async () => {
      const d = await a.diff(r, it);
      return d instanceof Refused ? null : d.additions;
    },
    deletions: async () => {
      const d = await a.diff(r, it);
      return d instanceof Refused ? null : d.deletions;
    },
    changedFiles: async () => {
      const d = await a.diff(r, it);
      return d instanceof Refused ? null : d.files.length;
    },
    files: async (args: Record<string, unknown>) => {
      const d = await a.diff(r, it);
      if (d instanceof Refused) throw new GraphQLError(d.message);
      return conn(d.files, args, (f) => ({ __typename: "PullRequestChangedFile", path: f.path, additions: f.additions, deletions: f.deletions, changeType: changeType(f) }));
    },
    // The commits of `head` that `base` does not have, oldest first, as Git's `base..head`. Past
    // as many as are listed, only how many there are (none said past that) and the head's last.
    commits: async (args: Record<string, unknown>) => {
      const listed = await a.commits(r, it);
      const node = (c: PullCommit) => ({ __typename: "PullRequestCommit", id: nodeId("PRC", [r.owner, r.name, it.number, c.id]), commit: commitObject(c) });
      if (!(listed instanceof Refused)) {
        return conn(listed, args, node);
      }
      const lastOnly = args.last === 1 && args.first == null && args.after == null && args.before == null;
      if (!lastOnly) throw new GraphQLError(listed.message);
      const totalCount = await a.ahead(r, it);
      if (totalCount instanceof Refused) throw new GraphQLError(totalCount.message);
      const tip = (await r.stub.head(head))?.tip ?? null;
      const bytes = tip ? await r.stub.commit(unhex(tip)) : null;
      const nodes = tip && bytes ? [node({ id: tip, parent: parentOf(bytes) ? hex(parentOf(bytes)!) : null, rest: restOf(bytes) })] : [];
      return { nodes, edges: nodes.map((n) => ({ node: n, cursor: null })), totalCount, pageInfo: pageInfo(false, null) };
    },
    reviews: async (args: Record<string, unknown>) => {
      const f = await full();
      return conn(f.reviews, args, (x) => reviewObject(a, r, f, x));
    },
    latestReviews: async (args: Record<string, unknown>) => {
      const f = await full();
      return conn(latest(f), args, (x) => reviewObject(a, r, f, x));
    },
    reviewDecision: async () => {
      const states = latest(await full()).map((f) => f.headers.verdict);
      return states.includes("request-changes") ? "CHANGES_REQUESTED" : states.includes("approve") ? "APPROVED" : null;
    },
    reviewRequests: empty,
    closingIssuesReferences: empty,
  };
}

/// A commit, as GitHub's GraphQL has it: Git's `%s` and `%b` of its message, its author as the one
/// who wrote it (no `Co-authored-by` read), and no account behind them.
function commitObject(c: PullCommit) {
  const commit = said(c.rest);
  const { subject, body } = headline(commit.message);
  const text = (b: Uint8Array) => new TextDecoder().decode(b);
  return {
    __typename: "Commit",
    oid: c.id,
    statusCheckRollup: null,
    messageHeadline: subject,
    messageBody: body.replace(/\n+$/, ""),
    authoredDate: isoOf(commit.author),
    committedDate: isoOf(commit.committer),
    authors: (args: Record<string, unknown>) => conn(commit.author ? [{ __typename: "GitActor", name: text(commit.author.name), email: text(commit.author.mail), user: null }] : [], args),
  };
}

/// A commit of a pull request over REST: its message as it was written, its author and committer
/// as they were, and its parent; no tree, and no account behind them.
function commitJson(a: Ask, r: RepoAt, c: PullCommit) {
  const commit = said(c.rest);
  const text = (b: Uint8Array) => new TextDecoder().decode(b);
  const person = (i: typeof commit.author) => (i ? { name: text(i.name), email: text(i.mail), date: isoOf(i) } : null);
  const api = `${a.origin}/api/v3/repos/${r.full}/commits`;
  return {
    sha: c.id,
    node_id: nodeId("C", [r.owner, r.name, c.id]),
    commit: { author: person(commit.author), committer: person(commit.committer), message: text(commit.message), url: `${api}/${c.id}`, comment_count: 0 },
    url: `${api}/${c.id}`,
    html_url: `${a.origin}/${r.full}/commit/${c.id}`,
    author: null,
    committer: null,
    parents: c.parent ? [{ sha: c.parent, url: `${api}/${c.parent}`, html_url: `${a.origin}/${r.full}/commit/${c.parent}` }] : [],
  };
}

/// What GitHub calls a change to a file: one whose kind or mode alone changed is `CHANGED`.
function changeType(f: FileDiff): string {
  if (f.from !== null) return "RENAMED";
  if (!f.old) return "ADDED";
  if (!f.new) return "DELETED";
  return f.old.mode !== f.new.mode ? "CHANGED" : "MODIFIED";
}

/// A file of a pull request, as GitHub's REST lists it: its hunks as `patch`, where it has lines.
function fileJson(a: Ask, r: RepoAt, it: CommItem, f: FileDiff) {
  const side = f.new ?? f.old!;
  const status = { ADDED: "added", DELETED: "removed", CHANGED: "changed", MODIFIED: "modified", RENAMED: "renamed" }[changeType(f)];
  const at = `${a.origin}/${r.full}`;
  const ref = encodeURIComponent(f.new ? it.head! : it.base!);
  const path = f.path.split("/").map(encodeURIComponent).join("/");
  const hunks = f.hunks;
  return {
    sha: side.sha,
    filename: f.path,
    status,
    ...(f.from !== null ? { previous_filename: f.from } : {}),
    additions: f.additions,
    deletions: f.deletions,
    changes: f.additions + f.deletions,
    blob_url: `${at}/blob/${ref}/${path}`,
    raw_url: `${at}/raw/${ref}/${path}`,
    contents_url: `${a.origin}/api/v3/repos/${r.full}/contents/${path}?ref=${ref}`,
    ...(hunks && hunks.length > 0 ? { patch: new TextDecoder().decode(hunks).replace(/\n$/, "") } : {}),
  };
}

/// A page of issues or pull requests, as `Repository.issues` and `pullRequests` and the search
/// ask for one.
async function list(a: Ask, r: RepoAt, kind: "issue" | "pull" | null, args: Record<string, unknown>, q: Partial<{ label: string | null; by: string | null; assignee: string | null; states: string[] | null; desc: boolean }> = {}) {
  const filter = (args.filterBy ?? {}) as Record<string, unknown>;
  if (typeof filter !== "object" || Array.isArray(filter)) throw new GraphQLError("`filterBy` is an object", "UNPROCESSABLE");
  for (const [key, value] of Object.entries(filter)) {
    if (value === null || value === undefined) continue;
    if (!["assignee", "createdBy", "labels", "states"].includes(key)) throw new GraphQLError(`filtering by \`${key}\` is not answered here`, "UNPROCESSABLE");
  }
  const names = [args.labels, filter.labels].flatMap((l) => (l === null || l === undefined ? [] : Array.isArray(l) ? l : [l]));
  if (names.length > 1) throw new GraphQLError("issues are listed by one label at a time here", "UNPROCESSABLE");
  const word = (v: unknown, what: string) => {
    if (v === null || v === undefined) return null;
    if (typeof v !== "string") throw new GraphQLError(`${what} is a string`, "UNPROCESSABLE");
    return v;
  };
  const statesSaid = args.states ?? filter.states;
  const states =
    q.states ??
    (statesSaid === null || statesSaid === undefined
      ? kind === "issue"
        ? ["open", "closed"]
        : ["open", "closed", "merged"]
      : (Array.isArray(statesSaid) ? statesSaid : [statesSaid]).map((s) => {
          if (!["OPEN", "CLOSED", "MERGED"].includes(s as string)) throw new GraphQLError(`\`${String(s).slice(0, 32)}\` is not a state`, "UNPROCESSABLE");
          return (s as string).toLowerCase();
        }));
  const order = (args.orderBy ?? null) as { field?: string; direction?: string } | null;
  if (order !== null && (typeof order !== "object" || (order.field !== undefined && order.field !== "CREATED_AT"))) {
    throw new GraphQLError("issues are listed in the order they were opened here: `orderBy: {field: CREATED_AT}`", "UNPROCESSABLE");
  }
  const first = count(args.first);
  const last = count(args.last);
  const cursor = (c: unknown) => {
    if (c === null || c === undefined) return null;
    if (typeof c !== "string" || !/^[1-9][0-9]{0,15}$/.test(c)) throw new GraphQLError("a cursor is one this server gave", "UNPROCESSABLE");
    return Number(c);
  };
  if (args.before !== undefined && args.before !== null) throw new GraphQLError("`before` is not answered here: page with `after`", "UNPROCESSABLE");
  const newestFirst = q.desc ?? order?.direction === "DESC";
  const desc = last !== null ? !newestFirst : newestFirst;
  const found = await r.stub.commList(GH_REF, {
    kind,
    states,
    desc,
    // A cursor is a place in the order asked for, whichever end the page is taken from.
    after: newestFirst,
    from: cursor(args.after),
    first: first ?? last ?? 0,
    label: q.label ?? word(names[0], "a label"),
    by: q.by ?? word(filter.createdBy, "`createdBy`"),
    assignee: q.assignee ?? word(filter.assignee, "`assignee`"),
    head: word(args.headRefName, "`headRefName`"),
    base: word(args.baseRefName, "`baseRefName`"),
  });
  if (found === null) throw notKept(r);
  const items = last !== null ? found.items.reverse() : found.items;
  const nodes = items.map((it) => itemObject(a, r, it));
  const start = items.length > 0 ? String(items[0]!.number) : null;
  const end = items.length > 0 ? String(items[items.length - 1]!.number) : null;
  // Taken from the end with `last`, what more there is comes before the page, and nothing after it
  // (`before` is not answered); taken with `first`, what more there is comes after it, and a page
  // after a cursor has at least the item of the cursor before it.
  const after = args.after !== null && args.after !== undefined;
  return {
    nodes,
    edges: nodes.map((node) => ({ node, cursor: String(node.number) })),
    totalCount: found.total,
    issueCount: found.total,
    pageInfo: last !== null ? pageInfo(false, end, found.more, start) : pageInfo(found.more, end, after, start),
  };
}

/// The search syntax of GitHub before 3.18, as far as it names what the listing can find: the
/// repository, issues or pull requests, a state, a label, an author, an assignee, the order.
async function search(a: Ask, args: Record<string, unknown>) {
  if (args.type !== "ISSUE") throw new GraphQLError("only issues and pull requests are searched here (`type: ISSUE`)", "UNPROCESSABLE");
  if (typeof args.query !== "string" || args.query.length > 1024) throw new GraphQLError("`query` is a string of at most 1,024 characters", "UNPROCESSABLE");
  const words = args.query.match(/(?:[^\s"]+|"[^"]*")+/g) ?? [];
  let repo: [string, string] | null = null;
  let kind: "issue" | "pull" | null = null;
  let states: string[] | null = null;
  let desc = true;
  const q: { label: string | null; by: string | null; assignee: string | null } = { label: null, by: null, assignee: null };
  for (const w of words) {
    const m = /^([a-z]+):(.*)$/.exec(w);
    const value = m?.[2]?.replace(/^"(.*)"$/, "$1") ?? "";
    const once_ = (k: "label" | "by" | "assignee") => {
      if (q[k] !== null) throw new GraphQLError(`\`${m![1]}:\` is said once in a search here`, "UNPROCESSABLE");
      q[k] = value;
    };
    switch (m ? m[1] : "") {
      case "repo": {
        const [o, n, more] = value.split("/");
        if (!o || !n || more !== undefined || repo) throw new GraphQLError("a search here names one repository: `repo:<owner>/<name>`", "UNPROCESSABLE");
        repo = [o, n];
        break;
      }
      case "is":
      case "type":
      case "state":
        if (value === "issue") kind = "issue";
        else if (value === "pr" || value === "pull-request") kind = "pull";
        else if (["open", "closed", "merged"].includes(value)) states = [value];
        else if (value === "unmerged") states = ["open", "closed"];
        else throw new GraphQLError(`\`${w.slice(0, 64)}\` is not answered in a search here`, "UNPROCESSABLE");
        break;
      case "label":
        once_("label");
        break;
      case "author":
        once_("by");
        break;
      case "assignee":
        once_("assignee");
        break;
      case "sort":
        if (value === "created-desc") desc = true;
        else if (value === "created-asc") desc = false;
        else throw new GraphQLError("a search here is in the order issues were opened: `sort:created-desc` or `sort:created-asc`", "UNPROCESSABLE");
        break;
      case "archived":
        if (value !== "false") throw new GraphQLError(`\`${w}\` is not answered in a search here`, "UNPROCESSABLE");
        break;
      default:
        throw new GraphQLError(`\`${w.slice(0, 64)}\` is not answered in a search here: it names a repository (\`repo:\`), \`is:issue\` or \`is:pr\`, a state, a \`label:\`, an \`author:\`, an \`assignee:\` and a \`sort:\``, "UNPROCESSABLE");
    }
  }
  if (!repo) throw new GraphQLError("a search here names its repository: `repo:<owner>/<name>`", "UNPROCESSABLE");
  const r = await a.repo(repo[0], repo[1]);
  return list(a, r, kind, { first: args.first ?? args.last, after: args.after }, { ...q, states: states ?? (kind === "issue" ? ["open", "closed"] : ["open", "closed", "merged"]), desc });
}

// --- Writes ------------------------------------------------------------------------------------

/// The repository and number an id of an issue or a pull request names.
async function subject(a: Ask, id: unknown, kinds = ["I", "PR"]) {
  const { kind, parts } = fromId(id, kinds);
  const [owner, name, number] = parts;
  const r = await a.repo(owner, name, "comment");
  const it = await a.item(r, number);
  if ((kind === "I") !== (it.kind === "issue")) throw new GraphQLError(`Could not resolve to a node with the global id of '${String(id).slice(0, 128)}'`, "NOT_FOUND");
  return { r, it };
}

async function labelNames(r: RepoAt, ids: unknown): Promise<string[]> {
  if (ids === null || ids === undefined) return [];
  if (!Array.isArray(ids) || ids.length > 100) throw new GraphQLError("labels are a list of at most 100 ids", "UNPROCESSABLE");
  return ids.map((id) => {
    const { parts } = fromId(id, ["LA"]);
    if (parts[0] !== r.owner || parts[1] !== r.name) throw new GraphQLError("a label is one of the repository's own", "UNPROCESSABLE");
    return line("a label", parts[2]);
  });
}
function userNames(ids: unknown): string[] {
  if (ids === null || ids === undefined) return [];
  if (!Array.isArray(ids) || ids.length > 100) throw new GraphQLError("assignees are a list of at most 100 ids", "UNPROCESSABLE");
  return ids.map((id) => line("an assignee", fromId(id, ["U"]).parts[0]));
}

const event = (it: CommItem, kind: string, headers: [string, string][] = [], body = ""): [string, Uint8Array] => [`${it.dir}/${ulid()}.md`, fileOf([["kind", kind], ...headers], body)];
const input = (args: Record<string, unknown>) => {
  const i = args.input;
  if (typeof i !== "object" || i === null || Array.isArray(i)) throw new GraphQLError("`input` is an object", "UNPROCESSABLE");
  return i as Record<string, unknown>;
};
const nothing = (i: Record<string, unknown>, keys: string[]) => {
  for (const k of keys) {
    const v = i[k];
    if (v !== null && v !== undefined && !(Array.isArray(v) && v.length === 0)) throw new GraphQLError(`\`${k}\` is not kept here: an issue on \`comm\` has no milestones and no projects`, "UNPROCESSABLE");
  }
};

/// The files that change an item's labels and assignees to those named, from what it has.
function sets(it: CommItem, labels: string[] | null, assignees: string[] | null): [string, Uint8Array][] {
  const out: [string, Uint8Array][] = [];
  if (labels !== null) {
    for (const n of labels) if (!it.labels.includes(n)) out.push(event(it, "label", [["name", n]]));
    for (const n of it.labels) if (!labels.includes(n)) out.push(event(it, "unlabel", [["name", n]]));
  }
  if (assignees !== null) {
    for (const n of assignees) if (!it.assignees.includes(n)) out.push(event(it, "assign", [["who", n]]));
    for (const n of it.assignees) if (!assignees.includes(n)) out.push(event(it, "unassign", [["who", n]]));
  }
  return out;
}

async function fresh(a: Ask, r: RepoAt, number: number) {
  return itemObject(a, r, await a.item(r, number));
}

/// Open one: `open.md`, and in the same commit its labels and assignees.
async function open(a: Ask, i: Record<string, unknown>, kind: "issue" | "pull") {
  const { parts } = fromId(i.repositoryId, ["R"]);
  const r = await a.repo(parts[0], parts[1], "comment");
  const title = line("A title", i.title);
  const headers: [string, string][] = [["kind", "open"], ["title", title]];
  if (kind === "pull") {
    const head = line("`headRefName`", i.headRefName, 256);
    if (head.includes(":")) throw new GraphQLError("a pull request here is between two refs of the same repository: `headRefName` names one of its refs", "UNPROCESSABLE");
    headers.push(["head", head], ["base", line("`baseRefName`", i.baseRefName, 256)]);
    if (i.draft === true) throw new GraphQLError("a pull request here is not a draft", "UNPROCESSABLE");
  }
  // Not on a ref that keeps no issues: there the push would land as any file, number nothing,
  // and leave the ref with a commit, so that the rule could no longer be set on it. The push
  // itself is held to the rule too, as it may be taken away on the way (`land`).
  if ((await r.stub.rule(GH_REF)) !== "comm") throw notKept(r);
  const dir = `${kind === "issue" ? "issues" : "pulls"}/${ulid()}`;
  const it = { dir, labels: [], assignees: [] } as unknown as CommItem;
  const files: [string, Uint8Array][] = [[`${dir}/open.md`, fileOf(headers, text("A body", i.body))], ...sets(it, await labelNames(r, i.labelIds), userNames(i.assigneeIds))];
  const numbers = await a.land(r, files, `open ${kind}: ${title}`);
  const number = numbers[`${dir}/open.md`];
  if (number === undefined) throw new Error("the push landed and said no number");
  return fresh(a, r, number);
}

async function edit(a: Ask, id: unknown, i: Record<string, unknown>, kinds: string[]) {
  const { r, it } = await subject(a, id, kinds);
  const files: [string, Uint8Array][] = [];
  const titled = i.title !== undefined && i.title !== null;
  const bodied = i.body !== undefined && i.body !== null;
  if (titled || bodied) {
    const headers: [string, string][] = [["of", "open.md"]];
    if (titled) headers.push(["title", line("A title", i.title)]);
    if (!bodied) headers.push(["body", "kept"]);
    files.push(event(it, "edit", headers, bodied ? text("A body", i.body) : ""));
  }
  files.push(...sets(it, i.labelIds === undefined || i.labelIds === null ? null : await labelNames(r, i.labelIds), i.assigneeIds === undefined || i.assigneeIds === null ? null : userNames(i.assigneeIds)));
  if (i.state === "CLOSED" && it.state === "open") files.push(event(it, "close", reasonOf(i.stateReason)));
  else if (i.stateReason !== undefined && i.stateReason !== null) throw new GraphQLError(`a reason is said as #${it.number} is closed, and it is ${it.state === "open" ? "not being closed" : "closed already"}`, "UNPROCESSABLE");
  else if (i.state === "OPEN" && it.state === "closed") files.push(event(it, "reopen"));
  else if (i.state !== undefined && i.state !== null && !["OPEN", "CLOSED"].includes(i.state as string)) throw new GraphQLError("`state` is OPEN or CLOSED", "UNPROCESSABLE");
  if (i.baseRefName !== undefined && i.baseRefName !== null && i.baseRefName !== it.base) throw new GraphQLError("a pull request's base is the one it was opened with here", "UNPROCESSABLE");
  if (files.length > 0) await a.land(r, files, `edit ${it.kind} #${it.number}`);
  return fresh(a, r, it.number);
}

/// The header of a close for the reason given, if one is.
function reasonOf(reason: unknown): [string, string][] {
  if (reason === undefined || reason === null) return [];
  if (!["COMPLETED", "NOT_PLANNED", "DUPLICATE"].includes(reason as string)) throw new GraphQLError("`stateReason` is COMPLETED, NOT_PLANNED or DUPLICATE", "UNPROCESSABLE");
  return [["reason", (reason as string).toLowerCase().replaceAll("_", "-")]];
}

async function closeOrReopen(a: Ask, id: unknown, kinds: string[], close: boolean, reason?: unknown) {
  const { r, it } = await subject(a, id, kinds);
  if (it.state === "merged") throw new GraphQLError(`#${it.number} is merged`, "UNPROCESSABLE");
  const headers = close ? reasonOf(reason) : [];
  if ((close && it.state === "open") || (!close && it.state === "closed")) await a.land(r, [event(it, close ? "close" : "reopen", headers)], `${close ? "close" : "reopen"} #${it.number}`);
  return fresh(a, r, it.number);
}

/// Merged by promotion (`docs/comm.md`, "Merging"): the newest candidate pinned for the pull
/// request is promoted with the asking key, and the server lands the `merge` on `comm` in the same
/// step. Only as its head is, commit for commit: a squash or a rebase would land commits no check
/// saw, and a message would be a commit of the server's own on the base.
async function merge(a: Ask, i: Record<string, unknown>) {
  const { kind, parts } = fromId(i.pullRequestId, ["PR"]);
  const r = await a.repo(parts[0], parts[1]);
  const it = await a.item(r, parts[2]);
  if (kind !== "PR" || it.kind !== "pull") throw new GraphQLError(`Could not resolve to a node with the global id of '${String(i.pullRequestId).slice(0, 128)}'`, "NOT_FOUND");
  if (it.state !== "open") throw new GraphQLError(`#${it.number} is ${it.state}: only an open pull request is merged`, "UNPROCESSABLE");
  if (i.mergeMethod !== undefined && i.mergeMethod !== null && i.mergeMethod !== "MERGE")
    throw new GraphQLError(`\`${it.base}\` takes the commits of \`${it.head}\` as its head is, commit for commit (MERGE): a squash or a rebase would land commits no check saw`, "UNPROCESSABLE");
  for (const k of ["commitHeadline", "commitBody", "authorEmail"]) {
    const v = i[k];
    if (v !== undefined && v !== null && v !== "") throw new GraphQLError(`\`${k}\` is not taken: merging here lands the commits that were checked and writes no commit of its own`, "UNPROCESSABLE");
  }
  const c = await r.stub.candidateFor(it.number);
  if (!c) throw new GraphQLError(`no candidate is pinned for #${it.number}: pin one (\`nv pr pin\`), have it checked, and merge again`, "UNPROCESSABLE");
  if (i.expectedHeadOid !== undefined && i.expectedHeadOid !== null && i.expectedHeadOid !== c.commit)
    throw new GraphQLError(`the candidate pinned for #${it.number} is ${c.commit}, not ${String(i.expectedHeadOid).slice(0, 64)}`, "UNPROCESSABLE");
  const promoted = await a.host.self(
    new Request(`https://nv.internal/${encodeURIComponent(r.owner)}/${encodeURIComponent(r.name)}/promote/${c.candidate}`, {
      method: "POST",
      headers: { authorization: `Bearer ${a.who.key}` },
    }),
  );
  const said = (await promoted.json().catch(() => ({}))) as { error?: string };
  if (promoted.status !== 200) throw new GraphQLError(said.error ?? `the promotion was refused (${promoted.status})`, promoted.status === 403 ? "FORBIDDEN" : "UNPROCESSABLE");
  return { pullRequest: await fresh(a, r, it.number), clientMutationId: i.clientMutationId ?? null };
}

async function labelsChange(a: Ask, args: Record<string, unknown>, on: boolean) {
  const i = input(args);
  const { r, it } = await subject(a, i.labelableId);
  const names = await labelNames(r, i.labelIds);
  const files = names.filter((n) => it.labels.includes(n) !== on).map((n) => event(it, on ? "label" : "unlabel", [["name", n]]));
  if (files.length > 0) await a.land(r, files, `${on ? "label" : "unlabel"} #${it.number}`);
  return { labelable: await fresh(a, r, it.number), clientMutationId: i.clientMutationId ?? null };
}

async function assigneesChange(a: Ask, args: Record<string, unknown>, on: boolean) {
  const i = input(args);
  const { r, it } = await subject(a, i.assignableId);
  const files = userNames(i.assigneeIds)
    .filter((n) => it.assignees.includes(n) !== on)
    .map((n) => event(it, on ? "assign" : "unassign", [["who", n]]));
  if (files.length > 0) await a.land(r, files, `${on ? "assign" : "unassign"} #${it.number}`);
  return { assignable: await fresh(a, r, it.number), clientMutationId: i.clientMutationId ?? null };
}

/// A comment's id, and the item and file it names.
async function commentOf(a: Ask, id: unknown) {
  const { parts } = fromId(id, ["IC"]);
  const [owner, name, number, file] = parts;
  const r = await a.repo(owner, name, "comment");
  const full = await a.full(r, number as number);
  const f = full.comments.find((c) => c.name === file);
  if (!f) throw new GraphQLError(`Could not resolve to a node with the global id of '${String(id).slice(0, 128)}'`, "NOT_FOUND");
  return { r, full, f };
}

const refuse = (why: string) => () => {
  throw new GraphQLError(why, "UNPROCESSABLE");
};

const mutations: Record<string, FieldDef> = {
  createIssue: {
    type: "CreateIssuePayload",
    args: ["input"],
    resolve: async (_p, args, a: Ask) => {
      const i = input(args);
      nothing(i, ["milestoneId", "projectIds", "projectV2Ids"]);
      return { issue: await open(a, i, "issue"), clientMutationId: i.clientMutationId ?? null };
    },
  },
  createPullRequest: {
    type: "CreatePullRequestPayload",
    args: ["input"],
    resolve: async (_p, args, a: Ask) => {
      const i = input(args);
      if (i.headRepositoryId !== undefined && i.headRepositoryId !== null && i.headRepositoryId !== i.repositoryId) throw new GraphQLError("a pull request here is between two refs of the same repository", "UNPROCESSABLE");
      return { pullRequest: await open(a, i, "pull"), clientMutationId: i.clientMutationId ?? null };
    },
  },
  addComment: {
    type: "AddCommentPayload",
    args: ["input"],
    resolve: async (_p, args, a: Ask) => {
      const i = input(args);
      const { r, it } = await subject(a, i.subjectId);
      const file = event(it, "comment", [], text("A body", i.body));
      await a.land(r, [file], `comment #${it.number}`);
      const full = await new Ask(a.host, a.who, a.origin).full(r, it.number);
      const name = file[0].split("/").pop()!.replace(/\.md$/, "");
      const node = commentObject(a, r, full, full.comments.find((c) => c.name === name)!);
      return { commentEdge: { node, cursor: name }, subject: itemObject(a, r, full.item), timelineEdge: { node }, clientMutationId: i.clientMutationId ?? null };
    },
  },
  updateIssueComment: {
    type: "UpdateIssueCommentPayload",
    args: ["input"],
    resolve: async (_p, args, a: Ask) => {
      const i = input(args);
      const { r, full, f } = await commentOf(a, i.id);
      await a.land(r, [event(full.item, "edit", [["of", `${f.name}.md`]], text("A body", i.body))], `edit a comment of #${full.item.number}`);
      const now = await new Ask(a.host, a.who, a.origin).full(r, full.item.number);
      return { issueComment: commentObject(a, r, now, now.comments.find((c) => c.name === f.name)!), clientMutationId: i.clientMutationId ?? null };
    },
  },
  minimizeComment: {
    type: "MinimizeCommentPayload",
    args: ["input"],
    resolve: async (_p, args, a: Ask) => {
      const i = input(args);
      const { r, full, f } = await commentOf(a, i.subjectId);
      const reason = typeof i.classifier === "string" && /^[A-Z_]{1,32}$/.test(i.classifier) ? [["reason", i.classifier.toLowerCase().replaceAll("_", "-")] as [string, string]] : [];
      await a.land(r, [event(full.item, "hide", [["of", `${f.name}.md`], ...reason])], `hide a comment of #${full.item.number}`);
      const now = await new Ask(a.host, a.who, a.origin).full(r, full.item.number);
      return { minimizedComment: commentObject(a, r, now, now.comments.find((c) => c.name === f.name)!), clientMutationId: i.clientMutationId ?? null };
    },
  },
  closeIssue: {
    type: "CloseIssuePayload",
    args: ["input"],
    resolve: async (_p, args, a: Ask) => {
      const i = input(args);
      if (i.duplicateIssueId !== undefined && i.duplicateIssueId !== null) throw new GraphQLError("which issue one duplicates is not kept here", "UNPROCESSABLE");
      return { issue: await closeOrReopen(a, i.issueId, ["I"], true, i.stateReason), clientMutationId: i.clientMutationId ?? null };
    },
  },
  reopenIssue: {
    type: "ReopenIssuePayload",
    args: ["input"],
    resolve: async (_p, args, a: Ask) => {
      const i = input(args);
      return { issue: await closeOrReopen(a, i.issueId, ["I"], false), clientMutationId: i.clientMutationId ?? null };
    },
  },
  closePullRequest: {
    type: "ClosePullRequestPayload",
    args: ["input"],
    resolve: async (_p, args, a: Ask) => {
      const i = input(args);
      return { pullRequest: await closeOrReopen(a, i.pullRequestId, ["PR"], true), clientMutationId: i.clientMutationId ?? null };
    },
  },
  reopenPullRequest: {
    type: "ReopenPullRequestPayload",
    args: ["input"],
    resolve: async (_p, args, a: Ask) => {
      const i = input(args);
      return { pullRequest: await closeOrReopen(a, i.pullRequestId, ["PR"], false), clientMutationId: i.clientMutationId ?? null };
    },
  },
  updateIssue: {
    type: "UpdateIssuePayload",
    args: ["input"],
    resolve: async (_p, args, a: Ask) => {
      const i = input(args);
      nothing(i, ["milestoneId", "projectIds"]);
      return { issue: await edit(a, i.id, i, ["I"]), clientMutationId: i.clientMutationId ?? null };
    },
  },
  updatePullRequest: {
    type: "UpdatePullRequestPayload",
    args: ["input"],
    resolve: async (_p, args, a: Ask) => {
      const i = input(args);
      nothing(i, ["milestoneId", "projectIds"]);
      return { pullRequest: await edit(a, i.pullRequestId, i, ["PR"]), clientMutationId: i.clientMutationId ?? null };
    },
  },
  addLabelsToLabelable: { type: "AddLabelsToLabelablePayload", args: ["input"], resolve: (_p, args, a: Ask) => labelsChange(a, args, true) },
  removeLabelsFromLabelable: { type: "RemoveLabelsFromLabelablePayload", args: ["input"], resolve: (_p, args, a: Ask) => labelsChange(a, args, false) },
  addAssigneesToAssignable: { type: "AddAssigneesToAssignablePayload", args: ["input"], resolve: (_p, args, a: Ask) => assigneesChange(a, args, true) },
  removeAssigneesFromAssignable: { type: "RemoveAssigneesFromAssignablePayload", args: ["input"], resolve: (_p, args, a: Ask) => assigneesChange(a, args, false) },
  addPullRequestReview: {
    type: "AddPullRequestReviewPayload",
    args: ["input"],
    resolve: async (_p, args, a: Ask) => {
      const i = input(args);
      const { r, it } = await subject(a, i.pullRequestId, ["PR"]);
      const verdict = { APPROVE: "approve", REQUEST_CHANGES: "request-changes", COMMENT: "comment" }[i.event as string];
      if (!verdict) throw new GraphQLError("a review here is submitted with its `event`: APPROVE, REQUEST_CHANGES or COMMENT", "UNPROCESSABLE");
      if (i.comments !== undefined && i.comments !== null && !(Array.isArray(i.comments) && i.comments.length === 0)) throw new GraphQLError("comments on lines of a diff are not kept here", "UNPROCESSABLE");
      if (i.threads !== undefined && i.threads !== null && !(Array.isArray(i.threads) && i.threads.length === 0)) throw new GraphQLError("comments on lines of a diff are not kept here", "UNPROCESSABLE");
      // A review is of a commit: the one named, or where the head is now.
      let commit = typeof i.commitOID === "string" ? i.commitOID : (await r.stub.head(it.head!))?.tip;
      if (!commit || !/^[0-9a-f]{64}$/.test(commit)) throw new GraphQLError(`a review here is of a commit of \`${it.head}\`, named by its id of 64 hex digits`, "UNPROCESSABLE");
      const file = event(it, "review", [["verdict", verdict], ["commit", commit]], text("A body", i.body));
      await a.land(r, [file], `review #${it.number}`);
      const full = await new Ask(a.host, a.who, a.origin).full(r, it.number);
      const name = file[0].split("/").pop()!.replace(/\.md$/, "");
      return { pullRequestReview: reviewObject(a, r, full, full.reviews.find((f) => f.name === name)!), clientMutationId: i.clientMutationId ?? null };
    },
  },
  mergePullRequest: { type: "MergePullRequestPayload", args: ["input"], resolve: (_p, args, a: Ask) => merge(a, input(args)) },
  enablePullRequestAutoMerge: { type: "MergePullRequestPayload", args: ["input"], resolve: refuse("a pull request here is merged when its candidate is promoted, not on its own when checks pass: pin one (`nv pr pin`) and merge it once a check passed") },
  markPullRequestReadyForReview: { type: "UpdatePullRequestPayload", args: ["input"], resolve: refuse("a pull request here is never a draft") },
  convertPullRequestToDraft: { type: "UpdatePullRequestPayload", args: ["input"], resolve: refuse("a pull request here is never a draft") },
  deleteIssue: { type: "DeleteIssuePayload", args: ["input"], resolve: refuse("nothing on `comm` is removed: close it, or hide a comment") },
  deleteIssueComment: { type: "DeleteIssuePayload", args: ["input"], resolve: refuse("nothing on `comm` is removed: hide the comment (`minimizeComment`)") },
  requestReviews: { type: "UpdatePullRequestPayload", args: ["input"], resolve: refuse("review requests are not kept here") },
  lockLockable: { type: "LockLockablePayload", args: ["input"], resolve: refuse("an issue here is not locked") },
  unlockLockable: { type: "UnlockLockablePayload", args: ["input"], resolve: refuse("an issue here is not locked") },
  transferIssue: { type: "UpdateIssuePayload", args: ["input"], resolve: refuse("an issue here stays in its repository") },
  pinIssue: { type: "UpdateIssuePayload", args: ["input"], resolve: refuse("an issue here is not pinned") },
  unpinIssue: { type: "UpdateIssuePayload", args: ["input"], resolve: refuse("an issue here is not pinned") },
};

// --- The schema --------------------------------------------------------------------------------

const S = (type: string, ...args: string[]): FieldDef => ({ type, ...(args.length > 0 ? { args } : {}) });
const fields = (names: string[], type = "String") => Object.fromEntries(names.map((n) => [n, S(type)]));
const PAGE = ["first", "last", "after", "before"];
const connection = (node: string, extra: Record<string, FieldDef> = {}) => ({
  fields: { nodes: S(`[${node}]`), edges: S(`[${node}Edge]`), pageInfo: S("PageInfo"), totalCount: S("Int"), ...extra },
});
const edge = (node: string) => ({ fields: { node: S(node), cursor: S("String") } });

const shared: Record<string, FieldDef> = {
  ...fields(["id", "databaseId", "fullDatabaseId", "title", "url", "resourcePath", "state", "createdAt", "updatedAt", "closedAt", "lastEditedAt", "body", "bodyText", "authorAssociation", "activeLockReason"]),
  number: S("Int"),
  closed: S("Boolean"),
  locked: S("Boolean"),
  includesCreatedEdit: S("Boolean"),
  viewerDidAuthor: S("Boolean"),
  viewerCanUpdate: S("Boolean"),
  author: S("Actor"),
  editor: S("Actor"),
  labels: S("LabelConnection", ...PAGE, "orderBy"),
  assignees: S("UserConnection", ...PAGE),
  assignedActors: S("UserConnection", ...PAGE),
  comments: S("IssueCommentConnection", ...PAGE, "orderBy"),
  milestone: S("Milestone"),
  projectCards: S("ProjectCardConnection", ...PAGE, "archivedStates"),
  projectItems: S("ProjectV2ItemConnection", ...PAGE, "includeArchived"),
  reactionGroups: S("[ReactionGroup]"),
  repository: S("Repository"),
};

export const SCHEMA: Schema = {
  query: "Query",
  mutation: "Mutation",
  types: {
    Query: {
      fields: {
        repository: { type: "Repository", args: ["owner", "name", "followRenames"], resolve: async (_p, args, a: Ask) => repoObject(a, await a.repo(args.owner, args.name)) },
        viewer: {
          type: "User",
          resolve: async (_p, _args, a: Ask) => ({ ...user(a, await a.viewer()), isViewer: true }),
        },
        node: {
          type: "Node",
          args: ["id"],
          resolve: async (_p, args, a: Ask) => {
            const { kind, parts } = fromId(args.id, ["I", "PR", "R"]);
            const r = await a.repo(parts[0], parts[1]);
            if (kind === "R") return repoObject(a, r);
            const it = await a.item(r, parts[2]);
            if ((kind === "I") !== (it.kind === "issue")) throw new GraphQLError(`Could not resolve to a node with the global id of '${String(args.id).slice(0, 128)}'`, "NOT_FOUND");
            return itemObject(a, r, it);
          },
        },
        search: { type: "SearchResultItemConnection", args: [...PAGE, "type", "query"], resolve: (_p, args, a: Ask, info) => search(a, paged(args, info)) },
        __type: {
          type: "__Type",
          args: ["name"],
          resolve: (_p, args) => {
            const name = args.name as string;
            if (name === "SearchType") return { name, kind: "ENUM", fields: null, enumValues: ["ISSUE"].map((n) => ({ name: n })) };
            const t = SCHEMA.types[name];
            if (!t || name.startsWith("__")) return null;
            return {
              name,
              kind: t.possible ? "INTERFACE" : "OBJECT",
              fields: Object.entries(t.fields).map(([n, f]) => ({ name: n, args: (f.args ?? []).map((x) => ({ name: x })) })),
              enumValues: null,
            };
          },
        },
      },
    },
    Mutation: { fields: mutations },
    __Type: { fields: { name: S("String"), kind: S("String"), fields: S("[__Field]", "includeDeprecated"), enumValues: S("[__EnumValue]", "includeDeprecated") } },
    __Field: { fields: { name: S("String"), args: S("[__InputValue]") } },
    __InputValue: { fields: { name: S("String") } },
    __EnumValue: { fields: { name: S("String") } },
    Node: { fields: { id: S("ID") }, possible: ["Issue", "PullRequest", "Repository", "User", "Label", "IssueComment", "PullRequestReview"] },
    Actor: { fields: fields(["login", "url", "avatarUrl", "resourcePath"]), possible: ["User"] },
    RepositoryOwner: { fields: fields(["id", "login", "url", "avatarUrl", "resourcePath"]), possible: ["User"] },
    IssueOrPullRequest: { fields: {}, possible: ["Issue", "PullRequest"] },
    SearchResultItem: { fields: {}, possible: ["Issue", "PullRequest"] },
    Labelable: { fields: { labels: S("LabelConnection", ...PAGE, "orderBy") }, possible: ["Issue", "PullRequest"] },
    Assignable: { fields: { assignees: S("UserConnection", ...PAGE) }, possible: ["Issue", "PullRequest"] },
    Comment: { fields: fields(["id", "body", "createdAt"]), possible: ["Issue", "PullRequest", "IssueComment", "PullRequestReview"] },
    User: { fields: { ...fields(["id", "databaseId", "login", "name", "email", "company", "url", "avatarUrl", "resourcePath"]), isViewer: S("Boolean") } },
    Repository: {
      fields: {
        ...fields(["id", "databaseId", "name", "nameWithOwner", "url", "sshUrl", "description", "homepageUrl", "visibility", "viewerPermission"]),
        ...fields(["hasIssuesEnabled", "hasWikiEnabled", "hasProjectsEnabled", "hasDiscussionsEnabled", "isPrivate", "isArchived", "isFork", "isEmpty", "isMirror", "isTemplate", "isInOrganization", "viewerCanAdminister", "mergeCommitAllowed", "rebaseMergeAllowed", "squashMergeAllowed", "deleteBranchOnMerge"], "Boolean"),
        owner: S("RepositoryOwner"),
        defaultBranchRef: S("Ref"),
        parent: S("Repository"),
        templateRepository: S("Repository"),
        issue: S("Issue", "number"),
        pullRequest: S("PullRequest", "number"),
        issueOrPullRequest: S("IssueOrPullRequest", "number"),
        issues: S("IssueConnection", ...PAGE, "states", "labels", "filterBy", "orderBy"),
        pullRequests: S("PullRequestConnection", ...PAGE, "states", "labels", "headRefName", "baseRefName", "orderBy"),
        labels: S("LabelConnection", ...PAGE, "query", "orderBy"),
        label: S("Label", "name"),
        milestones: S("MilestoneConnection", ...PAGE, "states", "orderBy", "query"),
        projects: S("ProjectConnection", ...PAGE, "states", "orderBy"),
        projectsV2: S("ProjectV2Connection", ...PAGE, "query", "orderBy"),
        assignableUsers: S("UserConnection", ...PAGE, "query"),
        mentionableUsers: S("UserConnection", ...PAGE, "query"),
        pullRequestTemplates: S("[PullRequestTemplate]"),
        issueTemplates: S("[IssueTemplate]"),
      },
    },
    Ref: { fields: { ...fields(["id", "name", "prefix"]), target: S("GitObject") } },
    GitObject: { fields: { oid: S("GitObjectID") }, possible: ["Commit"] },
    // What a commit says is in the schema so that a query asking it is refused where it is asked,
    // in words (`commits(first: ...)`), rather than as fields that do not exist.
    Commit: {
      fields: {
        oid: S("GitObjectID"),
        statusCheckRollup: S("StatusCheckRollup"),
        ...fields(["messageHeadline", "messageBody", "committedDate", "authoredDate"]),
        authors: S("GitActorConnection", ...PAGE),
      },
    },
    GitActorConnection: connection("GitActor"),
    GitActorEdge: edge("GitActor"),
    GitActor: { fields: { ...fields(["name", "email"]), user: S("User") } },
    StatusCheckRollup: { fields: { state: S("String"), contexts: S("StatusCheckRollupContextConnection", ...PAGE) } },
    StatusCheckRollupContextConnection: connection("StatusCheckRollupContext"),
    StatusCheckRollupContextEdge: edge("StatusCheckRollupContext"),
    StatusCheckRollupContext: { fields: {}, possible: [] },
    Issue: {
      fields: { ...shared, stateReason: S("IssueStateReason"), isPinned: S("Boolean"), closedByPullRequestsReferences: S("PullRequestConnection", ...PAGE, "includeClosedPrs", "orderByState") },
    },
    PullRequest: {
      fields: {
        ...shared,
        ...fields(["headRefName", "baseRefName", "headRefOid", "baseRefOid", "mergedAt", "mergeable", "mergeStateStatus", "reviewDecision"]),
        ...fields(["isCrossRepository", "isDraft", "maintainerCanModify", "merged", "isInMergeQueue", "isMergeQueueEnabled"], "Boolean"),
        ...fields(["additions", "deletions", "changedFiles"], "Int"),
        headRef: S("Ref"),
        baseRef: S("Ref"),
        headRepository: S("Repository"),
        headRepositoryOwner: S("RepositoryOwner"),
        mergedBy: S("Actor"),
        mergeCommit: S("Commit"),
        potentialMergeCommit: S("Commit"),
        autoMergeRequest: S("AutoMergeRequest"),
        files: S("PullRequestChangedFileConnection", ...PAGE),
        commits: S("PullRequestCommitConnection", ...PAGE),
        reviews: S("PullRequestReviewConnection", ...PAGE, "states", "author"),
        latestReviews: S("PullRequestReviewConnection", ...PAGE),
        reviewRequests: S("ReviewRequestConnection", ...PAGE),
        closingIssuesReferences: S("IssueConnection", ...PAGE, "userLinkedOnly", "orderBy"),
      },
    },
    IssueComment: {
      fields: {
        ...fields(["id", "databaseId", "authorAssociation", "body", "bodyText", "createdAt", "updatedAt", "lastEditedAt", "publishedAt", "minimizedReason", "url"]),
        ...fields(["includesCreatedEdit", "isMinimized", "viewerDidAuthor", "viewerCanUpdate", "viewerCanDelete", "viewerCanMinimize", "viewerCanReact"], "Boolean"),
        author: S("Actor"),
        editor: S("Actor"),
        reactionGroups: S("[ReactionGroup]"),
      },
    },
    PullRequestReview: {
      fields: {
        ...fields(["id", "databaseId", "authorAssociation", "body", "bodyText", "state", "submittedAt", "createdAt", "url"]),
        includesCreatedEdit: S("Boolean"),
        author: S("Actor"),
        commit: S("Commit"),
        reactionGroups: S("[ReactionGroup]"),
      },
    },
    Label: { fields: { ...fields(["id", "name", "description", "color", "url"]), isDefault: S("Boolean") } },
    Milestone: { fields: { ...fields(["id", "title", "description", "dueOn", "state", "url"]), number: S("Int") } },
    AutoMergeRequest: { fields: { ...fields(["authorEmail", "commitBody", "commitHeadline", "mergeMethod", "enabledAt"]), enabledBy: S("Actor") } },
    ReactionGroup: { fields: { content: S("String"), users: S("ReactingUserConnection", ...PAGE) } },
    ReactingUserConnection: connection("User"),
    PageInfo: { fields: { ...fields(["hasNextPage", "hasPreviousPage"], "Boolean"), ...fields(["startCursor", "endCursor"]) } },
    IssueConnection: connection("Issue"),
    IssueEdge: edge("Issue"),
    PullRequestConnection: connection("PullRequest"),
    PullRequestEdge: edge("PullRequest"),
    SearchResultItemConnection: { fields: { nodes: S("[SearchResultItem]"), edges: S("[SearchResultItemEdge]"), pageInfo: S("PageInfo"), issueCount: S("Int") } },
    SearchResultItemEdge: edge("SearchResultItem"),
    LabelConnection: connection("Label"),
    LabelEdge: edge("Label"),
    UserConnection: connection("User"),
    UserEdge: edge("User"),
    IssueCommentConnection: connection("IssueComment"),
    IssueCommentEdge: edge("IssueComment"),
    PullRequestReviewConnection: connection("PullRequestReview"),
    PullRequestReviewEdge: edge("PullRequestReview"),
    PullRequestCommitConnection: connection("PullRequestCommit"),
    PullRequestCommitEdge: edge("PullRequestCommit"),
    PullRequestCommit: { fields: { id: S("ID"), commit: S("Commit") } },
    PullRequestChangedFileConnection: connection("PullRequestChangedFile"),
    PullRequestChangedFileEdge: edge("PullRequestChangedFile"),
    PullRequestChangedFile: { fields: { ...fields(["path", "changeType"]), ...fields(["additions", "deletions"], "Int") } },
    ReviewRequestConnection: connection("ReviewRequest"),
    ReviewRequestEdge: edge("ReviewRequest"),
    ReviewRequest: { fields: { requestedReviewer: S("RequestedReviewer") } },
    RequestedReviewer: { fields: {}, possible: ["User"] },
    MilestoneConnection: connection("Milestone"),
    MilestoneEdge: edge("Milestone"),
    ProjectCardConnection: connection("ProjectCard"),
    ProjectCardEdge: edge("ProjectCard"),
    ProjectCard: { fields: { project: S("Project"), column: S("ProjectColumn") } },
    Project: { fields: { ...fields(["id", "name", "body", "resourcePath"]), number: S("Int") } },
    ProjectColumn: { fields: { name: S("String") } },
    ProjectConnection: connection("Project"),
    ProjectEdge: edge("Project"),
    ProjectV2ItemConnection: connection("ProjectV2Item"),
    ProjectV2ItemEdge: edge("ProjectV2Item"),
    ProjectV2Item: { fields: { id: S("ID"), project: S("ProjectV2"), fieldValueByName: S("ProjectV2ItemFieldValue", "name") } },
    ProjectV2ItemFieldValue: { fields: {}, possible: [] },
    ProjectV2: { fields: { ...fields(["id", "title", "url", "resourcePath"]), number: S("Int"), closed: S("Boolean") } },
    ProjectV2Connection: connection("ProjectV2"),
    ProjectV2Edge: edge("ProjectV2"),
    PullRequestTemplate: { fields: fields(["body", "filename"]) },
    IssueTemplate: { fields: fields(["name", "title", "body", "about"]) },
    CreateIssuePayload: { fields: { issue: S("Issue"), clientMutationId: S("String") } },
    CreatePullRequestPayload: { fields: { pullRequest: S("PullRequest"), clientMutationId: S("String") } },
    AddCommentPayload: { fields: { commentEdge: S("IssueCommentEdge"), subject: S("Node"), timelineEdge: S("IssueCommentEdge"), clientMutationId: S("String") } },
    UpdateIssueCommentPayload: { fields: { issueComment: S("IssueComment"), clientMutationId: S("String") } },
    MinimizeCommentPayload: { fields: { minimizedComment: S("IssueComment"), clientMutationId: S("String") } },
    CloseIssuePayload: { fields: { issue: S("Issue"), clientMutationId: S("String") } },
    ReopenIssuePayload: { fields: { issue: S("Issue"), clientMutationId: S("String") } },
    UpdateIssuePayload: { fields: { issue: S("Issue"), clientMutationId: S("String") } },
    ClosePullRequestPayload: { fields: { pullRequest: S("PullRequest"), clientMutationId: S("String") } },
    ReopenPullRequestPayload: { fields: { pullRequest: S("PullRequest"), clientMutationId: S("String") } },
    UpdatePullRequestPayload: { fields: { pullRequest: S("PullRequest"), clientMutationId: S("String") } },
    MergePullRequestPayload: { fields: { pullRequest: S("PullRequest"), clientMutationId: S("String") } },
    AddLabelsToLabelablePayload: { fields: { labelable: S("Labelable"), clientMutationId: S("String") } },
    RemoveLabelsFromLabelablePayload: { fields: { labelable: S("Labelable"), clientMutationId: S("String") } },
    AddAssigneesToAssignablePayload: { fields: { assignable: S("Assignable"), clientMutationId: S("String") } },
    RemoveAssigneesFromAssignablePayload: { fields: { assignable: S("Assignable"), clientMutationId: S("String") } },
    AddPullRequestReviewPayload: { fields: { pullRequestReview: S("PullRequestReview"), clientMutationId: S("String") } },
    DeleteIssuePayload: { fields: { repository: S("Repository"), clientMutationId: S("String") } },
    Lockable: { fields: { id: S("ID"), locked: S("Boolean"), activeLockReason: S("String") }, possible: ["Issue", "PullRequest"] },
    LockLockablePayload: { fields: { lockedRecord: S("Lockable"), clientMutationId: S("String") } },
    UnlockLockablePayload: { fields: { unlockedRecord: S("Lockable"), clientMutationId: S("String") } },
  },
};

// --- The answers -------------------------------------------------------------------------------

const gh = (status: number, body: unknown, headers: Record<string, string> = {}) =>
  new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json; charset=utf-8", "x-github-media-type": "github.v3; format=json", ...headers } });
const message = (status: number, text: string) => gh(status, { message: text, documentation_url: "docs/comm.md" });

/// A request to `/api/...`: who asks, before anything they sent is read; then GraphQL or REST.
export async function ghAnswer(request: Request, url: URL, host: Host): Promise<Response> {
  const sent = request.headers.get("authorization") ?? "";
  const said = /^(?:token|Bearer) ([\x21-\x7e]{1,512})$/i.exec(sent);
  if (!said) return message(401, "Requires authentication: a key, as `GH_ENTERPRISE_TOKEN` (`Authorization: token <key>`)");
  const known = await host.who(said[1]!);
  if (!known.admin && !(await host.index.known(known.hash))) return message(401, "Bad credentials: this key opens nothing here");
  const who: Who = { ...known, key: said[1]! };
  const a = new Ask(host, who, `${url.protocol}//${url.host}`);
  const path = url.pathname;
  if (path === "/api/graphql") {
    if (request.method !== "POST") return message(405, "GraphQL is asked with POST");
    let asked: { query?: unknown; variables?: unknown; operationName?: unknown };
    try {
      asked = JSON.parse(new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(await host.body(request, GRAPHQL_MAX)));
    } catch (error) {
      if (error instanceof Error && "status" in error) return message((error as { status: number }).status, error.message);
      return message(400, "Problems parsing JSON");
    }
    if (typeof asked !== "object" || asked === null || typeof asked.query !== "string") return message(400, "A GraphQL request is a JSON object with a `query`");
    const operation = typeof asked.operationName === "string" && asked.operationName !== "" ? asked.operationName : null;
    return gh(200, await execute(SCHEMA, asked.query, asked.variables, operation, a));
  }
  if (path === "/api/v3" || path.startsWith("/api/v3/")) return rest(a, request, path.slice("/api/v3".length) || "/", url, host);
  return message(404, "Not Found: `gh` is answered at /api/v3/ and /api/graphql");
}

// REST, as GitHub's v3 gives issues, comments and pull requests.

async function issueJson(a: Ask, r: RepoAt, it: CommItem, body?: string) {
  const pull = it.kind === "pull";
  const html = `${a.origin}/${r.full}/${pull ? "pull" : "issues"}/${it.number}`;
  const api = `${a.origin}/api/v3/repos/${r.full}/issues/${it.number}`;
  return {
    url: api,
    html_url: html,
    node_id: nodeId(pull ? "PR" : "I", [r.owner, r.name, it.number]),
    number: it.number,
    title: it.title,
    user: userJson(a, it.by),
    labels: it.labels.map((n) => ({ name: n, color: "ededed", description: null, default: false, node_id: nodeId("LA", [r.owner, r.name, n]) })),
    state: it.state === "open" ? "open" : "closed",
    state_reason: it.kind === "issue" && it.state === "closed" ? (it.reason ?? "completed").replaceAll("-", "_") : null,
    locked: false,
    assignees: it.assignees.map((n) => userJson(a, n)),
    assignee: it.assignees[0] ? userJson(a, it.assignees[0]) : null,
    milestone: null,
    comments: it.comments,
    created_at: iso(it.at),
    updated_at: iso(it.changed),
    closed_at: it.state === "open" ? null : iso(it.closedAt),
    author_association: it.by === "server" ? "OWNER" : "COLLABORATOR",
    body: body ?? (await a.full(r, it.number)).body,
    ...(pull ? { pull_request: { url: `${a.origin}/api/v3/repos/${r.full}/pulls/${it.number}`, html_url: html, merged_at: it.state === "merged" ? iso(it.closedAt) : null } } : {}),
  };
}

/// The page a REST listing is asked for: whole numbers, `per_page` up to `most`. A page past any a
/// listing could have is still a page, and empty.
function pageOf(url: URL, most: number): { per: number; page: number } | Response {
  const whole = (name: string, otherwise: number) => {
    const said = url.searchParams.get(name);
    if (said === null) return otherwise;
    return /^[0-9]{1,30}$/.test(said) && Number(said) >= 1 ? Number(said) : null;
  };
  const per = whole("per_page", 30);
  const page = whole("page", 1);
  if (per === null || page === null) return message(422, "`per_page` and `page` are each a whole number, 1 or more");
  return { per: Math.min(per, most), page: Math.min(page, PAGE_FAR) };
}
/// A page no listing reaches: past it, every page is as empty as this one.
const PAGE_FAR = 2 ** 31;

function userJson(a: Ask, login: string) {
  return { login, id: null, node_id: nodeId("U", [login]), type: "User", site_admin: false, html_url: `${a.origin}/${login}` };
}

/// A pull request over REST; `whole`, as one is read alone, with how many lines and files it
/// changes (not of each one listed, as GitHub's lists have them not).
async function pullJson(a: Ask, r: RepoAt, it: CommItem, whole = false) {
  const issue = await issueJson(a, r, it);
  const side = async (ref: string) => ({ label: `${r.owner}:${ref}`, ref, sha: (await r.stub.head(ref))?.tip ?? null, user: userJson(a, r.owner), repo: { full_name: r.full, name: r.name } });
  return {
    ...issue,
    url: `${a.origin}/api/v3/repos/${r.full}/pulls/${it.number}`,
    issue_url: issue.url,
    head: await side(it.head!),
    base: await side(it.base!),
    draft: false,
    merged: it.state === "merged",
    merged_at: it.state === "merged" ? iso(it.closedAt) : null,
    merge_commit_sha: null,
    requested_reviewers: [],
    ...(await (async () => {
      if (!whole) return {};
      const d = await a.diff(r, it);
      // How many commits, as Git's `base..head` counts them (hundred and first round: not said).
      // The diff went over them already; they are counted apart only where it was refused.
  const counted = d instanceof Refused ? await a.ahead(r, it) : d.walked;
      const commits = counted instanceof Refused ? null : counted;
      return d instanceof Refused ? { additions: null, deletions: null, changed_files: null, commits } : { additions: d.additions, deletions: d.deletions, changed_files: d.files.length, commits };
    })()),
  };
}

async function rest(a: Ask, request: Request, path: string, url: URL, host: Host): Promise<Response> {
  const method = request.method;
  // A diff or a patch of a pull request is asked for by what is accepted, and answered of a pull
  // request alone; no JSON is answered in place of either.
  const accept = request.headers.get("accept") ?? "";
  const asked = /patch/.test(accept) ? "patch" : /diff/.test(accept) ? "diff" : null;
  if (asked !== null && !(method === "GET" && /^\/repos\/[^/]+\/[^/]+\/pulls\/[1-9][0-9]{0,15}\/?$/.test(path))) return message(406, `a ${asked} is answered here of a pull request alone: \`GET /repos/<owner>/<repo>/pulls/<number>\``);
  try {
    if (path === "/meta" && method === "GET") return gh(200, { installed_version: GHES_VERSION, verifiable_password_authentication: false });
    // The root is where `gh auth status` reads a token's scopes from. A key has no OAuth
    // scopes, and an answer without the header is what tells `gh` not to look for them.
    if ((path === "" || path === "/") && method === "GET") return gh(200, { current_user_url: `${a.origin}/api/v3/user` });
    if (path === "/user" && method === "GET") return gh(200, userJson(a, await a.viewer()));
    const m = /^\/repos\/([^/]+)\/([^/]+)(?:\/(issues|pulls)(?:\/([1-9][0-9]{0,15})(?:\/(comments|files|commits))?)?)?\/?$/.exec(path);
    if (!m) return message(404, `Not Found: \`${path.slice(0, 128)}\` is not answered here`);
    const [, owner, name, area, num, sub] = m;
    const r = await a.repo(decodeURIComponent(owner!), decodeURIComponent(name!), method === "GET" ? "read" : "comment");
    if (!area) {
      if (method !== "GET") return message(405, "a repository is read here");
      return gh(200, { id: null, node_id: nodeId("R", [r.owner, r.name]), name: r.name, full_name: r.full, private: true, owner: userJson(a, r.owner), html_url: `${a.origin}/${r.full}`, has_issues: (await r.stub.rule(GH_REF)) === "comm", default_branch: "main", permissions: { admin: r.may === "admin", push: r.may === "admin" || enough(r.may, "write"), pull: true } });
    }
    if (!num) {
      if (method === "POST" && area === "issues") {
        const i = await restBody(request, host);
        const repositoryId = nodeId("R", [r.owner, r.name]);
        const labels = i.labels === undefined ? [] : Array.isArray(i.labels) ? i.labels.map((n: unknown) => nodeId("LA", [r.owner, r.name, line("a label", n)])) : [];
        const assignees = Array.isArray(i.assignees) ? i.assignees.map((n: unknown) => nodeId("U", [line("an assignee", n)])) : [];
        const made = (await open(a, { repositoryId, title: i.title, body: i.body, labelIds: labels, assigneeIds: assignees }, "issue")) as { number: number };
        return gh(201, await issueJson(a, r, await a.item(r, made.number)));
      }
      if (method !== "GET") return message(405, "issues are listed with GET and opened with POST");
      const paged = pageOf(url, 100);
      if (paged instanceof Response) return paged;
      const { per, page } = paged;
      const state = url.searchParams.get("state") ?? "open";
      if (!["open", "closed", "all"].includes(state)) return message(422, "`state` is open, closed or all");
      const labels = (url.searchParams.get("labels") ?? "").split(",").filter(Boolean);
      if (labels.length > 1) return message(422, "issues are listed by one label at a time here");
      const direction = url.searchParams.get("direction") ?? "desc";
      if ((url.searchParams.get("sort") ?? "created") !== "created" || !["asc", "desc"].includes(direction)) return message(422, "issues are listed in the order they were opened here: `sort=created`");
      const kind = area === "pulls" ? "pull" : null;
      const states = state === "all" ? ["open", "closed", "merged"] : state === "open" ? ["open"] : ["closed", "merged"];
      // A head is `owner:branch`, as GitHub takes it; every head here is a ref of this repository.
      const headSaid = area === "pulls" ? url.searchParams.get("head") : null;
      const [headOwner, headRef] = headSaid === null ? [null, null] : headSaid.includes(":") ? [headSaid.slice(0, headSaid.indexOf(":")), headSaid.slice(headSaid.indexOf(":") + 1)] : [r.owner, headSaid];
      if (headOwner !== null && headOwner !== r.owner) return gh(200, []);
      const found = await r.stub.commList(GH_REF, {
        kind,
        states,
        desc: direction === "desc",
        from: null,
        skip: (page - 1) * per,
        first: per,
        label: labels[0] ?? null,
        by: url.searchParams.get("creator"),
        assignee: url.searchParams.get("assignee"),
        head: headRef,
        base: area === "pulls" ? url.searchParams.get("base") : null,
      });
      if (found === null) throw notKept(r);
      const out = await Promise.all(found.items.map((it) => (area === "pulls" ? pullJson(a, r, it) : issueJson(a, r, it))));
      const headers: Record<string, string> = {};
      if (found.more) {
        const next = new URL(url);
        next.searchParams.set("page", String(page + 1));
        headers.link = `<${next.toString()}>; rel="next"`;
      }
      return gh(200, out, headers);
    }
    const it = await a.item(r, Number(num));
    if (area === "pulls" && it.kind !== "pull") return message(404, `Not Found: #${it.number} is an issue`);
    if (asked === "diff") {
      const d = await a.diff(r, it);
      if (d instanceof Refused) return message(406, d.message);
      return new Response(diffBytes(host.differ, d), { status: 200, headers: { "content-type": "text/plain; charset=utf-8" } });
    }
    if (asked === "patch") {
      const p = await a.patch(r, it);
      if (p instanceof Refused) return message(406, p.message);
      return new Response(p, { status: 200, headers: { "content-type": "text/plain; charset=utf-8" } });
    }
    if (sub === "commits") {
      if (area !== "pulls") return message(404, "Not Found: the commits of a pull request are under `pulls/<number>/commits`");
      if (method !== "GET") return message(405, "the commits of a pull request are read with GET");
      const paged = pageOf(url, FILES_PAGE_MAX);
      if (paged instanceof Response) return paged;
      const { per, page } = paged;
      const listed = await a.commits(r, it);
      if (listed instanceof Refused) return message(406, listed.message);
      const headers: Record<string, string> = {};
      if (page * per < listed.length) {
        const next = new URL(url);
        next.searchParams.set("page", String(page + 1));
        headers.link = `<${next.toString()}>; rel="next"`;
      }
      return gh(200, listed.slice((page - 1) * per, page * per).map((c) => commitJson(a, r, c)), headers);
    }
    if (sub === "files") {
      if (area !== "pulls") return message(404, "Not Found: the files of a pull request are under `pulls/<number>/files`");
      if (method !== "GET") return message(405, "the files of a pull request are read with GET");
      const paged = pageOf(url, FILES_PAGE_MAX);
      if (paged instanceof Response) return paged;
      const { per, page } = paged;
      const d = await a.diff(r, it);
      if (d instanceof Refused) return message(406, d.message);
      const files = d.files.slice((page - 1) * per, page * per);
      const headers: Record<string, string> = {};
      if (page * per < d.files.length) {
        const next = new URL(url);
        next.searchParams.set("page", String(page + 1));
        headers.link = `<${next.toString()}>; rel="next"`;
      }
      return gh(200, files.map((f) => fileJson(a, r, it, f)), headers);
    }
    if (sub === "comments") {
      if (method === "POST") {
        const i = await restBody(request, host);
        const file = event(it, "comment", [], text("A body", i.body));
        await a.land(r, [file], `comment #${it.number}`);
        const full = await new Ask(host, a.who, a.origin).full(r, it.number);
        const name = file[0].split("/").pop()!.replace(/\.md$/, "");
        return gh(201, commentJson(a, r, full, full.comments.find((c) => c.name === name)!));
      }
      if (method !== "GET") return message(405, "comments are listed with GET and added with POST");
      const full = await a.full(r, it.number);
      return gh(200, full.comments.map((c) => commentJson(a, r, full, c)));
    }
    if (method === "PATCH" && area === "issues") {
      const i = await restBody(request, host);
      // What is not taken here is refused, rather than answered as if it had been.
      const other = Object.keys(i).filter((k) => !["title", "body", "state", "state_reason", "labels", "assignees"].includes(k));
      if (other.length > 0) return message(422, `an issue is changed here in its title, body, state, state_reason, labels and assignees, not ${other.map((k) => `\`${k.slice(0, 32)}\``).join(", ")}`);
      const state = i.state === undefined ? undefined : i.state === "open" ? "OPEN" : i.state === "closed" ? "CLOSED" : "?";
      const labelIds = Array.isArray(i.labels) ? i.labels.map((n: unknown) => nodeId("LA", [r.owner, r.name, line("a label", n)])) : undefined;
      const assigneeIds = i.assignees === undefined ? undefined : Array.isArray(i.assignees) ? i.assignees.map((n: unknown) => nodeId("U", [line("an assignee", n)])) : "?";
      if (assigneeIds === "?") return message(422, "`assignees` is a list of logins");
      const stateReason = i.state_reason === undefined || i.state_reason === null ? undefined : String(i.state_reason).toUpperCase();
      await edit(a, nodeId(it.kind === "issue" ? "I" : "PR", [r.owner, r.name, it.number]), { title: i.title, body: i.body, state, labelIds, assigneeIds, stateReason }, ["I", "PR"]);
      return gh(200, await issueJson(a, r, await new Ask(host, a.who, a.origin).item(r, it.number)));
    }
    if (method !== "GET") return message(405, "an issue is read with GET and changed with PATCH");
    return gh(200, area === "pulls" ? await pullJson(a, r, it, true) : await issueJson(a, r, it));
  } catch (error) {
    if (!(error instanceof GraphQLError)) throw error;
    const status = error.type === "NOT_FOUND" ? 404 : error.type === "FORBIDDEN" ? 403 : 422;
    return message(status, error.message);
  }
}

function commentJson(a: Ask, r: RepoAt, full: Full, f: File) {
  const c = commentObject(a, r, full, f);
  return { id: null, node_id: c.id, html_url: c.url, body: c.body, user: userJson(a, f.by), created_at: c.createdAt, updated_at: c.updatedAt, author_association: c.authorAssociation };
}

async function restBody(request: Request, host: Host): Promise<Record<string, any>> {
  let said: unknown;
  try {
    said = JSON.parse(new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(await host.body(request, REST_MAX)));
  } catch (error) {
    if (error instanceof Error && "status" in error) throw error;
    throw new GraphQLError("Problems parsing JSON", "UNPROCESSABLE");
  }
  if (typeof said !== "object" || said === null || Array.isArray(said)) throw new GraphQLError("the body is a JSON object", "UNPROCESSABLE");
  return said as Record<string, any>;
}
