# Kills, crashes and waits

What a command killed at any moment, or a machine that goes down, leaves behind; how long nv waits; and the models checked against nv. The models themselves are in [`formal/`](../formal).

## How long nv waits

Nothing nv does waits without end. Each wait has a limit, set by the
environment (`0` is no limit), and when one is reached nv says what it was
waiting for and stops; a command stopped part-way leaves what was, or what
was meant, as one killed at any moment does.

| What | Limit | Set by | When it is reached |
| --- | --- | --- | --- |
| A lock another nv command holds (the workspace, the store, a commit still being made beside Git) | 60 s | `NV_LOCK_TIMEOUT` | exit 2, naming the lock; the command does not go ahead without it |
| A server: making the connection / a request with no byte moving | 10 s / 60 s | `NV_HTTP_TIMEOUT` | the request fails, and the command with it |
| A commit Git makes for `nv commit` beside it, its hooks included | 300 s | `NV_GIT_TIMEOUT` | Git and everything it started are stopped; Git's index is as it was. nv stopped by SIGTERM, SIGINT or SIGHUP meanwhile interrupts Git, as a Ctrl-C at a terminal does, takes in whatever Git did, and then ends by the signal |
| A merge driver on one file | 120 s | `NV_MERGE_DRIVER_TIMEOUT` | the driver and everything it started, in its process group or (on Linux) a session of its own, are stopped; nothing of the merge is taken from it. The same is done when nv itself is stopped by SIGTERM, SIGINT or SIGHUP, before nv ends |
| Another workspace that is recording while `nv take` reads it, without its lock | 5 s | | it is taken as it was read |
| One command, all of it | 1,800 s | `NV_TIMEOUT` | exit 124, as `timeout(1)` gives |
| A command handed from `nv git` to Git and back (Git runs a hook, the hook runs `git`, which is nv) | 32 deep | | exit 128, saying that the `git` it hands to is nv itself |

A limit is a whole number. A variable set to anything else (`NV_TIMEOUT=5m`)
was taken as not given, and the default stood where another limit was
meant; the command now names the variable and does nothing (exit 2, or
128 as `nv git`). Empty is not given.

The last of these is no wait, and was found as one: with nv under the
name `git` before Git on `PATH`, and no `NV_REAL_GIT` to say where the
real one is, `nv git` beside a Git repository handed the command to `git`,
which was nv, which handed it on, each a new process with a new 1,800 s.
The hand-overs are counted in the environment now, and the thirty-third is
refused. `tools/git-shim/bin/git` was such a `git` unless whoever used it
set `NV_REAL_GIT`, as the test harness does: it now looks for the next
`git` on `PATH` after itself.

What a hook of that commit leaves running in the background (`sleep 30 &`,
its output not sent elsewhere) is not waited for, as `git commit` does not
wait for it: what Git and its hooks say goes to files with no name in
`.nv`, which the step reads as they grow and shows on as it comes. Until
the thirtieth round it went to pipes, held open by the job, and the step
waited 5 s for their end on every commit. Nor does the job die of a reader
gone: the file it was given stays writable after the step has ended.

A watcher (`nv watch <dir>`) is no command but a process that stays, and
has no limit. A hook's write is noted before the hook waits for the
workspace, so a hook that gives up waiting loses nothing: the next snapshot
takes it in.

Until these limits were put in, a command that found the workspace's lock
held went on without it once its wait failed: two writers at once. It now
stops.

A command that only looks holds the workspace while it reads, and not
while what it found is read. It used to: a listing longer than a pipe
holds, with a pager left open behind it (`nv git log | less`), held the
workspace for as long as the pager stayed open, and every other command
there, the hook after a tool's write among them, waited its 60 s and gave
up. `nv status`, `since`, `log` and `pending`, and under `nv git` every
command but those that change files or commits (`add`, `rm`, `mv`,
`restore`, `reset`, `commit`, `checkout`, `switch`, `merge`, `pull`,
`push`) and `init`, `clone` and `fetch`, now keep what they say and write
it once they have let go of the workspace, a line on stderr in its place
among those on stdout. `nv git log` lets go as soon as it knows where it
starts: from there it reads only the store, as any number may at once,
and writes as it goes, 64 KB at a time. What is kept in memory is 16 MB
at most: what a command says past that is kept in a file with no name,
where files of the moment go (`TMPDIR`), and written from there once the
workspace is let go of. Where no such file can be made, it is written
while the workspace is held, as all was.

