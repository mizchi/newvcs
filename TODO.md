# TODO

## From the thirteenth round

Found by the thirteenth round of independent review and not fixed yet (the rest is fixed and
listed in the README under "The thirteenth round"). The reproductions are scripts against the
binary; each item gets a failing test or Git case before its fix.

### Differs from Git (`nv git`)

- [ ] `add` of a file the index has, under a directory ignored since: Git 2.43 stages it and
  then exits 1, naming the directory as ignored; nv stages it and exits 0. Not copied until it is
  seen on a newer Git too (the CI's): it reads as something Git may stop doing.
- [ ] Speed, on 5,000 files and 43 commits, after the store kept its zstd contexts (README,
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

- [ ] Where Git defines a driver or an attribute that nv still does not read: `includeIf` under
  `hasconfig:`, and the system's files (`/etc/gitconfig`, `/etc/gitattributes`); and `text` and
  `eol` from the user's attributes file in a workspace with no Git beside it (a checkout there
  is a clone of a tree written by the tree's rules; beside Git both files are read).
- [ ] A driver that replaces `%A` with a link is read through (as Git does).
- [ ] `merge_cst.py`: a unit one side moved to another section and the other changed (8 of 1,600
  random merges).

### From the second pass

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
- [ ] Several pushes at once, each within the union bound, to different repositories, hold an
  unrelated repository's reads for 2–2.7 s on the local runtime (5 at once).
- [ ] A header with two spaces before the date is refused where Git 2.43 takes it (Git never
  writes one); 8 union merges in 1,100 random cases are refused where Git merges by union.

### From the fourth pass

- [ ] Seen once in a run of every test at once, as one user, and not again in 15 runs of that
  suite and 150 of the test under load: `nv commit` beside Git ended without success after
  saying only that it had taken in Git's commits, with no error
  (`a_file_rewritten_in_the_second_gits_index_recorded_it_is_committed`). Every way out of that
  command that is not a signal says why; the tests now say how a command that failed ended.
- [ ] Seen once on macOS in CI, the same day, and not in 30 runs under load on Linux: after a
  hundred `nv commit` beside Git killed part-way and one more left to finish, Git was a commit
  ahead of nv (`a_shared_directory_can_be_moved_and_killed_commands_leave_git_whole`; `nv check`
  said so, and the next command would have taken it in). Not shown, and a guess: the step that
  makes Git's commit outlives a killed command by design and holds its lock only once it has
  started, so a command that begins in between does not wait for it. The test now says how the
  last commit ended.

- [ ] Seen once, not made again (seed 316): `.nv/settling` named files as held out of the commit
  that already were as HEAD has them, and nothing could complete or undo the stop.
- [ ] An undo after a kill that was itself killed after it was done, and before it said so: the
  state it kept is named nowhere but in `nv log`.
- [ ] A checkout into a new directory that was killed leaves the directory half made. Of part
  of a tree it is refused as that by the next checkout, and has to be removed by hand; of a whole
  tree (one clone of a directory) nothing in it says what it is.
- [ ] A list item whose whole text is one of the placeholder words (`- None` in a list of states,
  `- todo` as a column) is taken for a placeholder, and both sides' edits of it are kept.
- [ ] `merge -m ''` of a branch that is only ahead is refused (Git moves the files and the index
  and not the branch, exit 0: looked at again, and left refused).
- [ ] Once, a sync stopped by SIGHUP exited 2 rather than by the signal (nothing outlived it).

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

- [ ] A history with one commit of 20,000 files: a full `nv git log` takes 3.6–3.8 ms against
  Git's 2.3–2.4, which is what starting nv takes over starting Git. `ls-tree -r HEAD` twice
  Git's (20–22 ms against 11 on 20,000 files in 1,400 directories).
- [ ] On a generated tree of 20,000 files under other load, `nv git status` took 1.3–1.75 times
  `git status` with Git's defaults, where on oxc it is ahead. To be measured again on quiet
  hardware before the claim in "What must hold" is called held.

### Output

- [ ] `nv pending` can show "checkpoint: unit passed (conditions not run on it)".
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
