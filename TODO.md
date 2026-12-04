# TODO

## From the thirteenth round

Found by the thirteenth round of independent review and not fixed yet (the rest is fixed and
listed in the README under "The thirteenth round"). The reproductions are scripts against the
binary; each item gets a failing test or Git case before its fix.

### Differs from Git (`nv git`)

- [ ] Exit codes where several things are wrong at once: `--diff-filter=Z` with paths and no
  `--`, `pull` printing "Updating" before its error, `merge --ff-only` of a diverged branch over
  edits, `add` of a staged file under a newly ignored directory.
- [ ] Speed, on 5,000 files and 43 commits: a full `log` 16 times Git's, `ls-tree -r` 8 times, a
  diff of two revisions and `show --stat` 4 times, `fsck` 3.6 times, `switch` and `reset --hard`
  twice.

- [ ] On a file system that folds case (seen on macOS in CI, case 69 as first written): a
  directory holding a file `.GIT` is passed over by `git add .` and not listed by `status`, as a
  repository of its own; nv lists it and refuses to add it ("invalid path"). And `git add
  .GITMODULES` of a link `.gitmodules` exits 0 there. Not looked into further: no such file
  system was at hand.

### Merge drivers

- [ ] Where Git defines a driver or an attribute that nv does not read: `include.path` in the
  user's configuration, `GIT_CONFIG_COUNT`/`KEY`/`VALUE`, `~/.config/git/attributes`, and beside
  Git, `.git/info/attributes`.
- [ ] A driver that replaces `%A` with a link is read through (as Git does).
- [ ] `merge_cst.py`: a unit one side moved to another section and the other changed (8 of 1,600
  random merges).

### From the second pass

- [ ] `conflict-marker-size` is not read: a driver is given `%L` 7, and nv writes markers of 7.
- [ ] A file whose text holds an example of a sync's markers at the start of lines (documentation)
  can be committed with `nv git commit` and never pushed.
- [ ] A `git pull --rebase` that clashes only with an edit not committed speaks nv's verbs, and
  `rebase --continue` there is not spoken (Git refuses the pull over unstaged changes).
- [ ] Seen once, not made again: `rev-parse origin/main` answered "blob is not in the store" after
  three pushes at once.

### From the third pass

- [ ] `merge_cst.py` can run a comment into the statement before it (`print(x)# comment`): the
  read-back takes it, as the comment is still a unit of its own (1 of 2,800 random merges).
- [ ] Seen in a random tester, not made again: `git log HEAD` answered "blob is not in the store"
  right after a `git pull --rebase` that went through, in a workspace with no fork; and after a
  pull that finished a killed one, `origin/main` stayed on an older tip (5 times in 4 runs).
- [ ] `git pull --rebase` with a new file staged went ahead once after a push whose answer was
  lost (nothing was written).
- [ ] The state that keeps what a push's catching-up unstaged is refused by `nv restore <id>`
  ("from before this workspace last caught up"); only `nv checkout` gets it back, and nothing
  says so.
- [ ] Several pushes at once, each within the union bound, to different repositories, hold an
  unrelated repository's reads for 2–2.7 s on the local runtime (5 at once).
- [ ] A header with two spaces before the date is refused where Git 2.43 takes it (Git never
  writes one); 8 union merges in 1,100 random cases are refused where Git merges by union.
- [ ] `merge origin` and other revisions nv does not look for are refused naming `rev-parse`.

### From the fourth pass

- [ ] `diff` of an ambiguous name warns three times; a ref whose name is the start of an
  object's id is taken without Git's warning.
- [ ] While an undo cut short waits to be finished, `git status` says nothing of it.
- [ ] Seen once, not made again (seed 316): `.nv/settling` named files as held out of the commit
  that already were as HEAD has them, and nothing could complete or undo the stop.
- [ ] A push of the workspace's own commit unstages a file staged after that commit, saying the
  ref changed it (the staged copy is kept, and named).
- [ ] An undo after a kill that was itself killed after it was done, and before it said so: the
  state it kept is named nowhere but in `nv log`.
- [ ] In a checkout to a new directory, a file being written when the command is killed before
  the directory's `.nv` exists is left as `.nv-<pid>-<n>` beside the file. (Under `.nv/writing`
  the next command that writes removes what a dead process left.)
- [ ] A list item whose whole text is one of the placeholder words (`- None` in a list of states,
  `- todo` as a column) is taken for a placeholder, and both sides' edits of it are kept.
- [ ] `merge -m ''` of a branch that is only ahead is refused (Git moves the files and the index
  and not the branch, exit 0: looked at again, and left refused).
- [ ] Once, a sync stopped by SIGHUP exited 2 rather than by the signal (nothing outlived it).
- [ ] The test `a_publishing_that_is_killed_leaves_gits_index_with_gits_commit` kills the command
  0.2 s after it starts and expects Git's commit to be under way by then: with every test binary
  running at once on four cores it was not, once (nothing was committed, and nothing was lost).
  The test's timing, not nv's: to be made to wait for the hook to start.

