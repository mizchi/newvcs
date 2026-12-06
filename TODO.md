# TODO

## From the seventeenth round

- [ ] `nv git status` reads every `.gitignore` each time; with one in every directory it is
  slower than Git (G5).
- [ ] Smaller differences from Git: the exit code of a merge stopped by an untracked file, a
  removed file that stops a switch, `reset` that removes the directory it is run from, the
  similarity index of a rename, `./` in a status path, a link that loops, `add` of an ignored
  directory that became a file, empty directories removed, an empty `.git` directory, a merge
  on an unborn branch (G6).
- [ ] `nv restore` writes line endings as the attributes are now, not as they were when the state
  was recorded (A7); a file stored with CRLF that Git calls clean is `M` to `nv status` (A8); a
  conflict from `git stash pop` is called "staged in part" (A9).
- [ ] A finished restore can leave an empty directory; a `git-index-publishing.<pid>` of a killed
  publishing stays until the next one (C6).
- [ ] A watcher that stopped is not said by `nv status` (DA2); a workspace following `main` says
  "no branch", and `nv git log main` is ambiguous there (DA3); `rev-parse` of two revisions is
  refused, and a fresh fork inherits the note that a watcher ran (DA5).
- [ ] A workspace that sees part of the tree asks for contents once more each sync (Y5); `nv
  verify` once said "a parent without a git id" on a fork with hard-linked logs, not reproduced
  (Y3).

## From dogfooding

Three agents did real work on this repository with nv as their only version control (two on
workspaces of a local server's ref, one beside Git); what they found and what was fixed is in
`docs/review-history.md` under "Dogfooding". Not fixed yet:

- [ ] `nv git blame` takes `-L` only once and only as numbers (not `/re/` or `:<funcname>`);
  where several shortest diffs exist it can put a line on another commit than Git does (12 to 35
  lines of 3,000 to 7,000 in this repository's largest files, `docs/git.md`), as `show` and
  `diff` can show other lines.

## From the thirteenth round

Found by the thirteenth round of independent review and not fixed yet (the rest is fixed and
listed in `docs/review-history.md` under "The thirteenth round"). The reproductions are scripts against the
binary; each item gets a failing test or Git case before its fix.

### Differs from Git (`nv git`)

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

### From the third pass

- [ ] `merge_cst.py` can run a comment into the statement before it (`print(x)# comment`): the
  read-back takes it, as the comment is still a unit of its own (1 of 2,800 random merges).
- [ ] Several pushes at once, to different repositories, hold an unrelated repository's reads on
  the local runtime (`cf dev`, a 4-core Linux VM). Five merged by union at once: the longest read
  0.87–0.99 s, 0.47 s since a push lets other requests go between each megabyte it hashes. Five
  of 24 MB each: 3.6–4.7 s, 2.2–2.9 s since. What is left of a 24 MB push is the runtime moving
  its body (1 s) and writing it to the local bucket (0.6–1 s); hashing it is 0.22 s. Not measured
  on Cloudflare, where a request's body and the bucket are not the Worker's thread.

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
- [ ] `nv git status` against `git status` on a generated tree of 17,000 files in 850
  directories, 4 cores: 15.6–20.4 ms against Git's 21.5–22.4 (`docs/performance.md`, "Status on
  a generated tree"), 45 million instructions against Git's 37. To be measured again on quiet
  hardware, and on oxc, before the claim in "What must hold" is called held there.

### Seen, not reproduced

- [ ] "blob … is not in the store" from `nv git log` or `rev-parse origin/main`, seen three times
  before the sixteenth round and never made again: after three pushes at once (thirteenth round,
  second pass); right after a `git pull --rebase` that went through (third pass, where also
  `origin/main` stayed on an older tip after a pull that finished a killed one); and in a fork
  that synced through a proxy that dropped answers (twelfth round, with `nv pending` printing a
  Git id as `-------`). Looked for again with `tools/missing-content.py`: clones, forks sharing
  their store, a workspace beside Git, pushes, syncs, pulls and fetches two or three at once,
  a quarter of commands killed and up to four in ten requests lost before or after the server
  acted or cut half-way; every workspace asked for `log HEAD`, `rev-parse origin/main`, `log
  origin/main` and `pending` after each step, and a successful catch-up held to having seen the
  ref where it was. 48 runs, 11,400 steps, about 3,500 requests lost: not seen. The tester
  finds a fetch that takes in only its tip's contents (one run of three at 150 steps).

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

## Speed (oxc, 4-core Linux VM; see ["Tuning on Linux"](docs/performance.md#tuning-on-linux) )

- [ ] Publishing beside Git: `nv commit --recorded` 55–59 ms against `git commit -qam` 24–27 on
  a generated tree of 17,000 files (`docs/performance.md`). Git's index is written once now. What
  is left: `diff --cached` and `ls-files` before the commit (what Git's index has could be read
  from Git's commit where nothing is staged, but an intent-to-add entry is in the index and not
  in `diff --cached`), and starting nv again for the commit's step.
- [ ] `nv git diff --stat` 13.3–13.5 ms against Git's 11.0–13.0 on the generated tree (it was
  19.7 against 14.2 on oxc before): what is left is a stat of every tracked file.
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

- [ ] Checkpoints were tried by one fresh reviewer (fourteenth round; its five findings fixed).
  What it left unclear in the documentation: whether `nv pending --wait`'s "on disk" is what is on disk
  or what is recorded, what becomes of untracked files a condition writes, and that `nv pending
  --wait` exits 2 when it gives up. Ask again with a random tester of their own.
- [ ] Conditions run in the workspace, not a copy: a write made while they run makes the run
  about no state, and it is run again.
- [ ] Share checkpoints with other workspaces, and run one's own conditions on another writer's
  checkpoint merged in, to take it in early.
