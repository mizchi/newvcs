#!/usr/bin/env python3
"""Random writers on one ref. After every push that lands, the pusher must stand at the ref's tip:
a sync right after changes no file and no commit, and every line the model says the ref has is in
its files. Usage: tools/many-writers.py <nv> <server> <seed> <steps> [writers]; MODE=git puts Git beside each workspace; ROOT is where the workspaces are made (default /dev/shm)"""
import os, random, subprocess, sys, hashlib, shutil, re

nv, server, seed, steps = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
W = int(sys.argv[5]) if len(sys.argv) > 5 else 3
rnd = random.Random(seed)
root = os.path.join(os.environ.get("ROOT", "/dev/shm"), f"t38-{seed}")
shutil.rmtree(root, ignore_errors=True)
os.makedirs(root)
env = dict(os.environ, GIT_AUTHOR_NAME="a", GIT_AUTHOR_EMAIL="a@x", GIT_COMMITTER_NAME="a", GIT_COMMITTER_EMAIL="a@x",
           GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_SYSTEM="/dev/null", NV_AUTHOR="t <t@x>")
log = []

def run(*args, cwd=root, ok=True):
    p = subprocess.run(args, cwd=cwd, env=env, capture_output=True, text=True, timeout=120)
    log.append(f"$ {' '.join(args)}  -> {p.returncode}\n{p.stdout}{p.stderr}")
    if ok and p.returncode != 0:
        fail(f"{' '.join(args)} failed")
    return p

def fail(why):
    print("FAIL seed", seed, why)
    print("\n".join(log[-40:]))
    sys.exit(1)

def state(ws):
    h = hashlib.sha1()
    for d, dirs, files in os.walk(ws):
        dirs[:] = sorted(x for x in dirs if x not in (".nv", ".git"))
        for f in sorted(files):
            p = os.path.join(d, f)
            h.update(p.encode()); h.update(open(p, "rb").read())
    return h.hexdigest()

def head(ws):
    return open(os.path.join(ws, ".nv", "workspace")).read()

repo = os.path.join(root, "repo")
os.makedirs(repo)
run("git", "init", "-q", "-b", "main", ".", cwd=repo)
for i in range(W):
    open(os.path.join(repo, f"own{i}.txt"), "w").write("start\n")
open(os.path.join(repo, "shared.txt"), "w").write("".join(f"line {n}\n" for n in range(40)))
run("git", "add", "-A", cwd=repo); run("git", "commit", "-qm", "base", cwd=repo)
url = f"{server}/t38/s{seed}-{os.getpid()}"
ws = []
GIT = os.environ.get("MODE") == "git"
for i in range(W):
    if GIT:
        run("git", "clone", "-q", "repo", f"ws{i}")
        run("git", "config", "user.name", f"w{i}", cwd=os.path.join(root, f"ws{i}"))
        run("git", "config", "user.email", f"w{i}@x", cwd=os.path.join(root, f"ws{i}"))
        run(nv, "adopt", f"ws{i}")
    else:
        run(nv, "import", repo, f"store{i}")
        run(nv, "checkout", f"store{i}", "HEAD", f"ws{i}")
    run(nv, "remote", f"ws{i}", url, "main")
    ws.append(os.path.join(root, f"ws{i}"))

def git_agrees(w, what):
    if not GIT: return
    g = run("git", "status", "--porcelain", cwd=ws[w]).stdout
    mine = [x.split("@")[0] for (x, _) in uncommitted[w]]
    dirty = [l for l in g.splitlines() if not any(l[3:].startswith(f) or f.startswith(l[3:]) for f in mine)]
    if dirty:
        fail(f"after {what}, Git in w{w} says these differ from its commit, and nothing uncommitted is there: {dirty}")
    a = run(nv, "git", "rev-parse", "HEAD", cwd=ws[w]).stdout.strip()
    r = run(nv, "reconcile", ws[w], ok=False)
    if r.returncode != 0 or r.stdout.strip() != "in step":
        fail(f"after {what}, nv and Git in w{w} had to be reconciled: {r.stdout}{r.stderr}")
if GIT:
    run("git", "clone", "-q", "repo", "obs"); run(nv, "adopt", "obs")
else:
    run(nv, "import", repo, "storeobs"); run(nv, "checkout", "storeobs", "HEAD", "obs")
run(nv, "remote", "obs", url, "main")
obs = os.path.join(root, "obs")
commit_lines = {}
both = 0

def present(w, f, line, what):
    try: text = open(os.path.join(ws[w], f.split("@")[0])).read()
    except FileNotFoundError: text = ""
    if line not in text:
        fail(f"{what}: w{w} has not `{line}` of {f}")

