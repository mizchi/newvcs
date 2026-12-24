#!/usr/bin/env python3
"""Syncs that stop at files changed on both sides, and whether every stop has a way out
(mizchi/newvcs#52: a stop that could be neither completed nor undone, seen once).

Two writers change the same few lines and commit, some commands are killed at a random moment, and
wherever a sync stops the workspace is copied and each way out is tried on a copy of its own:
undoing it (`nv restore <ws> before-sync`), settling each file with lines of its own, and settling
each to exactly what HEAD has of it (what seed 316 had: files held out that were as HEAD has
them). A way out has worked when the workspace says no file is unsettled and a sync goes through; settled one way after another, a workspace that takes more than a few rounds is stuck.

Usage: tools/stops.py <nv> <server> <seed> <steps>
Environment: NV_TOKEN as for the server; KILL (default 0.25), the share of commands killed; GIT=1
puts Git beside the workspaces; ROOT (default /dev/shm)."""
import os, random, re, shutil, subprocess, sys

nv, server, seed, steps = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
KILL, GIT = float(os.environ.get("KILL", "0.25")), os.environ.get("GIT") == "1"
rnd = random.Random(seed)
root = os.path.join(os.environ.get("ROOT", "/dev/shm"), f"stops-{seed}")
shutil.rmtree(root, ignore_errors=True)
os.makedirs(root)
env = dict(os.environ, GIT_AUTHOR_NAME="a", GIT_AUTHOR_EMAIL="a@x", GIT_COMMITTER_NAME="a", GIT_COMMITTER_EMAIL="a@x",
           GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_SYSTEM="/dev/null", NV_AUTHOR="t <t@x>")
FILES = ["f.txt", "d/g.txt", "d/h.txt"]
log, stops, outs, kills = [], 0, 0, 0


def run(*args):
    p = subprocess.run(args, cwd=root, env=env, capture_output=True, text=True, timeout=120)
    log.append(f"$ {' '.join(args)}  -> {p.returncode}\n{p.stdout}{p.stderr}")
    return p


def ok(*args):
    p = run(*args)
    if p.returncode != 0:
        fail(f"`{' '.join(args)}` failed")
    return p


def fail(why):
    print("FAIL seed", seed, why)
    print("\n".join(log[-40:]))
    print(f"(workspaces kept in {root})")
    sys.exit(1)


