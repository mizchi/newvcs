#!/usr/bin/env python3
"""Crash-consistency explorer for nv, in the spirit of ALICE (Pillai et al., OSDI 2014)
and CrashMonkey (Mohan et al., OSDI 2018). Standard library only.

It answers one question: nv is built for a process killed at any moment, where everything
a finished system call did survives. What happens when the machine crashes instead, and
writes the kernel had not yet put on disk are lost, or reach it in another order?

How it works
------------
1. record:   build a small workspace with the binary, copy it (the state before), run one
             nv command under strace, and keep the trace.
2. rebuild:  turn the trace into logical file-system operations on the workspace and its
             store: creat, mkdir, rmdir, rename, link, unlink, symlink (directory
             operations); write at an offset and truncate (data operations, per inode);
             fsync of a file, fsync of a directory, sync. A clone (FICLONE,
             copy_file_range, sendfile) is a write of the source's bytes at that moment.
3. generate: crash states. Each is a crash point (the operations issued before it) and a
             choice of which of them persisted, under one of three persistence models:

  kill          Every operation before the crash point persisted. What nv is built for:
                it should find nothing. These are also the "pure prefixes", every one of
                them enumerated.

  ext4-ordered  ext4 with data=ordered and delayed allocation (this machine's `/`).
                - Directory operations persist in program order, as a prefix (they go
                  through the one jbd2 journal, committed in order).
                - The data and size of each file persist separately, per inode, as a
                  prefix of that inode's writes, and may lag behind any later directory
                  operation (delayed allocation: blocks are not even allocated until
                  writeback, up to dirty_expire_centisecs = 30 s later, so the journal can
                  commit a rename long before the renamed file's data is on disk). This is
                  the "zero-length file after a crash" behaviour of ext4.
                - But data never persists ahead of a directory operation made before it:
                  an extending write (every write nv makes is an append or into a new file)
                  is durable only once the transaction that allocates its blocks and sets
                  the new size commits; that transaction is opened at writeback, after the
                  write, and jbd2 commits transactions in order. So a persisted write means
                  every directory operation before it persisted too.
                - auto_da_alloc (Documentation/admin-guide/ext4.rst, "auto_da_alloc"): a
                  rename that replaces an existing file forces the renamed inode's delayed
                  blocks to be allocated, so in data=ordered they are written before that
                  rename commits: if the rename persisted, the file's earlier data did too.
                  A truncate to 0 of a non-empty file does the same at close. A rename onto
                  a name that did not exist carries nothing (fs/ext4/namei.c, ext4_rename:
                  `if (new.inode && ...) ext4_alloc_da_blocks(old.inode)`).
                - fsync(file) persists that file's data and, since ext4 commits the running
                  transaction, every earlier directory operation. fsync(dir) likewise.
                - With probability --zero-prob (default 0.25) a file whose last writes did
                  not persist keeps its new size with zeros in their place. This is a
                  guess: data=ordered is meant to prevent exactly this, and states that
                  depend on it are tagged `zeros` so they can be told apart.

  weak          POSIX at its weakest, or APFS without F_FULLFSYNC. Any operation not made
                durable may or may not persist, independently across files and across
                directory operations. Only dependencies are kept (a rename or link persists
                only with whatever created its source name, an entry only with the mkdir
                of its directory). Within one file, writes persist as a prefix, and with
                probability 1/2 the tail that did not persist is zeros at the new size.
                fsync(file) makes that file's earlier writes durable (not its name);
                fsync(dir) makes the earlier entries of that directory durable.

             The number of states is bounded: every pure prefix (kill), plus --states
             random choices per model (seeded by --seed), deduplicated by content.
4. check:    materialize each state in a scratch copy and run nv on it, with this tool's
             own invariants as the oracle (see check_state):
             - names: every ref, roots.map and git.map record, .nv/workspace base/head/
               pushed/start, .nv/oplog, marks and notes name an object the segment has
               (this tool scans objects.seg as nv's own `scan` does);
             - recovery: `nv status`, `nv log`, `nv verify <store>`, `nv since . <id>` for
               each id `nv log` names, (`nv sync .` for push and sync), `nv snapshot .`,
               and `nv restore . <id>` to each logged id either work or refuse with a
               message; never a panic, never a timeout, never "done" with the wrong files
               (a restore is compared with the same restore in the uncrashed run), and the
               workspace is not left so that `nv status` fails for good;
             - nothing lost: every file the workspace had before the command is on disk
               after the crash or comes back from a state `nv log` names;
             - notes: where a note says a command was cut short (.nv/restoring, pushing,
               undoing, arriving, moving), nv refuses or finishes; a note that is there but
               unreadable (empty, zeros) must not be taken for "nothing was cut short".

Limits, said plainly
--------------------
- A materialized state is written fresh, so every file has a new ctime and the index
  (which knows files by size, mtime and ctime, and by the directory it was written in)
  is distrusted: nv re-reads every file. A real crash can leave a file whose size, mtime
  and ctime are what the index says and whose data is zeros; this tool cannot show what nv
  does then, only report states where that combination exists (finding `index-trusts`).
- Page-granular reordering inside one file (later bytes on disk before earlier ones) is not
  modelled: within a file, writes persist as a prefix.
- For push, the server keeps what it took. Crash points before the push request was fully
  sent are skipped (the server would not have it), so the client always crashed after.

Usage
-----
  tools/crash-states.py run [--scenario NAME ...] [--model M ...] [--seed S] [--states N]
  tools/crash-states.py run --scenario restore --model ext4-ordered --seed 1 --only 17 --keep
  tools/crash-states.py list
"""

import argparse
import hashlib
import json
import base64
import os
import random
import stat
import re
import secrets
import shlex
import shutil
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
DEFAULT_NV = os.path.join(REPO, "target", "release", "nv")
SERVER = os.environ.get("NV_SERVER", "http://localhost:8799")
TOKEN = os.environ.get("NV_TOKEN", "local-dev-key-not-a-secret")

TRACED = ",".join([
  "open", "openat", "creat", "close", "dup", "dup2", "dup3", "fcntl", "lseek",
  "write", "pwrite64", "writev", "pwritev", "pwritev2", "ftruncate", "truncate", "fallocate",
  "rename", "renameat", "renameat2", "link", "linkat", "unlink", "unlinkat", "mkdir", "mkdirat",
  "rmdir", "symlink", "symlinkat", "fsync", "fdatasync", "sync_file_range", "syncfs", "sync",
  "copy_file_range", "sendfile", "ioctl", "chdir", "fchdir", "clone", "clone3", "fork", "vfork",
  "sendto", "sendmsg", "connect",
])

DIR_OPS = {"creat", "mkdir", "rmdir", "rename", "link", "unlink", "symlink"}
DATA_OPS = {"write", "trunc"}
SYNC_OPS = {"fsync", "fsyncdir", "syncall"}
MODELS = ["kill", "ext4-ordered", "weak"]
NOTES = ["restoring", "pushing", "undoing", "arriving", "moving"]
HEX64 = re.compile(rb"\b[0-9a-f]{64}\b")


def env_for_nv():
  env = dict(os.environ)
  env.update({
    "NV_TOKEN": TOKEN,
    "GIT_AUTHOR_NAME": "a", "GIT_AUTHOR_EMAIL": "a@example.com",
    "GIT_COMMITTER_NAME": "c", "GIT_COMMITTER_EMAIL": "c@example.com",
    "GIT_AUTHOR_DATE": "2026-01-01T00:00:00Z", "GIT_COMMITTER_DATE": "2026-01-01T00:00:00Z",
    "GIT_CONFIG_GLOBAL": "/dev/null", "GIT_CONFIG_SYSTEM": "/dev/null",
  })
  return env


def run(argv, cwd, timeout=60, check=False):
  """One command, bounded: `timeout 60` around it, and a Python timeout behind that."""
  t0 = time.time()
  try:
    p = subprocess.run(["timeout", "-k", "5", str(timeout)] + argv, cwd=cwd, env=env_for_nv(),
                       stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=timeout + 15)
    rc, out, err = p.returncode, p.stdout, p.stderr
  except subprocess.TimeoutExpired as e:
    rc, out, err = 124, e.stdout or b"", e.stderr or b""
  if check and rc != 0:
    raise SystemExit(f"setup failed: {' '.join(argv)} in {cwd}: rc {rc}\n{err.decode(errors='replace')}")
  return {"argv": argv, "rc": rc, "out": out.decode(errors="replace"), "err": err.decode(errors="replace"),
          "ms": int((time.time() - t0) * 1000)}


# ---------------------------------------------------------------------------------------------
# Scenarios: a workspace built with the binary, and one command recorded in it.

def sh(cwd, script, nv):
  r = subprocess.run(["timeout", "120", "sh", "-ec", script], cwd=cwd, env=dict(env_for_nv(), NV=nv),
                     stdout=subprocess.PIPE, stderr=subprocess.PIPE)
  if r.returncode != 0:
    raise SystemExit(f"setup failed in {cwd}:\n{script}\n{r.stdout.decode()}\n{r.stderr.decode()}")
  return r.stdout.decode()