What a command said and could not write is how it ends: `nv: what the
command said was not written, or not all of it`, with the system's
reason, exit 2, and 128 under `nv git`, where Git ends so. A warning a
command that changes things gives on stderr as part of its answer (beside
Git, a path `nv commit` held back) is what it said too: written to a
stderr that cannot take it, it is how the command ends, exit 2, with what
was done kept (thirtieth round: `nv commit 2>/dev/full` ended 101, in a
panic, before the commit was made). A command
stopped at its time limit before it let go of the workspace has written
none of what it found, and says that too. Stopped by a signal, it writes
none of it and says nothing: part of a listing reads as all of one.

## A machine that goes down

Everything in [What reviewers found](review-history.md) takes a process killed: whatever a finished system call
did is there afterwards. A machine that loses power, or a kernel that
panics, keeps less. On ext4 (`data=ordered`, delayed allocation) a rename
reaches the disk in the order it was made, but appended bytes go when
their blocks are given, possibly after a later rename; a file renamed to a
name that was free may come back empty. APFS without `F_FULLFSYNC`, or
POSIX at its weakest, orders nothing between files. A push is across the
network as well: the server may have taken it when the machine went down.

Two tools looked at this, and each found what the other had not:

- `formal/crash`: a model in TLA+ of one workspace, its store, its notes,
  two files of the user's and a server, under three file systems (`kill`,
  `ordered`, `weak`), with each of nv's choices one that can be left out.
  The kernel writes back one operation at a time, as the file system
  allows; a crash keeps what was written back. Its README has the
  results; leaving out any one choice breaks an invariant (except the
  copy of the workspace's file, which only the weak file system needs).
- `tools/crash-states.py`: the binary itself, a command at a time under
  `strace`, every state a crash could leave built from the trace under
  the same three models, and nv run on each: `status`, `verify`, `since`,
  `restore` to every state, `sync`, `snapshot`, `commit`.

What was found, each with a test that failed first:

- The line of the log saying a commit was the workspace's own was lost,
  and the workspace's file naming the commit was not: every state below
  it was refused as not the workspace's own.
- Zeros at the end of the segment or a map (a length that reached the disk
  and bytes that did not) were read as objects with the id 0, and
  `verify` failed for good. They are a torn end now, cut by the next
  append.
- A file a sync or a restore made new kept its name and lost its bytes,
  and the next command took the empty file for the writer's edit. Files a
  sync or a restore wrote are synced before the workspace says it is
  there; an arrival finished after a restart (its note carries the boot)
  records what is on disk aside and writes the files again.
- A mark, a restore's note and the note of where `before-sync` goes back
  to could name a snapshot the store lost. The store is durable before
  anything names what is in it.
- On the weak file system the workspace's file came back empty. It is
  written durably at a commit, push, sync and restore, with a copy
  (`.nv/workspace.kept`) read when it is empty. The copy is written
  before the workspace's file, whose directory's sync makes both names
  durable: written after, the copy could be older than a push the server
  took, and was read when a later snapshot left the file empty (found by
  the model at larger bounds).
- The index's log reached the disk and the workspace's file that named
  its snapshot did not: an edit the index vouched for was taken for
  unchanged. An index written in another boot of the machine is made the
  head's again, once, and `nv status` takes in a restart as other
  commands do.
- An arrival removed its note before the workspace's file was on the disk.

What nv does, in short: snapshots are not synced, so recording often costs
what it did; a commit, a push, a mark, a ref, a note and the files a
restore or a sync writes over are durable before anything names them.
After a crash, a workspace that names a state the store lost goes back to
the last commit kept, its files as they are, as changes not committed
(`nv status` says so). A push the server took is known to the workspace or
noted as not heard back from: the note is durable before the request is
sent, and the server is durable when it answers.

A store put back from a copy, or cut by hand, under a workspace that
committed or synced since, looks the same from the workspace, but is not
something a machine that goes down leaves: the commit the workspace stood
on is gone. nv says so, goes back to the newest commit the workspace's log
names that the store still has, and stops the command once before it does
anything. What a sync wrote since is then on disk as a change of the
workspace's own, and a commit of it takes back what others did: outside the
safe range ([trial.md](trial.md)).

## File systems that keep whole seconds

Whether a file changed is taken from its size and two times (AGENTS.md). On
ext3, ext4 made with 128-byte inodes, HFS+, FAT and network file systems
over these, a time is kept to the second (to two seconds on FAT), and two
writes in one tick leave it the same: the sixty-sixth round lost an edit of
the same size made in the second nv looked at a file. A file whose change
time (`ctime`, which nobody sets) falls on the second is taken to be on
such a file system, and its times to stand for a whole tick, two seconds: a
file written that close to a look is read again at the next one, and a file
nv wrote is believed unchanged only once its change time is a tick before
the moment nv had put it in place. A modification time set to the second
(`touch`, `utime`) on a file system with fine times is judged as Git judges
it; a change time on the second by chance costs a file read again, nothing
more. A file whose change time is within its tick is read again whatever its
modification time says (sixty-seventh round: a `chmod`, a hard link or nv's
own fork moved the change time to the second and left the modification time
old, and an edit of the same size in that second, its modification time put
back, had all three as a look had noted them).

The same doubt holds for the two other places nv takes a file for what it was
by what the file system says of it. A restore or a sync that looked at a file
and then writes over it compares the file with how it stood when looked at;
a look taken within the file's tick says nothing of what it holds, and the
file is read again (sixty-seventh round: written in place with the same size
in the second a restore or a sync looked at it, the edit was written over).
And Git's index, which Git replaces through `index.lock` so that its inode
goes back and forth between two numbers: written within its tick, it is not
known by its inode, size and times. A note that nothing is staged is not
made of it, and a commit beside Git that read what is staged compares what
the index holds, not only its stamp, once it has Git's lock (sixty-seventh
round: two writes in the second nv looked came back as the index nv had read,
a sync wrote the ref's version over what was staged, and a commit took in
what was staged while it prepared).

