# Writers that change files all day

Recording what an agent writes as it writes it: hooks, the watcher, checkpoints.

## For a writer that changes files all day

An agent knows which files it wrote, changes them hundreds of times between
commits, and most wants to get back to the last state that worked. The
commands for that are few, and most are not typed by anyone:

| When | What runs | Who runs it |
| --- | --- | --- |
| A task starts | `nv fork <workspace> <task>` | the agent |
| A tool wrote a file | `nv hook claude` (records that file, snapshots) | a hook |
| A shell command ran | `nv hook claude` (walks the tree, snapshots) | a hook |
| Anything wrote anything | `nv watch <dir> --start`, once (the system reports writes, the watcher snapshots) | a watcher, left running |
| The tests pass | `nv mark <dir> green` | the agent |
| What changed since they passed | `nv since <dir> green` | the agent |
| Something broke | `nv restore <dir> green`, or `~3`, or an id | the agent |
| Someone says commit | `nv commit <dir> "<message>"` | the agent, when told |
| Someone wants to look | `nv git status`, `diff`, `log` | a person |

`nv agent-init claude` prints the two `PostToolUse` entries for
`.claude/settings.json`. The hook reads the event on stdin, finds the
workspace the file is in, and never fails the tool: outside a workspace, or
handed something it cannot read, it does nothing.

A snapshot is private. It is not in `nv git log`, and where a Git
repository shares the directory it never reaches Git: to Git, the work
recorded since the last commit is uncommitted changes, which is what it is
to anyone but the workspace. `nv commit` publishes it as one commit. Beside
a Git repository that commit is made by Git, from the files.

`restore` records what is on disk before it overwrites anything, and says
under which id, so going back can itself be gone back on. It touches the
files that differ between the two states and no others, and it does not
publish: the next commit holds whatever lies between the last commit and
the files. Build output and anything else nv does not track stays put.

A `<dir>` may be the top of a workspace or any directory inside it, and
paths given to `nv record` are told from that directory. Only paths inside
the workspace are taken: not `../x`, not an absolute path elsewhere. An
absolute path is resolved first: `/workspace/link/f`, where `link` leads to
`real` inside the workspace, is recorded as `real/f`, and one whose link
leads out of the workspace is refused. A relative path through a directory
that is a symbolic link answers for the link (`link`), and for where it
leads when that is in the workspace (`real/f`); nothing the link leads to
outside the workspace is read. A path whose directories are gone is taken
as it is named. A path that begins with
`-` is taken for an option and refused, as Git takes it: given after `--`
(`nv record <dir> -- -n`), or as `./-n`, it is a path.

On a file system that does not tell `A.txt` from `a.txt`, or a letter with
an accent from the letter followed by the accent (macOS, by default), a
file found under one spelling is the file known under the other, as it is
to Git there. A new file's name is recorded with its characters composed,
which is how Git records it.

Whether a file changed is asked of the file system first: its size, the
time it was last written, and the time the file system itself says it
last changed in any way, which nobody can set. A file given back its size
and its time after an edit is still seen as edited. (It was not, until a
reviewer did exactly that and then watched `nv restore` write over the
edit; Git, which looks at the same three things, had seen it.) A fork,
or a copy made behind nv's back, has every file new to the file system.
What nv knows there is when the copy was made: a file that changed later
was changed in the copy, and is read. In a fork no file is read for
having been copied; in a copy made with `cp`, the files copied after
nv's own directory are read once.

What is in the tree and is neither a file nor a link (a pipe, a socket)
is not looked at. A file that may not be read is named in a warning and
left out; the others are recorded. A restore that meets one, or a file it
could not remove, writes the rest, names those files and the state that
keeps what was on disk, and exits 1: done but for those, where a refusal
that did nothing exits 2. A restore cut short once it had begun to write
(a full disk) exits 1 too, and says how it is finished.

Every object read from the store is hashed and compared with its name
before it is used. A bit that changed on disk is a refusal that names the
object, not a file restored with other bytes in it; `nv verify` checks
every object this way before it compares ids with Git's.

`nv status` lists what is not committed, against the last commit, whether
a snapshot, a watcher or a hook recorded it or not: with a watcher running
it is not empty after every write, and an agent does not take it for
nothing to commit. It says, without listing, how many of those are
recorded and wait only to be published, and whether Git has moved since nv
last looked. `nv status <dir> --unrecorded` lists only what no snapshot
has yet, which is how to see that the writes were all reported.

