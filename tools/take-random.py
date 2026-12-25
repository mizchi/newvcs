#!/usr/bin/env python3
"""Workspaces that take each other's checkpoints in (`nv take`), at random, held to a model.

Each writer owns one line of a shared file, a file of its own and a file it makes and removes by
turns, and only ever moves them on to a next version. A workspace so has one version of each
writer's, and after a taking it must have the later of what it had and what the checkpoint had:
nothing of anybody's lost or put back. Half of the seeds are beside Git, where a writer also
commits with Git, and goes back to the last commit with `git reset --hard`: what that puts back of
another's work was not committed so, and is taken again. A workspace is removed now and then, and a
fork of another made under its name. A taking may be refused only where a third writer's work came
to the two by different ways (`docs/limitations.md`), and then changes nothing.

In every other seed a fork's store is a copy, as it is on a file system that makes clones: on one that
does not it is the same files, and has what every other workspace recorded (`NV_COPY_STORE`).

What was put back is told by file. Where a later version of a writer's took a file out that was not
there in the first place, to put the rest back changes nothing of that file: it is out still, and
stays out when an earlier version, which has it, is taken.

  tools/take-random.py <nv> [seeds] [first seed] [steps]
"""
import os, random, shutil, signal, subprocess, sys, tempfile

nv = os.path.abspath(sys.argv[1])
seeds, first, steps = (int(a) for a in (sys.argv[2:] + ["20", "1", "40"][len(sys.argv) - 2:]))
env = dict(os.environ, GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_SYSTEM="/dev/null")
for who in ("AUTHOR", "COMMITTER"):
  env.update({f"GIT_{who}_NAME": "T", f"GIT_{who}_EMAIL": "t@example.com"})
env.pop("NV_DIE_AT", None)
copied = "NV_COPY_STORE" in env


def run(cwd, *args, die=None):
  done = subprocess.run([nv, *args], cwd=cwd, env=dict(env, NV_DIE_AT=die) if die else env, capture_output=True, text=True, timeout=120)
  return done.returncode, done.stdout + done.stderr


def shared(have):
  return "".join(f"{'.' * (i + 1)}\nowner {o} at {v}\n{'-' * (i + 1)}\n" for i, (o, (_, v)) in enumerate(sorted(have.items())))


def tree(have):
  """What a workspace that has these versions holds: by owner, which of the owner's doings it is of
  (a later one has the greater number), and the version."""
  files = {"shared": shared(have), "nv.toml": '[checks.ok]\nrun = "test -f shared"\n'}
  for owner, (_, version) in have.items():
    files[f"own-{owner}"] = f"{version}\n"
    if version % 2:
      files[f"odd-{owner}"] = f"odd {version}\n"
  return files


def found(root):
  files = {}
  for name in os.listdir(root):
    if name not in (".nv", ".git"):
      with open(os.path.join(root, name)) as f:
        files[name] = f.read()
  return files


def git(root, *args):
  done = subprocess.run(["git", *args], cwd=root, env=env, capture_output=True, text=True, timeout=120)
  return done.returncode, done.stdout + done.stderr


