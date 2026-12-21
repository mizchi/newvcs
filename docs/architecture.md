# Architecture

How nv stores and names things, and why. The diagrams are maps: the code
and the sections they lead to say exactly what happens.

## The parts

```mermaid
flowchart TB
  subgraph machine["One machine"]
    direction TB
    writers["Writers: agents, editors, people"]
    subgraph ws["Workspaces (each a directory with .nv/)"]
      w1["workspace A<br/>src/ only"]
      w2["workspace B<br/>whole tree"]
      w3["fork of B"]
    end
    store[("Store<br/>append-only segment<br/>objects named by BLAKE3")]
    git[("Git repository<br/>beside a workspace<br/>(nv adopt)")]
    writers --> ws
    ws -- "snapshots, commits" --> store
    store -- "copy-on-write clones" --> ws
    w2 <-. "Git commits, nv follows" .-> git
  end
  subgraph cloud["Server (a Cloudflare Worker)"]
    worker["Worker<br/>keys, routes"]
    do["Durable Object<br/>one per repository<br/>orders its refs"]
    bucket[("Bucket<br/>file contents, in packs")]
    worker --> do
    worker --> bucket
  end
  ws <-- "push, sync, clone" --> worker
```

- A **store** holds every object of every repository it was given, once.
  Any number of workspaces and processes append to it at once.
- A **workspace** owns its files and shares the store. It is a set of path
  prefixes, so it holds part of the tree or all of it.
