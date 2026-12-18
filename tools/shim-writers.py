#!/usr/bin/env python3
"""Writers on one ref, each in a workspace with no Git beside it and `git` on its PATH the shim
(tools/git-shim), so that `git` is `nv git`: is every clash between them found?

The writers run at once, one thread each. Each inserts unique lines into four shared files, and
(unless REWRITE=0) replaces or removes lines others may be changing too; commits with
`git add -A && git commit`; pushes and syncs with `nv`; and now and then uses `git push`,
`git push origin main`, `git pull --rebase`, `git pull` and `git fetch` through the shim. A clash
left between markers is settled by keeping both sides in both sides' order, without a line
somebody took away, and committed with `nv commit`.

Oracle:
  - the ref never loses a line nobody took away, and never holds a marker or a line twice;
  - a push that landed has every line of the pusher's last commit on the ref, and the pusher's
    files keep every line they had;
  - a sync (or `git pull --rebase`) keeps every line the workspace had and brings every line seen
    on the ref before it began (not one of a push that lands meanwhile, which nothing orders
    against it: the end catches that); one that refused changed no file;
  - `git pull` (a merge) is refused, and `git fetch` changes no file;
  - at the end, after everyone has pushed and synced: every line written and not taken away is on
    the ref, none taken away is, and every workspace is the ref.
BREAK=1 settles a clash by dropping the other side, to see the oracle catch it. DUMP=1 logs every
workspace's files after every command. The log is ROOT/sw-<seed>/log.txt (ROOT defaults to
/dev/shm); NV_TOKEN is the key for the server.

Usage: tools/shim-writers.py <nv> <server> <seed> [writers=4] [steps=40]
"""
import collections, difflib, json, os, random, re, shlex, shutil, subprocess, sys, threading, time

if len(sys.argv) < 4 or len(sys.argv) > 6:
    sys.exit("usage: tools/shim-writers.py <nv> <server> <seed> [writers] [steps]")
NV = os.path.abspath(sys.argv[1])
SHIM = os.path.join(os.path.dirname(os.path.abspath(__file__)), "git-shim", "bin")
MARK = re.compile(r"^(<{7}|={7}|>{7})( |$)")
FILES = ["a.txt", "b.txt", "c.txt", "d/e.txt"]

BASE = sys.argv[2].rstrip("/")
seed = int(sys.argv[3])
WRITERS = int(sys.argv[4]) if len(sys.argv) > 4 else 4
STEPS = int(sys.argv[5]) if len(sys.argv) > 5 else 40
REWRITE = os.environ.get("REWRITE", "1") != "0"
URL = f"{BASE}/sw/s{seed}-{os.getpid()}"
ROOT = os.path.join(os.environ.get("ROOT", "/dev/shm"), f"sw-{seed}")
shutil.rmtree(ROOT, ignore_errors=True)
os.makedirs(ROOT)

# Nothing of the caller's Git: with GIT_DIR or GIT_WORK_TREE inherited, `nv git` hands the
# command to Git, and setup committed the caller's files into the caller's repository.
ENV = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
ENV.update({
    "PATH": SHIM + ":" + os.environ["PATH"], "NV_BIN": NV,
    "NV_REAL_GIT": shutil.which("git") or "/usr/bin/git", "GIT_CONFIG_GLOBAL": "/dev/null", "NV_NO_WATCH": "1",
    "GIT_AUTHOR_NAME": "w", "GIT_AUTHOR_EMAIL": "w@example.com", "GIT_COMMITTER_NAME": "w",
    "GIT_COMMITTER_EMAIL": "w@example.com",
})

log_lock = threading.Lock()
LOG = open(os.path.join(ROOT, "log.txt"), "w")
failures = []
stats = collections.Counter()


def log(who, msg):
    with log_lock:
        LOG.write(f"[{time.time():.3f}] {who}: {msg}\n")
        LOG.flush()


def run(who, cwd, cmd, check=False):
    # `nv` is the build under test, whatever its file is called and whatever else is on PATH.
    shell = shlex.quote(NV) + cmd[2:] if cmd.startswith("nv ") else cmd
    try:
        p = subprocess.run(shell, cwd=cwd, env=ENV, shell=True, capture_output=True, text=True, timeout=180)
        out, code = p.stdout + p.stderr, p.returncode
    except subprocess.TimeoutExpired:
        out, code = "TIMEOUT", -9
    log(who, f"$ {cmd}  -> {code}\n    " + out.strip().replace("\n", "\n    "))
    if os.environ.get("DUMP") and os.path.isdir(os.path.join(cwd, ".nv")):
        log(who, "files: " + json.dumps(lines_of(cwd)))
    if check and code != 0:
        fail(who, f"`{cmd}` exited {code}: {out.strip()[:400]}")
    return code, out