BASE = r"""
$NV git init -q ws
cd ws
printf 'alpha\n' > a.txt
mkdir -p d/e
printf 'bravo\n' > d/b.txt
printf 'charlie\n' > d/e/c.txt
$NV snapshot . >/dev/null
$NV commit . first >/dev/null
printf 'alpha two\n' >> a.txt
$NV snapshot . >/dev/null
$NV mark . m1 >/dev/null
$NV commit . second >/dev/null
"""
EDITS = r"""
printf 'bravo edited, not recorded\n' >> d/b.txt
printf 'new file, not recorded\n' > new.txt
"""


def remote_url():
  return f"{SERVER}/crash-{secrets.token_hex(4)}/repo"


def scenario_setup(name, top, nv):
  """Build the workspace `top/ws` for a scenario. Returns (argv, info)."""
  info = {}
  sh(top, BASE, nv)
  ws = os.path.join(top, "ws")
  if name == "snapshot":
    sh(ws, EDITS, nv)
    return [nv, "snapshot", "."], info
  if name == "commit":
    sh(ws, EDITS + "$NV snapshot . >/dev/null\nprintf 'more\\n' >> new.txt\n", nv)
    return [nv, "commit", ".", "third"], info
  if name == "mark":
    sh(ws, EDITS, nv)
    return [nv, "mark", ".", "m2"], info
  if name == "restore":
    sh(ws, EDITS + "$NV snapshot . >/dev/null\nprintf 'edited after the snapshot\\n' >> d/e/c.txt\n"
       "printf 'also new\\n' > d/new2.txt\n", nv)
    return [nv, "restore", ".", "m1"], info
  if name == "restore-pushed":
    url = remote_url()
    info["url"] = url
    sh(ws, f"$NV remote . {url} main >/dev/null\n$NV push . >/dev/null\n" + EDITS +
       "$NV snapshot . >/dev/null\nprintf 'edited after the snapshot\\n' >> d/e/c.txt\n", nv)
    return [nv, "restore", ".", "pushed"], info
  if name == "git-commit":
    sh(ws, EDITS + "$NV git add -A\n", nv)
    return [nv, "git", "commit", "-q", "-m", "third"], info
  if name == "push":
    url = remote_url()
    info["url"] = url
    sh(ws, f"$NV remote . {url} main >/dev/null\n$NV push . >/dev/null\n" + EDITS + "$NV commit . third >/dev/null\n"
       "printf 'after the commit\\n' >> a.txt\n", nv)
    return [nv, "push", "."], info
  if name == "sync":
    url = remote_url()
    info["url"] = url
    sh(ws, f"$NV remote . {url} main >/dev/null\n$NV push . >/dev/null\n", nv)
    # Another writer pushes a change of another path.
    sh(top, f"$NV clone {url} main other >/dev/null\ncd other\nprintf 'other writer\\n' > other.txt\n"
       "printf 'charlie by other\\n' >> d/e/c.txt\n$NV commit . theirs >/dev/null\n$NV push . >/dev/null\n", nv)
    sh(ws, "printf 'alpha three\\n' >> a.txt\n$NV commit . mine >/dev/null\n" + EDITS, nv)
    return [nv, "sync", "."], info
  raise SystemExit(f"no scenario {name}")


SCENARIOS = ["snapshot", "commit", "mark", "restore", "restore-pushed", "git-commit", "push", "sync"]


# ---------------------------------------------------------------------------------------------
# The abstract file system: paths (relative to the workspace, bytes) to entries, inodes to data.

class FS:
  def __init__(self):
    self.ent = {}    # path -> ("f", ino) | ("d", None) | ("l", target)
    self.data = {}   # ino -> bytes or bytearray
    self.mode = {}   # ino -> permission bits
    self.next = 1

  def copy(self):
    f = FS()
    f.ent = dict(self.ent)
    f.data = dict(self.data)   # copy on write: see writable()
    f.mode = dict(self.mode)
    f.next = self.next
    return f

  def writable(self, ino):
    d = self.data.get(ino)
    if not isinstance(d, bytearray):
      d = bytearray(d or b"")
      self.data[ino] = d
    return d

  @staticmethod
  def load(root):
    fs = FS()
    seen = {}
    for dirpath, dirnames, filenames in os.walk(root):
      rel = os.path.relpath(dirpath, root).encode()
      rel = b"" if rel == b"." else rel
      if rel:
        fs.ent[rel] = ("d", None)
      for name in dirnames + filenames:
        p = os.path.join(dirpath, name)
        r = os.path.join(rel, name.encode()) if rel else name.encode()
        st = os.lstat(p)
        if os.path.islink(p):
          fs.ent[r] = ("l", os.readlink(p.encode()))
          continue
        if name in dirnames:
          continue
        key = (st.st_dev, st.st_ino)
        if key not in seen:
          seen[key] = fs.next
          fs.next += 1
          with open(p, "rb") as fh:
            fs.data[seen[key]] = fh.read()
          fs.mode[seen[key]] = st.st_mode & 0o7777
        fs.ent[r] = ("f", seen[key])
    return fs

  def under(self, p):
    pre = p + b"/"
    return [q for q in self.ent if q.startswith(pre)]

  def apply(self, op, zero=False):
    """Apply one logical operation. Tolerant: an operation whose source is missing (in a crash
    state where what it depended on did not persist) does nothing."""
    k = op["k"]
    if k == "write":
      d = self.writable(op["ino"])
      off, b = op["off"], op["data"]
      if zero:
        if off + len(b) > len(d):
          d.extend(b"\0" * (off + len(b) - len(d)))
        return
      if off > len(d):
        d.extend(b"\0" * (off - len(d)))
      d[off:off + len(b)] = b
    elif k == "trunc":
      d = self.writable(op["ino"])
      n = op["size"]
      if n < len(d):
        del d[n:]
      elif not zero or True:
        d.extend(b"\0" * (n - len(d)))
    elif k == "creat":
      if op["p"] not in self.ent:
        self.ent[op["p"]] = ("f", op["ino"])
        self.data.setdefault(op["ino"], b"")
        self.mode[op["ino"]] = op.get("mode", 0o644)
    elif k == "mkdir":
      self.ent.setdefault(op["p"], ("d", None))
    elif k == "symlink":
      self.ent.setdefault(op["p"], ("l", op["target"]))
    elif k == "rmdir":
      if self.ent.get(op["p"], (None,))[0] == "d" and not self.under(op["p"]):
        del self.ent[op["p"]]
    elif k == "unlink":
      if op["p"] in self.ent and self.ent[op["p"]][0] != "d":
        del self.ent[op["p"]]
    elif k == "link":
      if op["src"] in self.ent and self.ent[op["src"]][0] == "f":
        self.ent[op["dst"]] = self.ent[op["src"]]
    elif k == "rename":
      s, t = op["src"], op["dst"]
      if s not in self.ent or s == t:
        return
      e = self.ent[s]
      if e[0] == "d":
        for q in self.under(t):
          del self.ent[q]
        moved = [(q, self.ent[q]) for q in self.under(s)]
        for q, _ in moved:
          del self.ent[q]
        for q, v in moved:
          self.ent[t + q[len(s):]] = v
      del self.ent[s]
      self.ent[t] = e

  def fingerprint(self):
    h = hashlib.sha256()
    for p in sorted(self.ent):
      e = self.ent[p]
      h.update(p + b"\0" + e[0].encode())
      if e[0] == "f":
        h.update(hashlib.sha256(bytes(self.data.get(e[1], b""))).digest())
        h.update(str(self.mode.get(e[1], 0o644)).encode())
      elif e[0] == "l":
        h.update(e[1])
    return h.hexdigest()

  def write_out(self, root):
    if os.path.exists(root):
      shutil.rmtree(root)
    os.makedirs(root)
    rb = root.encode()
    for p in sorted(self.ent):
      if self.ent[p][0] == "d":
        os.makedirs(os.path.join(rb, p), exist_ok=True)
    first = {}
    for p in sorted(self.ent):
      e = self.ent[p]
      full = os.path.join(rb, p)
      os.makedirs(os.path.dirname(full), exist_ok=True)
      if e[0] == "f":
        if e[1] in first:
          os.link(first[e[1]], full)
          continue
        with open(full, "wb") as fh:
          fh.write(bytes(self.data.get(e[1], b"")))
        os.chmod(full, self.mode.get(e[1], 0o644))
        first[e[1]] = full
      elif e[0] == "l":
        os.symlink(e[1], full)

  def files(self, prefix_skip=(b".nv",)):
    out = {}
    for p, e in self.ent.items():
      if p.split(b"/")[0] in prefix_skip:
        continue
      if e[0] == "f":
        out[p] = bytes(self.data.get(e[1], b""))
    return out


# ---------------------------------------------------------------------------------------------
# Parsing strace output (-f -y -xx): every byte of every string and path is \xNN.

ESC = re.compile(rb"\\x([0-9a-fA-F]{2})|\\(.)")
SIMPLE_ESC = {b"n": b"\n", b"t": b"\t", b"r": b"\r", b"v": b"\v", b"f": b"\f", b"\\": b"\\", b'"': b'"', b"0": b"\0"}


