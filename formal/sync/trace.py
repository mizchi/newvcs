#!/usr/bin/env python3
"""Print a counterexample of Sync.tla as a story: for each step, the action and what it changed,
with line values shown by content (`i` for what everyone started with, `a1` for the first line
`a` wrote) and a `*` where the content is that of an older write.

A commit's id (with `Remade`) is shown as what each commit down its line says, newest first:
`a2s/a1s/b1/i` is `a`'s second commit with a `Settled:` line, on `a`'s first so settled, on `b`'s
first, on the commit everyone started on; `a1+a2` is two commits folded into one.

  idealis tlc -difftrace -config Small.cfg Sync.tla | python3 trace.py
"""
import re
import sys

text = sys.stdin.read()
print(text.splitlines()[0])
steps = re.split(r"\n(?=State \d+: )", text)

TOKEN = re.compile(r'\s*(<<|>>|\|->|[\[\]{}(),]|"[^"]*"|-?\d+|[A-Za-z_][A-Za-z0-9_]*)')


def parse(s):
    tokens = TOKEN.findall(s)
    pos = 0

    def value():
        nonlocal pos
        t = tokens[pos]
        pos += 1
        if t == "<<":
            items = []
            while tokens[pos] != ">>":
                items.append(value())
                if tokens[pos] == ",":
                    pos += 1
            pos += 1
            return ("seq", items)
        if t == "{":
            items = []
            while tokens[pos] != "}":
                items.append(value())
                if tokens[pos] == ",":
                    pos += 1
            pos += 1
            return ("set", items)
        if t == "[":
            fields = []
            while tokens[pos] != "]":
                name = tokens[pos].strip('"')
                pos += 2  # the name and |->
                fields.append((name, value()))
                if tokens[pos] == ",":
                    pos += 1
            pos += 1
            return ("rec", fields)
        if t.startswith('"'):
            return ("str", t[1:-1])
        return ("atom", t)

    return value()


def key_name(k):
    # <<"a", 1>> -> a1; <<"init">> -> i; <<"settled", k, tip>> -> k + s; <<"joined", k1, k2>> -> k1+k2
    kind, items = k
    if kind != "seq" or not items:
        return render(k)
    head = items[0][1]
    if head == "init":
        return "i"
    if head == "settled":
        return key_name(items[1]) + "s"
    if head == "joined":
        return key_name(items[1]) + "+" + key_name(items[2])
    return "".join(str(x[1]) for x in items)


def id_name(v):
    names = []
    while v[0] == "seq" and len(v[1]) == 3:
        names.append(key_name(v[1][1]))
        v = v[1][0]
    if v[0] == "seq" and len(v[1]) == 1 and v[1][0][1] == "none":
        return "-"
    names.append("i")
    return "/".join(names)


def line_value(c, n):
    def flat(v):
        return "".join(str(x[1]) if x[0] != "seq" else flat(x) for x in v[1]).replace("i0", "i")
    if c[1] and c[1][0][1] == "M":
        return "<" + line_value(c[1][1], n[1][1]) + "|" + line_value(c[1][2], n[1][2]) + ">"
    cs, ns = flat(c), flat(n)
    return cs if cs == ns else cs + "*"


def render(v, field=None):
    kind, body = v
    if field in ("id", "last", "tip", "tipId", "ownId") or (field == "own-item"):
        return id_name(v)
    if kind == "rec":
        names = [n for n, _ in body]
        if names == ["c", "n"]:
            return line_value(dict(body)["c"], dict(body)["n"])
        if names == ["c", "n"] or set(names) == {"c", "n"}:
            return line_value(dict(body)["c"], dict(body)["n"])
        # A commit: its id and what it changes are what tell it; its tree and origin are left out.
        if "key" in names and "ch" in names:
            d = dict(body)
            shown = [("id", d["id"])] if "id" in d and render(d["id"], "id") != "-" else [("key", d["key"])]
            shown.append(("ch", d["ch"]))
            return "[" + ", ".join(f"{n} |-> {render(x, n)}" for n, x in shown) + "]"
        return "[" + ", ".join(f"{n} |-> {render(x, n if n in ('id', 'last', 'tip') else None)}" for n, x in body) + "]"
    if kind == "seq":
        if len(body) == 1 and body[0] == ("str", "none"):
            return "-"
        return "<<" + ", ".join(render(x) for x in body) + ">>"
    if kind == "set":
        return "{" + ", ".join(render(x) for x in body) + "}"
    if kind == "str":
        return body
    return body


ID_VARS = ("own", "noted")
keep = ("hist", "seen", "chain", "disk", "unsettled", "waiting", "standing", "kept", "alive", "own", "noted", "request", "incomplete", "cut")
for step in steps[1:]:
    head, *rest = step.split("\n")
    print(head)
    for line in rest:
        m = re.match(r"/\\ (\w+) = (.*)", line)
        if m and m.group(1) in keep:
            name, raw = m.group(1), m.group(2)
            try:
                v = parse(raw)
                if name in ID_VARS and v[0] == "rec":
                    def ids(x):
                        if x[0] == "set":
                            return "{" + ", ".join(id_name(y) for y in x[1]) + "}"
                        return id_name(x)
                    body = "[" + ", ".join(f"{n} |-> {ids(x)}" for n, x in v[1]) + "]"
                elif name in ("waiting", "request") and v[0] == "rec":
                    # What a push sent, <<chain, base>>, or for a push sent again (`ask_again`),
                    # <<"again", what it sent, the place found>>.
                    def sent(x):
                        if x == ("seq", [("str", "none")]):
                            return "-"
                        if x[1] and x[1][0] == ("str", "again"):
                            return f"push on {x[1][1][1][1][1]} again"
                        return f"push on {x[1][1][1]}"
                    body = "[" + ", ".join(f"{n} |-> {sent(x)}" for n, x in v[1]) + "]"
                else:
                    body = render(v)
            except (IndexError, KeyError):
                body = raw
            print(f"    {name} = {body[:600]}")
print(text.splitlines()[-1])
