// A pull request's commits as patches, as `git format-patch --stdout --no-signature base..head`
// writes them (`docs/comm.md`, "Through `gh`"), and what `gh` is told of each commit.
//
// The mail is Git's to the byte: its `pretty.c` (`pp_user_info`, `pp_title_line`, `pp_remainder`,
// `add_rfc2047`), `utf8.c` (`strbuf_add_wrapped_text`) and `diff.c` (`show_stats`, `diff_summary`)
// are followed here line for line, on the commit's bytes, as Git takes them: one character to a
// byte. Each patch's diff is `pulldiff.ts`'s, which is `git diff`'s.

import { Refused, type Differ, type FileDiff, patchOf, quoted, renameName, SAME } from "./pulldiff.ts";

/// Who made a commit and when, as Git splits an ident line (`split_ident_line`).
/// `time` is exact only where `far` is false: past JavaScript's dates it is said as far.
export type Ident = { name: Uint8Array; mail: Uint8Array; time: number; tz: number; far: boolean; said: string };
/// A commit's headers and message, from what follows its tree and parents.
export type Said = { author: Ident | null; committer: Ident | null; encoding: string | null; message: Uint8Array };

const isspace = (c: number) => c === 0x20 || (c >= 0x09 && c <= 0x0d);
const isalnum = (c: number) => (c >= 0x30 && c <= 0x39) || (c >= 0x41 && c <= 0x5a) || (c >= 0x61 && c <= 0x7a);
/// Git's `non_ascii`: the high bit set, or an escape (ISO-2022).
const nonAscii = (c: number) => c >= 0x80 || c === 0x1b;
/// Bytes as a string of one character to a byte, and back.
const latin = (bytes: Uint8Array) => {
  let out = "";
  for (let i = 0; i < bytes.length; i += 8192) out += String.fromCharCode(...bytes.subarray(i, i + 8192));
  return out;
};
export const latinBytes = (text: string) => Uint8Array.from(text, (c) => c.charCodeAt(0));
/// The most seconds since 1970 a date is said in: as far as JavaScript's dates go.
const LATEST = 8_640_000_000_000;

function splitIdent(line: Uint8Array): Ident | null {
  const lt = line.indexOf(0x3c);
  if (lt < 0) return null;
  let nameEnd = 0;
  for (let i = lt - 1; i >= 0; i--) {
    if (!isspace(line[i]!)) {
      nameEnd = i + 1;
      break;
    }
  }
  const gt = line.indexOf(0x3e, lt + 1);
  if (gt < 0) return null;
  // The date follows the last `>`, as Git looks for it.
  let at = line.lastIndexOf(0x3e) + 1;
  while (at < line.length && isspace(line[at]!)) at++;
  const digits = (from: number) => {
    let to = from;
    while (to < line.length && line[to]! >= 0x30 && line[to]! <= 0x39) to++;
    return to;
  };
  const dateEnd = digits(at);
  if (dateEnd === at) return null;
  let tzAt = dateEnd;
  while (tzAt < line.length && isspace(line[tzAt]!)) tzAt++;
  if (tzAt >= line.length || (line[tzAt] !== 0x2b && line[tzAt] !== 0x2d)) return null;
  const tzEnd = digits(tzAt + 1);
  if (tzEnd === tzAt + 1) return null;
  const time = Number(latin(line.subarray(at, dateEnd)));
  const tz = Number(latin(line.subarray(tzAt + 1, tzEnd))) * (line[tzAt] === 0x2d ? -1 : 1);
  if (!Number.isSafeInteger(tz) || Math.abs(tz) >= 2 ** 31) return null;
  // A date past what JavaScript's dates go to is still the author's (hundred and first round: it
  // was taken for no author at all); it is not worked out into a day.
  const far = !Number.isSafeInteger(time) || time > LATEST;
  return { name: line.subarray(0, nameEnd), mail: line.subarray(lt + 1, gt), time, tz, far, said: latin(line.subarray(at, tzEnd)) };
}

/// What a commit says: its headers up to the first empty line, and the message after it.
export function said(rest: Uint8Array): Said {
  const out: Said = { author: null, committer: null, encoding: null, message: new Uint8Array() };
  let at = 0;
  while (at < rest.length) {
    const end = rest.indexOf(0x0a, at);
    const line = rest.subarray(at, end < 0 ? rest.length : end);
    at = end < 0 ? rest.length : end + 1;
    if (line.length === 0) {
      out.message = rest.subarray(at);
      break;
    }
    const text = latin(line.subarray(0, 10));
    if (text.startsWith("author ")) out.author ??= splitIdent(line.subarray(7));
    else if (text.startsWith("committer ")) out.committer ??= splitIdent(line.subarray(10));
    else if (text.startsWith("encoding ")) out.encoding = latin(line.subarray(9));
  }
  return out;
}

