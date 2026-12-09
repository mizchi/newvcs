// What Git's fsck holds the two files it reads from a tree to, `.gitmodules` and
// `.gitattributes` (Git 2.56): `src/fsck.rs` of nv on the other side, both held to Git's own fsck
// by `tests/dotfile-cases.txt`. A Git remote that checks what it is pushed refuses a history that
// breaks one of these, and a `.gitmodules` that breaks one is how submodules were made to run
// commands; the refs here are exported to Git.

import { dotName, nameText, remembered } from "./commit.ts";

export type Dotfile = "modules" | "attributes";

const MODE_DIR = 0o40000;
const MODE_GITLINK = 0o160000;
const MODE_LINK = 0o120000;

/// Which of the two a name is, to a file system.
/// `dotfile`, remembered for the names of the paths of a push.
const dotfileOf = remembered(dotfile);

export function dotfile(name: string): Dotfile | null {
  if (dotName(name, "gitmodules", "gi7eba")) return "modules";
  if (dotName(name, "gitattributes", "gi7d29")) return "attributes";
  return null;
}

/// What is wrong, to Git, with an entry at a name `dotfile` knows: either is read as a file.
export function entrySaid(path: string, name: string, mode: number): string | null {
  const kind = dotfile(name);
  if (!kind) return null;
  const what = mode === MODE_DIR ? "a directory" : mode === MODE_GITLINK ? "another repository's commit" : mode === MODE_LINK && kind === "modules" ? "a link" : null;
  return what ? `\`${path}\` is ${what} where Git reads the file \`.git${kind}\`, and Git's fsck refuses it` : null;
}

/// What is wrong with a path that has one of the two as a directory on its way.
export function pathSaid(path: string): string | null {
  const parts = path.split("/");
  const at = parts.slice(0, -1).findIndex((part) => dotfileOf(part) !== null);
  return at < 0 ? null : entrySaid(parts.slice(0, at + 1).join("/"), parts[at]!, MODE_DIR);
}

/// What is wrong with the content of a file at a name `dotfile` knows, if anything.
export function contentSaid(path: string, kind: Dotfile, bytes: Uint8Array): string | null {
  const why = kind === "modules" ? modulesSaid(bytes) : attributesSaid(bytes);
  return why ? `\`${path}\` is a file Git's fsck refuses: ${why}` : null;
}

function attributesSaid(bytes: Uint8Array): string | null {
  if (bytes.length > 100 * 1024 * 1024) return "an attributes file of more than 100 MB";
  const end = bytes.indexOf(0);
  const text = end < 0 ? bytes : bytes.subarray(0, end);
  let start = 0;
  for (;;) {
    const nl = text.indexOf(10, start);
    const stop = nl < 0 ? text.length : nl;
    if (stop - start >= 2048) return "a line of 2,048 bytes or more";
    if (nl < 0) return null;
    start = nl + 1;
  }
}

const cStr = (bytes: Uint8Array) => {
  const end = bytes.indexOf(0);
  return end < 0 ? bytes : bytes.subarray(0, end);
};
const latin = (bytes: Uint8Array) => String.fromCharCode(...bytes);
const sep = (b: number | undefined) => b === 0x2f || b === 0x5c;

function modulesSaid(bytes: Uint8Array): string | null {
  let said: string | null = null;
  readConfig(bytes, (variable, value) => {
    if (said !== null) return;
    const prefix = new TextEncoder().encode("submodule.");
    if (variable.length < prefix.length || prefix.some((b, i) => variable[i] !== b)) return;
    const rest = variable.subarray(prefix.length);
    const dot = rest.lastIndexOf(0x2e);
    if (dot < 0) return;
    const name = cStr(rest.subarray(0, dot));
    const key = latin(rest.subarray(dot + 1));
    const v = value === null ? null : cStr(value);
    const shown = JSON.stringify(nameText.decode(name));
    if (!nameOk(name)) said = `a submodule named ${shown}`;
    else if (key === "url" && v !== null && !urlOk(v)) said = `the url of submodule ${shown}`;
    else if (key === "path" && v !== null && v[0] === 0x2d) said = `the path of submodule ${shown} is an option`;
    else if (key === "update" && v !== null && v[0] === 0x21) said = `submodule ${shown} is updated by a command`;
  });
  return said;
}

