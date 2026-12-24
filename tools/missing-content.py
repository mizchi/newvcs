#!/usr/bin/env python3
"""Random writers on one ref, through a proxy that loses answers, looking for a store that names
content it does not have. Clones of the server's ref (which fetch only what they need), forks of
them (which share their store), commits, pushes, syncs, `nv git pull --rebase` and fetches, some
of them killed at a random moment. After every step every workspace is asked for the history it
stands on and the ref's, as Git ids: an answer that some object "is not in the store", or a Git id
that is not one, is a failure, as are a store `nv verify` finds wrong and a command that fails
and does not say why. TODO.md has it seen three times and never made again.

Usage: tools/missing-content.py <nv> <server> <seed> <steps>
Environment: NV_TOKEN as for the server; DROP (default 0.15), the share of requests the proxy
loses; KILL (default 0.15), the share of commands killed; ROOT (default /dev/shm)."""
import http.client, http.server, os, random, re, shutil, socketserver, subprocess, sys, threading, urllib.parse

nv, server, seed, steps = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
rnd = random.Random(seed)
DROP, KILL = float(os.environ.get("DROP", "0.15")), float(os.environ.get("KILL", "0.15"))
root = os.path.join(os.environ.get("ROOT", "/dev/shm"), f"mc-{seed}")
shutil.rmtree(root, ignore_errors=True)
os.makedirs(root)
env = dict(os.environ, GIT_AUTHOR_NAME="a", GIT_AUTHOR_EMAIL="a@x", GIT_COMMITTER_NAME="a", GIT_COMMITTER_EMAIL="a@x",
           GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_SYSTEM="/dev/null", NV_AUTHOR="t <t@x>")
log = []
up = urllib.parse.urlparse(server)
proxy_rnd = random.Random(seed * 7 + 1)
proxy_lock = threading.Lock()
lost = {"before": 0, "after": 0, "cut": 0}