/// The last second GitHub's way of saying a date has four digits of year for.
const LAST_ISO = 253_402_300_799;
/// When, as GitHub says it: in UTC, to the second. None past the year 9999, which that form has
/// no year for (hundred and first round: `+010000-…`, which gh cannot read, and no commit of the
/// pull request was shown).
export const isoOf = (ident: Ident | null) =>
  ident && !ident.far && ident.time <= LAST_ISO ? new Date(ident.time * 1000).toISOString().replace(/\.\d{3}Z$/, "Z") : null;

/// Git's `%s`, the first paragraph's lines joined by a space, and `%b`, what follows it.
export function headline(message: Uint8Array): { subject: string; body: string } {
  const text = latin(message);
  let at = skipBlank(text, 0);
  const lines: string[] = [];
  for (;;) {
    const [line, next] = oneLine(text, at);
    at = next;
    if (line.length === 0 || trimEnd(line).length === 0) break;
    lines.push(trimEnd(line));
  }
  const decode = (s: string) => new TextDecoder().decode(latinBytes(s));
  return { subject: decode(lines.join(" ")), body: decode(text.slice(skipBlank(text, at))) };
}

/// A line with its newline, and where the next begins.
function oneLine(text: string, at: number): [string, number] {
  const end = text.indexOf("\n", at);
  const next = end < 0 ? text.length : end + 1;
  return [text.slice(at, next), next];
}
function trimEnd(line: string): string {
  let end = line.length;
  while (end > 0 && isspace(line.charCodeAt(end - 1))) end--;
  return line.slice(0, end);
}
function skipBlank(text: string, at: number): number {
  for (;;) {
    const [line, next] = oneLine(text, at);
    if (line.length === 0 || trimEnd(line).length > 0) return at;
    at = next;
  }
}

const lastLineLength = (sb: string) => sb.length - (sb.lastIndexOf("\n") + 1);

/// Git's `display_mode_esc_sequence_len`: a colour, which takes no room.
function escapeLength(text: string, at: number): number {
  if (text.charCodeAt(at) !== 0x1b || text.charCodeAt(at + 1) !== 0x5b) return 0;
  let p = at + 2;
  while (p < text.length && /[0-9;]/.test(text[p]!)) p++;
  return text[p] === "m" ? p + 1 - at : 0;
}

/// Git's `pick_one_utf8_char`: how many bytes the character at `at` is, `0` for none.
function utf8Length(text: string, at: number): number {
  const s = (i: number) => (at + i < text.length ? text.charCodeAt(at + i) : -1);
  const cont = (i: number) => (s(i) & 0xc0) === 0x80 && s(i) >= 0;
  const c = s(0);
  if (c < 0) return 0;
  if (c < 0x80) return 1;
  if ((c & 0xe0) === 0xc0) return cont(1) && (c & 0xfe) !== 0xc0 ? 2 : 0;
  if ((c & 0xf0) === 0xe0) {
    if (!cont(1) || !cont(2)) return 0;
    if ((c === 0xe0 && (s(1) & 0xe0) === 0x80) || (c === 0xed && (s(1) & 0xe0) === 0xa0) || (c === 0xef && s(1) === 0xbf && (s(2) & 0xfe) === 0xbe)) return 0;
    return 3;
  }
  if ((c & 0xf8) === 0xf0) {
    if (!cont(1) || !cont(2) || !cont(3)) return 0;
    if ((c === 0xf0 && (s(1) & 0xf0) === 0x80) || (c === 0xf4 && s(1) > 0x8f) || c > 0xf4) return 0;
    return 4;
  }
  return 0;
}

/// Git's `git_wcwidth` of an ASCII character: what is wrapped here is ASCII alone, as anything
/// else is written in RFC 2047's words.
const asciiWidth = (c: number) => (c === 0 ? 0 : c < 0x20 || c === 0x7f ? -1 : 1);