/// `check_submodule_name`: not empty, and no `..` as a component.
function nameOk(name: Uint8Array): boolean {
  if (name.length === 0) return false;
  let start = 0;
  for (let i = 0; i <= name.length; i++) {
    if (i === name.length || sep(name[i])) {
      if (i - start === 2 && name[start] === 0x2e && name[start + 1] === 0x2e) return false;
      start = i + 1;
    }
  }
  return true;
}

const startsWith = (bytes: Uint8Array, text: string) => bytes.length >= text.length && [...text].every((c, i) => bytes[i] === c.charCodeAt(0));

/// `check_submodule_url`.
function urlOk(url: Uint8Array): boolean {
  if (url[0] === 0x2d) return false;
  const dot = (p: Uint8Array) => p.length >= 2 && p[0] === 0x2e && sep(p[1]);
  const dotdot = (p: Uint8Array) => p.length >= 3 && p[0] === 0x2e && p[1] === 0x2e && sep(p[2]);
  if (dot(url) || dotdot(url) || startsWith(url, "git://")) {
    if (cStr(urlDecode(url)).includes(10)) return false;
    let next = url;
    let ups = 0;
    for (;;) {
      if (dotdot(next)) {
        ups++;
        next = next.subarray(3);
      } else if (dot(next)) next = next.subarray(2);
      else break;
    }
    return !(ups > 0 && (next[0] === 0x3a || next[0] === 0x2f));
  }
  for (const prefix of ["http::", "https::", "ftp::", "ftps::"]) if (startsWith(url, prefix)) return curlOk(url.subarray(prefix.length));
  for (const prefix of ["http://", "https://", "ftp://", "ftps://"]) if (startsWith(url, prefix)) return curlOk(url);
  return true;
}

/// A curl URL as Git from 2.44 takes one: `url_normalize` takes it, and no line feed is in
/// what it makes once decoded.
function curlOk(url: Uint8Array): boolean {
  const normal = urlNormalize(cStr(url));
  return normal !== null && !cStr(urlDecode(normal)).includes(10);
}

const alnum = (b: number) => (b >= 0x30 && b <= 0x39) || (b >= 0x41 && b <= 0x5a) || (b >= 0x61 && b <= 0x7a);
const lower = (b: number) => (b >= 0x41 && b <= 0x5a ? b + 0x20 : b);
const among = (b: number, chars: string) => chars.includes(String.fromCharCode(b));