class Proxy(http.server.BaseHTTPRequestHandler):
    """Forwards to the server; loses a request before it reaches it, its answer after the server
    acted on it, or the second half of the answer."""
    protocol_version = "HTTP/1.0"

    def log_message(self, *a):
        pass

    def forward(self):
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        with proxy_lock:
            roll = proxy_rnd.random()
        if roll < DROP / 3:
            lost["before"] += 1
            self.close_connection = True
            return
        c = http.client.HTTPConnection(up.hostname, up.port, timeout=120)
        headers = {k: v for k, v in self.headers.items() if k.lower() not in ("host", "connection", "proxy-connection")}
        c.request(self.command, self.path, body=body, headers=headers)
        r = c.getresponse()
        data = r.read()
        if roll < 2 * DROP / 3:
            lost["after"] += 1
            self.close_connection = True
            return
        self.send_response(r.status)
        for k, v in r.getheaders():
            if k.lower() not in ("transfer-encoding", "connection", "content-length"):
                self.send_header(k, v)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        if roll < DROP and len(data) > 1:
            lost["cut"] += 1
            self.wfile.write(data[: len(data) // 2])
            self.close_connection = True
            return
        self.wfile.write(data)

    def guarded(self):
        try:
            self.forward()
        except (BrokenPipeError, ConnectionResetError):
            pass  # a command killed while it waited

    do_GET = do_POST = do_PUT = do_DELETE = guarded


class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True


proxy = Server(("127.0.0.1", 0), Proxy)
threading.Thread(target=proxy.serve_forever, daemon=True).start()
path = f"/mc/s{seed}-{os.getpid()}"
url = f"http://127.0.0.1:{proxy.server_address[1]}{path}"
direct = f"{server}{path}"


def run(*args, cwd=root, ok=True, timeout=180):
    p = subprocess.run(args, cwd=cwd, env=env, capture_output=True, text=True, timeout=timeout)
    log.append(f"$ {' '.join(args)}  -> {p.returncode}\n{p.stdout}{p.stderr}")
    if ok and p.returncode != 0:
        fail(f"{' '.join(args)} failed")
    return p


# What a command says that is not why it failed.
NOTES = re.compile(r"^(nv: Git had moved|nv: took in|took in|hint:|$)", re.I)


def says_why(p, what):
    """A command that fails says why (mizchi/newvcs#51: a commit ended without success after
    saying only that it had taken in Git's commits), and none ends by a signal it was not sent."""
    said = [line for line in (p.stdout + p.stderr).splitlines() if not NOTES.match(line)]
    if p.returncode < 0 or (p.returncode != 0 and not said):
        fail(f"{what} ended with {p.returncode} and said only: {(p.stdout + p.stderr).strip()[:600]!r}")


def killed(*args, cwd=root):
    p = subprocess.Popen(args, cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    try:
        o, e = p.communicate(timeout=rnd.random() * rnd.choice([0.05, 0.3, 1.0]))
        log.append(f"$ {' '.join(args)}  -> {p.returncode} (not killed in time)\n{o}{e}")
    except subprocess.TimeoutExpired:
        p.kill()
        o, e = p.communicate()
        log.append(f"$ {' '.join(args)}  -> KILLED\n{o}{e}")


def fail(why):
    print("FAIL seed", seed, why)
    print("\n".join(log[-60:]))
    print(f"(workspaces kept in {root})")
    os._exit(1)


# A history to start from, begun with no Git, so that the server has all of it and a clone can
# take it.
w0 = os.path.join(root, "w0")
os.makedirs(w0)
run(nv, "git", "init", "-q", "-b", "main", ".", cwd=w0)
for d in ("a", "b", "c/x"):
    os.makedirs(os.path.join(w0, d), exist_ok=True)
    for i in range(3):
        open(os.path.join(w0, d, f"f{i}.txt"), "w").write(f"{d} {i}\n")
run(nv, "commit", "w0", "base")
run(nv, "remote", "w0", direct, "main")
run(nv, "push", "w0")
names = ["w0"]
for i in (1, 2):
    run(nv, "clone", direct, "main", f"w{i}")
    names.append(f"w{i}")
run(nv, "fork", "w1", "w3")
names.append("w3")
# One beside Git, with the same history, which commits with Git half the time.
run("git", "init", "-q", "--bare", "bare")
run(nv, "export", "w0", os.path.join(root, "bare"), "main")
run("git", "clone", "-q", "-b", "main", "bare", "g")
for k, v in (("user.name", "g"), ("user.email", "g@x")):
    run("git", "config", k, v, cwd=os.path.join(root, "g"))
run(nv, "adopt", "g")
names.append("g")
# From here on everything goes through the proxy.
for w in names:
    run(nv, "remote", w, url, "main")

def server_seq():
    import json, urllib.request
    key = os.environ.get("NV_TOKEN")
    asked = urllib.request.Request(f"{direct}/refs/main", headers={"Authorization": f"Bearer {key}"} if key else {})
    return json.load(urllib.request.urlopen(asked, timeout=30))["seq"]


def seen_seq(wd):
    """How far along the ref the workspace has seen it: its last sync or push, or a fetch since."""
    text = open(os.path.join(wd, ".nv", "workspace")).read()
    m = re.search(r"^seq (\d+)$", text, re.M)
    seq = int(m.group(1)) if m else 0
    try:
        seq = max(seq, int(open(os.path.join(wd, ".nv", "fetched")).read().split()[1]))
    except (FileNotFoundError, IndexError, ValueError):
        pass
    return seq


BAD = re.compile(r"not in (the|this) store|-------|is not a commit|bad object|unknown revision", re.I)


def look(why):
    """Every workspace says the history it stands on and the ref's, as Git ids."""
    for w in names:
        wd = os.path.join(root, w)
        for args in (["git", "log", "--format=%H %s", "HEAD"], ["git", "rev-parse", "origin/main"],
                     ["git", "log", "--format=%H", "origin/main"], ["pending"]):
            full = [nv] + (args[:1] + args[1:] if args[0] == "git" else [args[0], wd])
            p = run(*full, cwd=wd, ok=False)
            said = p.stdout + p.stderr
            if "origin/main" in args and "unknown revision" in said:
                continue  # no fetch has said where the ref is yet
            if BAD.search(said) or (p.returncode not in (0, 1) and "is cut short" not in said):
                fail(f"after {why}: `{' '.join(args)}` in {w} said: {said.strip()[:600]}")
            if args[0] == "git" and args[1] == "log":
                for line in p.stdout.splitlines():
                    if not re.match(r"^[0-9a-f]{40}( |$)", line):
                        fail(f"after {why}: `{' '.join(args)}` in {w} printed `{line}`")
        # mizchi/newvcs#54: "a parent without a git id", once, on a fork sharing its parent's logs.
        p = run(nv, "verify", os.path.join(wd, ".nv", "store"), ok=False)
        if p.returncode != 0:
            fail(f"after {why}: `nv verify` in {w} said: {(p.stdout + p.stderr).strip()[:600]}")


n = 0
for step in range(steps):
    w = rnd.choice(names)
    wd = os.path.join(root, w)
    op = rnd.choice(["edit", "edit", "edit", "new", "rm", "commit", "commit", "push", "push", "sync", "pull", "fetch", "fork", "race"])
    n += 1
    if op == "edit":
        d = rnd.choice(["a", "b", "c/x"])
        f = os.path.join(wd, d, f"f{rnd.randrange(3)}.txt")
        os.makedirs(os.path.dirname(f), exist_ok=True)
        open(f, "a").write(f"{w}-{n}\n")
    elif op == "new":
        d = os.path.join(wd, rnd.choice(["a", "b", "c/x", f"n{w}"]))
        os.makedirs(d, exist_ok=True)
        open(os.path.join(d, f"new{n}.txt"), "w").write(f"{w}-{n}\n" * rnd.randrange(1, 40))
    elif op == "rm":
        files = [os.path.join(dp, f) for dp, dn, fs in os.walk(wd) if ".nv" not in dp and ".git" not in dp for f in fs]
        if files:
            os.remove(rnd.choice(files))
    elif op == "race":
        # Two or three workspaces at once, each a push, a sync or a pull: some of them share a store.
        procs = []
        for x in rnd.sample(names, min(len(names), rnd.choice([2, 3]))):
            what = rnd.choice([["push", os.path.join(root, x)], ["push", os.path.join(root, x)], ["sync", os.path.join(root, x)],
                               ["git", "pull", "--rebase"], ["fetch", os.path.join(root, x)]])
            procs.append((x, what, subprocess.Popen([nv] + what, cwd=os.path.join(root, x), env=env, stdout=subprocess.PIPE,
                                                    stderr=subprocess.PIPE, text=True)))
        for x, what, p in procs:
            o, e = p.communicate(timeout=180)
            log.append(f"$ (raced) nv {' '.join(what)} in {x} -> {p.returncode}\n{o}{e}")
            if BAD.search(o + e):
                fail(f"raced `{' '.join(what)}` in {x} said: {(o + e).strip()[:600]}")
    elif op == "fork" and len(names) < 7:
        new = f"w{len(names)}"
        run(nv, "fork", w, new, ok=False)
        if os.path.exists(os.path.join(root, new, ".nv")):
            names.append(new)
    elif op == "commit" and w == "g" and rnd.random() < 0.5:
        run("git", "add", "-A", cwd=wd)
        run("git", "commit", "-qm", f"g{n}", cwd=wd, ok=False)
    else:
        args = {"commit": ["commit", wd, f"c{n}"], "push": ["push", wd], "sync": ["sync", wd], "fetch": ["fetch", wd],
                "pull": ["git", "pull", "--rebase"], "fork": ["fetch", wd]}[op]
        cmd = [nv] + args
        if rnd.random() < KILL:
            killed(*cmd, cwd=wd)
        else:
            before = server_seq()
            p = run(*cmd, cwd=wd, ok=False)
            says_why(p, f"`{' '.join(args)}` in {w}")
            if BAD.search(p.stdout + p.stderr):
                fail(f"`{' '.join(args)}` in {w} said: {(p.stdout + p.stderr).strip()[:600]}")
            # Having caught up, or fetched, it has seen the ref at least where it was before.
            # (Beside Git, `nv git pull` is Git's, from Git's own remote: in a fork of such a one too.)
            if op in ("sync", "pull", "fetch") and not (op == "pull" and os.path.exists(os.path.join(wd, ".git"))) and p.returncode == 0 and seen_seq(wd) < before:
                fail(f"`{' '.join(args)}` in {w} succeeded and has seen the ref at {seen_seq(wd)}, where it was at {before} before it began")
    look(f"step {step}: {op} in {w}")
print(f"ok seed {seed}: {steps} steps, {len(names)} workspaces, lost before/after/cut {lost['before']}/{lost['after']}/{lost['cut']}")
shutil.rmtree(root, ignore_errors=True)