/// Git's `strbuf_add_wrapped_text`, of ASCII: `text` after `buf`, its lines at most `width`
/// columns, broken at spaces; a negative `indent1` is the columns already taken.
function wrapped(buf: string, text: string, indent1: number, indent2: number, width: number): string {
  let out = buf;
  let at = 0;
  let bol = 0;
  let indent = indent1;
  let w = indent1;
  let space: number | null = null;
  if (indent < 0) {
    w = -indent;
    space = 0;
  }
  const charAt = (i: number) => (i < text.length ? text.charCodeAt(i) : 0);
  for (;;) {
    for (let skip = escapeLength(text, at); skip; skip = escapeLength(text, at)) at += skip;
    const c = charAt(at);
    if (!c || isspace(c)) {
      let breakLine = false;
      if (w <= width || space === null) {
        let start = bol;
        if (!c && at === start) return out;
        if (space !== null) start = space;
        else out += " ".repeat(Math.max(indent, 0));
        out += text.slice(start, at);
        if (!c) return out;
        space = at;
        if (c === 0x09) w |= 0x07;
        else if (c === 0x0a) {
          space++;
          if (charAt(space) === 0x0a) {
            out += "\n";
            breakLine = true;
          } else if (!isalnum(charAt(space))) breakLine = true;
          else out += " ";
        }
        if (!breakLine) {
          w++;
          at++;
          continue;
        }
      }
      out += "\n";
      at = bol = space! + (isspace(charAt(space!)) ? 1 : 0);
      space = null;
      w = indent = indent2;
      continue;
    }
    w += asciiWidth(c);
    at++;
  }
}

const RFC2047_SUBJECT = 0;
const RFC2047_ADDRESS = 1;
function rfc2047Special(c: number, type: number): boolean {
  if (nonAscii(c) || c < 0x20 || c > 0x7e) return true;
  if (isspace(c) || c === 0x3d || c === 0x3f || c === 0x5f) return true;
  if (type !== RFC2047_ADDRESS) return false;
  return !(isalnum(c) || c === 0x21 || c === 0x2a || c === 0x2b || c === 0x2d || c === 0x2f);
}
function needsRfc2047(text: string): boolean {
  for (let i = 0; i < text.length; i++) {
    const c = text.charCodeAt(i);
    if (nonAscii(c) || c === 0x0a) return true;
    if (c === 0x3d && text[i + 1] === "?") return true;
  }
  return false;
}
/// Git's `add_rfc2047`: in quoted-printable words of at most 76 columns, a character whole.
function rfc2047(buf: string, text: string, type: number): string {
  const MAX = 76;
  let lineLen = lastLineLength(buf) + "UTF-8".length + 5;
  let out = `${buf}=?UTF-8?q?`;
  for (let i = 0; i < text.length; ) {
    const chrlen = utf8Length(text, i) || 1;
    const special = chrlen > 1 || rfc2047Special(text.charCodeAt(i), type);
    const encodedLen = special ? 3 * chrlen : 1;
    if (lineLen + encodedLen + 2 > MAX) {
      out += "?=\n =?UTF-8?q?";
      lineLen = "UTF-8".length + 5 + 1;
    }
    for (let k = 0; k < chrlen; k++) {
      const c = text.charCodeAt(i + k);
      out += special ? `=${c.toString(16).toUpperCase().padStart(2, "0")}` : text[i + k];
    }
    lineLen += encodedLen;
    i += chrlen;
  }
  return `${out}?=`;
}
const rfc822Special = (c: string) => '()<>[]:;@,."\\'.includes(c);
const rfc822Quoted = (text: string) => `"${text.replace(/["\\]/g, (c) => `\\${c}`)}"`;

const DAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
/// Git's RFC 2822 date: the time where it was made, and its offset as it was written.
function rfc2822(time: number, tz: number): string {
  const minutes = Math.abs(tz);
  const offset = (Math.trunc(minutes / 100) * 60 + (minutes % 100)) * (tz < 0 ? -1 : 1);
  const d = new Date((time + offset * 60) * 1000);
  const two = (n: number) => String(n).padStart(2, "0");
  return `${DAYS[d.getUTCDay()]}, ${d.getUTCDate()} ${MONTHS[d.getUTCMonth()]} ${d.getUTCFullYear()} ${two(d.getUTCHours())}:${two(d.getUTCMinutes())}:${two(d.getUTCSeconds())} ${tz < 0 ? "-" : "+"}${String(minutes).padStart(4, "0")}`;
}