There are three ways to look for what changed, and a command says which:

- **Nothing said**: the tree is walked, on several threads. Everything is
  found, new files included.
- **`--tracked`**: only the files already known are looked at, as
  `git commit -a` does. New files are not found.
- **`--recorded`**: only the paths that were reported (`nv record`, the
  hook, the watcher). The cost is those paths, in a tree of any size.

On oxc (14,716 files), in a directory shared with Git, medians of 12 to 15
runs with `hyperfine`:

| | walking the tree | `--tracked` | writes reported (`--recorded`) |
| --- | ---: | ---: | ---: |
| Hook after a file edit | | | 4.8 ms |
| `nv record` and `nv snapshot`, two processes | 38 ms | 15.5 ms | 7.0 ms |
| `nv mark` | | | 4.4 ms |
| `nv since` | | | 4.1 ms |
| `nv restore` (two files differ) | | | 5.3 ms |
| `nv commit`, the commit made by Git (older than the eleventh round's fixes: see ["Not done"](limitations.md)) | 108 ms | 81 ms | 74 ms |
| `git commit -a`, for scale | | 30 ms | |

Recording is what happens hundreds of times, and it is four to six times
quicker than Git's quickest commit. Publishing happens once a task and is
slower than `git commit`, by design: it is `git add` of the changed paths,
`git commit` of exactly those, and nv taking the new commit in. When nv
made the commit itself and handed Git the objects this row read 39 ms, and
the commit ignored the user's identity, excludes, filters and hooks.

With `--recorded`, `restore` also looks at each file it is about to
overwrite, so an unreported change to one of those is still kept. An
unreported change to a file the two states agree on stays on disk as it
is, and is in no snapshot until something reports it or walks the tree:
that is the bargain of `--recorded`, and the reason for the watcher.

### A hook, a watcher, or both

Both were run against a real Claude Code session (`claude -p`, asked to use
Edit, Write and one shell command that wrote two files), and both recorded
every write: a walk of the tree afterwards found nothing left over.

| | hook (`nv hook claude`) | watcher (`nv watch`) |
| --- | --- | --- |
| Needs | two entries in `.claude/settings.json` | a process left running per workspace |
| Sees | what the agent's tools did | every write, whoever made it: an editor, a formatter, a build, a person |
| A tool that names its file | 5.6 ms, one file looked at | recorded about 40 ms after the write |
| A shell command | 65 ms on oxc: the tree is walked, because nothing says what was written | the same 40 ms, and no walk |
| Snapshots | one per tool call | one per burst of writes (25 ms of quiet ends a burst) |
| When it is not there | nothing is recorded, silently | started again by the next hook or `--recorded` command, and looks at every file once |

While a restore is cut short, nothing is recorded until it is finished, and
a watcher is not started: `nv watch` refuses (exit 2) and names the
`nv restore` that finishes it (fifty-fifth round: this was not written
down).

So the hook is exact and immediate for the agent's own tools and pays a
walk for every shell command; the watcher pays nothing per tool and makes
`--recorded` true for everything, at the price of a process and a short
lag. They compose: with both, the hook records an edit at once and never
needs the walk.

The lag would be a hole: a command that trusts reported writes, run in the
40 ms after a write, would not see it. So such a command first asks a
running watcher whether it has caught up (a file in `.nv` that the watcher
removes once every event before it has been recorded) and waits for the
answer. With a watcher on oxc, a shell write followed at once by
`nv mark --recorded` takes 48 ms (measured before publishing went through
Git; the wait for the watcher is the same).

The watcher under load, on oxc:

- Idle, it uses no CPU.
- 208 tracked files appended to by one loop: one snapshot, nothing left for
  a walk.
- 5,000 files written into an ignored directory: no snapshot, 0.12 s of CPU
  to find out that none of them matter.
- A directory of 112 files renamed: one snapshot holding the 112 removals
  and 112 additions. The system reports the rename as two paths and says
  nothing of the files, so the watcher lists them itself.
- Memory: 83 MB resident, most of it the store mapped for each snapshot.

A hook, a watcher and a person's command can arrive at once, and each
reads the workspace's state, changes it and writes it back. There was
nothing to stop two of them from doing so together. There is now one lock
per workspace (`.nv/lock`), held by every command for as long as it runs
and by the watcher for each snapshot.

A watcher that has stopped would be the worst kind of failure here: nothing
recorded, nothing said, and every `--recorded` command trusting reports
that are not being made. So a workspace remembers that it is meant to be
watched (`nv watch <dir> --start` says so, `--stop` unsays it), and whether
a watcher lives is a lock the watcher holds, not a process id that could
have passed to another process. A hook, and any command with `--recorded`,
starts a missing watcher before doing anything else; a watcher starting
looks at every file once, so what was written while nobody watched is
found. `--stop` first lets a running watcher record the last burst of
writes, and where the watcher should be running and is not, or does not
say it has caught up, looks at every file once before it unsays it: once
nobody expects a watcher, a `--recorded` command takes what was reported
for everything written.
`nv check` says how the workspace is watched and exits non-zero
when it should be and is not.

On oxc: `nv watch --start` returns in 71 ms, most of it that one look;
`--status` takes 4.7 ms; a hook with a watcher running, 6.7 ms; and
`nv since --recorded` right after the watcher was killed, 114 ms, with the
file written while it was down in the answer.

The watcher uses the `notify` crate: 26.8 s to build from clean where it
was 21.9 s, 218 KB more in the stripped binary.

Not done: nothing searches the snapshots for the one that broke a test,
`~N` counts back from where the workspace stands, and in a fork that
goes on into the states its parent recorded before the fork (they are the
fork's history too; a restore to one is still refused below what the
parent pushed), a
watcher does not come back after a restart of the machine until something
asks for it, and it has been run at length on macOS only.

On Linux, until the dogfooding round, the watcher was never idle. inotify
reports a file opened or read, `notify` passes that on, and the watcher
took it for a write; recording opens files itself (a `.gitignore`, the
directories it lists), so each snapshot brought on the next. Measured on a
4-core Linux VM in a checkout of this repository (433 files), release
builds, before and after it takes only writes: idle, 258 and 0 ticks of
CPU in 3 s; `nv since --recorded` after a write, 98 and 33 ms (median of
11), where the same command walking the tree takes 6 to 7 ms. The 25 ms
left over was the quiet the watcher waited for before it said it had
caught up. On Linux inotify keeps the events of every directory in one
queue, in the order the writes were made, and `notify` hands them on in
that order: once the watcher reads the event of a question, the events of
every write made before it are read too, so it answers then, without
waiting for a pause (on macOS, where FSEvents keeps no order, it still
waits for one). A write followed at once by `nv since --recorded`, 200
files, a 4-core Linux VM: 32.1 ms before, 6.4 ms after (median of 40;
release build before, the `fast` profile after). A file written every
5 ms no longer keeps such a command waiting to its two-second limit and
then walking. Checked against a walk after each of 100 bursts of up to
2,000 writes, removals, directory renames and writes from other
processes: no difference.

### Checkpoints: what the tests passed on

The point of recording every write is that a writer should not have to
think about version control at all. What it is asked for instead is what
it is asked for anyway: that the tests pass. A repository declares, in
`nv.toml` at its top, the conditions a state is accepted on, and the
stages of a pipeline that come after them:

```toml
auto = true                 # run them behind every write a hook records

[checks.unit]
run = "cargo test --lib"    # passes when it exits 0
timeout = 600               # seconds; past it, it fails, with all it started

[checks.compat]
run = "tools/git-compat.sh"
after = ["unit"]            # run only on a state `unit` passed

[message]
run = "claude -p 'Write a one-paragraph commit message for this diff'"
timeout = 120               # the change on stdin, as `git diff` writes it
```

`nv checkpoint <dir>` records what is on disk and runs the conditions on
it, each after those it waits for. The state becomes `checkpoint-unit`,
`checkpoint-compat`, as far as it got: names `nv restore` and `nv since`
take like any mark. A condition whose wait did not pass is not run. When
every condition passes, the `[message]` hook drafts a commit message from
the change since the last commit, and keeps it with that state.

With `auto = true`, `nv hook claude` starts the same run behind the tool
call and returns at once. There is one runner to a workspace; it goes
round again while the files change under it, and gives up after twenty
rounds. `nv checkpoint` and `nv commit` asked for while it runs wait for
it (as long as a lock is waited for and one round of the conditions may
take), and do not run the conditions beside it: what it found is not
found again.

A key `nv.toml` does not have (`afetr`, `[commit] eahc`), an empty
`run`, `auto = "yes"` or a timeout that is not a whole number of seconds
is refused, naming it, by every command that reads the file.

An `nv.toml` written by a `sync` or a `clone`, with commands in it, is
another writer's, and nothing of it runs here until this one has read it
and said so with `nv trust <dir>`, which prints the commands it now lets
run. Until then the arrival says so on stderr; `nv commit`, `nv
checkpoint` and the like refuse, naming `nv trust`; and what runs behind
the writer (`auto`, `[commit] each`) does not start. A file the writer
edits itself needs nothing. The commands of an `nv.toml` that came in
through Git (`nv git clone`, a `git pull` beside Git) are not held: Git
itself would run none of them, and nv runs them as a `Makefile` would be
run, by whoever works in the directory (`limitations.md`).

`nv commit <dir>` with no message then publishes that state under the
drafted message. A message given is used instead. Either way, where
conditions are declared, the state must pass them first: a state they
passed on before is not run again; a new one is run, and refused with
exit 1 when it fails (`--no-checks` commits it all the same).

What a run finds is about the state it began on only if the files were
that state all the while it ran. The conditions run in the workspace
itself, not a copy, so a writer that went on writing during the run makes
it prove nothing, even where it put the files back before the end. That
is known from what the file system says of each tracked file (size,
inode, both times), and from every state a hook or the watcher recorded
meanwhile. Then nothing is named and nothing is kept, and the runner goes
again. The workspace is held only to record and to name, never while a
condition runs. What a condition itself writes is a file like any other:
one the ignore rules leave out (a build directory, a cache, a log) is
neither recorded nor looked at, and does not disturb the run; one they do
not is a new file of the workspace, recorded with the next state, and a
run that writes one proves nothing, as it did not end on the state it
began on. A condition that leaves such a file with new bytes each time
never passes: add it to `.gitignore`. Two limits follow: a condition that rewrites a tracked
file, even with the same bytes, makes every run of it prove nothing (the
runner gives up after its twenty rounds); and a file that was not tracked,
made and removed again during a run with nothing reporting either, is not
seen.

A condition runs as `sh -c` under a guard of nv's (`nv condition-step`),
in a process group of its own with everything it starts. Past its
`timeout`, or when the runner is stopped by a signal it can act on, the
group is stopped. When the runner is killed outright (SIGKILL), the guard
sees it gone within 50 ms and stops the group, itself included: no
condition goes on running beside the next runner.

With `auto = true` a watcher starts the runs too, after each snapshot that
recorded something: a writer that only writes files needs neither a hook
nor a command.

#### A commit at every state that passes, made again before it is pushed

```toml
[commit]
each = true                 # commit every state all the conditions pass on
```

With `each`, a state every condition passed on is committed there and
then, under the drafted message or a provisional one (`checkpoint: unit
passed`), signed as any commit made here is (the environment, the
workspace's `user.name` and `user.email`, then Git's configuration; with
none, the state is not committed and `nv checkpoint` says why). The writer
may have gone on writing while the conditions ran;
the commit is of the state they passed on, and what was written since stays
recorded on top of it, uncommitted. Where the commits below were made
again meanwhile (`nv rebuild`), which records the same files on the new
ones, the files that passed are committed as they are recorded there. These commits are meant to be made
again before anyone else sees them:

- `nv pending <dir>` lists the commits not pushed, oldest first: number,
  Git id and nv's, message, the conditions the files passed, and each path
  as `A`, `M` or `D`. `--wait` first waits until nothing more is coming
  (the watcher has recorded every write, no run is under way, and what is
  recorded stood still while the conditions ran) and says whether what is
  on disk is committed or did not pass. With no watcher, nothing has
  recorded what is on disk: it looks at the files, as `nv status` does,
  and where they are not what is recorded it says so, naming them, and
  not that anything is committed. "What is on disk", in what it says, is
  always the files themselves, never only what is recorded of them: with a
  watcher that has caught up the two are the same, and without one it has
  just looked. While writes keep coming it says none of this: it gives up
  a little before `NV_TIMEOUT`, says why, and exits 2. Settled, it exits 0
  whatever it found, a state that did not pass included: the last line
  says which.
- `nv rebuild <dir> <commit> <message> [<commit> <message>...]` makes them
  again as fewer commits: each new one ends at a `<commit>` (its number, or
  the start of either id) and holds everything since the one before,
  under the author of the first commit it is made of, as a squash in Git
  keeps it; the committer is whoever ran it.
  Where each `<commit>` passed, each new commit did, as results are kept by
  the files' tree as well as by the state. The files are not touched. It
  refuses where there is no end to what is not pushed (no ref and no commit
  the workspace was made at), and while a push is unheard.
- `nv note <dir> <line>` says what the next step was: the next commit the
  conditions pass on is made under that line, and where the runner has
  committed those files already under a message of its own, that commit
  is renamed. A writer that notes each step it finishes has said where
  commits end without ever committing. A note waits for a commit however
  the work goes meanwhile (a state that fails, commits below it made
  again); notes that wait together, because the conditions passed on
  none of the states in between, are one commit, under their lines
  joined by `; `, as is a line given for files committed under a note
  already, or a second line given before the files changed. Only a state the conditions passed on is a commit's end.
- `nv publish <dir> [--message <line>]` waits as `nv pending --wait` does,
  makes the commits again with one ending at each note (what came after
  the last, under `--message`), and pushes. A `[body]` hook
  (`run = "..."`, the change on stdin, the summary line in `NV_SUBJECT`)
  is asked for each commit's body. Where the push is refused over files
  the ref changed meanwhile, it catches up, writes every body again of
  the change as it now lands, and pushes again; where catching up leaves
  a file with both versions, it stops with exit 1 and says so, and the
  note of a commit the files held is kept for when they are settled.
  Where the ref and the commits changed a path in ways that are not text
  to merge (a file removed here and edited there), the sync touches
  nothing and the publish stops with exit 1 as well, the commits kept,
  and names a way on for a writer whose commits the conditions make:
  `nv fetch <dir>`, the path made what the ref has
  (`nv git show origin/<ref>:<path> > <path>`), `nv checkpoint <dir>`,
  `nv publish` again (which then has nothing of that path to send), and
  the change made again on top. It used to leave as a command that
  failed, exit 2, with the sync's advice to commit.

A file a sync left with both versions is held out of the commit of the
workspace's own that changed it, and its settling completes that commit:
committed by the runner behind writes, or by `nv commit <dir>` given no
message, which keeps the message of the commit it completes, as
`git rebase --continue` does, and puts those after it on top again.
Given a message, `nv commit` makes the settling a commit of its own, and
the commits below it are on the ref without it.

`nv fetch <dir>` (and `nv git fetch` toward the ref) brings the ref's
commits since the workspace last looked into the store, with the
contents of the files they changed that are in view, and writes no file:
what the workspace stands on stays where it was, and only `nv sync` moves
it. In `nv git`, `origin/<ref>` (and `origin`) is the ref's tip as the
workspace last saw it, from a sync, a push or a fetch, whichever came
furthest along the ref; `log`, `show`, `diff` and `status` compare with
it, as Git's do after `git fetch`. `git rebase origin/<ref>` is not
spoken: nv puts work on the ref's tip as it is now (`pull --rebase`), not
on a tip fetched earlier. Beside Git (`nv adopt`) none of this holds:
`nv git` is Git there, `origin/<ref>` is Git's own remote's, and Git has
the ref's commits only once `nv sync` brings them; `nv fetch` names the
tip by the Git id its commit will have.

A `git pull --rebase` that left files with both versions says what comes
next in Git's verbs: `git add` them and `git rebase --continue`, or
`git commit -m <message>`, which completes the commit the settling goes
into under that message, wherever it is among the commits not pushed, as
Git's `commit` at a rebase stopped at that commit does. Either commits
what was added, as Git's index has it: the settled files and whatever
else was added, not files that are only on disk. Until that commit is
made, no sync or push goes ahead, whether the markers are still in the
files or were edited out and not committed (`git rebase --abort`, which is
`nv restore <dir> before-sync`, undoes the pull, its staging included).
A change not committed to a file Git tracks, staged with `git add` or
not, makes `git pull --rebase` refuse, as Git's does, with Git's words
and exit 128, before anything is fetched; what is not tracked does not.
`nv sync` goes ahead over edits not committed and puts them back on top,
still uncommitted, and refuses, touching nothing, in two cases: where the
ref changed a staged path, whose staged copy would not have what the ref
brings (a push that landed and caught up unstages such a path and says
so); and where a file whose commits here and on the ref changed the same
lines also has edits not committed, which its settling would put into the
commit made again. That one says to commit first, then sync.

#### Many writers through the shim, checked

`tools/shim-writers.py <nv> <server> <seed> [writers] [steps]` runs
writers at once, each in a workspace of its own made by `nv clone` with no
Git beside it, and `tools/git-shim` first on its `PATH`, so that its `git`
is `nv git`. Each inserts unique lines into four shared files, replaces or
removes lines the others may be changing too (`REWRITE=0` leaves that
out), commits with `git add -A && git commit`, pushes and syncs with `nv`,
and now and then uses `git push`, `git push origin main`,
`git pull --rebase`, `git pull` and `git fetch`. A clash left between
markers is settled by keeping both sides in both sides' order, without a
line somebody took away, and committed with `nv commit`. The oracle: the
ref never loses a line nobody took away and never holds a marker or a
line twice; a push that landed has the pusher's last commit on the ref;
a sync keeps every line the workspace had and brings every line seen on
the ref before it began; a command that refused changed no file; and at the end every line
written and not taken away is on the ref, none taken away is, and every
workspace is the ref. `BREAK=1` settles by dropping the other side, to
see the oracle catch it.

On 1177f6c's build, against the local dev server (`npx cf dev`) on a
4-core Linux VM with the workspaces in `/dev/shm`, 70 runs of 40 steps a
writer (40 with four writers, 20 with four writers and `REWRITE=0`, 10
with six writers) ended with no failure: 5,884 lines written, 963
pushes landed and 1,223 refused, 1,082 syncs left files with both
versions, none of the 1,173 settlings lost a line, and no line taken
away came back. Through the shim, `git push` and `git push origin main` (590) were
nv's push, refused with exit 1 where the ref changed the same paths;
`git pull --rebase` (305) was nv's sync, or refused as Git's is over
changes not committed (169, exit 128, nothing touched); `git pull` (261)
was refused with exit 125, and `git fetch` (274) wrote no file. One run
with `BREAK=1` had 66 failures, the first of them a settling that lost
another writer's line.

What a runner of agents should take from it:

- A push can land and exit 1: what was not committed clashed with what
  it caught up with, and is left with both versions (3 times). A push
  with nothing to send catches up as well, and can leave a file with both
  versions the same way (88 times). Whether a push landed is in its
  output (`pushed …`), not its exit code alone.
- A sync refused for edits not committed, as above (228 times), needs a
  commit before it goes ahead.
- Two writers that settle the same clash differently, one keeping a line
  where the other moved it, make a later merge that has the line on one
  side of the markers and outside them as well; `git merge-file` gives
  the same. Keeping both sides then has it twice. The tester keeps a line
  inside the markers only where it is not also outside them; a writer
  told to keep both sides should be told that too.

A file a sync left with both versions is settled by whoever settles it,
and the commit that holds the settling says so, as a Git trailer: which
file, and the commits of others' it was settled against, as
`Settled: README.md with 1a2b3c4 (Add a)`. Remade by `nv rebuild` or
`nv publish`, a commit keeps the trailers of those it is made of. Nothing
else in a history says that two writers' work met there, and a reader of
it could not tell (`eval/commit-agents`, "Readers"). A fork or a copy that
holds the commit as it was before it was settled knows the settled one for
its own when it syncs: the same author, time and message but for the
`Settled:` lines, the same changes but for the files they name, and in
each of those every line its copy added still there and every line it
took out gone. It is not put on the tip a second time (thirtieth round).

A writer that runs no version control can still be told things by
whoever supervises it: `nv tell <dir> <line>` leaves a line in that
workspace, which the writer is given once, the next time nv speaks to it
there (`nv inbox <dir>`, the answer to `nv note`, or the hook behind a
Claude Code session's tool calls, as context for its next turn).

A commit's message is written of what was there when it was made. When a
sync or a push puts it on top of other writers' commits that change the
same files, `nv sync`, `nv push` and `nv pending` name those commits and
say that what the message says of what was there may not hold, until
`nv rebuild` (or `nv publish`, which rebuilds) writes it again.

`eval/commit-agents` runs this the way it is meant for: in each of several
forks, a developer agent that never runs a version control command, and
beside it a committer agent that waits for the work, remakes the commits
and pushes, all to one ref. `rounds.md` there has what each round found.

A write recorded after a runner's last look and before it lets go of its
lock finds a runner there and starts none; the runner, once it has let
go, looks at what is recorded again and runs on it (or leaves it to a
runner that took the lock meanwhile).

Not done: a sync's own commit on the ref's tip leaves out
a file the sync left with both versions. Its settling, when the
conditions pass on it and it changes nothing but those files, goes into
that commit as long as it is the last made here and not pushed: the
commit is whole again under its own message (a checkpoint's settling;
`nv commit` of it is a commit of its own). Where the workspace had no
commit of its own, the settling is one, on the ref's tip, never a change
to another writer's. Conditions do not run in a copy, so a slow test
suite and a busy writer may never agree on a state.

#### Taking in another writer's checkpoint early

Two writers on one task find out at the ref that their work does not go
together, after both have finished it. `nv take <dir> <other-dir>` finds
out before: it takes the last checkpoint of another workspace on this
machine (the last state that passed *every* condition it declares), puts
it together with what is here, and runs this workspace's own conditions
on the two.

```console
$ nv take . ../parser
unit: passed in … s
took in 99b80cb5…, the last checkpoint of ../parser: 3 files, changes of
this workspace now and not committed. `nv restore . 95de53e7…` goes back
to before it, in … ms
```

- **Nothing here changes unless they pass.** The two are put together and
  tried in a fork beside the workspace (`.<name>.nv-take-<pid>`), with its
  build output and untracked files, which is removed at the end; one that a
  kill left behind is removed by the next `nv take`. With `--try` it stops
  there and only says how it went. Exit 1 is conditions that did not pass,
  or files written here while they ran; what a condition said is in
  `.nv/checks/take/<pid>/<name>.log` until the next `nv take`.
- **Changes that meet are refused, with nothing run** (exit 2), naming the
  files. A sync leaves both versions to settle, because the ref has to be
  caught up with; nobody has to take a checkpoint in. The message says what
  met in each file. Leave it until both are committed, or make those files the
  other's (yours are kept: `nv snapshot` first), take, and make your change
  again on top.
- **The conditions are this workspace's**, as its files declare them, not
  the other's. An `nv.toml` that comes in with the checkpoint is held until
  `nv trust`, as one from a server is. The other writer's *code* does run,
  as it does under one's own tests after any sync.
- **What comes in is a change of this workspace, not a commit.** The
  other's states stay its own, and nothing of it is published by this. A
  commit made here afterwards has those changes in it, under this writer's
  name (with `[commit] each`, the next run makes one). Whichever of the two
  pushes first, the other's sync finds the same changes there already.
- **Again, later.** The next checkpoint is merged from the one taken before,
  so a line the other changed twice does not meet itself. The same holds
  for two that take from each other, and for work that came by way of a
  third (`limitations.md` has where it does not).
- **What was taken in and put back comes again,** with a message that names
  the files, whether `nv restore`, `git reset --hard`, `git stash` or an
  editor put it back: from the files alone, giving it up for now and not
  wanting it look the same, and the one that is wrong to guess would take the
  other writer's work out of their own files at their next taking. To keep it
  out, commit with it in and then commit without it: that says so, and is
  followed by everybody. Part of it taken out is an edit like any other.
  What a fork began with that was in no commit is as what was taken in: put
  back in the fork (to begin from the commit, say), it comes with the next
  taking.
- **What the other writer took back goes.** A line they wrote and took out
  themselves is taken out here, and in whoever has it from here.
- **What is yours leaves your files only for a reason.** Where the other had a
  change of this workspace's and has it no more, that takes it out here only if
  a commit of theirs says so, if they had written it themselves, or if they put
  something new in its place. A `git checkout`, `git stash` or `nv restore` of
  theirs is none of these: what is here stays, and the message names the files.
  To have a change of another's taken out of their files, commit without it.
- **Gone back is not checked.** Where they went back with `nv restore` since their last
  checkpoint, the taking is refused until they have run `nv checkpoint`: what
  they stand on now was not checked.
- **Record before forking.** `nv snapshot` a workspace with edits before
  `nv fork` of it where the two will take from each other: an edit no state
  has is in both, and neither can tell whose it was.
- **Take once more just before merging.** Work taken in early and committed
  here is in two commits, and where its writer went on with the same lines a
  `git merge` or `nv sync` of the finished branches meets itself. After one
  more `nv take` and a commit, the two sides have the same lines, and it does
  not.
- **Commits of the ref come by the ref.** Where the checkpoint stands on
  commits this workspace does not have, `nv sync` is asked for first.

The two need no store in common, only a commit. With nothing new there it
says so in 14 ms on 20,000 files, and may be asked often.
