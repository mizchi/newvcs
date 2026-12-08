#!/usr/bin/env python3
"""Print a counterexample of Colocated.tla as a story: for each step, the action and the variables
it changed, compactly (a tree as `a1 s0 q0`, a commit as `#3 nv on #1 [a1 s0 q0]`).

  idealis tlc -config X.cfg MC.tla | python3 trace.py
"""
import json
import sys

text = sys.stdin.read()
first = text.splitlines()[0] if text else ""
print(first)
start = text.find("{")
if start < 0:
    if len(text.strip().splitlines()) > 1:
        print(text.strip().splitlines()[-1])
    sys.exit(0)
data = json.loads(text[start:text.index("\n", start)])
# idealis lists a state's values in the order of the variables' names.
names = sorted(["commits", "head", "index", "disk", "lock", "devc", "own", "ownLock", "note", "pubd", "point", "nvOwn",
                "hlog", "cmd", "step", "sgit", "ghost", "nvMade", "devN", "kills", "missed"])


def val(v):
    t, x = v["type"], v["value"]
    if t == "int":
        return int(x)
    if t in ("string", "bool"):
        return x
    if t in ("set", "list", "tuple", "seq"):
        return [val(e) for e in x]
    if t == "record":
        return {k: val(e) for k, e in x}
    return x


def tree(t):
    return " ".join(f"{p}{t[p]}" for p in ("a", "s", "q"))


def show(name, v, state):
    if name in ("index", "disk", "ghost"):
        return tree(v)
    if name == "commits":
        out = []
        for i, c in enumerate(v, 1):
            if i <= 2:
                continue
            on = f"#{c['p1']}" + (f"+#{c['p2']}" if c["p2"] else "")
            out.append(f"#{i} {c['by']} on {on} [{tree(c['tree'])}]")
        return "; ".join(out) or "(base #1, side #2)"
    if name in ("own", "note", "pubd", "devc"):
        if not v["on"]:
            return "-"
        if name == "own":
            return tree(v["t"])
        if name == "note":
            return f"before #{v['before']} {v['how']}"
        if name == "pubd":
            return f"#{v['before']} -> #{v['after']}"
        return f"on #{v['parent']} [{tree(v['t'])}]"
    if name == "cmd":
        return f"{v['i']}:{v['pc']}" + (f" how={v['how']}" if v["how"] else "") + (f" before=#{v['before']}" if v["before"] else "")
    if name == "step":
        return f"{v['pc']}" + (f" code={v['code']}" if v["code"] else "") + (f" made=#{v['made']}" if v.get("made") else "")
    if name == "sgit":
        return f"{v['pc']}" + (f" parent=#{v['parent']} [{tree(v['tree'])}]" if v["parent"] else "") + (f" made=#{v['made']}" if v["made"] else "") + (f" code={v['code']}" if v["code"] else "")
    if name == "head":
        return f"#{v}"
    if name == "hlog":
        return f"log {v['gen']}: " + (" ".join(f"#{c}" for c in v["ent"]) or "empty")
    return str(v)


prev = None
for n, st in enumerate(data["trace"]):
    state = {k: val(x) for k, x in zip(names, st["values"])}
    action = st["action"] or "Init"
    changed = [k for k in names if prev is None or state[k] != prev[k]]
    shown = [f"{k}={show(k, state[k], state)}" for k in changed if k not in ("devN", "kills")]
    print(f"{n:2} {action:<16} " + ", ".join(shown))
    prev = state
print(text.strip().splitlines()[-1])
