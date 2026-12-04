# Writes a shell script (to stdout) that builds a commit and then moves, edits and removes files,
# from a seed. The script is run under Git and under nv, and what they print is compared.
import random, sys
seed = int(sys.argv[1]); r = random.Random(seed)
dirs = ['', 'a/', 'b/', 'a/c/', 'lib/', 'src/x/']
bases = ['util.txt', 'main.c', 'x', 'y.md', 'conf', 'data.bin', 'notes', 'k.rs']
def text(n): return [f'line {r.randrange(10**6)} of the file' + ' pad' * r.randrange(4) for _ in range(n)]
def edit(lines, share):
    out = []
    for l in lines:
        x = r.random()
        if x < share: out.append(f'changed {r.randrange(10**6)}')
        elif x < share * 1.3: pass
        else: out.append(l)
    if r.random() < 0.3: out += text(r.randrange(1, 6))
    return out
files = {}
n = r.randrange(2, 9) if seed < 1000 else r.randrange(8, 22)
family = text(30)
while len(files) < n:
    p = r.choice(dirs) + r.choice(bases)
    if any(q.startswith(p + '/') or p.startswith(q + '/') for q in files): continue
    kind = r.random()
    if kind < 0.08: files[p] = ('link', 'target%d' % r.randrange(3))
    elif kind < 0.16: files[p] = ('file', [])
    elif kind < 0.24 and files:
        files[p] = r.choice(list(files.values()))
    elif seed >= 1000 and kind < 0.75: files[p] = ('file', edit(family, r.choice([0.05, 0.1, 0.2, 0.3])))
    else: files[p] = ('file', text(r.randrange(1, 40)))
after = {}
taken = set(files)
def fresh():
    for _ in range(100):
        p = r.choice(dirs) + r.choice(bases + ['new1', 'new2', 'other.txt'])
        if p not in taken and not any(q.startswith(p + '/') or p.startswith(q + '/') for q in taken):
            taken.add(p); return p
    return None
for p, (kind, body) in files.items():
    x = r.random()
    if x < 0.2: after[p] = (kind, body)
    elif x < 0.3: pass
    else:
        for _ in range(1 if r.random() < 0.8 else (2 if seed < 1000 else 3)):
            q = fresh()
            if q is None: continue
            if kind == 'link': after[q] = (kind, body if r.random() < 0.7 else body + 'x')
            else:
                share = r.choice([0, 0, 0.1, 0.25, 0.4, 0.5, 0.6, 0.9])
                after[q] = (kind, edit(body, share) if share else body)
for _ in range(r.randrange(0, 3)):
    q = fresh()
    if q: after[q] = ('file', text(r.randrange(0, 20)))
def write(p, kind, body):
    d = p.rsplit('/', 1)[0] if '/' in p else None
    s = ''
    if d: s += f"mkdir -p '{d}' && "
    if kind == 'link': return s + f"ln -s '{body}' '{p}'"
    if not body: return s + f": > '{p}'"
    return s + f"printf '%s\\n' " + ' '.join(f"'{l}'" for l in body) + f" > '{p}'"
print('git init -q -b main repo && cd repo')
for p, (k, b) in files.items(): print(write(p, k, b))
print('git add -A && git commit -q -m one')
print('git rm -q -r . && git clean -q -fdx 2>/dev/null; rm -rf -- * 2>/dev/null')
for p, (k, b) in after.items(): print(write(p, k, b))
print('git add -A')
print('git status --porcelain')
print('git diff --cached --name-status')
print('git diff --cached --stat')
print('git commit -q -m two; git show --name-status --format=%s HEAD')