/// `url_normalize` (Git's urlmatch.c), or null where it refuses the URL; as `url_normalize` in
/// `src/fsck.rs`, which says what it takes.
function urlNormalize(url: Uint8Array): Uint8Array | null {
  const reserved = ":/?#[]@!$&'()*+,;=";
  const hexOf = (b: number | undefined) => (b === undefined ? -1 : b >= 0x30 && b <= 0x39 ? b - 0x30 : b >= 0x41 && b <= 0x46 ? b - 0x37 : b >= 0x61 && b <= 0x66 ? b - 0x57 : -1);
  const norm: number[] = [];
  const escapes = (from: Uint8Array): boolean => {
    for (let at = 0; at < from.length; ) {
      let ch = from[at++]!;
      let was = false;
      if (ch === 0x25) {
        const [high, low] = [hexOf(from[at]), hexOf(from[at + 1])];
        if (high < 0 || low < 0) return false;
        ch = (high << 4) | low;
        at += 2;
        was = true;
      }
      if (ch <= 0x1f || ch >= 0x7f || among(ch, ' <>"%{}|\\^`') || (was && among(ch, reserved))) {
        norm.push(0x25, ...new TextEncoder().encode(ch.toString(16).toUpperCase().padStart(2, "0")));
      } else norm.push(ch);
    }
    return true;
  };
  const slash = (u: Uint8Array) => {
    const at = u.findIndex((b) => b === 0x2f || b === 0x3f || b === 0x23);
    return at < 0 ? u.length : at;
  };
  let scheme = 0;
  while (scheme < url.length && (alnum(url[scheme]!) || among(url[scheme]!, "+.-"))) scheme++;
  const isAlpha = (b: number | undefined) => b !== undefined && alnum(b) && !(b >= 0x30 && b <= 0x39);
  if (scheme === 0 || !isAlpha(url[0]) || url[scheme] !== 0x3a || url[scheme + 1] !== 0x2f || url[scheme + 2] !== 0x2f) return null;
  for (const b of url.subarray(0, scheme + 3)) norm.push(lower(b));
  let rest = url.subarray(scheme + 3);
  const at = rest.indexOf(0x40);
  if (at >= 0 && at < slash(rest)) {
    if (!escapes(rest.subarray(0, at))) return null;
    norm.push(0x40);
    rest = rest.subarray(at + 1);
  }
  const startsWithNorm = (text: string) => [...text].every((c, i) => norm[i] === c.charCodeAt(0));
  const end = slash(rest);
  const host = !(rest.length === 0 || among(rest[0]!, ":/?#"));
  if (!host && !startsWithNorm("file:")) return null;
  let colon = end;
  for (let i = end - 1; i >= 0; i--) {
    if (rest[i] === 0x3a || rest[i] === 0x5d) {
      if (rest[i] === 0x3a) colon = i;
      break;
    }
  }
  if (!host && colon < end && colon + 1 !== end) return null;
  for (const b of rest.subarray(0, colon)) if (!(alnum(b) || among(b, ".-_[:]"))) return null;
  for (const b of rest.subarray(0, colon)) norm.push(lower(b));
  if (colon < end) {
    const given = rest.subarray(colon + 1, end);
    let zeros = 0;
    while (zeros < given.length && given[zeros] === 0x30) zeros++;
    const port = zeros === given.length && zeros > 0 ? given.subarray(zeros - 1) : given.subarray(zeros);
    const text = new TextDecoder("latin1").decode(port);
    const isDefault = (text === "80" && startsWithNorm("http:")) || (text === "443" && startsWithNorm("https:"));
    if (!(port.length === 0 || isDefault)) {
      if (![...port].every((b) => b >= 0x30 && b <= 0x39)) return null;
      const number = port.length <= 5 ? Number(text) : 0;
      if (number === 0 || number > 65535) return null;
      norm.push(0x3a, ...port);
    }
  }
  rest = rest.subarray(end);
  const pathStart = norm.length;
  norm.push(0x2f);
  if (rest[0] === 0x2f) rest = rest.subarray(1);
  for (;;) {
    const segStart = norm.length;
    const next = slash(rest);
    let skipSlash = false;
    if (!escapes(rest.subarray(0, next))) return null;
    const segment = String.fromCharCode(...norm.slice(segStart));
    if (segment === ".") {
      if (segStart === pathStart + 1) {
        norm.length -= 1;
        skipSlash = true;
      } else norm.length -= 2;
    } else if (segment === "..") {
      let prev = norm.length - 3;
      if (prev === pathStart) return null;
      prev--;
      while (norm[prev] !== 0x2f) prev--;
      if (prev === pathStart) {
        norm.length = prev + 1;
        skipSlash = true;
      } else norm.length = prev;
    }
    rest = rest.subarray(next);
    if (rest[0] !== 0x2f) break;
    rest = rest.subarray(1);
    if (!skipSlash) norm.push(0x2f);
  }
  if (!escapes(rest)) return null;
  return Uint8Array.from(norm);
}

/// `url_decode_mem`: what is before the first `:` as it is, `%xx` decoded after it, but for
/// `%00`, which Git leaves as it is.
function urlDecode(given: Uint8Array): Uint8Array {
  const url = cStr(given);
  const colon = url.indexOf(0x3a);
  const start = colon > 0 ? colon : 0;
  const out: number[] = [...url.subarray(0, start)];
  const hex = (b: number | undefined) => (b === undefined ? -1 : b >= 0x30 && b <= 0x39 ? b - 0x30 : b >= 0x41 && b <= 0x46 ? b - 0x37 : b >= 0x61 && b <= 0x66 ? b - 0x57 : -1);
  for (let at = start; at < url.length; ) {
    if (url[at] === 0x25 && at + 2 < url.length) {
      const [high, low] = [hex(url[at + 1]), hex(url[at + 2])];
      if (high >= 0 && low >= 0 && (high << 4) + low !== 0) {
        out.push((high << 4) + low);
        at += 3;
        continue;
      }
    }
    out.push(url[at]!);
    at++;
  }
  return Uint8Array.from(out);
}