def race(a, b):
    """Two pushes at once. Each that lands says where it stands; everything the ref had by then is in its files."""
    global both
    procs = [subprocess.Popen([nv, "push", ws[x]], cwd=root, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) for x in (a, b)]
    outs = [p.communicate(timeout=120) for p in procs]
    for x, p, (o, e) in zip((a, b), procs, outs):
        log.append(f"$ (raced) nv push ws{x} -> {p.returncode}\n{o}{e}")
    run(nv, "sync", obs)
    order = list(reversed(run(nv, "git", "log", "--format=%s", cwd=obs).stdout.split("\n")))
    landed = 0
    for x, p, (o, e) in zip((a, b), procs, outs):
        if p.returncode != 0:
            if "has changes to the same paths" in e or "nv sync" in e: continue
            fail(f"raced push of w{x} failed: {e}")
        landed += 1
        on_ref.update(unpushed[x]); unpushed[x] = set()
        at = run(nv, "git", "log", "-1", "--format=%s", cwd=ws[x]).stdout.strip()
        if at not in order:
            fail(f"raced push of w{x} says it landed, and its tip `{at}` is not on the ref: {o}")
        upto = order[: order.index(at) + 1]
        latest = {}
        for subject in upto:
            for (f, line) in commit_lines.get(subject, ()):
                if "@" in f and (f not in latest or int(line.split("-")[1]) > int(latest[f].split("-")[1])): latest[f] = line
        mine = {f for (f, _) in unpushed[x] | uncommitted[x]}
        for subject in upto:
            for (f, line) in commit_lines.get(subject, ()):
                if "@" in f and (latest[f] != line or f in mine): continue
                present(x, f, line, f"raced push of w{x} stands at `{at}`, after `{subject}`")
        git_agrees(x, "a raced push")
    both += landed == 2

# The model: lines each writer has in commits not pushed, and lines the ref has.
on_ref, unpushed, uncommitted = set(), [set() for _ in range(W)], [set() for _ in range(W)]
n = 0
pushes = rebased = 0
for step in range(steps):
    w = rnd.randrange(W)
    op = rnd.choice(["own", "own", "shared", "commit", "commit", "push", "push", "sync", "new"])
    if op == "own":
        n += 1; line = f"w{w}-{n}"
        open(os.path.join(ws[w], f"own{w}.txt"), "a").write(line + "\n"); uncommitted[w].add((f"own{w}.txt", line))
    elif op == "new":
        n += 1; line = f"w{w}-{n}"; name = f"d{w}/n{n}.txt"
        os.makedirs(os.path.join(ws[w], f"d{w}"), exist_ok=True)
        open(os.path.join(ws[w], name), "w").write(line + "\n"); uncommitted[w].add((name, line))
    elif op == "shared":
        # Each writer has its own region of the shared file: merges, never clashes.
        n += 1; line = f"w{w}-{n}"; at = w * 12 + rnd.randrange(3)
        p = os.path.join(ws[w], "shared.txt")
        lines = open(p).read().split("\n")
        idx = [i for i, l in enumerate(lines) if l == f"line {at}" or l.startswith(f"line {at} ")]
        if idx:
            lines[idx[0]] = f"line {at} {line}"
            for (f, old) in list(uncommitted[w] | unpushed[w] | on_ref):
                pass
            open(p, "w").write("\n".join(lines)); uncommitted[w].add(("shared.txt@%d" % at, line))
    elif op == "commit" and GIT and rnd.random() < 0.5:
        run("git", "add", "-A", cwd=ws[w])
        p = run("git", "commit", "-qm", f"c{step}", cwd=ws[w], ok=False)
        if p.returncode == 0:
            commit_lines[f"c{step}"] = set(uncommitted[w]); unpushed[w] |= uncommitted[w]; uncommitted[w] = set()
    elif op == "commit":
        p = run(nv, "commit", ws[w], f"c{step}", ok=False)
        if p.returncode == 0 and "nothing to commit" not in p.stdout:
            commit_lines[f"c{step}"] = set(uncommitted[w]); unpushed[w] |= uncommitted[w]; uncommitted[w] = set()
    elif op == "push" and rnd.random() < 0.6:
        race(w, (w + 1 + rnd.randrange(W - 1)) % W)
    elif op in ("push", "sync"):
        p = run(nv, op, ws[w], ok=False)
        if p.returncode != 0:
            if "nv sync" in p.stderr or "has changes to the same paths" in p.stderr:
                continue
            if "nothing" in p.stderr.lower() or "no commit" in p.stderr.lower():
                continue
            fail(f"{op} of w{w} failed")
        if op == "push":
            on_ref |= unpushed[w]; unpushed[w] = set(); pushes += 1
            if "moved" in p.stdout or "rebased" in p.stdout or "onto" in p.stdout: rebased += 1
        # At the tip now: nothing more comes, and everything the ref has is here.
        git_agrees(w, op)
        before = (state(ws[w]), head(ws[w]))
        q = run(nv, "sync", ws[w])
        after = (state(ws[w]), head(ws[w]))
        if before != after:
            fail(f"after a {op} that reported success, a sync of w{w} still changed {'files' if before[0]!=after[0] else 'where it stands'}:\n{p.stdout}{p.stderr}\n--- then sync said:\n{q.stdout}{q.stderr}")
        text = {}
        for (f, line) in on_ref:
            f = f.split("@")[0]
            if f not in text:
                try: text[f] = open(os.path.join(ws[w], f)).read()
                except FileNotFoundError: text[f] = ""
        # A line of the shared file may have been replaced by the same writer's later line.
        latest = {}
        for (f, line) in on_ref | unpushed[w] | uncommitted[w]:
            if "@" in f:
                k = f; num = int(line.split("-")[1])
                if k not in latest or num > latest[k][0]: latest[k] = (num, line)
        for (f, line) in on_ref:
            if "@" in f and latest[f][1] != line: continue
            if line not in text[f.split("@")[0]]:
                fail(f"w{w} is said to be at the tip after {op}, and has not `{line}` of {f}")
print(f"ok seed {seed}: {steps} steps, {pushes} pushes, {both} races both landed")
shutil.rmtree(root, ignore_errors=True)
