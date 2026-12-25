# Performance

What was measured, on which machine and inputs, against Git. The costs nv must keep are the table under "Cost" in [`AGENTS.md`](../AGENTS.md); the server's own numbers are in [the server](server.md).

## What was measured

Every commit of four repositories, imported and written back:

| Repository | Commits | Git ids reproduced | Import | Verify from the store | `.git` packs | Store |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| helix-editor/helix | 7,373 | 7,373 | 2.3 s | 1.3 s | 85 MB | 23 MB |
| microsoft/playwright | 17,182 | 17,182 | 11.7 s | 8.4 s | 236 MB | 215 MB |
| moonbitlang/core | 4,318 | 4,318 | 1.4 s | 0.3 s | 35 MB | 15 MB |
| google/flatbuffers | 3,338 | 3,338 | 1.9 s | 0.8 s | 23 MB | 17 MB |

"Reproduced" means the Git tree built from the derived manifest and the Git
commit built from it have the SHA-1 the original has, for every commit,
merges included. `verify` does it again from the store with no Git repository
at hand. The `.git` sizes are the clones as they happened to be packed.

Where the bytes of the playwright store go: 132 MB in 7,108 files stored
whole (mostly binary assets), 38 MB in 70,697 file versions stored as deltas
(2.8 GB raw), 19 MB in 102,489 directories, 17 MB in commits. Storing
directories as deltas took them from 127 MB to 19 MB.

On the playwright store (3,205 files at HEAD), on an M5 laptop, next to Git
on a clone of the same repository. Best of 12 to 15 runs with `hyperfine`,
while the machine was busy with other work, so compare within a row:

| Operation | Git | nv |
| --- | ---: | ---: |
| A new working copy of everything | 371 ms (`worktree add`) | 289 ms the first time, 37 ms after (`checkout`), 41 ms (`fork`) |
| A new working copy 200 commits back | 335 ms | 205 ms the first time, 65 ms after |
| A new working copy of one directory (51 files) | 72 ms (worktree + cone sparse-checkout) | 41 ms |
| `status`, nothing changed | 25 ms | 15 ms |
| `status` after one edit | 26 ms | 15 ms |
| Record one edited file | 42 ms (`commit -am`) | 21 ms (`snapshot`), 3 ms (`snapshot --recorded`) |
| Disk for ten working copies | 728 MB | 18 MB (`checkout`), 12 MB (`fork`) |

A fork also carries untracked build output: forking a workspace of 6,659
files with `node_modules` took 118 ms where a plain copy took 1.9 s.
Publishing 52 snapshots as one commit took 59 ms, and the 52 snapshots of one
growing file added 0.1 MB to the store. Exporting a commit to Git (8 objects)
took 139 ms.

Every command opens the store. That was 58 ms of the 80 ms a snapshot first
took, spent reading the 206 MB segment to find its objects. With the objects
sorted by id in a memory-mapped index it is 5 ms.

The exported commit sits on top of the original HEAD in Git, `git diff`
shows exactly the two paths, and `git fsck` passes.

## Looking over the tree

`status`, a snapshot nobody reported writes for, and `nv git status` all
have to find out what changed with nothing to go on. That used to be one
thread listing every directory and asking about every file: 62 ms on oxc,
the same as Git, which was the stated goal ("level with `git status`").

Timing the two halves showed where it went: 39 ms listing 2,499
directories, 22 ms asking about 14,716 files. Both are now done on up to
eight threads. The directories at the top of the tree are listed at the
same time, and then the directories found in them, each walked whole; the
files to compare are compared on the thread that came to them. Commands that have no use for the
whole tree no longer look at it: `git add <path>` looks at that path,
`git diff` and `git commit -a` at the files Git tracks.

On oxc, a workspace with no Git beside it against a Git clone of the same
commit, medians of 15 to 20 runs:

| | before | now | Git |
| --- | ---: | ---: | ---: |
| `status` | 62.3 ms | 40.4 ms | 58.3 ms |
| `nv snapshot`, one file changed, nothing reported | 66.1 ms | 42.2 ms | |
| `git add <one file>` | 68.6 ms | 8.1 ms | 11.2 ms |
| `git commit -a`, one file changed | 67.5 ms | 18.9 ms | 30.3 ms |
| `git diff`, one file changed | 66.3 ms | 18.1 ms | 16.6 ms |
| `git commit`, one file staged | 8.3 ms | 7.1 ms | 29.5 ms |

Both builds were checked to look at the same 14,716 files. The threads cost
processor time: 205 ms of it for the 40 ms `status`, where one thread used
62. Git's `status` here is with its defaults; with its untracked cache
turned on a reviewer measured it at 21.5 ms, which nv does not match and
has no equivalent of. `git diff` is level, not ahead.

`git diff <rev>`, a commit against the files, looks at what `git diff`
does and at the paths that differ between that commit and the last one.
On oxc of 17,002 files on a Linux VM of four threads, one file edited,
means of 20 runs: `diff HEAD` 20.4 ms, Git 16.3; `diff --stat HEAD~5`
22.3 ms, Git 16.7; kept to `-- crates/oxc_parser`, 7.6 ms, Git 7.5. On
that machine plain `git diff` is 23.2 ms against Git's 16.2: the gap is
that of `git diff`, which the table above measured on another.