def unescape(s):
  b = s.encode("latin-1")
  return ESC.sub(lambda m: bytes([int(m.group(1), 16)]) if m.group(1) else SIMPLE_ESC.get(m.group(2), m.group(2)), b)


def split_args(s):
  out, cur, depth, i, n = [], [], 0, 0, len(s)
  while i < n:
    c = s[i]
    if c == '"':
      j = i + 1
      while j < n and s[j] != '"':
        j += 2 if s[j] == "\\" else 1
      cur.append(s[i:j + 1])
      i = j + 1
      continue
    if c == "=" and i + 1 < n and s[i + 1] == ">":
      cur.append("=>")
      i += 2
      continue
    if c in "([{<":
      depth += 1
    elif c in ")]}>":
      depth -= 1
    elif c == "," and depth == 0:
      out.append("".join(cur).strip())
      cur = []
      i += 1
      continue
    cur.append(c)
    i += 1
  rest = "".join(cur).strip()
  if rest or out:
    out.append(rest)
  return out


FD_RE = re.compile(r"^(-?\d+|AT_FDCWD)<(.*)>$", re.S)


def fd_arg(tok):
  m = FD_RE.match(tok)
  if not m:
    try:
      return int(tok), None
    except ValueError:
      return tok, None
  num = m.group(1)
  return (num if num == "AT_FDCWD" else int(num)), unescape(m.group(2))


def str_arg(tok):
  tok = tok.strip()
  trunc = tok.endswith("...")
  if trunc:
    tok = tok[:-3]
  if not (tok.startswith('"') and tok.endswith('"')):
    return None, trunc
  return unescape(tok[1:-1]), trunc


def int_arg(tok):
  tok = tok.strip()
  m = re.match(r"^\[?(-?\d+)", tok)
  return int(m.group(1)) if m else None


LINE_RE = re.compile(r"^(\d+)\s+(.*)$", re.S)


def parse_trace(path):
  pending = {}
  calls = []
  with open(path, "r", encoding="latin-1") as fh:
    for raw in fh:
      raw = raw.rstrip("\n")
      m = LINE_RE.match(raw)
      if not m:
        continue
      pid, text = int(m.group(1)), m.group(2)
      if text.endswith("<unfinished ...>"):
        pending[pid] = text[: -len("<unfinished ...>")].rstrip()
        continue
      rm = re.match(r"^<\.\.\. (\w+) resumed>(.*)$", text, re.S)
      if rm:
        text = pending.pop(pid, rm.group(1) + "(") + rm.group(2)
      if text.startswith("+++") or text.startswith("---"):
        continue
      at = text.rfind(") = ")
      sm = re.match(r"^(\w+)\(", text)
      if at < 0 or not sm:
        continue
      name = sm.group(1)
      args = split_args(text[sm.end():at])
      ret = text[at + 4:].strip()
      calls.append((pid, name, args, ret))
  return calls


# ---------------------------------------------------------------------------------------------
# Rebuilding logical operations from the calls.

class OpenFile:
  def __init__(self, ino=None, path=None, is_dir=False, append=False, sock=False):
    self.ino, self.path, self.is_dir, self.append, self.pos, self.sock = ino, path, is_dir, append, 0, sock


