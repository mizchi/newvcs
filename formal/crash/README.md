# A model of a machine that goes down

`formal/stop`, `formal/sync` and `formal/loss` take a kill: the process is gone, and everything a
system call it finished did is there. `Crash.tla` takes the machine going down instead, so that
what the kernel had not written back is lost, or is on the disk in another order than it was
made. It is checked with idealis (`check.sh`) on three file systems:

| `FS` | What it keeps |
| --- | --- |
| `kill` | everything: a process killed, the machine up |
| `ordered` | ext4, `data=ordered`, delayed allocation. Renames and removals reach the disk in the order they were made (the journal). What is appended to a file goes when its blocks are given, and may come after a later rename. A rename over a file carries the new file's data (`auto_da_alloc`); a rename to a name that was free does not, and may leave the name on an empty file |
| `weak` | APFS without `F_FULLFSYNC`, or POSIX at its weakest: each file in its own order, no order between files, any file renamed into place possibly empty |

`tools/crash-states.py` asks the same question of the binary: it records one command under
strace, builds the states a crash could leave under the same three models, and runs nv on each.
The model says which fixes are needed and why; the explorer finds what the model left out. Each
has found something the other had not (below).

## What is in it

One workspace and its store: `seg` (the records), `roots` (the log of states), the file that says
where the workspace stands (`ws`: head, base, pushed) and its copy (`kept`), the notes of a push
not heard back from and of a restore under way, two files of the user's (one not there at
first), and a server that is durable when it answers. Commands: an edit, `snapshot`, `commit`,
`push`, `restore`, and the next command finishing a restore whose note a crash left
(`restore_noted`). The kernel writes back one operation at a time, as the file system allows;
`fsync` makes a file's operations durable (on `ordered`, it commits the journal, and every
earlier operation goes with it). A crash keeps the disk, with any file renamed into place whose
data had not followed left empty.

`Design` names nv's choices. Each can be left out to see what it is for:

| Choice | What it is | In the code |
| --- | --- | --- |
| `sync-seg` | a commit, and what a restore recorded, durable before anything names it | `Store::durable`, `Workspace::log_commits` |
| `sync-note` | a note durable before what it guards is done | `write_durable` of `.nv/pushing`, `.nv/restoring`, `.nv/arriving` |
| `sync-files` | the files a restore or a sync wrote durable before the workspace says it is there | `sync_written` |
| `keep-ws` | where the workspace stands durable at a commit, push, sync or restore, with a copy kept; a file left empty is read from the copy | `Workspace::save_durable`, `workspace.kept`, `Workspace::open` |
| `recover` | a workspace that names a state the store lost goes back to its last commit kept, its files as they are | `workspace::lost_to_a_crash` |
| `sync-snap` | every snapshot durable too | not done: recording would cost a sync |
| `sync-ws`, `sync-whole` | the workspace's file, or every file of nv's own it replaces whole (the notes too), synced at every change | not done |

## What must hold

- `NothingNamedIsMissing`: the workspace's file says where it stands, and the head, base,
  pushed, the notes and every commit the log names are in the store. The log may name a
  snapshot the crash lost (`nv log` lists it, and going there is refused).
- `NoEditLost`: a write of the user's that reached the disk is on the disk still, or in a state
  the store has.
- `NoHalfRestoreUnnoted`: files a restore wrote are noted, by the restore's note or by the
  workspace standing where the restore went: else the next snapshot takes them for an edit.
- `NoOwnWriteLost`: a file a restore wrote is on the disk if the workspace's file that says
  the restore was done is, and its note is gone.
- `NoPushForgotten`: a push the server took is known to the workspace, or noted as not heard
  back from.

## What it says

`MAXOBJS=3 MAXEDITS=1 MAXRESTORES=2 T=3000 sh check.sh FS 'DESIGN'`, on this VM:

| | `ordered` | `weak` |
| --- | --- | --- |
| nv's design | holds (26,282 states) | holds (34,158 states) |
| without `sync-seg` | `NothingNamedIsMissing` | `NothingNamedIsMissing` |
| without `sync-note` | `NoHalfRestoreUnnoted` | `NoHalfRestoreUnnoted` |
| without `sync-files` | `NoOwnWriteLost` | `NoOwnWriteLost` |
| without `keep-ws` | holds | `NothingNamedIsMissing` |
| without `recover` | `NothingNamedIsMissing` | `NothingNamedIsMissing` |

`keep-ws` is for the weak file system only: on ext4 a rename over the workspace's file carries its
data, and renames keep their order.

At four objects, two edits and two restores (`MAXOBJS=4 MAXEDITS=2 MAXRESTORES=2 T=7000`), where
the forgotten push below was found, nv's design holds on `weak` (3,689,406 states, 24 minutes on
this VM). The same bound on `ordered` had not finished after more than an hour and a half.

## What each found

- The first version had every file of the user's there from the start, and so found that the
  files a restore wrote needed no sync on ext4. The explorer found a file a sync made new left
  empty after a crash: a rename to a free name carries no data. The model now has a file that is
  not there at first (`fresh`), and a file a journal commit took to the disk without its data
  counts as lost.
- The model, given the weak file system, found the workspace's file left empty and nothing to
  read instead (`keep-ws`). The explorer then found what the model has no index to see: the
  index's log on the disk and the workspace's file that named its snapshot not, so that an edit
  the index vouched for was taken for unchanged (an index of another boot is made the head's
  again), and `nv status`, which opened no store, listing against it.
- Given the next command finishing a restore whose note a crash left, the model found it
  writing over a version of a file that reached the disk and that no state held (two writes, the
  second recorded and not on the disk, a restore cut short). nv records such a file first, on
  what the restore went from, which its note names; the model's note did not name it, and does
  now.
- At four objects and two edits, on the weak file system, the model found a push forgotten: the
  copy of the workspace's file was renamed into place after the sync of the directory that made
  the workspace's file durable, so its name was not; a later snapshot left the workspace's file
  empty, and the copy read instead was from before the push. The copy is written first now. (The
  model took a directory's sync to be of one file until then; it is of every rename in `.nv`.)
- The explorer found a sync whose note of where `before-sync` goes back to named a snapshot not
  yet durable, and an arrival that removed its note before the workspace's file was on the disk.

## Limits

- One workspace and one server; no index (the explorer covers it), no Git beside it.
- A restore finished after the crash is one step: with one crash, nothing it does can be lost
  again. With `MaxCrashes` above 1 it would have to be the operations of `Restore`.
- A crash is one; `MaxCrashes` above 1 has not been checked.
- `fsync` of a directory is modelled for `.nv` only (every rename and removal made there goes with it); on the weak file
  system that is less than it does.
