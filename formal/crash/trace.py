#!/usr/bin/env python3
"""Print an idealis counterexample of the crash model as the operations it is made of."""
import json, sys

NAMES = ["after", "commits", "crashes", "dur", "durEdits", "edits", "lostOwn", "obj", "pend", "prog",
         "restores", "server", "soft", "vol"]

def val(v):
    t = v["type"]
    if t in ("int",): return int(v["value"])
    if t in ("bool", "string"): return v["value"]
    if t == "set": return sorted((val(x) for x in v["value"]), key=str)
    if t == "list": return [val(x) for x in v["value"]]
    if t == "record": return {k: val(x) for k, x in v["value"]}
    return v

def op(o):
    k, f, v = o["k"], o["f"], o["v"]
    if isinstance(v, dict): v = f'{v["v"]}{"(restore)" if v["by"] == "r" else ""}'
    return {"app": f"append {v} to {f}", "rep": f"rename {f} <- {v}", "rm": f"remove {f}",
            "write": f"user writes {f}={v}", "sync": f"fsync {f}", "send": f"server takes {v}"}[k]

def files(st):
    return (f'head={st["head"]} base={st["base"]} kept={st["kept"]} pushed={st["pushed"]}{" (ws empty)" if st["wst"] else ""} '
            f'seg={st["seg"]} roots={st["roots"]} push={st["push"]} rest={st["rest"]} '
            f'a={st["a"]["v"]}{"r" if st["a"]["by"] == "r" else ""} '
            f'b={st["b"]["v"]}{"r" if st["b"]["by"] == "r" else ""}')

text = sys.stdin.read()
for line in text.splitlines():
    if line.startswith("Error"): print(line)
    if not line.startswith("{"): continue
    tr = json.loads(line)["trace"]
    prev = None
    for s in tr:
        st = dict(zip(NAMES, (val(x) for x in s["values"])))
        a = s["action"]
        if a == "Step":
            print("  ", op(prev["prog"][0]))
        elif a in ("Writeback",):
            gone = [o for o in prev["pend"] if o not in st["pend"]] or prev["pend"][:1]
            print("  disk <-", op(gone[0]))
        elif a == "Harden":
            print("  disk <- data of", (set(prev["soft"]) - set(st["soft"])))
        elif a == "Crash":
            print("CRASH; disk had:", files(prev["dur"]), "pending:", [op(o) for o in prev["pend"]])
            print("  comes up:", files(st["vol"]), "objects:", st["obj"], "server:", st["server"])
        elif a:
            print(a, "->", [op(o) for o in st["prog"]])
        prev = st
