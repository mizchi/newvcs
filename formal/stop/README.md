# A model of stopping, completing and undoing, with kills

`Stop.tla` says what nv means to do when writers push to and catch up with one ref, when a
catching-up stops on a file two writers changed, and when that stop is completed or undone, with
a kill possible between any two steps of any of these commands. It is the design the
implementation is held to, not a copy of the code: `formal/sync/Sync.tla` follows the code of
pushing and syncing, and found its bugs; this one is written first, checked until nothing it
must keep is broken, and then the implementation is made to do what it says, step by step, with
the same steps run on nv as the test (`conformance/`).

## What is in it

- A ref, as the server keeps it (as in `Sync.tla`): a push on the tip lands; one on an older
  commit lands rebased where no path it changes was changed since, or is refused; a push sent
  again gets the answer it got.
- Workspaces, each with what it keeps on disk: where it stands on the ref, what it committed and
  has not pushed, its files, what is staged, which files hold both versions, the stop a
  catching-up left (which commit the settling completes), what `before-sync` goes back to, and
  the notes of commands under way (an arrival, an undo, a push not heard back from).
- Commands of one write: an edit by hand, `git add`.
- Commands of several writes, each a step the model can be killed after:
  - `git commit` / `nv commit`: (with `index-ahead`) a note of what the index is to say, then
    where the workspace stands, then the index, then the note removed. The index is kept as the
    file holds it, a tree: where the workspace has moved and the index has not been written yet,
    it says the commit before as staged on the new commit, which `git commit` of it would undo;
  - an arrival (`nv sync`, `git pull --rebase`, the catching-up of a push that landed rebased):
    worked out whole, noted, a file at a time, then where the workspace stands, then the index,
    then the note removed;
  - an undo (`before-sync`, `git rebase --abort`): what is on disk recorded, noted, a file at a
    time, then the rest, then the note removed.
- A kill: what the command had in memory is gone, what it wrote stays. The next command finds a
  note and finishes from it, never from the half-written files.
- A file is two lines merged line by line, as in `Sync.tla`.

`Design` names the choices of the design. Each can be left out to see what it is for:

| Choice | What it is |
| --- | --- |
| `arrive-note` | an arrival notes where it goes before its first file, and is finished from the note |
| `undo-note` | an undo does the same |
| `keep-edits` | finished from a note, it records first a file edited since the kill |
| `keep-unstaged` | a catching-up that unstages a path the ref changed keeps what was staged |
| `staged-refuse` | a sync refuses where the ref changed a staged path |
| `head-first` | a command saves where the workspace stands before the index |
| `index-ahead` | a commit notes what the index is to say before it writes either; the next command to open the index takes the note while the workspace stands on the commit, and drops it otherwise (`INDEX_AHEAD` in `src/workspace.rs`, round 17) |

## What must hold

- `NoLostUpdate`, `OnlyCommitted`, `CommittedWins`, `NoConflictWithSelf`, `LandsOnce`: as in
  `Sync.tla`; `CommittedWins` counts the index as somewhere a commit is still with its writer.
- `WhatWasOrWhatWasMeant`: a command killed with no note to finish it from has left the
  workspace as it was before the command, or as the command meant to leave it. The index is
  compared by the tree it says a commit would have, read through a commit's `index-ahead` note
  where one is left.
- `NoWriteLost`: no write is lost. Each is in its writer's files, index or commits not pushed,
  in a commit, kept under an id, or replaced by its writer or by someone who saw it.

## Checking it

```
formal/stop/check.sh [config [choice ...]]
```

runs a configuration (`Core` when none is named) with the design as it is, where nothing may be
broken, and once with each choice left out (all of them when none is named), where something
has to be broken: a choice that breaks nothing when it is left out is either not needed or not
reached by the configuration. It needs `idealis` (a TLA+ checker in Rust); TLC would do as well.