/// Git's configuration format, read as `git_parse_source` reads it from a blob, as far as it is
/// configuration: each variable, `section[.subsection].key` with section and key in lower case,
/// and its value (`null` for a key with no `=`).
function readConfig(bytes: Uint8Array, each: (variable: Uint8Array, value: Uint8Array | null) => void): void {
  let at = 0;
  let eof = false;
  const NL = 10;
  const next = (): number => {
    if (at >= bytes.length) {
      eof = true;
      return NL;
    }
    const c = bytes[at++]!;
    if (c === 13 && bytes[at] === NL) {
      at++;
      return NL;
    }
    return c;
  };
  const space = (c: number) => c === 0x20 || c === 9 || c === NL || c === 13;
  const alpha = (c: number) => (c >= 0x41 && c <= 0x5a) || (c >= 0x61 && c <= 0x7a);
  const keyChar = (c: number) => alpha(c) || (c >= 0x30 && c <= 0x39) || c === 0x2d;
  const lower = (c: number) => (c >= 0x41 && c <= 0x5a ? c + 32 : c);
  const value = (): number[] | null => {
    const out: number[] = [];
    let spaces = 0;
    let quote = false;
    let comment = false;
    for (;;) {
      let c = next();
      if (c === NL) return quote ? null : out;
      if (comment) continue;
      if ((c === 0x20 || c === 9 || c === 13) && !quote) {
        if (out.length > 0) spaces++;
        continue;
      }
      if (!quote && (c === 0x3b || c === 0x23)) {
        comment = true;
        continue;
      }
      for (; spaces > 0; spaces--) out.push(0x20);
      if (c === 0x5c) {
        const e = next();
        if (e === NL) continue;
        if (e === 0x74) c = 9;
        else if (e === 0x62) c = 8;
        else if (e === 0x6e) c = NL;
        else if (e === 0x5c || e === 0x22) c = e;
        else return null;
        out.push(c);
        continue;
      }
      if (c === 0x22) {
        quote = !quote;
        continue;
      }
      out.push(c);
    }
  };
  let variable: number[] = [];
  let base = 0;
  let comment = false;
  for (;;) {
    let c = next();
    if (c === NL) {
      if (eof) return;
      comment = false;
      continue;
    }
    if (comment || space(c)) continue;
    if (c === 0x23 || c === 0x3b) {
      comment = true;
      continue;
    }
    if (c === 0x5b) {
      variable = [];
      let ok: boolean;
      for (;;) {
        c = next();
        if (eof) {
          ok = false;
          break;
        }
        if (c === 0x5d) {
          ok = true;
          break;
        }
        if (space(c)) {
          while (space(c)) {
            if (c === NL) return;
            c = next();
          }
          if (c !== 0x22) return;
          variable.push(0x2e);
          for (;;) {
            c = next();
            if (c === NL) return;
            if (c === 0x22) break;
            if (c === 0x5c) {
              c = next();
              if (c === NL) return;
            }
            variable.push(c);
          }
          ok = next() === 0x5d;
          break;
        }
        if (!keyChar(c) && c !== 0x2e) {
          ok = false;
          break;
        }
        variable.push(lower(c));
      }
      if (!ok || variable.length === 0) return;
      variable.push(0x2e);
      base = variable.length;
      continue;
    }
    if (!alpha(c)) return;
    variable.length = base;
    variable.push(lower(c));
    for (;;) {
      c = next();
      if (eof || !keyChar(c)) break;
      variable.push(lower(c));
    }
    while (c === 0x20 || c === 9) c = next();
    if (c === NL) {
      each(Uint8Array.from(variable), null);
      if (eof) return;
      continue;
    }
    if (c !== 0x3d) return;
    const v = value();
    if (v === null) return;
    each(Uint8Array.from(variable), Uint8Array.from(v));
    if (eof) return;
  }
}
