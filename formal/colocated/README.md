# A model of committing beside Git

`Colocated.tla` follows the code of `src/colocated.rs` that publishes a commit where Git shares
the directory: `commit`, the detached `publish_step`, `bring_index_up` and the `follow` every
command runs first. Unlike `formal/stop`, it is a copy of the code, step by step, not a design
written first. Git is an actor of its own, and the developer runs Git commands at any moment
while nv publishes.

AGENTS.md is the specification:

- "If no commit comes of publishing, Git's index was never changed."
- "leaves the user's staging the user's".
- "nothing either side committed is dropped".
- "A process killed at any moment leaves what was, or what was meant."

## What is in it

- **Git's repository.** Commits, the branch HEAD is on, Git's index, the files, and
  `.git/index.lock` (free, nv's, or a Git of the developer's).
- **Three paths.**
  - `a` is the agent's. nv's `k`th command writes it as `k` before it commits.
  - `s` is the developer's to stage. nv has recorded no change to it.
  - `q` is what a `git merge` of a side branch brings.
- **nv's files.**
  - its copy of the index, and the lock its Git holds on that copy;
  - `.nv/git-publishing` (`note`), `.nv/git-published` (`pubd`), and `.nv/git-synced` (`point`);
  - the commits nv logged as the workspace's own.
- **Four processes.** Each step of a process is one system call, or one Git command that is
  atomic to the others.
  - **nv's command (`CmdStep`).**
    - `follow`: wait, let go of a lock, clear the copies, `repair`, take in Git's moves.
    - Then, for `nv commit`:
      1. `locked`;
      2. the step lock and `repair`;
      3. `hold_index`;
      4. the copy;
      5. the note;
      6. `git add` into the copy;
      7. the step is spawned and waited for;
      8. `let_go_of_index`;
      9. HEAD is read again, then `repair`, `take_in` and `log_commits`.
  - **The step (`StepStep`).**
    - It waits for its Git and reads HEAD.
    - In "all" mode, it renames the copy over Git's index.
    - Otherwise it runs `bring_index_up(dir, true, true)`: it reads, then writes on a copy renamed
      into place, then lets go. The design before round 19 is modelled too: it let go first, then
      ran a `git reset` that takes the lock itself.
  - **The step's Git (`GitStep`)**, a `git commit` with `GIT_INDEX_FILE` set to nv's copy:
    1. it reads HEAD and locks the copy;
    2. a hook may refuse;
    3. it moves the branch by compare-and-swap;
    4. it renames the copy's lock over the copy.
    - A copy that has gone is an empty index. `git commit --include` of an empty index commits an
      empty tree. Git 2.43 was seen to do this.
  - **The developer (`DevStep`):**
    - `git add a`, `git add s`: these take the lock and give it back in one step.
    - `git commit`: it takes the lock and reads HEAD. Later it moves the branch only if HEAD is
      still where it read it, then gives the lock back.
    - `git reset --soft HEAD~`: it takes no lock, as Git 2.43 does.
    - `git merge side`: it is refused when anything is staged, as ort does.
- **Kills (`Kill`).** nv's command, the step, or the step's Git is killed at any step.
  - What the process wrote stays. That includes `.git/index.lock`, because it is a file.
  - The step's flock goes with the step.
  - The developer's Git is not killed (see "What is not modelled").

## What must hold

| Invariant | What it says | From AGENTS.md |
| --- | --- | --- |
| `NoCommitNoChange` | with no nv process alive and no commit of nv's made, Git's index is what the developer's commands made it | "If no commit comes of publishing, Git's index was never changed" |
| `StagingKept` | whenever the lock is free, Git's index has what the developer staged, for every path not nv's | "leaves the user's staging the user's" |
| `IndexUp` | whenever the lock is free, Git's index does not hold an older `a` than HEAD has, which the developer's next `git commit` would publish | "nothing either side committed is dropped" |
| `NoUndo` | no commit of the developer's takes `a` back to an older write than its parent had | the same, as it is seen in history |
| `NvCommitIsNvs` | nv's commit takes, for every path not nv's, what one of these has: its parent, the commit HEAD was on as nv copied the index, or the commit HEAD was on as nv read where Git was | the staging stays the user's; it does not leave in nv's commit |
| `OwnIsOwn` | what nv logs as the workspace's own is a commit nv made | "What a workspace published is its own" (and nothing else is) |
| `OwnKnown` | a command that ended knows every commit of nv's on the branch as its own | "What a workspace published is its own, wherever it is found" |