Where a file's times are in doubt and the question is whether it is still
what nv wrote or recorded (a follow of Git's move deciding what it may put
back as Git's commit has it), what it holds answers: its bytes and its mode
against the index's entry, read once (sixty-eighth round: a file a restore
wrote two seconds before the follow had its times in doubt, was taken for
an edit made since, and was left over the commit Git made while the restore
wrote).

A file nv writes in a restore, a sync or a reset is believed unchanged up to
the moment it was put in place, not up to the end of the command: an edit
made while the command goes on writing other files, its time put back, is
somebody else's. The clock the kernel stamps changes by can lag the one nv
reads by a few milliseconds, and an edit in that window, its time put back,
is still taken for nv's own.

Checked on this VM: the model with nv's design holds on `ordered` (26,282
states) and `weak` (34,158) at three objects, one edit and two restores;
the explorer found nothing in 1,568 distinct states of 3,064 it built
(eight commands, three models, seed 8).

What it costs, on this VM (ext4 on a virtual disk, where one `fsync` takes
about 1.5 ms idle and 2.4 ms under load): a snapshot syncs nothing; a
commit makes 7 syncs, a restore 10 and one for each file it writes, a
mark 3. The store was synced three
times in a commit, nine syncs where three would do; a file nothing has
written to since this store synced it (its size and times the same) is not
synced again. The reference numbers of `commit`, `restore` and `mark` in
the table of costs (`AGENTS.md`) are from before this change, and each now
adds its syncs to them: on this VM about 10 ms to a commit and 15 to a
restore, more where a sync waits on a busy disk. That is what the user
chose over a workspace that a crash could leave naming what is not there.

## A model of pushing and syncing