| Configuration | What it covers | States |
| --- | --- | --- |
| `Core` | one file, `a` and `b` writing it, two kills | 82,837, depth 67, 46 minutes (before `index-ahead`: 76,712, 15 minutes) |
| `Staged` | two files, one staged and one not, so that a catching-up unstages; no kills | 226,494, 56 minutes |

`Core` breaks without each of these:

- `arrive-note` and `undo-note` break `WhatWasOrWhatWasMeant` (683 and 4,095 states);
- `keep-edits` breaks `NoWriteLost` (1,806 states);
- `head-first` breaks `WhatWasOrWhatWasMeant` (75 states): the index is written first, and the
  commit is killed;
- `index-ahead` breaks `WhatWasOrWhatWasMeant` (41 states, depth 4). Here `git commit -a` is
  killed between where the workspace stands and the index, and the index says the line as it was
  before the commit, staged on the commit.

`Staged` held with the whole design before `index-ahead` was added. It has not been run since.

Until `index-ahead` was added, the model kept the index as what differs from where the workspace
stands, so moving the workspace also moved the index with it. A kill between the two writes then
left an index that said "no change". The seventeenth round's finding, the index left saying the
commit before, could not be seen, and `head-first` looked sufficient on its own. The model now
keeps the index file as it is, and the commit writes the note that `src/workspace.rs` writes
(`INDEX_AHEAD`, then the head, then the index). The rerun of `Core` for the leave-one-outs above
did not repeat `keep-unstaged` and `staged-refuse`; their numbers below are from before.

`keep-unstaged` and `staged-refuse` break nothing in either (`Core` with `staged-refuse` left out:
80,797 states; `Staged` without `keep-unstaged`: 226,461 states, 54 minutes), and no
configuration could show them needed: what they keep is a staged copy, and a staged copy that
differs from the file differs because its writer wrote the file again since, which `NoWriteLost`
counts as the write replaced by its writer. They are there because Git refuses a pull over
what is staged, and for what staging means to a writer (what goes into the next commit), which
these invariants do not say. Saying it would be an invariant of its own: what was staged is
committed, or still staged, or taken back by the writer.

## The model as the test of nv

`StopConnect.tla` is the same design seen from one workspace, as a writer drives it: an edit of
a line, `git add`, `git commit [-a]`, `git pull --rebase` and `git rebase --abort` killed or not
at each step the design names, `git push`, and another writer pushing. After each command it says
what is to be seen: the file on disk, what a commit of the index would hold, `HEAD`'s file, how
many commits are not pushed, whether a sync stopped or left a file unsettled, which note is
left, and the ref.

