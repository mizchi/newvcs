#!/usr/bin/env python3
"""Print a counterexample of Loss.tla as a story: each step's action and what it changed, with
file values shown by write (`i` for what everyone started with, `w1` for the workspace's first
write, `o1` for another writer's) and each object new to the store as `id: kind by, on parent`.

A configuration as it is has no counterexample; one with a fix left out has. In formal/loss:

  sed 's/"snapshot-first", //' Made.cfg > /tmp/without.cfg
  idealis tlc -difftrace -config /tmp/without.cfg MC.tla | python3 trace.py

(`-difftrace` makes idealis print the steps as TLC does, which this reads; without it they come as
JSON. That one is a restore that writes over an edit it never recorded: NoWriteLost.)
"""
import re
import sys

text = sys.stdin.read()
print(text.splitlines()[0])
steps = re.split(r"\n(?=State \d+: )", text)


def short(s):
    s = re.sub(r'\[c \|-> <<"(\w)", (\d+)>>, n \|-> <<"\w", \d+>>\]', lambda m: "i" if m.group(1) == "i" else m.group(1) + m.group(2), s)
    return s


seen = 0
for step in steps[1:]:
    head, *rest = step.split("\n")
    print(head)
    for line in rest:
        m = re.match(r"/\\ (\w+) = (.*)", line)
        if not m:
            continue
        name, value = m.group(1), short(m.group(2))
        if name == "obj":
            objs = re.findall(r'\[by \|-> "(\w)", kind \|-> "(\w+)", parent \|-> (\d+), tree \|-> (\[[^\]]*\]), up', value)
            for i, (by, kind, parent, tree) in enumerate(objs, 1):
                if i > seen:
                    print(f"    + {i}: {kind} by {by}, on {parent}, files {tree}")
            seen = max(seen, len(objs))
        elif name in ("wrote", "edits", "others"):
            continue
        else:
            print(f"    {name} = {value}")