def one(seed):
  rnd = random.Random(seed)
  env.pop("NV_COPY_STORE", None)
  if copied or seed % 2:
    env["NV_COPY_STORE"] = "1"
  top = tempfile.mkdtemp(prefix="nv-take-")
  counts = {"take": 0, "refused": 0, "killed": 0}
  said = []
  try:
    names = [f"w{i}" for i in range(rnd.choice([2, 2, 3, 4]))]
    beside = rnd.random() < 0.5

    def publish(name, message):
      # What is staged in part is the writer's to settle, and `nv commit` refuses it.
      if beside:
        git(os.path.join(top, name), "add", "-A")
      return run(top, "commit", name, message)

    have = {name: {o: (0, 0) for o in names} for name in names}
    committed = {name: dict(have[name]) for name in names}
    # The latest of each writer's that a workspace ever had.
    seen = {name: dict(have[name]) for name in names}

    def may_be_out(name):
      return {f"odd-{o}" for o in names if o != name and seen[name][o] > have[name][o] and have[name][o][1] % 2}

    first_ws = os.path.join(top, names[0])
    os.mkdir(first_ws)
    for name, text in tree(have[names[0]]).items():
      with open(os.path.join(first_ws, name), "w") as f:
        f.write(text)
    for args in (["init", "-q", "-b", "main", "."], ["add", "-A"], ["commit", "-qm", "base"]):
      code, out = git(first_ws, *args) if beside else run(first_ws, "git", *args)
      assert code == 0, out
    if beside:
      code, out = run(first_ws, "adopt", ".")
      assert code == 0, out
    for name in names[1:]:
      code, out = run(top, "fork", names[0], name)
      assert code == 0, out
    passed = {}
    for step in range(steps):
      w = rnd.choice(names)
      ops = ["edit", "edit", "check", "check", "take", "take", "take", "commit", "killed"]
      op = rnd.choice(ops * 2 + ["again"] + (["git commit", "git commit", "git reset", "git reset"] if beside else []))
      root = os.path.join(top, w)
      line = f"{step}: {op} {w}"
      if op == "edit":
        have[w][w] = (step + 1, have[w][w][1] + 1)
        want, was = tree(have[w]), found(root)
        for name in was.keys() - want.keys():
          os.remove(os.path.join(root, name))
        for name in may_be_out(w) - was.keys():
          want.pop(name, None)
        for name, text in want.items():
          with open(os.path.join(root, name), "w") as f:
            f.write(text)
        # A file a commit of Git's took out and that is made again is one Git does not track, and nv
        # leaves out as Git does, until it is added.
        code, out = git(root, "add", "-A") if beside else (0, "")
      elif op == "check":
        code, out = run(top, "checkpoint", w)
        passed[w] = dict(have[w])
      elif op == "commit":
        code, out = publish(w, f"commit {step}")
        passed[w] = dict(have[w])
        committed[w] = dict(have[w])
      elif op == "git commit":
        git(root, "add", "-A")
        # Nothing to commit is an exit of 1.
        code, out = git(root, "commit", "-qm", f"git {step}")
        assert code == 0 or have[w] == committed[w] or "nothing to commit" in out, f"{line}: {out}"
        code = 0
        committed[w] = dict(have[w])
      elif op == "git reset":
        # What is the writer's own is committed first: where one file loses both, what another wrote
        # in it is only not there, and so is taken for the whole of it.
        if have[w][w] != committed[w][w]:
          code, out = publish(w, f"own {step}")
          assert code == 0, f"{line}: {out}"
          committed[w], passed[w] = dict(have[w]), dict(have[w])
        code, out = git(root, "reset", "-q", "--hard")
        assert code == 0, f"{line}: {out}"
        code, out = git(root, "clean", "-fdq")
        have[w] = dict(committed[w])
      elif op == "again":
        # Of one that has the latest of this writer's: from another the new one's first edit would
        # be of a line somebody has a later version of, and the two meet.
        latest = max(of[w][0] for of in [*have.values(), *passed.values()])
        of = [n for n in names if n != w and have[n][w][0] == latest]
        if not of:
          continue
        x = rnd.choice(of)
        line += f" from {x}"
        shutil.rmtree(root)
        # Recorded first: an edit no state has is the fork's as much as the other's, as far as either
        # can tell (`docs/limitations.md`).
        code, out = run(top, "snapshot", x)
        assert code == 0, f"{line}: {out}"
        code, out = run(top, "fork", x, w)
        have[w] = dict(have[x])
        # Not committed, what it has is the other's work, and to take a line of it out is no more
        # than to have put it back.
        if code == 0:
          code, out = publish(w, f"again {step}")
        committed[w], passed[w] = dict(have[w]), dict(have[w])
        seen[w] = {o: max(have[w][o], seen[x][o]) for o in names}
      else:
        x = rnd.choice([n for n in names if n != w])
        line += f" from {x}"
        if op == "killed":
          code, out = run(top, "take", w, x, die=rnd.choice(
            ["take-tried", "take-file", "take-head", "fork-made", "take-pending", "take-written", "take-head:2"]
            + [f"take-file:{n}" for n in range(2, 8)]))
          # Not every point is met by every taking (one with nothing new writes nothing): counted.
          # What is not killed ends as a taking does, and the next one here says whether it may.
          assert code in (0, 2, -signal.SIGKILL), f"{line}: the one to be killed: exit {code}\n{out}"
          counts["killed"] += code == -signal.SIGKILL
        code, out = run(top, "take", w, x)
        if x not in passed:
          assert code == 2, f"{line}: took a checkpoint that is not there\n{out}"
          code = 0
        elif code == 0:
          counts["take"] += 1
          for owner, version in passed[x].items():
            have[w][owner] = max(have[w][owner], version)
        elif code == 2 and "not to be merged" in out and tree(have[w]) != tree(passed[x]) and any(
          # A third writer's work in both, which may have come by ways that crossed.
          have[w][o][0] and passed[x][o][0] for o in names if o not in (w, x)
        ):
          counts["refused"] += 1
          code = 0
      said.append(line)
      assert code == 0, f"{line}: exit {code}\n{out}"
      now, want = found(root), tree(have[w])
      for name in may_be_out(w) - now.keys():
        want.pop(name, None)
      for owner, version in have[w].items():
        seen[w][owner] = max(seen[w][owner], version)
      assert now == want, f"{line}: {w} holds\n{now}\nand not\n{want}\n{out}"
      left = [n for n in os.listdir(top) if n.startswith(".")]
      assert not left, f"{line}: left {left}"
  except AssertionError as why:
    print(f"seed {seed} failed:\n" + "\n".join(said) + f"\n{why}\nkept in {top}")
    return None
  shutil.rmtree(top)
  return counts


failed, total = 0, {"take": 0, "refused": 0, "killed": 0}
for seed in range(first, first + seeds):
  counts = one(seed)
  if counts is None:
    failed += 1
    if failed == 3:
      break
  else:
    for key, n in counts.items():
      total[key] += n
print(f"{seeds} seeds: {failed} failed; {total['take']} takings, {total['killed']} more killed, {total['refused']} refused for a third writer's work")
sys.exit(1 if failed else 0)