/// One commit as `format-patch` writes it before its diff: the mail's headers and its message.
/// `nr` of `total`, where `total` is none for a lone patch. Refused where Git would read the
/// commit otherwise than here: in another encoding, or cut at a NUL.
function mail(rest: Uint8Array, nr: number, total: number): string {
  if (rest.includes(0)) throw new Refused("a commit of the pull request has a NUL in what it says: Git would cut it there, and its patch is not made here");
  const commit = said(rest);
  if (commit.encoding !== null && !/^utf-?8$/i.test(commit.encoding)) throw new Refused(`a commit of the pull request is in the encoding \`${commit.encoding.slice(0, 64)}\`: its patch is not made here`);
  if (!commit.author) throw new Refused("a commit of the pull request has no author Git can read: its patch is not made here");
  // Git dies where the date is before 1970 in the zone it was made in (`gm_time_t`), and writes
  // what it gives a date past the year 275,760, which is not worked out here.
  // Both are of the time where it was made: the last second there is, east of Greenwich, is past
  // it there (a review of mizchi/newvcs#110: its date was `undefined, NaN …`).
  const { time, tz, far } = commit.author;
  const minutes = Math.abs(tz);
  const there = time + (Math.trunc(minutes / 100) * 60 + (minutes % 100)) * (tz < 0 ? -60 : 60);
  if (!far && there < 0) {
    throw new Refused(`a commit of the pull request has an author date before 1970 where it was made (\`${commit.author.said}\`): Git's format-patch will not write it, and its patch is not made here`);
  }
  if (far || there > LATEST) throw new Refused(`a commit of the pull request has an author date past the year 275,760 (\`${commit.author.said.slice(0, 64)}\`), which is not worked out here: its patch is not made here`);
  const message = latin(commit.message);
  const name = latin(commit.author.name);
  const address = latin(commit.author.mail);
  // `pp_user_info`.
  let sb = "From: ";
  let max = 78;
  if (needsRfc2047(name)) {
    sb = rfc2047(sb, name, RFC2047_ADDRESS);
    max = 76;
  } else if ([...name].some(rfc822Special)) sb = wrapped(sb, rfc822Quoted(name), -6, 1, 78);
  else sb = wrapped(sb, name, -6, 1, 78);
  if (max < lastLineLength(sb) + 2 + address.length + 1) sb += "\n";
  sb += ` <${address}>\nDate: ${rfc2822(commit.author.time, commit.author.tz)}\n`;
  // `pp_title_line`.
  let at = skipBlank(message, 0);
  const title: string[] = [];
  for (;;) {
    const [line, next] = oneLine(message, at);
    at = next;
    if (line.length === 0 || trimEnd(line).length === 0) break;
    title.push(trimEnd(line));
  }
  const subject = title.join(" ");
  sb += total > 0 ? `Subject: [PATCH ${String(nr).padStart(String(total).length, "0")}/${total}] ` : "Subject: [PATCH] ";
  sb = needsRfc2047(subject) ? rfc2047(sb, subject, RFC2047_SUBJECT) : wrapped(sb, subject, -lastLineLength(sb), 1, 78);
  sb += "\n";
  if ([...message].some((c) => nonAscii(c.charCodeAt(0)))) sb += "MIME-Version: 1.0\nContent-Type: text/plain; charset=UTF-8\nContent-Transfer-Encoding: 8bit\n";
  sb += "\n";
  // `pp_remainder`, then the end trimmed and one newline, and an empty line where nothing
  // followed the headers.
  const beginning = sb.length;
  let first = true;
  for (;;) {
    const [line, next] = oneLine(message, at);
    at = next;
    if (line.length === 0) break;
    const kept = trimEnd(line);
    if (kept.length === 0 && first) continue;
    first = false;
    sb += `${kept}\n`;
  }
  sb = `${trimEnd(sb)}\n`;
  if (sb.length <= beginning) sb += "\n";
  return sb;
}