- A **Git repository** may share a workspace's directory. Then Git is Git,
  and nv follows it ([Beside Git](#beside-git)).
- The **server** agrees on refs and nothing else. File contents need no
  agreement, so they go straight to a bucket.

## The code

```mermaid
flowchart TB
  main["main.rs<br/>the command line"]
  subgraph cli["Entry points"]
    direction LR
    gitcli["gitcli: nv git"]
    colocated["colocated: beside Git"]
    watch["watch: file events"]
    checks["checks: checkpoints"]
  end
  subgraph core["Workspaces"]
    direction LR
    workspace["workspace: checkout, snapshot,<br/>commit, restore, fork"]
    index["index: sizes and times"]
    remote["remote: push, sync, clone"]
    links["links: other repositories' directories"]
  end
  subgraph merge["Merging and Git's rules"]
    direction LR
    textdiff["textdiff"]
    renames["renames: moves, as Git pairs them"]
    drivers["drivers: merge drivers"]
    union["union: merge=union"]
    eol["eol: line endings"]
    ignore["ignore: gix-ignore"]
  end
  subgraph objects["Objects"]
    direction LR
    commit["commit: a commit as its changes"]
    manifest["manifest: one tree per directory"]
    git["git: import, export, Git's ids"]
    mirror["mirror: a second copy"]
    store["store: segment and indexes"]
  end
  main --> cli
  main --> core
  cli --> core
  core --> merge
  core --> objects
  cli --> objects
```

`limits` (how long anything waits), `keys` (the server's keys on a client)
and `output` (what a command prints) are used throughout.

The server is in `server/src`:

| File | What it does |
| --- | --- |
| `index.ts` | the routes, and the key a request bears, checked before its body is read |
| `repo.ts` | the Durable Object: refs, history, which path changed when, where each content is |
| `commit.ts`, `tree.ts` | where commits and trees from outside are decoded and checked |
| `live.ts` | the names a ref holds, folded as a case-folding file system folds them |
| `merger.wasm`, `unpacker.wasm`, `blake3.wasm` | merging `merge=union` files and diffing a pull request's files as Git does, checking compressed contents, hashing; built from the Rust beside them |
| `pulldiff.ts` | a pull request's diff, whole and by commit: the paths its head changed, opened, read and diffed |
| `formatpatch.ts` | a pull request's commits as the mails `git format-patch` writes |

## The model

- **A commit is a list of changes** (`src/commit.rs`): its parents, the paths
  it changed against its first parent, and the bytes of the Git commit after
  the `tree` and `parent` lines, verbatim. Git names a commit by the hash of
  its whole tree, so nobody can commit without knowing every directory at
  least by hash. Here the tree is derived afterwards and cached.
- **A tree is one object per directory** (`src/manifest.rs`). A change
  rewrites the directories on its path. A directory's id says everything
  about what is below it, so a subtree can be checked out without the rest.
- **Files are stored whole, compressed as bounded delta chains**
  (`src/store.rs`): zstd with the previous version of the same path as a raw
  dictionary, at most 32 links before a full copy. Directories are stored
  the same way against the directory they replace.
- **Git ids are a derived map**, not the identity. Objects are named by
  BLAKE3. Git's id for each is recorded on import and computed on demand for
  anything made here.
- **The workspace's index is changed by appending** (`src/index.rs`): every
  entry sorted by path in a file that is searched in place, and a log of the
  entries set since. Nothing a command does to it is proportional to the
  workspace.
- **A workspace is a set of path prefixes** (`src/workspace.rs`), not the
  whole tree. Each blob is materialised once in the store and cloned
  copy-on-write (APFS `clonefile`) into every workspace that needs it.
- **A workspace of everything is cloned whole.** Cloning files one at a
  time takes turns inside the kernel, about 75 microseconds each, on any
  number of threads; cloning a directory is one call. So the store keeps
  the two most recent whole trees it was asked for, and a full checkout is
  a clone of one, or of the nearer one with the difference applied.
- **Recording is not publishing.** A snapshot is a commit on top of the last
  one, taken after every step of work and seen by nobody else. A commit
  folds the snapshots since the last published commit into one. What changed
  is found from an index of sizes and times, or from the writer saying so,
  never by reading the tree.
- **Only the ref is agreed on** (`server/`). One Durable Object per
  repository serialises pushes. A push is a chain of commits that lands
  whole or not at all. If nobody else touched its paths since its base, the
  server puts it on the tip; if somebody did, it is refused, and the writer
  syncs, which merges the two as text, and pushes again.
- **Catching up fetches changes, not trees** (`src/remote.rs`). A commit is
  a few hundred bytes of changed paths; the tree is derived locally. File
  contents are fetched only for paths inside the workspace's view, so what
  others do elsewhere in the repository costs a narrow workspace nothing.

### Objects

```mermaid
flowchart LR
  c2["commit c2"] -- "first parent" --> c1["commit c1"]
  c2 -- "changes against c1" --> ch1["src/a.rs → blob"]
  c2 --> ch2["docs/b.md → removed"]
  c2 --> ch3["vendor/lib → tree<br/>(a link: a directory set whole)"]
  c2 -. "root, derived and cached" .-> t["tree /"]
  t --> ts["tree src/"]
  t --> tv["tree vendor/lib"]
  ts --> b1["blob a.rs"]
  c2 -. "Git's id, a map" .-> g["SHA-1"]
```

A commit names what it changed, not the whole tree. The tree is worked out
from the parent's tree and the changes, one directory object at a time,
and cached. Git's ids are kept in a map beside the objects. Every commit
imported from Git must give back its Git id, and one made here is given
the id Git would give it.

### A file's versions

```mermaid
flowchart LR
  v1["v1<br/>full copy"] --> v2["v2<br/>delta on v1"] --> v3["v3<br/>delta on v2"] --> dots["…"] --> v32["v32<br/>delta"] --> v33["v33<br/>full copy"] --> v34["v34<br/>delta on v33"]
```

Each version is zstd with the version before it as the dictionary, and a
chain is cut with a full copy at 32 links (`MAX_CHAIN` in `src/store.rs`),
so reading a version never decodes more than 32 others. A directory is
stored against the directory it replaces in the same way.

## On disk

```mermaid
flowchart LR
  subgraph wsdir["A workspace directory"]
    files["the files"]
    subgraph nvdir[".nv/"]
      wsfile["workspace<br/>where the store is,<br/>base, head"]
      idx["index + index.log<br/>sizes and times"]
      oplog["oplog<br/>the workspace's operations"]
      marks["marks/<br/>named states"]
      lock["lock"]
      gh["git-head<br/>where Git and nv last agreed<br/>(beside Git)"]
    end
  end
  subgraph storedir["A store directory"]
    seg["objects.seg<br/>every object, appended"]
    oidx["objects.idx<br/>where each object is"]
    gmap["git.map, git.idx<br/>Git's id of each object"]
    rmap["roots.map, roots.idx<br/>each commit's root tree"]
    refs["refs/<br/>names of repositories"]
    blobs["files/<br/>each content once, as a file"]
    trees["trees/<br/>the two most recent whole trees"]
  end
  wsfile -- "names" --> storedir
  blobs -- "clonefile" --> files
  trees -- "one directory clone" --> files
```

- Only `objects.seg`, `git.map` and `roots.map` are logs. The `.idx`
  files are indexes of them, recomputable, and replaced whole. Opening the
  store maps `objects.idx` and reads only what was appended since it was
  written, so it costs the same however large the store is.
- Opening the store writes nothing. A command that appends holds the
  segment, takes in what other workspaces appended since it last looked,
  and only then writes. Nothing that names an object is written before the
  object.
- A file that says where something stands (`workspace`, a mark, a ref) is
  replaced whole, never edited in place, so a process killed at any moment
  leaves the old one or the new one.

## Workspaces

```mermaid
flowchart LR
  store[("Store")] -- "nv checkout store rev dir src/" --> a["workspace: src/ only<br/>a clone per file"]
  store -- "nv checkout store rev dir" --> b["workspace: everything<br/>one clone of a whole tree"]
  b -- "nv fork b c" --> c["fork: one directory clone,<br/>build output included"]
  c -. "the store's logs,<br/>the same files under a second name" .- store
```

A checkout of part of the tree writes only the files under its prefixes,
and knows nothing of the rest. A checkout of everything clones one of the
whole trees the store keeps, and applies the difference if it is not the
one asked for. A fork clones a workspace directory, including what was
built in it, and shares the store's logs. That is why nothing writes a log
anywhere but at its end.

## Recording and publishing

```mermaid
sequenceDiagram
  participant W as Writer
  participant H as Hook or watcher
  participant N as nv
  participant S as Store
  participant G as Git or the server
  W->>W: writes src/a.rs
  W-->>H: (a tool finished, or a file event)
  H->>N: nv record / snapshot --recorded
  N->>S: append the blob, the changed directories,<br/>and a snapshot commit
  Note over N,S: costs what was written,<br/>not the size of the tree
  W->>N: nv mark green / nv restore green
  W->>N: nv commit "message"
  N->>S: one commit of the snapshots since the last commit
  N->>G: (beside Git) git commit, from the files
  W->>N: nv push
  N->>G: the commits the ref has not seen
```

```mermaid
stateDiagram-v2
  direction LR
  [*] --> Written: a file is written
  Written --> Snapshot: reported, or found by a walk
  Snapshot --> Snapshot: more writes, nv restore
  Snapshot --> Committed: nv commit
  Committed --> Pushed: nv push lands
  Committed --> Committed: refused, nv sync merges
  note right of Snapshot
    private: not in nv git log,
    never seen by Git or a server
  end note
```

What changed is found in one of three ways, cheapest first:

| How | Used by | Costs |
| --- | --- | --- |
| The writer says which paths it wrote | `nv record`, the hook, the watcher, `--recorded` | the paths reported |
| Only what the index knows, and its directories | `--tracked`, `nv git diff`, `commit -a` | files tracked |
| A walk of the tree, comparing sizes and times | `nv status`, a snapshot nobody reported | files walked, stat only |

Reported writes are believed only when nothing can have been missed: a
command given `--recorded` waits for a running watcher to say it has caught
up, starts one that should be running, and walks when events were dropped
([Writers that change files all day](agents.md)).

## Pushing

```mermaid
sequenceDiagram
  participant C as nv push
  participant W as Worker
  participant B as Bucket
  participant D as Durable Object of the repository
  C->>W: one request: the commits after the ref<br/>position it last saw, then their contents
  W->>W: the key may write? (before the body is read)
  W->>B: the contents, as one pack
  W->>D: the commits
  D->>D: check every commit and path
  D->>D: which of its paths changed since its base?
  D-->>W: updated, rebased, merged or conflict
  W-->>C: the answer, with the commits since,<br/>and the small contents they name
  C->>C: catch up with what it was told
```

```mermaid
flowchart TB
  push["A push of commits on base B"] --> tip{"Is the ref at B?"}
  tip -- yes --> updated["updated:<br/>the ref moves to them"]
  tip -- no --> touched{"Did anything since B<br/>change the same paths?"}
  touched -- no --> rebased["rebased:<br/>the same changes on the tip,<br/>new ids, the ref moves"]
  touched -- "only merge=union paths" --> merged["merged on the server,<br/>as nv sync would, and lands"]
  touched -- yes --> conflict["conflict:<br/>refused and kept aside;<br/>the writer syncs, merges,<br/>and pushes again"]
```

"Since" is one lookup per path in a table of where each path last
changed, so a writer a million commits behind costs what one at the tip
does. Contents go to the bucket before the commit reaches the Durable
Object, so a ref never names a content the bucket lacks. A push sent twice
gets the answer it got the first time ([The server](server.md)).

## Catching up

```mermaid
flowchart LR
  since["GET since/ref<br/>the commits after<br/>the position last seen"] --> check["decode and check<br/>each commit"]
  check --> trees["derive the trees<br/>locally"]
  trees --> fetch["fetch the contents<br/>inside this workspace's view"]
  fetch --> mine["merge this workspace's<br/>commits with the ref's,<br/>as committed"]
  mine --> top["put what the files became<br/>since, on top, uncommitted"]
  top --> done["before-sync<br/>says how to undo it"]
```

What others changed outside the workspace's prefixes costs it a few
hundred bytes of commit and no contents. A file both sides changed is
merged as text. Where that does not settle it, the file is left with both
versions between markers, and nothing moves (no other sync, no push)
until it is edited and committed or the sync is undone with
`nv restore <dir> before-sync`.

## Beside Git

```mermaid
flowchart LR
  user["A person or a tool<br/>running git"] --> gitcmd["Git, as it is"]
  gitcmd --> gitrepo[(".git")]
  nvcmd["nv commands"] -- "first, take in<br/>Git's moves" --> follow["follow Git:<br/>commits and paths new to nv"]
  follow --> gitrepo
  nvcmd -- "nv commit" --> own["an index of nv's own"] --> gitcommit["git commit<br/>Git's hooks, identity, rules"] --> gitrepo
  gitcommit -. "then Git's index,<br/>by a process that outlives nv" .-> gitrepo
```

Where Git shares the directory, `nv git` runs Git, and nothing of nv's
stops or wraps a Git command. nv writes down the state in which the two
last agreed, and a command that builds on where the workspace stands takes
Git's moves in first. A commit is made by Git, from the files, in an index
of nv's own, so the user's staging stays the user's, and if no commit comes
of it Git's index was never touched ([Sharing a directory with Git](git.md#sharing-a-directory-with-git)).

## One namespace, and directories shared across it

Every repository in a store has a name, `/<owner>/<repo>`, which is a ref
to its latest commit (`nv name`, `nv names`). A directory's id says
everything below it, so a directory of one repository can stand in another
by being there with the same id:

```
$ nv link work vendor/lib /mizchi/lib src
$ cat work/nv.links
vendor/lib	/mizchi/lib	9f3c…	src
```

```mermaid
flowchart LR
  subgraph lib["/mizchi/lib"]
    lroot["tree /"] --> lsrc["tree src/<br/>id 9f3c…"]
  end
  subgraph work["/mizchi/work"]
    wroot["tree /"] --> wv["tree vendor/"]
    wv --> wlib["vendor/lib<br/>id 9f3c…"]
    links["nv.links<br/>vendor/lib ← /mizchi/lib src 9f3c…"]
  end
  wlib == "the same directory object" === lsrc
```

- Nothing is stored twice, and the commit does not list the files. A link
  is one change, "this path is that directory", so linking all of oxc
  (14,716 files, 119 MB) into another repository added 464 bytes to the
  store, and publishing it 530 more. When the change was the list of
  14,716 paths it was 601 KB.
- To Git it is an ordinary directory, not a submodule: after
  `nv export`, `git rev-parse main:vendor/lib` in the one repository is
  `git rev-parse main:src` in the other, and `git fsck` passes.
- Where it came from is not in the tree but in `nv.links`, a tracked file,
  as a lock file names versions. `nv links` says for each whether it is as
  linked and whether its repository has moved on; `nv links --update`
  follows, writing only the files that differ, and refuses where the
  directory was changed here.

`nv names` also prints one hash over every name and its commit. It is
derived from the names and stored nowhere: a hash of everything that a
write had to update would put every writer to every repository in one
queue, which is the thing the per-repository ref exists to avoid.

A change that sets a whole directory is the one kind of change that is not
a file. Only a link makes one. Publishing keeps it as one change for as
long as the directory is still exactly the one that was linked; once a
file below it is changed, the commit that does so lists that file, as any
other would. Whoever has to touch files (a checkout, `nv sync`, `nv links
--update`) opens the directory against what stood there and gets the
files that differ.

On a server the directory changes hands without its files being sent
(`tests/remote.rs`, `server/test/links.ts`). The writer sends the tree
objects from the directory down in one request and names the repository
it linked from. The server reads them, finds the files below that the
receiving repository lacks, and copies the rows for those that the named
repository has from that repository's table into this one's; no content
moves. It answers with the ids neither has, and the writer sends those
with the push. Someone who syncs gets the commit, asks once for the
directories it names, and fetches the files in its view like any others.

Against a local `cf dev`, with all of oxc pushed once as a repository of
its own (14,716 contents, 1.1 s) and then linked into another:

| | |
| --- | ---: |
| `nv link` of the 14,716 files, most of it writing them | 2.8 s |
| Stored by the link, and by publishing it | 464 + 530 bytes |
| `nv push` of the link | 833 ms (measured before the server walked a directory set whole for its links as well, in the thirteenth round's fourth pass) |
| File contents sent in that push | 1 (`nv.links`) |
| Contents the other repository's table was asked for and gave | 13,693 |
| `nv sync` into a store that had never seen oxc | 3.8 s, 14,717 files |
| A later push and sync of one file changed inside the directory | 83 ms, 79 ms |

What this does not do yet: the request that hands a directory over
carries every tree object below it each time, so it grows with the number
of directories and names, though not with the bytes of the files. Taking
contents over from another repository asked no permission then (it needs
a key that may read that repository now). And the first `nv commit` after linking oxc took 1.3 s
where later ones took 70 ms; where that time goes has not been looked
into.

## Why these choices

Measured on real histories before any of this was written (the tools are
`examples/chunk_probe.rs` and `examples/pack_probe.rs` in
[astscan](https://github.com/mizchi/astscan)):

- **Content-defined chunking loses to deltas on source code, five to one.**
  Over 2,000 playwright commits: chunks of about 1 KB store 22% of what
  whole files do, a delta against the previous version 4.4%. Cutting chunks
  at syntax-tree boundaries instead of by rolling hash made no difference
  (21.9% against 22.2%).
- **Cutting delta chains is nearly free.** Unbounded chains store 0.52% of
  the raw bytes, a full copy every 64 versions 0.62%, every 16 versions
  1.18%. A shared trained dictionary instead of deltas stores 14.9%.
- **Most commits cross directories.** In playwright 59% of commits touch
  more than one second-level directory (helix: 36%). So a checkout is a set
  of prefixes, not one subdirectory.
