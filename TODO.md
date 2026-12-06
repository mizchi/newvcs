# TODO

## From dogfooding

Three agents did real work on this repository with nv as their only version control (two on
workspaces of a local server's ref, one beside Git); what they found and what was fixed is in
`docs/review-history.md` under "Dogfooding". Not fixed yet:

- [ ] Beside Git, a sync that clashed leaves Git on the commit the clash came from, emptied of
  the files it held out, and the file as an unstaged change (` M`, not `UU`): `git commit -am`
  and `nv push` then put the empty commit on the ref. Settling with `nv commit` with no message
  folds it in; plain Git does not know to.
- [ ] `nv git status` in a workspace with no Git beside it says "Not currently on any branch."
  and then "Your branch is up to date with 'main'"; `nv git branch` prints nothing and `nv git
  rev-parse --abbrev-ref HEAD` prints `HEAD`.
- [ ] After a sync that clashed over uncommitted edits, `nv pending` says nothing is committed
  and then that the settled files "go into the last commit above"; the sync says to `nv commit`,
  which then asks for a message. Both should say that a message is needed.
- [ ] A file that quotes the markers a sync writes (`<<<<<<< yours`, `>>>>>>> theirs`) as an
  example is refused by `nv commit` (mizchi/newvcs#28: refused whatever became of
  `.nv/conflicts`), with words that say a sync left them when none did; `nv git commit` refuses
  it with Git's `fatal:` and 128 where Git commits it. `conflict-marker-size` in
  `.gitattributes` is the way out, and the refusal names it.
- [ ] Reading history in `nv git`: `log -p`, `log --stat`, `log -S`, `log -- <path>` and `blame`
  are refused (`docs/git.md`); finding where a line came from took a loop of `nv git show`.
- [ ] A sync that brings contents, and a push the server put on a newer tip, make a second
  request for the contents: the answer to the first could carry small ones (`docs/performance.md`,
  "Over a network": 294 ms where one request takes 146 at a 50 ms round trip). And the second
  request of a command opens a connection again (`docs/limitations.md`).
- [ ] On Linux a command given `--recorded` waits about 25 ms for a running watcher (its quiet
  wait), where inotify keeps events in order and may not need it.
- [ ] Settling a clash with `nv commit` and no message left out a rename staged with it, and the
  commit named the renamed file in the allowlist it settled while its tree had the old name.
- [ ] Smaller: `nv log` prints times as milliseconds since 1970; `nv push` with nothing to push
  says what it sent (nothing) but not that there was nothing; `nv commit --recorded` prints a
  time that leaves out the wait for the watcher; `nv fetch` and `nv remote` print nothing; the
  help's "`~N` (N recorded states ago)" reads as counting restores and syncs, which it does not.
- [ ] `docs/getting-started.md` starts from a Git repository; `nv git init` starts a workspace
  with no Git, and the page does not say so (an agent concluded there was no way to).

## From the thirteenth round

Found by the thirteenth round of independent review and not fixed yet (the rest is fixed and
listed in `docs/review-history.md` under "The thirteenth round"). The reproductions are scripts against the
binary; each item gets a failing test or Git case before its fix.

### Differs from Git (`nv git`)

- [ ] `git config set <key> <value>`, which a later Git than 2.43 names in its hints: nv speaks
  only `git config <key> <value>`, so a user of that Git who follows the hint is refused.
- [ ] `add` of a file the index has, under a directory ignored since: Git 2.43 stages it and
  then exits 1, naming the directory as ignored; nv stages it and exits 0. Not copied until it is
  seen on a newer Git too (the CI's): it reads as something Git may stop doing.
- [ ] Speed, on 5,000 files and 43 commits, after the store kept its zstd contexts (`docs/review-history.md`,
  "An object is read and written without making a zstd context for it"): `ls-tree -r` is 1.8 to
  2 times Git's (after a line stopped costing five allocations: what is left is reading the
  directories, each hashed and each name checked and put in a map), `reset --hard`
  twice where it writes 2,000 files (after it stopped walking the tree five times; ahead of Git
  where it writes none), `switch` 1.3 times, `show --stat` 1.4 times; a diff of two revisions and
  `fsck` are ahead of Git.

- [ ] On a file system that folds case (seen on macOS in CI, case 69 as first written): a
  directory holding a file `.GIT` is passed over by `git add .` and not listed by `status`, as a
  repository of its own; nv lists it and refuses to add it ("invalid path"). And `git add
  .GITMODULES` of a link `.gitmodules` exits 0 there. Not looked into further: no such file
  system was at hand.

### Merge drivers

- [ ] Where Git defines a driver or an attribute that nv still does not read: the system's files
  of a Git built with a prefix other than `/usr`; and `text` and
  `eol` from the user's attributes file in a workspace with no Git beside it (a checkout there
  is a clone of a tree written by the tree's rules; beside Git both files are read).
- [ ] `merge_cst.py`: a unit one side moved to another section and the other changed (8 of 1,600
  random merges).

### From the second pass

- [ ] Seen once, not made again: `rev-parse origin/main` answered "blob is not in the store" after
  three pushes at once. Looked for again with `tools/many-writers.py` asking every workspace
  `rev-parse origin/main`, `log HEAD` and `log origin/main` after every step (8 runs of 150 to 200
  steps, three writers, a quarter of the commits, pushes and syncs killed, half of them with Git
  beside): not seen.

### From the third pass

- [ ] `merge_cst.py` can run a comment into the statement before it (`print(x)# comment`): the
  read-back takes it, as the comment is still a unit of its own (1 of 2,800 random merges).
- [ ] Seen in a random tester, not made again: `git log HEAD` answered "blob is not in the store"
  right after a `git pull --rebase` that went through, in a workspace with no fork; and after a
  pull that finished a killed one, `origin/main` stayed on an older tip (5 times in 4 runs).
- [ ] Several pushes at once, each within the union bound, to different repositories, hold an
  unrelated repository's reads for 2–2.7 s on the local runtime (5 at once).

### From the fourth pass

- [ ] Seen once in a run of every test at once, as one user, and not again in 15 runs of that
  suite and 150 of the test under load: `nv commit` beside Git ended without success after
  saying only that it had taken in Git's commits, with no error
  (`a_file_rewritten_in_the_second_gits_index_recorded_it_is_committed`). Every way out of that
  command that is not a signal says why; the tests now say how a command that failed ended.
- [ ] Seen once, not made again (seed 316): `.nv/settling` named files as held out of the commit
  that already were as HEAD has them, and nothing could complete or undo the stop.
- [ ] `merge -m ''` of a branch that is only ahead is refused (Git moves the files and the index
  and not the branch, exit 0: looked at again, and left refused).

## From the twelfth round

Found by the twelfth round of independent review and not fixed yet (the rest of what it found is
fixed, and listed in `docs/review-history.md` under "The twelfth round"). The reviewers' reproductions were
scripts against the binary; each item gets a failing test or Git case before its fix.

### Slower than Git

- [ ] A history with one commit of 20,000 files: a full `nv git log` takes 3.6–3.8 ms against
  Git's 2.3–2.4, which is what starting nv takes over starting Git. `ls-tree -r HEAD` twice
  Git's (20–22 ms against 11 on 20,000 files in 1,400 directories).
- [ ] On a generated tree of 20,000 files under other load, `nv git status` took 1.3–1.75 times
  `git status` with Git's defaults, where on oxc it is ahead. After the untracked look stopped
  copying and hashing every path three times (`docs/review-history.md`), 27.4 ms against Git's 21.3–23.9 on 17,000
  files in 850 directories, 4 cores: 73.9 million instructions against Git's 37.4 (callgrind).
  What is left: `status_at` copies every index path for its list of what to compare (the index
  is moved into `finish`, so the list cannot borrow from it), and a directory's names are each
  an `OsString`. To be measured again on quiet hardware before the claim in "What must hold"
  is called held.

### Seen, not reproduced

- [ ] Through a proxy that dropped answers, a fork that synced cleanly then could not `nv git log`:
  "blob … is not in the store", gone after later syncs; and `nv pending` printed a Git id as
  `-------` once. Perhaps one cause: a commit in a shared store naming content it lacks.

## From the eleventh round

Defects found by the eleventh round of independent review and not fixed yet. Most severe
first within each group. Each one gets a failing test before its fix (AGENTS.md), and moves
to [`docs/review-history.md`](docs/review-history.md) when it is fixed. What was fixed is listed there, under
"What the eleventh round found and is now fixed".

## Data loss

Nothing known. The one seen once (an old set-aside state restored after a killed `nv restore
pushed`, and the next commit undid others' values) needs what the fifteenth round fixed: a
setting aside killed half-way left the ref's files on the workspace's own commit, and a restore
killed half-way was recorded as it stood (`docs/review-history.md`, "The fifteenth round"). `formal/loss` finds
both, and nothing else, within its bounds.

## Wrong history (a file system that folds case: none was at hand on Linux, where the rest was fixed)

- [ ] (In part looked at again for mizchi/newvcs#9, on macOS in CI: a directory renamed only in
  case is kept under one path by `nv commit` and `nv git`. The other ways in listed here, `nv
  record` and the hook with another spelling, were not tried there.)
  **A directory renamed only in case is recorded beside the old spelling** on a file system
  that folds case: `mkdir d; echo 1 > d/f; nv commit . c1; mv d D; echo 3 > D/n; nv commit . c2`
  publishes `D/n` and `d/f`, which `nv checkout` then refuses. Same through `nv record . D/n`
  and the claude hook with `…/Src/n` for `src`. A tracked file `a` replaced by a directory
  reported as `A/x` keeps both. A new file `a` reported as `A` is published as `A` (Git records
  `a`). With a watcher the spelling depends on the order of events. Take each component's
  spelling from the index or the disk, as Git with `core.ignorecase` does.

## Differs from Git (output, exit codes)

Nothing known: case 33 covers what was found, and everything listed before is fixed.

## Smaller

- [ ] (unconfirmed) A push after an unheard push answered "0 commits taken" with exit 0 once.
  (What was seen of killed restores is what the restore's note now finishes.)
- [ ] (fifteenth round, not made again) A hook given a path that does not exist removed an
  ancestor file from the state; the first state a hook makes in a fresh workspace holds only the
  reported file, so the rest shows as added since.
- [ ] Snapshot ids for identical sequences differed in 1 run of 8, with no look at all.

## Speed (oxc, 4-core Linux VM; see ["Tuning on Linux"](docs/performance.md#tuning-on-linux) )

- [ ] Publishing beside Git: `nv commit --recorded` 79 ms against `git commit -qam` 37 ms. Git's
  index is written twice (`git add` into nv's copy, then Git's commit, 17 ms each for 2 MB);
  `git commit --only <paths>` could do both in one, but its handling of hooks that stage files
  and of new files has to be gone through first.
- [ ] `nv git diff --stat` 19.7 ms against Git's 14.2: what is left is a stat of every tracked file
  and the paths of the index (17,002 allocations).
- [ ] Opening the store still reads `roots.map` after `roots.idx`, up to 1,024 records, and
  `git.map` likewise; `objects.idx` up to 512 objects.

## The model (`formal/sync`)

- [ ] Bounds: two writers, one file of two lines, a ref of three commits. Grow it (three
  writers, two files, a directory set whole) as idealis's search allows.
- [ ] Not in it yet: a sync killed half-way and finished by the next (`arriving`), several
  refs, partial views, links, Git beside nv, a push of a chain longer than two.
- [ ] Drive the implementation from it (idealis's conformance driver): the counterexamples were
  turned into nv commands by hand.

## The model of going back (`formal/loss`)

- [ ] Bounds: one file of the workspace's and one of others', one edit, one commit of others, five
  objects. Six did not finish in the time it was given.
- [ ] Not in it: pushes not heard back from (the fifteenth round's resending is in `formal/stop`'s
  ground, not checked there either), snapshots set aside by `nv git`, Git beside nv, forks
  sharing a store, more than one ref.
- [ ] The probes `StandsOnRef` and `PendingOwn` are written and not in a configuration.

## Checkpoints

- [ ] A runner killed with SIGKILL leaves the condition it was running running, beside the next
  runner (a reviewer's, not confirmed): the condition is in a process group of its own, and
  nothing stops it when the runner is gone.
- [ ] Checkpoints were tried by one fresh reviewer (fourteenth round; its five findings fixed).
  What it left unclear in the documentation: whether `nv pending --wait`'s "on disk" is what is on disk
  or what is recorded, what becomes of untracked files a condition writes, and that `nv pending
  --wait` exits 2 when it gives up. Ask again with a random tester of their own.
- [ ] Conditions run in the workspace, not a copy: a write made while they run makes the run
  about no state, and it is run again.
- [ ] Share checkpoints with other workspaces, and run one's own conditions on another writer's
  checkpoint merged in, to take it in early.
