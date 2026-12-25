#!/usr/bin/env python3
"""Workspaces that take each other's checkpoints in (`nv take`), at random, held to a model.

Each writer owns one line of a shared file, a file of its own and a file it makes and removes by
turns, and only ever moves them on to a next version. A workspace so has one version of each
writer's, and after a taking it must have the later of what it had and what the checkpoint had:
nothing of anybody's lost or put back. A taking may be refused only where a third writer's work
came to the two by different ways (`docs/limitations.md`), and then changes nothing.

  tools/take-random.py <nv> [seeds] [first seed] [steps]
"""
import os, random, shutil, signal, subprocess, sys, tempfile

nv = os.path.abspath(sys.argv[1])
seeds, first, steps = (int(a) for a in (sys.argv[2:] + ["20", "1", "40"][len(sys.argv) - 2:]))
env = dict(os.environ, GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_SYSTEM="/dev/null")
for who in ("AUTHOR", "COMMITTER"):
  env.update({f"GIT_{who}_NAME": "T", f"GIT_{who}_EMAIL": "t@example.com"})
env.pop("NV_DIE_AT", None)


def run(cwd, *args, die=None):
  done = subprocess.run([nv, *args], cwd=cwd, env=dict(env, NV_DIE_AT=die) if die else env, capture_output=True, text=True, timeout=120)
  return done.returncode, done.stdout + done.stderr


def shared(have):
  return "".join(f"{'.' * (i + 1)}\nowner {o} at {v}\n{'-' * (i + 1)}\n" * 1 for i, (o, v) in enumerate(sorted(have.items())))


def tree(have):
  """What a workspace that has these versions holds."""
  files = {"shared": shared(have), "nv.toml": '[checks.ok]\nrun = "test -f shared"\n'}
  for owner, version in have.items():
    files[f"own-{owner}"] = f"{version}\n"
    if version % 2:
      files[f"odd-{owner}"] = f"odd {version}\n"
  return files


def found(root):
  files = {}
  for name in os.listdir(root):
    if name != ".nv":
      with open(os.path.join(root, name)) as f:
        files[name] = f.read()
  return files


def one(seed):
  rnd = random.Random(seed)
  top = tempfile.mkdtemp(prefix="nv-take-")
  counts = {"take": 0, "refused": 0, "killed": 0}
  said = []
  try:
    names = [f"w{i}" for i in range(rnd.choice([2, 2, 3, 4]))]
    have = {name: {o: 0 for o in names} for name in names}
    first_ws = os.path.join(top, names[0])
    os.mkdir(first_ws)
    for name, text in tree(have[names[0]]).items():
      with open(os.path.join(first_ws, name), "w") as f:
        f.write(text)
    for args in (["git", "init", "-q", "-b", "main", "."], ["git", "add", "-A"], ["git", "commit", "-qm", "base"]):
      code, out = run(first_ws, *args)
      assert code == 0, out
    for name in names[1:]:
      code, out = run(top, "fork", names[0], name)
      assert code == 0, out
    passed = {}
    for step in range(steps):
      w = rnd.choice(names)
      op = rnd.choice(["edit", "edit", "check", "check", "take", "take", "take", "commit", "killed"])
      root = os.path.join(top, w)
      line = f"{step}: {op} {w}"
      if op == "edit":
        have[w][w] += 1
        want = tree(have[w])
        for name in found(root).keys() - want.keys():
          os.remove(os.path.join(root, name))
        for name, text in want.items():
          with open(os.path.join(root, name), "w") as f:
            f.write(text)
        code, out = 0, ""
      elif op == "check":
        code, out = run(top, "checkpoint", w)
        passed[w] = dict(have[w])
      elif op == "commit":
        code, out = run(top, "commit", w, f"commit {step}")
        passed[w] = dict(have[w])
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
        elif code == 2 and "not to be merged" in out and any(
          # A third writer's work, in both, and not the same of it.
          have[w][o] and passed[x][o] and have[w][o] != passed[x][o] for o in names if o not in (w, x)
        ):
          counts["refused"] += 1
          code = 0
      said.append(line)
      assert code == 0, f"{line}: exit {code}\n{out}"
      now, want = found(root), tree(have[w])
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