def fail(who, msg):
    with log_lock:
        failures.append(f"{who}: {msg}")
        LOG.write(f"!!! FAIL {who}: {msg}\n")
        LOG.flush()


def lines_of(ws):
    """Every line of the tracked files in a workspace, by file."""
    got = {}
    for f in FILES:
        p = os.path.join(ws, f)
        got[f] = open(p).read().splitlines() if os.path.exists(p) else []
    return got


def tokens(by_file):
    return {(f, l) for f, ls in by_file.items() for l in ls if not MARK.match(l)}


def check_clean(who, by_file, what):
    for f, ls in by_file.items():
        if any(MARK.match(l) for l in ls):
            fail(who, f"{what}: markers in {f}")
        dup = {l for l in ls if ls.count(l) > 1}
        if dup:
            fail(who, f"{what}: lines twice in {f}: {sorted(dup)[:5]}")


ref_lock = threading.Lock()
GONE = set()  # every (file, line) some writer replaced or removed, recorded before it was written to disk
gone_lock = threading.Lock()


def gone():
    with gone_lock:
        return set(GONE)


ref_seen = set()  # every (file, line) seen on the ref so far
OBS = os.path.join(ROOT, "obs")


def look_at_ref(who):
    """Sync the observer and return the ref's lines; check they never shrink."""
    global ref_seen
    with ref_lock:
        code, out = run("obs", ROOT, "nv sync obs")
        if code != 0:
            fail(who, f"observer sync exited {code}: {out[:300]}")
        by_file = lines_of(OBS)
        check_clean("obs", by_file, "on the ref")
        now = tokens(by_file)
        lost = ref_seen - now - gone()
        if lost:
            fail(who, f"lines gone from the ref: {sorted(lost)[:8]}")
        ref_seen |= now
        return now


def setup():
    seedws = os.path.join(ROOT, "seed")
    run("setup", ROOT, "nv git init -q -b main seed", check=True)
    os.makedirs(os.path.join(seedws, "d"))
    for f in FILES:
        with open(os.path.join(seedws, f), "w") as fh:
            fh.write("".join(f"base-{f}-{i}\n" for i in range(6)))
    run("setup", seedws, "git add -A && git commit -qm base", check=True)
    run("setup", ROOT, f"nv remote seed {URL} main", check=True)
    run("setup", ROOT, "nv push seed", check=True)
    run("setup", ROOT, f"nv clone {URL} main obs", check=True)
    for w in range(WRITERS):
        run("setup", ROOT, f"nv clone {URL} main w{w}", check=True)


def head_tokens(ws, who):
    """Tokens of the files as the workspace's last commit has them; None, and a failure, where one
    cannot be read (no file is ever removed, so each is in every commit)."""
    got = {}
    for f in FILES:
        p = subprocess.run(["git", "show", f"HEAD:{f}"], cwd=ws, env=ENV, capture_output=True, text=True, timeout=60)
        if p.returncode != 0:
            fail(who, f"`git show HEAD:{f}` exited {p.returncode}: {(p.stdout + p.stderr)[:300]}")
            return None
        got[f] = p.stdout.splitlines()
    return tokens(got)


def both_orders(a, b):
    """The shortest sequence that holds a and b each in its own order."""
    out = []
    for op, i1, i2, j1, j2 in difflib.SequenceMatcher(None, a, b, autojunk=False).get_opcodes():
        if op == "equal":
            out += a[i1:i2]
        else:
            out += a[i1:i2] + b[j1:j2]
    return out


def has_markers(ws):
    return any(MARK.match(l) for ls in lines_of(ws).values() for l in ls)