## From the twelfth round

Found by the twelfth round of independent review and not fixed yet (the rest of what it found is
fixed, and listed in the README under "The twelfth round"). The reviewers' reproductions were
scripts against the binary; each item gets a failing test or Git case before its fix.

### Differs from Git (`nv git`, no Git beside it)

- [ ] stderr wording: `bad revision` against "ambiguous argument", the "Use '--'" lines, `rm`'s
  and `mv`'s particular refusals, `show A:path` "exists on disk, but not in", and the refusal of
  an outside path, which names no command.
- [ ] `add` of an ignored path prints a newer Git's hint (one line, where Git 2.43 prints two).

### Slower than Git

- [ ] A history with one commit of 20,000 files: every full `nv git log` takes 33–42 ms against
  Git's 2.1–2.7 (`log -n 20` that stops short of it, 2.6). `ls-tree -r HEAD` 4.4 times Git's.
- [ ] On a generated tree of 20,000 files under other load, `nv git status` took 1.3–1.75 times
  `git status` with Git's defaults, where on oxc it is ahead. To be measured again on quiet
  hardware before the claim in "What must hold" is called held.

### Output

- [ ] A push the server merged (`merge=union`) does not warn that the commit's message was
  written before the commit it now sits on; a sync does.
- [ ] A command that finishes a killed sync says "nothing else came from the ref" while it
  writes files, and does not say that it folded commits.
- [ ] `nv pending` can show "checkpoint: unit passed (conditions not run on it)".
- [ ] A publish that stops over a file the developer removed and the other writer edited exits
  2, not 1, with advice a developer that never commits cannot follow.
- [ ] With a writer that never stops, `nv pending --wait` said "settled" while writes still came,
  and said `runner.log` would say why the conditions were not run; it did not.

### Server

- [ ] The names on a ref the server keeps for collisions (`live`) are folded as they were when
  each was written; the twelfth round's NTFS folding is newer. Before a server holding older refs
  is deployed with it, rebuild that table with the fold as it is.

### Seen, not reproduced

- [ ] Through a proxy that dropped answers, a fork that synced cleanly then could not `nv git log`:
  "blob … is not in the store", gone after later syncs; and `nv pending` printed a Git id as
  `-------` once. Perhaps one cause: a commit in a shared store naming content it lacks.
- [ ] Two `.workspace.tmp*` files left in one workspace by kills, past "one at most of each kind".

## From the eleventh round

Defects found by the eleventh round of independent review and not fixed yet. Most severe
first within each group. Each one gets a failing test before its fix (AGENTS.md), and moves
to "What reviewers found" in the README when it is fixed. What was fixed is listed there, under
"What the eleventh round found and is now fixed".

## Data loss

- [ ] **(seen once) `nv restore <set-aside id>` taken long after the setting aside, after many
  catch-ups, two `git commit -a --amend` and a killed `nv restore pushed`, wrote that old state
  back**, and the next commit undid others' pushed values. In the simple case the same restore
  is refused ("from before this workspace last caught up"). Not reproduced in 30 variants.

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

## Logs and half-applied commands

- [ ] Once two `.nv/.git-publishing.tmp*` were left, past "one at most of each kind" (a kill
  between writing a file whole and renaming it). Not reproduced.

## Differs from Git (output, exit codes)

Nothing known: case 33 covers what was found, and everything listed before is fixed.

## Smaller

- [ ] (unconfirmed) After a killed `nv restore`, `nv since base` and `nv git status` listed
  files that equal HEAD, once until the next sync. A killed restore run again left a file not in
  the target in one twin (3 times in a random campaign, 0 in 300 isolated tries). A push after
  an unheard push answered "0 commits taken" with exit 0 once.
- [ ] Snapshot ids for identical sequences differed in 1 run of 8, with no look at all.
- [ ] A change to `.nv/exclude` made before a workspace's first snapshot by this version is not
  seen by `--recorded` until something walks: nothing was noted to compare it with.

## Speed (oxc, 4-core Linux VM; see "Tuning on Linux" in the README)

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

## Checkpoints

- [ ] Have a fresh reviewer try checkpoints: none of round eleven saw them.
- [ ] The watcher does not start runs, only the hook does. A write landing after a runner's last
  look waits for the next write. Conditions run in the workspace, not a copy.
- [ ] Share checkpoints with other workspaces, and run one's own conditions on another writer's
  checkpoint merged in, to take it in early.

## Found by the agent bench

- A sync whose own commit changed nothing but files left with both versions drops that commit,
  message and all: settled, the files are a commit of their own, under a message the writer has
  to give again (`a_sync_merges_by_the_driver_the_attributes_name`, Bob's "Bob hard").
