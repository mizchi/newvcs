// A commit as the store has it: parents, the verbatim tail of a Git commit
// object, and the paths it changed against its first parent. The encoding
// and the id are those of `src/commit.rs` and `src/store.rs`; a test on each
// side pins the same id for the same commit.

import { entrySaid, pathSaid } from "./fsck.ts";
import { blake3 } from "@noble/hashes/blake3.js";

export type Change = { path: Uint8Array; entry: { mode: number; id: Uint8Array } | null };
export type Commit = { parents: Uint8Array[]; rest: Uint8Array; changes: Change[] };

/// The most parents a merge has: more than any Git history this was tried on (the most is Linux's,
/// of 66).
export const MERGE_PARENTS_MAX = 128;

const KIND_COMMIT = 3;

export function encode(commit: Commit): Uint8Array {
  const parts: Uint8Array[] = [];
  const u32 = (n: number) => {
    const b = new Uint8Array(4);
    new DataView(b.buffer).setUint32(0, n, true);
    parts.push(b);
  };
  u32(commit.parents.length);
  parts.push(...commit.parents);
  u32(commit.rest.length);
  parts.push(commit.rest);
  u32(commit.changes.length);
  for (const { path, entry } of commit.changes) {
    u32(path.length);
    parts.push(path);
    if (entry) {
      parts.push(Uint8Array.of(1));
      u32(entry.mode);
      parts.push(entry.id);
    } else {
      parts.push(Uint8Array.of(0));
    }
  }
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

/// Throws on bytes that are not a commit: a client's push is not trusted.
export function decode(bytes: Uint8Array): Commit {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let at = 0;
  const take = (n: number) => {
    if (n < 0 || at + n > bytes.length) throw new Error("a commit object is cut short");
    at += n;
    return bytes.subarray(at - n, at);
  };
  const u32 = () => {
    take(4);
    return view.getUint32(at - 4, true);
  };
  const parents = Array.from({ length: u32() }, () => take(32));
  const rest = take(u32());
  // Git's commit is the tree, the parents, and then these bytes: a `parent` line among them would
  // be a parent every client's Git history has and the ref does not (thirteenth round).
  const wrong = headerRefusal(rest);
  if (wrong !== null) throw new Error(`what a commit says of who made it and why is not as Git takes it: ${wrong}`);
  const changes: Change[] = [];
  for (let n = u32(); n > 0; n--) {
    const path = take(u32());
    // A change is spelled one way: 0 removes, 1 sets. Any other byte would give one commit many ids.
    const kind = take(1)[0];
    if (kind > 1) throw new Error("a commit has a change of a kind there is none of");
    const entry = kind === 0 ? null : { mode: u32(), id: take(32) };
    if (!pathOk(path)) throw new Error("a commit names a path no tree may have");
    if (entry && !MODES.includes(entry.mode)) throw new Error("a commit gives a path a mode no file has");
    if (entry && !gitlinkOk(entry.mode, entry.id)) throw new Error("a commit names another repository's commit by more than its Git id");
    // Nothing but a file where Git reads `.gitmodules` or `.gitattributes`, there or on the way
    // (round 20: a directory there was taken, and Git's fsck refused the history).
    if (entry) {
      const text = utf8.decode(path);
      const said = entrySaid(text, text.split("/").pop()!, entry.mode) ?? pathSaid(text);
      if (said) throw new Error(`a commit sets what no tree may have: ${said}`);
    }
    changes.push({ path, entry });
  }
  if (at !== bytes.length) throw new Error("bytes after the end of a commit object");
  // A merge names each line it merges once (Git refuses a commit of a parent twice), and its
  // changes are against the first. Where its other parents are is the push's to say.
  if (parents.length > MERGE_PARENTS_MAX) throw new Error(`a merge has at most ${MERGE_PARENTS_MAX} parents`);
  if (new Set(parents.map(hex)).size !== parents.length) throw new Error("a merge names one of its parents twice");
  if (new Set(changes.map((c) => hex(c.path))).size !== changes.length) throw new Error("a commit says two things of one path");
  // Nor sets a path as something that is not a directory and sets something below it: no tree
  // holds both, and a client taking the changes in order would write through a link.
  // Each directory on the way is known by a number, given once, from the one above and its name:
  // a deep path costs its parts and not their prefixes over again (twenty-second round: 512 parts
  // of 1,024 bytes took 22 ms a path, two minutes of the server's time for a megabyte).
  const exact = new Map<string, number>();
  const prefixes = changes.map((c) => {
    const ids: number[] = [];
    let at = 0;
    for (const part of utf8.decode(c.path).split("/")) {
      const key = `${at}/${part}`;
      let id = exact.get(key);
      if (id === undefined) exact.set(key, (id = exact.size + 1));
      ids.push((at = id));
    }
    return ids;
  });
  // A directory set whole is everything below it, as a file is: nothing else in the commit says
  // what is below it, set or removed (twenty-sixth round: files set beside the directory they
  // were in, set whole, were on a client's tree and not on the server's).
  const leaves = new Set(changes.flatMap((c, i) => (c.entry && c.entry.mode !== 0o40000 ? [prefixes[i]!.at(-1)!] : [])));
  const wholes = new Set(changes.flatMap((c, i) => (c.entry?.mode === 0o40000 ? [prefixes[i]!.at(-1)!] : [])));
  changes.forEach((c, i) => {
    const ids = prefixes[i]!;
    for (let n = 0; n < ids.length - 1; n++) {
      if (wholes.has(ids[n]!) || (c.entry && leaves.has(ids[n]!))) throw new Error("a commit sets a path and something below it");
    }
  });
  // Nor two paths that macOS and Windows take for one: one would be written on, or through, the other.
  // The directories on the way count as well: `Link` and `link/x` are a link and something through it.
  // What the commit removes is not a name it holds: `README` removed and `readme` set is a rename
  // (round 15: refused, and the workspace had no way on). Whether the tree it leaves holds two
  // such names is the ref's to check, against what it has. A path folds a name at a time
  // (`folded`), so the folded directory above and the folded name say which one this is.
  const foldedPart = new Map<string, string>();
  const byFold = new Map<string, { id: number; exact: number }>();
  changes.forEach((c, i) => {
    if (!c.entry) return;
    const parts = utf8.decode(c.path).split("/");
    let at = 0;
    parts.forEach((part, n) => {
      let f = foldedPart.get(part);
      if (f === undefined) foldedPart.set(part, (f = folded(part)));
      const key = `${at}/${f}`;
      const mine = prefixes[i]![n]!;
      const known = byFold.get(key);
      if (known !== undefined && known.exact !== mine) throw new Error("a commit names two paths that differ only in case or in how their characters are composed");
      if (known === undefined) byFold.set(key, { id: byFold.size + 1, exact: mine });
      at = known?.id ?? byFold.size;
    });
  });
  return { parents, rest, changes };
}

/// The changes of a commit the server checked with `decode` when it came in and has kept since:
/// read and nothing more. An answer reads every commit it sends, and checking each again would
/// hold the one thread all requests share (seventy-fourth round: 165 ms for 30,000 changes).
export function changesOf(bytes: Uint8Array): Change[] {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let at = 0;
  const u32 = () => {
    if (at + 4 > bytes.length) throw new Error("a commit object is cut short");
    at += 4;
    return view.getUint32(at - 4, true);
  };
  const parents = u32();
  at += 32 * parents;
  const rest = u32();
  at += rest;
  const changes: Change[] = [];
  for (let n = u32(); n > 0; n--) {
    const length = u32();
    const path = bytes.subarray(at, (at += length));
    const kind = bytes[at++];
    const entry = kind === 1 ? { mode: u32(), id: bytes.subarray(at, (at += 32)) } : null;
    changes.push({ path, entry });
  }
  if (at !== bytes.length) throw new Error("a commit object is not as it was kept");
  return changes;
}

/// What follows a commit's tree and parents in Git's commit (`commit::rest_ok` on the other side):
/// an author line first, and in the header, up to the first empty line, no `tree` or `parent` line
/// and no NUL. What else Git's header may hold (a committer, an encoding, a signature) is kept.
export function restOk(rest: Uint8Array): boolean {
  let end = rest.length;
  for (let i = 0; i + 1 < rest.length; i++) {
    if (rest[i] === 10 && rest[i + 1] === 10) {
      end = i;
      break;
    }
  }
  const header = rest.subarray(0, end);
  if (header.includes(0)) return false;
  const lines = new TextDecoder("latin1").decode(header).split("\n");
  return lines[0]!.startsWith("author ") && !lines.some((line) => line.startsWith("tree ") || line.startsWith("parent "));
}

/// Whether a commit's header is one Git's `fsck` takes (`commit::header_as_git_takes` on the other
/// side): an author line, then a committer line, each `name <email> date zone` as `fsck_ident`
/// checks them; neither again; and the header ended (second pass of the thirteenth round).
export function headerAsGitTakes(rest: Uint8Array): boolean {
  return headerRefusal(rest) === null;
}

/// What is wrong with a commit's header and message as Git takes them, or null where nothing is
/// (`commit::header_refusal` on the other side). Said for the one thing wrong, so that a refusal
/// tells which commit to rewrite and how (hundred and first round: one sentence for all of them).
export function headerRefusal(rest: Uint8Array): string | null {
  let end = -1;
  for (let i = 0; i + 1 < rest.length; i++) {
    if (rest[i] === 10 && rest[i + 1] === 10) {
      end = i + 1;
      break;
    }
  }
  // Nor a NUL anywhere, the message included: Git's commit refuses one and its `fsck --strict`
  // calls it `nulInCommit` (sixty-third round: one was taken, and the history failed fsck).
  if (rest.includes(0)) return "it holds a NUL, which Git's commit will not write and its `fsck --strict` calls `nulInCommit`";
  if (end < 0 && rest[rest.length - 1] !== 10) return "its header is not ended by a new line";
  const header = new TextDecoder("latin1").decode(rest.subarray(0, end < 0 ? rest.length : end));
  const lines = header.replace(/\n$/, "").split("\n");
  if (lines.some((line) => line.startsWith("tree ") || line.startsWith("parent "))) return "its header has a `tree` or `parent` line of its own";
  // The date as Git's fsck reads it: spaces and tabs before it (the thirteenth round's third
  // pass: two spaces were refused, where Git takes them), then digits, with no zero first unless
  // it is the whole number, at most what a 64-bit time_t holds. No sign and no other white space
  // (a review of mizchi/newvcs#44: Git 2.43's `fsck --strict` calls those a bad date).
  const ident = (line: string | undefined, field: string) => {
    if (line === undefined || !line.startsWith(field)) return false;
    const m = /^[^<>\n]*[ ]<[^<>\n]*> [ \t]*(?!0[^ ])([0-9]+) [+-][0-9]{4}$/.exec(line.slice(field.length));
    if (m === null || line.slice(field.length).startsWith("<")) return false;
    return BigInt(m[1]!) <= 9223372036854775807n;
  };
  const as = (field: string) => `its ${field} line is not \`${field} name <email> date zone\` as Git's \`fsck\` reads one (a name before the email, a date of digits at most 2^63-1, a zone of a sign and four digits)`;
  if (!ident(lines[0], "author ")) return lines[0]!.startsWith("author ") ? as("author") : "its header does not begin with an author line";
  if (!ident(lines[1], "committer ")) return as("committer");
  if (lines.slice(2).some((l) => l.startsWith("author ") || l.startsWith("committer "))) return "it says who made it twice: a second `author` or `committer` line";
  return null;
}

/// A commit's header and message without its signatures (`gpgsig`, `gpgsig-sha256`, each with the
/// lines that go on from it), as Git's rebase makes a commit again: a signature is made over the
/// parent and the tree, and a commit put on another parent is not what was signed (round 32: kept,
/// Git called it bad). `commit::unsigned` on the other side. The same bytes where there is none.
export function unsigned(rest: Uint8Array): Uint8Array {
  let end = rest.length;
  for (let i = 0; i + 1 < rest.length; i++) {
    if (rest[i] === 10 && rest[i + 1] === 10) {
      end = i + 1;
      break;
    }
  }
  const lines: [number, number][] = [];
  for (let at = 0; at < end; ) {
    const next = rest.indexOf(10, at);
    const stop = next < 0 || next >= end ? end : next + 1;
    lines.push([at, stop]);
    at = stop;
  }
  const starts = (at: number, word: string) => word.split("").every((c, i) => rest[at + i] === c.charCodeAt(0));
  const kept: Uint8Array[] = [];
  let dropping = false;
  let dropped = false;
  for (const [from, to] of lines) {
    if (dropping && rest[from] === 0x20) continue;
    dropping = starts(from, "gpgsig ") || starts(from, "gpgsig-sha256 ");
    if (dropping) dropped = true;
    else kept.push(rest.subarray(from, to));
  }
  if (!dropped) return rest;
  kept.push(rest.subarray(end));
  const out = new Uint8Array(kept.reduce((n, p) => n + p.length, 0));
  kept.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
}

/// An encoded commit of one parent or more put on `parent` in place of its first, unsigned: only the
/// parent and the header change, and nothing else of it is read.
export function movedOnto(bytes: Uint8Array, parent: Uint8Array): Uint8Array {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const parents = view.getUint32(0, true);
  if (parents < 1) throw new Error("a commit put on a parent has one");
  const at = 4 + 32 * parents;
  const length = view.getUint32(at, true);
  const rest = bytes.subarray(at + 4, at + 4 + length);
  const plain = unsigned(rest);
  const out = new Uint8Array(bytes.length - rest.length + plain.length);
  out.set(bytes.subarray(0, at), 0);
  out.set(parent, 4);
  new DataView(out.buffer).setUint32(at, plain.length, true);
  out.set(plain, at + 4);
  out.set(bytes.subarray(at + 4 + length), at + 4 + plain.length);
  return out;
}

export const MODE_LINK = 0o120000;

/// Whether a link's content is somewhere a file system can make a link lead (`manifest::link_ok`
/// on the other side): not nothing, no NUL, and no longer than a path may be.
export function linkOk(target: Uint8Array): boolean {
  return target.length > 0 && target.length <= MAX_PATH && !target.includes(0);
}

/// A file, one that can be run, a link, a directory, another repository's commit.
/// Another repository's commit is named by Git's id and twelve zero bytes (`padded` on the other
/// side): other bytes there would be a second nv id for one Git commit (seventeenth round).
export function gitlinkOk(mode: number, id: Uint8Array): boolean {
  return mode !== 0o160000 || id.subarray(20).every((b) => b === 0);
}

export const MODES = [0o100644, 0o100755, 0o100664, 0o120000, 0o40000, 0o160000];
/// A mode as Git reads it from a tree (`canon_mode`): a regular file's is 100644 or 100755 by
/// whether it may be run, whatever else a tree says of it (hundred and first round: a tree's
/// 100664 was shown, and a change of 100644 to it alone was a change Git does not see).
export const canonMode = (mode: number) => ((mode & 0o170000) === 0o100000 ? (mode & 0o100 ? 0o100755 : 0o100644) : mode);
const utf8 = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
/// A name as text, every character of it: a `TextDecoder` drops a leading U+FEFF unless told not
/// to, and `\uFEFFfoo` read as `foo` was taken for `foo` itself, beside it, as what a removal
/// forgot, and as the `.gitattributes` whose rules merged a file (twenty-fourth round). Every
/// name the server reads from a commit or a tree is read with this; `pathOk` has made sure it is
/// text first.
export const nameText = new TextDecoder("utf-8", { fatal: false, ignoreBOM: true });

/// Whether a path may be in a tree (`manifest::path_ok` on the other side), and is text:
/// every client that syncs writes the paths a commit names, and the server keeps them as text.
export function pathOk(path: Uint8Array): boolean {
  if (path.length === 0 || path.length > MAX_PATH || path.includes(0)) return false;
  let text: string;
  try {
    text = utf8.decode(path);
  } catch {
    return false;
  }
  return text.split("/").every(partAllowed);
}

/// Whether a name may be one of a path's (`partOk` and `windowsOk`), remembered: a path repeats its
/// names, and a push its paths' directories, and each costs a Unicode normalization or two.
const partAllowed = remembered((part: string) => partOk(part) && windowsOk(part));

/// A function of a name, its answers kept for the names asked most recently.
export function remembered<T>(f: (name: string) => T): (name: string) => T {
  const kept = new Map<string, T>();
  return (name) => {
    let answer = kept.get(name);
    if (answer === undefined && !kept.has(name)) {
      if (kept.size >= 4096) kept.clear();
      kept.set(name, (answer = f(name)));
    }
    return answer as T;
  };
}

/// What Windows makes of a name (`manifest::windows_ok` on the other side): a backslash is a
/// separator there, and a name ends at a `:` (what follows names a stream of the file). Each part,
/// up to its `:`, may be neither `.git` nor `.nv`, nor a parent or the directory itself; with a
/// backslash, no part is empty.
function windowsOk(name: string): boolean {
  const parted = name.includes("\\");
  return name.split("\\").every((part) => {
    const stem = part.split(":")[0]!;
    const spaced = stem.replace(/ +$/, "");
    return !(parted && part === "") && spaced !== "." && spaced !== ".." && (stem === "" || partOk(stem) || stem === "." || stem === "..");
  });
}

/// What HFS+ leaves out of a name when it compares two (`manifest::hfs_ignorable`).
const HFS_IGNORED = /[\u200c-\u200f\u202a-\u202e\u206a-\u206f\ufeff]/g;

/// One name, an entry of a directory (`manifest::name_ok` on the other side): not empty, not `.`
/// or `..`, and not a name some file system takes for `.git` or `.nv` — in any case, with the
/// characters HFS+ ignores, with the dots and spaces NTFS drops, as NTFS's short name, or in
/// letters that are those once Unicode compatibility folding is done.
const utf8Encoder = new TextEncoder();

function partOk(part: string): boolean {
  if (part === "" || part === "." || part === ".." || part.includes("/") || part.includes("\0")) return false;
  // At most 255 bytes: a UTF-16 unit is one to three of them.
  if (part.length > 255 || (part.length > 85 && utf8Encoder.encode(part).length > 255)) return false;
  // Folded as `folded` folds two names, through capitals: `ı` is `i` (round 15). A name of ASCII
  // alone has nothing to compose and nothing HFS+ ignores, and its capitals are its own.
  const ascii = /^[\x00-\x7f]*$/.test(part);
  const whole = ascii ? part.toLowerCase() : part.replace(HFS_IGNORED, "").normalize("NFKC").toLowerCase().toUpperCase().toLowerCase();
  // Nor the directory or its parent once folded, as `.git` is not (twenty-fifth round: `‥`).
  if (whole === "." || whole === "..") return false;
  const folded = whole.replace(/[. ]+$/, "");
  return folded !== ".git" && folded !== ".nv" && !/^(git|nv)~\d+$/.test(folded);
}

/// Whether an entry is a link at `.gitmodules` (`manifest::modules_link` on the other side), under
/// any name a file system takes for it: in any case, with the characters HFS+ ignores, with what
/// NTFS drops from the end, or as one of NTFS's short names (`GITMOD~1` to `~4`, and what is left
/// of `gi7eba`, a `~` and digits, eight characters in all). Git reads that file from wherever a
/// link leads, so it adds no such link and checks none out; a ref here is exported to Git.
export function modulesLink(name: string, mode: number): boolean {
  return mode === MODE_LINK && dotName(name, "gitmodules", "gi7eba");
}

/// Whether a name is, to a file system, `.<long>` (`manifest::is_dot` on the other side): in any
/// case, with the characters HFS+ ignores, with what NTFS drops from the end or after a `:`, or as
/// one of NTFS's short names, the first six of `long` and `~1` to `~4`, and where those are taken,
/// what is left of `short`, a `~` and digits, eight characters in all.
export function dotName(name: string, long: string, short: string): boolean {
  const stem = name.split("\\").pop()!.split(":")[0]!;
  const folded = stem.replace(HFS_IGNORED, "").normalize("NFKC").toLowerCase().toUpperCase().toLowerCase().replace(/[. ]+$/, "");
  const tilde = folded.indexOf("~");
  const fallback = tilde >= 0 && folded.length === 8 && short.startsWith(folded.slice(0, tilde)) && /^[1-9]\d*$/.test(folded.slice(tilde + 1));
  const numbered = folded.length === 8 && folded.slice(0, 6) === long.slice(0, 6) && /^~[1-4]$/.test(folded.slice(6));
  return folded === `.${long}` || numbered || fallback;
}

/// Whether a name may be an entry of a tree, and is text.
export function nameOk(name: Uint8Array): boolean {
  // Past 255 bytes before it is decoded, so that a name refused is not kept as an answer.
  if (name.length === 0 || name.length > 255 || name.includes(0)) return false;
  try {
    return partAllowed(utf8.decode(name));
  } catch {
    return false;
  }
}

/// The longest path a tree may have (`manifest::MAX_PATH`): what macOS takes in one path.
export const MAX_PATH = 1024;

/// What is wrong with starting the ref `ref` where the ref `other` is, as Git's loose refs on a
/// file system that folds case would hold them: a name that is also a directory of the other's,
/// a name the other is in another case, or a directory both have spelled two ways (twentieth
/// round: `A/b` was taken beside `a`, and `FEAT/y` beside `feat/x`).
export function refBeside(ref: string, other: string): string | null {
  const [mine, theirs] = [ref.split("/"), other.split("/")];
  const [a, b] = [mine.map(folded), theirs.map(folded)];
  const shared = Math.min(a.length, b.length);
  const same = (n: number) => a.slice(0, n).every((part, i) => part === b[i]);
  if (a.length !== b.length && same(shared)) {
    return `the ref \`${other}\` is here, and Git cannot hold \`${ref}\` beside it: one name is a directory of the other's`;
  }
  if (a.length === b.length && same(shared)) {
    return `the ref \`${other}\` is here, and \`${ref}\` differs from it only in case: a file system that folds case holds one of them`;
  }
  for (let i = 0; i < shared - 1 && a[i] === b[i]; i++) {
    if (mine[i] !== theirs[i]) {
      return `the ref \`${other}\` is here, and \`${ref}\` has its directory \`${theirs.slice(0, i + 1).join("/")}\` spelled \`${mine.slice(0, i + 1).join("/")}\`: a file system that folds case holds one directory`;
    }
  }
  return null;
}

/// A name as a file system that does not tell case or composed characters apart sees it
/// (`manifest::fold_name` on the other side): composed, and folded as Unicode folds case in full,
/// as APFS does (`ß` is `ss`, `ſ` is `s`, `ﬁ` is `fi`). Lower, upper, then lower again brings
/// together what lower case alone leaves apart.
export const folded = (text: string) =>
  text
    .split("/")
    // To NTFS a name ends at a `:` and without the dots and spaces at its end: `a`, `a.`, `a ` and
    // `a::$DATA` are one file. Then without what HFS+ leaves out, as the check of `.git` leaves it
    // out (round 15: a link `x` and a zero-width joiner was taken beside `x/f`). In that order, as
    // `manifest::fold_name` folds: `a.\u200c` is `a.` to both file systems, never `a` (a review of
    // mizchi/newvcs#44: folded the other way round, a push of what the client took was refused).
    .map((name) => (name.split(":")[0]!.replace(/[. ]+$/, "") || name).replace(HFS_IGNORED, ""))
    .join("/")
    .normalize("NFC")
    .toLowerCase()
    .toUpperCase()
    .toLowerCase()
    .normalize("NFC");

/// Which fold `folded` is. Raised whenever what `folded` returns changes for any name: a server
/// opening a repository whose table of spellings (`live`) was folded by another folds it again.
/// 1 folded case alone; 2 added NTFS's dots, spaces and streams (twelfth round); 3 left out what
/// HFS+ leaves out (fifteenth round); 4 leaves it out after NTFS's dots and spaces, as the client
/// does, and keeps every spelling of one fold a ref holds (a review of mizchi/newvcs#44).
export const FOLD_VERSION = 4;

/// A ref's name: parts of letters, digits and `-_.`, with `/` between them, and one Git can hold
/// as a branch's, since a ref is exported to Git under its name: no part that begins with a dot
/// or ends in `.lock`, no `..`, no dot at the end, not `HEAD`, and no `-` at the start.
export const refOk = (name: string) =>
  name.length <= 255 &&
  name !== "HEAD" &&
  !name.startsWith("-") &&
  !name.endsWith(".") &&
  !name.includes("..") &&
  name.split("/").every((part) => /^[A-Za-z0-9_.-]+$/.test(part) && !part.startsWith(".") && !part.endsWith(".lock"));

const KIND_BLOB = 1;

/// An object's id: BLAKE3 over its kind and bytes.
function objectId(kind: number, bytes: Uint8Array): Uint8Array {
  const hasher = blake3.create();
  hasher.update(Uint8Array.of(kind));
  hasher.update(bytes);
  return hasher.digest();
}

export const idOf = (encoded: Uint8Array) => objectId(KIND_COMMIT, encoded);

/// A blob's id, worked out as its bytes go by: for content too large to hold.
export function blobHasher() {
  const hasher = blake3.create();
  hasher.update(Uint8Array.of(KIND_BLOB));
  return hasher;
}

export const blobIdOf = (bytes: Uint8Array) => objectId(KIND_BLOB, bytes);

const HEX_PAIRS = Array.from({ length: 256 }, (_, b) => b.toString(16).padStart(2, "0"));
/// Lower-case hex of bytes. A table of the 256 pairs: building a string per byte and joining
/// them was a tenth of a push's own time.
export const hex = (bytes: Uint8Array) => {
  let out = "";
  for (let i = 0; i < bytes.length; i++) out += HEX_PAIRS[bytes[i]!];
  return out;
};

export function unhex(text: string): Uint8Array {
  if (!/^([0-9a-f]{2})*$/.test(text)) throw new Error("not a hex string");
  return Uint8Array.from(text.match(/../g) ?? [], (h) => parseInt(h, 16));
}

/// Two changes get in each other's way when they name the same path, or one
/// names a directory the other is inside of.
export function pathsConflict(a: string, b: string): boolean {
  return a === b || a.startsWith(b + "/") || b.startsWith(a + "/");
}

/// The paths of `mine` that something in `theirs` gets in the way of.
export function conflicts(mine: string[], theirs: Iterable<string>): string[] {
  const exact = new Set<string>();
  const dirs = new Set<string>();
  for (const path of theirs) {
    exact.add(path);
    for (let i = path.indexOf("/"); i >= 0; i = path.indexOf("/", i + 1)) dirs.add(path.slice(0, i));
  }
  return mine.filter((path) => {
    if (exact.has(path) || dirs.has(path)) return true;
    for (let i = path.indexOf("/"); i >= 0; i = path.indexOf("/", i + 1)) if (exact.has(path.slice(0, i))) return true;
    return false;
  });
}

/// The first parent a kept commit names, if any.
export function parentOf(bytes: Uint8Array): Uint8Array | null {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  return view.getUint32(0, true) > 0 ? bytes.slice(4, 36) : null;
}

/// Every parent of a kept commit, the first first.
export function parentsOf(bytes: Uint8Array): Uint8Array[] {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  return Array.from({ length: view.getUint32(0, true) }, (_, i) => bytes.slice(4 + 32 * i, 36 + 32 * i));
}

/// What follows the tree and the parents in the Git commit a kept commit is.
export function restOf(bytes: Uint8Array): Uint8Array {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const at = 4 + 32 * view.getUint32(0, true);
  return bytes.subarray(at + 4, at + 4 + view.getUint32(at, true));
}

/// Git's commit object (`git::git_commit_bytes` on the other side): its tree, its parents, and
/// the rest as it was kept.
export function gitCommitBytes(tree: Uint8Array, parents: Uint8Array[], rest: Uint8Array): Uint8Array {
  const head = new TextEncoder().encode(`tree ${hex(tree)}\n${parents.map((p) => `parent ${hex(p)}\n`).join("")}`);
  const out = new Uint8Array(head.length + rest.length);
  out.set(head);
  out.set(rest, head.length);
  return out;
}