class Writer:
    def __init__(self, n):
        self.n = n
        self.name = f"w{n}"
        self.ws = os.path.join(ROOT, self.name)
        self.rng = random.Random(seed * 1000 + n)
        self.k = 0
        self.mine = set()        # every (file, line) this writer wrote
        self.gone = set()        # every (file, line) this writer replaced or removed

    def insert(self):
        f = self.rng.choice(FILES)
        p = os.path.join(self.ws, f)
        ls = open(p).read().splitlines()
        tok = f"{self.name}-{self.k:03d}"
        self.k += 1
        at = self.rng.randint(0, len(ls))
        ls.insert(at, tok)
        open(p, "w").write("".join(l + "\n" for l in ls))
        self.mine.add((f, tok))
        log(self.name, f"insert {tok} into {f} at {at}")

    def rewrite(self):
        """Replace a line with a new one, or remove it: a change to lines others may change too."""
        f = self.rng.choice(FILES)
        p = os.path.join(self.ws, f)
        ls = open(p).read().splitlines()
        if len(ls) < 3:
            return self.insert()
        at = self.rng.randrange(len(ls))
        old = ls[at]
        if self.rng.random() < 0.7:
            tok = f"{self.name}-{self.k:03d}"
            self.k += 1
            ls[at] = tok
            self.mine.add((f, tok))
            log(self.name, f"replace {old} with {tok} in {f}")
        else:
            del ls[at]
            log(self.name, f"remove {old} from {f}")
        self.gone.add((f, old))
        with gone_lock:
            GONE.add((f, old))
        open(p, "w").write("".join(l + "\n" for l in ls))

    def commit(self):
        if has_markers(self.ws):
            self.settle()
        code, out = run(self.name, self.ws, f"git add -A && git commit -qm 'c{self.k}'")
        if code == 0:
            stats["commits"] += 1
        elif "nothing to commit" not in out and "nothing added" not in out:
            fail(self.name, f"git commit exited {code}: {out[:300]}")

    def settle(self):
        """Keep both sides of every clash, each line once, and commit."""
        before = tokens(lines_of(self.ws))
        for f in FILES:
            p = os.path.join(self.ws, f)
            if not os.path.exists(p):
                continue
            ls = open(p).read().splitlines()
            if not any(MARK.match(l) for l in ls):
                continue
            # Inside a clash keep both sides' lines in both sides' order (the shortest
            # sequence holding each side as it is, so no line moves), but not a line
            # somebody took away, nor one that is also outside the clash.
            # Outside a clash nothing is touched.
            taken = {l for (g, l) in gone() if g == f}
            outside, inside = set(), False
            for l in ls:
                if l.startswith("<<<<<<<"):
                    inside = True
                elif l.startswith(">>>>>>>"):
                    inside = False
                elif not inside:
                    outside.add(l)
            kept, side, yours, theirs = [], None, [], []
            for l in ls:
                if l.startswith("<<<<<<<"):
                    side, yours, theirs = "y", [], []
                elif side == "y" and l.startswith("======="):
                    side = "t"
                elif side == "t" and l.startswith(">>>>>>>"):
                    side = None
                    for l2 in (yours if os.environ.get("BREAK") else both_orders(yours, theirs)):
                        if l2 not in taken and l2 not in outside and l2 not in kept:
                            kept.append(l2)
                elif side == "y":
                    yours.append(l)
                elif side == "t":
                    theirs.append(l)
                else:
                    kept.append(l)
            log(self.name, f"settle {f}: {ls!r} -> {kept!r}")
            open(p, "w").write("".join(l + "\n" for l in kept))
        code, out = run(self.name, self.ws, "nv commit .")
        if code != 0 and "message" in out:
            code, out = run(self.name, self.ws, f"nv commit . 'settle {self.k}'")
        if code == 0:
            stats["settled"] += 1
        else:
            fail(self.name, f"settling commit exited {code}: {out[:400]}")
        lost = before - tokens(lines_of(self.ws)) - gone()
        if lost:
            fail(self.name, f"settling lost lines: {sorted(lost)[:8]}")

    def unchanged(self, what, before):
        if lines_of(self.ws) != before:
            fail(self.name, f"{what} was refused yet changed the files")

    def sync(self, cmd="nv sync .", depth=0):
        if has_markers(self.ws):
            self.settle()
        before = lines_of(self.ws)
        before_mine = tokens(before)
        with ref_lock:
            ref_before = set(ref_seen)
        code, out = run(self.name, self.ws, cmd)
        after = tokens(lines_of(self.ws))

        def took_in(kind):
            stats[kind] += 1
            lost = before_mine - after - gone()
            if lost:
                fail(self.name, f"`{cmd}` lost the workspace's lines: {sorted(lost)[:8]}")
            missing = ref_before - after - gone()
            if missing:
                fail(self.name, f"`{cmd}` did not bring the ref's lines: {sorted(missing)[:8]}")

        if "both sides changed the same lines" in out and code == 1:
            took_in("sync_markers")
            self.settle()
        elif code == 0:
            took_in("sync_clean")
        elif "changed here and not committed, where the commits on both sides" in out:
            # Refused before touching anything: commit first, then sync.
            stats["sync_needs_commit"] += 1
            self.unchanged(cmd, before)
            if depth < 2:
                self.commit()
                self.sync(cmd, depth + 1)
        elif "cannot pull with rebase: You have unstaged changes" in out and code == 128:
            stats["git_pull_unstaged_refused"] += 1
            self.unchanged(cmd, before)
        else:
            fail(self.name, f"`{cmd}` exited {code}: {out[:400]}")

    def push(self, cmd="nv push ."):
        """Returns 'landed', 'nothing', 'refused' or 'other'."""
        if has_markers(self.ws):
            self.settle()
        before = lines_of(self.ws)
        before_mine = tokens(before)
        committed = head_tokens(self.ws, self.name)
        code, out = run(self.name, self.ws, cmd)
        if "pushed " in out and (code == 0 or (code == 1 and "both sides changed the same lines" in out)):
            stats["push_landed"] += 1
            now = look_at_ref(self.name)
            missing = committed - now - gone() if committed is not None else set()
            if missing:
                fail(self.name, f"`{cmd}` landed and left out committed lines: {sorted(missing)[:8]}")
            lost = before_mine - tokens(lines_of(self.ws)) - gone()
            if lost:
                fail(self.name, f"`{cmd}` landed and lost the workspace's lines: {sorted(lost)[:8]}")
            if code == 1:
                # Landed on a newer tip; what was not committed clashed with what came.
                stats["push_landed_uncommitted_markers"] += 1
                self.settle()
            return "landed"
        if "the push was refused" in out and code == (2 if cmd.startswith("nv") else 1):
            stats["push_refused"] += 1
            self.unchanged(cmd, before)
            self.sync()
            return "refused"
        if out.startswith("nothing to push") or "Everything up-to-date" in out:
            # It may have caught up with the ref: the workspace's lines stay.
            lost = before_mine - tokens(lines_of(self.ws)) - gone()
            if lost:
                fail(self.name, f"`{cmd}` with nothing to push lost lines: {sorted(lost)[:8]}")
            if code == 1 and "both sides changed the same lines" in out:
                stats["push_caught_up_markers"] += 1
                self.settle()
                return "other"
            if code == 0:
                stats["push_nothing"] += 1
                return "nothing"
        stats["push_other"] += 1
        fail(self.name, f"`{cmd}` exited {code}: {out[:400]}")
        return "other"

    def git_remote(self):
        """`git push` / `git pull` / `git fetch` through the shim, in a workspace on an nv server."""
        verb = self.rng.choice(["push", "push origin main", "pull", "pull --rebase", "fetch"])
        stats[f"git {verb}"] += 1
        if verb.startswith("push"):
            self.push(f"git {verb}")
        elif verb == "pull --rebase":
            self.sync(f"git {verb}")
        else:
            before = lines_of(self.ws)
            code, out = run(self.name, self.ws, f"git {verb}")
            if verb == "pull" and code != 125:
                fail(self.name, f"`git pull` (a merge) exited {code}: {out[:300]}")
            if verb == "fetch" and code != 0:
                fail(self.name, f"`git fetch` exited {code}: {out[:300]}")
            if lines_of(self.ws) != before:
                fail(self.name, f"`git {verb}` changed the files")

    def step(self):
        r = self.rng.random()
        if r < 0.15 and REWRITE:
            self.rewrite()
        elif r < 0.15:
            self.insert()
        elif r < 0.40:
            self.insert()
            if self.rng.random() < 0.5:
                self.insert()
        elif r < 0.62:
            self.commit()
        elif r < 0.80:
            self.push()
        elif r < 0.88:
            self.sync()
        else:
            self.git_remote()

    def finish(self):
        """Commit everything and push until it lands."""
        for _ in range(15):
            self.commit()
            got = self.push()
            committed = head_tokens(self.ws, self.name)
            if committed is None:
                return
            if got in ("landed", "nothing") and tokens(lines_of(self.ws)) <= committed:
                return
            if got != "refused":
                self.sync()
        fail(self.name, "could not land its work in 15 tries")


