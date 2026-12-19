# TODO

## A guard to take out

- `colocated::hold_while_going_back` holds Git's index lock while `before-sync` and `restore
  pushed` write beside Git, so that a Git commit in that window is refused (the ninety-fifth and
  ninety-sixth rounds' races, below). It is a guard, not the fix: once the restore finds every
  move of Git's in its window by itself, take the guard and its test
  (`beside_git_a_commit_while_a_going_back_writes_is_refused_by_git`) out, and
  `NV_NO_GUARD_GOING_BACK=1` from the tests of a Git commit in that window, which set it to keep
  testing what nv does then (`docs/limitations.md`). Meanwhile, class 4: the lock it leaves when
  killed says nv "publishes", and `nv reconcile .` calls it one "a killed `nv commit` left".

## From the macOS CI (not root)

The suites here run as root, and the parts that need a file nobody may read say so and are left
out. The macOS job of CI runs as a user, and had failed since the fifty-second round: most of it
was the tests (GNU `stat -c`, `touch -d`, `timeout`, names that are not UTF-8 on APFS, a probe
for a case-folding file system that never found one, three tests against the server that did not
skip without it, the shell's word on a killed command coming last). One was nv: a restore that
left a file a writer had edited and made unreadable went on to make it durable, could not open
it, and stopped cut short. It syncs only what it wrote now.

- [ ] Run the suites as a user other than root here (`setpriv --reuid=65534` over a copy of the
  test tree) and fix what they find; the macOS job is the only place they run that way.
- [ ] On macOS the file size limit does not stop an append (two appends of 3,072 bytes under a
  limit of 5,120 made a file of 6,144), so
  `a_failed_append_does_not_cut_what_another_workspace_took_in` is left out there, and
  `a_failed_append_on_a_full_disk_does_not_cut_what_another_workspace_took_in` fills an HFS+
  disk image instead (a tmpfs on Linux, as root). The other tests that run out of room by the limit pass on macOS, where
  why they still run out is not known; a restore, a sync and a checkout on a full disk image are
  untested. APFS is untested: it refused a write of what it said was free less 50,000 bytes and
  wrote nothing of it, where HFS+ writes what fits.
- [ ] `sync_written` after a sync (`src/remote.rs`) is given every path written: check that no
  path it left as it was, a writer's, is among them.

## From the ninety-ninth round

- Many writers (class 4): a twin told its push was "landed by an earlier push of the same commit";
  the server's "(yours: ...)" wording.
- Snapshots and kills (the states reviewer's `r99/states/p99/`), no loss:
  - Class 4: "What was on disk ... kept" said twice; "left as they were" for a file that already
    holds the state's bytes; a path over 1,024 bytes stops
    snapshots of everything else.
- Beside Git (class 4): `reconcile` after a cut `restore . pushed` speaks of a sync; SIGXFSZ kills
  nv instead of a "File too large"; a `before-sync` that takes a link away takes 12 s.

## From the ninety-eighth round

- Server, withdrawals (the server reviewer's `repro-90.py`, `p98/w4.py`, `p98/w8.py`): a commit the
  server made (rebased, or a `merge=union` merge) or a promotion brought answers `landed` to any
  sending's withdrawal, one that sent nothing included, where it should answer `onRef`; and the
  real sender of a commit rebased then promoted is told `withdrawn`. Class 2, no loss seen. Also
  `repro-93.py`: a sending asked with a `sent` not its own is withdrawn though it landed (only a
  client that lies reaches it).
- Server cost: a push's time grows with how many commits it carries (284 ms for 1, 1,303 ms for
  4,000, a loaded harness), against "never with how many commits the push has"; a read of another
  repository waited up to 1.34 s meanwhile (`repro-91.py`). Bounded by the 4,096-commit limit.
- Server: two sendings of one identical commit share one kept-aside entry; withdrawing one removes
  it for both (`repro-92.py`). `withdrawn_sendings` never shrinks, and a withdrawal on a ref that
  does not exist answers 200, so any write key adds a row a request. `sent_by` grows one row
  (about 66 B) per landed commit of a sending; refused chains add none.
- Snapshots and kills (the states reviewer's `p98/repro-*.sh`), no loss:
  - A (class 3): after `nv adopt` was killed, `nv publish .`, `nv pending . --wait` and
    `nv checkpoint .` leave `.nv/checks`, and the advised `nv adopt .` then refuses over it; only
    `--undo` gets out. `nv check` says "never joined" meanwhile.
  - B: adopt killed after nv's index was saved, then `git commit -am`, then adopt again: "1 that
    differ" though Git is clean, and `status` lists a removal Git committed.
  - C: `nv git switch -c` killed at its first write leaves the branch made; run again, 128.
  - D: after a sync killed at `arrive-written`/`-standing`, `pending --wait` and `publish` call
    the ref's half-written changes the writer's own, and advise what refuses.
  - E: the first `nv git commit` of a repository, killed at `commit-head-saved`, never makes
    `main`; every later commit says the branch moved, yet commits.
  - F: `nv git reset HEAD~1` (mixed) killed between moving HEAD and writing the index, run again,
    goes back twice (Git writes the index first).
  - G: `nv git reset --hard HEAD~1` killed while writing files, run again, finishes and then goes
    back once more.
  - Not reproduced: seed 98347, `restore ~4 --recorded` killed at `restore-done` with a watcher.
- First-class conflicts (`docs/conflicts.md`): the versions a file left with both was merged from
  are kept in the store and noted. A sync over a conflict nobody touched, merging again from
  them, and a restore that finds them again, are not built yet.

## From the ninety-seventh round

- Beside Git, `nv restore . before-sync` after a plain sync that left a file with both versions
  says the sync was "cut short" and that the ref removed files, where neither is so (the
  beside-Git reviewer's `k3-unrecorded-new-file-sync-before-sync.sh`).
- Beside Git, a push refused after a move refused names the wrong cause: "made again", where the
  commit was never made again (`h1-refused-move-then-commit-a.sh push`).
- A hop to a new ref with a push not heard back from, then `nv restore . m1` and another commit:
  `nv push`/`nv sync` and `nv remote` each refuse, each naming the other as the way on (the
  many-writers reviewer's `parkstuck2.sh unheard|heard`). The restore's wording also lists another
  writer's commit among those it sets aside.
- How far the server's `sent_by` table grows (a row for each commit of every sending) was not
  measured.

## From the ninety-sixth round

- Beside Git, `nv restore . before-sync` with no kill, while it places its files, and a `git
  reset --soft` to a commit below and a commit made then: the restore takes in the reset, writes
  on top, and the next commit publishes the revert of the ref's change. Seen in two runs of twelve
  under load (the beside-Git reviewer's `f1-before-sync-killed-reset-below.sh none xsoft place`);
  the same window as the ninety-fifth round's `updref` race below.
- Beside Git, a restore whose move of Git's branch is refused gives Git's index back as it was. A
  restore killed between writing Git's index and that move leaves the index with nv's version of
  the paths it changed staged, and `.nv/git-index-before-mirror.<pid>` behind.
- `nv restore w ~1` killed after it kept what was on disk and before it wrote, run again, goes one
  state further back than meant: the kept state is now `~0`. A killed `nv commit` shifts `~1` the
  same way (the snapshots reviewer's
  `repro-a-restore-tilde-killed-early-again-names-newer-state.sh`).
- A push whose commit another writer of the same identity made again, and which takes a commit
  back, does not name what it took back (the many-writers reviewer's `samewords.sh same`).

## From the ninety-fifth round

- Beside Git, `nv restore . before-sync` with no kill, while it places its files, and a `git
  update-ref refs/heads/main HEAD~` and a commit made then: about one run in sixteen, Git's
  commit holds the file as the restore wrote it, the restore finishes as if Git had not moved,
  and the next push publishes the revert of the ref's change. The previous build does the same
  (round 94's `f2-killed-before-sync-then-reset-soft.sh none updref place`).
- `nv adopt` killed between making `.nv/store` and its first file leaves a `.nv` the next adopt
  refuses as "not nv's", with advice about `git rm --cached` that does not apply (the snapshots
  reviewer's `repro-a-adopt-stopped-leaves-dotnv-not-nvs.sh`).
- `nv check` after a cut-short `before-sync` says "both moved" and does not name the restore; the
  put-back message says "went back over" of what was a catching up.
- The server: a ref started on a commit several refs hold takes as its origin the first of them
  by name, not the nearest to the first ref, and is held to that one's depth under the limit of
  64 starts: with 64 refs that sort before `main`, no ref can be started on `main`'s tip, and the
  refusal's advice points nowhere (the server reviewer's `repro-88.py`).

## From the ninety-fourth round

- Beside Git, `nv restore . pushed` whose own move of Git's branch failed because the user had
  moved the branch to the restore's target: the next push or `reconcile` puts back the commit the
  restore went back over, as "a revert nobody asked for", and the next commit publishes it (said in
  its message). The beside-Git reviewer's `f4-restore-pushed-git-moved-to-target-lc2-put-back.sh`.
- Beside Git, after a pushed root commit is amended, `nv push` advises `nv sync`, which refuses
  ("history does not reach any commit").
- A `.git/refs/nv/mirroring.lock` left by a process-group kill makes every command fail with Git's
  raw message, and `nv check` does not name it; `nv check` says "both moved" when both are on the
  same commit, and blames a killed `nv commit` for a lock a restore left.
- The server: `DELETE rule/<ref>` and `DELETE scope/main/x` answer 204 for what is not there; a
  byte-order mark is taken off the start of `say`; a `say` that is not UTF-8 is answered with the
  runtime's "Failed to decode input." (the server reviewer's `repro-87.py`).

## From the ninety-third round

- `nv git tag`, `nv git branch` and `nv git branch -D` do not finish a `reset --hard`, a merge or
  a switch cut short while it wrote files (the states reviewer's B); `branch -D o` while a switch to
  `o` is cut short deletes `o` (G).
- The command that finishes a switch or `reset --hard` cut short says of a path it never touched
  that it "changed since … left as it is" (E, I).
- A `nv git merge --abort` cut short is logged twice, and `~1` names the wrong state (C).
- An untracked link standing over a tracked directory is said to have been written to while the
  command ran (D).
- A restore that takes away an ignore rule leaves the file the rule ignored unsaid (H).
- A checkout killed at its last rename is not finished by the retry, which says "x is there
  already" (K).
- Beside Git, Git's raw "cannot lock ref" message where a restore's move of Git's branch meets a
  lock Git holds.
- The server: declaring a scope costs every other label's paths on the ref (`docs/limitations.md`);
  names whose normalization costs much (the server reviewer's `nf1.py`).

## From the ninety-second round

- Beside Git, a push or `before-sync` killed holding Git's index lock, the lock removed by the user
  and a commit made (a squash, or `git add` and a commit): a false conflict between what nv had
  staged and another writer's change, or a revert of the ref's change and its undo published
  together. The tree on the ref ends right. An empty `HEAD.lock` can be left, and `git gc
  --prune=now` in a sync's window is answered with Git's raw message.
- `nv pending` and `nv since` say nothing of a `nv git reset` cut short.
- `nv git rm` and `nv git mv` killed part-way leave what Git killed at the same point leaves;
  `nv git switch -c` killed likewise.
- What `nv push`, `nv sync` and other nv commands say after a `nv git merge --abort` was cut short
  (the many-writers reviewer's `abortsaid.sh`, and the states reviewer's C).
- `nv git reset -- d/e/z` where `d` became a file differs from Git.
- A union push on a ref that took a chain of commits costs the chain times the depth of the paths
  (`docs/limitations.md`).

## From the ninety-first round

- Beside Git, a Git command that takes no index lock (`git reset --soft`, `git update-ref`, a
  commit with another `GIT_INDEX_FILE`) in the window of a sync: the move of Git's branch is
  refused and Git's index is given back as it was (since the ninety-sixth round), and Git's raw
  "cannot lock ref" message is what is said. (In the window of `before-sync` the ref's change is
  no longer published reverted since the ninety-second round; the raw message is still what is
  said.)
- Beside Git, `git switch -c side` in a sync's window, or in the catch-up of a push (the
  beside-Git reviewer's `mx8.sh push updref switchcstay`): the move of Git's branch moves `side`,
  where the sync was bringing `main` along.
- Beside Git, what is said of a lock left by a killed command: `nv check` blames a killed
  `nv commit` where a push was killed, says "both moved" where both are on the same commit, and the
  lock file's text names the wrong command.
- Beside Git, a sync killed holding Git's index lock, the lock removed by the user and a commit
  made: files are left untracked, and every sync after it is refused.
- `nv git merge --abort` drops a resolution that was staged before it, as Git's does; Git's
  `reset --merge` keeps an unstaged edit, and so does nv.
- `nv git restore --staged -- b` of a path in neither HEAD, the staging nor the files, after a long
  history of kills (twin seed 517), exits 0 where Git says the pathspec matched nothing.
- `nv push` of a held `push --flatten` that the server had not answered says "under ids of the
  server's making… catching up" and then "pushed 2 commits: 2 as they were".
- The server: the three waits under "Three waits one write key can make every repository share"
  in `docs/limitations.md` (an adoption above a chain of wide directories, a refused push of a
  link checked first, the first link to land).

## From the ninetieth round

- Beside Git, a sync killed after it kept what Git had staged as a state, and before Git's branch
  moved: the command that finishes it names neither that state nor the snapshot of the version on
  disk the sync wrote over. Both are in `nv log` only. Unkilled, the sync names both.
- Beside Git, `git add -N` in a sync's window is said to be staged, and kept as an empty file.
- `nv restore . ~1` after a killed `nv git commit --amend` goes to the state before the amend's
  log line and does not say that the workspace no longer stands on the amended commit; it leaves
  the staging, where the unkilled restore unstages it. Nothing is lost.
- `nv fork` as the first command after a killed `nv git commit` forks what the commit left and
  does not finish it; the parent's next command makes the commit. Nothing is lost.
- A push whose history is refused by the server for a conflict with another writer's commit does
  not name `nv sync`, and the settling commit that follows prints every joined message on one line.
- `nv git merge` says "branch 'main' moved while this command ran" where another workspace on the
  same store moved it before; `nv git commit` says it right, and `nv git reset --hard` moves the
  shared branch without a word.

## From the eighty-ninth round

- Beside Git, `git rm --cached a; mkdir a; git add a/x` in a sync's window, where the ref changed
  `a`: the directory stands on disk, what was staged under it is kept as a state, and the next
  commit takes the ref's `a` off the ref. Before the sync the same is refused.
- Beside Git, two files swapped with `git mv` in the first pause of a sync: the state kept has
  only one of them.
- A writer that made again a commit it had pushed (`reset --hard HEAD~1`, then a new commit) and
  then follows a new ref begun above it is refused by push and sync for good, as "started from
  other commits", though its own commits are in the ref's history. `nv remote <dir> <url> <old
  ref>`, sync, push, then back to the new ref gets out; nothing names it.
- A push that begins a ref another writer began between the look and the push is told "the
  server does not have the commit this push would begin the ref on, though it said it had". The
  next push says it right. Nothing is lost.
- A commit made and reset away by a build before the eighty-eighth round is put back by this
  build's first command: the fix of that round keeps it away only where this build noted it.
- `nv restore` lets go of a version only `nv git add` had staged and that is neither on disk nor
  in the head, and keeps it in no state; `nv commit` keeps such a version. `docs/limitations.md`
  says the restore lets go of the staging, not that the version is then nowhere.
- `nv git commit` killed after its log line is finished by the next command, `nv git` or nv's
  own, only where it was made of the snapshots as they were: one made of a staging that differs
  from them is never finished, and the log names a commit that is in no history.

## From the eighty-eighth round

- Beside Git, `git sparse-checkout set` run in a sync's window is undone for a path the sync
  writes: the file is written and the skip-worktree bit cleared. Nothing is lost.
- A restore to a mark made on another branch, or before `nv git commit --amend`, moves HEAD and
  leaves the branch where it was; the next `nv commit` moves the branch onto the mark's commit.
- `nv git reset` killed once the workspace moved leaves "On branch main" with HEAD not the
  branch's commit, and nothing says so; `nv status` and `nv git log` do not put it right.
- `nv watch --start` writes `watch.expected` and `watch.log` into a `.nv` that is not nv's, where
  every other command refuses it without writing.
- `nv git switch` over an untracked directory is refused in other words than Git's ("Updating the
  following directories would lose untracked files in them").
- A restore that puts HEAD back on a commit `nv git reset --hard` took away does not say so.
- After `nv git reset --hard` to a commit of the workspace's own as it was made (not as it landed
  on a newer tip), push names `nv sync` and sync refuses as "started from other commits", each
  sending to the other; `nv remote <dir> <url> <ref>` gets out, and neither names it.
- A commit of a file made exactly as the ref had it after another writer's commit, synced after
  that writer removed a line again, puts the line back: the three-way merge takes the copy for a
  change of this workspace's. `git pull --rebase` drops such a commit as already applied.
- `nv git merge <branch>` refused with "`nv sync` takes in what the ref has" where the workspace
  follows another ref than the branch's: the sync does not lead out.

## From the eighty-seventh round

- A server keeping a repository from before this round fills `changed_folded` from `changed`
  once, when it first opens it: one row for each path and each directory on its way. Not
  measured on a large repository; a ref of 100,000 paths should be timed before it is deployed.
- A path set under another spelling of one the ref changed since the commit's parent is a
  conflict even where the ref added and removed that spelling after the parent, which the parent
  never had: a sync then has nothing to merge, and the push after it lands. Telling the two apart
  would need the ref's history of the path, not only when it last changed.
- `nv git reset --hard` over a directory holding a file that was never tracked, where the commit
  has a file: what Git does there has not been compared.

## From the eighty-sixth round

- A checkout reports success into a directory whose path with the tree's longest is over the
  system's 4,096 bytes (3,526 + 805), and every command there then fails with "cannot list".
  Refuse it before anything is written, as Git can work there and nv cannot.
- A commit the conditions' runner made behind writes and that was killed before the runner
  noted it is finished as a commit of `nv commit`'s, and spends what was staged.

## From the eighty-fifth round

- `.nv/` in `.git/info/exclude` is not anchored, so a directory named `.nv` deeper in the tree
  is left out of Git while nv is beside it: `git add -A` misses `sub/.nv/config`.
- Workspaces made on a store by a build before this one are not on the store's list, and an
  undo does not see them.
- The undo's refusal where `.git` is on another file system is not tested: no second file
  system was at hand.
- A cut restore finished while a writer saved into the directory it was making lost one save
  once (race85 seed 1069, 1 in 380); 1,620 targeted runs did not bring it back.
- Snapshots: a refused name such as `g\` does not say the backslash is why; `W/.nv` is taken as
  a directory of the workspace.
- `r81p0/p1-advice-nonlast.sh` still reports its advice message gone (`k-message-gone`).

## From the eighty-fourth round

- `nv adopt <dir> --undo` names a version a state recorded and then edited again before Git's
  commit, as nothing tells it apart from work Git wrote over: an undo after a day of snapshots
  is refused, and `--drop` is the way out. Telling the two apart (the writer's later edit of the
  same file, against Git writing it over) would let most of them go.
- An undo killed after it moved `.nv` into Git's directory leaves nv's line in
  `.git/info/exclude` until the next undo or adopt finishes it.

## From the eighty-third round

- Starting a ref on an older commit costs what the ref it came from changed below the paths it
  moved since, change by change, and the depth of those paths, not the commit's tree: 7.5 s where
  100,000 changes below `A` came before the commit and `A` was made a file after it (the commit's
  tree has 3 files); 5.7 s for one file changed 64,000 times before; 17.7 s for 2,000 files at
  depth 100 edited after. Another repository's reads wait as long, and a start refused with 400
  pays it all again (local dev server, server adversary's `repro-68.py`, `repro-69.py`,
  `repro-71.py`, `p83/rh1.py`, `p83/rh8.py`). Eighty-sixth round: every path added after the
  commit is taken back one by one as well, though the commit never had it: 7.15 s for a commit of
  2 files after 40,000 were added, 12–13 s after 80,000 (`repro-74.py`, `p86/st2.py`). Replay the
  last change of each path only, take back a directory new since in one step, and bound the depth
  term, or build the ref from the commit's tree where that is smaller, or refuse a start that
  would cost more than a push may.
- After a push not heard back from and a reset below part of it, `nv pending` lists the commits
  the ref has as not pushed, until the sync that the refused push names.
- Beside Git, `nv restore <dir> ~1` after a sync that put a commit made with Git on the ref's goes
  back over that commit and leaves its revert as changes not committed (the state before is
  kept), where the same restore before the sync is refused as from before Git moved: the sync
  logs the commit it made again as one of the workspace's own. Carry where a commit made again
  came from, and refuse as before the sync (states reviewer's `repro-f`).
- An edit made after Git's cleaning in the window before Git is brought along, then named by a
  snapshot or a mark before the next command that brings Git along, is recorded as an edit of
  what Git had before the sync: the mark holds the ref's change undone around the edit. The
  next command merges the files on disk, not the mark.
- `nv status` in that window says nothing of the files Git's cleaning put back, which it leaves
  out of what it records: it could say that the next command puts them back as the ref has them.

## From the eighty-second round

- Links spelled lazily (eighty-first round) are spelled all at once by the push that reaches below
  them: N links to one directory of 20,000 entries, then one file below each, cost 3.5 to 10.7 s
  for N = 20 to 60, and as long for every other repository; refused (a case twin at its end) it
  costs the same and stores nothing; setting the links again drops the spellings, and the cost
  comes back. A promotion of such a candidate pays it again. Spell only the directories on the
  way to what the push changes, not every entry of each.
- A ref started on a commit whose links its ref changed since spells the top of every link at
  once: 8.9 s for 20 links to 20,000 directories, every time a ref is started there.
- Beside Git, "cannot be merged as text" advises `nv git show origin/<ref>:<path>`, which there is
  Git's own remote's and may be older than the ref; following it word for word commits Git's old
  version. Name what the ref has in a way Git can read beside it.
- Beside Git, a file with markers taken by `git stash` across a sync or a push and given back by
  `git stash pop` is called settled, and the advice commits the markers.
- The folded message puts the `Settled:` trailer mid-body when a commit follows the settling.
- With a watcher running, a file the sync kept as the writer's goes unsaid.
- A pushed commit under another writer's commit on the same file, taken back with a reset below
  both, stays on the ref, and nothing says so: the commits made again are merged on the old
  common point, where the file is the other writer's too.
- After a hop to a new ref and a commit made again there, `nv push` to the first ref names `nv
  sync`, and `nv sync` refuses and names `nv remote … <new ref>`; the second way works.
- A push of history ahead of a new ref, cut short once part of it landed, followed by a reset
  below what landed: the next push catches up to what landed and says only that, undoing the
  reset (nothing is lost; at `push-unheard` the same is refused and named).
- `nv restore <dir> pushed` and `nv pending` in a clone pointed at a new ref say the workspace
  "was not made at a commit", and do not name a push not heard back from.
- A push of a merge is refused naming `--flatten` first, which is then refused because the ref
  moved; only the sync says to undo the merge.

## From the eightieth round

- `server/test/worker.test.ts`, "an answer to since is made as it is read, from pages of a
  megabyte", fails now and then ("26 MB held") on node: the memory it measures is the process's,
  and a collection that has not run yet counts. Measure what the answer holds, not the heap.
- Beside Git, `git mv m m2 && git commit` over a sync cut short once it had written `m` leaves
  every later sync and push refusing "cannot be merged as text: m"; nothing is lost, and the way
  out (`nv restore <dir> before-sync`) is not said.
- Beside Git, a sync cut short whose write was taken in by `git commit -a` and taken back by `git
  revert` publishes both Git commits, each of which changes nothing the ref keeps: two commits of
  noise on the ref.
- `nv pending` lists another writer's commits as this workspace's own not pushed after it followed
  a second ref and came back, until the next push that carries a commit of its own.
- A file a sync cut short wrote and the writer put back is refused as "not tracked here" at
  `arrive-removed` after a file was made a directory, and after a directory was made a file or a
  link and a link a directory (eighty-first round): the refusal is right, its words are not (it
  is tracked, and was committed).

## From the seventy-ninth round

- A checkout killed right after it wrote an empty note that it is checking out leaves
  `.<name>.nv-checkout-<pid>/` beside the new directory for good, as a fork killed early does.

## From the seventy-eighth round

- A sync that finished one cut short says "it had brought everything" in some kill points where
  the finishing wrote the ref's version of a file taken back between two cuts: say what it wrote.
- A fork killed in its first milliseconds leaves `.<name>.nv-fork-<pid>/` beside the new
  directory; the next fork of the same name refuses until it is removed.
- `nv push --flatten` names the merge it flattens by nv's id, where `nv git log` shows Git's.
- A key that may only read, with a push not heard back from: let the workspace say how to get a
  key that writes, rather than only that the push may have landed.

## From the seventy-seventh round

- The ref's path a file of the writer's kept from being written by a sync that finished one cut
  short is named, with `nv git restore` as the way to take it: write it with the next sync once
  nothing is in its way, so that removing the writer's file is enough.
- `nv check` says "in step" and exits 0 while it reports an index lock a killed `nv commit` left.
- An `nv commit` killed at the write of the store's ref leaves the store's `main` on the commit
  before, until the next `nv git log`; killed later, an empty `main~<pid>` stays.
- `docs/server.md`: any key that may write and knows a sending's name may withdraw it.
- A restore that takes the workspace off commits names them as ones "it made", and that list
  can hold the history a ref begun here was given (a clone of `main` pointed at a new ref, a push
  not heard back from, a reset, a restore of a mark): `init` was named, which the workspace did not
  make. Name only the commits made here.

## From the seventy-sixth round

- A sync that finishes one cut short and puts back a file the writer removed says "0 files
  written" beside "Put back as the ref has it": the file put back is not counted.
- Taking back on the ref what a commit made again in place of one pushed no longer has is said
  as "taken back, and named" in one place and as "taken back on the ref" in another: one wording.
- A sync killed after it put a new file in place and before it noted it (see
  `docs/limitations.md`): note the file before it is placed, and name it where the finishing sync
  finds it gone.

## From the seventy-fourth round

- [ ] Beside Git: `git cherry-pick -n` of a range started in the window of `nv push` (or `sync`)
  has the file it staged merged with the ref's by nv, which then stops with exit 2 because Git is
  in the middle of a cherry-pick, and says to finish or abort it with Git. `git cherry-pick
  --abort` then fails ("Entry 'm' not uptodate"), as it does after any edit of a file Git has
  staged. Nothing is lost (the index keeps Git's staged copy, and `--continue` ends correctly);
  the advice should say that the abort needs the file put back first.

## From the seventy-third round

- [ ] Beside Git: a push made in the window of a series of Git's lands and leaves the branch nv
  keeps; after `--continue` and `nv commit`, the next push is refused as "pushed and has since
  made again (an amend, or a reset and a commit)", which is not what happened. One sync puts it
  right.
- [ ] Beside Git: after a `restore before-sync` cut short in a cherry-pick's window and the pick
  continued, the advice given (`git reset --soft <c>`, then `nv restore . before-sync`) writes the
  file back to before the sync: the picked change leaves the workspace without a word, though it
  is kept in the state recorded before the undo and in Git's reflog.

## From the seventy-second round

- [ ] Beside Git: while a `restore before-sync` is stopped by a merge of Git's, `nv snapshot` and
  `nv mark` exit 2, though the documentation says recording goes on.
- [ ] Beside Git: after a restore killed in a merge's window, `nv check` advises the restore,
  which refuses; and `nv check` exits 0 in a step while a rebase or bisect is stopped with
  conflicts.
- [ ] States: a sync or a push whose writes fail for a full disk part way exits 2 with only the
  system's reason ("landed ... could not be noted" after files were written), not what to run.
- [ ] Server: an adoption's list of missing files leaves out files below a directory the
  repository already knows; the push that sets them is then refused 400 (`repro-46.py`).
- [ ] Server: pins and promotion on a ref not under the `promoted` rule work and are not
  documented; a pin to an unstarted ref asks for a first push "before it is under a rule"
  though no rule asked; declarations on a promoted-only ref are taken, and a promotion that
  lands a declared path does not name it (`repro-47.py`).

## From the seventy-first round

- [ ] Beside Git: a `git merge --squash` made in a push's catch-up window is unstaged and kept as a
  state, as said, but `.git/SQUASH_MSG` stays, and `git commit` then answers "no changes added".
- [ ] Beside Git: after a `restore before-sync` cut short and a Git commit, `nv check` advises
  `nv restore <dir> before-sync`, which refuses; only the refusal names the way on
  (`git reset --soft <id>`).
- [ ] Server: a push that landed, sent again after its ref was put under the `promoted` rule, is
  answered 403 ("moves only by promotion") instead of the answer it got; with the rule off the
  repeat gets the first answer (`repro-45.py`).

## From the seventieth round

- [ ] Beside Git: a sync or a before-sync that finds Git in the middle of an operation once its
  files are written exits 2, which elsewhere means nothing was touched; `nv check` then advises
  `nv reconcile .`, which refuses while Git is busy; the `nv-kept-…` branches a sync leaves for
  Git pile up though the next push or sync catches up on its own.
- [ ] States: a command that runs out of room after its work is done (snapshot, commit,
  `nv git commit`, a restore that recorded the disk) exits 2 or 128 with only the system's
  reason; a failed `nv git commit -a` leaves its files staged, where Git would not.
- [ ] States: a checkout that runs out of room leaves `.nv/store/trees/<id>.tmp<pid>/` until the
  next checkout or fork; `nv verify` run while others append can report damage that is gone on
  the next run.

## From the sixty-ninth round

- [ ] States: a restore killed at `restore-done` leaves the files it wrote over in
  `.nv/writing/<pid>-0` (their contents are in the store) until a later restore that writes
  files; status, snapshot, mark, commit and verify leave them.
- [ ] States: on a full disk, `nv status`, `nv since`, `nv git status` and `nv git diff` print
  nothing and fail, as they cannot write the index or the Git map; `git status` fails too, but
  `git diff` prints first and `git --no-optional-locks status` answers.
- [ ] States: a checkout refused for lack of space leaves the empty directory it made (a retry
  into it works); a refused fork prints `cp`'s own lines; `nv watch --stop` refuses while a
  restore is cut short though no watcher runs; on a small disk `store/files` keeps a second
  copy of each file, so freeing the user's own data does not free the disk.

## From the sixty-eighth round

- [ ] Server: a push's statement (`stated=1`) may list `.gitattributes` at directories no commit
  has, and carry contents for them that nothing names; they are kept and readable through
  `objects/<id>`, landed or refused. Refused pushes and large files already leave unnamed
  contents (limitations.md); the statement should be held to the push's own paths.
- [ ] Server: `events/all?after=` past the last event answers 200 with nothing, where `since` and
  `log` refuse a position past the end; a pin to a missing target says "push its first one
  before it is under a rule"; labels `w` and `W` are two labels.

## From the sixty-seventh round

- [ ] Many writers: a fork on the same store and the same branch as its workspace moves the
  branch under it when it commits; the workspace still says it is on the branch, cannot switch
  back once it leaves it ("another workspace of this store made them … `nv sync`"), and a push
  from the other branch points back at the switch it refused. Nothing is lost, and `nv remote
  <dir> <url> main` on the new branch is a way out; Git refuses one branch in two worktrees,
  and a fork could take a branch of its own, or be refused the one its workspace is on.
- [ ] States: `restore --recorded` writes into a workspace checked out inside the workspace (its
  files listed as not recorded by a plain restore), and a restore to a state without the
  directory removes such a file in all three modes. Nothing is lost (the edit is in the outer
  workspace's kept state); a nested workspace's directory should be refused like an untracked one.
- [ ] Server, local harness only: an address of about 8 KB, or an absolute-form request target,
  gets a 500 from miniflare or vite with a stack trace naming local paths, before the key is
  looked at. Not the Worker's own; worth checking on a deployed Worker.

## From the sixty-sixth round

- [ ] Snapshots: `nv checkout <store> <id of a snapshot>` stands the checkout on the snapshot as
  a commit, which `nv git log` shows and a push publishes. A snapshot is a commit object like any
  other; telling one apart needs the workspaces' logs or a mark in the object.
- [ ] Many writers: another workspace's store put at a checkout's store path is called a machine
  that went down; the old path made again in the microseconds after a command noticed the
  workspace had moved gets a file (`.nv/index` once in 2,087 moves); `nv team provenance` takes a
  12-hex nv id for a Git id; mark and sync cut short by a move say only "No such file or
  directory".
- [ ] Snapshots and restores: a mark name over 64 characters is refused in words about
  characters; `snapshot --recorded --recorded` says the two ways of looking clash; a restore
  refused for a nested workspace lists its `.nv/*` files as not recorded; one file under `.NV`,
  `.Git` or `sub/.nv` makes every snapshot record nothing while `status` shows it as added; a fork
  killed at `fork-made` leaves its copy beside the target until a fork to the same name.
- [ ] After `nv git reset --hard`, the next `status` reads every file the reset wrote once.

## From the sixty-fifth round

- [ ] Beside Git: a file made a directory, staged whole (`git add -A`), is refused by
  `nv commit`, which Git commits; the advice after an undo is refused is not in backticks;
  commit and push name only `restore before-sync` as the way back; `nv adopt .` of a workspace
  already adopted exits 0 having done nothing; `nv push .` whose workspace is moved while it
  catches up stops saying only "cannot write …/.nv/landed-apart" (the sync that finishes it
  loses nothing).
- [ ] Many writers: a workspace moved after a sync placed its last file says only "No such file
  or directory" (seed 9914 is fixed in the sixty-sixth round).
- [ ] Snapshots and restores: `nv record W ../w/a`, a path inside the workspace named through
  its parent, is refused as not inside it; `restore --recorded`, after a directory a reported
  path was under was made a file, to a state that does not need the directory, leaves the file
  untracked and keeps as "what was on disk" a state without it (seed 65516 of the states tester).
- [ ] Server: `say/<label>` to a label no key has is taken and recorded; a key made `read` while
  its body comes is refused as "taken back".
- [ ] Beside Git, elsewhere than Linux: the index nv hands Git for a commit is named by its path,
  so a workspace moved while a hook runs has Git commit an empty tree (`limitations.md`).

## From the sixty-fourth round

- [ ] Snapshots and restores: `nv restore <dir> pushed` cut short never names the id it set
  aside; after a restore cut short the watcher reports what the restore wrote as writes; a mark
  may be given a name that looks like a checkpoint's.
- [ ] Beside Git: two seeds of the tester (20000, 16010) stuck after the ref moved before a
  finishing run, and one (15008) asking for a settling already committed, not reduced. `git
  rebase --abort` is advised where it does nothing; the settling documentation and what a push
  folds disagree; "cannot be merged as text" is said of a directory nv does not track; a finishing
  restore's message speaks of a sync.
- [ ] Many writers: `nv git branch -D` of a branch another workspace on the store has checked
  out is done, where Git refuses one checked out in another worktree; `nv git rev-parse HEAD^0`
  is refused in words not Git's.
- [ ] Server: the server's test "an answer to since is made as
  it is read" fails here on its memory bound (23–26 MB against 12 MB), with or without the
  sixty-fourth round's changes: not looked into.

## From the sixty-third round

- [ ] Beside Git: a pipe put where a sync writes is named in words meant for an unreadable file;
  `nv hook claude` during a sync reports nothing; a Git move while files are placed leaves its
  note to the next command.
- [ ] Many writers: a sync after `git switch` to a branch and `nv remote` takes the older branch
  for a commit to make again; a raw `git commit` made while `nv fork` copies goes with the fork
  uncounted; seed 7655 of the writers' tester, not reduced.
- [ ] A save that is a copy of another file, taken out by a restore killed just after its
  exchange, is dropped by the next command as content the store has (`limitations.md`).

## From the sixty-second round

- [ ] Beside Git, a `git commit` made while a sync wrote puts back as Git's commit has them the
  files the sync wrote of the ref's and the workspace had not changed. A file the ref changed and
  the workspace had also edited, not committed, stays as the sync merged it: the ref's change
  sits in it as one of the workspace's, and the next commit publishes it so.
- [ ] A file nv does not track, standing where the ref brings one, is refused by a sync. In the
  catching-up after a push that landed it is too late to refuse, and the file is merged with the
  ref's or set beside it as before.
- [ ] Beside Git, `git mv` of a file while a sync wrote is said to be a save made meanwhile.
  After a `git switch` during a sync, a commit on that branch and a switch back, `nv status`
  shows the ref's files as modified until the next sync.
- [ ] Many writers: forks are refused where the workspace has commits not pushed, and the
  parent's commits are not the fork's to go to; a `nv checkout` of a store at a branch that
  holds another workspace's commits not pushed is not, and its `reset --soft` and commit can put
  back what the other took off the ref (Git does the same).
- [ ] A fork fails for good where `.nv/aside` holds a file nv may not read, which nv itself moved
  there. A directory exchanged back removes the empty directories it looked through before it
  found a file. A file taken out by a killed command and already kept as a state is said to be
  not yet kept.
- [ ] Not reproduced: an edit in place that puts back a file's size and time in the microseconds
  between a restore's last look and its exchange is taken as unchanged (`same_but_renamed` does
  not look at the change time).
- [ ] Not reproduced: `nv hook claude` taking about 7 s, and `before-sync` without a write the
  hook had reported, in two seeds of the beside-Git tester; and twelve of its runs in which nv
  and the twin did not agree in the end, not looked into.

## From the sixty-first round

- [ ] Server: a push's cost follows how many distinct directories its paths are in. 50,000 paths
  spread over 800,000 directories held another repository's requests 8 to 16 s. And 32 read-only
  `since` calls at once held others 12 to 20 s. Neither should hold a repository nobody wrote.
- [ ] Server: a check's "again" from another checker was taken after the recorder's key was taken
  back. It should be refused as the recorder's own would be.
- [ ] Between writers: after `nv git reset --soft` or `--hard` below synced commits, a later
  `nv git merge` of the ref's commits is taken as this workspace's own work and its push can put
  back what the ref removed (the safe range refuses the reset's restore, not the merge). The
  push's advice names `--flatten`, which the server refuses for such a ref.
- [ ] `nv team scope` given `refs/heads/main` makes a ref of that name, and `./main` is taken as
  a name; a path named twice is counted twice.
- [ ] What a killed command left in `.nv/aside` has the file's name but not its path, and no
  command lists it.
- [ ] Not reproduced: a save in the window of `nv git rm` or `nv git mv` with no Git beside them.

## From the sixtieth round

- [ ] Server: a union push of 1,000 paths 500 directories deep holds the server 11 to 13 s
  (0.7 to 1.3 s at depth 3; the cost grows with depth), and a plain push one commit behind
  pays the depth too (1,990 paths 500 deep: 1.8 s at the tip, 9.1 s one behind). The same push
  sent four times at once while the first is still being worked is worked four times (50 s for
  the union one) and lands once. A push sent again while its first copy is at work should wait
  for that copy's answer, and walking a deep path should not cost its depth once per path.
- [ ] Beside Git, with `ident` or a smudge filter (`*.txt ident`), nv takes the converted bytes
  on disk for an edit (`nv status` lists `M f.txt` where `git status` is clean), and a sync over
  another's change to the file writes conflict markers into a file this workspace never changed.
  `git pull` writes the other's version cleanly.
- [ ] Beside Git, in a sparse checkout that leaves `d/` out, a sync of another's change to
  `d/c` writes `d/c` and takes its skip-worktree bit off, and says it was "removed here since
  the sync was cut short", which it was not: following that advice would publish a removal.
  `git pull` keeps `d/c` out.
- [ ] After `nv sync` and `nv restore before-sync`, a commit the sync brought is in the store
  but not found by its Git id (`nv git cat-file -t`, `rev-parse`), unless it was looked up
  before the undo.
- [ ] Minor: `nv restore . before-sync` beside Git resets the staging of a file the sync changed
  and the user then staged (its content is kept as `before-undo`); a raw `git commit` during a
  sync leaves one `nv-kept-*` branch each time, which pile up; a commit already pushed and then
  amended with Git is pushed on top of the first, where Git refuses; a restore into a directory
  that is `chmod 555` says its files are "not recorded"; `nv status` says nothing of a half-done
  `nv git reset --hard` (`nv git status` does); `nv git commit` with no Git beside it commits
  `README` and `readme` together, which `nv commit` refuses.

## From the fifty-ninth round

- [ ] A fork lists what is not tracked only in the directories the index knows: a file made or
  moved, while the fork copies, into a directory nothing tracked is in (`u/` made a second
  before) is in the fork but not in its list of writes, and `commit --recorded` there leaves it
  out (and publishes a file moved into it as removed). A walking `status` or `commit` finds it.
- [ ] `nv log` of a fork of a workspace with no commit names the fork as `0000…`, which
  `restore` does not take; after a torn end of the segment is cut, the log repeats one snapshot
  id, so `~1` is the state `~0` is; `nv checkout` into a store's `refs/` or `.nv/` is taken; a
  pushed `restore` or `before-sync` stopped by a directory that cannot be written says the file
  was "not recorded".
- [ ] Beside Git, after `git pull` of a commit that removed a file, `nv sync` over a later push
  that adds it back is refused as if this workspace changed it, which it never did.
- [ ] A push killed right after the server answered, into a path another declared, is told
  "nothing to push" when sent again, and never names the declaration. `nv team provenance` takes
  only nv ids, where a push says Git's.
- [ ] Server: `events/all` from a cursor before more than 32 MiB of events (declarations carry
  every path they declare: about 140 re-declarations of 256 long paths) is refused with workerd's
  own words, for every reader, and each refusal costs about a second and 150 MB; `scope/<ref>`
  meets the same bound with about 130 labels of 256 long paths. Events should be answered in
  pages, as a log is.
- [ ] Server: a push whose stored answer (the notes of another label's declaration it went into,
  or a signed commit's copy kept as it was sent) passes SQLite's bound for one value (8 to 10 MB
  locally; deployed Durable Objects say 2 MB) is refused 400 with `SQLITE_TOOBIG`, and nothing
  lands; the same push with nothing declared, or unsigned, lands. Such values should be kept in
  parts, or in the bucket.
- [ ] Server, minor: `say` with bytes that are not UTF-8 is answered in the runtime's words;
  `say` to a label not granted is taken; the answer to a push sent again carries the commits'
  bytes the first did not (same status and ids); `head` and `FETCH_HEAD` are taken as ref names
  where `HEAD` is refused.

## From the fifty-eighth round

- [ ] In a fork (`nv fork`, `nv git switch -c f1`, then `nv remote`), `nv git switch` back to a
  branch is refused as at commits this workspace did not make, though it made them. `nv restore
  <dir> <state>` gets there. (A clone given the same ref again with `nv remote` keeps where it
  stands since the fifty-ninth round.)
- [ ] Beside Git, an edit nv recorded and Git then undid (`git checkout -- d2/y`), followed by a
  sparse checkout that leaves `d2/` out, is still taken by nv as the edit: `nv status` lists
  `M d2/y` and every `nv commit` is refused naming it. Widening the sparse checkout, or
  `nv restore <dir> base`, gets past it.
- [ ] An untracked file named `.NV`, `.Nv` or `.nv.` anywhere stops every look over the tree
  (snapshot, commit, restore, the hook, the watcher) until it goes; one Git committed is left
  out and the rest goes on. An untracked one should be left out the same way.
- [ ] Server, minor: `say` with no candidate and an empty body is taken; `events` with a cursor
  past the end is answered 200.

## From the fifty-seventh round

- [ ] A sync that takes back on the ref what a commit made again in place of a pushed one does
  not have names the files it takes back whole (`x.txt`), not a line it takes out of a file both
  have (`LA` of `a.txt`, after `nv git reset --hard HEAD~1` over a commit heard as pushed). The
  line is gone from the ref as the writer asked; the message should name `a.txt` too.
- [ ] `nv record` given a list with one path whose name is not UTF-8 refuses the whole list,
  not that path alone.
- [ ] `nv fork <dir>` where `<dir>` is inside the workspace fails on the workspace's lock rather
  than saying it cannot be inside; `nv checkout` into a directory inside a workspace is taken.
- [ ] Server, minor: a pin through two levels of `promoted` refs is refused with the message of
  one level; an `events` cursor of `-1` is answered 200; the 1,000 paths a `merge=union` list
  may hold is not documented.
- [ ] What a push holds the server for follows the bytes of its paths, not their number: 100,000
  paths of one 255-byte part each (a body of 30 MB) held the local server's other requests for
  12 to 15 s. A bound on a push's path bytes, as on its parts, would keep it to what 100,000
  paths take.

## From the fifty-first round

- [ ] `nv checkout` of a snapshot makes a workspace that stands on the snapshot as a commit, and
  a push from it publishes the snapshot. A store does not say which of its commits are snapshots:
  the checkout should stand on the commit the state was recorded on, with the state's files as
  changes not committed.
- [ ] Beside Git, a commit made and undone with Git (`git commit`, then `git reset HEAD~1`) with
  no nv command in between is not seen: HEAD is where nv last saw it, and the file is a new file
  to nv, published by the next `nv commit`. Git's reflog says it was there.
- [ ] Beside Git, a file whose name has a newline cannot be noted as one Git stopped tracking
  (`.nv/git-untracked` is a rules file), and a plain `nv commit` publishes it again.

## From the fiftieth round

- [ ] Seen once and not again in 200 tries: a killed `nv checkout` left a whole directory without
  its `.nv/checked-out-as`, and a second checkout of the same commit there was refused as "there
  already" rather than finished.

## From the forty-ninth round

- [ ] A restore killed part way, then a file written under a directory the state makes a file:
  finishing the restore refuses, naming that file, and nothing records it until the restore is
  finished. The refusal says to move it out and put it back; a restore that finishes could
  instead keep the file under the state it leaves, as it keeps an edit to a file it wrote.

## From the forty-eighth round

- [ ] Beside Git, a file a removed `eol` rule leaves with CRLF is changed to Git (`git status`
  says `M`) and not to nv: `nv status`, `nv since` and `nv commit` say nothing differs, and no
  note says why. Nothing is lost; restores are refused by `converted-once`.
- [ ] Two `nv watch --start` at once: one fails ("the watcher ended as it started"), and once a
  watcher was said to be running as a process with no id. The `--recorded` commands walk then.

## From the forty-seventh round

- [ ] `~0` is not the newest recorded state after a restore: mark `one`, edit and snapshot,
  `restore one`, `snapshot` (nothing changed), edit, `restore '~0'` gives the state from before
  the restore, not `one`. Nothing is lost (the edit is kept under an id), and "restores are not
  counted" says as much, but it surprises one who has just taken a snapshot.

## From the forty-sixth round

- [ ] Seen once, not made again in two scripts of 60 to 80 kills each (seed 223 of the many-writers tester): after a
  concurrent `nv sync` was killed, `s0.txt` held only its first line. The edit made then and
  the finishing sync left the ref's and the workspace's own lines out of the file; `restore
  before-sync` gave back the file from before the kill, and the edit only under `before-undo`.
  A sync writes merged files whole (through `.nv/writing` and a rename), so how the file came
  to have one line is not known.
- [ ] `git rm --cached` of a file that a rule also ignores: `nv status` and the states nv
  records said different things of it (beside Git, minor).

## From the fifty-sixth round

- [ ] Server, minor: `say` to a label no key has is taken; a `say` body that is not UTF-8 is
  answered in the runtime's words; an `events` cursor past the end is answered 200 with
  nothing; `DELETE` of a declaration on a ref no push can start answers 204; a pin to a ref
  with no `promoted` rule is not documented; a body sent to an operation that takes none is
  read and passed over; a carriage return in a declared path is taken.
- [ ] The Cost table says what a push costs per path; it is per part of a path too (a million at
  most), measured on node only.

## From the fifty-fifth round

- [ ] Seen once, not made again by probes of killed settling commits at many delays (seed 41 of
  the many-writers tester): a settling `nv commit` with no message was killed, the workspace
  went on taking `nv commit <msg>` while `nv git` said a pull --rebase had stopped, and
  `nv git commit -m` then completed the held commit; the next sync put it beneath the later
  commits, and one of the writer's own committed lines left the disk and the ref. In a related
  probe, `nv git commit -m` during a stopped sync folded a held commit's content into the new
  commit and dropped its message.

## From the forty-fourth round

- [ ] Wording: an `nv commit` beside Git that loses to a slow `git commit` of a person's ends
  "Git's index is as it was:" with nothing after the colon.
- [ ] Wording: a settling `nv commit <dir>` killed after it committed, run again, says "a
  commit needs a message" where nothing is left to commit; a clone killed after it printed
  its result, run again, says the directory "is not an empty directory", though it is a
  whole workspace.

## From the seventeenth round

- [ ] Directories left empty: nv removed them where Git leaves them, in two runs of a random
  tester (G6, seeds 76 and 142). Not made again: `mv`, `rm`, `rm --cached`, a merge and a
  fast-forward, `checkout -- .`, `restore`, `switch` and `reset --hard` leave the same
  directories as Git (mizchi/newvcs#58). The tester's scripts are gone.
- [ ] `nv verify` once said "a parent without a git id" on a fork with hard-linked logs, not
  reproduced (Y3).

## From dogfooding

Three agents did real work on this repository with nv as their only version control (two on
workspaces of a local server's ref, one beside Git); what they found and what was fixed is in
`docs/review-history.md` under "Dogfooding". Not fixed yet:

- [ ] `nv git blame` takes `-L` only once and only as numbers (not `/re/` or `:<funcname>`, which
  need Git's regular expressions and its function-name rules; refused with 125).

## From the thirteenth round

Found by the thirteenth round of independent review and not fixed yet (the rest is fixed and
listed in `docs/review-history.md` under "The thirteenth round"). The reproductions are scripts against the
binary; each item gets a failing test or Git case before its fix.

### Differs from Git (`nv git`)

- [ ] `add` of a file the index has, under a directory ignored since: Git 2.43 stages it and
  then exits 1, naming the directory as ignored; nv stages it and exits 0. Not copied until it is
  seen on a newer Git too (the CI's): it reads as something Git may stop doing.
- [ ] `ls-tree <rev>:<path>` of a path the revision does not have: Git says "fatal: Not a valid
  object name HEAD:nosuch", nv says what `rev-parse` says there ("fatal: path 'nosuch' does not
  exist in 'HEAD'"). Both exit 128. Found comparing outputs for mizchi/newvcs#57; no case yet.
- [ ] Speed, on 5,000 files and 43 commits (`docs/performance.md`, "`nv git` against Git on the
  same commands", tmpfs, 4-core Linux VM): `ls-tree -r` 5.5 ms against Git's 4.3, `switch` that
  writes 2,000 files 44.6 against 39.2, `reset --hard` 41.6 against 29.5, `show --stat` 3.2
  against 2.7. What is left of the writes is what Git does not do: each cached copy read and
  hashed before it is cloned, each file made under another name and renamed, a look after the
  rename for the index, and the check for untracked files before anything is written; of
  `ls-tree`, reading each directory, hashing it and checking each name.

- [ ] On a file system that folds case (seen on macOS in CI, case 69 as first written): `git add
  .GITMODULES` of a link `.gitmodules` exits 0 there, where nv refuses it. Not looked into
  further: no such file system was at hand. (An entry `.GIT` is now passed over where names fold, as
  Git passes it over, and the rest of its directory is added; checked against Git by a test
  that runs on macOS, with a `.GIT` that names no repository. One that names a repository Git
  can open has not been compared.)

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
  Git's 2.3–2.4, which is what starting nv takes over starting Git. `ls-tree -r HEAD` 10.3 ms
  against 8.7 on 19,600 files in 1,400 directories (16.0 before mizchi/newvcs#57).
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

## Differs from Git (output, exit codes)

Nothing known: case 33 covers what was found, and everything listed before is fixed.

## Smaller

- [ ] (unconfirmed) A push after an unheard push answered "0 commits taken" with exit 0 once.
  (What was seen of killed restores is what the restore's note now finishes.)

## Speed (oxc, 4-core Linux VM; see ["Tuning on Linux"](docs/performance.md#tuning-on-linux) )

- [ ] Publishing beside Git: `nv commit --recorded` 46 ms against `git commit -qam` 26–28 on a
  generated tree of 17,000 files, 43 against 29 on oxc (`docs/performance.md`). What is left is
  two processes (nv for the commit's step, and Git's `log` to read the commit back, whose order
  of changes an nv id depends on) and nv's own look at what was reported.
- [ ] `nv git diff --stat` 13.3–13.5 ms against Git's 11.0–13.0 on the generated tree (it was
  19.7 against 14.2 on oxc before): what is left is a stat of every tracked file.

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