class Rebuild:
  def __init__(self, root, cwd, fs):
    self.root = os.path.normpath(root).encode()
    self.fs = fs
    self.ops = []
    self.tables = {}       # pid -> fd table (dict), shared between threads
    self.cwd = {}          # pid -> cwd bytes
    self.cwd0 = cwd.encode()
    self.last_clone = None
    self.net = []          # (op index, the first bytes sent, how many were sent)
    self.warnings = []

  def rel(self, absp):
    if absp is None:
      return None
    p = os.path.normpath(absp)
    if p == self.root:
      return b""
    if p.startswith(self.root + b"/"):
      return p[len(self.root) + 1:]
    return None

  def table(self, pid):
    if pid not in self.tables:
      if self.last_clone is not None:
        parent, share = self.last_clone
        self.tables[pid] = self.tables[parent] if share else dict(self.tables[parent])
        self.cwd[pid] = self.cwd.get(parent, self.cwd0)
      else:
        self.tables[pid] = {}
    return self.tables[pid]

  def resolve(self, pid, dir_tok, path_bytes):
    if path_bytes is None:
      return None
    if path_bytes.startswith(b"/"):
      return os.path.normpath(path_bytes)
    base = None
    if dir_tok is not None:
      num, ann = fd_arg(dir_tok)
      if ann is not None:
        base = ann
        if num == "AT_FDCWD":
          self.cwd[pid] = ann
    if base is None:
      base = self.cwd.get(pid, self.cwd0)
    return os.path.normpath(os.path.join(base, path_bytes))

  def emit(self, op):
    op["i"] = len(self.ops)
    self.ops.append(op)
    self.fs.apply(op)

  def fdobj(self, pid, tok):
    num, ann = fd_arg(tok)
    of = self.table(pid).get(num)
    if of is None and ann is not None:
      # An fd from before the trace or one we missed: take its path.
      r = self.rel(ann)
      if ann.startswith(b"socket:"):
        of = OpenFile(sock=True)
      elif r is not None and r in self.fs.ent:
        e = self.fs.ent[r]
        of = OpenFile(ino=e[1] if e[0] == "f" else None, path=r, is_dir=e[0] == "d")
      else:
        of = OpenFile()
      self.table(pid)[num] = of
    return of

  def write_at(self, of, data, off=None):
    if of is None or of.ino is None:
      return
    if off is None:
      off = len(self.fs.data.get(of.ino, b"")) if of.append else of.pos
      of.pos = off + len(data)
    self.emit({"k": "write", "ino": of.ino, "off": off, "data": bytes(data), "path": of.path})

  def iov(self, tok):
    parts = re.findall(r'iov_base=("(?:[^"\\]|\\.)*"(?:\.\.\.)?)', tok)
    out = b""
    for p in parts:
      b, trunc = str_arg(p)
      if trunc:
        self.warnings.append("truncated iov")
      out += b or b""
    return out

  def feed(self, pid, name, args, ret):
    rv = ret.split()[0] if ret else ""
    num_ret, ann_ret = fd_arg(rv)
    ok = isinstance(num_ret, int) and num_ret >= 0
    if name in ("clone", "clone3", "fork", "vfork"):
      share = "CLONE_FILES" in " ".join(args)
      self.table(pid)
      self.last_clone = (pid, share)
      if ok:
        child = num_ret
        if child not in self.tables:
          self.tables[child] = self.tables[pid] if share else dict(self.tables[pid])
          self.cwd[child] = self.cwd.get(pid, self.cwd0)
      return
    t = self.table(pid)
    if name in ("open", "openat", "creat"):
      if name == "openat":
        dtok, ptok, flags = args[0], args[1], args[2] if len(args) > 2 else ""
        mode = args[3] if len(args) > 3 else "0644"
      elif name == "open":
        dtok, ptok, flags = None, args[0], args[1] if len(args) > 1 else ""
        mode = args[2] if len(args) > 2 else "0644"
      else:
        dtok, ptok, flags, mode = None, args[0], "O_CREAT|O_WRONLY|O_TRUNC", args[1]
      if not ok:
        return
      path = ann_ret if ann_ret is not None else self.resolve(pid, dtok, str_arg(ptok)[0])
      r = self.rel(path)
      if r is None:
        t[num_ret] = OpenFile(sock=bool(path and path.startswith(b"socket:")))
        return
      e = ("d", None) if r == b"" else self.fs.ent.get(r)
      if e is None and "O_CREAT" in flags:
        ino = self.fs.next
        self.fs.next += 1
        try:
          m = int(mode, 8) & 0o777 & ~0o022
        except ValueError:
          m = 0o644
        self.emit({"k": "creat", "p": r, "ino": ino, "mode": m})
        e = self.fs.ent[r]
      if e is None:
        self.warnings.append(f"opened unknown {r!r}")
        t[num_ret] = OpenFile(path=r)
        return
      if e[0] == "d":
        t[num_ret] = OpenFile(path=r, is_dir=True)
        return
      if e[0] == "f" and "O_TRUNC" in flags and len(self.fs.data.get(e[1], b"")) > 0:
        self.emit({"k": "trunc", "ino": e[1], "size": 0, "path": r, "da_close": True})
      t[num_ret] = OpenFile(ino=e[1] if e[0] == "f" else None, path=r, append="O_APPEND" in flags)
    elif name == "close":
      num, _ = fd_arg(args[0])
      of = t.pop(num, None)
      if of is not None and of.ino is not None:
        self.ops.append({"k": "close", "ino": of.ino, "i": len(self.ops), "path": of.path})
    elif name in ("dup", "dup2", "dup3") or (name == "fcntl" and len(args) > 1 and "F_DUPFD" in args[1]):
      if ok:
        of = self.fdobj(pid, args[0])
        t[num_ret] = of
    elif name == "lseek":
      of = self.fdobj(pid, args[0])
      if ok and of is not None:
        of.pos = num_ret
    elif name in ("write", "pwrite64", "writev", "pwritev", "pwritev2", "sendto", "sendmsg"):
      if not ok:
        return
      of = self.fdobj(pid, args[0])
      if name in ("write", "pwrite64", "sendto"):
        data, trunc = str_arg(args[1])
        if trunc:
          self.warnings.append(f"truncated write of {num_ret} bytes")
      elif name == "sendmsg":
        data, trunc = self.iov(args[1]), False
      else:
        data, trunc = self.iov(args[1]), False
      data = (data or b"")[:num_ret]
      if of is not None and of.sock or name in ("sendto", "sendmsg"):
        self.net.append((len(self.ops), data[:4096], len(data)))
        return
      off = int_arg(args[3]) if name in ("pwrite64", "pwritev", "pwritev2") else None
      self.write_at(of, data, off)
    elif name in ("ftruncate", "truncate", "fallocate"):
      if ret.split()[0] != "0":
        return
      if name == "truncate":
        r = self.rel(self.resolve(pid, None, str_arg(args[0])[0]))
        e = self.fs.ent.get(r) if r is not None else None
        if not e or e[0] != "f":
          return
        ino, size, path = e[1], int_arg(args[1]), r
      else:
        of = self.fdobj(pid, args[0])
        if of is None or of.ino is None:
          return
        ino, path = of.ino, of.path
        if name == "ftruncate":
          size = int_arg(args[1])
        else:
          if args[1].strip() not in ("0",):
            return
          size = max(len(self.fs.data.get(ino, b"")), int_arg(args[2]) + int_arg(args[3]))
      cur = len(self.fs.data.get(ino, b""))
      self.emit({"k": "trunc", "ino": ino, "size": size, "path": path, "da_close": size == 0 and cur > 0})
    elif name in ("rename", "renameat", "renameat2"):
      if not ok:
        return
      if name == "rename":
        s, d = self.resolve(pid, None, str_arg(args[0])[0]), self.resolve(pid, None, str_arg(args[1])[0])
      else:
        s, d = self.resolve(pid, args[0], str_arg(args[1])[0]), self.resolve(pid, args[2], str_arg(args[3])[0])
      rs, rd = self.rel(s), self.rel(d)
      if rs is None and rd is None:
        return
      if rs is None or rd is None:
        self.warnings.append(f"rename across the root {s!r} -> {d!r}")
        return
      e = self.fs.ent.get(rs)
      old = self.fs.ent.get(rd)
      self.emit({"k": "rename", "src": rs, "dst": rd, "ino": e[1] if e and e[0] == "f" else None,
                 "replaced": bool(old and old[0] == "f")})
    elif name in ("link", "linkat"):
      if not ok:
        return
      if name == "link":
        s, d = self.resolve(pid, None, str_arg(args[0])[0]), self.resolve(pid, None, str_arg(args[1])[0])
      else:
        s, d = self.resolve(pid, args[0], str_arg(args[1])[0]), self.resolve(pid, args[2], str_arg(args[3])[0])
      rs, rd = self.rel(s), self.rel(d)
      if rd is not None and rs is not None:
        self.emit({"k": "link", "src": rs, "dst": rd})
    elif name in ("unlink", "unlinkat", "rmdir"):
      if not ok:
        return
      if name == "unlinkat":
        p = self.resolve(pid, args[0], str_arg(args[1])[0])
        is_dir = "AT_REMOVEDIR" in args[2]
      else:
        p = self.resolve(pid, None, str_arg(args[0])[0])
        is_dir = name == "rmdir"
      r = self.rel(p)
      if r is not None:
        self.emit({"k": "rmdir" if is_dir else "unlink", "p": r})
    elif name in ("mkdir", "mkdirat"):
      if not ok:
        return
      p = self.resolve(pid, args[0], str_arg(args[1])[0]) if name == "mkdirat" else self.resolve(pid, None, str_arg(args[0])[0])
      r = self.rel(p)
      if r is not None:
        self.emit({"k": "mkdir", "p": r})
    elif name in ("symlink", "symlinkat"):
      if not ok:
        return
      target = str_arg(args[0])[0]
      p = self.resolve(pid, args[1], str_arg(args[2])[0]) if name == "symlinkat" else self.resolve(pid, None, str_arg(args[1])[0])
      r = self.rel(p)
      if r is not None:
        self.emit({"k": "symlink", "p": r, "target": target})
    elif name in ("fsync", "fdatasync"):
      if ret.split()[0] != "0":
        return
      of = self.fdobj(pid, args[0])
      if of is None:
        return
      if of.ino is not None:
        self.ops.append({"k": "fsync", "ino": of.ino, "i": len(self.ops), "path": of.path})
      elif of.is_dir:
        self.ops.append({"k": "fsyncdir", "p": of.path, "i": len(self.ops)})
    elif name in ("sync", "syncfs"):
      self.ops.append({"k": "syncall", "i": len(self.ops)})
    elif name in ("copy_file_range", "sendfile"):
      if not ok or num_ret == 0:
        return
      if name == "copy_file_range":
        src, offin_tok, dst, offout_tok = self.fdobj(pid, args[0]), args[1], self.fdobj(pid, args[2]), args[3]
      else:
        dst, src, offin_tok, offout_tok = self.fdobj(pid, args[0]), self.fdobj(pid, args[1]), args[2], "NULL"
      if src is None or src.ino is None:
        # The source is outside the workspace: we do not know its bytes.
        if dst is not None and dst.ino is not None:
          self.warnings.append("copy from outside the root")
        return
      offin = int_arg(offin_tok) if offin_tok.strip() != "NULL" else src.pos
      if offin_tok.strip() == "NULL":
        src.pos += num_ret
      data = bytes(self.fs.data.get(src.ino, b""))[offin:offin + num_ret]
      offout = int_arg(offout_tok) if offout_tok.strip() != "NULL" else None
      self.write_at(dst, data, offout)
    elif name == "ioctl":
      if not ok or len(args) < 3 or "FICLONE" not in args[1]:
        return
      dst, src = self.fdobj(pid, args[0]), self.fdobj(pid, args[2])
      if dst is None or dst.ino is None or src is None or src.ino is None:
        return
      self.emit({"k": "trunc", "ino": dst.ino, "size": 0, "path": dst.path})
      self.emit({"k": "write", "ino": dst.ino, "off": 0, "data": bytes(self.fs.data.get(src.ino, b"")), "path": dst.path})
    elif name == "chdir":
      if ok:
        self.cwd[pid] = self.resolve(pid, None, str_arg(args[0])[0])
    elif name == "fchdir":
      num, ann = fd_arg(args[0])
      if ok and ann is not None:
        self.cwd[pid] = ann


# ---------------------------------------------------------------------------------------------
# Crash states.

def describe_op(op):
  k = op["k"]
  if k == "write":
    return f"write {op.get('path', b'?').decode(errors='replace')} @{op['off']} +{len(op['data'])}"
  if k == "trunc":
    return f"truncate {op.get('path', b'?').decode(errors='replace')} to {op['size']}"
  if k in ("rename", "link"):
    return f"{k} {op['src'].decode(errors='replace')} -> {op['dst'].decode(errors='replace')}"
  if k in ("creat", "mkdir", "rmdir", "unlink", "symlink", "fsyncdir"):
    return f"{k} {op['p'].decode(errors='replace') if op.get('p') is not None else '?'}"
  if k in ("fsync", "close"):
    return f"{k} {op.get('path', b'?').decode(errors='replace') if op.get('path') is not None else '?'}"
  return k


def parent(p):
  return p.rsplit(b"/", 1)[0] if b"/" in p else b""


def names_of(op):
  """The directory entries an operation sets or removes."""
  k = op["k"]
  if k in ("creat", "mkdir", "rmdir", "unlink", "symlink"):
    return [op["p"]]
  if k in ("rename", "link"):
    return [op["src"], op["dst"]] if k == "rename" else [op["dst"]]
  return []