def main():
    setup()
    if failures:
        print(json.dumps({"seed": seed, "url": URL, "failures": failures, "setup": "failed"}))
        return 2
    look_at_ref("setup")
    writers = [Writer(n) for n in range(WRITERS)]
    def go(w):
        try:
            for _ in range(STEPS):
                w.step()
            w.finish()
        except Exception as e:  # a bug in the tester is a failure too
            fail(w.name, f"tester error: {e!r}")
    threads = [threading.Thread(target=go, args=(w,)) for w in writers]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    # Everyone catches up: nothing may be lost, nothing twice, all equal.
    for w in writers:
        w.sync()
    ref = look_at_ref("end")
    every = set().union(*(w.mine for w in writers))
    taken = set().union(*(w.gone for w in writers))
    lost = (every - taken) - ref
    back = taken & ref
    if back:
        fail("end", f"{len(back)} lines taken away and on the ref again: {sorted(back)[:10]}")
    if lost:
        fail("end", f"{len(lost)} lines written and never on the ref: {sorted(lost)[:10]}")
    for w in writers:
        if lines_of(w.ws) != lines_of(OBS):
            fail("end", f"{w.name} differs from the ref after the last sync")
    print(json.dumps({"seed": seed, "url": URL, "failures": failures, "stats": stats,
                      "lines": len(every)}, indent=None))
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
