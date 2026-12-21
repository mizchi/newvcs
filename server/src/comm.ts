// Issues and pull requests on a ref of their own (`docs/comm.md`): what a file of a ref under the
// rule `comm` may be named and hold, read in one place, here, for the Worker that checks a push
// and the repository that lands it.

/// The rule of a ref that holds issues and pull requests.
export const COMM = "comm";
/// The ref that holds them: what `nv issue`, `nv pr` and `gh` read and write, and where the
/// server lands the `merge` of a pull request whose base took its head.
export const COMM_REF = "comm";
/// The most a file of one may be.
export const COMM_FILE_MAX = 64 << 10;
/// The most a value of a header line may be, in characters.
const VALUE_MAX = 1024;

/// 26 characters of Crockford base 32, the first of them no more than 7, as a ULID is: what names
/// an issue, a pull request, and each later file of one.
const ID = "[0-7][0-9A-HJKMNP-TV-Z]{25}";
const PATH = new RegExp(`^(issues|pulls)/(${ID})/(open|${ID})\\.md$`);
const KIND = /^[a-z][a-z-]{0,31}$/;
const LINE = /^([a-z][a-z-]{0,31}): (.*)$/;
const LABEL = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;
const FILE_OF = new RegExp(`^(open|${ID})\\.md$`);

export const COMM_PATHS = "a push to a ref under the rule `comm` adds files at `issues/<id>/open.md`, `issues/<id>/<event>.md`, `pulls/<id>/open.md` or `pulls/<id>/<event>.md`, where <id> and <event> are each 26 characters of Crockford base 32 (a ULID)";

/// What a file of one is: an issue's or a pull request's, which one, and the file's own name
/// (`open` or an event's id).
export type CommPath = { area: "issues" | "pulls"; id: string; name: string };
export function commPath(path: string): CommPath | null {
  const m = PATH.exec(path);
  return m ? { area: m[1] as "issues" | "pulls", id: m[2]!, name: m[3]! } : null;
}

/// Whether one change of a push may be on a ref under the rule: a plain file, added, where a file
/// of an issue or a pull request is. The reason in words where it may not.
export function commChange(path: string, mode: number | null): string | null {
  if (!commPath(path)) return `\`${path.slice(0, 256)}\` is not a file of an issue or a pull request: ${COMM_PATHS}`;
  if (mode === null) return `\`${path}\`: a push to a ref under the rule \`comm\` removes nothing, and only adds files`;
  if (mode !== 0o100644) return `\`${path}\`: a file of an issue or a pull request is a plain file, not executable, not a link and not a directory`;
  return null;
}

/// What the header of a file says: its kind and its lines, as the repository folds them.
export type CommFile = { kind: string; headers: Record<string, string> };
/// Of every file of a push, by its path.
export type CommFiles = Record<string, CommFile>;

/// The reason a file of this size is not one of an issue or a pull request, or `null`. Asked of a
/// content the repository holds before it is read: an id names a content of any size.
export function commTooBig(path: string, size: number): string | null {
  if (size <= COMM_FILE_MAX) return null;
  return `\`${path.slice(0, 256)}\` is ${size.toLocaleString("en-US")} bytes, and a file of an issue or a pull request is at most 64 KiB`;
}

const header = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

/// A file's header read, and held to what a file of its kind, where it is, may say: the reason in
/// words where it may not. Refs a pull request names are asked of `isRef` by the caller after. A
/// `merge` is read as the server's own (`server`), and is refused in anything a client sent.
/// The kinds of file this server writes and takes.
const KNOWN_KINDS: ReadonlySet<string> = new Set(["open", "comment", "edit", "hide", "close", "reopen", "label", "unlabel", "assign", "unassign", "review", "merge"]);