This model (`formal/sync`, checked with
[idealis](https://github.com/mizchi/idealis)) follows the client and the server as they are
written, kills a workspace while it waits for an answer, and writes lines back to what they
were. Its counterexamples, each then reproduced with nv against the server:

- **Work after a push that landed unheard was merged on the wrong tree.** A line changed back
  after that push was silently taken from the ref (the push's own version of it) when another
  writer had changed the file elsewhere, and a line changed again was a conflict with itself.
  It is merged now on what the workspace's landed commits left.
- **Going back past a push that may have landed made its commits again**: `restore pushed`
  set aside as "what the ref does not have" a commit the ref had, `restore before-sync` undid
  a sync whose result was pushed, and an amend made the pushed commit again. Each made the
  next sync a conflict between two versions of the workspace's own. A push leaves a note from
  before it is sent until its answer is heard or a sync finds its commits on the ref, and
  those three are refused while it is there. A commit of the workspace's own that another
  workspace on the same store pushed is the same (fifty-third round: a checkout of the store
  published it, and `restore pushed` set it aside): `restore pushed` asks the server which of
  the workspace's commits the ref has before it goes back, holds the answer to the ref's own
  history, and sets aside only what the ref does not have. It needs the server for that when
  there are commits not pushed from here, and refuses, touching nothing, when it is not
  answered.
- Found beside it: **amending a commit that was pushed and heard** did the same. A ref only
  goes forward, and the amend is refused. So is amending the commit a workspace was made at
  (a checkout of a store, a clone), which other workspaces have and a ref may have before this
  workspace has heard from it (fifty-second round: a checkout amended a ref's first commit and
  stood on a history no ref reaches, and every push and sync after was refused).
- Where it is made again all the same (a reset and a commit, or Git's own amend beside Git),
  the push is refused and the sync no longer puts the workspace's pushed lines against their
  new version (mizchi/newvcs#95). Commits the workspace's log says it made, or that the server
  landed for it under ids of its own making, are its own wherever they are on the ref since
  where the two agree. The commits made again are the workspace's word on every file those
  commits changed that nobody else changed before the last of them: such a file is merged on
  what was pushed, so its newer version stands beside what others changed since, and what the
  commits made again took back, a line or a whole file, is taken back on the ref, and the sync
  names it (thirty-third round: a file taken back whole came back, while a line taken back
  beside another change stood). A commit the log says the workspace made counts whoever pushed
  it: a checkout of the same store, say (fifty-fourth round: pushed so, it was taken for
  someone else's, and what the commit made again took back stayed on the ref, unsaid); not one
  it set aside since with `restore pushed`, which it gave up.
  `nv restore <dir> before-sync` goes back to before it. Commits
  made again as they were are dropped
  (`a_pushed_commit_made_again_is_merged_on_what_was_pushed`,
  `a_pushed_commit_put_on_a_newer_tip_and_made_again_is_merged_on_what_was_pushed`,
  `what_a_pushed_commit_made_again_takes_back_is_taken_back_and_said`).

## What the model of stopping found

`formal/stop` is a model in TLA+ of syncing, stopping, completing and
undoing with a kill between any two steps, checked, and then run against
nv as the test: each command of a random walk of the model is run on nv,
killed where the model kills it (`NV_DIE_AT`), and what nv then shows is
compared with what the model says (its README has every difference and
which side changed). Where nv was wrong:

- A sync finished from its note after a kill took the workspace's own
  commits for the common point when the workspace had never pushed, and
  lost them; it now asks where the workspace stands first.
- Finished again after a second kill, a sync took its own merge for the
  writer's edit and merged it again, markers within markers; and a file
  edited after a kill that came before any markers were written was taken
  for one already settled, so the ref's change was not in it and
  `git commit -a` took it back. Files written since a kill are now
  recorded as the writer's first and the arrival worked out again.
- `git add` while a sync was cut short staged a file it was still to
  write; `nv git commit` (with or without `-a`) published a file holding
  a sync's markers; a sync and a push ran while an undo was cut short and
  forgot a file still to be settled. All refuse now.
- A sync stopped at a commit that merged cleanly because an edit not
  committed met the ref's change: settling would have put the edit into
  the commit. Only a commit's own changes stop a sync now.
- A push after one not heard back from took what it last heard for where
  it stood, sent the push again and could be killed before hearing once
  more; once it found the push landed, it forgot where it stood. It asks,
  and saves the answer, now. `git push` of nothing caught up with the ref.

And in the same weeks, from tests that failed under load: a merge driver
started as a command's time ran out was not stopped with it, and the
command went on after it was stopped; and beside Git, a file written
again in the second Git's index had recorded it in, with the same size,
was left out of `nv commit`, because nv's copy of Git's index was newer
than its records and Git took the file for unchanged.