`ghost` is Git's index as the developer's commands would have it, with nv's commit applied at
the moment it landed, as one `git commit` of `a`.

`MC.tla` has eleven probes. Each one names a state the invariants are about, so that a run can
show the state is reached:

- nv's commit is made;
- two of nv's commits are made;
- a commit of the developer's is made on nv's;
- nv's commit is made on a commit other than where it began;
- the step is killed holding the lock with a commit made;
- the step's Git outlives the step;
- a refusal is followed by a command that ends;
- nv's commit is logged as nv's own;
- a command ends after nv's commit;
- `follow` takes in a noted commit;
- the step brings the index up with something staged.

## Design choices

`Design` names the choices. Six are in the code as it is:

| Choice | What it is | Round |
| --- | --- | --- |
| `own-index` | the commit is built in a copy of Git's index | 16 |
| `hold-lock` | nv holds `.git/index.lock` from before the copy until the index is the commit's | 18 |
| `written-check` | the step renames its copy over Git's index only if its Git wrote the copy whole | 17 |
| `held-up` | the step brings the index up on a copy renamed into place while it holds the lock, then lets go | 19 |
| `wait-git` | `follow` waits for the Git a killed step started, while that Git holds nv's copy | 18 |
| `published` | the step notes the commit it made, for whoever lives to take it in | 16 |

Five are proposed by this model. Each closes a counterexample, and each of those counterexamples
was reproduced against nv (see "Bugs found"):

| Choice | What it is |
| --- | --- |
| `staged-locked` | whether the developer has anything staged is read once the lock is held (of the copy, with HEAD read on either side of it), not before |
| `repair-held` | a command that finds nv's lock left behind with a commit made brings the index up before it lets go of the lock, in `commit` (after the step) and in `follow` |
| `knows-commit` | the step takes for nv's the commit its own Git made, by its id, and no other move of HEAD; `commit` reads that from the published note, not from HEAD |
| `wait-git-alive` | `follow` waits for the step's Git while that Git lives, not only while it holds the copy's lock |
| `follow-line` | `follow` takes a commit the published note names, when that commit is on the branch, as nv's, whatever it was made on, not only when it was made on `point` |

## Results

Every number below is from a run of idealis on this machine, a 4-core Linux VM. Some runs
shared the machine with other runs, so their times are only indicative.

| Configuration | Bounds | Result |
| --- | --- | --- |
| `Full` | two `nv commit`s; three developer commands of every kind; two kills; hook refusals; all eleven choices | holds: 353,986 states, depth 54, 13 s |
| `Deep` | as Full, four developer commands, three kills | holds: 2,469,251 states, depth 56, 83 s (2 workers) |
| `Deeper` (not checked in) | as Full, five developer commands, three kills | holds: 8,795,806 states, depth 57, 347 s |
| `Round19` | `nv commit` then a look; `git add s`, `git commit`; no kills; the code's six choices | holds: 240 states, depth 32 |
| `Code` | as Full, the code's six choices only | breaks `NvCommitIsNvs` in 16 steps (F1) |

None of these is a proof for unbounded runs. Deeper bounds were not tried.

Each choice left out of `Full` breaks an invariant. The whole of `check.sh` took 29 s:

| Left out | Broken |
| --- | --- |
| `own-index` | `NoCommitNoChange` (11 steps) |
| `hold-lock` | `IndexUp` (15 steps) |
| `written-check` | `IndexUp` (22 steps) |
| `held-up` | `IndexUp` (19 steps) |
| `wait-git` | `NvCommitIsNvs` (19 steps) |
| `published` | `OwnKnown` (20 steps) |
| `staged-locked` | `NvCommitIsNvs` (16 steps) |
| `repair-held` | `IndexUp` (19 steps) |
| `knows-commit` | `OwnIsOwn` (17 steps) |
| `follow-line` | `OwnKnown` (26 steps) |
| `wait-git-alive` | `NvCommitIsNvs` (19 steps) |