/// `--stat` as `format-patch` draws it (`show_stats`, 72 columns), the line of how much, and
/// what happened to files as files (`diff_summary`).
function stat(files: FileDiff[]): string {
  const WIDTH = 72;
  const sizes = (f: FileDiff): [number, number] | null => {
    // Contents that are as they were are not counted; nor are none on either side.
    const [old, now] = [f.old?.bytes.length ?? 0, f.new?.bytes.length ?? 0];
    if ((f.old && f.new && f.old.sha === f.new.sha) || (old === 0 && now === 0)) return null;
    return [old, now];
  };
  const rows = files.map((f) => ({ f, name: f.from === null ? quoted(f.path) : renameName(f.from, f.path), lines: f.binary ? null : f.additions + f.deletions }));
  const most = Math.max(0, ...rows.map((r) => r.lines ?? 0));
  const digits = Math.max(String(most).length, rows.some((r) => r.lines === null) ? 3 : 1);
  const width = Math.max(WIDTH, 16 + 6 + digits);
  let nameWidth = Math.max(0, ...rows.map((r) => r.name.length));
  const binWidth = Math.max(
    0,
    ...rows
      .filter((r) => r.lines === null)
      .map((r) => {
        const [old, now] = sizes(r.f) ?? [0, 0];
        return 14 + String(old).length + String(now).length;
      }),
  );
  let barWidth = most + 4 > binWidth ? most : binWidth - 4;
  if (nameWidth + digits + 6 + barWidth > width) {
    if (barWidth > Math.trunc((width * 3) / 8) - digits - 6) barWidth = Math.max(Math.trunc((width * 3) / 8) - digits - 6, 6);
    if (nameWidth > width - digits - 6 - barWidth) nameWidth = width - digits - 6 - barWidth;
    else barWidth = width - digits - 6 - nameWidth;
  }
  const scaling = barWidth <= most && most > 0;
  const scaled = (n: number) => (n === 0 ? 0 : 1 + Math.trunc((n * (barWidth - 1)) / most));
  let out = "";
  let [added, removed] = [0, 0];
  for (const { f, name: full, lines } of rows) {
    let name = full;
    let room = nameWidth;
    // A name too long for its column loses its start, from a slash on where there is one.
    if (name.length > nameWidth) {
      room = nameWidth - 3;
      let kept = name.slice(name.length - room);
      const slash = kept.indexOf("/");
      if (slash >= 0) kept = kept.slice(slash);
      name = `...${kept}`;
      room += 3;
    }
    name = name.padEnd(room);
    if (lines === null) {
      const s = sizes(f);
      out += s ? ` ${name} | ${"Bin".padStart(digits)} ${s[0]} -> ${s[1]} bytes\n` : ` ${name} | ${"Bin".padStart(digits)}\n`;
      continue;
    }
    added += f.additions;
    removed += f.deletions;
    let [plus, minus] = [f.additions, f.deletions];
    if (scaling) {
      let total = scaled(plus + minus);
      if (total < 2 && plus > 0 && minus > 0) total = 2;
      if (plus < minus) {
        plus = scaled(plus);
        minus = total - plus;
      } else {
        minus = scaled(minus);
        plus = total - minus;
      }
    }
    out += `${` ${name} | ${String(lines).padStart(digits)} ${"+".repeat(plus)}${"-".repeat(minus)}`.trimEnd()}\n`;
  }
  const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;
  out += ` ${plural(files.length, "file")} changed`;
  if (added > 0 || removed === 0) out += `, ${plural(added, "insertion")}(+)`;
  if (removed > 0 || added === 0) out += `, ${plural(removed, "deletion")}(-)`;
  out += "\n";
  const octal = (mode: number) => mode.toString(8).padStart(6, "0");
  for (const f of files) {
    if (!f.old && f.new) out += ` create mode ${octal(f.new.mode)} ${quoted(f.path)}\n`;
    else if (f.old && !f.new) out += ` delete mode ${octal(f.old.mode)} ${quoted(f.path)}\n`;
    else if (f.old && f.new && f.from !== null) {
      out += ` rename ${renameName(f.from, f.path)} (${Math.trunc((f.score * 100) / SAME)}%)\n`;
      if (f.old.mode !== f.new.mode) out += ` mode change ${octal(f.old.mode)} => ${octal(f.new.mode)}\n`;
    } else if (f.old && f.new && f.old.mode !== f.new.mode) out += ` mode change ${octal(f.old.mode)} => ${octal(f.new.mode)} ${quoted(f.path)}\n`;
  }
  return out;
}

/// The commits, oldest first, each with Git's id of it and what it changes: the patches, as
/// bytes. Refused where a patch would hold what is not made here: a binary patch.
export function patches(differ: Differ, commits: { sha: string; rest: Uint8Array; files: FileDiff[] }[]): Uint8Array {
  const parts: Uint8Array[] = [];
  const total = commits.length > 1 ? commits.length : 0;
  commits.forEach((c, i) => {
    for (const f of c.files) {
      // Contents as they were, as a file still (a move, a change of mode), are no patch; a file
      // become a link of the same bytes is the file removed and the link added (a review of
      // mizchi/newvcs#110).
      const kept = f.old && f.new && f.old.sha === f.new.sha && (f.old.mode & 0o170000) === (f.new.mode & 0o170000);
      if (f.binary && !kept) {
        throw new Refused(`\`${f.path}\` is binary: Git gives it as a binary patch, which is not made here (its diff is: \`gh pr diff\` without \`--patch\`)`);
      }
    }
    let head = `${i > 0 ? "\n" : ""}From ${c.sha} Mon Sep 17 00:00:00 2001\n${mail(c.rest, i + 1, total)}`;
    if (c.files.length > 0) head += `---\n${stat(c.files)}\n`;
    parts.push(latinBytes(head));
    for (const f of c.files) patchOf(differ, f, parts);
  });
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
}