export function commFile(path: string, bytes: Uint8Array, server = false): CommFile | string {
  const where = commPath(path);
  if (!where) return `\`${path.slice(0, 256)}\` is not a file of an issue or a pull request: ${COMM_PATHS}`;
  const big = commTooBig(path, bytes.length);
  if (big) return big;
  // Header lines, then an empty line, then the body: the header is what comes before the first
  // empty line, or all of it where there is none.
  let end = bytes.length;
  for (let i = 0; i < bytes.length; i++) {
    if (bytes[i] === 0x0a && (i === 0 || bytes[i - 1] === 0x0a)) {
      end = i === 0 ? 0 : i - 1;
      break;
    }
  }
  let text: string;
  try {
    text = header.decode(bytes.subarray(0, end));
  } catch {
    return `\`${path}\`: its header lines are UTF-8`;
  }
  if (text.includes("\0")) return `\`${path}\`: its header lines have no NUL`;
  const headers: Record<string, string> = {};
  for (const line of text.split("\n")) {
    if (line === "") continue;
    const m = LINE.exec(line);
    if (!m) return `\`${path}\`: a file of an issue or a pull request begins with header lines, \`kind: <kind>\` among them, each \`<name>: <value>\` with a name of lowercase letters and \`-\`, and an empty line after them; \`${line.slice(0, 64)}\` is not one`;
    const [, key, value] = m;
    if (Object.hasOwn(headers, key!)) return `\`${path}\`: \`${key}\` is said twice`;
    if (value!.length > VALUE_MAX || value!.includes("\r")) return `\`${path}\`: the value of \`${key}\` is one line of at most ${VALUE_MAX} characters`;
    headers[key!] = value!;
  }
  const kind = headers.kind;
  if (kind === undefined) return `\`${path}\`: a file of an issue or a pull request says its \`kind\` in its first lines`;
  if (!KIND.test(kind)) return `\`${path}\`: \`${kind.slice(0, 64)}\` is not a kind: lowercase letters and \`-\``;
  delete headers.kind;
  const opens = where.name === "open";
  if (opens && kind !== "open") return `\`${path}\`: an \`open.md\` is of kind \`open\`, and this one is \`${kind}\``;
  if (!opens && kind === "open") return `\`${path}\`: a file of kind \`open\` is only an \`open.md\``;
  // Only a kind this server gives a meaning to, as it comes: one kept unknown would take the
  // meaning a later version gave it (hundred and first round). What is read from `comm` (`server`)
  // is taken as it is, and a reader passes over a kind it does not know: one kept by an earlier
  // server, or written by a later one (a review of mizchi/newvcs#110: the whole item was unread).
  if (!server && !KNOWN_KINDS.has(kind)) return `\`${path}\`: \`${kind}\` is not a kind this server knows: ${[...KNOWN_KINDS].map((k) => `\`${k}\``).join(", ")}`;
  const needs = (...keys: string[]) => keys.find((k) => !headers[k]);
  const missing = (k: string) => `\`${path}\`: a file of kind \`${kind}\` says \`${k}\``;
  switch (kind) {
    case "open": {
      const lacks = needs("title", ...(where.area === "pulls" ? ["head", "base"] : []));
      if (lacks) return missing(lacks);
      break;
    }
    case "merge": {
      if (!server) return `\`${path}\`: a \`merge\` is written by the server alone, as a pull request's base takes its head`;
      if (where.area !== "pulls") return `\`${path}\`: a \`merge\` is of a pull request`;
      const lacks = needs("candidate", "commit", "base");
      if (lacks) return missing(lacks);
      if (!/^[1-9][0-9]{0,15}$/.test(headers.candidate!)) return `\`${path}\`: a merge's \`candidate\` is its number`;
      if (!/^[0-9a-f]{64}$/.test(headers.commit!)) return `\`${path}\`: a merge's \`commit\` is an id: 64 lowercase hex digits`;
      break;
    }
    case "edit":
    case "hide": {
      const lacks = needs("of");
      if (lacks) return missing(lacks);
      if (!FILE_OF.test(headers.of!)) return `\`${path}\`: \`of\` names a file beside it, \`open.md\` or \`<event>.md\``;
      break;
    }
    case "label":
    case "unlabel": {
      const lacks = needs("name");
      if (lacks) return missing(lacks);
      break;
    }
    case "assign":
    case "unassign": {
      const lacks = needs("who");
      if (lacks) return missing(lacks);
      if (!LABEL.test(headers.who!)) return `\`${path}\`: \`who\` is a key's label`;
      break;
    }
    case "review": {
      if (where.area !== "pulls") return `\`${path}\`: a \`review\` is of a pull request`;
      const lacks = needs("verdict", "commit");
      if (lacks) return missing(lacks);
      if (!["approve", "request-changes", "comment"].includes(headers.verdict!)) return `\`${path}\`: a review's \`verdict\` is \`approve\`, \`request-changes\` or \`comment\``;
      if (!/^[0-9a-f]{64}$/.test(headers.commit!)) return `\`${path}\`: a review's \`commit\` is an id: 64 lowercase hex digits`;
      break;
    }
    case "comment":
      if (headers["reply-to"] !== undefined && !FILE_OF.test(`${headers["reply-to"]}.md`)) return `\`${path}\`: \`reply-to\` is the id of a file beside it`;
      break;
  }
  return { kind, headers };
}

