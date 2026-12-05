# A model of going back

`Loss.tla` models one workspace, its store of states and commits, and a ref others push to. It
covers the ways a workspace goes back: `nv restore <state>`, `restore pushed`,
`restore before-sync`, `git reset --hard` and `git commit --amend`. It was written to find where
going back loses a write or undoes someone else's.

It follows `src/workspace.rs` as written. `restore_to` decides whether a state is somewhere to go
by walking first parents through what the workspace logged, and the model walks the same way over
the same log, so a counterexample is a list of nv commands. A restore or a setting aside can be
killed half-way (`Kills`). For a machine that goes down rather than a process killed, see
`formal/crash`.

## Configurations

| Configuration | How the workspace began |
| --- | --- |
| `Made.cfg` | it made the ref's first commit |
| `Cloned.cfg` | it cloned the ref's first commit |
| `Imported.cfg` | it imported the first commit from Git |

In each, the workspace writes one file and others push a commit that writes another.

## What nv does, and what each part is for

| Choice | What it is |
| --- | --- |
| `stands-on` | a state is somewhere to go only if its first parents reach what the workspace stands on |
| `root-made` | a state below every commit is somewhere to go only if the workspace made every commit below it |
| `sync-not-own` | what a sync arrived at is not the workspace's own |
| `stand-on` | after a restore, the workspace stands on the commit the state stood on |
| `snapshot-first` | what is on disk is recorded before a restore writes a file |
| `aside-one-write` | a setting aside is one write |
| `restore-note` | a restore leaves a note before its first file, and is finished from it |

## What must hold

- `NoLostUpdate`: a commit on the ref replaces only writes its writer saw.
- `NoUndoOfOthers`: the files hold every write of others' that the ref has below where the
  workspace stands, or a write that replaced it.
- `NoWriteLost`: every write is on disk, in the store, or was replaced by a writer who saw it.

## Running it

`check.sh` runs each configuration with the whole design, where nothing may break. Then it runs
each configuration once without each choice, where an invariant has to break.

A choice that cannot matter in a configuration is named on a line `\* Unexposed: <choice>` of
that configuration, with the reason above it. Two choices are named that way:

- `sync-not-own` would need a second first commit to tell apart from `root-made`.
- `stand-on` decides only which commit the next commit goes on. The commits gone back past are
  the workspace's own either way, so the history's shape differs and nothing else does.

No configuration shows `sync-not-own` needed: every history this model makes has one first
commit, which every state reaches, so `root-made` decides first. It would take a second first
commit (a state recorded before the workspace's first commit, then a sync to a ref that does not
have it) to tell the two apart, and the model does not make one. nv keeps the check for that
history; this model does not show it is needed.

Anything else counts against the run: a configuration that breaks, an omission that breaks
nothing, or a run idealis did not finish.

Measured on this VM with `check.sh Made Cloned`:

| | Whole design | Without |
| --- | --- | --- |
| Made | 1,360,721 states, nothing broken | `stands-on`, `root-made`, `aside-one-write`, `restore-note`: `NoUndoOfOthers`; `snapshot-first`: `NoWriteLost` |
| Cloned | 1,197,142 states, nothing broken | the same |

Made takes about 20 minutes and Cloned about 45. Imported has not finished a run on this VM yet.