`conformance/` builds the model's graph with idealis-connect, walks it at random, runs each
command with nv on a pair of fresh workspaces against a local server, and compares. nv is killed
where the model kills it through `NV_DIE_AT` (`arrive-noted`, `arrive-written`, `arrive-head`,
`undo-noted`, `undo-written`, `undo-head`, and `push-unheard` for a push that landed and was not
heard back from; `src/limits.rs`). A commit is one step in `StopConnect.tla` and is never killed
there, so the commit's own kill point (`commit-head-saved`, which `index-ahead` is for) is
checked by `Stop.tla` and by `tests/git_compat.rs`, not by this oracle. The graph is built once and cached under
`conformance/target/`. It needs idealis at `bcf018be` with `conformance/idealis-graph-labels.patch`
applied: `act` and `obs`, the variables idealis-connect reads a step's command and what it shows
from, label a step and say nothing of the state, and as variables they made a state one for each
command that reached it (the narrow model's 2,406 states were 247 once grouped). With the patch
and `IDEALIS_GRAPH_LABELS=act,obs`, which the oracle sets, idealis stores each state once and keeps
the labels on the edges: the narrow graph is the same, built in a minute where it took ten. The
graph is then the model's with as one the states nothing observed tells
apart: the coarsest partition in which every state of a class takes the same commands to the same
classes showing the same things, found by refining it until it holds. That is a bisimulation, so
every run of commands gets the observations the model gives it and no other (it takes the narrow
graph from 247 states to 181, `StopConnectOthers` from 693 to 453, `StopConnectTwice` from 414 to
153; with the commits nv keeps counted since, 156). idealis-connect takes a graph of 1,024 states and 10,000
transitions at most, and building one costs much more than its size says (the model takes about
half a second a state, all of it spread over the seventeen commands each state is tried with), so
each configuration is wide one way:

| Configuration (`CONFIG`) | What it adds | Graph | Built in |
| --- | --- | --- | --- |
| `StopConnect` | one edit of either line, one push of the other writer's, every kill point | 181 states, 2,397 transitions | a minute |
| `StopConnectOthers` | the other writer pushes twice (the ref moves while a command is cut short); killed after a note only | 453 states, 3,868 transitions | under 20 minutes |
| `StopConnectTwice` | the workspace writes line 1 twice (two commits in a chain, a staged copy that is not the file, an edit settling a line); a push killed before hearing only | 156 states, 1,174 transitions | about 50 minutes |

| `StopConnectWideNoted` | two edits of either line; killed after a note or before hearing | 1,031 states, 9,675 transitions | two and a half hours |

idealis-connect's generator takes 1,024 states and 10,000 transitions at most; the patch raises
that to 4,096 and 40,000, a bound on what it holds, not on what it checks. `StopConnectWide`,
two edits of either line with every kill point, reached idealis's bound on work after four hours
of building and has not been run. (The build times are after the arrival finished from its note
was made to work itself out again, which costs `StopConnectWideNoted` more than twice what it
did.)

```
NV=target/release/nv NV_SERVER=http://localhost:8799 CONFIG=StopConnectOthers SEED=1 \
  cargo run --release --manifest-path formal/stop/conformance/Cargo.toml -- 48
```

What it found, each fixed with a test that fails first, or the model changed where nv was right:

1. `git push` with nothing to push caught up with the ref: a command that changes nothing on the
   ref moved the files. It now says "Everything up-to-date" and leaves them.
2. A push after a sync killed once it had noted where it goes finished the sync first; the model
   refused it. nv was right (the note says where to go): the model changed.
3. A workspace that had never pushed committed, someone else pushed, and its sync was killed once
   it had noted where it goes. Finishing from the note dropped the workspace's own commit: where
   the workspace stood on the ref was worked out after the arrival, not before. Lost work.
4. `git add` was taken while a sync cut short was still to write files, and staged one of them.
   Writing commands now refuse there.
5. A sync killed after it had saved where the workspace stands and its index, with only the note
   left, was finished by nv by removing the note; the model went through its steps again and
   could be killed in them. nv was right: the model changed, for the sync and for a push.
6. At a stop, nv counts one commit not pushed (the one the stop completes, kept on the chain
   without the files held out); the model counted none. The same state, told two ways: the model
   counts the commit a stop holds. Git shows no commit there until the rebase goes on, which is
   a difference from Git, not one of this model's.
7. After a sync that left a file with both versions over an edit not committed (no stop),
   `git rebase --abort` undid the sync in nv; the model refused, taking only a stop for something
   to undo. nv's rule is the design's (an undo goes back to what was before the sync, and loses
   nothing): the model changed.
8. A sync killed after its note, the file edited by hand, then `git push`: nv finished the sync
   with the edit merged into what arrived; the model wrote the note's files over it (the design's
   `keep-edits` records it first, so nothing was lost there either). nv's rule keeps the edit
   where the writer left it: the model changed to it.
9. An undo cut short and run again with a kill after its note finished in nv: a resumed undo did
   not pass its kill point, as it writes no note again. The point is now where the note is there
   and nothing more is written, whether the undo wrote the note or is finishing from it, as an
   arrival's already was. A difference of the test, not of what nv does.
10. A sync merged an edit not committed with the ref's change to the same line, leaving both
    versions in the file, and `git commit -a` published them. `nv commit` refuses there, and so
    does the design; `nv git commit` now refuses too, with or without `-a`, staging nothing.
    Git commits such a file: here it is not Git's merge but nv's sync that left it, and a commit
    is published.