`Round19` checks only `StagingKept`, `IndexUp` and `NoUndo`, with no kills and no refusals.

- Without `held-up`, it breaks `IndexUp` in 20 steps.
- With `NoUndo` as its only invariant, it shows the developer's commit #4 taking `a` back to
  before nv's commit #3, which is round 19's finding.
- It breaks without `hold-lock` too.
- `own-index`, `written-check`, `wait-git` and `published` break nothing there. They are about
  kills and refusals, and the configuration says so (`Unexposed:`).

All eleven probes are reached.

## Checking it

```
formal/colocated/check.sh [config [choice ...]]
```

- With no argument it runs, in order:
  1. `Full`, then `Full` with each choice left out;
  2. `Round19` the same way;
  3. `Code`, which has to break;
  4. every probe.
- A configuration that says `\* Expect: violated` has to break.
- A choice named on an `\* Unexposed:` line has to break nothing.
- The exit status is the number of results that are not as stated.
- `trace.py` prints a counterexample as a story. For example:

  ```
  idealis tlc -config Code.cfg MC.tla | python3 trace.py
  ```

## Bugs found

The conformance cases are in `conformance/`. Run them with:

```
NV=<binary> conformance/run.sh
```

Each case runs a model counterexample as Git and nv commands. It prints `held` or `BROKEN: ...`.

### F1 (`staged-locked`)

**The bug.** `commit` reads whether anything is staged (`staged_in_git`) before it takes the
lock. A `git add` in that window goes into nv's "all"-mode commit, and the developer's staging of
the path is gone.

**Model trace** (Code, 16 steps):

1. `nv commit` reads "all" at `check`.
2. The developer runs `git add s`.
3. nv copies the index, which now stages `s`.
4. The step's Git commits `#3 nv on #1 [a1 s1 q0]`.

**Case:** `staged-locked.sh`.

- It pauses at `snapshot-looked`.
- It stages `s` with content that is not on disk, so nv has no change of its own to `s`.
- On nv: `BROKEN: nv's commit has a.txt s and the developer's staging of s is gone`.

### F2 (`repair-held`)

**The bug.** The step is killed after Git moved the branch and before the index is brought up.
`commit`'s `let_go_of_index` lets go of nv's lock first, and only then does `repair` bring the
index up. A `git commit` in that gap publishes the old `a`. `follow` has the same gap: it calls
`let_go_of_index` before `repair`.

**Model trace** (Full without the choice, 19 steps): the step is killed after `#3 nv`; `letgo`
frees the lock with the index still at `a0`.

**Case:** `repair-held.sh`.

- It kills the step at `publish-step-index-up`.
- Git is made slow at the repair's first command.
- On nv: `BROKEN: the developer's commit (developer) took a.txt back to before nv's commit`.

### F3 (`knows-commit`)

**The bug.** The step and `commit` take any move of HEAD away from `before` for nv's commit.
A `git reset --soft` during a slow pre-commit hook makes Git's compare-and-swap fail, and HEAD
is then elsewhere. nv prints the id of the commit HEAD was reset to as the commit it published,
logs it as the workspace's own, and the agent's change is published nowhere.

**Model trace** (17 steps): the model also finds this with no reset, from any move of HEAD
between the step's end and `commit` reading HEAD:

1. The step is killed before its Git runs.
2. The developer runs `git merge`.
3. `commit` takes the merge `#3` as its own.

**Case:** `knows-commit.sh`.

- On nv: `BROKEN: nv said it published <id> in 2155 ms, which is the commit HEAD was reset to (base)`.

### F4 (`follow-line`)

**The bug.** The developer commits after `nv commit`'s `follow` and before `hold`. nv's commit
is then made on the developer's commit, not on `point`. `nv commit` is killed while its step
runs. The next command's `follow` honours the published note only if its `before` equals `point`,
so it takes nv's commit in as Git's.

**Model trace** (26 steps): `missed`, at the second command's end.

