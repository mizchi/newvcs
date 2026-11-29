# A model of stopping, completing and undoing, with kills

`Stop.tla` says what nv means to do when writers push to and catch up with one ref, when a
catching-up stops on a file two writers changed, and when that stop is completed or undone, with
a kill possible between any two steps of any of these commands. It is the design the
implementation is held to, not a copy of the code: `formal/sync/Sync.tla` follows the code of
pushing and syncing, and found its bugs; this one is written first, checked until nothing it
must keep is broken, and then the implementation is made to do what it says, step by step, with
the same steps run on nv as the test (`conformance/`, to come).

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
  - `git commit` / `nv commit`: where the workspace stands, then the index;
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

## What must hold

- `NoLostUpdate`, `OnlyCommitted`, `CommittedWins`, `NoConflictWithSelf`, `LandsOnce`: as in
  `Sync.tla`; `CommittedWins` counts the index as somewhere a commit is still with its writer.
- `WhatWasOrWhatWasMeant`: a command killed with no note to finish it from has left the
  workspace as it was before the command, or as the command meant to leave it. The index is
  compared by the tree it says a commit would have.
- `NoWriteLost`: no write is lost. Each is in its writer's files, index or commits not pushed,
  in a commit, kept under an id, or replaced by its writer or by someone who saw it.

## Checking it

```
formal/stop/check.sh
```

(to come) runs each configuration with the design as it is, where nothing may be broken, and
once with each choice left out, where the invariant it is for has to be broken.