/// Where one item stands, folded from its files in the order they landed.
export type CommItem = {
  number: number;
  kind: "issue" | "pull";
  dir: string;
  title: string;
  state: "open" | "closed" | "merged";
  labels: string[];
  assignees: string[];
  head: string | null;
  base: string | null;
  by: string;
  opened: number;
  updated: number;
  comments: number;
  /// When it was opened, when a file of it last landed, and when it was last closed, in
  /// milliseconds; and the `reason` its last close gave. Absent from what was folded before they
  /// were kept.
  at?: number;
  changed?: number;
  closedAt?: number | null;
  reason?: string | null;
};

/// One file folded into the item it is of.
export function fold(item: CommItem, file: CommFile, seq: number, at: number): void {
  item.updated = seq;
  item.changed = at;
  const h = file.headers;
  const toggle = (list: string[], value: string, on: boolean) => {
    const at = list.indexOf(value);
    if (on && at < 0) list.push(value);
    if (!on && at >= 0) list.splice(at, 1);
  };
  switch (file.kind) {
    case "comment":
      item.comments += 1;
      break;
    case "edit":
      if (h.of === "open.md" && h.title) item.title = h.title;
      break;
    case "close":
      if (item.state === "open") {
        item.state = "closed";
        item.closedAt = at;
        item.reason = h.reason ?? null;
      }
      break;
    case "reopen":
      if (item.state === "closed") {
        item.state = "open";
        item.closedAt = null;
        item.reason = null;
      }
      break;
    case "merge":
      item.state = "merged";
      item.closedAt = at;
      item.reason = null;
      break;
    case "label":
    case "unlabel":
      toggle(item.labels, h.name!, file.kind === "label");
      break;
    case "assign":
    case "unassign":
      toggle(item.assignees, h.who!, file.kind === "assign");
      break;
  }
}

/// The file of the `merge` the server lands when candidate `candidate`, pinned for a pull request,
/// is promoted: which candidate, the commit the base was moved to, and the base. The same bytes
/// for the same candidate, so that the Worker can write the content before the repository lands
/// the file that names it.
export function mergeFile(candidate: number, commit: string, base: string): Uint8Array {
  return new TextEncoder().encode(`kind: merge\ncandidate: ${candidate}\ncommit: ${commit}\nbase: ${base}\n\n`);
}

const CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// A ULID: 48 bits of milliseconds and 80 of `random`, in Crockford base 32, as a file of an issue
/// or a pull request is named.
export function ulidOf(ms: number, random: Uint8Array): string {
  let out = "";
  let time = ms;
  for (let i = 0; i < 10; i++) {
    out = CROCKFORD[time % 32] + out;
    time = Math.floor(time / 32);
  }
  let bits = 0;
  let held = 0;
  for (const byte of random.subarray(0, 10)) {
    held = (held << 8) | byte;
    bits += 8;
    while (bits >= 5) {
      bits -= 5;
      out += CROCKFORD[(held >> bits) & 31];
    }
    held &= (1 << bits) - 1;
  }
  return out;
}