def gen_state(ops, c, model, rng, zero_prob, sent_at=0):
  """A crash state: (persisted set, zero set, tags)."""
  issued = range(c)
  if model == "kill":
    return set(issued), set(), []
  dir_idx = [i for i in issued if ops[i]["k"] in DIR_OPS]
  by_ino = {}
  for i in issued:
    if ops[i]["k"] in DATA_OPS:
      by_ino.setdefault(ops[i]["ino"], []).append(i)
  S, Z, tags = set(), set(), []
  # Lower bounds from syncs.
  ino_lo = {ino: 0 for ino in by_ino}

  def count_before(lst, pos):
    return sum(1 for j in lst if j < pos)

  if model == "ext4-ordered":
    lo = 0
    for i in issued:
      if ops[i]["k"] in SYNC_OPS:
        lo = max(lo, count_before(dir_idx, i))
        if ops[i]["k"] == "fsync" and ops[i]["ino"] in by_ino:
          ino_lo[ops[i]["ino"]] = max(ino_lo[ops[i]["ino"]], count_before(by_ino[ops[i]["ino"]], i))
        if ops[i]["k"] == "syncall":
          for ino in by_ino:
            ino_lo[ino] = max(ino_lo[ino], count_before(by_ino[ino], i))
    nd = rng.randint(lo, len(dir_idx))
    persisted_dirs = dir_idx[:nd]
    S.update(persisted_dirs)
    # The first directory operation that did not persist. Data that extends a file (all nv
    # writes do: appends and new files) becomes durable only when the transaction that
    # allocates its blocks and moves its size commits, and jbd2 commits transactions in order;
    # that allocation happens at writeback, after the write, so after every directory
    # operation the program made before the write. Data persisted therefore means every
    # directory operation before it persisted: only data from before `cut` may persist.
    cut = dir_idx[nd] if nd < len(dir_idx) else c
    last_dir = persisted_dirs[-1] if persisted_dirs else -1
    # auto_da_alloc: a rename over an existing file carries the renamed file's data.
    for i in persisted_dirs:
      op = ops[i]
      if op["k"] == "rename" and op.get("replaced") and op.get("ino") in by_ino:
        ino_lo[op["ino"]] = max(ino_lo[op["ino"]], count_before(by_ino[op["ino"]], i))
    # ... and a truncate to 0 of a non-empty file, at its close, once a later commit is in.
    for i in issued:
      op = ops[i]
      if op["k"] == "trunc" and op.get("da_close") and op["ino"] in by_ino:
        close = next((j for j in range(i + 1, c) if ops[j]["k"] == "close" and ops[j]["ino"] == op["ino"]), None)
        if close is not None and last_dir > close:
          ino_lo[op["ino"]] = max(ino_lo[op["ino"]], count_before(by_ino[op["ino"]], close))
    for ino, lst in by_ino.items():
      hi = count_before(lst, cut)
      k = rng.randint(min(ino_lo[ino], hi), hi)
      S.update(lst[:k])
      if k < hi and rng.random() < zero_prob:
        Z.update(j for j in lst[k:hi] if ops[j]["k"] == "write")
        tags.append("zeros")
    return S, Z, sorted(set(tags))

  # weak
  forced = set()
  for i in issued:
    op = ops[i]
    if op["k"] == "fsyncdir":
      forced.update(j for j in dir_idx if j < i and any(parent(n) == op["p"] for n in names_of(ops[j])))
    elif op["k"] == "syncall":
      forced.update(j for j in dir_idx if j < i)
      for ino in by_ino:
        ino_lo[ino] = max(ino_lo[ino], count_before(by_ino[ino], i))
    elif op["k"] == "fsync" and op["ino"] in by_ino:
      ino_lo[op["ino"]] = max(ino_lo[op["ino"]], count_before(by_ino[op["ino"]], i))
  chosen = {i for i in dir_idx if i in forced or rng.random() < 0.5}
  # Dependencies: what created a source name, and the mkdir of each directory an entry is in.
  for i in sorted(dir_idx, reverse=True):
    if i not in chosen:
      continue
    op = ops[i]
    needs = []
    if op["k"] in ("rename", "link"):
      needs.append(op["src"])
    for n in names_of(op):
      d = parent(n)
      while d:
        needs.append(d)
        d = parent(d)
    for name in needs:
      for j in range(i - 1, -1, -1):
        oj = ops[j]
        if oj["k"] in ("creat", "mkdir", "symlink") and oj["p"] == name or oj["k"] in ("rename", "link") and oj["dst"] == name:
          chosen.add(j)
          break
  S.update(chosen)
  for ino, lst in by_ino.items():
    k = rng.randint(ino_lo[ino], len(lst))
    S.update(lst[:k])
    if k < len(lst) and rng.random() < 0.5:
      Z.update(j for j in lst[k:] if ops[j]["k"] == "write")
      tags.append("zeros")
  return S, Z, sorted(set(tags))


def materialize(fs0, ops, S, Z):
  fs = fs0.copy()
  for op in ops:
    i = op["i"]
    if op["k"] in SYNC_OPS or op["k"] == "close":
      continue
    if i in S:
      fs.apply(op)
    elif i in Z:
      fs.apply(op, zero=True)
  return fs


def summarize_state(ops, c, S, Z, model):
  lost = [i for i in range(c) if ops[i]["k"] in DIR_OPS | DATA_OPS and i not in S]
  last = describe_op(ops[c - 1]) if c else "(before the first operation)"
  lines = [f"crash after op {c}/{len(ops)}: {last}"]
  if model != "kill":
    lostdirs = [describe_op(ops[i]) for i in lost if ops[i]["k"] in DIR_OPS]
    if lostdirs:
      lines.append(f"directory ops lost ({len(lostdirs)}): " + "; ".join(lostdirs[:4]) + (" ..." if len(lostdirs) > 4 else ""))
    per = {}
    for i in lost:
      if ops[i]["k"] in DATA_OPS:
        per.setdefault(ops[i].get("path", b"?"), []).append(i)
    for p, lst in per.items():
      z = " (as zeros)" if any(i in Z for i in lst) else ""
      lines.append(f"data lost: {p.decode(errors='replace') if p else '?'}: {len(lst)} write(s){z}")
  return lines


# ---------------------------------------------------------------------------------------------
# The oracle.

def seg_ids(store_dir):
  try:
    with open(os.path.join(store_dir, "objects.seg"), "rb") as fh:
      b = fh.read()
  except OSError:
    return None
  ids, at = set(), 0
  while at + 42 <= len(b):
    flags = b[at + 1]
    oid = b[at + 2:at + 34]
    stored = int.from_bytes(b[at + 38:at + 42], "little")
    head = 42 + (32 if flags & 1 else 0)
    if at + head + stored > len(b):
      break
    ids.add(oid.hex())
    at += head + stored
  return ids


def read(path):
  try:
    with open(path, "rb") as fh:
      return fh.read()
  except OSError:
    return None