def maybe_killed(*args):
    global kills
    if rnd.random() >= KILL:
        return run(*args)
    p = subprocess.Popen(args, cwd=root, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    try:
        o, e = p.communicate(timeout=rnd.random() * 0.06)
        log.append(f"$ {' '.join(args)}  -> {p.returncode} (not killed in time)\n{o}{e}")
    except subprocess.TimeoutExpired:
        p.kill()
        o, e = p.communicate()
        kills += 1
        log.append(f"$ {' '.join(args)}  -> KILLED\n{o}{e}")
    return None


def at(ws, f):
    return os.path.join(root, ws, f)


def marked(ws):
    found = []
    for f in FILES:
        try:
            if re.search(r"^(<<<<<<<|>>>>>>>)", open(at(ws, f)).read(), re.M):
                found.append(f)
        except FileNotFoundError:
            pass
    return found


def unsettled(ws):
    """The files the workspace says a sync left to settle."""
    path = at(ws, ".nv/unsettled")
    return [line for line in open(path).read().splitlines() if line] if os.path.exists(path) else []


def edit(ws, n):
    f = rnd.choice(FILES)
    os.makedirs(os.path.dirname(at(ws, f)), exist_ok=True)
    kind = rnd.random()
    if kind < 0.1 and os.path.exists(at(ws, f)):
        os.remove(at(ws, f))
        return
    lines = open(at(ws, f)).read().splitlines() if os.path.exists(at(ws, f)) else ["1", "2", "3", "4", "5"]
    if not lines:
        lines = ["1"]
    lines[rnd.randrange(len(lines))] = rnd.choice([f"{ws} {n}", "same"])
    open(at(ws, f), "w").write("\n".join(lines) + "\n")


def settle(ws, how, n):
    for f in marked(ws):
        if how == "head":
            p = subprocess.run([nv, "git", "show", f"HEAD:{f}"], cwd=at(ws, ""), env=env, capture_output=True, text=True)
            if p.returncode == 0:
                open(at(ws, f), "w").write(p.stdout)
            else:
                os.remove(at(ws, f))
        else:
            open(at(ws, f), "w").write(f"settled {n}\n2\n3\n4\n5\n")


def commit_settled(ws, n):
    """Commit what was settled, as nv says to: with no message; where it names Git's commands
    (beside Git, where the settling is Git's to commit), those, all of which must work; and
    with a message of its own where neither is the way."""
    p = run(nv, "commit", ws)
    if p.returncode == 0:
        return
    advised = [c for c in re.findall(r"`(git [^`]*)`", p.stdout + p.stderr)]
    if not advised:
        run(nv, "commit", ws, f"settled {n}")
        return
    for command in advised:
        g = subprocess.run(["sh", "-c", command], cwd=at(ws, ""), env=env, capture_output=True, text=True, timeout=120)
        log.append(f"$ ({ws}) {command}  -> {g.returncode}\n{g.stdout}{g.stderr}")
        if g.returncode != 0:
            fail(f"what nv said to run in {ws} fails: `{command}`: {(g.stdout + g.stderr).strip()[:400]}")


def way_out(ws, how, n):
    """Whether a copy of the stopped workspace gets out of the stop this way."""
    global outs
    copy = f"{ws}-{how}"
    shutil.rmtree(at(copy, ""), ignore_errors=True)
    ok("cp", "-a", ws, copy)
    log.append(f"-- out of the stop of {ws} by {how}")
    # A sync killed while it wrote its files is finished first, as every command says.
    if "cut short while it was writing" in (lambda p: p.stdout + p.stderr)(run(nv, "commit", copy, "x")):
        run(nv, "sync", copy)
    if how == "undo":
        p = run(nv, "restore", copy, "before-sync")
        # A push not heard back from is heard back from first, as the refusal says: the push asks,
        # and is itself refused for the files to settle.
        if p.returncode != 0 and "not heard back from" in p.stdout + p.stderr:
            run(nv, "push", copy)
            p = run(nv, "restore", copy, "before-sync")
        if p.returncode != 0:
            fail(f"a stop in {ws} cannot be undone: {(p.stdout + p.stderr).strip()[:400]}")
        if marked(copy) or unsettled(copy):
            fail(f"undone, {copy} still has files to settle: {marked(copy)} {unsettled(copy)}")
    else:
        for turn in range(8):
            settle(copy, how, f"{n}.{turn}")
            commit_settled(copy, f"{n}.{turn}")
            s = run(nv, "sync", copy)
            if s.returncode == 0 and not marked(copy) and not unsettled(copy):
                break
        else:
            fail(f"a stop in {ws} is not left by settling ({how}) after 8 rounds")
    outs += 1
    shutil.rmtree(at(copy, ""), ignore_errors=True)


w0 = at("w0", "")
os.makedirs(w0)
if GIT:
    ok("git", "init", "-q", "-b", "main", "w0")
else:
    ok(nv, "git", "init", "-q", "-b", "main", "w0")
for f in FILES:
    os.makedirs(os.path.dirname(at("w0", f)), exist_ok=True)
    open(at("w0", f), "w").write("1\n2\n3\n4\n5\n")
if GIT:
    ok("git", "-C", "w0", "add", "-A")
    ok("git", "-C", "w0", "commit", "-qm", "base")
    ok(nv, "adopt", "w0")
else:
    ok(nv, "commit", "w0", "base")
url = f"{server}/stops/s{seed}-{os.getpid()}"
ok(nv, "remote", "w0", url, "main")
ok(nv, "push", "w0")
ok(nv, "clone", url, "main", "w1")
if GIT:
    ok("git", "clone", "-q", "w0", "w2")
    ok(nv, "adopt", "w2")
    ok(nv, "remote", "w2", url, "main")
    ok(nv, "sync", "w2")
else:
    ok(nv, "clone", url, "main", "w2")
names = ["w1", "w2"]

for n in range(steps):
    # The other lands something first, most of the time, so that there is something to meet.
    ws = rnd.choice(names)
    other = names[1 - names.index(ws)]
    if rnd.random() < 0.8:
        edit(other, n)
        run(nv, "commit", other, f"{other} {n}")
        run(nv, "push", other)
    for _ in range(rnd.randrange(1, 4)):
        edit(ws, n)
        if rnd.random() < 0.7:
            maybe_killed(nv, "commit", ws, f"{ws} {n}")
    maybe_killed(nv, "sync", ws)
    if marked(ws) or unsettled(ws):
        stops += 1
        for how in ("undo", "own", "head"):
            way_out(ws, how, n)
        # And on with the run, by one of them, killed at times.
        for turn in range(12):
            settle(ws, rnd.choice(["own", "head"]), f"{n}.{turn}")
            maybe_killed(nv, "commit", ws)
            commit_settled(ws, f"{n}.{turn}")
            if run(nv, "sync", ws).returncode == 0 and not marked(ws) and not unsettled(ws):
                break
        else:
            fail(f"{ws} never got out of its stop")
    maybe_killed(nv, "push", ws)
print(f"ok seed {seed}: {steps} steps, {stops} stops, {outs} ways out, {kills} killed")
shutil.rmtree(root, ignore_errors=True)