`nv git status` looks at the staged paths besides the tracked files, and
for each it used to pass over every entry of the index for what was below
it: 1 ms a staged path in a tree of 15,000 files. It now searches the
index for them. On 15,000 files in 1,500 directories (a sixteenth-round
reviewer's shape) on a shared Linux VM of four cores, medians of 20 to 30
runs, Git 2.43 measured in the same moment:

| | before | now | Git |
| --- | ---: | ---: | ---: |
| `status --porcelain`, 1,000 files staged | 888.7 ms | 38.8 ms | 23.4 ms |
| `status`, 1,000 files staged | 915.2 ms | 36.6 ms | 25.9 ms |
| `status --porcelain`, 1,000 files changed, none staged | 35.7 ms | 35.3 ms | 27.1 ms |
| `status`, clean | 27.0 ms | 26.1 ms | 19.6 ms |
| `add -A`, clean | 41.6 ms | 42.3 ms | 19.4 ms |
| `add -A`, 1,000 files changed | 43.3 ms | 44.7 ms | 35.7 ms |

A staged file is still read where its stage is not the last commit's, as
the index of `nv git` keeps no size and time for what it staged: that is
what the 10 ms between a clean `status` and one with 1,000 staged is. On
this tree nv is behind Git where it was ahead on oxc, and `add -A` of a
clean tree, which walks it with the rules of what is left out and looks
at what is not tracked, takes twice Git's time: not looked into yet.
`add -A` of changed files is 1–2 ms slower than before, from reading a
`.gitattributes` gone from the disk out of the index (the index is
searched for each directory of a file read) and from the check that a
staged name is not both a file and a directory.

## Against Git, with writers in each other's way

Sixteen working copies of playwright, each committing to its own file and
pushing to one branch, ten times each. The Git writers do what Git asks of
them: push, and when rejected, `pull --rebase` and push again. The remote is
a local bare repository; the nv server is the local Durable Object.

| Writers | Git | nv |
| --- | ---: | ---: |
| 1 | 6.0 pushes/s, 1 rejected | 19.4 pushes/s |
| 4 | 5.9 pushes/s, 45 rejected | 50.0 pushes/s |
| 16 | 2.7 pushes/s, 919 rejected | 50.1 pushes/s |

All 160 commits land either way. With Git each of them was rejected nearly
six times on average first, and adding writers made the branch slower. With
nv no push was refused, because none touched another's paths.

## How far it goes

Larger repositories, with Git and Jujutsu 0.36 beside it (best of 8):

| | oxc (14,716 files, 20,876 commits) | lean4 (13,539 files, 41,201 commits) | synthetic (100,000 files) |
| --- | ---: | ---: | ---: |
| Import, Git ids reproduced | 20.5 s, all | 484 s, all (94.6 GB raw) | 1.7 s |
| Store / Git packs | 219 MB / 271 MB | 2.8 GB / 6.4 GB | |
| New working copy: Git / nv / nv fork | 989 / 1,273 / 200 ms | 3,038 / 1,147 / 156 ms | 4,890 / 1,729 / 1,032 ms |
| One directory: Git / nv | 144 / 100 ms | 111 / 73 ms | 117 / 12.5 ms |
| `status`: Git / jj / nv | 64 / 52 / 66 ms | 39 / 53 / 44 ms | 179 / – / 229 ms |
| Record an edit: Git / jj / nv | 41 / 158 / 70 ms | 37 / 149 / 49 ms | 113 / – / 236 ms |
| Record an edit the writer reported: nv | 6.9 ms | 7.1 ms | 1.9 ms |

Four more, cloned to see what would break (`first / again` is a whole
checkout the first time the store is asked for that tree, and after):

| | Commits | Files | Git ids reproduced | Import | Store / Git packs | Checkout: first / again / Git |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| vuejs/core | 7,303 | 704 | all | 2.8 s | 34 / 53 MB | 73 / 12 / 76 ms |
| astral-sh/ruff | 18,268 | 11,338 | all | 18.6 s | 189 / 247 MB | 983 / 210 / 838 ms |
| git/git | 83,079 | 4,876 | all | 52.9 s | 316 / 323 MB | 439 / 101 / 360 ms |
| golang/go | 68,874 | 16,366 | all | 50.7 s | 482 / 482 MB | 1,509 / 244 / 1,162 ms |

git/git did break it: 98 of its commits came back with another id. They are
from Git's first weeks, April 2005, when trees recorded files as mode
`100664`. `git log --raw` and `git ls-tree` both print that as `100644`, and
the import believed them. It now reads the tree objects themselves whenever
a tree's id does not come out right. Octopus merges (37), several roots (7),
a submodule, symlinks and signed commits (16,767 in ruff) all went through.

Where the files of a checkout differ from Git's, it is `.gitattributes`: 13
files in ruff and 3 in git are marked `eol=crlf`, and Git writes them with
CRLF where nv writes the bytes it stores. Every one of them equals its blob.

What this says:

- **Git ids hold at every size tried**: 271,812 commits across ten
  repositories, none different (see below for the one bug that took).
- **Checking out everything is one clone of a tree the store keeps.** At
  100,000 files that is 1.7 s where `git worktree add` takes 4.9 s, and on
  playwright 37 ms against 371. A commit near one already checked out is
  that tree with the difference applied (3.1 s at 100,000 files for the
  commit before; 205 ms for 200 commits back on playwright). Only the
  store's very first tree is written file by file, and that is the one case
  slower than Git: 6.1 s against 4.9. The oxc and lean4 columns predate
  this and are the old file-by-file figures.
- **Looking over the whole tree was not faster than Git** when these tables
  were made: `status` and an unreported snapshot asked about every file on
  one thread, and at 100,000 files Git was ahead, 179 ms to 229. It is now
  done on several (see ["Looking over the tree"](#looking-over-the-tree): 40 ms against Git's 58 on
  oxc); the 100,000-file figure has not been taken again.
- **What does not grow with the repository is where it wins**: a workspace
  of one directory (9x at 100,000 files), a fork (5x), a snapshot of
  reported writes, and pushing when others are pushing.
- **A snapshot of reported writes costs the same at any size**: 1.9 ms in a
  workspace of 100,000 files, where `git commit` takes 113 ms. The
  workspace's index is a sorted file searched in place plus a log of what
  changed since, so recording one file appends one record (`src/index.rs`).
  The two larger real repositories were measured before that change, when
  the index was rewritten whole.

Limits that are arithmetic rather than measurement, from Cloudflare's
published numbers: a push that changes one path writes five rows (the ref,
the history and its index, the commit, the path), which is about $5 per
million pushes at $1 per million rows; a Durable Object holds 10 GB, room
for something like twenty million commits at half a kilobyte each; and one
object is expected to serve about a thousand requests a second, which is the
ceiling for one repository whatever the number of writers.

## Over a network

How many times a command goes to the server does not grow with the
commits or the files it carries. `NV_TRACE_HTTP=1` prints each request,
which is how these were counted:

| Command | Requests |
| --- | --- |
| `nv sync`, nothing new, or bringing contents that fit in the answer | 1 (`since`) |
| `nv sync` that brings more than fits | 2 (`since`, then the rest at once), and 1 more for each large file |
| `nv push` of any number of commits | 1, and 1 more for what of the others' contents did not fit in its answer |
| `nv clone` | 2 |
| The first sync of a workspace that has to ask where it stands | 4 (`refs`, `locate`, `log`, `since`) |
| The first push to a ref that does not exist yet | 2 |

The answer to `since`, and to a push the server put on a newer tip, carries
the contents the commits in it name, up to 1 MiB as the server keeps them
(`inline` in the protocol): the last version of each path first, then the
versions between, which a workspace beside Git wants for Git's id of each
commit. A large file (1 MiB and over) is never among them. A workspace with
a view names the directories it sees (`under`, up to 64 of them), and is
handed the contents there and nothing else: a view catches up in one
request too, and is not sent what is outside it. Before, it asked for
none and then for each in a second request (seventeenth round: 35 ms of a
127 ms sync on the local server). A view of more than 64 directories asks
as before. Nor does a push from a view fetch what is outside it to say Git's
id of the tip: where the store cannot give it, nv's id is said. A fetch does
not either; `nv git` there, which names commits only by Git's ids, fetches
what the ids of the workspace's commit and of the ref's tip need, once
(thirty-third round). The client keeps
only a content that a commit of the answer names, under the id it hashes
to (`tests/lying_server.rs`).

Each request is made on a new connection: a round trip to open it, and
over https one more for TLS, before the round trip of the request. Each
`nv` command is a process of its own, so nothing could be kept between
commands; within one, a second request pays for its connection again.

Measured on a 4-core Linux VM against the local server (`pnpm dev`),
directly and through a proxy that adds 50 ms to every round trip and to
opening a connection (no TLS), release builds, a ref of 200 files in 20
directories. The first three rows and the last are the median of 5, before
contents came with the answer (2e6980a); the two rows of before and after
are the median of 15, the old and the new binary one after the other:

| | direct | 50 ms round trip |
| --- | ---: | ---: |
| `nv sync`, nothing new | 36 ms | 146 ms |
| `nv push`, one commit | 53 ms | 157 ms |
| `nv clone` | 397 ms | 491 ms |
| `nv sync`, one commit and its content: two requests (before) | 73 ms | 283 ms |
| the same, one request | 48 ms | 152 ms |
| `nv push`, put on a newer tip with one content of another's: two requests (before) | 89 ms | 296 ms |
| the same, one request | 57 ms | 163 ms |

A push that lands as it was takes what it took (54 ms before, 46 to 49
after, direct, median of 15): with nothing of the others' to hand over,
the server asks the bucket nothing more.

A request with nothing to do takes 25 to 35 ms on the local server, and
now and then 160 to 170 ms. In the dogfooding round, with three agents
building Rust on the same four cores, pushes and syncs took 0.3 to 2 s
there; the same commands on a quiet machine take what the table says.

## Tuning on Linux

Measured on oxc (17,002 files, 22,530 commits) on a
4-core Linux VM (ext4, Git 2.43), each row the old binary and the new one
back to back, medians of 20 runs, with Git beside them in the same session:

| | before | after | Git |
| --- | ---: | ---: | ---: |
| `nv status` (beside Git) / `git status` | 36.3 ms | 34.9 ms | 52.1 ms |
| `nv git status` (no Git beside it; older than mizchi/newvcs#13) | 48.5 ms | 39.9 ms | 52.1 ms |
| `nv git diff --stat` | 29.2 ms | 19.7 ms | 14.2 ms |
| `nv git commit -qam` | 36.4 ms | 22.2 ms | 36.9 ms |
| `nv git switch` there and back, 52 files | 101.3 ms | 89.6 ms | 81.6 ms |
| `nv git log -20 --oneline` | 7.7 ms | 3.1 ms | 2.5 ms |
| `nv snapshot --recorded` | 10.4 ms | 4.0 ms | |
| `nv snapshot --tracked` | 29.1 ms | 18.9 ms | |
| `nv mark` / `nv since` with `--recorded` | 11.3 / 9.9 ms | 4.8 / 4.7 ms | |
| `nv commit` beside Git, `--recorded` | 81.1 ms | 78.8 ms | 36.9 ms (`commit -qam`) |
| `nv commit` beside Git, `--tracked` | 144.9 ms | 105.9 ms | |
| `nv commit` beside Git, walking | 172.9 ms | 130.0 ms | |
| first `nv status` after `nv fork` | 121 ms, 17,002 files read | 63 ms, none read | |

What changed, found with callgrind: opening the store read every commit's
root into a hash map, which was 90% of a `rev-parse`; roots are now in a
sorted, mapped `roots.idx` as Git ids are in `git.idx`. Maps keyed by ids
hash the id's first eight bytes, where SipHash cost more than the lookups.
Listing the index merged its parts through a map of every path, and comparing
a file with it allocated its path; both are gone. A commit looked for a
sync's markers with a look of its own, so `--tracked` and walking looked at
the tree twice; it now looks in what it recorded. A copy made where there is
no clone kept nothing of when files were written, and every file was read
again after a fork. Publishing beside Git is still twice `git commit`: Git's
index (2 MB for oxc) is written twice, by `git add` and by Git's commit,
where `git commit -a` writes it once.

What the rounds agree on, measured three times by different hands on a
machine busy with the other reviewers: recording is about three times
quicker than Git's quickest commit; going back is five to six times
quicker; eight writers to one branch are nine to thirteen times quicker;
publishing a commit beside Git was two to three times slower than
`git commit` (it is three to four times now: see ["Not done"](limitations.md)).

What nv does that Git does not, or only with a script around it: going
back in one command that saves the state left behind first; snapshots
that never reach history; recording that costs what was written, not the
tree; a server that puts non-overlapping pushes on the tip itself; a
workspace of one directory with nothing else on disk; forks that carry
build output; a directory of another repository standing in this one as
an ordinary directory, by its id.

## Status on a tree that is wide at its top

The twenty-fifth round's reviewer found `nv status` 1.5 times slower than
`git status` beside Git, on 20,000 files of five lines in 200 directories
at the top and nothing below them. The top level was listed on one
thread, and only the directories below it on several: here there were
none, so the whole walk was one thread's. The first level is now walked
as the second is. On a 4-core Linux VM (ext4), Git 2.43, medians of 40
runs (`hyperfine -N`), each run looking at the same 20,000 files:

| | before | now | Git |
| --- | ---: | ---: | ---: |
| `nv status .`, 200 directories of 100 files | 34.9 ms | 10.9 ms | 21.8 ms |
| `nv status .`, 400 directories three levels down | 12.5 ms | 13.8 ms | 25.8 ms |

The second line, a tree whose files are two levels further down, is the
same within its spread (fastest runs 10.5 and 10.3 ms).

## Status on a generated tree

Measured on a generated tree of 17,000 files of 30 lines in 850
directories, on a 4-core Xeon VM (2.1 GHz, tmpfs, Git 2.43), the old binary
and the new one in the same `hyperfine` run, medians of 40 runs, Git beside
them in the same run (two runs each; both numbers given where they
differ). Outputs compared byte for byte between the two binaries. The oxc
figures above and in `AGENTS.md` are older than this change.

| | before | after | Git |
| --- | ---: | ---: | ---: |
| `nv git status` (no Git beside it) / `git status` | 30.3–30.8 ms | 15.6–20.4 ms | 21.5–22.4 ms |
| `nv status` | 27.7 ms | 15.8–18.3 ms | |
| `nv snapshot` (walking) | 28.0 ms | 17.9 ms | |
| `nv snapshot --tracked` | 11.5 ms | 10.0 ms | |
| `nv git diff --stat` | 15.4–16.9 ms | 13.3–13.5 ms | 11.0–13.0 ms |

Instructions (callgrind) for `nv git status`: 74 million before, 45 million
after; Git's are 37 million. What changed: the list of what to compare
borrows the index's paths instead of copying each one, and the tree walk
compares a file with its record as it comes to it, on the thread that
found it, where it used to list every file for a second pass. The look
for files Git does not track runs beside the look at tracked ones, and
finds a tracked path by a binary search in a sorted list rather than in a
set of every path hashed. A directory is listed with `readdir` into one
buffer, not as an `OsString` per name. A note of which index records were
seen is a list of their numbers, not a map. `nv snapshot --recorded` did
not move (2.4 ms).

## Status with a `.gitignore` in every directory

A tree where every directory has its own rules (mizchi/newvcs#55): 17,000
files of 30 lines in 850 directories, each directory with a 61-line
`.gitignore`, and an ignored `x.log` in one directory of ten; on the same
4-core VM (tmpfs, Git 2.43). The old binary and the new one alternate, run
by run, 30 runs each; medians. oxc is the shallow clone above (17,640
files) as nv's own workspace. Outputs, with untracked and ignored files
added, are byte for byte the same from both binaries.

| | before | after | Git |
| --- | ---: | ---: | ---: |
| `nv git status` (no Git beside it), rules everywhere | 22.0 ms | 17.2 ms | 21.9 ms |
| `nv status`, rules everywhere | 15.7 ms | 16.2 ms | |
| `nv status`, rules everywhere, no `x.log` | 18.7 ms | 17.0 ms | |
| `nv git status`, oxc | 22.7 ms | 21.6 ms | 37.5 ms |
| `nv status`, oxc | 20.1 ms | 18.8 ms | |

nv was not slower than Git here before this change (G5 was measured on a
busier machine), but it parsed every rule file it walked past, wanted or
not: 47 million of the 111 million instructions (callgrind) of
`nv git status`, against Git's 44 million in all. A directory's rules are
now parsed the first time a name below it has to be matched, which on a
clean tree is never: 63 million instructions. With an untracked file in
every directory every file is parsed, and nothing is saved.

Fewer instructions first came out slower (24.4 ms against 16.5), with
1,100 voluntary context switches in place of 88. The walk's threads freed
what the main thread had allocated for each directory (the list of what
to compare, the rules in force), and frees across threads contend in
malloc; parsing the rules had hidden that by spacing them out
(`MALLOC_ARENA_MAX=1` made it worse, which is how it was found). Each
thread now hands back what it is done with, and the main thread frees it
after the walk: 416 switches. Directories are handed out by an atomic
counter over a list rather than taken from a shared vector under a lock.

## Publishing beside Git on a generated tree

The same generated tree (17,000 files, 850 directories, a 1.4 MB index) as
a Git repository adopted by nv, on the same VM; three files edited and
reported before each run, medians of 30 runs, the old binary and the new
one in the same `hyperfine` run, Git's own commit in a twin repository.
Git's configuration has `git-lfs` installed system-wide (a `filter.lfs`
section), as many machines do; "no filter" is with
`GIT_CONFIG_NOSYSTEM=1`. Commit signing is off, as signing alone took
66 ms of each commit in the session's own configuration.

| | before | after | Git (`commit -qam`) |
| --- | ---: | ---: | ---: |
| `nv commit --recorded` | 80.5–91.6 ms | 55.5–58.9 ms | 25.6–27.1 ms |
| `nv commit --recorded`, no filter | 69.8 ms | 55.1 ms | 23.7 ms |
| `nv commit --tracked` | 93.9 ms | 66.7 ms | |

Two things went. Where nothing of the user's is staged, the paths Git's
index has are staged by Git's commit itself (`commit --include`), and only
a file new to Git goes through `git add` first: Git's index is written once
where it was written twice. And taking Git's commit in asked Git, wherever
any filter was configured, which files differ from its index and which are
staged, with a stat of every tracked file (12.7 ms here): it now asks only
about the paths Git's commit has other than as nv recorded them, and after
a publishing there are none. What is left, from Git's trace: Git's commit
21 ms, `diff --cached` and `ls-files` 3 ms each, reading the new commit
back 3 ms, and nv's own 25 ms, most of it two processes started (nv for the
commit's step, and Git) rather than work.

The seventeenth round made the commit hold Git's index lock while it runs,
read which paths Git is told to leave alone from the `ls-files` it ran
already, and made following a move of Git's look at the paths the move
changed. Measured on a tree of the same size (17,000 files in 100
directories, no filter), the binary before and after alternating, medians
of 15 runs in each of four rounds: following one raw `git commit`
(`nv reconcile`) 12.3 ms before and 12.2 after, and `nv commit --recorded`
of one path 60 ms before and 58 after. Neither moved.

Then what was left of the gap (mizchi/newvcs#56). Of 47 ms, Git's commit
was 20–25; two Git commands before it asked what Git's index has (`diff
--cached`, whether anything is staged; `ls-files`, whether each path is
known and set aside), 4–5 ms each; reading the commit back started `log`
and `cat-file` (5–6 ms); and the commit's step found Git's commit ended
2.5 ms late on average, looking for its end every 5 ms. Git's index is now
read by nv with gitoxide's `gix-index`, at the boundary with Git, where
AGENTS.md allows it (no crate added: `gix-merge` built it already; the
stripped binary 7.03 MB before, 7.21 MB after), 1.3–1.7 ms a read: nothing is staged where the index's record of its own
trees is whole and is the tree of HEAD, which is what `git diff --cached`
would find (a file added with `add -N` is in neither); where that record is
not whole (anything staged since, a split or sparse index), Git is asked as
before. A loose object is read from its file, inflated and hashed to its
id; `cat-file` is started at the first one that is not. And the end of a
process nv started is waited for, with a thread to stop it at its time
limit. Same tree and VM, old and new binary in one `hyperfine` run, 30 runs
each, medians; oxc as a Git repository of its 17,640 files (one commit),
three files edited and reported:

| | before | after | Git (`commit -qam`) |
| --- | ---: | ---: | ---: |
| `nv commit --recorded`, generated tree | 55.2–55.5 ms | 46.3–46.4 ms | 26.2–27.6 ms |
| `nv commit --tracked`, generated tree | 63.2 ms | 51.4 ms | 25.3 ms |
| `nv commit --recorded`, oxc | 53.6 ms | 43.2 ms | 28.9 ms |
| following one raw `git commit` (`nv reconcile`), oxc | 10.8 ms | 7.0 ms | |

The Git commands left are the commit and the `log` that reads it back. Not
taken: building the commit's changes from Git's trees without `log`, as the
order of a commit's changes is part of its nv id and has to be the one an
import gives; and starting nv again for the commit's step, which is what
lets a commit made by a killed command be taken in whole (see
[Safety](safety.md)).

The twenty-ninth round changed what the commit's step does around Git's
commit, not how many Git commands it starts where nothing of the user's is
staged. The step, in order: it notes what it is about to do
(`.nv/git-publishing`, now with the name of nv's own index), keeps a second
name for that index (a hard link, so that it can tell afterwards whether
Git wrote a new one), and runs `git commit` without `-q`, its output read
by two threads, so that the line Git prints last (`[branch id] subject`)
says which commit is Git's; the commit is taken from the `log` it read
already, and `rev-parse` is asked only where the id is not in it. Then it
notes what was published, and where Git wrote nv's index (`--include`,
`--only`), that index, hooks' staging and all, is renamed over Git's;
otherwise Git's index is brought up to the commit as before. With
`--only` (the user has something staged), one `diff-tree` asks what the
commit changed besides nv's paths, and only where there is something does
a `diff-index` and a `reset` follow. Killed at any of these points, the
next nv command finds the note and finishes from it.

Same generated tree (17,000 files, 850 directories, no filter), three
files edited (and, for `--recorded`, reported) before each run, the binary
before and after in one `hyperfine` run, 30 runs each, medians of wall
time, three runs of the whole; this VM was slower that day than in the
table above, so only numbers from one run compare:

| | before | after | Git (`commit -qam`) |
| --- | ---: | ---: | ---: |
| `nv commit --recorded` | 60.1 / 58.1 / 51.3 ms | 57.7 / 56.2 / 52.2 ms | 30.0 / 28.3 / 28.0 ms |
| `nv commit --tracked` | 61.5 / 65.7 / 62.9 ms | 62.3 / 63.6 / 63.2 ms | |

A fourth run, the binary built again from the commit, on a busier VM:
66.8 against 62.9 ms (`--recorded`), 80.5 against 80.8 (`--tracked`), Git
31.3. Nothing moved beyond the noise: the summary Git now prints is a diff
of the three paths the commit changed, and the link and two stats are
microseconds.
The thirtieth round's reviewer measured, on a 4-core VM under load
(20,000 files in 1,000 directories, adopted), `nv status` level with `git
status` rather than ahead of it, and `nv commit --tracked` 7–15% further
behind `git commit -qam` than the table above says. The round's changes to
the commit beside Git (what Git says goes to files read as they grow, not
to pipes; nv's index is checked against the repository's objects, from the
index's own tree record, before it becomes Git's) were measured against
the binary before them on the same kind of tree: the same 4-core Xeon VM
(2.1 GHz, ext4, Git 2.43), other agents' builds and tests running beside
it (load average 2.0 to 3.2), each binary on a tree of its own and the two
interleaved, three files edited before each run, medians of 30 to 40 runs
in four rounds, the last with the binaries' trees swapped:

| | before | after | Git |
| --- | ---: | ---: | ---: |
| `nv status` / `git status` (twin) | 44.2 / 27.7 / 24.4 / 24.6 ms | 41.9 / 29.2 / 23.8 / 25.1 ms | 45.8 / 39.2 / 36.9 / 35.8 ms |
| `nv commit --recorded` / `git add` and `git commit -qm` | 83.5 / 62.6 / 61.2 / 65.8 ms | 82.5 / 68.8 / 65.6 / 64.7 ms | 75.2 / 61.8 / 56.3 / 59.0 ms |
| `nv commit --tracked` / `git commit -qam` | 101.6 / 85.5 / 79.2 / 85.7 ms | 102.8 / 84.3 / 81.3 / 82.5 ms | 54.8 / 43.6 / 39.2 / 38.9 ms |

The differences follow the tree more than the binary (the round with the
trees swapped turns them over): `--recorded` is 3.5% slower on average
over the four rounds, inside the noise between them, and `--tracked` did
not move. In a commit with no hook that staged anything, the check of
nv's index reads two files and starts no process. Under this load `nv
status` is ahead of `git status` (by 9 to 37%), as the table above has it
idle; the reviewer's level figure was taken under more load. The idle
figures above are kept; they were measured idle, on the trees they name.
`--tracked` was 1.9 to 2.2 times `git commit -qam` here, as above.

## `nv git` against Git on the same commands

The commands of mizchi/newvcs#57, on 5,000 files in 250 directories and 43
commits (a branch `other` that changes 2,000 of them), in a Git repository
and in an nv workspace with no Git beside it, on tmpfs on the 4-core Linux
VM; the binary before (the state after mizchi/newvcs#56) and after, and
Git, interleaved, 31 runs each, medians of wall time and of the CPU time
(user and system) the process used. `ls-tree -r` also on 19,600 files in
1,400 directories. Before each `switch` and `reset`, the setup's last step
is a `status`: a command does not trust the times of the files it wrote in
its last 20 ms (`RACY_NANOS`) and the next look reads them, which Git does
only for a file written in the tick its index is, so without it a run
measured how much of the setup's own writing fell in that window.

| | before | after | Git |
| --- | ---: | ---: | ---: |
| `ls-tree -r HEAD`, 5,000 files | 6.9 ms (CPU 6.5) | 5.5 ms (5.3) | 4.3 ms (3.7) |
| `ls-tree -r HEAD`, 19,600 files | 16.0 ms | 10.3 ms | 8.7 ms |
| `show --stat HEAD` | 3.2 ms (3.0) | 3.2 ms (3.0) | 2.7 ms (2.3) |
| `switch other`, 2,000 files written | 52.6 ms (57.1) | 44.6 ms (45.1) | 39.2 ms (42.1) |
| `reset --hard other`, 2,000 files written | 46.8 ms (50.0) | 41.6 ms (46.5) | 29.5 ms (28.0) |

`ls-tree -r` printed each line as the walk reached it from directories it
had already read: they were kept in the store's cache only to be freed at
the end, a tenth of the command. And Git's id of each entry is looked up in
a sorted table of 52-byte pairs: the search starts where the key's first
eight bytes put it (both ids are hashes, spread evenly), and compares those
eight bytes as a number before it calls anything to compare the rest. That
took the lookups from 575 instructions each to 150, and the command from
79.7 to 76.4 million instructions on 19,600 files; on time it was more
than that, from touching fewer pages of the table. Output is the same,
byte for byte, as the binary before and as Git, with and without `-r`,
`--name-only`, a path and `<rev>:<path>`.

`switch` and `reset --hard` looked at each file they wrote six times; now
three, and the system calls of a switch that writes 2,000 files went from
34,422 to 28,423 (Git: 18,095), the stats among them from 18,052 to 12,053. Gone: a look for a free name for the file
being made, in a directory of the thread's own that is now emptied when it
is made; the look for an untracked file at a path the commit already
tracks, which comes after asking the tree; and a look at the path before
the rename that puts the file there, as a rename takes the place of a link
without following it, and only a rename that meets a directory has it
cleared first. What is left per file is what Git does not do: the copy
kept in the store is read and hashed before it is cloned (a copy cloned
without being read is checked some other way, AGENTS.md), the file is made
under another name and renamed into place (killed, a file is what it was or
what it was to be), it is looked at once more after the rename for the
index (a rename changes when a file last changed), and the check before any
file is written that no untracked file stands under a directory to be
replaced. `show --stat` was not changed: the difference is starting the
process and opening the store.

Opening the store reads the records appended since each of its sorted
tables was written: up to 1,024 of `roots.map` and of `git.map`, 512
objects. A store that recorded that many rewrites the table on closing, so
the reading is bounded; reading none would mean rewriting a table on every
append.

Measured again on 2026-12-24, on the same kind of VM (4 cores, tmpfs, Git
2.43), 15 to 41 runs interleaved, medians:

| | before | after | Git |
| --- | ---: | ---: | ---: |
| `ls-tree -r HEAD`, 17,850 files in 850 directories | 21.8 ms | 15.6 ms | 11.9 ms |
| `status` of the same, a `.gitignore` in every directory | 18.6 ms | 18.1 ms | 25.5 ms |
| `commit --recorded` of one path beside Git | 50.8 ms | 51.7 ms | 26.6 ms |
| `switch other`, 2,000 files written of 5,000 | 101 ms | 102 ms | 37 ms |
| `reset --hard other`, 2,000 files written of 5,000 | 90 ms | 89 ms | 34 ms |

`ls-tree -r` had lost what is told above: each name of each tree read is
asked whether it is `.gitmodules` or `.gitattributes`, and was folded as
Unicode folds it to be asked. A name of ASCII letters is now asked as it is
(a test holds the answer to the folded one's), and a tree is read without a
second copy of each name.

`switch` and `reset --hard` are 2.6 to 2.8 times Git's where they write
2,000 files, not the 1.1 to 1.4 of the first table, which is older than the
rounds told below ("Going back over many files"). They put each file in place as a
restore does: its directory opened one name at a time, the file exchanged
with what is at the path, what came out read and compared with what was
looked at, and what was put there read back. That is some 40 system calls a
file, and it is what keeps an edit saved while the command runs. Where
nothing is written they cost what `status` does.

## A log that only repeats itself

`.nv/index.log` has what changed in the index since it was last written whole.
It was merged into the index once it named a quarter as many paths, and only
then: the same paths set again and again made it longer without end, and
every command reads it whole. After 60 switches to and fro between two
commits 2,000 files apart it was 44 MB beside an index of 1.6 MB, and a switch
took 750 to 1,000 ms; 130 to 180 ms with the log short, on the tree of 17,850 files.
It is now written again, the last record of each path, once it is longer than
16 KiB and than twice what those records come to. One file edited, recorded
and snapshotted 3,000 times in a workspace of 300, on the same VM (both binaries running at
once), medians of the last 100:

| after | log before | log now | `snapshot --recorded` before | now |
| ---: | ---: | ---: | ---: | ---: |
| 600 edits | 46 KB | 13 KB | 4.0 ms | 3.8 ms |
| 3,000 edits | 231 KB | 0 to 16 KB | 5.0 ms | 4.2 ms |

## Going back over many files

A restore makes every file it wrote durable before it lets go of the note
that says it is under way, so that a machine that goes down mid-way leaves a
restore to finish, never files the workspace takes for a state they are not
(see [Safety](safety.md)). Git syncs its packs (`core.fsync`; loose objects
only where it is configured to) but not the files a checkout writes. On the
4-core Linux VM above (ext4), 2,000 files in 40 directories, each changed,
medians of six runs interleaved (sixteenth round):

| | nv | Git |
| --- | ---: | ---: |
| `nv restore <dir> base` / `git checkout HEAD~1 -- .` | 759 ms | 150 ms |

Half of nv's time in system calls is the 2,049 `fdatasync`s (eight threads
issue them), and most of the rest is opening each file five times. Going
back over a few files, which is what a writer does, costs its ten syncs
and one for each file: the cost row in `AGENTS.md` (5–6 ms on oxc) is from
before the syncs, which add about 15 ms on this VM (see
[Safety](safety.md)), and has not been measured again. A `syncfs` of the whole file system in
place of a sync for each file would cost what other processes have left
unwritten, not what the restore wrote, and is not used.

Since the fifty-ninth round a restore and a sync hold each file they are
about to write over open from before they look at it to after they have
put the new one in its place, so that a write made in between is kept
rather than lost (see [Limitations](limitations.md)): one more open and
`fstat` for each file written. On the same VM, the same 2,000 files
restored to `base` (each run makes them afresh, so the files are in the
page cache and the syncs are the cost), medians of eight runs interleaved
with the binary from before the change: 196.5 ms before, 193.5 ms after.
The extra open is within the noise.

Since the sixtieth round they put each file in place by exchanging it
with what is at the path (`renameat2` with `RENAME_EXCHANGE` on Linux),
look at what came out, and remove it, so that a file renamed over the path
in that window is kept too. On a 4-core Linux VM (ext4), 2,000 files of
20 lines in 40 directories, each edited and snapshotted and then restored
to `base`, medians of sixteen runs interleaved with the binary from before
the change: 396.9 ms before, 400.2 ms after. Removing what came out at
once, between one file's write and the next one's sync, cost 11% (411 ms
before, 458 ms after): each removal went into what the next sync waited
for. What comes out is removed once all the files are written, and a kill
before that leaves it under `.nv/writing`, which the next command clears.

Since the sixty-first round, while they exchange, they look at every
directory of every file they put in place for a link, not once per
directory: a directory made a link between two files was written through.
The same 2,000 files on the same VM, this time busy with four other
processes (load 7.7 on 4 cores), medians of sixteen runs interleaved with
the binary from before the change: 672.6 ms before, 634.3 ms after. The
extra `lstat`s are within the noise of a busy machine.

Since the sixty-fifth round, each file is put in place from its directory
opened one name at a time from the workspace's top (`openat` with
`O_NOFOLLOW`), never through a path a link could stand in: a link made
where a directory was, between the look and the write, was written through.
2,000 files in 20 directories, each edited and restored to the first
commit five times, on the 4-core Linux VM (load 0.9), two runs of each
interleaved with the binary from before the change: 324 ms before and
334 ms after, the mean of ten restores each (3%).

Since the ninety-ninth round, each file put in place is read back and
looked at twice before it is vouched for, and dated by the file system's
own clock: an edit made just after nv put a file in place, its size kept
and its time put back, was taken for nv's. 5,000 files in 50
directories, restored to each of two states six times, on the 4-core
Linux VM (ext4), two runs of each interleaved with the binary from
before the change: medians of 1,018 and 1,028 ms before, 975 and 1,048
ms after, within the noise. A checkout of 1,000 of them under ten
directories took 19 to 21 ms with each (the first run of the old binary,
30 ms, aside).

## Taking in a checkpoint

`nv take` (`docs/agents.md`) on 20,001 files (200 directories of 100), one
file changed on the other side, the one condition `true`; a 4-core Linux VM
on tmpfs, the median of five in fresh forks (of three for `--try`):

| | |
| --- | --- |
| `nv fork` of the workspace, for comparison | 187 ms |
| `nv take` | 453 ms |
| `nv take --try` | 439 ms |
| `nv take` with nothing new there | 14 ms |
| `nv checkpoint` with the same condition | 146 ms |

It is one fork, one run of the conditions, and a look over the tree on each
side of them. What is worked out before the fork costs what differs between
the two, and how many states apart they are, and not the history.

The table is older than what was changed after the first review of it (the
conditions read from the recorded state, what is being taken in written down
before the files are). Both binaries on the same files later that day, medians
of seven taken in turns: 554 ms before the change and 529 after, 16 and 16
with nothing new there: within the noise, on a slower hour of the machine.

Since the second pass of that review the two are merged from the versions of
each file (`src/versions.rs`). Medians of seven, taken in turns with the
binary from before: 402 ms against 397, and 14 against 13 with nothing new
there. After 40 takings one with nothing new takes 16 ms, and after 1,000
snapshots more 27 ms: every state since the two last had a commit in common is
looked at. What is noted of those 40 is 212 KB on disk.

After the hundred and second round, which had it keep what is known of each state taken in and ask
the files what is left of it, the same way and on the same kind of machine: 510 ms with the binary
the round reviewed and 465 after, 15 and 15 with nothing new there. With forty takings behind it, 464
to 493 ms and 17 to 19; with forty takings and a thousand snapshots of the workspace, 499 to 524 ms
and 33 to 36: the log is read whole. The notes were then 212 KB.

After the third pass of that round, which has a taking ask of each change of this workspace's that
the other has no more why it went (`src/warrant.rs`), the medians of seven were 510 ms, and 507 with
the binary from before, 16 and 18 with nothing new there, on a slow hour of the machine; behind forty
takings 460 to 553 and 17 to 19, and behind those and a thousand snapshots 505 to 541 and 30 to 31.
One file of 5,000 lines with twenty takings in it and a thousand states since had been the slow case:
4.7 s with nothing new there, and 9.3 s for the other to take it. Lines are looked up by hash now,
and it is 190 to 219 ms and 428 to 447.

## Diffs as Git chooses them

`nv git show`, `diff`, `log -p` and `blame` used a Myers diff of nv's own for
files under 2,000 changed lines and gitoxide's (`imara-diff`, already built
for `gix-merge`: no crate added) above, each given only what lay between
what both files start and end with. They now take gitoxide's Myers diff and
Git's indentation heuristic for every file, given the whole of both, and
`blame` leaves out the common tail as Git does for a diff without context
(mizchi/newvcs#60). Measured on this repository's 336 commits (447 files)
on a 4-core Linux VM busy with other work, release builds, medians of 11,
before and after against the same files:

| | before | after | Git 2.43 |
| --- | --- | --- | --- |
| `blame src/gitcli.rs` (6,772 lines, 83 commits) | 70 ms | 71 ms | 75–97 ms |
| `log -p`, whole history | 590 ms | 527 ms | 911 ms |
| commits whose `show` is not Git's bytes | 91 of 336 | 0 | |
| files whose `blame` is not Git's bytes | 27 of 447 (302 lines) | 0 | |

The first version of the change made `blame` a third to a half slower
(99–103 ms to 129–151 ms in the same runs): it split each version into lines four times, and splitting was
44% of the instructions (callgrind). Splitting once with `memchr` and
handing the lines to the diff that leaves out the tail put it back.

## Status after snapshots, writing nothing to the store

Until the thirty-first round, the first `nv status` after a snapshot
appended the snapshot's trees and roots to the store, and every later one
read them back. A command that only looks now writes nothing there, and
works the trees out again each time. Measured beside Git on a generated
tree of 10,000 files in 200 directories, after 30 snapshots of one file
each, on a 4-core Linux VM busy with other work, release builds, means of
20 runs after one to warm up:

| | before | after |
| --- | --- | --- |
| `nv status` | 43.4 ms | 42.8 ms |
| `nv status --unrecorded` | 45.0 ms | 31.6 ms |

Working out 30 snapshots' trees is lost in the walk of 10,000 files. The
`--unrecorded` line was not looked into further.

## Status after the thirty-second round's beside-Git changes

A look beside Git now asks whether a path it found has a name no tree of
nv's may have (for each path that differs, not each file), reads
`.git/index.lock` to say whether one is there, and runs `git ls-files`
only where such a name was found. Measured beside Git on a generated
tree of 17,000 files of 30 lines in 850 directories, one file recorded
in a snapshot and one edited since, release builds of 1b44e46 and of the
change, outputs the same byte for byte. Instructions (callgrind, one
run each):

| | before | after |
| --- | ---: | ---: |
| `nv status` | 80.83 million | 80.85 million |
| `nv since . base` | 80.63 million | 80.59 million |

Wall times on the same 4-core Linux VM, busy with other builds, were
within their noise (`hyperfine`, 100 runs, medians: status 42.0 and 44.4
ms, since 45.2 and 48.3 ms, standard deviations of 10 to 16 ms); the
instruction counts are the number to go by.

## Status on a small tree

The thirty-second round's practicality evaluation (mizchi/newvcs#95) found
`nv status` behind `git status` on a tree of 129 files. Two things were
fixed:

- The walk started a thread for each directory of a level, up to eight,
  whatever the size of the tree, and starting them cost more than the
  walk. It now has one thread for each 500 files the index has (as Git's
  preload of its index has), and as many as before where the index is
  empty. A tree of 4,000 files or more on a 4-core machine is walked on
  as many threads as before.
- A workspace's first commit left its index as a log alone, and the next
  look added a record for each file: every open of the index read the
  log into a map, and a look opens it twice (once for the attributes the
  index has). An index with nothing but a log is now written whole when
  it is first saved, and a log is merged once it has a quarter as many
  entries as the index, and at least 16 (it was at least 256).

Measured on generated trees of files of 21 lines, one file edited,
Git's defaults (`GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM=1`),
release builds of 0c2e2c6 and of the change, the binaries and `git
status` run in turn 201 times after 10 to warm, medians of wall time on
a 4-core Linux VM:

| Files | nv before | nv after | `git status` |
| ---: | ---: | ---: | ---: |
| 129, a workspace made by the change | 2.79 ms | 2.35 ms | 2.30 ms |
| 400 | 2.99 ms | 2.63 ms | 2.50 ms |
| 1,200 | 3.33 ms | 3.26 ms | 3.47 ms |
| 3,000 | 3.99 ms | 3.89 ms | 5.15 ms |

(The rows of 400 files and more were measured with the thread change
alone.) `nv --version` takes 2.06 ms and `git --version` 2.02 ms on the
same machine: most of what is left is starting a process.

## Reading a Git pack in the Worker

Following Git's writes to Artifacts (`docs/artifacts.md`, step 5) needs
the Worker to read the packs Git sends, and a Worker has no Git to ask.
A pack's format is Git's and nothing more, so the reader is gitoxide's
decoding of pack data (`gix-pack` 0.78: its entries, zlib and both kinds
of delta, not its store), compiled to WebAssembly in `server/packreader/`.
The order objects are read in, and the sizes each is held to before it
is unpacked, are nv's. Its `streaming-input` reads a pack from a file and
does not build for wasm32, so the entries are walked one `entry()` after
another. There was no reader on the server to compare against; what it
gives is compared with `git cat-file --batch` instead, for packs Git made
with deltas against offsets and against ids (`server/test/packread.test.ts`).

Not taken: a reader in TypeScript. The Worker's `DecompressionStream`
does not say where a zlib stream ends, and a pack does not either, so it
would have needed an inflater and a delta of nv's own: a second
implementation of Git's format.

| | |
| --- | --- |
| `packreader.wasm` | 314,295 bytes (115,230 gzipped) |
| Clean build, wasm32, release | 9.5 s |
| Crates besides its own | 74 |

Packs Git made (`pack-objects --revs --delta-base-offset`) of this
repository's history, read in node 22's WebAssembly on a 4-core Linux VM
(`node server/test/packread-bench.ts <repository> <ranges>`), the memory
being what the reader's instance grew to:

| Range | Pack | Objects | Unpacked | Time | Memory |
| --- | ---: | ---: | ---: | ---: | ---: |
| the last commit | 0.3 MB | 31 | 1.4 MB | 21 ms | 3.0 MB |
| the last 10 | 1.4 MB | 340 | 16.7 MB | 105 ms | 17.6 MB |
| the last 40 | 4.7 MB | 3,573 | 254 MB, then refused | 1,170 ms | 38.0 MB |

Objects come out one at a time, so memory follows the pack and the
objects deltas still stand on, not what it unpacks to. The last row is
refused at the 256 MiB a pack may unpack to (`PACK_LIMITS`,
`server/src/packread.ts`). Natively, the same reader reads the whole
history (4,949 objects, 318 MB) in 817 ms, where `git index-pack
--threads=1` takes 1,087 ms.

Not measured yet: what the module adds to the Worker's bundle and to
`workerd`'s memory. The Worker does not import it until following takes
packs in.