**Case:** `follow-line.sh`.

- On nv, `nv reconcile` prints `took in Git's commits: nv is at ...`.
- It does not print "took in the commit an earlier `nv commit` made".

### F5 (`wait-git-alive`)

**The bug.** `nv commit` and its step are killed after the step started its Git and before that
Git locked nv's copy. `follow` waits for that Git only while a `git-index-publishing.*.lock`
exists (`wait_for_steps_git`), so it removes the copy. The Git then reads a missing index file,
and `git commit --include a.txt` of it commits an empty tree, which removes every file, nv's too.

**Model trace** (19 steps): `#3 nv on #1 [a9 s9 q9]` (9 is "no file").

**Case:** `wait-git-alive.sh`.

- Git is made slow to start the commit.
- On nv: `BROKEN: commit 'agent' removed every file:  2 files changed, 2 deletions(-)`.

### Results on the two builds

`run.sh` gave the same results on three runs against `nv.new`, the build with the round 19 fix:

- `held-up` held;
- the other five were `BROKEN`.

`nv.base` gave the same six results. The `held-up` case pauses at `publish-step-index-up`, a
point `nv.base` does not have. On `nv.base` it is therefore a race the developer can lose; one
run of the bare round-19 script on `nv.base` held and a later one broke.

### After the twentieth round

All six hold on the build that fixed them (`run.sh`, one run, on a 4-core Linux VM). Each has a
test in `tests/colocated.rs` that fails on the build before:

- F1: what is staged is read before Git's lock, and the index read is checked again under it; if
  Git's index changed in between, the commit is prepared again
  (`what_is_staged_while_nv_prepares_is_left_to_the_user`).
- F2: a commit the step did not live to note is found in HEAD's log by the command that started
  the step, which brings Git's index up to it.
- F3: the step finds its commit in HEAD's log, the first commit written since it began, not by
  where HEAD is (`a_head_moved_while_git_commits_is_not_taken_for_nvs_commit`).
- F4: `follow` honours the note of a published commit wherever that commit was made, if it is on
  the line Git is on (`nvs_commit_made_on_the_users_is_taken_in_as_its_own_after_a_kill`).
- F5: a killed step's Git is waited for while it lives and is the Git started for this
  workspace (`NV_PUBLISHING` in its environment), not only while it holds nv's copy
  (`the_git_a_killed_step_started_is_waited_for_before_it_reads_its_index`).

## What it lets pass

**`git reset --soft` racing nv's commit.** The reset takes no lock on the index, so holding
`.git/index.lock` cannot keep it out. This is the race:

1. The reset is made after nv copied the index and before the step's Git reads HEAD.
2. nv's commit is then made on the commit HEAD was reset to, from nv's copy.
3. That commit has what the reset left staged.

A `git commit` the developer started just after the reset would have the same. `NvCommitIsNvs`
lets it pass by allowing the commit HEAD was on as nv copied the index, which is the field `at`
of the commit.

`conformance/reset-soft-limit.sh` shows it: nv's commit on `base` has `M a.txt A b`. The case
says `BROKEN` and is not in `run.sh`'s default list. It is in `docs/limitations.md`.

## What is not modelled

- **The developer's Git killed mid-command.** A stale `index.lock` of Git's own blocks nv
  (`locked` refuses). A stale lock the developer removes by hand is not modelled.
- **Partial staging.** A file is 0 or 1, so a hunk staged out of a file is not modelled.
- **Hooks that change files or the index.** The model's hook refuses or goes on.
- **A merge, rebase, cherry-pick or revert stopped part-way.** nv refuses then (`busy`), and the
  model never stops part-way.
- **The "these" mode of `publish_step`**, which drops and swaps index entries for a commit of
  named paths.
- **`nv git` with no Git beside it.**
- **Waits running out** (`limits`): the step's Git timing out, and lock waits.
- **Case-folding file systems**, where two spellings are one file.
- **More than one nv workspace on the directory**, and more than one `nv commit` at once. The
  step lock serializes nv's commits; that is assumed, not checked.
- **What follows a move of Git's** (taking in commits, snapshots handed back). The model checks
  only which commits nv calls its own.
