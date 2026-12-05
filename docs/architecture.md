# Architecture

How nv stores and names things, and why.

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