11. After a push that landed and was not heard back from, a sync killed while writing files
    finished in nv: what the ref took since was the workspace's own push, so the sync only learns
    where it stands and writes nothing. The model went through an arrival: it changed.
12. A push the server refused (the ref had moved), killed before it heard the refusal, left nv
    with a push not heard back from, which a later sync did not clear, as the push was not on
    the ref, and `git rebase --abort` then refused. The model had no such push: it refused it
    before sending. nv is right that a push not heard back from may land after the workspace
    looked: the model now sends it, and a sync clears the note only where it finds the push.
    A sync that finds only an arrival's note left goes on as any sync, as nv's does.
13. A sync killed after its note, the file edited, the arrival finished and killed again once it
    had merged the edit with what arrived, then finished once more: the second took the first's
    merge for the writer's edit and merged it again, leaving both versions within both versions.
    A resumed arrival now records first the files written since the kill, as the workspace's
    own, and is worked out again on top of them, as one begun then would be.
14. A push that landed and was not heard back from, another writer's push, and a push again: a
    workspace that had never synced asked where it stood, found its push on the ref and caught
    up; one that had synced sent the push again, and could be killed before hearing once more.
    A push after one not heard back from now asks where the workspace stands first, and knows
    the push landed once it is found on the ref.
15. An undo of a sync killed once it had written the files back, then a sync: it went ahead,
    found nothing new on the ref, and on the way forgot that the file the undo had not finished
    with was still to be settled. A sync and a push now refuse while an undo is cut short, as
    the design has them, and change nothing.
16. The push that found its landing on the ref forgot the note but not where it stood, when
    nothing else had come: `git status` went on saying the commit was not pushed. It now saves
    where the workspace stands, then drops the note.

Widened (`StopConnectOthers`, `StopConnectTwice`), the oracle found nothing more wrong in nv, and
three things wrong in the model and its driver:

17. A sync killed after its note, the ref moved again, then a sync or a push: nv finishes the
    arrival from its note and goes on to the ref's tip, as any sync; a push with nothing of its
    own to send catches up so. The model stopped where the note said: it changed.
18. The workspace's second edit of a line that a sync had left with both versions: the driver
    wrote the line on both sides of the markers. A writer writing the line writes it in their
    place, as the model has it: the driver changed.
19. A file listed as still to be settled that holds one version again (written by the writer,
    or back by an undo killed after its files): nv forgets it when asked which files are still
    to be settled, not when it is written. The driver read nv's list as a file; it now asks as a
    writer does (`git diff --name-only --diff-filter=U`), and the model shows what nv says then.

With each state stored once and the graph merged, a configuration wider both ways was built:
`StopConnectWideNoted`, two edits of either line, killed after a note or before hearing (1,057
states, 9,913 transitions; an hour). It found:

20. A commit that merges with the ref, and an edit not committed that does not: the sync stopped
    as if the commit's own change had met the ref's, and its settling would have gone into the
    commit, an edit nobody committed merged into a commit. It now stops only for the files the
    commit's change met the ref's in; the others are files with both versions over an edit not
    committed, as without the commit.
21. Two commits put on the tip: nv puts them there one by one, each with its message, where the
    model put them as one. The model now counts the commits nv keeps.
22. Of two commits, a push not heard back from landed the first: nv asks where it stands and sends
    the second alone; the model took it as landed whole or not at all. It changed.
23. An edit not committed that meets the ref's change, a sync killed after its note, another line
    edited by hand, and the sync finished: nv took the file for one it had left with both
    versions and the writer had settled since. No markers had been written; the ref's change was
    not in the file, nothing said it was still to be settled, and `git commit -a` would have taken
    the ref's change back. A file to be left with both versions and written since the kill is now
    recorded as the writer's first, like any other, and the arrival worked out again: both
    versions are there.

Where the code differs from the model: an arrival unstages the paths the ref changed before it
writes its note, where the model notes first. A kill between the two leaves those paths
unstaged with the files as they were, which is the state before the command for every command
that reads the index after it; the model does not cover it.