def names_in(ws):
  """Every object a name in the workspace or its store points at: [(where, id)]."""
  meta = os.path.join(ws, ".nv")
  store = os.path.join(meta, "store")
  out = []
  w = read(os.path.join(meta, "workspace")) or b""
  for line in w.splitlines():
    f = line.split(b" ", 1)
    if len(f) == 2 and f[0] in (b"base", b"head", b"pushed", b"start") and HEX64.fullmatch(f[1]):
      out.append((f"workspace:{f[0].decode()}", f[1].decode()))
  for line in (read(os.path.join(meta, "oplog")) or b"").splitlines():
    what = line.split(b" ")[1].decode(errors="replace") if line.count(b" ") >= 2 else "?"
    for m in HEX64.findall(line):
      out.append((f"oplog:{what}", m.decode()))
  for sub, label in ((os.path.join(meta, "marks"), "mark"), (os.path.join(store, "refs"), "ref")):
    for dp, _, fn in os.walk(sub):
      for n in fn:
        for m in HEX64.findall(read(os.path.join(dp, n)) or b""):
          out.append((f"{label}:{os.path.relpath(os.path.join(dp, n), sub)}", m.decode()))
  for n in ["before-sync", "fetched"] + NOTES:
    for m in HEX64.findall(read(os.path.join(meta, n)) or b""):
      out.append((f"note:{n}", m.decode()))
  r = read(os.path.join(store, "roots.map")) or b""
  for k in range(len(r) // 65):
    rec = r[k * 65:(k + 1) * 65]
    out.append(("roots.map:commit", rec[:32].hex()))
    if rec[32]:
      out.append(("roots.map:root", rec[33:65].hex()))
  g = read(os.path.join(store, "git.map")) or b""
  for k in range(len(g) // 53):
    out.append(("git.map", g[k * 53 + 1:k * 53 + 33].hex()))
  return out


def ws_files(ws):
  out = {}
  for dp, dns, fns in os.walk(ws):
    if dp == ws and ".nv" in dns:
      dns.remove(".nv")
    for n in fns:
      p = os.path.join(dp, n)
      if os.path.islink(p):
        out[os.path.relpath(p, ws)] = b"->" + os.readlink(p).encode()
      else:
        out[os.path.relpath(p, ws)] = read(p)
  return out


def logged_ids(ws, nv):
  r = run([nv, "log", "."], ws)
  ids = []
  for line in r["out"].splitlines():
    m = re.search(r"\b([0-9a-f]{64})\b", line)
    if m and m.group(1) not in ids:
      ids.append(m.group(1))
  return ids, r


def golden_restores(post_dir, scratch, nv):
  """What each logged id restores to, in the run that did not crash."""
  g = os.path.join(scratch, "golden")
  if os.path.exists(g):
    shutil.rmtree(g)
  shutil.copytree(post_dir, g, symlinks=True)
  ids, _ = logged_ids(g, nv)
  out = {}
  for i in ids:
    r = run([nv, "restore", ".", i], g)
    if r["rc"] == 0:
      out[i] = ws_files(g)
  shutil.rmtree(g)
  return out


PANIC = re.compile(r"panicked at|RUST_BACKTRACE|stack backtrace")
REMEDY = re.compile(r"`(nv (?:sync|restore|push|git [a-z-]+)[^`]*)`")


def note_state(ws):
  out = {}
  for n in NOTES:
    b = read(os.path.join(ws, ".nv", n))
    if b is None:
      continue
    if not b.strip(b"\0 \n"):
      out[n] = "empty" if not b else "zeros"
    elif n in ("restoring", "pushing") and not HEX64.search(b):
      out[n] = "unreadable"
    else:
      out[n] = "whole"
  return out


def file_set(files):
  return {(p, hashlib.sha256(b or b"").hexdigest()) for p, b in files.items()}


def differs(got, want):
  """Paths where `got` is not `want`: missing, different, or there and not wanted. A file that
  could not be read (None) is still a file that is there."""
  return sorted((got.keys() ^ want.keys()) | {p for p in got.keys() & want.keys() if got[p] != want[p]})


def nv_path(nv):
  """The binary as a path anyone can run again: a bare name as the PATH finds it."""
  if os.sep not in nv:
    found = shutil.which(nv)
    if found:
      return os.path.abspath(found)
  return os.path.abspath(nv)


def check_state(ctx, ws):
  """Run the recovery commands in a materialized state and judge them. Returns (findings, log)."""
  nv = ctx["nv"]
  golden = ctx["golden"]
  findings = []
  log = []
  followed = set()

  def step(argv, where=ws, remedy=True):
    r = run(argv, where)
    log.append(r)
    if PANIC.search(r["err"]) or r["rc"] in (101, 134, 139) or r["rc"] < 0:
      findings.append(("panic", f"{' '.join(argv[1:])}: rc {r['rc']}: {first_line(r['err'])}"))
    if r["rc"] in (124, 137):
      findings.append(("timeout", f"{' '.join(argv[1:])}"))
    if r["rc"] != 0 and remedy:
      # A refusal that names its remedy: follow it once, as a user would, and try again.
      for m in REMEDY.finditer(r["err"]):
        cmd = m.group(1).replace("<dir>", ".")
        if "<" in cmd or cmd.startswith("nv push") or (where, cmd) in followed:
          continue
        followed.add((where, cmd))
        step([nv] + cmd.split()[1:], where, remedy=False)
        r = step(argv, where, remedy=False)
        break
    return r

  # Names, before any command looks.
  ids = seg_ids(os.path.join(ws, ".nv", "store"))
  if ids is not None:
    def place(w):
      if w.startswith(("workspace", "oplog")):
        return w
      return w.split(":")[0]
    missing = sorted({(place(w), i) for w, i in names_in(ws) if i not in ids})
    for where, i in missing:
      if i == "0" * 64:
        continue
      # Snapshots are not synced (docs/safety.md, "A machine that goes down"): one the machine lost may
      # be named by the line of the log that made it, by the workspace's head, and by the map
      # of roots, a cache. The next command gives it up for the last commit kept; what is checked
      # after that is whether it did.
      if where in ("oplog:snapshot", "workspace:head", "roots.map"):
        findings.append(("recovered:" + where, i[:12]))
      else:
        findings.append(("dangling:" + where, i[:12]))
  notes = note_state(ws)
  for n, how in notes.items():
    if how != "whole":
      findings.append((f"note-{how}:{n}", ""))
  disk0 = ws_files(ws)
  w0 = (read(os.path.join(ws, ".nv", "workspace")) or b"").decode(errors="replace")
  head0 = re.search(r"^head ([0-9a-f]{64})", w0, re.M)
  head0 = head0.group(1) if head0 else None

  # A. Looking. Nothing here may change anything, nor say what is not so. Against the head, which
  # is what the golden states are of: what no snapshot has yet.
  st = run([nv, "status", ".", "--unrecorded"], ws)
  log.append(st)
  if st["rc"] == 0 and not st["out"].strip() and head0 in golden and differs(disk0, golden[head0]) and not notes:
    findings.append(("status-says-clean", f"head {head0[:12]}, yet differ: {', '.join(differs(disk0, golden[head0])[:4])}"))
  ids_logged, r = logged_ids(ws, nv)
  log.append(r)
  step([nv, "verify", ".nv/store"], remedy=False)
  for i in ids_logged:
    rs = step([nv, "since", ".", i], remedy=False)
    if rs["rc"] == 0 and "nothing differs" in rs["out"] + rs["err"] and i in golden and differs(disk0, golden[i]) and not notes:
      findings.append(("since-says-nothing-differs", f"{i[:12]}, yet differ: {', '.join(differs(disk0, golden[i])[:4])}"))

  # B. In a copy: going back to each state nv log names. What the workspace had before the
  # command must be on disk or come back from one of them.
  wsb = ws + "-back"
  shutil.copytree(ws, wsb, symlinks=True)
  have = file_set(disk0)
  pre_ids = set(ctx["pre_ids"])
  w = (read(os.path.join(ws, ".nv", "workspace")) or b"").decode(errors="replace")
  stands = re.search(r"^pushed ([0-9a-f]{64})", w, re.M)
  behind_landed_push = ctx["scenario"] == "push" and ctx.get("tip") and (not stands or stands.group(1) != ctx["tip"])
  if behind_landed_push:
    # The server took the push and the workspace does not know. With the note whole, going
    # back past what was pushed is refused until the workspace has heard (`not_unheard`).
    ra = step([nv, "restore", ".", "pushed"], wsb, remedy=False)
    if ra["rc"] == 0:
      findings.append(("set-aside-landed-push", f"`nv restore . pushed` set aside a commit the ref has (notes: {notes or 'none'})"))
    shutil.rmtree(wsb)
    shutil.copytree(ws, wsb, symlinks=True)
  # A state that restored before the crash is tried even if the log no longer names it: a log
  # line the crash took is no reason for the state to be out of reach. (A sync puts the states
  # before it out of reach by design.)
  tried = list(ids_logged)
  if ctx["scenario"] not in ("sync", "push", "restore-pushed"):
    tried += [i for i in ctx["pre_ids"] if i in golden and i not in tried]
  for i in tried:
    rr = step([nv, "restore", ".", i], wsb)
    if rr["rc"] == 0:
      got = ws_files(wsb)
      have |= file_set(got)
      if i in golden and differs(got, golden[i]):
        findings.append(("restore-wrong-files", f"{i[:12]}: {', '.join(differs(got, golden[i])[:4])}"))
    elif i in pre_ids and i in golden:
      findings.append(("old-state-unrestorable", f"{i[:12]}: {first_line(rr['err'])}"))
  # After a sync, a state from before it is not somewhere restore goes (by design): what was
  # recorded before the command is then only checked by the names and `nv verify`.
  exempt = ctx["recorded_before"] if ctx["scenario"] in ("sync", "push", "restore-pushed") else set()
  for p, h in sorted(file_set(ctx["pre_files"]) - have - exempt):
    findings.append(("lost-file", p))
  shutil.rmtree(wsb, ignore_errors=True)

  # C. Carrying on in the workspace: catch up, record, edit, record, commit.
  if ctx["scenario"] in ("push", "sync", "restore-pushed"):
    rs = step([nv, "sync", "."])
    if ctx["scenario"] == "sync" and rs["rc"] == 0 and ctx.get("post_files"):
      d = differs(ws_files(ws), ctx["post_files"])
      if d:
        findings.append(("sync-finished-wrong", f"files differ from the sync that did not crash: {', '.join(d[:4])}"))
    if ctx["scenario"] == "push":
      tip = ctx.get("tip")
      w = (read(os.path.join(ws, ".nv", "workspace")) or b"").decode(errors="replace")
      pushed = re.search(r"^pushed ([0-9a-f]{64})", w, re.M)
      pend = step([nv, "pending", "."], remedy=False)
      if tip and rs["rc"] == 0 and (not pushed or pushed.group(1) != tip):
        findings.append(("push-not-taken-in", f"after sync, pushed={pushed.group(1)[:12] if pushed else None} tip={tip[:12]}"))
      if pend["rc"] == 0 and ctx.get("pushed_git") and any(g in pend["out"] for g in ctx["pushed_git"]):
        findings.append(("push-forgotten", "a commit the server has is listed as not pushed"))
  made = {}
  sn = step([nv, "snapshot", "."])
  if sn["rc"] == 0:
    m = re.match(r"^([0-9a-f]{64})\b", sn["out"])
    if m:
      made[m.group(1)] = ws_files(ws)
    if notes and any(how != "whole" for how in notes.values()):
      findings.append(("recorded-past-unreadable-note", ",".join(f"{n}={h}" for n, h in notes.items())))
    with open(os.path.join(ws, "a.txt"), "ab") as fh:
      fh.write(b"written after the crash\n")
    with open(os.path.join(ws, "zz-after.txt"), "wb") as fh:
      fh.write(b"new after the crash\n")
    sn2 = step([nv, "snapshot", "."])
    m = re.match(r"^([0-9a-f]{64})\b", sn2["out"])
    if sn2["rc"] == 0 and m:
      made[m.group(1)] = ws_files(ws)
    cm = step([nv, "commit", ".", "after the crash"])
    if cm["rc"] == 0:
      vr = step([nv, "verify", ".nv/store"], remedy=False)
      if vr["rc"] != 0 or not re.search(r"\b0 with a different git id", vr["out"] + vr["err"]):
        findings.append(("commit-unverifiable", first_line(vr["err"] or vr["out"])))
  for i, want in made.items():
    rr = step([nv, "restore", ".", i])
    if rr["rc"] != 0:
      findings.append(("own-snapshot-unrestorable", f"{i[:12]}: {first_line(rr['err'])}"))
    elif differs(ws_files(ws), want):
      findings.append(("restore-wrong-files", f"own snapshot {i[:12]}: {', '.join(differs(ws_files(ws), want)[:4])}"))
  # What was on disk at the crash is on disk now or in a state nv names.
  reach = file_set(ws_files(ws))
  if made:  # this tool wrote over a.txt (after nv said it had recorded it), not nv
    reach |= file_set({k: v for k, v in disk0.items() if k == "a.txt"})
  ids_final, r = logged_ids(ws, nv)
  log.append(r)
  for i in ids_final + ["before-sync"]:
    rr = run([nv, "restore", ".", i], ws)
    if rr["rc"] == 0:
      reach |= file_set(ws_files(ws))
  # (Only what the workspace had before the command: a file the command was writing when the
  # machine stopped, empty or zeros, is not the user's.)
  for p, h in sorted((file_set(disk0) & file_set(ctx["pre_files"])) - reach - exempt):
    findings.append(("lost-by-recovery", p))
  fin = run([nv, "status", "."], ws)
  log.append(fin)
  if fin["rc"] != 0:
    findings.append(("stuck", first_line(fin["err"])))
  for r in log:
    if r["rc"] != 0 and not r["err"].strip() and r["rc"] != 124:
      findings.append(("silent-failure", " ".join(r["argv"][1:])))
  return findings, log


def first_line(s):
  for line in s.splitlines():
    if line.strip():
      return line.strip()[:200]
  return ""


# ---------------------------------------------------------------------------------------------
# Driving it.

# A recording is data only (JSON, with bytes, sets, tuples, dicts of any keys and the file system
# tagged), in a directory of this user's that nobody else may write: nothing read back can run.
RECORDING = "recording.json"


def private_dir(path):
  """Make `path` (and check it is) a directory of this user's that nobody else may write."""
  os.makedirs(path, mode=0o700, exist_ok=True)
  st = os.lstat(path)
  if not stat.S_ISDIR(st.st_mode) or st.st_uid != os.getuid() or st.st_mode & 0o022:
    raise SystemExit(f"{path} is not a directory of yours that only you may write: choose another --scratch")
  return path


def encode(x):
  if isinstance(x, (bytes, bytearray)):
    return {"$b": base64.b64encode(bytes(x)).decode()}
  if isinstance(x, FS):
    return {"$fs": [encode(x.ent), encode(x.data), encode(x.mode), x.next]}
  if isinstance(x, set):
    return {"$s": [encode(v) for v in x]}
  if isinstance(x, tuple):
    return {"$t": [encode(v) for v in x]}
  if isinstance(x, list):
    return [encode(v) for v in x]
  if isinstance(x, dict):
    if all(isinstance(k, str) and not k.startswith("$") for k in x):
      return {k: encode(v) for k, v in x.items()}
    return {"$d": [[encode(k), encode(v)] for k, v in x.items()]}
  if x is None or isinstance(x, (bool, int, float, str)):
    return x
  raise TypeError(f"cannot record a {type(x).__name__}")


def decode(x):
  if isinstance(x, list):
    return [decode(v) for v in x]
  if isinstance(x, dict):
    if len(x) == 1:
      (k, v), = x.items()
      if k == "$b":
        return base64.b64decode(v)
      if k == "$fs":
        fs = FS()
        fs.ent, fs.data, fs.mode, fs.next = decode(v[0]), decode(v[1]), decode(v[2]), v[3]
        return fs
      if k == "$s":
        return {decode(e) for e in v}
      if k == "$t":
        return tuple(decode(e) for e in v)
      if k == "$d":
        return {decode(a): decode(b) for a, b in v}
    return {k: decode(v) for k, v in x.items()}
  return x


def save_recording(path, rec):
  with open(path, "w") as fh:
    json.dump(encode(rec), fh)


def load_recording(scratch, scenario):
  path = os.path.join(scratch, "rec", scenario, RECORDING)
  if not os.path.exists(path):
    raise SystemExit(f"no recording of {scenario} under {scratch}: run without --reuse first")
  st = os.lstat(path)
  if not stat.S_ISREG(st.st_mode) or st.st_uid != os.getuid() or st.st_mode & 0o022:
    raise SystemExit(f"{path} is not a file of yours that only you may write: not read")
  with open(path) as fh:
    return decode(json.load(fh))


def default_scratch():
  base = os.environ.get("XDG_CACHE_HOME") or os.path.join(os.path.expanduser("~"), ".cache")
  return os.path.join(base, "nv-crash-states")


def record(scenario, nv, scratch):
  top = os.path.join(scratch, "rec", scenario)
  if os.path.exists(top):
    shutil.rmtree(top)
  os.makedirs(top)
  argv, info = scenario_setup(scenario, top, nv)
  ws = os.path.join(top, "ws")
  pre = os.path.join(top, "pre")
  shutil.copytree(ws, pre, symlinks=True)
  trace = os.path.join(top, "trace")
  t = subprocess.run(["timeout", "120", "strace", "-f", "-y", "-qq", "-s", "1048576", "-xx", "-o", trace,
                      "-e", "trace=" + TRACED] + argv, cwd=ws, env=env_for_nv(),
                     stdout=subprocess.PIPE, stderr=subprocess.PIPE)
  info["argv"] = [os.path.basename(argv[0])] + argv[1:]
  info["rc"] = t.returncode
  info["out"] = t.stdout.decode(errors="replace")
  info["err"] = t.stderr.decode(errors="replace")
  fs0 = FS.load(pre)
  rb = Rebuild(ws, ws, fs0.copy())
  for call in parse_trace(trace):
    rb.feed(*call)
  # Check the rebuild against the real outcome: replaying every operation must give what is on disk.
  replay = materialize(fs0, rb.ops, set(range(len(rb.ops))), set())
  real = FS.load(ws)
  mism = []
  for p in set(replay.ent) | set(real.ent):
    a, b = replay.ent.get(p), real.ent.get(p)
    if (a and a[0]) != (b and b[0]):
      mism.append(p)
    elif a and a[0] == "f" and bytes(replay.data.get(a[1], b"")) != bytes(real.data.get(b[1], b"")):
      mism.append(p)
  info["rebuild_mismatch"] = [m.decode(errors="replace") for m in mism]
  info["warnings"] = sorted(set(rb.warnings))
  sent_at = 0
  if scenario == "push":
    # The crash comes after the server has the whole push request: from the operation at which
    # its last byte was written. Found no such request, the push is not taken as accepted.
    w = (read(os.path.join(ws, ".nv", "workspace")) or b"").decode()
    sent_at, info["tip"], info["pushed_git"] = push_facts(push_complete_at(rb.net), w, info["out"] + info["err"])
    info["push_sent_at"] = sent_at
  info["net_requests"] = [d.split(b"\r\n", 1)[0].decode(errors="replace") for _, d, _ in rb.net if d[:4] in (b"POST", b"GET ", b"PUT ")]
  rec = {"scenario": scenario, "ops": rb.ops, "fs0": fs0, "info": info, "sent_at": sent_at,
         "pre_files": {k.decode(errors="replace"): v for k, v in fs0.files().items()}}
  rec["post_files"] = ws_files(ws)
  rec["golden"] = golden_restores(ws, top, nv)
  # What the states logged before the command hold: content the store had already.
  shutil.copytree(pre, os.path.join(top, "pre-copy"), symlinks=True)
  rec["recorded_before"] = set()
  for files in golden_restores(os.path.join(top, "pre-copy"), top, nv).values():
    rec["recorded_before"] |= file_set(files)
  shutil.rmtree(os.path.join(top, "pre-copy"))
  rec["pre_ids"] = [m.decode() for m in HEX64.findall(bytes(fs0.data.get(fs0.ent.get(b".nv/oplog", ("f", -1))[1], b"")))]
  save_recording(os.path.join(top, RECORDING), rec)
  shutil.rmtree(pre)
  return rec


def push_complete_at(net):
  """The operation index at which a `POST .../push` request had been written whole, or None.

  A request's headers may come in more than one write: the writes up to the next request are
  read as one stream."""
  starts = (b"POST", b"GET ", b"PUT ")
  done = None
  for k, (at, data, size) in enumerate(net):
    first = data.split(b"\r\n", 1)[0]
    if not (first.startswith(b"POST") and b"/push" in first):
      continue
    stream, total, last, head, need = data, size, at, None, None
    rest = iter(net[k + 1:])
    while True:
      if head is None:
        h, sep, _ = stream.partition(b"\r\n\r\n")
        if sep:
          head = h
          m = re.search(rb"(?im)^content-length:\s*(\d+)", head)
          if not m:
            break
          need = int(m.group(1))
      if head is not None and total - (len(head) + 4) >= need:
        done = last
        break
      nxt = next(rest, None)
      if nxt is None or nxt[1][:4] in starts:
        break
      at2, more, size2 = nxt
      if head is None:
        stream += more
      total += size2
      last = at2
  return done


def push_facts(sent_at, workspace, said):
  """What a recorded push is taken to have done: (sent_at, the tip the workspace says it pushed,
  the Git ids it said the ref is now at). Without a whole request found, nothing is taken as
  pushed, and no check that assumes the server has the push applies."""
  if sent_at is None:
    return None, None, []
  m = re.search(r"^pushed ([0-9a-f]{64})", workspace, re.M)
  return sent_at, (m.group(1) if m else None), re.findall(r"now at ([0-9a-f]{7,})", said)


def states_for(rec, model, seed, n, zero_prob):
  ops = rec["ops"]
  N = len(ops)
  lo = rec["sent_at"] or 0
  out = []
  if model == "kill":
    for c in range(lo, N + 1):
      out.append((c, set(range(c)), set(), []))
    return out
  rng = random.Random(f"{seed}:{rec['scenario']}:{model}")
  for _ in range(n):
    c = rng.randint(lo, N)
    S, Z, tags = gen_state(ops, c, model, rng, zero_prob)
    out.append((c, S, Z, tags))
  return out


def explore(rec, model, args, scratch, only=None, keep=False):
  ops = rec["ops"]
  states = states_for(rec, model, args.seed, args.states, args.zero_prob)
  ctx = {"nv": args.nv, "scenario": rec["scenario"], "golden": rec["golden"], "pre_files": rec["pre_files"],
         "pre_ids": rec["pre_ids"], "recorded_before": rec.get("recorded_before", set()),
         "post_files": rec.get("post_files"),
         "tip": rec["info"].get("tip"), "pushed_git": rec["info"].get("pushed_git")}
  seen_fp = {}
  jobs = []
  for k, (c, S, Z, tags) in enumerate(states):
    if only is not None and k != only:
      continue
    fs = materialize(rec["fs0"], ops, S, Z)
    fp = fs.fingerprint()
    if fp in seen_fp and only is None:
      continue
    seen_fp[fp] = k
    jobs.append((k, c, S, Z, tags, fs))

  def one(job):
    k, c, S, Z, tags, fs = job
    d = os.path.join(scratch, "st", f"{rec['scenario']}-{model}-{k}")
    ws = os.path.join(d, "ws")
    fs.write_out(ws)
    # The machine went down and came back: another boot than the one a note was written in.
    note = os.path.join(ws, ".nv", "arriving")
    words = (read(note) or b"").split()
    if len(words) >= 3:
      with open(note, "wb") as fh:
        fh.write(b" ".join(words[:2] + [b"a-boot-before-the-crash"]) + b"\n")
    boot = os.path.join(ws, ".nv", "index.boot")
    if os.path.exists(boot):
      with open(boot, "wb") as fh:
        fh.write(b"a-boot-before-the-crash\n")
    if keep:  # the state as the crash left it, before anything ran in it
      fs.write_out(os.path.join(d, "at-crash"))
    findings, log = check_state(ctx, ws)
    res = {"k": k, "c": c, "tags": tags, "findings": findings, "about": summarize_state(ops, c, S, Z, model),
           "log": [{"argv": " ".join(r["argv"][1:]), "rc": r["rc"], "out": first_line(r["out"]), "err": first_line(r["err"])} for r in log]}
    if not keep:
      shutil.rmtree(d, ignore_errors=True)
    else:
      res["dir"] = ws
    return res

  with ThreadPoolExecutor(max_workers=args.jobs) as pool:
    results = list(pool.map(one, jobs))
  return results, len(states)


def main():
  ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0], formatter_class=argparse.RawDescriptionHelpFormatter)
  sub = ap.add_subparsers(dest="cmd", required=True)
  r = sub.add_parser("run", help="record, generate and check")
  r.add_argument("--scenario", action="append", choices=SCENARIOS)
  r.add_argument("--model", action="append", choices=MODELS)
  r.add_argument("--seed", type=int, default=1)
  r.add_argument("--states", type=int, default=120, help="random states per model (kill enumerates every prefix)")
  r.add_argument("--zero-prob", type=float, default=0.25, help="ext4-ordered: chance a lagging file keeps its size as zeros")
  r.add_argument("--only", type=int, help="check only state K (as numbered by the seed), for reproduction")
  r.add_argument("--keep", action="store_true", help="keep each materialized state's directory")
  r.add_argument("--reuse", action="store_true", help="reuse the last recording of a scenario instead of recording again")
  r.add_argument("--jobs", type=int, default=2)
  r.add_argument("--nv", default=DEFAULT_NV)
  r.add_argument("--scratch", default=os.environ.get("CRASH_SCRATCH") or default_scratch())
  r.add_argument("--out", help="write every result as JSON here")
  r.add_argument("--verbose", "-v", action="store_true")
  sub.add_parser("list", help="scenarios and models")
  o = sub.add_parser("ops", help="print the operations of the last recording of a scenario")
  o.add_argument("scenario", choices=SCENARIOS)
  o.add_argument("--scratch", default=os.environ.get("CRASH_SCRATCH") or default_scratch())
  args = ap.parse_args()
  if args.cmd == "list":
    print("scenarios:", " ".join(SCENARIOS))
    print("models:   ", " ".join(MODELS))
    return
  if args.cmd == "ops":
    rec = load_recording(private_dir(os.path.abspath(args.scratch)), args.scenario)
    for op in rec["ops"]:
      if op["k"] != "close":
        print(f"{op['i']:4d} {describe_op(op)}" + (" (replaces)" if op.get("replaced") else ""))
    print(json.dumps({k: v for k, v in rec["info"].items() if k not in ("out", "err")}, default=str, indent=1))
    return
  if not args.reuse and shutil.which("strace") is None:
    raise SystemExit("strace is needed to record (or --reuse a recording)")
  args.jobs = max(1, min(args.jobs, 2))
  scratch = private_dir(os.path.abspath(args.scratch))
  everything = {}
  for scenario in args.scenario or SCENARIOS:
    if args.reuse:
      rec = load_recording(scratch, scenario)
    else:
      rec = record(scenario, args.nv, scratch)
    info = rec["info"]
    nops = len(rec["ops"])
    kinds = {}
    for op in rec["ops"]:
      kinds[op["k"]] = kinds.get(op["k"], 0) + 1
    print(f"== {scenario}: `nv {' '.join(info['argv'][1:])}` rc {info['rc']}, {nops} operations "
          f"({', '.join(f'{k} {v}' for k, v in sorted(kinds.items()))})")
    if info["rebuild_mismatch"]:
      # The trace left out something the command did: a state built from it is not one the
      # command could leave, and what it finds is not nv's. Not explored.
      print(f"   SKIPPED: replaying the trace does not give what is on disk: {info['rebuild_mismatch'][:5]}"
            f" (the recording is kept: tools/crash-states.py ops {scenario} --scratch {scratch})")
      everything[scenario] = {"rebuild_mismatch": info["rebuild_mismatch"]}
      continue
    if info["warnings"]:
      print(f"   warnings: {info['warnings'][:5]}")
    if info["rc"] != 0:
      print(f"   the command failed: {first_line(info['err'])}")
    everything[scenario] = {}
    for model in args.model or MODELS:
      results, total = explore(rec, model, args, scratch, only=args.only, keep=args.keep)
      everything[scenario][model] = results
      bad = [x for x in results if any(not code.startswith("recovered:") for code, _ in x["findings"])]
      print(f"   {model:13s} {len(results):4d} distinct states of {total}, {len(bad)} with findings")
      byfind = {}
      for x in results:
        for code, detail in x["findings"]:
          byfind.setdefault(code, []).append((x, detail))
      for code, lst in sorted(byfind.items()):
        x, detail = lst[0]
        if code.startswith("recovered:") and not args.verbose:
          print(f"     ({code}: {len(lst)} state(s), expected: given up for the last commit)")
          continue
        z = " [needs zeros]" if all("zeros" in y["tags"] for y, _ in lst) else ""
        print(f"     {code}: {len(lst)} state(s){z}; e.g. state {x['k']}: {detail}")
        print(f"       {' | '.join(x['about'])}")
        print(f"       reproduce: tools/crash-states.py run --scenario {scenario} --model {model} --seed {args.seed}"
              f" --states {args.states} --zero-prob {args.zero_prob} --scratch {shlex.quote(scratch)}"
              f" --nv {shlex.quote(nv_path(args.nv))} --only {x['k']} --keep --reuse")
      if args.only is not None or args.verbose:
        for x in results:
          print(f"     state {x['k']}: {' | '.join(x['about'])} tags={x['tags']}")
          for f in x["findings"]:
            print(f"       FINDING {f[0]}: {f[1]}")
          for l in x["log"]:
            print(f"       $ nv {l['argv']}  -> rc {l['rc']}  {l['out'][:90]}  {l['err'][:160]}")
          if x.get("dir"):
            print(f"       kept at {x['dir']}")
  if args.out:
    with open(args.out, "w") as fh:
      json.dump(everything, fh, indent=1, default=str)


if __name__ == "__main__":
  main()
