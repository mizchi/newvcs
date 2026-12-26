# What reviewers found

Before anything here was called finished, reviewers who had not written it
were given the binary, the README and one use case each, and told that a
reproduction of a failure was worth more than a confirmation. They ran Git
beside it, on oxc and on repositories of their own making. Three use
cases: an agent recording its work; Git and nv in one directory, and nv's
own Git commands; many writers, partial workspaces, forks and links. What
follows is what they measured and what they broke, not what the tests
here say.

**The first round** found that nothing lost by the tests was the same as
nothing lost:

- `kill -9` during a snapshot could leave the workspace's own file empty,
  after which a commit replaced Git's branch with a parentless one. Git
  under the same 1,500 kills lost nothing.
- Ten forks committing at once corrupted the store they share.
- A push of two commits could silently overwrite a change it had never
  seen; a ref started by two commits held one; a push that was repeated
  conflicted with itself; a sync killed half-way left a workspace that
  could neither push nor sync.
- The hooks that kept Git from moving stopped `git reset --hard` after it
  had rewritten the files. Commits made for Git ignored its excludes,
  filters and identity.
- A dozen outputs of `nv git` were wrong without being refused.

Each of those is now a test that failed first. Git's directory is no
longer guarded but followed, and its commits are made by Git.

**The second round**, by other reviewers on the build after those fixes,
confirmed every one of them fixed (about 1,750 kills of recording
commands, 102 of a push, 76 of a commit: no damage; 16 forks committing
and pushing at once: no corruption), and found a new set:

- Following the `restore` hint that a sync printed, then committing and
  pushing, removed the other writer's work for everyone.
- `nv commit` during a Git merge wiped the merge's index state.
- After a rename that changed only a letter's case, `restore` deleted the
  file; a name with a decomposed accent could not be published beside Git.
- A directory that is a symbolic link let `nv record` reach outside the
  workspace.
- A refusal by the user's own hook dropped what the user had staged.

Those are fixed in the same way. What the second round measured, on oxc
unless said otherwise, with two other reviewers loading the same machine:

| | nv | Git |
| --- | ---: | ---: |
| Record one edited file (hook; `git commit -am` with fsmonitor and untracked cache) | 6.5 ms | 20.2 ms |
| Record 100 edited files (`--recorded`; `git commit -am`) | 24.8 ms | 66.3 ms |
| Mark a state; list what changed since (`--recorded`) | 4.3 ms; 3.9 ms | 37.4 ms; 14.9 ms |
| Go back to the marked state, keeping the bad attempt | 14.7 ms | 75.7 ms |
| Publish one changed file as a commit, beside Git | 74.6 ms | 31.2 ms |
| `status`, Git with its defaults | 37.4 ms | 59.3 ms |
| `status`, Git with fsmonitor and untracked cache | 37.4 ms | 22.5 ms |
| No Git beside it: commit one staged file; `add`; `commit -a`; `diff` | 5.7; 8.9; 21.2; 18.2 ms | 30.8; 12.3; 31.8; 17.9 ms |
| 8 writers, 50 commits each, to one branch | 2.9 to 4.1 s | 43.7 s |
| 16 writers, 50 commits each | 8.7 to 14.4 s | 275.7 s |
| A workspace of one crate | 17 ms | 58 ms (sparse worktree) |
| 10 working copies, with build output | 2.4 to 3.0 s, 60 MB | 10 to 11.6 s, 1.25 to 1.68 GB (`worktree add`, no build output) |
| Put 201 files of another repository in this one | 103 ms, 4 KB | 1.0 s (submodule), 1.4 s (subtree) |

So, in their words and numbers: recording is about three times quicker
than Git's quickest commit and going back five times; many writers on one
branch are ten to thirty times quicker and need no retries where their
paths differ; a partial workspace and a fork are several times quicker
and smaller. Publishing a commit beside Git is three to four times slower
than `git commit`, because it is `git commit` and more. `git status` with
its file monitor and untracked cache on is quicker than `nv status`, and
`git diff` is level with it. Setting up costs an import: 20 s on oxc,
where `git clone` takes 2.

**The third round**, by a third set of reviewers, again confirmed the
round before fixed (the lost update through `restore` could not be
reproduced in more than twenty variations; 448 more kills of a push or a
sync, and two of the server, all converged with every writer's work
present once; beside Git, 43 of 43 command lines were Git's byte for byte
and `--undo` left `.git` identical). It found:

- An edit that keeps a file's size and time was invisible, and `restore`
  then wrote over it. Git saw it.
- A merge by `nv sync` dropped the other writer's change of a file's mode.
- A second sync after one that left conflicts forgot them, and the markers
  could then be committed and pushed.
- `git push` in nv's own Git commands ignored its arguments; a dozen
  smaller differences in formats and names.
- An adoption killed half-way left `.nv/` visible to `git add -A`; a
  sparse checkout's absent files were reported as removed.

A fourth round was given that build. It found the third round's fixes
holding where they had been tested, and one that did not go far enough:

- **The edit that keeps its size and time was still lost in a fork.** The
  fork's index came with the times of the files it was copied from, and
  was believed. A copy now believes only that its files have not changed
  since the copy was made.
- **One flipped bit in the store was restored as the file, and
  published.** The store checked what it wrote and not what it read.
  Every read is checked now.
- **A server that anyone can reach could be made to write anywhere.** A
  commit naming `../../x`, an absolute path or `.git/hooks/pre-commit`
  was accepted, stored, and written out by the next workspace to sync:
  code execution on another writer's machine. A commit with an empty path
  made a sync delete the workspace. Paths, modes and names are checked
  where a commit is decoded, on both sides, and a workspace refuses a
  commit a server should never have taken.
- **A push could name contents the server did not have**, and the branch
  could no longer be read by anyone; an upload of wrong bytes under a
  right name replaced the right ones. A push is refused unless its
  contents are there, and an upload is checked before it has a name.
- **A watcher that fell behind was believed.** After ten thousand files
  written at once, `--recorded` gave a state missing 184 of them and said
  nothing. A watcher that has not said it caught up within two seconds is
  not trusted: the command looks at every file itself. Events the system
  says it dropped make the watcher look at every file, and a watcher left
  behind when its workspace was moved is replaced.
- A snapshot taken over a sync that had been killed recorded the half-way
  state; a file whose text conflicted lost a mode change; a pipe in the
  tree made nv wait for ever; one unreadable file stopped all recording;
  `nv commit` committed the whole of a file the user had staged in part,
  and published in the middle of a bisect; restoring over a directory of
  ignored files deleted them.
- In nv's own Git commands: a new file of 120,000 lines took 15 GB to
  show, a merge started over staged changes, messages were not cleaned as
  Git cleans them (so ids differed), and a dozen smaller differences.
  They are case 26.

Those are fixed, each with a test or a case that failed first.

A fifth round was given that build: one reviewer on recording and the
store, one on Git beside nv and nv's own Git commands, one on many
writers to one ref. (A fourth, asked to send the server what no client
would, was stopped by the model's own safeguards before it reported. The
fourth round's fixes on that side, the path checks above all, have been
looked at by nobody but their tests.) Concurrency held everywhere it was
tried: 32 writers, 400 kills of push and sync, twelve forks recording on
one store, a full disk. What broke was single workspaces doing ordinary
things in an order nobody had tried:

- **A workspace reset to an older commit removed, with its next push,
  what others had pushed since.** The difference between where it was and
  where the ref was read as its own deletions.
- **A push treated the workspace's own commit as someone else's.** A file
  committed, edited again and pushed came back a conflict with itself;
  one committed, removed and pushed was written back, and the commit
  pushed a second time; with a binary file the push was reported refused
  though it had landed, and the workspace could go no further.
- **`nv git commit`, killed between two writes, left the branch behind
  its workspace for good**, and later commits fell off the branch at the
  next switch.
- **Beside Git, a file only removed was never published**: `git ls-files`
  was given an option it does not have, and the answer taken as "no such
  file". A file moved was published as half a move.
- **Beside Git, `GIT_DIR` in the environment sent the commit into another
  repository**; a mark from before a `git pull` could be restored and
  committed, undoing the pull; a path reported with `nv record` was
  forgotten when Git's own commit finished behind a killed `nv commit`.
- **A watcher answered "caught up" while events were still arriving**:
  7 rounds in 36 of two thousand writes gave a mark missing files, with
  no warning. It answers now only once the events have stopped.
- **A file of 4 GiB or more was recorded as kept and could not be read
  back.** It is refused before anything is removed.
- **`nv restore` removed a file it had just said it could not read**, and
  wrote over a file the rules leave out (`.env`) that stood where a
  tracked file had to go. Both are refused, naming the file.
- **The store's ready copies of files, cloned into workspaces without
  being read, were believed.** One byte changed in one gave a restore of
  other bytes. A single file's copy is hashed before it is cloned;
  `nv verify` reads every copy, and fails when a ref or a Git id names
  an object that is not there (it passed on an emptied segment).
- **A fork took its parent's index on trust**, and an edit the parent had
  not looked at yet was invisible in the fork. The parent is looked over,
  under its lock, before it is copied.
- `nv git switch` wrote half the files before finding one it would not
  write over; `nv git add .nv` was accepted and stopped every later
  commit; a directory that could not be listed stopped every command; a
  workspace stuck on a change that cannot be merged had no way out that
  worked (`nv restore <dir> pushed` is one now).

Those are fixed too, each with a test that failed first.

A sixth round, three reviewers again (and again none sending the server
what no client would), found the fifth round's fixes holding: a thousand
kills of publishing beside Git, 1,477 kills of push and sync, 129 watcher
bursts of up to ten thousand writes without one silent miss, no wrong
bytes out of any damaged store. And it found more:

- **`nv git switch` wrote over an untracked file whose name differed from
  a tracked one only in case.** `WAY`, untracked, became the branch's
  `way`; the bytes were in no state. Where the file system takes two
  spellings for one file, an untracked file under either is in the way.
- **`nv git` wrote and removed files outside the repository** through a
  tracked directory that had been replaced by a link (`reset --hard`,
  `switch`, `merge`, `rm`), and `nv git add` took a path beyond a link.
  Nothing is written or removed beyond a link now; `add` refuses as Git
  does.
- **A switch, merge, reset or pull wrote half its files before finding
  one it could not write** (an untracked file where a directory had to
  be). It is found before anything is written.
- **Publishing beside Git, killed while Git was committing, left the
  commit made and Git's index not knowing of it**: a plain `git commit`
  afterwards recorded the reversal. That was the price of building the
  commit in an index of nv's own, and it was paid by whoever's tool has a
  time limit. The commit and the bringing-up of Git's index now run as a
  process of their own, which whoever kills `nv commit` does not kill.
- **`nv commit` waited for ever** when a hook of the commit ran nv on the
  same workspace. Such a command is told why it cannot run.
- **In a workspace `nv git clone` made, a sync or a push that put its
  commits on a newer tip left the branch behind**, and the commits made
  after were lost at the next switch. The branch goes where the workspace
  goes.
- **A sync forgot a change of mind**: a file committed, then put back as
  it was and not committed, came out of the sync as committed, on the
  ref and for nv, with the disk saying otherwise.
- **A directory that became a file (or the reverse), reported as one
  path, was recorded as that path alone**, and no state before it could
  be restored again. A reported path now answers for what it held.
- **Looking with `nv git status` made nv forget which paths had been
  reported**, and `nv commit --recorded` then found nothing to commit.
- A rule changed so that files are no longer left out went unseen by
  `--recorded`; `nv git add f; nv commit` left the staging behind and the
  next commit removed the file; a file the user had taken out of Git and
  written a rule for was published again; a restore over an ignored file
  where a directory had to be wrote half its files.

Those are fixed, with tests that failed first.

For the seventh round the reviewers were asked to stop writing scenarios
and write generators: random sequences of ordinary operations, checked
after every step against a model of their own, or against real Git doing
the same in a twin directory. About 125,000 steps between them. No
panic, no hang, no damaged store, 240 more kills of publishing with
Git's index right every time. And:

- **A sync merged the wrong version of a file.** Where both sides had
  changed a file and the workspace had edited it again without
  committing, the uncommitted text was merged with theirs and came out
  committed: edits nobody committed were pushed, lines that had been
  committed were dropped, a file could differ from the commit with every
  command calling it clean (the tester met these 322 times). A sync is
  now two steps kept apart: this workspace's commits against the ref's,
  as committed; then what the files have become since, on top of the
  result, still uncommitted.
- **Links again, in the places the sixth round's fix did not reach.** A
  tracked file replaced by a link to a file that was not there: `restore`,
  `checkout` and `nv git switch` wrote through it and made the file it
  pointed at, outside the workspace. A tracked directory replaced by a
  link: `--tracked` and `nv git commit -a` read through it and published
  what was outside. Nothing is read beyond a link now either, and a link
  at a file's own path is removed, never followed.
- **A Git repository with nv beside it could not take a sync of two
  commits to one file**, and could do nothing afterwards. A merge commit
  could be pushed, and nobody else could then read the ref's history; it
  is refused. A push that had landed was reported refused when catching
  up afterwards could not be done.
- **`nv git reset --hard` and a true merge wrote some files before
  finding one in the way**; `nv git add <dir>` did not stage the removal
  of the file the directory had replaced, and a later `commit -a` dropped
  the directory's files from history.
- Looking with `nv git status` still changed what `nv commit --tracked`
  published; a publishing that came to nothing, followed by the user's
  own `git reset --soft`, un-staged what they had staged; undoing a sync
  dropped commits made after it.

Those are fixed, with tests that failed first.

An eighth round ran the random testers again, longer: about 160,000
steps and 1,400 kills. The sync written anew held (nothing lost,
duplicated or published uncommitted in 9,300 steps over three kinds of
workspace); `nv restore` lost no file's content in some 25,000 restores;
no panic, no hang, no store damaged. What was found:

- **`nv checkout` into a directory that was there wrote over what it
  held**, unrecorded edits included, and through a link in it to outside.
  A checkout makes a workspace, in an empty place or none.
- **`nv git add f/in1`, where `f` had been a tracked file and was now a
  directory, did not stage the file's removal**; the next `commit -a`
  then removed `f/in1` from history, with the file still on disk and
  every command calling the tree clean.
- **`nv git rm` removed files beyond a link standing for a directory**,
  where Git refuses.
- **Beside Git, a publishing that a hook refused left a note behind, and
  after a commit of the user's own the next `nv snapshot` reset Git's
  index**, un-staging what the user had staged. The note does not outlive
  the attempt now, and nv's own commit is known by its message.
- **A look with `nv git status` still changed what `nv commit` published
  next** in two orders. Showing snapshots as Git would see them set them
  aside; nv's own commands now take them up again as they were.
- **A workspace with a push that had landed and a catching-up that could
  not be done then conflicted with its own commit**; one that had undone
  a sync and switched branch took the ref's commits for its own; a commit
  that came to nothing against the ref was pushed as an empty commit; a
  workspace that looked for the ref before it existed had no way out.
- `reset --hard`, `checkout -- .`, `restore .` and a merge that stops for
  a conflict still wrote some files before finding a directory in the way
  of a file; a restore did the same at a directory it could not write in.

Those are fixed, with tests that failed first, and nobody has reviewed
that build either. Eight rounds have each found data loss the tests did
not, though less each time since the testers went random: the eighth's
were at the edges (a checkout over an existing directory, a file that
became a directory, a link standing for one). This is not yet something
to trust with work that exists nowhere else.

A ninth round had a reviewer the safeguards of the model doing the
reviews had stopped since the fifth: one sending the server and the
client what an honest peer never would. It found the worst thing any
round has found.

- **A tree's entry names were never checked, by either side.** A commit's
  paths were, since the fourth round; but a commit may set a whole
  directory by its tree, and the names inside that tree went unread. One
  push through the real server, of a directory whose tree named
  `../../outside/pwned`, made every client that synced the ref write
  that file outside its workspace. Named `../.git/hooks/pre-commit`, with
  the mode of a program, it planted a hook in a Git repository with nv
  beside it, and the user's next `git commit` ran it. Every tree is now
  read as a commit is, on both sides: each name is one name (no `/`, not
  `.` or `..`, not empty), not anything a file system takes for `.git` or
  `.nv` (in any case, with characters HFS+ ignores, with the dots and
  spaces NTFS drops, as NTFS's short name `GIT~1`, in full-width letters),
  each mode one a file has, the names in order and once each.
- **The server did not know a directory's id from a file's**, and a push
  giving one for the other made the ref one that nobody could sync again.
  It keeps which ids came as directories now.
- **The server took commits with more than one parent**, parents nobody
  had among them, and the ref's history could no longer be written out
  by anyone. A ref is one line of commits; such a push is refused.
- A malformed escape in an address answered with a server error; a `/`
  spelled `%2F` made two addresses one repository; `after=abc` was taken;
  a client fetched whatever a server named as a large file.

The other reviewers of the round, on the same build:

- **Beside Git, a commit-msg hook that adds to the message (a sign-off),
  with something the user had staged, left Git's index behind nv's
  commit**, and the user's next `git commit` took nv's changes back. nv
  knew its own commit by its message; the step that makes the commit now
  knows it by having made it.
- `nv git commit -a` with nothing to commit dropped what had been staged;
  `nv git restore` of a file staged as new and then edited was refused;
  ignore rules did not match `Secret.env` against `secret.env` on a file
  system that takes them for one file, where Git does; merging a tag gave
  another message than Git's, and another id.

The last two reviewers of the round, with random testers again (about
290,000 steps between them), found:

- **Beside Git, `nv restore <dir> before-sync` left Git on the commits
  the sync had brought** until the next command of nv's, and a plain
  `git commit` in between recorded the undoing of another writer's work,
  which the next push published. Git goes with nv at once now.
- **Beside Git, a sync killed while it brought Git along left Git's
  index on the old tree** with every command saying all was in step; a
  plain `git commit` then reverted what had arrived. Git is brought along
  in an order a kill cannot break: objects, then the index, then `HEAD`.
- **A push that landed without the workspace hearing so (killed) made
  the next commit of the same file a conflict with itself.** A
  workspace's commits are now known on the ref by their message and
  their changes, wherever the server put them.
- A restore wrote half its files before finding a tracked directory it
  could not go into; a watcher missed a directory moved away and another
  made in its place; `nv git status` changed what `nv status` listed; a
  file put back with a sync's markers in it could be committed; a
  checkout went through a link to a directory; a workspace made by
  `nv git clone` had nowhere to set its work aside to.

Those are fixed, each with a test that failed first. The concurrency,
kill and store results of the rounds before held again: no lost content
in 27,000 restores, no panic, no hang, no store damaged, every `verify`
clean.

In the tenth round the reviewer sending crafted input found the ninth's
checks holding, name by name, and went around them:

- **Two names a file system takes for one let a checkout write outside
  its directory.** A tree with a link `Link` to `../outside` and a file
  `link/pwned` is two paths to Git; on macOS the directory `link` made
  for the file became the link, and the file was written through it. The
  server now refuses a commit or a tree with names that differ only in
  case or in how their characters are composed (the directories on the
  way included), and a client on a file system that takes them for one
  refuses to check out or sync such a tree.
- **A path longer than a file system takes, or a tree 20,000 directories
  deep, made a ref nobody could sync**, the deep one by overflowing the
  client's stack. Paths are held to 1,024 bytes on both sides, and the
  depth of what is handed over with them.
- **A directory's id, taken over from another repository, could be given
  to a file**, and the ref could not be synced again. A server that went
  silent on a connection kept from an earlier request was waited for
  until the command's own limit; each request now has a connection of
  its own. A client took a ref that went backwards, and a merge, from a
  server: it refuses both.

The reviewer of recording, with 180,000 steps of random testing (no lost
content in 24,000 restores, nothing written outside, no store damaged):

- **One file reported under two spellings (`a` and `A`, on a file system
  that takes them for one) recorded a state with the same path twice**,
  which nothing could read again: not `since`, not `commit`, not
  `restore base`. A watcher seeing a rename that changes only the case,
  and an edit, did the same. Reported paths are taken once each, as the
  file system has them.
- **A link to a pipe made every walk wait for ever**: checking whether a
  file could be read opened what the link led to. A link is read as a
  link and nothing more.
- Before the first commit, `nv git status` changed what a later commit
  published; a restore wrote half its files before finding a directory
  it could list and not empty; a pipe nobody tracked was replaced by a
  file; the snapshot made before the first commit could not be gone back
  to; a fork that failed left a copy that was not a workspace.

The reviewer of many writers (55,000 steps, 1,500 kills; nothing lost
under concurrency, no duplicate, no panic) found the worst thing of the
round, and it was a fix of the eighth's:

- **After `nv git status`, a command of nv's killed in its first
  milliseconds made what was not committed the workspace's commit**, and
  the next push published it, as a commit called "snapshot". Taking the
  snapshots back up after a look wrote where the workspace stood twice,
  and the first write said the snapshots were the last commit. It is one
  write now.
- A push that landed unheard, of a commit a sync had put on another's
  tip, still made the next commit of those lines a conflict with itself:
  a commit the server took as it was was not counted as the workspace's
  own. A file with a sync's markers in it, committed with `nv git commit`
  after a restore, was pushed; a push refuses it now.

The reviewer beside Git and of nv's own Git commands (32,000 compared
steps, 790 kills of publishing) found nothing lost, written outside,
hung or damaged, and:

- **Beside Git, a hook that staged a file of its own, while the user had
  something else staged, left Git's index without that file**, and the
  user's next `git commit` removed it from history. After a commit, every
  path the commit changed is brought up in Git's index, not only those
  nv named.
- **Beside Git, a file the user had removed from Git (`git rm --cached`)
  was put back by `nv commit --recorded`** when nv had once seen it go
  and come back. Its removal is the user's.
- `nv git add` of a file removed with `git rm` and made again as it was
  did not take the removal back, and the next `commit -a` removed it; in
  a merge that stopped, `reset`, `restore --staged`, `rm` and `mv` of the
  conflicted file did not do what Git does (`mv` is now refused as Git
  refuses it; the others end the merge or settle the path as Git does).

In the eleventh round the reviewer sending crafted input went around the
tenth's checks again, and wrote outside a directory once more:

- **Names APFS takes for one and lower case alone does not, let a
  checkout write outside its directory**: a link `ss` to `../outside` and
  a file `ß/pwned`; the same with `s` and `ſ`, `fi` and `ﬁ`, `σ` and `ς`,
  and a dozen more. The tenth round's fix folded names as NFC and lower
  case; both sides now fold case as Unicode does in full, as APFS does
  (lower, upper and lower again), and take more pairs for one where in
  doubt, never fewer.
- **Names that collide across two commits, two pushes, or a commit and a
  directory set whole were taken by the server**, which only looked
  within one commit, and every macOS client was then refused the ref.
  The server now keeps the folded spelling of every path on each ref,
  the directories on the way and the entries of directories set whole
  included, and refuses a push that would give a path a second spelling.
  The honest form of this is a writer on Linux committing `Readme` one
  day and `README` the next.
- **A directory whose files were never sent, a file entry holding a
  directory's id, and paths too long once the place a directory is set
  at, or several handings-over, are counted, were taken by the server.**
  It now keeps, for each directory handed over, what is in it and the
  longest path below it, and refuses a push setting a directory that is
  not whole or would make a path too long.
- **A client checked length and depth only the first time it saw a
  commit**: the second sync of a 20,000-deep tree overflowed its stack,
  and a path that fits 1,024 bytes but not below where the workspace is
  left it half-written. Both are checked at every arrival, against what
  is left of 1,024 bytes once the workspace's own place is counted,
  before anything is written.
- **The answer to a push could move the ref backwards**, and the client
  removed another writer's file to follow it. The forward-only check of a
  sync is made of a push's answer as well. And an answer is read to at
  most 1,024 MB (`NV_ANSWER_MB`): a server that never stopped sending
  took the client's memory with it.

The server's checks are tested by `server/test/hostile.ts`; the client's,
against a server that lies (it passes requests to the real one and
changes the answers), by `tests/lying_server.rs`.

Publishing beside Git was measured by a reviewer at 3 to 14 times
`git commit`, on a clone with no commit-graph: taking Git's new commit in
asked Git for "what is behind this and not behind that", which without a
commit-graph is a walk of all history. A commit made on the commit
already known is now asked for by itself.

The link check costs a look at each directory: `--tracked` on oxc takes
19.3 ms where it took 18.1.

Two of the fixes cost speed: a fork looks over its parent first (277 ms
on oxc where it was 227), and a restore hashes the ready copy of each
file it writes and looks at what stands in the way (5.6 ms for two files
where it was 5.0).

What the eleventh round found and is now fixed, each with a test that
failed first:

- **A `nv snapshot` killed after it moved the workspace's state and before
  it logged it left a state nothing named**, and the next `nv restore`
  removed a file's only copy. A state is now logged before anything names
  it, everywhere a state is made, and a record is one write: a kill no
  longer tears a line into the next, and a torn line names nothing.
- **`nv git merge --abort` threw away an unstaged edit to a file the merge
  did not touch.** It is Git's `reset --merge` now: the files the merge
  wrote go back, the others keep what was done to them.
- **Finishing a conflicting sync with `--amend` amended the other writer's
  commit**, and a later sync undid a third writer's change. Refused, as
  Git refuses an amend in a merge that stopped.
- **A killed `nv git commit --amend` left the branch on the commit it
  replaced**, and every commit after was refused ("another workspace
  moved it"). The next command finishes the move, as it already did for a
  plain commit.
- `nv commit` opened what a link to a pipe led to, and waited for ever; it
  reads only regular files, and a link as a link.
- Beside Git, `git mv` and `nv commit --tracked` published half the move;
  the paths Git has staged are now looked at by `--tracked`, as
  `git commit -a` commits them. A lock Git left behind (`index.lock`,
  `HEAD.lock`, the branch's) is found before anything is written, where
  `nv sync` used to write the files and fail at the end, and `nv commit`
  wrote Git's index over the lock. A Git commit stopped by
  `NV_GIT_TIMEOUT` no longer leaves its locks behind.
- `nv record . a ../zz` refused `../zz` and had noted `a`; it notes all or
  none. A push refused over a sync's markers in a commit now says what
  takes them out of the chain (a commit on top does not). A restore that
  could not read a file it should have recorded no longer says it is
  done. A change to `.nv/exclude` (or Git's `info/exclude`) is seen by
  `--recorded` without being reported.
- `nv git`: `reset <path>` in a stopped merge, a merge refused over a
  local edit (nothing on stdout, exit 2), a fast-forward over a staged
  file it does not touch, `restore --staged` before the first commit,
  `rm` of a tracked link, "Initial commit", `show` of a merge, and
  `reset --hard` before the first commit now do what Git does (case 33).

The model of pushing and syncing that came next is in [Kills, crashes and waits](safety.md#a-model-of-pushing-and-syncing); the measurements of the tuning on Linux are in [Performance](performance.md#tuning-on-linux).

**The twelfth round** was given the build that added server-side union
merges, `nv note` and `nv publish`, and the new `nv git` paths. Four
reviewers: one with the server's address alone, sending what a client
never would (about 15,000 requests); three writing random testers with an
oracle of their own: many writers on one ref with kills and lost answers
(8,666 steps, 453 kills); a developer that never commits, with
`nv publish` and kills (2,520 steps, 523 kills); and `nv git` against
real Git in a twin directory (95,411 steps). What they found, each fixed
with a test or a Git case that failed first, most severe first:

- **A sync killed while it wrote files, then finished by the next
  command, wrote over what was edited after the kill**: 7 losses in 86
  killed syncs, the edit in no recorded state. A file that is neither what
  the workspace had nor what arrives is now merged with what arrives.
  Killed later, after the workspace stood on the new commit, a clashing
  sync forgot the file it left with both versions, and the next push went
  through with the markers: what the sync knows is now written first.
- **`nv git mv f ..` (and `mv f .` at the top) moved the file to the root
  of the file system**, and `mv . ..` a whole directory. A name moved into
  the top is the name alone; a destination outside the workspace is
  refused (case 38).
- **`reset --hard` removed a file `rm --cached` had let go of**, edits and
  all; `restore -- b d` with `d` a staged removal put `b` back over an
  edit; a file staged under a directory then ignored, or put back to the
  commit after `add`, was shown as gone and left out of the next commit;
  `mv` onto a tracked file already gone dropped the files moved from the
  next commit; `add -A <path>` staged the whole tree; `rm --cached` and
  `.gitignore` did not stop a file being tracked (cases 39 to 41).
- **A commit that fails its conditions landed marked as passing**: the
  runner kept the conditions it started with when the writer changed them.
  A run reads them again once its state is recorded.
- **Provisional messages reached the ref**: `nv commit <dir> <message>`
  dropped the message where the runner had committed first, and `nv push`,
  which nv's refusals named, pushed `checkpoint:` commits as they were.
  The runner's commit takes the message; under `[commit] each`, a push
  refuses provisional messages.
- **Notes were lost**: 110 of 184 reached no commit. A note now waits for
  the next commit the conditions pass on, whatever happens between; notes
  waiting together are one line joined by `; `; and commits a sync makes
  one keep all their lines.
- **A publish killed after its push landed left every later publish
  refused**, and `nv sync` said nothing came. A sync that finds its push on
  the ref says so; a publish after an unheard push syncs first.
- **The server**: one 2 MB push of 40,000 paths took 55 s and stalled
  every repository (a delete that read the whole table for each path: now
  4 s); a fetch answered every repeat of an id with another copy (419 MB
  for 26 KB asked); one commit could set `l` as a link and `l/x` as a file,
  which a client taking changes in order writes through; a change's kind
  byte was read as true or false, so one commit had 255 ids; names NTFS
  reads as `.git`, as a parent or as one another were taken
  (`.git::$INDEX_ALLOCATION`, `..\x`, `a` beside `a.`); a push sent again
  was told it had not been behind.
- Counts: "caught up 0 commits" where a fork's shared store had them;
  "0 of linked directories" where there are no links.

Not fixed, and in `TODO.md`: several stderr wordings of `nv git` beside
Git's, and one of the reviewers' timings: on a generated tree of 20,000
files, under other load, `nv git status` took 1.3 to 1.75 times `git
status`, where on oxc it is ahead. The rest of what this round left is
fixed since, and listed under "Fixed since, of `nv git` and of rules":
rename pairing and score, the order of mode lines in a rename, `--stat`
names, quoting, `mv`, a push the server merged not saying whose commits
it was merged with, and a full `nv git log` of a history with one commit
of 20,000 files, which took 33 ms against Git's 2.1 and takes 3.7 against
2.4.

**The thirteenth round** was given the build that added Git's verbs toward
a server's ref (`fetch`, `pull --rebase`, `rebase --continue`), commits put
on the tip one by one and settled into the writer's own commit, merge
drivers and `tools/merge-cst`. Four reviewers: one with the server's
address alone (about 20,000 requests); three writing random testers with
an oracle of their own: three to six writers on one ref through `nv git`,
with kills and answers dropped after the server acted (3,340 steps, 108
kills, 133 answers lost); `nv git` against real Git in a twin directory
(17,686 steps); and drivers, against Git merging the same histories and
against properties `merge_cst.py` must keep (4,720 twin merges, 571
syncs, 3,200 random merges of its own). What they found, each fixed with
a test or a Git case that failed first, most severe first:

- **A file staged before `git pull --rebase` kept its staged copy through
  the pull, and the next commit took the other writer's line back out of
  the ref.** The pull is refused as Git refuses it; `nv sync` refuses
  where the ref changed a staged path. At a pull that stopped, a file
  settled and added but not committed let a second pull or a push go
  through, dropping the writer's commit or landing it without its change;
  undoing the pull kept what was added during it staged, and a plain commit
  then committed the other writer's line as this writer's change. Nothing
  moves now until the commit is completed or the pull undone, and undoing
  it gives back the index as it was.
- **A commit's header was taken as any bytes.** A `parent` line there gave
  every client's Git history a parent the ref did not have (a merge on a
  ref of one line, or a parent nobody had), and an empty one made the ref
  impossible to export. Both sides hold it to an author line first and no
  `tree`, `parent` or NUL in the header.
- **A link to 5,000 bytes, to a NUL or to nothing, was taken**, and no
  client could sync the ref, or push the fix, again. **An empty file
  could not be fetched by itself**, so a sync of a ref holding one failed
  for everyone.
- **`merge_cst.py` called merges clean that were not.** A unit put after
  one with no line end of its own ran into it (`# note` and `b = 2` became
  one comment); a list one side removed went with the items the other put
  in it. A clean result now has to read back as the units merged. Of the
  reviewer's 1,600 random merges, 128 broke a property before and 8 do now,
  all of them a unit moved between sections; 16,000 units put in at one
  place take 0.3 s where they took 16.
- **`.gitattributes` macros were not read**, so the server merged by union
  a path Git gives a driver. **The server's union merge had no bound**: one
  push of 200,000 reordered lines held it for seconds and the watchdog
  restarted it; and a dozen union pushes at once had half refused.
- **A merge driver that never returned went on after `NV_TIMEOUT` stopped
  the sync**, and wrote into the workspace without its lock. One killed by
  a signal had its half-written result taken as the conflict; one that
  exited 0 and left markers had them committed. A file name with a newline
  broke the notes of what a sync left unsettled, and a push went through
  with the markers on disk.
- **`git fetch` left `log origin/<ref>` unable to name the commits it
  brought**, and after a push never heard back left origin behind the tip.
  `nv restore` over an edit a push had recorded did not say where it was
  kept. A union push sent again was not told what was merged; `after` took
  `0x1` and an empty value.
- **`nv git` beside Git**: `merge origin/dev` made another commit than Git
  ("Merge remote-tracking branch"); annotated tags with a blank message or
  runs of empty lines were other objects; `pull` on a branch that follows
  nothing merged anyway; `checkout <branch>` of a branch only origin has
  was taken for a path; the empty tree was unknown; and revisions nv does
  not look for (`HEAD@{0}`, `HEAD^@`, `:/text`, `origin`) were answered with
  Git's error for a name that is nothing, not refused (case 48).

Not fixed, and in `TODO.md`: the rest of what the Git reviewer found of
output and exit codes, a failed `merge` that leaves a staged file deleted
where Git writes it back, a ref
whose first commit has no rules taking the rules a union push states, ref
names Git cannot hold, and the reviewer's timings: on 5,000 files and 43
commits, a full `nv git log` takes 16 times Git's, `ls-tree -r` 8 times
and a diff of two revisions 4 times (`status`, `add`, `commit` and `fetch`
are at parity or ahead).

The same four were given the build with those fixes, told what each
changed, and asked to break them (about 15,000 more steps and 12,000
requests). Every finding of the first pass held but those in `TODO.md`.
What the second pass found, fixed the same way:

- **What was added at a stopped pull to a file a later commit of the
  writer's also changed was lost** under that commit's version, and a
  catching-up after a push that unstaged a file lost what was staged of it
  and not on disk. Others added at a stop go on the last commit; what is
  unstaged is kept as a state, and named. A completion killed in its first
  milliseconds left the workspace naming a commit never written, which no
  command could open: it is stored before it is named. A branch left
  behind by such a kill is taken along; staging a completion spent is no
  reason to refuse a pull.
- **A link inside a directory set whole got past the check of a commit's
  own changes**, and the ref was again one nobody could sync: the server
  checks the links of a directory handed over, or their contents when they
  come, and a client opens such a directory for its links.
- **Headers Git's `fsck` refuses** (no committer, a date or zone that is not
  one, two authors, no email, no end) were taken, and a Git that checks
  what it is given refused the export. A server takes, and a client takes
  from one, only what `fsck` would.
- **A macro set on one line and unset by a later one still expanded**:
  attributes are filled as Git fills them, the line of highest priority
  first, each once. **The union merge was bounded by file and not by
  push**: sixteen files of 248 KiB held the server for 2.4 s; a push's
  merging is now bounded as a whole.
- **`merge_cst.py` called clean a unit run into the next under the same
  name** (`a = 1` and `@d` read as `a = 1@d`, and `f` lost its decorator),
  and Lean units with no line end between them: the read-back compares
  text, and Lean units that run together are a conflict. **A driver killed
  inside a shell** (an exit above 128) and **one that started a process in
  a session of its own** are stopped and give no result, as Git has it.
- **`nv git`**: tag messages given in several `-m`, or with lines of `#`,
  made other tags than Git's, and a tag of a tree said it tagged a commit;
  merging a revision that is no branch's name made another commit ("Merge
  commit"); `checkout -b b origin/b` followed nothing, and pull was then
  refused; an amend refused in a stopped merge staged the markers first;
  `tags/<t>` and `remotes/<r>/<b>` were not read; and a tree or a file named
  where a commit is meant read as a damaged store (case 49).

A third pass, given the build with those fixes (about 13,500 steps, 700
kills and 12,000 requests), found every second-pass fix holding but the
items `TODO.md` lists, and these, fixed the same way:

- **An undo at a stopped pull, killed while it wrote files, left the
  workspace half undone**, still at the stop: going on from there with
  Git's verbs (add, commit, push) took the other writer's committed lines
  off the ref, 17 times in 27; and an undo run again after a later kill
  refused, leaving the stop's index on the commit gone back to. An undo now
  notes where it goes, from where, and from which commit the branch is to
  be taken back, before the first file is written; while the note is
  there, nothing records, commits or pushes, and the undo run again
  finishes the work from what was recorded, not from the half-written
  files (as an arrival cut short is finished). A file edited between the
  kill and that second run, so that it is neither what the undo went from
  nor what it goes to, is recorded before it is written over, and the state
  that holds it is the one named as kept.
- **A driver went on after nv was stopped** by SIGTERM, SIGINT or SIGHUP
  (as `timeout(1)`, a supervisor or a Ctrl-C stops it), and wrote into the
  workspace without its lock: what nv started is stopped first, then nv
  ends as the signal would have ended it.
- **The server took a link's content sent by itself** (`PUT
  /objects/<id>`) after a directory holding that link had been handed over
  without it, and the ref was again one nobody could sync; **dates past a
  64-bit `time_t`** got past the check of headers. **`nv commit` and `nv
  git commit` wrote a name or an address as the environment gave it**
  (`A <b>`, a line end), which the server then refused, so the writer's own
  commit could not be pushed: both are cleaned as Git cleans them.
- **`merge_cst.py` read a unit whose own text names it (a list item, a
  heading, a function's name) edited on one side and taken out on the
  other as taken out and added**, and brought it back; two different edits
  of one list item were both kept. Both are conflicts. Only a list item
  that holds a place (`TBD`, `TODO`, `none yet`, `n/a`, `...`, `empty` and a
  few more, alone, in brackets or emphasis or not: `(none yet)`, `*(empty)*`;
  a bare `None`, `todo` or `empty` among other items is an item like them)
  may be put in place of by both sides, each with its own items; any other
  item replaced differently by the two, or taken out by one and replaced by
  the other, is a conflict. An item with a list of its own below it holds
  no place. On 800 random merges, 183 are conflicts where 162 were before
  the third pass.
- **`nv git`**: a tag and a branch of one name were the branch, where Git
  takes the tag (and says the name is ambiguous); merges of `tags/<t>`,
  `refs/tags/<t>` and `remotes/origin/<b>` were "Merge commit"; `merge` of a
  revision nv does not look for answered with Git's error, not a refusal;
  `branch -d` deleted a branch merged to HEAD and not to the branch it
  follows, which Git refuses (and refused one merged to that branch and not
  to HEAD, which Git deletes); `switch` went over a file staged as new and
  gone from disk that the branch gone to has; and `show` of a file by its
  id read it as a damaged commit (case 50).

A fourth pass (about 11,000 steps, 600 kills and 10,000 requests) found
the third pass's fixes holding, and these, fixed the same way:

- **The note of a link whose content had not come refused that content
  as any file's**: one request handing over a directory with a link to the
  empty content made every empty file unpushable to that repository; and
  the content brought by adopting another repository's directory got past
  it, and the ref was again one nobody could sync. Nothing is noted now: a
  push that sets a directory whole walks it for its links, wherever their
  content came from, and holds each to what a link may be.
- **An identity variable set to nothing was taken as not set**, where Git
  refuses an empty name and writes an empty address; **a date Git refuses
  was taken** (`0`, `-5`: a commit with a negative date pushed to a Git
  origin failed `git fsck` there), and a zone out of range was kept. Of a
  date, nv reads only what it knows Git to read the same way (see the fifth
  pass below), and refuses with 125 a form it does not read.
- **An undo finished after a kill wrote over an edit made in between and
  named as kept a state without it**: the edit is recorded first.
- **`merge_cst.py` compared list items by likeness**, which was slow on
  long items (a list both sides rewrote, 41 KB: 62 s) and wrong below its
  threshold (`- yes` taken out on one side and made `- no` on the other
  came back). Only an item that holds a place is filled by both.
- **`nv git`**: a tag of the name of a branch only origin has was taken for
  that branch (`checkout` is refused, as it would leave HEAD on no branch,
  and `switch` says a branch is expected); `merge -m ''` committed an empty
  message where Git stops; `rev-parse --abbrev-ref HEAD` gave a name that
  finds something else; and `switch` removed a file taken out of the index
  and kept on disk, which Git refuses (case 51).

A fifth pass (about 12,000 steps, 200 kills and 7,000 requests) found the
fourth pass's fixes holding, and these, fixed the same way:

- **A `git commit -a` refused for who made it, or when, had staged every
  file first**, and the next commit of other files published them: lines
  nobody committed reached the ref twice in ten runs. Who makes a commit is
  settled before anything is staged.
- **Dates**: one before 1970 was written negative and pushed, and a Git
  origin's `fsck` refused it; forms Git reads otherwise were taken and
  written otherwise (`+01:00` after seconds, `-0000`); and forms nv does not
  read answered with Git's error instead of a refusal. A date is taken only
  as seconds of nine or ten digits before 2100 (`@` before them, or none),
  with a zone of under 24 hours and 60 minutes, `+hh:mm` or `+hhmm`, or
  none, or one out of range (this machine's, as Git has it, except after
  `@`, where it is not read); or ISO 8601 to the second, from 1970 to 2099,
  with `Z`, such a zone, or none. Seconds too few or a year out of range are
  refused as Git refuses them (128); RFC 2822, fractions of a second and
  every other form are not read (125). On 600 random environments, every
  one nv takes gives Git's commit, and the rest are refused.
- **Files of the tree were written in place**: killed, a restore or an undo
  left a file half written (a build saw empty files), and an undo finished
  after such a kill took the half file for an edit and named it as kept. A
  file is made under `.nv/writing`, in a directory of each thread's own,
  and renamed into place; a kill leaves nothing in the tree. (The sixth
  pass found the first way of it, a name beside the file, too long for a
  name of 245 bytes, left in the tree by a kill and then committed, and
  written over an untracked file of that name.) Outside a workspace, in a
  checkout to a new directory before its `.nv` exists, a short name beside
  the file is used, made only where nothing is. A checkout of 20,000 files
  takes the same time as before, within what this container varies
  (5.0–5.8 s for each way, alternating runs). The state an undo records is
  written into its note, so that a run after another kill goes on from it.
- **`merge_cst.py` took items that only begin or end like a placeholder
  for one** (`TODO: fix the auth bug`, `(urgent) rotate the keys (today)`),
  and an edit was lost: what holds a place is one of a few words, alone.
- **The server took a directory of 2^60 files in 3 KB** (shared
  directories), which no client could finish writing: a directory handed
  over may hold 4,194,304 files at most, counted with those handed over
  before, and so may all a push sets whole (the sixth pass set one such
  directory 64 times in one push). A directory handed over before files
  were counted is counted when it is first built on, and taken to hold
  links. **A push that set a large directory walked all of it each time,
  for its links and its files**: the walk now goes only where a link is
  below, and not again into a directory found whole and sound. Setting a
  directory of 2,021 trees, each holding a link, takes 1.1 s the first time
  on the local runtime, where every repository shares one process and
  waits; set again, 0.03 s.
- **`nv git`**: `merge -m x -m y` kept only `x`, and a merge's message was
  not cleaned; a tag without a message of an annotated tag named the commit
  under it; `--abbrev-ref` gave `origin` and `refs/tags/y` for branches of
  those names; `checkout -b` in a merge that stopped was refused, where Git
  makes the branch (or refuses while a file is unmerged); and `merge -m ''`
  that would only move the branch forward is refused, where Git moves the
  files and not the branch (case 51).

A sixth pass (about 10,000 steps, 300 kills and 5,000 requests) found the
fifth pass's fixes holding but the way files were written, and these,
fixed the same way: the file bound per push and for directories counted
before (above); an adopt that asked the repository once for each
directory it held (1,011 trees: 11.9 s, now 7.4 s); `git push origin <b>`
where `b` also names a tag or a remote's branch, which Git refuses and nv
pushed as a new branch; `checkout -b` in a merge with a file unmerged,
which Git does unless told `-q`; ISO dates Git takes at the edges of its
years, which nv refused as Git refusing them (now 125); and `- ...`, not
taken for a placeholder (case 51).

## The seventh pass

The reviewers were given the build with what the model of stopping found
([Kills, crashes and waits](safety.md#what-the-model-of-stopping-found))
fixed, and were told of each fix. What they found:

- **A sync killed once it had written its files, and finished by the
  next, took what it had written for the writer's edit** (a regression
  of the fix for files written after a kill): a line added next to the
  ref's change became a conflict with nothing, an edit to a file left
  with both versions put markers within markers and, settled, a line of
  the other writer's reached the ref twice, and a driver whose output
  differs between runs had its merge twice. An arrival now notes each
  file as it writes it; finished, a file as it wrote it is done, and one
  written since is the writer's, on top of what arrived. Only a file it
  had not written yet is recorded as the writer's and worked out again.
- **A file the ref changed, removed after a killed sync, wedged the
  workspace for good**: worked out again, it could not be merged as
  text, and everything that could have moved the workspace was refused
  while the sync was cut short. A removal, a directory or a link written
  since stands as the writer's change on top of what arrived.
- **One lying answer to `locate`, after a push not heard back from,
  wedged the workspace**: it was saved as where the workspace stood. An
  answer is now held to the ref's own log, and not taken otherwise.
- **A push not heard back from that the server had put on a newer tip
  made the next push a conflict with itself**: a push after one not
  heard back from, and not found as it was sent, catches up first.
- **The server's bound on files was per push**, so pushes of 160 bytes
  each set a large directory under one more name; and trees the
  sixth-pass server counted wrongly kept that count. What a ref holds
  set whole is bounded as one directory is, and counts are made again.
- `nv git`: a pull settled by taking the other writer's version could
  not be gone on from (`git add` staged nothing, and `rebase
  --continue` refused it as not added); `git push origin origin/dev`
  beside origin's `dev` was refused, where Git takes a match under
  heads before one under remotes; and `git push -q` toward a server of
  nv's was not quiet.

Left as they were then, and fixed since: a settling that comes to the
other writer's version kept the workspace's commit, empty, where Git
drops it (mizchi/newvcs#4); under `NV_PAUSE_AT=child-started` (a test's
hold of two seconds) a driver ran to its end past the time limit, the
hold coming before the child was known to the stop (#8; it now comes
after); and a push after one not heard back from caught up and wrote
files without saying so first (#7; it now says so before it writes).

## The eighth pass

The reviewers were given the build with the seventh pass fixed. Every
reproduction of the seventh pass held. What they found:

- **A sync killed once it had written its files, and finished by the
  next, left the index at what the files were before it**, so `git
  status` and `git diff` showed changes nobody made, and `git commit -a`
  published a commit that changed nothing. Killed with the workspace
  saved where it went and the index not yet, it did the same for every
  file it wrote. Finished either way, the index now has what the arrival
  noted it wrote (a file left with both versions as the commit has it),
  and each such file is read once more by the next look.
- **A sync killed after a driver's merge was written, and finished with
  another driver, merged the commit again with the new one**: the file
  stayed as written and the commit disagreed with it, so markers on disk
  were no longer held as unsettled and a push sent a merge that was never
  on disk, or a clean merge was said to hold both versions. A file of the
  commit's own the arrival wrote, and nobody touched since, is now the
  merge: with markers, still to be settled; without, what the commit has.
- **At a pull with `--rebase` that stopped, a file settled to the other
  writer's version was taken as added**: `git commit -m` with nothing
  added ended the stop, where Git refuses (the file is unmerged until it
  is added). The files a pull held out are now unmerged to `nv git`, as
  at Git's rebase stopped there: `git status` shows them `UU`, a commit
  before they are added is refused with Git's words, and `git commit -a`,
  refused before, adds them as Git's does. Settled to the other writer's
  version and added, the commit is completed under the message given; it
  kept its own before.
- **The server**: with the ref's log agreeing, a lying answer to
  `locate` naming the workspace's newest commit, which no push had sent,
  was taken. While a push is not heard back from, a commit of the
  workspace's own named by `locate` must be at or below the last that
  push carried. And a workspace a lying server told a false place stayed
  there with the server honest again, with nothing to say what to do:
  the refusals now say that `nv remote` again makes it ask anew.

Fixed since (filed as mizchi/newvcs#4 and #5): a settling that leaves
the workspace's commit with nothing in it now drops the commit, as Git's
`rebase --continue` does (`nv commit` given no message does the same),
and `git commit -m` there has nothing to commit; and no push goes ahead
while a pull is stopped, whatever the held files hold. While it is
stopped, `git diff` is refused as it is during a merge with conflicts:
Git shows a combined diff there, which nv does not speak.

Fixed since (mizchi/newvcs#13): `nv git status` with many untracked
files took a snapshot of every one of them, reading and hashing each, to
print one line for their directory. It now asks the snapshot about the
tracked files only, and finds what is untracked as Git does: it lists
directories and reads no file, goes into a directory only where something
tracked is below it, and stops looking in an untracked one at its first
file the rules do not leave out. Measured on a 4-core Linux VM, medians of
15 runs, the old binary and the new one on the same files:

| | before | after | Git |
| --- | ---: | ---: | ---: |
| one tracked file and 30,000 untracked ones in one directory | 100.4 ms, 20 MB | 10.9 ms, 12 MB | 2.3 ms, 12 MB |
| 17,000 tracked files in 1,000 directories, one edited, one new, 3,000 untracked in `target/` | 149.0 ms, 34 MB | 28.8 ms, 12 MB | 21.1 ms, 12 MB |

(The reviewer's 0.9 s and 320 MB for the first were on their machine, under
load; both binaries were measured here.) The `nv git status` row of the
[Linux tuning table](performance.md#tuning-on-linux) is from before this change. Both are also from
before `nv git status` stopped copying and hashing every tracked path
three times (see "Fixed since, of `nv git` and of rules"), and were not
measured again.

Fixed since (mizchi/newvcs#12): `switch`, `reset --hard` and `merge` of
`nv git` killed half-way left some files of the other commit, the branch
where it was, and nothing to say so: a commit would have taken those files
for edits. Each now works out the whole move first (every file and what it
was and becomes, the commit the workspace goes to, Git's state in `.nv`,
the branch), notes it in `.nv/git-moving`, and then makes it with the same
code that finishes it. The next `nv git` command that writes finishes a
move it finds noted, leaving a file changed in between as it is, on top of
where the move went; one that only looks says it is looking at half a move;
`nv snapshot` and `nv commit` refuse until it is finished. The note costs
nothing that shows: a switch there and back of 52 files of 17,000 took
106.6 ms before and 103.9 ms after, one of 30,000 new files 2.22 s before
and 1.94 s after (the same 4-core VM, medians, the old binary and the new
one on the same trees).

Fixed since (mizchi/newvcs#10): a file taken out of Git with `git rm
--cached` and then left out by a rule was kept in every commit nv published
beside Git, and its removal stayed staged. Its removal is now published with
the rest, as `git commit` publishes it, and the file stays on disk. Only a
file the rules leave out is taken: one they do not would be found on disk and
published again, so its removal stays the user's to commit. `git commit
--only` takes a file named to it from the disk, so such a commit is made in
an index of its own read from the commit Git is on, with nv's paths added and
those removals taken out; Git's index is then brought up to it for those
paths alone. No Git command is added to an ordinary publishing: the
removals are read from the list of staged paths already asked for. On a
4-core Linux VM, publishing one recorded file of 17,000 beside Git took
154.1 ms before and 154.0 ms after (medians of 20, the old binary and the
new one on two copies of the same tree).

Fixed since (mizchi/newvcs#21): `nv git mv` looked at what a link at the
destination leads to, where Git looks at the link. A file moved onto an
untracked link to a directory went through the link into that directory,
written beyond a link and recorded as moved under it; one moved onto a link
that leads nowhere replaced the link. Both are refused now, as Git refuses
them ("destination exists"), and nothing is touched. A file staged or
committed and then matched by a new ignore rule (mizchi/newvcs#22) was not
dropped by `commit -a` in any way tried: a rule for the file or for its
directory, in `.gitignore` above or beside it or in `info/exclude`, the file
edited, untouched or removed, the command run from a subdirectory. Case 55
keeps all of these.

Fixed since (mizchi/newvcs#20): a workspace reset to an older commit
(`nv git reset --hard HEAD~1`, a switch back) and then restored to a state
it had recorded before stayed on the older commit, with the state's files as
its own changes: a file of a commit the reset took away came back as a file
this workspace added, and when someone had removed it from the ref since, the
next sync kept it and the next push added it back. The workspace now goes
back to standing where the state stood, on the commit the reset took away
(the ref's, or its own), with what the state had on top of it uncommitted on
top of it; the edit and the removal then meet at the sync, which refuses as
it refuses any edit of a removed file. Beside Git the workspace stands where
Git is, and the restore is what it was. Restoring the state `before-sync`
kept by its id (mizchi/newvcs#18) and a sync over a file renamed and not
committed (mizchi/newvcs#19), both listed as not fixed since the ninth
round, were found refused with nothing written: a test keeps both.

Fixed since (mizchi/newvcs#23): a write through a second hard link to a
tracked file is reported, by a watcher or a hook, under the name it was
written through, and the file's own name was not looked at: a command with
`--recorded` took the file as unchanged, and a restore could write over the
edit. A look at a file now notes whether it has another name; the files
that do are kept in `.nv/linked`, and a command that trusts reported writes
looks at each of them besides what was reported. A file found with another
name that the list did not have makes that command look at everything once,
since which of the workspace's files that name is cannot be asked of the
index. On a 4-core Linux VM, in a workspace of 100,000 files with none
linked, `snapshot --recorded` of one reported file took 2.8 to 2.9 ms
(medians of 60) before and after, and `status` 130 to 139 ms before and 134
to 147 after (medians of 20 to 30, four rounds each, with the order of the
two binaries swapped; the fastest runs 108 to 119 and 111 to 117 ms): the
same within what the machine varies by.

Fixed since (mizchi/newvcs#24): a file rewritten in a workspace while
`nv fork` copied it, and given back its size and its time, could go unseen
in the fork: the fork's files all changed, to the file system, when they
were copied, so the index that came with them vouched for the new bytes as
the old. The fork now looks at the original's tracked files once more after
the copy, a stat each and nothing read, and does not take the index's word
in the copy for any file that changed in the original since the look that
began the fork. On a 4-core Linux VM, forking a workspace of 17,000 files
on tmpfs took 168 and 179 ms before and 169 and 177 ms after (medians of 20,
two rounds); the look added is what `snapshot --tracked` costs there, 9 ms.
(On ext4, which has no clones, the same forks took anything from 0.2 to 2.9
s whichever binary ran.)

Fixed since (mizchi/newvcs#35): on a file system without clones, a fork of
a workspace that has its store inside it (`nv git init`, `nv git clone`,
`nv adopt`) copied the store byte for byte. On Linux the store's logs
(`objects.seg`, `git.map`, `roots.map`) and their indexes are now cloned
where the file system clones, and are otherwise the same files under a
second name: a hard link, which an append-only file allows. Each store
then takes in what the other appended, as two workspaces on one store do,
under the one lock the file itself is. The refs are copied, so a branch
stays each workspace's own; the indexes are replaced whole when they are
rewritten, so each store comes to have its own. Either workspace can be
removed and the other stands. The store's ready copies of files and trees
are carried only where carrying them is a clone, and are made again when
next needed. Where a link cannot be made (another file system, a store
that is someone else's), the logs are copied as before. On a 4-core Linux
VM, ext4, a workspace of oxc (17,540 files, 149 MB) with 300 commits in a
store of 162 MB inside it, of which 136 MB are ready copies (five forks
each, into new directories):

| | Before | After |
| --- | --- | --- |
| `nv fork` | 745 to 1,137 ms | 444 to 693 ms |
| Disk a fork takes | 313 MB | 151 MB, the files |

What is left is the files themselves, which ext4 can only copy. (Forking
into a directory just removed takes 3 to 6 s there with either binary:
the disk, not nv.) What it costs: the fork and the workspace it came from
have those logs in common for good, so something that writes into one in
place, or `chmod -R` on one workspace, reaches the other, as it does for
two workspaces on one store.

Fixed since (mizchi/newvcs#34): rewriting many files was three times as
slow as Git, and none of it was the writing. Before a switch, the check for
untracked files in the way read and decoded every directory on the way to
every path again (three quarters of the instructions of a switch); every
name of every directory read was folded as Unicode folds it to see whether
it was `.git` or `.nv`, though nearly all names are ASCII; ids were written
in hex one `format!` a byte; each file written asked after its directories,
the store's directory for it and nv's own directory of files being
written, and opened the store's ready copy twice, once to check it and once
to copy it; `nv git checkout -- <paths>` looked over the whole tree twice;
`nv git log` decoded, and checked, every changed path of every commit to
print a subject line; and `nv export` asked Git about every object, which
for an object Git does not have takes it 88 system calls. Now a directory
is read once in a command and asked after once in a move (forgotten when a
link is written or a file removed), an ASCII name is compared as it stands,
the ready copy is read, checked and copied from as it stands open, a log
reads a commit's parents and message and stops, and a repository whose
objects are all loose files is asked nothing. On a 4-core Linux VM (Xeon,
2.1 GHz), tmpfs, Git 2.43, three runs each:

| | Before | After | Git |
| --- | --- | --- | --- |
| Switch between two commits that differ in all of 30,000 files (600 directories, 630 bytes each) | 2,930 to 3,120 ms | 790 to 900 ms | 430 to 550 ms one way, 830 to 1,000 the other |
| System calls of that switch | 1,064,000 | 439,000 | 368,000 |
| `log --format=%s` of those two commits | 224 to 258 ms | 8.2 to 8.6 ms | 2.8 to 3.7 ms |
| `checkout -- .` over 10,000 changed files of 100,000 | 1,670 to 1,740 ms | 580 to 610 ms | 325 to 345 ms |
| `nv export` of 300 commits of oxc into a new bare repository (24,707 objects) | 9.6 s | 2.8 s | |

What is left: a switch looks over the whole tree once, as `status` does,
asks about each file it is to write three times before the first is
written, and writes them one after another on one thread; going back reads
each changed file to know what it is, which Git, discarding it, need not.
A commit never checked out before is slower the first time (1.8 to 2.3 s
for the 30,000 files, where it was 3.9 to 4.3), since each file's ready
copy is made in the store before it is copied. An export into
a repository that has packs still asks Git about each object, and writes
loose objects, one file each. The store's first whole checkout of 100,000
files takes 3.4 s there where `git worktree add` takes 1.1 to 1.2, and the
next one 1.1: on a file system without clones each file of the first is
written twice, into the tree the store keeps and from there into the
workspace, and that tree is 400 MB of tmpfs for 61 MB of files.

Fixed since (mizchi/newvcs#36), of large files: a delta saw only the last
megabyte of the version it was made against (zstd, at the level used here
and given a dictionary, reads no more of it), so a file of more than a
megabyte or two with a byte changed near its start was stored whole again;
recording one held four copies of it in memory; and every command that
opened a store read into memory all of its segment that the index did not
yet cover, which for a store with one large file was the file. A version
of 512 KB or more is now matched against over long distances and used
where it lies, not copied (a smaller one is compressed against as before,
to the same bytes); a large object that is stored as it is, is written
from where it lies, one that does not compress is found out from a sample
of it, and one of more than 8 MB is not kept in memory once written;
opening a store reads what each record says of itself and steps over the
rest. Found on the way: a file that begins with the four bytes a zstd
dictionary begins with could not have its next version recorded at all
("Allocation error"), since zstd read it as a dictionary. On a 4-core Linux
VM, tmpfs, a file of 1.5 GB of random bytes:

| | Before | After |
| --- | --- | --- |
| Recording it (`nv snapshot`) | 6.8 s, 6.1 GB at most | 3.1 s, 3.1 GB |
| Recording it with one byte changed | 12.8 s, 6.2 GB, 1,610 MB more in the store | 7.4 s, 3.2 GB, 2.7 MB more |
| `nv status` afterwards | 2.0 s, 3.1 GB | 13 MB, at once |
| `nv commit` of it | 2.6 s, 1.5 GB | 1.8 s, 1.5 GB |

What is left: a file of 4 GiB or more is refused, since a record says how
long its object is in four bytes; a version of more than 2 GiB is beyond
what a delta can reach back; a file is read whole to be recorded, and held
whole to be written, so memory is still a multiple of the largest file;
and nothing fetches a large file only when it is opened.

Fixed since (mizchi/newvcs#37), of filters: with no Git beside a workspace,
a file at a path `.gitattributes` puts under a filter (`*.bin filter=lfs`)
was published as it was on disk, where Git publishes what the filter makes
of it; exported to Git, the file itself stood where a pointer belongs.
Running filters was decided against: a process for each file, on the path
that is to cost what changed, and LFS wants a Git remote's configuration.
Such a file is now refused where it would be published: `nv commit` names
it and the filter and commits nothing; `nv git add` and `nv git commit -a`
refuse as what `nv git` does not speak, with nothing staged. The attribute
is read as `merge` is, through macros and the nearer file first, and
answers as `git check-attr filter` does for the lines of the test. What a
commit made before this published, `nv export` writes as the commit has
it: it cannot tell a file from what a filter made of one. A commit of
1,000 changed files of 10,000 (4-core Linux VM, tmpfs): 41–53 ms before
and 40–52 ms after where no attributes file says `filter`, 40–49 ms before
and 41–60 ms after where one does (about 5 µs a changed path, for reading
the rules again for each).

Fixed since, of `nv git` with no Git beside it (what `TODO.md` kept of the
thirteenth round; cases 63 to 67, and 18):

- **A switch goes by the index, as Git's does.** Where the index already
  had what the branch gone to has, nv refused ("local changes would be
  overwritten") or wrote the branch's file over the one on disk. The file
  is now left as it is and nothing of it stays staged. A tracked file
  gone from the disk is no longer in the way of writing it, and one that
  HEAD and the branch both have stays gone.
- **A name that is two things is refused as Git refuses it**: a revision
  that is also a file's name, given without `--` to `show` and `reset`;
  a branch made from a name a tag has too, the current branch's included
  (`branch <new> <start>` is now spoken). `log <rev> --` and `show <rev>
  --` take the bare `--`; the second printed nothing.
- **The empty tree is known by its id** in `rev-parse`, `ls-tree`, `show`
  and `diff`, not in `cat-file` alone.
- **What is said**: a merge names files as they are, without quoting; a
  message given to a merge that only moves the branch is said to be
  ignored; nothing to commit is found before an empty message is; `switch
  -c` with nothing to start from names no files; `status` and a commit
  that finds nothing tell paths from where they are run, and the
  directory itself is `./`; a path given twice to `rm` is removed once;
  `add` with nothing given says so on its errors; a tag with an empty
  message has no blank line for it.

Fixed since, of a push with nothing to push: from a workspace with no
commit of its own, to a ref the server did not have, `nv push` sent
nothing, left the ref not existing, and said `0 file contents sent; nothing
else came from the ref`, as after any push. It says now that no commit was
made in the workspace and that the ref does not exist until the first
commit pushed makes it. Nothing else of the push changed.

Fixed since, of names (what `TODO.md` kept of the twelfth and thirteenth
rounds; cases 68 and 69):

- **A ref has a name Git can hold.** A ref is exported to Git under its
  name, and the server took names no Git branch has: `.a`, `a..b`,
  `main.lock`, `-x`, `HEAD`, a name ending in a dot. It took `a/` and
  `a//b` for `a` and `a/b`, so that one ref had several addresses. And it
  took `a` beside `a/b`, and `main` beside `Main`, which no Git on any
  file system holds together. All of these are refused now, by the server
  where a ref is named and by `nv remote` before anything is sent; a new
  ref is compared with the refs the repository has, folded as file names
  are. A deployed server that already holds a ref under such a name no
  longer answers for it: look at its refs before deploying this.
- **A rules file that is a link is not read.** nv followed a `.gitignore`
  or `.gitattributes` that was a symbolic link, and took its rules from
  wherever it led, outside the workspace too; Git reads neither (since
  2.32). So nv left out files Git adds, converted line endings Git leaves,
  and merged by union where Git stops. The files are now opened without
  following a link, in a working tree and in a tree alike, and a link
  there is tracked as the link it is. Rules outside the tree
  (`.nv/exclude`, `.git/info/exclude`, the user's own) are read as before.
- **A link at `.gitmodules` is in no tree**, under any name a file system
  takes for it (`.GITMODULES`, `GITMOD~1`, with what HFS+ ignores or NTFS
  drops). Git reads that file from wherever a link leads, so it adds no
  such link and checks none out. The server refuses a commit or a tree
  with one, a client refuses one from a server, and `nv git add` refuses
  it with Git's words and Git's exit code.
- **A file whose name no tree may have is refused before it is recorded.**
  A file named `git~1`, `.GIT` below the top, anything under a directory
  `.Nv`, or a path over 1,024 bytes was taken by `nv snapshot` into a
  commit that nothing could decode again: every later command stopped at
  it, and removing the file did not help. The snapshot (and so `commit`,
  the watcher and the hook) now refuses, names the file, and says the
  ways out: rename it, remove it, or leave it out with a line in
  `.gitignore` or `.nv/exclude`. To `nv git status` it is a file that is
  not tracked, and `nv git add` refuses it, as Git does. Nothing nv
  writes as a commit is written unless it can be read (`Commit::store`).
  A workspace that an older nv left stuck this way is not repaired.

Fixed since, of `nv git` and of rules (the same list; cases 70 to 85):

- **A hint names a command that works.** `add` of an ignored path told
  the user to run `git config set advice.addIgnoredFile false`, which nv
  refused and Git 2.43 does not have; `branch -` added a hint Git 2.43
  does not give. Both are as Git 2.43 says them now, `advice.<name>` can
  be set, and `advice.addIgnoredFile` set to false leaves the hint out
  (case 89, which compares only whether a hint is given: a later Git, as
  on the macOS runner, words them otherwise and gives more).
- **`nv git status` no longer copies and hashes every tracked path three
  times.** What it lists as untracked was found with three sets of every
  tracked path, each path copied into them and hashed with SipHash, each
  of a file's directories hashed again for every file in it, and a copy
  made of every name a directory listed. The sets now borrow the paths
  from the index, hash them as a look at the tree does (`PathHasher`), and
  a file's directories stop at the first one already there. On 17,000
  files in 850 directories with no Git beside the workspace (a 4-core
  Linux VM, under other load): 123.5 million instructions to 73.9 million
  (callgrind; Git takes 37.4 million), 32.0 ms to 27.4 ms (Git 21.3 to
  23.9). Still behind Git there: what is left is a stat of each tracked
  file and a listing of each directory, as Git does, at about twice
  Git's cost per file.
- **A branch deleted and made again follows nothing.** nv kept what a
  branch followed under its name, so `branch -D main; switch -c main`
  made a branch that pushed to origin's `main`, where Git's new branch
  has no upstream and its push is refused.
- **A pull that clashes names the fetched commit by its id** in the
  markers it leaves, as Git's does (`>>>>>>> origin/main` before).
- **Line endings asked for by way of a macro are given.** `[attr]win
  text eol=crlf` and `*.bat win` stored and wrote such a file as it was,
  where Git stores LF and writes CRLF: macros were read for `merge`
  alone. The rules of line endings are now filled as Git fills
  attributes: each once, by the line of highest priority that names it,
  a macro saying what it stands for in its turn. With that, a macro
  taken off by a nearer line (`keep.bat -win`) says nothing, and a value
  that means nothing (`eol=bogus`) is still the last word on `eol`,
  where nv went on to the line below. `text=input` is read. Measured
  with the binary from before on a 4-core Linux VM, tmpfs, 20,000 files
  under `* text=auto` with a rules file in each of 200 directories
  (medians, two rounds): writing all 20,000 back 495 and 499 ms before,
  521 and 496 after; a snapshot of 1,000 changed files 41.8 and 43.4
  against 40.7 and 44.6; `snapshot --recorded` of one file 1.52 and 1.56
  against 1.50 and 1.56.
- A limit that is not a number is refused (see ["How long nv waits"](safety.md#how-long-nv-waits)).
- A merge whose driver is killed fails as Git's does, with exit 2 and
  nothing of it left (128 before; case 73).
- A commit that finds nothing to commit, on a branch gone apart from the
  one it follows, says so without the advice to pull, which Git keeps for
  `status` (case 74).
- Small things the twelfth round found said differently (case 75):
  before the first commit, `reset HEAD -- <path>` takes the path out of
  the index, where it was refused as an unknown revision; `commit -a`
  that finds nothing says so of the index as the commit would have had
  it; `ls-tree <rev> .` at the top lists the top; a commit that changed
  nothing, shown with `--pretty=format:`, ends without a newline.
- **A file the index has and the directory does not** (case 76): `mv` of
  it, or of a directory with one in it, is refused as Git refuses it
  ("bad source"), where nv renamed the directory and took the entry along
  to a name with no file; `rm` of one, and `rm --cached` of one whose
  staged content is in neither the file nor the last commit, go ahead as
  Git's do, since no file is there to lose anything from. One difference
  is kept on purpose: `switch` to a branch that has a file where an
  ignored, untracked one stands is refused, where Git writes over the
  ignored file without a word. nv writes over nothing it does not track.
- **A rename is written as Git writes it** (case 77). What the two paths
  share is said once around what differs, and the shared start and end
  may meet in one slash, so that a directory taken out is `d1/{s => }/b`
  (`d1/{s/b => b}` before); a name Git quotes is written whole, each side
  quoted for itself, in `--stat` and in the summary of a commit; a change
  of mode is said before the similarity; a binary file whose bytes are as
  they were (its mode changed, or it moved) is `Bin` with no byte counts;
  and the list after a `reset` has its paths as they are, unquoted, as
  Git's has.
- **Which files are one file that moved is decided as Git decides it**
  (case 78; it changes `status`, `diff`, `show` and the summary of a
  commit). nv scored every removed file against every added one and took
  the best pairs first. Git goes in three steps, and nv now takes the
  same: the same bytes first, by the same name where there is a choice (a
  link and a file with nothing in it move this way, and were never paired
  before); then two files of one name, where one file on each side bears
  it and three quarters of the one is in the other; then the most alike,
  of the four removed files most like each added one, and no more than a
  million pairs. The score is Git's to the number: a span of a file is
  known by Git's hash of it, so that two spans Git takes for one are one
  here. A random tester with Git beside it (`tools/rename-tester.sh`; 2
  to 21 files moved, edited, copied and removed at random; `status`,
  `diff --cached --name-status`, `--stat` and `show` compared) found no
  difference in 700 runs, where the
  binary from before differed in 12 of the first 60 and in 31 of 61 with
  families of similar files. Scoring is also what took the time: a span
  was kept as its bytes, and cut again for every pair. On a 4-core Linux
  VM, tmpfs, 400 files of 200 lines moved to another directory with 40
  lines of each changed (160,000 pairs; medians of 7, two rounds),
  `nv git status` took 10.1 and 9.9 s before and 356 and 353 ms after,
  `diff --cached --stat` 10.0 and 9.9 s before and 362 and 365 ms after;
  Git 2.43 takes 345 and 344 ms for the one, 373 and 373 for the other.
- `add` of a file in a directory the rules leave out names the directory
  in its refusal, as Git does (the file before).
- **A branch made from one of origin's follows that branch, whatever its
  own name** (case 79): `checkout -b mine origin/feature`, `switch -c`
  and `branch mine origin/feature` (which was refused). `status` says how
  far the two are apart, `pull` merges `origin/feature`, `branch -d` asks
  whether that branch has the commits, and `push` with nothing named is
  refused, as Git's default refuses it where the names differ. What a
  branch follows is one line in `.nv/git-upstream`: its name, and after a
  tab the name of origin's where that is another. A line an older nv
  wrote is read as before.
- **A name that is origin's branch and a file here is not guessed at**
  (the same case): `checkout docs` is refused as Git refuses it, where nv
  took it for the path and said nothing; `checkout docs --` makes the
  branch (it was refused as files of another commit).
- A revision nv does not look for (`origin`, `HEAD@{1}`, `:/text`,
  `HEAD^2`) is refused as that revision, whatever command it was given
  to: `merge origin` was refused as `git rev-parse origin`, a command
  nobody had run.
- **A merge refused over what is staged writes back a file staged as new
  and then removed** (case 80), as Git does by setting the state aside
  and putting it back. Nothing else is touched: a file staged as changed
  and removed stays removed, in Git too.
- **A driver and the attribute that names it are found where Git finds
  them** (case 81). nv read `.git/config`, the user's file and the
  `.gitattributes` of the tree, and nothing else: a driver defined in a
  file the user's configuration includes, or by `GIT_CONFIG_COUNT`, was
  no driver, and a path given `merge=<name>` by the user's attributes
  file or by `.git/info/attributes` was merged as text, where Git ran the
  driver. All of Git's configuration that nv reads comes through the same
  lookup, so the same holds of `user.name`, an alias, `core.autocrlf`,
  `core.excludesFile` and `core.hooksPath`; and `nv git config <key>`
  prints what the user's configuration says where the workspace says
  nothing, as `git config` does (it printed nothing and exited 1). A file
  that includes itself is read once; Git stops with an error there.
  The lookup is one more variable of the environment asked for and the
  real path of each file: on 20,000 files (4-core Linux VM, tmpfs, medians
  of 15 in two rounds, the two binaries in turn) `nv status` took 29 and
  32 ms before and 30 and 31 after, `snapshot --recorded` of one file 5.6
  and 5.2 ms before and 5.1 and 4.9 after, starting Python included.
- **A file staged after one's own commit stays staged when that commit
  is pushed.** The catching-up that follows a push unstages what was
  staged of a path the ref changed, since a commit of the staged copy
  would take the ref's change out again. It counted the workspace's own
  commit, now on the ref, as the ref's change: `git commit -am one`, an
  edit, `git add`, `git push` left the file unstaged, with a line saying
  the ref had changed it. What the workspace published is taken out
  before the staged paths are looked at, as it already was before the
  files are merged; a path someone else changed is in the way as before.
- **A name of forty hex digits is the object of that id** (case 82),
  whatever branch was given the same name: Git ignores the ref there and
  warns, and nv took the branch, so `rev-parse`, `log` and `diff` of a
  commit's id answered for another commit once a branch was named as it.
  A branch named as the start of an id is still the branch, with Git's
  warning; and a name that is two things is warned of once in a command,
  not once for each time the command looked it up (`diff` said it thrice).
- **A file the user's configuration includes under a condition is read
  where the condition holds** (case 84): `includeIf "gitdir:~/work/"`,
  which is how one person commits under one name at work and another at
  home, `gitdir/i:` and `onbranch:`. Without it a commit made in a
  workspace with no Git beside it was signed with the name set for
  everywhere. The patterns are matched as Git matches them (`gix-glob`,
  already here): `~/` is the home, `**/` is put before a pattern that
  starts nowhere, `**` after one that ends in a slash. For a workspace
  with no Git beside it the place is where its `.git` would be.
- **`reset --hard` looks at the files once.** It asked three times what
  state every file was in, and twice more what differed from the commit,
  before it wrote anything: five walks of the tree. One look is now made
  and handed to each (`merge --abort` the same). On the tree of 5,000
  files and 43 commits above (4-core Linux VM, tmpfs, Git 2.43, medians
  of 15 in two rounds, the three in turn, each reset followed by the one
  back): to a commit 20 back, 2,000 files written, Git 40.5 and 44.6 ms,
  nv 111.7 and 109.9 before and 82.7 and 85.1 after; with nothing to
  write, Git 34.5 and 31.1, nv 45.9 and 45.5 before and 19.2 and 19.4
  after. `switch` over the same 2,000 files made one walk already and is
  as it was (70.7 and 78.4 before, 76.7 and 72.1 after; Git 56.6 and
  53.5). What is left of the reset is in the writing: each file is made
  beside and renamed into place, with three questions to the file system
  around it, where Git writes over the file; and a file written a moment
  ago is read, since its time says nothing yet.
- **Line endings asked for outside the tree are read beside Git.** A
  rule for `text` or `eol` in `.git/info/attributes` or in the user's
  attributes file was not read: Git wrote such a file with CRLF and
  stored it with LF, `nv status` listed it as changed and went on
  listing it, and nv's record of a commit held other bytes than the
  commit. Both files are read now where Git shares the directory, Git's
  own before the tree's and the user's after, with a macro known across
  the three. It costs one more lookup in Git's configuration for each
  command that asks about a line ending, 30 µs on a 4-core Linux VM:
  beside Git on 20,000 files (tmpfs, 300 runs each, the two binaries in
  turn), `snapshot --recorded` says 1.10 ms before and after at the
  median, and takes 3.33 and 3.35 ms with the start of the process.
- **A line of `ls-tree` is written where it goes.** Each line was made
  by `format!` around a hex string of its own and then copied, after the
  directory's names had been copied to be put in Git's order and each
  path copied once more: five allocations a line, a third of the
  command. A line is written digit by digit into the piece that is
  printed, and a directory's names are ordered where they were read. On
  20,000 files in 1,400 directories (4-core Linux VM, tmpfs, Git 2.43,
  no Git beside nv, medians of 25 in two rounds, the output compared
  byte for byte with the binary before): `ls-tree -r HEAD` 27.9 and 30.4
  ms before, 22.4 and 20.4 after, Git 11. What is left is reading the
  1,400 directories, each hashed and each of its names checked and put
  in a map (half of the command), and the look for each blob's Git id
  (an eighth).
- **Markers are as long as `conflict-marker-size` says** (case 85). The
  attribute was not read: `nv git merge` wrote markers of seven where Git
  writes the length asked for, a driver was told 7, and a file showing an
  example of a sync's markers could not be committed or pushed at all.
  Read as Git reads it (a value that is no whole number above zero
  means seven; `3x` is 3 to Git 2.43 and seven to a newer Git, and nv
  does as the newer), where markers are written and wherever they are
  looked for. A file with no line that could be a
  marker of any length is not asked about, so its attributes are not
  read: a commit of 5,000 changed files of 200 lines (4-core Linux VM,
  tmpfs, medians of 8 against the binary before, in turn) takes 155 ms
  before and 154 after as `nv git commit`, 247 and 225 as `nv commit`.
- **A commit waits for the step a killed commit left committing.** Beside
  Git, the commit is made by a step that outlives the command, so that a
  kill does not leave a commit made and an index that has not heard of
  it. The next `nv commit` asked whether a Git was running before it
  waited for that step, and so could find the ref locked by the Git its
  own step was running: refused ("another Git is running"), and Git a
  commit ahead of nv once the step was done, until the next command took
  it in. A step that lives is waited for first, as long as a lock is; a
  lock of Git's with no step alive is refused at once, as before. Seen
  once on macOS in CI, after a hundred killed commits (the test had not
  kept what the refused commit said); made to happen with a hook that
  holds the step, which is the test.
- **A killed checkout of a whole tree says what it is.** A whole checkout
  is one clone of the store's copy of the tree, made straight into the
  new directory: killed on the way, it left some or all of the files and
  nothing of nv's, and on Linux the `cp` that makes the clone went on
  after the kill. The clone is made in a directory of the process's own
  beside the target (`.<name>.nv-checkout-<pid>`, which says what it is
  before anything is cloned into it), with a note of the checkout in it,
  and put in the target's place whole; `cp` ends with the command that
  started it. A kill leaves no directory, an empty one, or one the next
  checkout refuses as a checkout that was stopped, and what it left
  beside the target is removed by the next checkout made there: what a
  checkout puts in such a directory, where the directory says it is one.
  A directory that only has the name is somebody's, and stays. (The
  directory that says it is a checkout that was stopped is finished by
  the next checkout of that commit: see below.) A checkout
  of 19,600 files of a tree the store has (4-core Linux VM, tmpfs,
  medians of 15 against the binary before, in turn, two rounds): 184.5
  and 180.3 ms before, 175.1 and 186.0 after (measured before the clone
  was made inside a directory of its own, which added four calls to the
  file system).
- **Asking whether a watcher lives is not being one.** A command asked
  by taking the watcher's own lock for a moment, so two commands asking
  at the same instant could each take the other for a watcher: one that
  was gone was then not started again, a command waited two seconds for
  an answer nobody was there to give and then looked at every file, and
  `nv watch --stop` sent its signal to whatever process had the number
  in `watch.pid`. That number outlives a watcher that was killed, and a
  restart of the machine: a watcher run by hand (`nv watch <dir>`) left
  it there through its first look at every file, and stopping it then
  signalled the process that had the number (the test: a `sleep` was
  ended). Commands ask with a lock they can hold together, a watcher
  that starts removes the number before anything else, and one that
  finds the lock held tries again for 300 ms before it says the
  workspace is watched. The instant is short: eight threads asking in a
  loop got 13,890 wrong answers of 32,000, and eight writers at once
  making 320 snapshots of reported writes in a workspace with no watcher
  got none before or after (0.50–0.62 s before, 0.53–0.67 after, two
  runs each, 4-core Linux VM, tmpfs).
- **A pager left open does not hold the workspace.** A command that only
  looks writes what it found after it has let go of the workspace (see
  ["How long nv waits"](safety.md#how-long-nv-waits)): found while measuring `ls-tree`, by two listings
  compared through pipes that waited on each other for a minute. Keeping
  what is said costs nothing that shows (19,600 files in 1,400
  directories, 301 commits, 4-core Linux VM, tmpfs, medians of 31 against
  the binary before, in turn, two rounds): `nv git status` 36.0 and 37.2
  ms before, 35.7 and 36.4 after; `nv status` 36.6 and 36.7, 35.4 and
  36.6; `nv git diff` 13.9 and 13.8, 14.0 and 13.8; `nv git rev-parse
  HEAD` 2.0 and 2.3, 2.0 and 2.2; `snapshot --recorded` after one write,
  which keeps nothing, 2.44 and 2.61, 2.50 and 2.65. A whole `nv git log`
  read through a pipe went from 9.4 and 9.5 ms to 5.8 and 6.0: it was
  written a line at a time.
- **Found by a review of the pull request these came in with**, each
  made to happen in a test first:
  - *A file left to settle is one until the markers it was given are
    gone.* Every command after a sync asked the attributes again how
    long a path's markers are. A `.gitattributes` that came with the
    same sync, or was edited since, gave another length: the file with
    both versions was then settled to every command without an edit, and
    was committed and pushed. The length is noted with the file
    (`.nv/conflicts-markers`), and in the sync's own note of what it
    wrote, for the sync that finishes one that was killed.
  - *A marker at the end of a CRLF line is a marker.* Under `eol=crlf`,
    `nv commit` read the file where the index vouched for it, found
    `<<<<<<< yours` followed by a CR, and took the line for text.
  - *What could not be written is a failure.* With what is said going
    through one place, a write that failed was no longer looked at:
    `nv git log > /dev/full` ended with 0 where it had ended in a panic.
    See ["How long nv waits"](safety.md#how-long-nv-waits). And what is said past 16 MB no longer
    holds the workspace while it is written.
  - *A checkout removes only the file it asked the file system with.*
    The file a killed checkout left in an empty directory
    (`.nv-case-probe-<pid>`) was removed by its name: one of that name
    that held something went with it, and one beyond a link was removed
    before the link was refused. It is removed where it is empty, and
    the link is refused before the directory is looked into.
  - *The user's attributes file, named from the top of the working
    tree.* `core.attributesFile` (and `core.excludesFile`) with a name
    that does not say where it starts was read from where the command
    was started, and not found from anywhere but the top: Git reads it
    from the top.
  - *The way on from a publish that stopped is one the workspace has.*
    It named `nv checkpoint` for every workspace; where no conditions
    are declared that command has nothing to run, and where they are
    declared and what passes them is not committed (`[commit] each` is
    not set) it commits nothing: there the way on is `nv commit`.
  - *What a killed checkout left beside its target is removed for what
    it is, not for its name.* A directory named as a checkout names its
    own (`.<name>.nv-checkout-<pid>`, of a process that is gone) was
    removed with everything in it, whoever had made it.
  - *A file listed as left to settle has the length of its markers at
    every moment.* When one of two such files was settled, the lengths
    were written without it before the list was: a kill between the two
    left it listed with no length, and its markers, put back, were then
    looked for at the length the rules give now. The lengths are written
    for the files listed until now and those to be listed, then the
    list, then the lengths of the listed alone (`NV_DIE_AT` between).
  - *The way on from a publish that stopped, where the file that
    declares the conditions is the path that stopped it.* What `nv.toml`
    says in the workspace is not what it says once it is as the ref has
    it (gone there, it declares nothing, and `nv checkpoint` has nothing
    to run): the way named is `nv commit`.
  - *The copy of a tree does not start for a command that is gone.* On
    Linux the `cp` a checkout runs asks to be killed with the command
    that started it; a command killed before `cp` had asked was not
    there to be told of. `cp` now looks, once it has asked, whether that
    command is still its parent, and does not start otherwise. (No test
    makes a kill fall between a fork and the two calls after it; the
    kills of the checkout tests fall where they fall.)
  What is said still costs nothing that shows (the tree and history of
  the lines above, made again; 4-core Linux VM, tmpfs, medians of 61
  against the binary before, in turn, three rounds, read through a
  pipe): `nv git ls-tree -r HEAD` 14.3, 15.4 and 14.8 ms before, 15.1,
  14.5 and 14.0 after; `nv git log` 5.8, 6.0 and 5.5, then 5.8, 5.7 and
  5.6; `nv git rev-parse HEAD` 1.9, 2.1 and 2.0, then 2.0, 2.0 and 2.2.
  A `nv git diff` of a change of 20 MB, which goes through the file
  (medians of 9, two rounds; the file on ext4): 138.6 and 140.0 ms
  before, 144.0 and 143.8 after.
- **What Git says first, where more than one thing is wrong** (case 83).
  A `--diff-filter` with a letter Git has no kind of change for is Git's
  error and exit 129, for `diff`, `log` and `show`, whatever else the
  command names (it was refused as not spoken, exit 125, or answered as a
  name that is nothing, 128). And a `merge` or `pull` that would only
  move the branch forward prints `Updating <from>..<to>` before it finds
  an edited or untracked file in the way, as Git does.
- **What a refusal says is Git's words** (case 86, the twelfth round's
  wording). A name that is no revision and no file is followed by Git's
  two lines on `--`, by every command that says so; named before `--`,
  it is `bad revision` (`log`, `show`, `diff`), and the start of a branch
  is `not a valid object name`. `show <rev>:<path>` of a file the work
  tree has and the commit has not says it exists on disk; `mv` of what is
  not there at all is a `bad source`. A path above the top of the tree is
  Git's refusal, exit 128, naming the top, where it was refused as not
  spoken (exit 125) by `add` and `rm`, read as a range by `log`, and
  taken without a word by `diff -- ../x`, which printed nothing and
  exited 0.
- **What a killed command was writing in `.nv` is removed too.** A file
  that says where the workspace stands was written beside itself, under a
  name of its process (`.workspace.tmp<pid>`, `index.tmp<pid>`), and
  renamed; a kill between the two left one for every kill (the twelfth
  round saw two, and the eleventh two `.git-publishing.tmp*`; three kills
  of `nv snapshot` left three). The first such write of the next command
  lists `.nv` once and removes those of processes that are gone. Writing
  them under `.nv/writing`, as the files of the tree are, was tried first
  and dropped: making and clearing a directory there for every command
  cost `snapshot --recorded` 8 to 15% on 2,000 files; the listing costs
  1.5% (2,007 µs to 2,037 µs at best of eight runs of 300 snapshots with
  nothing reported, this 4-core Linux VM).
- **What a killed command was writing is removed.** A file is made under
  `.nv/writing`, in a directory named for the process and thread, and
  renamed into place; a kill left it there and nothing took it away. The
  first write of the next command removes the directories of processes
  that are gone. A checkout of part of a tree into a new directory,
  killed before the directory was a workspace, left its `.nv-<pid>-<n>`
  beside the file it was making (in 27 of 35 kills that landed on the
  way, of 3,000 files), and the next checkout said only that the
  directory was not empty. The directory's `.nv` is made before its
  first file now, with a note of the checkout in it: a file being made
  is under `.nv/writing` there too, and a directory left half made says
  what it is (and is finished by the next checkout of that commit: the
  next item). And a checkout of a whole tree, killed
  while the store's copy of that tree was built, left the half-built
  copy in the store (`trees/<id>.tmp<pid>`) for good, one for every kill
  (30 after 30 kills): the next tree built removes those whose process
  is gone. And the empty file a checkout asks the file system about
  names with (`.nv-case-probe-<pid>`), left in the new directory by a
  kill, made the next checkout refuse the directory as not empty: it is
  removed, once its process is gone, and the checkout goes on.
- **A checkout that was stopped is finished by the next checkout of that
  commit.** A directory a killed checkout left was refused as that by
  the next one, and had to be removed by hand. The note in it names the
  commit; a checkout of that commit into it looks at everything that is
  there before it writes anything, links not followed, and what is there
  has to be what the commit has there: the same bytes (as the line
  endings asked for write them), the same mode, a link to the same
  place. A file that is not, or one the commit does not have, is named,
  and nothing is written: nv writes over no file it cannot give back,
  and the files of a checkout that never became a workspace are recorded
  nowhere. Otherwise what is missing is written, what is there stays as
  it is, and the directory is a workspace. A checkout of another commit
  into it is refused, and says which commit it is of. While a checkout
  makes a directory it holds it, as a command holds a workspace: a
  second checkout of it waits, and then finds a workspace and refuses.
  What the directory is, is asked once it is held, by both: of two
  checkouts that found it empty, the second, where the first was killed
  with files written, finishes what is there (the same commit) or
  refuses (another), and does not write its files over them as it did
  when the look before the wait was believed (a reviewer of the pull
  request, as the next three). The directory becomes a workspace last,
  with its index written: killed between the two it was a workspace
  with no index, to which nothing it tracked had changed and every file
  was new; it is a checkout that was stopped until then. The note a
  kill after that leaves is removed by the first snapshot. The files
  that were there are counted as files: a link to another repository is
  a directory and none of them. And what a whole checkout makes beside
  its target is named for the target only while that leaves the name
  room (200 bytes) and is text, and for a hash of its name otherwise: a
  directory with a name of 250 bytes could not be checked out into, nor,
  through `workspace::checkout`, one with a name of 200 bytes that are
  not UTF-8 (written out as text they are 600). A command is not given
  such a name: an argument that is not UTF-8 is refused as that, exit 2
  (125 for `nv git`), where it was a panic.
  Made to happen at each place a kill leaves something (`NV_DIE_AT`:
  the note written, the files written, the index written, the workspace
  said, a whole tree put in place), and
  in the random kills of the two tests before it: every directory a
  kill left with something in it is finished and is then the tree.
  Holding the directory costs a checkout nothing that shows (19,600
  files of 30 lines in 1,400 directories, 4-core Linux VM, tmpfs,
  medians of 15 against the binary before, in turn, two rounds): a
  whole checkout 174.0 and 173.6 ms before, 174.7 and 171.1 after; one
  directory of 1,400 files 12.0 and 12.2 ms before, 12.1 and 12.4
  after. Finishing a whole checkout of those files that was stopped
  with all of them there, each read and compared, takes 111 to 116 ms
  (five runs); one of the directory with 28 of its files there, 11 to
  13 ms (three). Measured again with what the review changed, the same
  tree made again on that VM on a slower day, against the same binary
  before (medians of 15, in turn, two rounds, twice): a whole checkout
  198.7, 230.3, 205.8 and 205.0 ms before, 203.7, 205.7, 206.5 and
  192.4 after; the directory 16.3, 16.2, 14.7 and 16.3 ms before, 16.5,
  16.4, 13.9 and 15.8 after; finishing the whole one 131 to 157 ms
  (five), the directory's 13 to 17 ms (three). A trusting snapshot,
  which now also takes away a note a killed checkout left (medians of
  101, three rounds): 3.02, 2.96 and 2.94 ms before, 2.58, 2.51 and
  2.68 after.
- **Rules of what is left out that nothing was noted of are a reason to
  look once.** The rules that are not files of the tree (`.nv/exclude`,
  Git's `info/exclude`) are noted when a snapshot is taken, and a
  trusting look (`--recorded`) that finds them changed looks at
  everything. In a workspace with no such note (one made before they
  were noted) nothing said they had changed, and the first trusting
  snapshot noted them as it found them: a file a rule had kept out, and
  that no rule keeps out any more, was not seen until something walked.
  No note is now a reason to look at everything, once. A workspace says
  when it is made that no snapshot was taken in it yet, so in one made
  by this version the first trusting look is at what was reported, as
  before: nothing was kept out there that a report was spent on.
  A trusting snapshot of one reported file among 19,600 (4-core Linux
  VM, tmpfs, process start included, medians of 101 against the binary
  before, in turn, three rounds): 2.68, 2.85 and 3.29 ms before, 2.49,
  2.60 and 3.07 after; the first one after a checkout 3.26 ms before and
  2.82 after (once each). With the note taken away, the one that looks
  at everything took 69.4 ms, and the next 3.2.
- **What an undo of a catching-up wrote over has a name, `before-undo`.**
  An undo (`nv restore <dir> before-sync`, `git rebase --abort`)
  records what is on disk before it writes over it, and said under
  which id. Killed once it was done and before it said so (after a kill
  of its own, finished by the next run), the id was in `nv log` and
  nowhere else, and the undo run again said the workspace "has
  committed since it last caught up". The state is named `before-undo`
  before the undo is done (and the name is taken away by an undo that
  kept nothing, so that it never names an earlier one's), and an undo
  run where the workspace already stands where it stood before the
  catching-up says that, and names the state: `nv restore <dir>
  before-undo` goes back to it. A writer cannot give that name with
  `nv mark`, in any case (a file system that folds case takes
  `BEFORE-UNDO` for the same file); one given before this version is
  written over by the next undo that keeps something. A review of the
  pull request found two ways the name could say what was not so: an
  undo of a clean catching-up, killed once it had moved the workspace
  back and run again, compared what it went from with where the
  workspace stood after the kill, and named the ref's tip as kept; it
  compares with where the workspace stood when the undo began, as the
  note says. And an undo that could not take an earlier undo's name
  away went on to say it was done; it stops there now, to be run again.
- **A checkpoint's message and what ran on it are told apart.** A
  commit the runner made says in its message what passed on its files;
  put on top of other commits by a sync or a rebuild, its files are
  others, and `nv pending` listed it as "checkpoint: unit passed
  (conditions not run on it)". It says now that nothing ran on it as it
  is, and that what its message says passed on it before it was moved.
- **Waiting is not settled while writes come.** With a writer that never
  stopped, `nv pending --wait` said "settled", and that
  `.nv/checks/runner.log` would say why the conditions were not run,
  which it did not: a watcher that had not caught up was taken for none,
  and a runner started for one state was taken to have answered for the
  next. Now a watcher that has not said it caught up, or a head that
  moved since the runner was started, is writes still coming, and the
  wait goes on until its limit, a little short of the command's own, and
  says then that writes kept coming. A runner whose every run found the
  files changed under it (twenty rounds) says so in its log. And what is
  recorded has to have stood still for half a second (judged from when
  the workspace last said where it stands, so a workspace left alone
  waits for nothing more): a watcher may say it caught up between two
  writes of a writer that has not stopped, as CI on macOS showed, where
  events come in batches, and a writer with 50 ms between writes showed
  on Linux too.
- **`git pull --rebase` over an edit not committed is refused, as in
  Git.** It went ahead as `nv sync` does, and where the edit clashed with
  the ref, it said what to do in nv's verbs, and `git rebase --continue`
  there was not spoken; Git refuses such a pull ("You have unstaged
  changes"). It refuses now over any change to a tracked file, staged or
  not, read as `git status` reads it, with Git's lines and exit code. A
  pull that stopped, an undo of one or an arrival cut short is still
  finished or undone by the verbs it was before. The thirteenth round's
  second pass also saw a pull with a new file staged go ahead once, after
  a push whose answer was lost; that was not made again, and the refusal
  no longer depends on nv's note of what was staged.
- **`merge_cst.py` took a list item that is an everyday word for a
  placeholder** (`- None` among states, `- todo` among columns), and kept
  both sides' edits of it. Of the words that hold a place, those that are
  as often an item of their own (`none`, `todo`, `empty`, `na`, `-`,
  `wip`) hold one only alone in their list, or in brackets or emphasis
  (`(none)`, `_todo_`); among other items, bare, both sides changing one
  is a conflict, as for any item. `TBD`, `(none yet)`, `n/a` and `...`
  hold a place wherever they are.
- **A command a signal stops ends by that signal.** Once a child of
  nv's has run (a condition, a driver, a hook), a signal is acted on by
  a thread of its own, which stops the children and then ends nv by the
  signal. A command whose own work ended meanwhile, done or failed for
  being interrupted, ended first with its own code: a sync stopped by
  SIGHUP exited 2. It waits for that thread now, and ends by the signal
  (`NV_PAUSE_AT` takes several points between commas, which is how the
  test holds the two at once).
- **A date in a commit's header is read as Git's fsck reads it.** A
  header with two spaces before the date, or a tab, was refused on both
  sides, where Git takes it (it never writes one): fsck takes spaces and
  tabs before the date. A sign, another white space (VT, FF, CR) or a
  date padded with a zero after them (`0123`; the date `0` itself is
  taken) it calls a bad date, which both sides first took
  as well (a review of the pull request; Git 2.43's `fsck --strict`,
  asked of each). Both sides read it as Git does now, and `nv git log` shows such a commit as Git does (reads case 04).
  Git itself was then asked of the 3,000 headers of
  `tests/header-cases.txt` (`git hash-object -t commit`, which runs
  fsck's checks): 2,968 verdicts are the same, none taken by nv that Git
  refuses, and the 32 Git takes and nv refuses are all of one kind, kept
  on purpose: a second `committer` line, or a `tree` or `parent` line,
  after the committer (a `parent` line there once gave every client a
  parent the ref did not have). Before the change, 62 differed.
- **A command that only looks says that an undo or a sync was cut
  short.** `git status`, `diff`, `log` and the others that write nothing
  went on as if nothing were the matter, where `add` and `commit` refuse;
  now they say on stderr what was cut short and which command finishes
  it, and show what there is.
- **A command that finishes a sync that was cut short says so, and what
  that sync did.** `nv sync`, `nv push` and `git pull --rebase` finish an
  arrival a kill interrupted before they do anything else, and then said
  only what they did after it: "nothing else came from the ref", while
  files were written and the workspace's commits were put on the tip.
  What the finished arrival did is now counted with the rest, under
  "finished the sync that was cut short".
- **A push the server merged says whose commits it was merged with.**
  Where a path under `merge=union` was changed on the ref too, the server
  merges and the push lands; a sync that merges says that the commit's
  message was written before the commits it now sits on, and the push
  said only which path was merged. It now names those commits by their
  first lines. The commit is on the ref by then, so there is no writing
  its message again: what it left unsaid is for the next commit to say.
- **A restore that is refused says how to have the files all the same.**
  A state from before the workspace last caught up is not somewhere
  `restore` goes, and only `nv checkout` of it into a directory of its own
  gives its files back; the refusal now ends with that command, with the
  store and the state's id filled in.
- **An object is read and written without making a zstd context for
  it.** The reviewers' timings (a full `log` 16 times Git's, `fsck` 3.6
  times, a diff of two revisions 4 times) came down to one thing: the
  store made a compression context for each object it read or wrote and
  let it go again, and on Linux that is 15 µs each time, where taking a
  30-line file out of a context already made is 0.3 µs and putting one in
  1.3 µs. Each thread now keeps one of each kind and resets it between
  frames; one that worked on more than a megabyte is let go. Three
  smaller things with it: `fsck` and `nv verify` threw away what they had
  read after every object, and so read each chain of deltas from its
  start for every link of it (they now hold 32 MB at most); an object's
  kind and its bytes are one read, not two; `ls-tree` wrote each line by
  itself. Every object read is still hashed, a delta's base too: leaving
  the bases out took another fifth off the diff below, and "an object
  read from the store is hashed before it is used" is worth more.

  On a 4-core Linux VM, tmpfs, Git 2.43, no Git beside nv; medians of 15
  runs, the three taken in turn, in two rounds. The first tree is 5,000
  files of 30 lines in 50 directories and 42 commits that each change 100
  of them; the second 20,000 files in 200 directories, committed at once,
  and 40 commits of one file each.

  | 5,000 files, 43 commits | Git | nv before | nv after |
  | --- | ---: | ---: | ---: |
  | `log` | 3.5, 2.3 ms | 5.3, 3.7 ms | 4.2, 2.9 ms |
  | `ls-tree -r HEAD` | 4.8, 3.6 ms | 22.8, 17.0 ms | 11.8, 9.0 ms |
  | `show --stat HEAD` | 7.9, 6.6 ms | 22.9, 20.7 ms | 11.3, 9.2 ms |
  | `diff --stat HEAD~5 HEAD` | 21.6, 15.1 ms | 48.6, 36.7 ms | 14.2, 11.4 ms |
  | `diff HEAD~20 HEAD` (2,000 files) | 74.6, 54.4 ms | 139.4, 127.2 ms | 37.8, 28.8 ms |
  | `fsck` | 212, 206 ms | 1,025, 966 ms | 101, 93 ms |

  | 20,000 files, 41 commits | Git | nv before | nv after |
  | --- | ---: | ---: | ---: |
  | `log` | 2.3, 2.4 ms | 4.3, 4.6 ms | 3.6, 3.8 ms |
  | `ls-tree -r HEAD` | 9.3, 9.1 ms | 28.7, 25.1 ms | 24.3, 18.9 ms |
  | `show --stat HEAD` | 2.3, 1.9 ms | 3.5, 2.9 ms | 3.3, 2.7 ms |
  | `diff HEAD~20 HEAD` | 3.5, 3.6 ms | 6.0, 5.9 ms | 4.2, 4.4 ms |
  | `fsck` | 61, 57 ms | 65, 68 ms | 40, 41 ms |

  On the first tree, medians of 7, each in a copy of its own: `switch` to
  a branch 20 commits back and forth again 94 ms before and 67 after
  (Git 52), `reset --hard` over the same 113 and 80 (Git 43), and the
  first checkout of the 5,000 files from a store that has made none 240
  ms before and 83 after. With the 222 commits this checkout of newvcs
  has, three rounds: `nv import` 814 to 981 ms before and 762 to 911
  after, `nv verify` 909 to 1,118 and 276 to 289, the first `nv checkout`
  of its tree 62 to 91 and 48 to 57, publishing 53 snapshots of one file
  7 to 8 and 4 to 5; `snapshot --recorded` 5 ms both ways. What is still
  behind Git: `ls-tree -r`, at about twice, `reset --hard` at 1.9 times,
  `switch` at 1.3, and the 0.5 to 1 ms more that starting nv takes.
  Every other number in these documents for an operation that reads or
  writes objects is older than this change, and was not measured again:
  oxc and the other repositories were not at hand.

Fixed since, of checkpoints (the first reviewer given them, fourteenth
round, each with a test that failed first in `tests/checks.rs`, or
`tests/agent.rs` for notes):

- **A file changed and put back during a run is no checkpoint.** The
  files at the end were the state the run began on, and the state was
  named `checkpoint-<name>`, and committed with `each`, though the
  conditions had seen something else. Reproduced with a hook, with the
  watcher and with nothing reporting.
- **Files that passed are committed though history below them was made
  again.** `nv rebuild` while a run was under way recorded the same files
  on the new commits; the runner, not finding its state among those since
  the last commit, committed nothing, and `nv pending --wait` said
  settled.
- **The conditions are not run twice at once.** `nv checkpoint` while the
  runner behind a write ran ran them beside it, and, the runner having
  committed the state first, exited 2 though everything had passed.
- **A second note at one state joins the first.** It took its place,
  where a second line for files committed under a note joined it.
- **`nv.toml` says what is wrong with it.** Unknown keys were read as
  nothing, so that `afetr` ran a condition before the one it waited for
  and `[commit] eahc` committed nothing; `run = ""` passed; `auto =
  "yes"` was false; `timeout = 1.5` was said to be "not a number".

Fixed since, of the server (what `TODO.md` kept of the same rounds):

- **A ref whose whole history is on the server answers for what was
  never there.** For a merge by union the server takes a path's entry at
  the push's base from the ref's history, and from the pusher where the
  history is silent: before the ref began, nobody else can say. A ref
  begun by a commit with no parent has nothing before it, and the server
  still believed the pusher: rules that were never on the ref made a
  list union, and a file that was not at the base was merged from what
  the push said it had been. Silence there is now absence, except below
  a directory set whole, whose files the history does not list.
- **A union file new on both sides was refused**, where Git merges it on
  nothing: 8 of 1,100 random union pushes of the thirteenth round's third
  pass. A random tester of two writers against a server (one to three
  commits a side, some pushes at once, a file of the same name now and
  then added by both) saw a push refused in 47 of 480 rounds, every one
  over such a file. The server now merges it on an empty base, where the ref's
  history says the path was not at the base (or is silent, before the ref
  began), with the bytes a sync makes. The tester again, with this and
  the move to `gix-merge` 0.24 (in [Git](git.md#speaking-git)): no push refused in 560 rounds,
  and each list merged from one commit a side `git merge-file --union`'s
  bytes, whichever side it takes first.
- **A ref's spellings are folded as the server folds names now.** The
  server keeps each ref's paths under their fold, to refuse a push that
  adds `a.` beside `a` or `Docs` beside `docs`. Names kept before the
  twelfth round's NTFS folding were kept under the older fold, and a name
  the newer one takes for them was looked up under a key nobody had. The
  table now says which fold wrote it, and a server whose fold is newer
  folds it again the first time it opens the repository, a thousand rows
  at a time into a table that then takes the old one's place (one read
  of a setting each time after). Two names of one ref that the newer fold
  takes for one were both on the ref already; one is kept, and pushes of
  the other spelling are refused from then on.
- **A push that starts a ref on history the server lacks says so.** A
  workspace that stands on commits imported from Git sends what it made
  since, and the ref begins on a commit the server was never given: by
  design, since a workspace with that history finds itself on the ref,
  and one without it is refused the clone. The push that starts such a
  ref now names the commit and says who can join.
- The two merges by union the thirteenth round saw the server refuse (a
  macro on a line ending in CRLF, `[attr]` again in a subdirectory) were
  tried again, with two writers against a server, and are made. Which
  change since made them so was not traced; each now has a test of how
  the rules are read, on both sides.

The checks are made of paths that changed, and a rules file costs one more
question of the file it was opened as. On a 4-core Linux VM, tmpfs, a tree
of 20,000 files in 2,000 directories with a `.gitignore` in each (medians
of 40, two rounds, before and after): `nv status` 41.2 and 42.7 ms against
41.7 and 43.1; `nv git status` 45.4 and 45.7 against 45.6 and 45.8;
`snapshot --recorded` of one file 1.45 and 1.50 against 1.42 and 1.54; a
snapshot that finds 1,000 changed files (medians of 10) 104 and 109 ms
against 105 and 110.

Fixed since (mizchi/newvcs#25): a file under an `eol` or `text` rule of
`.gitattributes` was recorded as the rule says Git stores it, and came back
from `mark` and `restore` as the rule says it is written: a file of LF lines
under `eol=crlf` came back with CRLF, and one of mixed line endings with
one kind. A snapshot now also keeps, for a file under such a rule that the
rule would not write back as it was, the bytes that were on disk, in the
store, named in `.nv/as-written` once they are there; `restore` writes
those bytes. Commits, and so Git's ids, are as before: what is published is
what Git stores. Only a file that changed and is under such a rule is read
again. On a 4-core Linux VM, `snapshot --recorded` of one reported file of
100,000 on tmpfs took 3.77 and 2.75 ms before and 3.64 and 2.99 ms after
(medians of 60, two rounds).

Fixed since (mizchi/newvcs#26): there was no second copy of a store, and
bytes cut from the end of its segment took the commits written last for
good. `nv mirror <store> <dir>` keeps one: the segment and the two maps
beside it (Git's ids, the roots of commits) only grow, so the copy is
brought up to date by appending what the store appended since, after
comparing the last 64 KiB the two have in common; the refs are copied
whole. A copy is never made shorter, nor of another store, and a copy cut
short by a kill is finished by the next run. `nv recover <store> <dir>`
puts back what the store lost: where the store is what the copy begins
with, as after a cut, the copy's own bytes are appended and every object
they bring is read and hashed; otherwise each object the store does not
have is read from the copy, hashed and stored. Git ids, roots, and refs
that the store lost or that name what it no longer had come back with
them. In a workspace of 100,000 files on tmpfs (a 13.5 MB segment), the
first copy took 13.9 ms and each one after a commit 2.5 ms (mean of 20;
a 4-core Linux VM).

Fixed since (mizchi/newvcs#9): on a file system that folds case, `git rm
way` and then `nv git add WAY` staged nothing, and status listed the file
twice as untracked: the file was still found under the name the last
commit had for it. Where Git's index no longer has that name, the file is
now taken under the spelling its directory lists, as Git with
`core.ignorecase` takes it; whether or not its content changed. `nv git mv
a.txt A.txt` no longer refuses the destination as existing. A directory
renamed only in case (`d` to `D`) was not, after all, recorded beside the
old spelling: nv keeps one path under the old name, as Git there does, in
its own commands and in `nv git`. These are checked on macOS (APFS) by a
job of GitHub Actions that runs the tests and the Git compatibility cases
there, beside real Git; case 56 has each of them.

Fixed since (mizchi/newvcs#39, #32, and what #38 came to):

- In nv's own Git commands, `restore --staged` of a file below a
  directory that had become a file left that file staged beside it, where
  Git's index holds a name as a file or as a directory and never both;
  and status listed `?? f/` for a directory standing where the index has
  the file `f`, where Git lists nothing. Case 57 has both. `reset --hard`
  still refuses where a file or directory nobody tracks stands in the
  place of a tracked one, which Git removes: nv removes only what it can
  give back, and says which file is in the way.
- There was no way to take a ref from a server without a commit of it:
  every writer had to import the same Git history first, and a ref
  started from a first commit made again (amended) could be synced by
  nobody who had the old one. `nv clone <url> <ref> [<dir>]` makes a
  workspace of a ref from its first commit, and `nv sync` in a workspace
  with no commit does the same. A workspace whose commits the ref's
  history never reaches is told so, with the command that takes the ref
  as it is. A ref started on history imported from Git still stands on a
  commit the server was never given: a clone of it is refused, saying so,
  and that import is the way in.
- A push that moves commits onto a newer tip was reported, once, to say
  it had caught up when it had not. A tester written for it (three
  writers on one ref, with nv alone and beside Git, pushes one at a time
  and two at once, an observer's log of the ref as the order of things)
  held every push that said it landed to its word: everything the ref
  had by then in its files, Git in step, and a sync straight after
  changing nothing. 14 seeds, about 540 pushes of which 291 pairs raced:
  none failed. Left as not reproduced.

Changed since (mizchi/newvcs#31): a merge commit among the commits to
push was refused, with a recipe that made all of them one commit by
hand. `nv push <dir> --flatten` sends each merge as the commit it is on
its first parent, which is what a commit says it changed: the same
message, the same files, and the commits after it on top. The ref stays
one line. The commits as they are sent are written to the store first,
so that a push killed before its answer is known for what it was when
the next one asks; beside Git, the line that was merged is kept under
`refs/nv/merged/<commit>` before anything is sent, since Git's branch
is brought along to the flattened commits and may be the last name that
held it. A test does it with and without Git beside, killed once.

Fixed since (mizchi/newvcs#17 and #6), with the same tester killing its
commands (`KILL=0.6 tools/many-writers.py`: six in ten commits, pushes
and syncs killed at a random moment in their first 80 ms, then every
writer driven by commit, push and sync until nothing is left, and every
line anyone wrote looked for on the ref):

- Beside Git, a sync killed once nv had arrived and before Git was
  brought along, followed by a commit made with Git, left a workspace in
  which every command of nv's failed: "blob … is not in the store". Both
  had moved; what nv had from the server is given to Git under a name
  (`nv-kept-…`), and writing it needs every version of a file the ref
  went through, where a sync had fetched the last. They are fetched
  first now, as `nv export` and the bringing along of Git already did.
- 42 seeds since, 22 with nv alone and 20 beside Git, 300 steps and 30
  to 70 kills each: no line lost, no workspace that could not be brought
  to the end. Where the eighth pass's tester saw writers whose lines
  never reached the ref, it had stopped following them; followed, each
  ends. A push killed after it was sent may land after the kill, so the
  tester asks the server where the ref stood before each command and
  after: a command that says it caught up stands at least where the ref
  was when it started, and a sync after it brings something only when
  the ref moved since.
- One error about a commit's header was seen once under load and never
  again. The one error a client has about a header is of a commit the
  server took and the client would not: the two sides each have the
  rule, in Rust and in TypeScript. They are held to one list now,
  `tests/header-cases.txt`: 3,000 headers that are nearly right, with
  the verdict on each, read by a test on each side. It found one
  difference: the server's check of the author and committer lines took
  a header with a NUL or a `tree` line where the client's did not, and
  was right only because another check ran beside it. It stands on its
  own now. Of 1,500 random identities and dates given to Git, the 305
  commits Git made all have headers both sides take.

Fixed since, of what a fifteenth round found running real Git in a twin
directory (cases 92 to 95, and a test beside Git):

- **A file staged with `git add` is tracked to `--tracked`.** Beside Git,
  `nv snapshot --tracked` left out a file Git's index had and nv's did
  not, and `nv restore . '~0'`, to the state just recorded, then removed
  it from the disk. `snapshot`, `mark` and `restore` given `--tracked`
  now look at what Git's index has staged, as `nv commit --tracked`
  already did and as `git commit -a` commits it; where `nv git` answers
  itself, at what it was told to add. Asking Git costs a process (3 to 6
  ms on 15,000 files, a quarter of the look); it is asked again only when
  its index file or its HEAD has changed since it last said nothing was
  staged, by the file system's word on the index file (which file, size,
  both times; one written in the last 20 ms is asked about). On a 4-core
  Linux VM, 15,000 files beside Git with nothing staged, medians of 80,
  two rounds, the binary from before and after built alike: `snapshot
  --tracked` 16.9 and 18.8 ms before, 16.0 and 17.8 after; with Git
  asked every time, in a noisier run, 24.0 before and 30.6 after. The
  same note spares `nv commit` beside Git the same process when nothing
  is staged (not measured). `nv since --tracked`
  does not ask: it only looks, and noting the paths would be a write.
- **A file the rules leave out, at a path the last commit has and the
  index let go of** (moved, `rm --cached`), was listed as untracked and
  committed by `add -A`, where Git ignores it. It is still a file on disk
  to whatever would write there: `reset --hard` leaves it, as before.
- **A merge of histories with nothing in common is refused for that
  first**, before what is staged is looked at, as Git refuses it; it had
  refused for the staged file and written back one staged as new and
  then removed.
- **A removal staged and carried to a commit without the file is no
  difference there.** A `git mv D x` carried to a branch without `D`
  kept the removal of `D` staged, and back on the branch that has `D`,
  `D` was written and left out of the index, so the next commit removed
  it.
- **A file moved on one side of a merge and removed, or moved
  elsewhere, on the other** was merged silently, the removal or one of
  the moves lost. Git stops with a conflict whose entries nv's index does
  not keep; nv refuses the merge as one it does not speak, with the
  repository as it was (see ["Not done"](limitations.md)).

What the model of stopping found is in [Kills, crashes and waits](safety.md#what-the-model-of-stopping-found).

## The fifteenth round, and a model of going back

Four reviewers who had not written the code: one at the server with its
address alone, one driving syncs between writers at random, one
recording at random against a model of the files of its own, one with
real Git in a twin directory. Beside them, `formal/loss`: a model in TLA+
of recording, committing, pushing, syncing, setting aside and going back,
with a kill inside each command that writes files, and three invariants:
no edit of anyone's is lost, nothing someone else pushed is undone without
`before-sync`, and nothing written is lost to what a command left half
done. Its README says what it holds, how far it was checked, and which of
nv's choices each counterexample needs. Each fix below has a test that
failed first.

Found by the model and the sync reviewer together:

- **A workspace whose own records reach the root went back past a sync.**
  The writer of a ref's first commit, or any workspace that recorded
  every state below one, could restore a state from before its last sync:
  its files on top of what came were a revert of the other writers' work
  that nobody asked for. Whether a state is the workspace's own to go back
  to now counts what it made, never what a sync brought, and reaching the
  root is not enough.
- **A setting aside killed half-way left the ref's files on the
  workspace's own commit.** `nv restore <dir> pushed` killed after the
  files were written left the head where it was; the next snapshot took
  the ref's files for a change of the workspace's. It is now one write:
  a note before the first file, the head and the index after the last.
- **A restore killed half-way was recorded as it stood.** The next
  snapshot took the half-written files for an edit of the old head, and a
  later restore over it undid someone else's work. A restore notes what
  it goes to before it writes (`.nv/restoring`); until the same restore
  is run again and finishes, nothing is recorded, and every command says
  how to finish it. An edit made in between is kept, as a state of its
  own, by the restore that finishes.

Found by the sync reviewer:

- **A stop after a push that never reached the server outlived its
  settling.** A push killed before it was sent, another writer's change to
  the same line, and a sync that stopped there: the commit the sync stopped
  at was not taken for one to complete, since a push not heard back from
  might have carried it, though the sync had made it again on top of the
  ref. `git commit -m` made a commit of its own, and the notes of the stop
  stayed, to name old commits in a later settling's trailer. Only a commit
  that push carried is held back now.
- **A push not heard back from left no way out where the ref had removed
  its file.** Push and sync advised setting the work aside, which was
  refused while the push might still land, and stayed refused. A push now
  sends the push not heard back from again, as it was, after the same
  position: the server answers one that landed with where it landed, and
  checks one that did not against everything since, which only grows. A
  refusal means it never lands, and the note goes; landed, it is found on
  the ref as before.

Found by the server reviewer:

- **Names HFS+ takes for one were two on a ref.** HFS+ leaves out of a
  name the characters Unicode ignores (U+200C to U+200F, U+202A to
  U+202E, U+206A to U+206F, U+FEFF), and `ı` folds to `i` after NFKC there;
  `.gıt` was a name a tree could have and macOS writes as `.git`. Both
  sides fold them out now (`manifest::fold_name`, `folded` in
  `server/src/commit.ts`, fold version 3, which a server applies to a
  ref's kept names the first time it opens it).
- **A rename only in case within one commit was refused** by the server's
  decoder, which took the removal and the addition for two spellings on
  one ref. A removal is not a spelling.
- **A content whose zstd frame carries a wrong checksum was taken.** The
  server's unpacker does not read a checksum; the client's does, and
  refused the content on every clone of the ref after it. A client never
  makes one (a content's name is its checksum), and the server now refuses
  a frame that says it has one.

Found by the reviewer recording at random:

- **A copy made with `cp -a` lost an edit** whose size and time had been
  put back (below, under ["Not done"](limitations.md)).
- **`--recorded` trusted a watcher that could not be started.** One meant
  to run that would not start (a directory nv may not list) was taken for
  no watcher at all: every write was believed reported, after half a
  minute of waiting for it, and a mark named a state without an edit on
  disk. Such a watcher is not believed now, and the command walks; one
  that ends as it starts is not waited for.
- **A restore stopped half-way at a directory it could list and not go
  into** (mode 644): what came before it was written. Such a directory is
  found before the first file now, as one that cannot be listed is.
- **A checkout of part of a tree refused its commit's id**, where `base`
  named it. What `base` and `pushed` name is taken by id too.

What the round left as it is: commands that only look write caches and
notes in `.nv` (under ["Not done"](limitations.md)).

What a machine that goes down keeps, and what the crash model found, is in [Kills, crashes and waits](safety.md#a-machine-that-goes-down).

## The sixteenth round

Five reviewers who had not written the code: one at the server with its
address alone, one driving syncs between writers at random, one killing
commands and machines at random against a model of its own, one with
real Git in a twin directory for `nv git`, and one with Git beside nv
in one directory (`nv adopt`). Each fix below has a test that failed
first.

Found by the sync reviewer:

- **A push found landed by a sync left a sync to undo.** A push killed
  before its answer came back, found landed by the next `nv sync`, left
  the standing kept for `before-sync` from the sync before: going back
  to it took the workspace's own pushed commit back off the files, and
  the next push offered it again. A push, found landed by whichever
  command, now ends what a sync before it kept.
- **A settled stop beside an edit nobody committed was a dead end.**
  `nv commit` with no message refused because another file had changed
  too, and with a message refused because the commit held out would stay
  empty. With no message, the settled files complete the commit, and the
  other edit stays as it was, uncommitted, and is named.
- **A stop settled to the other writer's version said "nothing to
  commit" and ended with 0** when given a message, and the push after it
  was refused. It is refused with a way on.
- **A stop whose file had no markers was said to have them.** An edit
  not committed, put back on top of the merge, can take the lines both
  sides changed with it. The sync says which files hold markers and
  which hold none.

Found by the crash reviewer:

- **A write a hook reported was forgotten while another snapshot was
  looking.** A snapshot forgot every report when it was done, including
  one a hook appended while it looked; the hook then found nothing to
  record, and returned with its file unrecorded, behind a watcher as
  without one. A snapshot now forgets what it read and nothing after
  it, and a report is appended under the journal's own lock to the file
  that is at its name. `snapshot --recorded` of one file in 100,000, on
  the 4-core Linux VM, medians of 40 interleaved: 3.44 ms before, 3.52
  ms after.
- **A restore killed half-way was silent in `status` and in the hook.**
  `nv status` listed the half-written files as edits and exited 0 without
  a word; the hook recorded nothing and said nothing. `status` says the
  restore was cut short and how to finish it, and the hook tells the
  session its write was not recorded and why.
- **A clone said only "blob … is not in the store"** where `nv git log`
  could not fetch the older contents Git's ids need, because no key was
  kept for the server. It says that fetching failed and why, with the
  command that keeps a key.
- **Going back over 2,000 files is five times `git checkout`**, for the
  sync of each file a restore makes before it lets go of its note. That
  is the price of a machine going down mid-restore leaving a restore to
  finish; it is measured in [Performance](performance.md#going-back-over-many-files).

Found by the reviewer with Git beside nv:

- **A file under a clean filter was recorded as the filter's output.**
  After a commit, nv took every file Git called clean for the commit's
  bytes, so a token a clean filter keeps out of Git was recorded, and
  restored, as the placeholder put in its place. What nv records of a
  file is the file now; where Git takes it for the commit's all the
  same, a note (`.nv/git-same`) keeps `status`, `since` and `commit`
  from calling it a change.
- **A Git hook saw `GIT_LITERAL_PATHSPECS=1`** from the commit nv had
  Git make. Paths go to Git as `:(literal)` pathspecs, and the hook gets
  the environment Git would give it.
- **An edit held back by a soft reset was never published, silently.**
  A file whose removal the user staged while it is on disk is the user's
  to decide about, as in the fifteenth round; `nv commit` now names it,
  and fails when it is all there is.
- **`core.fileMode=false` was not read**: a file made executable was a
  change to nv alone. It is read once a command, beside Git only.
- **`git clean -fdx` and `git stash --all` removed `.nv`.** `.nv` holds
  an empty repository of its own now, which Git leaves alone (`-ffdx`
  still removes it: under ["Not done"](limitations.md)).
- **A commit killed while Git made it was taken for Git's own** on the
  next command. The commit step notes what it is making, and the commit
  is taken in as the workspace's.
- A refused commit rewrote Git's index file (`git diff` writes it); the
  commands nv runs only to look no longer do. `nv commit --recorded` on
  15,002 files: 128.4 ms before, 117.2 ms after, medians of 30.

Found by the reviewer with real Git in a twin directory, for `nv git`
where it answers itself (cases 96 to 105):

- **A file and a directory of one name stood in the index together.**
  After `mv c b` over a file `b`, or `add b/x` where `b` had been a file,
  the staged entry stood beside the old one; a commit and a switch away
  and back lost a file. Staging a path now drops whatever stands above or
  below it, as Git's index does.
- **Options Git refuses together were taken** (`tag -l -d`, `branch
  --show-current -d`, `merge --abort` with more): refused in Git's words
  where its message is one line, as not supported where it prints its
  usage.
- **A `.gitattributes` the index has and the disk not was not read**; it
  is, where files are compared and recorded.
- **`binary` and `-diff` were ignored** by `diff`, `show` and `--stat`.
- **A link that leads nowhere, named without `--`,** was taken for a
  revision.
- Smaller differences of output: a message of only sign-offs, tabs in
  `log`, the changes a switch lists, the advice for a path under an
  ignored directory, a file that became a directory, and Git's warnings
  about line endings.
- **`status` cost a walk of the index for each staged file**: with 1,000
  of 15,000 files staged it took 889 ms where Git takes 23; it is 39 ms.

Found by the server reviewer:

- **A symbolic link named `gi7eba~1` was taken** where NTFS takes the
  name for `.gitmodules`: Git's short name for it begins with `gi7eba`,
  not with the name's own first letters. Both sides refuse it.
- **DELETE and PATCH on an object answered with the object**, as a GET;
  they are refused (405). The error for a malformed address named the
  owner twice.
- A new ref may start on a commit the server was never given: that is a
  ref started on history imported from Git, which the client explains
  when it is cloned. Left as it is. Names Windows cannot write, a body
  held open, and the cost of handing a large directory over are under
  ["Not done"](limitations.md).

Found by the bot reviewing the pull request of this round, each with a
test that failed first:

- **A sync that found its own push landed forgot `before-sync`**, so a
  sync that then stopped on a file offered a way back that was not
  there. It keeps it, with the push noted, and undoing it goes back to a
  workspace whose push is still to be heard of, never one that forgot it
  pushed.
- **Completing a stop beside another edit** kept what `nv git add` had
  staged of the completed files; refused a file settled to the other
  writer's version whose rules write it with CRLF; and, where conditions
  are declared, published a tree they never ran on. The staging goes, the
  file is compared as it would be recorded, and the completion is refused
  with the conditions declared unless `--no-checks` is given.
- The markers of a stop were read through a link; a clone that could not
  fetch old contents said so for another store too; a push found landed
  saved the workspace without a sync. POST on an object was an unknown
  operation (404); it is refused with the rest, with `Allow`.

Found by the bot in a second pass over the same pull request:

- **A hook that printed "nothing to commit" and failed** made nv note
  the files as Git's commit's, and after the hook was gone `nv commit`
  still had nothing to do. Git is now asked (`git diff`) which files
  differ from its commit before any is noted, and a commit with files
  that differ is a refusal.
- **The note of files Git takes for its commit's outlived Git's rules**:
  with the filter changed to keep the bytes, the file stayed hidden. The
  note holds a hash of the rules it was made under, and is not believed
  under others.
- **Only a filter in `.git/config` made nv ask Git**; one in the user's
  or the system's configuration (a global Git LFS) was not followed.
- **A link was shown as binary** where the attributes call its name
  `binary`; Git shows its target (case 106).
- **A watcher kept the `core.fileMode` it first read**; it is read again
  for each look.
- Eight places in the documentation said more than the code does, among
  them `core.safecrlf`, removals of ignored files, and when `.nv/.git`
  keeps the store from `git clean -fdx`.

And in a third look at three of the replies: the error of a content
missing from a store whose fetch had failed named the content as never
fetched, though the fetch was of another history; it now says the
content is missing and, beside that, that a fetch failed. The
documentation said Git syncs its loose objects (by default it syncs its
packs), and that a server refuses a directory handed over that holds an
old `gi7eba~1` link, where it is the fetch of one that fails.

The bot also found that a hash of the rules missed what a filter reads
beyond them: with the script `sed -f` runs changed, Git took the touched
file for a change and nv did not. The note is now checked by asking Git
(`git diff HEAD`, of the noted files alone) each time it is read, which
replaces the hash and its two processes with one. In the same look,
a hook that said "nothing to commit" and failed over a file new to Git
was still taken for a commit with nothing in it (`git diff HEAD` lists
no untracked file): a file the commit does not have is now a change Git
refused. A hook that put a file back as committed no longer makes the
edit it undid pass for the commit's, since the note is asked of Git
again.

## Dogfooding

Three agents did work on this repository with nv as their only version
control, all on one ref of a local server at once: two in workspaces
checked out of a store of the repository's history (a getting-started
page; a merge driver's `%A` left as a link), and one in a clone of the
Git repository, adopted (`nv git config --unset`). Their paragraphs
follow. Every push landed, the server put several on a newer tip, a clash
over a shared allowlist was settled through nv's own flow, and nothing
was lost. Their work was brought into the Git repository by `nv export`
of the ref, with every commit's Git id as the server had it. What they
found, and fixed here, each with a test that failed first:

- The watcher was never idle on Linux: it took its own opens of a
  `.gitignore` and of directories for writes (inotify's opens, which
  `notify` 8 reports), and each snapshot brought on the next. Idle, 258
  ticks of CPU in 3 s and now 0; `nv since --recorded` after a write, 98
  ms and now 33 (a checkout of this repository, 433 files, release builds
  on a 4-core Linux VM).
- `nv git config` wrote a value as given, and a line break in it set
  another key: `core.hooksPath`, or a merge driver, a command a merge runs.
  Such a value is now refused.
- A commit pushed and then amended with Git made `nv pending` list every
  commit back to the first as made here, and the push said the ref had
  taken someone else's commit. What is pending ends where the ref's line
  is met again, and the refusal says the commit is the workspace's own,
  made again.
- A `Settled:` line went into a paragraph of its own after a message's
  `Co-Authored-By:`, which then ended no trailer block.
- `nv checkout <store> main` after an import was "unknown revision", as
  was the short id `git log` prints, and so was the twelve-digit id the
  clone refusal gave in the very command it said to run. The import names
  the branch, says how to check it out, and every id nv gives for this is
  whole; an unknown revision says which forms are taken.
- `nv watch --stop` answered "not watched", read as a failure; the help
  said `nv status` lists what changed since the last commit, where it
  lists what no snapshot has yet.

Fixed after, each with a test that failed first:

- Beside Git, a sync that clashed left Git on the commit the clash came
  from, emptied of the files it held out, and `git commit -am` then
  pushed the empty commit. `nv push` now refuses a commit left empty
  that way and says how to fold the settling into it (`git commit
  --amend --no-edit`, or a soft reset and `git commit -C` where it is not
  the last), and the sync and `nv commit` say the same.
- Settling with `nv commit` and no message left out a rename staged with
  it: staged paths now go into the settling.
- After a clash over edits never committed, `nv pending` and the sync
  said the settled files went into a commit there was none of; they say
  now that a message is needed.
- `nv git status` with no Git beside it and no branch said "Your branch
  is up to date"; `nv git branch` printed nothing. It says it is on no
  branch, and only that.
- A file that quotes a sync's markers is refused in words that do not
  say a sync left them (a file the last sync did leave is still said to
  hold both versions), and `nv git commit` refuses either with exit 125
  and "not supported", not Git's `fatal:`.
- `nv git log` takes `-p`, `--stat`, `--name-only`, `--name-status`,
  `-S <text>` and paths, simplified as Git's default; `nv git blame`
  answers for a file as committed (cases 109 and 110).
- `nv log` printed milliseconds since 1970; it prints the time in UTC,
  one word. `nv push` with nothing to push says so; `nv fetch` that
  found nothing, and `nv remote`, say what they did. A time a command
  prints includes the wait for the watcher. The help's `~N` says that
  restores and syncs are not counted. Getting started says how to begin
  with `nv git init`.
- On Linux a command given `--recorded` waited 25 ms for the watcher's
  quiet, and to its limit while a file was written every few
  milliseconds; the watcher answers now once it reads the question's own
  event, inotify keeping the order of writes (32 ms to 6.4 ms;
  [Writers that change files all day](agents.md)).
- The one that cost most: with a watcher, `nv status` was nearly always
  empty, since it listed what no snapshot had yet, and all three read
  that as nothing to commit before finding `nv since <dir> base`. It
  lists what is not committed now, recorded or not, and says how many of
  those wait only to be published; `nv status <dir> --unrecorded` lists
  what no snapshot has. Its time did not move (23.7 to 23.2 ms on 17,000
  files with nothing changed, 26.9 to 25.9 ms with 50 recorded and not
  committed, on a four-core Linux VM where Git took 20.3 ms).

What they found and is not fixed is in `TODO.md` under "From
dogfooding".

An agent wrote [Getting started](getting-started.md) in a workspace of
this repository, with nv as its only version control: a watcher
recording, small commits pushed to a local server while two other agents
pushed to the same ref, and every command on the page run first on a toy
repository. The everyday loop (edit, `nv commit`, `nv push`, `nv sync`
when refused) worked, and a clash was settled with nv's own flow; a
second push to other files landed without a sync. What got in the way
was smaller: `nv status` lists nothing right after a snapshot; `nv
checkout` takes `HEAD` or a full id but not `main` or a short Git id;
`nv commit` prints nv's id in a workspace and Git's in an adopted one;
`~1` is not the state a restore just set aside; and a page that quotes
a sync's markers is refused by `nv commit`, as `nv git commit` is with
Git's `fatal:` where Git would commit, until `.gitattributes` gives the
page another `conflict-marker-size`. There is no way to start a
repository without Git. Pushes and syncs took 0.3 to 2 s against the
local server.

An agent implemented `nv git config --unset` (case 107) in a clone of
this repository adopted by nv beside Git, joined to the same server ref.
It captured Git 2.43's answers first, recorded with `nv snapshot`,
`nv mark` and a watcher, published with `nv commit` (a Git commit, 0.19 s
where `git commit -am` took 0.09 s) and `nv push`, and committed once with plain
`git commit` to see nv follow it. nv followed every move Git made
(`nv check` said so, and a `git reset --hard` was undone with
`nv restore '~0'`). What surprised was the other direction: a push the
server put on a newer tip rewrote the Git commit just made (another id,
recorded in Git's reflog as `nv: where nv is`); `nv status` lists what
no snapshot has, so a file Git calls untracked is `A` and then not
shown at all; and after `git commit --amend` of a pushed commit,
`nv pending` lists the commits the ref began on as not pushed, and the
push is refused as if someone else had taken the ref forward.

An agent made a merge driver that replaces `%A` with a link read
through it from the top directory, as Git's is (case 108; nv's `%A` is
under `.nv`, so `ln -s ../result %A` was read from there and the merge
failed with "left no result"), in a workspace checked out from the
seed store with a watcher recording and no Git beside it. Edit, `nv
mark`, `nv commit`, `nv push`, a refused push, `nv sync` with a clash in
`tools/git-compat-allowlist.txt` (two agents had both taken case 107),
settling, `nv commit` with no message, `nv rebuild` to fold in the
renumbering, and the push the server put on a newer tip all worked
without falling back to Git. What got in the way: finding where a TODO
line came from, since `nv git log` takes no `-p`, `--stat`, `-S` or
paths and there is no `blame` (a loop of `nv git show` over 300 commits
found it in 0.6 s); `nv status` lists nothing once the watcher has
snapshotted, so `nv git status` or `nv since <dir> base` is the command
to ask; every `--recorded` command took about 100 ms with the watcher
running, where the same command walking this 434-file tree took 6 ms,
because the watcher was never idle: on Linux it took the directories and
`.gitignore` files it opened itself for writes (inotify's opens, which
`notify` 8 reports), and used 11 minutes of CPU in 16 with nothing
written;
the settling commit held the allowlist that named the renamed case but
not the rename itself, which stayed uncommitted until a second commit;
and the `Settled:` trailer was added as a paragraph of its own, after
the `Co-Authored-By:` lines, which then end no trailer block.

## Before calling it usable

What was left of the rounds, taken in the order of what would hurt a user
most.

A store that names content it lacks was seen three times and made again
none: `nv git log` or `rev-parse origin/main` answering "blob … is not in
the store" after pushes at once, after a `git pull --rebase`, and in a fork
that synced through a proxy that dropped answers. `tools/missing-content.py`
looks for it: clones of a ref (which fetch only what they need), forks
sharing their store, a workspace beside Git, every command toward the
server through a proxy that loses a request before the server acts, its
answer after, or the second half of the answer, and pushes, syncs, pulls
and fetches two or three at once, a quarter of commands killed. After each
step every workspace says its history and the ref's as Git ids, and a
catch-up that succeeded has to have seen the ref where it was before. 48
runs of 60 to 300 steps (11,400 in all, about 3,500 requests lost) found
nothing. To know that it would, it was run against a client whose fetch
took in the contents of the tip alone, undoing a thirteenth-round fix: it
said "blob … is not in the store" in one run of three. The three
sightings predate the sixteenth round's fix to Git ids in a clone and the
thirteenth's to what a fetch takes in; the entry stays in `TODO.md` until
it is seen again or not, with the tester to look with.

Three smaller items. A hook given a path that is not there (a name never
made, one under a file, one through a link, a dangling link's, a
directory's) was said in the fifteenth round to have taken an ancestor
file out of the state; a test sends each of them and finds the state as
it was, and the first state a hook makes in a fresh workspace holds the
whole tree, not only the reported file. Not made again; the test stays.
Snapshot ids that differed for identical sequences are as meant: a
snapshot's header has its time in seconds, so two runs that cross a
second apart differ. And a checkpoint runner killed outright left its
condition running, in a process group of its own that nothing stopped
(a reviewer's, fourteenth round): confirmed with a test that kills the
runner and finds the condition and its child alive. A condition now runs
under a guard, the leader of its group, that stops the group once the
runner that started it is gone.

A sync whose answer named a file over 1 MB asked the server for it by a
`POST` of the wanted ids, which answered that the file was to be fetched
by itself, and only then fetched it: three requests where two do. The
answer to `since` now names the large contents it left out (`direct`),
and the client fetches those at once. Every command toward the server is
now one request in the common case (counted with `NV_TRACE_HTTP=1`), so
that a connection made again for a second request costs little.

`git config set <key> <value>`, which a Git later than 2.43 names in its
hints, was refused, so a user who followed the hint was stopped. `set`,
`get` and `unset` are now the older forms under other words (case 111,
which says only that there is nothing to compare where the real Git is
2.43, and compares on the macOS CI's Git); their options beyond `--local`
(`--all`, `--append`, `--value`) are refused.

`git status` with Git's defaults, which "What must hold" says `status` stays
ahead of, was 1.3–1.75 times quicker than `nv git status` on a generated
tree of 17,000 files in 850 directories on four cores, where on oxc nv had
been ahead. Found with callgrind: every index path was copied into the list
of what to compare, the walk listed every file for a second pass instead of
comparing it as it came, the look for untracked files hashed every tracked
path into a set, and a directory's names were each an `OsString`. With all
four gone, `nv git status` is 15.6–20.4 ms against Git's 21.5–22.4 there,
and a walking `nv snapshot` 28.0 → 17.9 ms ("Status on a generated tree" in
`docs/performance.md`); the outputs are the same bytes as before.

Publishing beside Git was twice `git commit` and more. Git's index was
written twice, by `git add` into nv's copy of it and again by Git's commit;
where nothing of the user's is staged, the paths Git's index has are now
staged by the commit itself (`commit --include`), and only new files are
added first. And with any filter configured (`git-lfs` installed for every
repository is one), taking the commit in asked Git about every tracked file,
when after a publishing nothing of Git's commit differs from what nv
recorded; it now asks about the paths that do. On a generated tree of
17,000 files `nv commit --recorded` went from 80.5–91.6 ms to 55.5–58.9,
against Git's 25.6–27.1 (a test commits an edit, a removal, a new file and
what a hook stages, and finds them all in the one commit).

## The seventeenth round

Five reviewers this time, each with the binary, the documentation and a
use case, and one more round of dogfooding: three agents using nv on nv
itself. The reviewers of the client wrote random testers with an oracle of
their own (real Git in a twin directory, or a model of the files), and one
was handed the server's address and nothing else.

What they found and is fixed, with a test that failed first:

- **A killed `nv git commit -a`, then `nv git reset --hard`,** left the files
  the commit before while nv believed them HEAD's. A commit, where files do
  not move with the head, now notes what the index is to say before the
  head is written, and the next command applies it.
- **A staged new file read through a link** that had replaced its directory
  committed the bytes the link led to. A path beyond a link is not read.
- **A directory that may not be listed** made its staged files look removed,
  and `add -A` or `commit -a` committed the removal. Such a file is
  unknowable, and left as staged.
- **A sync over a path staged in Git's index** dropped the staged copy, in
  no file, index or state. Beside Git, a sync is refused over what Git's
  index has staged, as it was over `nv git add`'s.
- **A sync that stopped on a clash undid an uncommitted removal** of the
  file; it is now refused before anything is touched, and says how on.
- **A push that landed, whose catching-up was refused,** forgot that it had
  pushed. It keeps where it stood.
- **Git stopped after its branch moved and before its index was written**
  (a hook past the time limit) left the index of the commit before; the
  next `git commit` took the commit back. The index is brought up to the
  commit, not renamed over from nv's copy.
- **A `git add` made while `nv commit` ran beside Git was lost** when the
  index was brought up to the commit. nv now holds `.git/index.lock` as
  `git commit` does, made whole under its own name and linked into place,
  and saying that it is nv's: a kill at any moment leaves no lock, or one
  the next command takes away. Git's own is left, and named.
- **A recorded edit of a file Git is told to leave as it is**
  (`skip-worktree`, `assume-unchanged`) was left out of the commit
  silently. It stops the commit, named.
- **`--recorded` forgot** a path a commit held back (its removal staged
  with `git rm --cached`) and the paths a `git reset --soft` left
  different from Git's commit; a walk had them. Both are reported again.
- **A look rewrote Git's index**: asking Git whether filtered files are its
  commit's ran `git diff HEAD`, which refreshes and writes the index
  whatever `GIT_OPTIONAL_LOCKS` says. It runs on a copy.
- **`[commit] each` never committed beside Git.** A state that passed and is
  still what the files are is committed by Git, from the files.
- **A commit that completes a stopped sync, killed after the commit was
  made,** forgot the stop; and **a run killed while it wrote what passed**
  left a commit that `nv pending` said nothing had passed on. Both write in
  the order that errs towards doing work again.
- **`before-sync` after a sync that brought nothing** undid the sync before
  it, taking back what another writer had pushed. A sync that brings
  nothing is the last sync, and there is then nothing to undo.
- **The server handed a 3 MB file inline** when asked for more than the
  1 MiB the documentation says: it now hands over 1 MiB at most, and names
  any file of 1 MiB or more to be fetched by itself, however it came.
- **Another repository's commit could be named with other bytes after its
  Git id,** a second nv id for one Git commit. Server and client both
  refuse it, in a commit and in a tree.

From dogfooding: `nv git blame -L`, an option given without its value
(cases 112–114), a partial `nv git commit` that forgot reported writes, and
a fetch beside Git that named the ref's tip by nv's id. What is left is in
`TODO.md` and ["Not done"](limitations.md).

Then the server's own limits that the round had left in "Not done", each
with a test that failed first:

- **A 10 GB claim was taken up front, and a body sent half-way held the
  server** as long as the platform held it. A request's body is now read
  within bounds (`server/src/body.ts`): 32 MiB for what is held in memory,
  4 GiB for a content sent by itself, refused before a byte is read where
  the length said is past it; given up on when it has not come whole in
  30 s and a second for each 256 KiB, and a body streamed after 20 s of
  nothing. Read a part at a time, each part setting a clock, a push of a
  thousand small contents was a fifth slower; a body that says its length
  is now read whole, against its time in all.
- **A few kilobytes made a gigabyte of unpacking.** A push unpacks at most
  16 MB more than 32 times its body. The client sends what would take a
  push past that, or past the 32 MiB of a body, by itself.
- **Pushes held other repositories' reads.** A push lets other requests go
  between each megabyte it hashes; what is left is measured in `TODO.md`.

Changes in another order were not made a refusal: nv itself writes a
link's commit out of the order of paths, and refs hold such commits
(["Not done"](limitations.md)).

### What the seventeenth round left, taken up from the issues

Each with a test that failed first (mizchi/newvcs#59, #62 and #64):

- **A killed commit beside Git left its copy of Git's index, and Git's
  index lock, until the next commit** (C6): `git add` was refused
  meanwhile. Every nv command that builds on where the workspace stands
  now takes them away once no step of a publishing is alive.
- **A move killed between a file and the directory it left empty** left
  that directory when it was finished: the command that finishes it found
  the file gone, and did nothing for that path (C6).
- **`restore` wrote the line endings of another moment** (A7): the note
  of the bytes a file was recorded from is kept by stored content, so a
  CRLF recorded once outlived the LF Git wrote in its place, and the
  restore of a state marked with LF wrote CRLF. A look that reads a file
  and finds other bytes than its note takes the note back, whether or not
  the file's times can be trusted yet.
- **A file stored with CRLF was changed to nv where Git called it clean**
  (A8): under `core.autocrlf` or `text=auto`, Git leaves CRLF in a file
  whose tracked content has CRLF (`has_crlf_in_index`), and nv took it
  out. nv now asks the same of what it tracks of the file.
- **On a file system that folds case, an entry named `.GIT`** is passed
  over, as Git compares each name it walks with `.git` without case, and
  the rest of its directory is added as Git adds it; checked against Git
  by a test that runs only where names fold.

macOS CI had failed since case 113 was written: its Git, 2.56, keeps no
column for a root commit's `^` in a `blame` where no line shown has one.
The case now reads those outputs with seven digits.

Then the cost the round left (mizchi/newvcs#63):

- **A workspace that sees part of the tree asked again for each content
  on every sync** (Y5): the server did not know what was in view, so the
  view took no contents with the answer to `since` and fetched them in a
  second request. It now names what it sees (`under`), and the server
  hands it those contents and no others. The same view, pushing, fetched
  every content outside it that its history lacked, only to print Git's
  id of the tip (300 KB of a file it does not see, in the test); it no
  longer does. `a_view_catches_up_in_one_request_and_is_handed_only_what_it_sees`,
  and the server refuses an `under` that is not a path in hex, or more
  of them than a view may name.
- **`status` parsed every `.gitignore` it walked past** (G5), wanted or
  not, and with one in every directory that was 40% of `nv git status`.
  A directory's rules are now parsed when a name below it is first
  matched, and the walk's threads no longer free what another thread
  allocated, which had made fewer instructions slower. Numbers in
  [Performance](performance.md); outputs compared byte for byte with the
  binary before.
- **A commit beside Git started four Git commands besides the commit**
  (mizchi/newvcs#56): what Git's index has is now read from the index,
  where nv can read it as Git does, and the commit Git made from the files
  Git wrote; and a process nv waits for is no longer looked at every 5 ms.
  55 ms became 46 against Git's 26–28. `a_commit_with_nothing_staged_asks_git_only_to_make_it`.
- **`nv git` slower than Git on the commands Git also runs** (mizchi/newvcs#57):
  `ls-tree -r` kept every directory it read only to free them at the end,
  and looked up each Git id with a binary search that called `memcmp` at
  every step; `switch` and `reset --hard` looked at each file they wrote six
  times. Now three, with what is left being what Git does not do (a cached
  copy hashed before it is cloned, a temporary name and a rename, a look
  after it for the index). `ls-tree -r` 6.9 ms became 5.5 against Git's
  4.3, `switch` 52.6 became 44.6 against 39.2, `reset --hard` 46.8 became
  41.6 against 29.5. Outputs compared byte for byte with the binary before
  and with Git. `every_git_id_in_the_sorted_table_is_found_wherever_it_is`.
- **Smaller differences from Git the seventeenth round found** (G6, A9,
  mizchi/newvcs#58), now case 116: a merge that is not a fast-forward
  stopped by an untracked file exits 2, as a strategy that failed, and says
  so in Git's words (nv said "local changes", exit 1); a file removed and
  not staged as removed is no change in a merge's way, and is written back;
  `reset --hard`, `switch` and `checkout` refuse to put a file where the
  directory they are run from is (nv removed it); a file shown from inside
  the directory it now is, is `./`, and from below it `../` (nv said
  `../b`); adding a file the rules leave out where a tracked directory was
  is refused for the file, as Git refuses it; a last line with no line feed
  after it is not counted in a rename's score, as Git 2.43 does not count it
  (85% was 72% to Git); a file the index let go of that the rules leave out
  is not removed by a hard reset; and a `.git` makes a directory a
  repository of its own only where Git could open it. Beside Git, a
  conflict a `git stash pop` left is called a conflict, not a file staged in
  part (`a_conflict_a_stash_left_is_called_a_conflict`). Left as it is,
  and written in [Git](git.md): a staged file under a directory that
  became a link to itself is gone to nv, where Git cannot look through the
  loop and keeps it staged.
- **What a workspace did not say** (DA2, DA5, mizchi/newvcs#61): `nv
  status` now says when a watcher meant to run is not running, or watches
  where the workspace used to be, so that a command given `--recorded`
  looking at every file is no surprise; a fork no longer takes the
  watcher's notes of the workspace it was forked from for its own; and
  `nv git rev-parse` takes several revisions, each on a line of its own
  (`a_stopped_watcher_is_said_by_status_and_not_handed_to_a_fork`, case
  116).
- **A workspace pointed at a ref was on no branch** (DA3,
  mizchi/newvcs#61): the way the server names for history imported from
  Git (`nv import`, `nv checkout`, `nv remote`, `nv sync`) left the
  workspace saying "Not currently on any branch" where a clone of the same
  ref is on it. `nv remote` now puts a workspace on no branch on the ref's
  branch when that branch is where the workspace stands, or, where the
  store has no such branch yet, when the workspace was checked out by the
  branch's name; elsewhere it would move a branch, and a workspace checked
  out by `HEAD` or an id stays where it was put (`a_workspace_pointed_at_a_ref_is_on_its_branch_where_it_stands_there`).
  The "ambiguous `main`" seen with it was not made again.
- **Lines placed where Git places them** (mizchi/newvcs#60): `show`,
  `diff`, `log -p` and `blame` choose among equally short diffs as Git
  does, with gitoxide's diff and Git's indentation heuristic given the
  whole of both files, and `blame` leaves out the common tail as Git does
  for a diff with no context (case 117). Against this repository's history
  and 200 random ones, every patch and every blame is Git's bytes
  ([performance](performance.md)). `blame -L /re/` and `-L :<name>` are
  still refused.

## The eighteenth round

Four reviewers, each with a random tester and an oracle of their own,
given the binary and the documentation. Each finding below has a test
that failed first.

- **A clone killed while it wrote its files could not be finished**
  (S1): the next `sync` asked the server where the workspace stood on
  the ref before finishing the arrival, and a workspace that had never
  stood anywhere was refused. Asked now only of a workspace that stood
  somewhere (`a_clone_killed_while_it_writes_is_finished_by_a_sync`,
  killed at each of the three points of an arrival).
- **A fork could not find a Git id another workspace had just written**
  (S2): forks share the store's logs and keep their own table of Git
  ids, and the table was read once. A lookup that misses now takes in
  what was appended since, and a checkpoint of the table counts what it
  holds, not what the log held when it was read.
- **A Git id written after a torn end of the map was never found again**
  (S3): an append now cuts the map back to its last whole record first.
- **A commit with no message, after a settling had been committed under
  a message of its own, said it completed the commit the sync held out**
  (S4), and changed nothing. It now says there is nothing to commit
  (`a_settling_committed_apart_is_not_completed_again`).
- **An `nv.toml` pushed by one writer ran its commands in every other
  writer's workspace** (V1): on their next commit, and with `auto = true`
  on a sync alone. What a `sync` or a `clone` writes is held until the
  writer reads it and says `nv trust <dir>`
  (`commands_of_an_nv_toml_that_arrived_run_only_once_trusted`); see
  [Writers](agents.md).
- **The server refused a rename only in case towards capitals, and
  forgot a directory's spelling when it became a file** (V2, V3): it took
  a commit's changes in the order of their paths, so that `README` was
  set before `readme` was removed, and the removal of `d/y` after `d` was
  set took the spelling `d` with it. Removals are now taken first
  (`the_server_takes_a_commits_removals_before_its_spellings`). A ref
  that took a directory made a file before this may lack that spelling
  (`limitations.md`).

Beside Git, with each a test that failed first:

- **The step that makes nv's commit beside Git, killed while Git ran a
  hook,** left Git's index lock, and the index before the commit Git went
  on to make, while `nv commit` said the commit was made: the user's next
  commit took nv's back. Stopped by a signal Git heeds too, it said Git did
  not make the commit and gave no reason. The command that started the
  step lets go of the lock once the step has ended, brings the index up,
  and says what stopped it
  (`a_commit_whose_step_was_killed_leaves_git_s_index_at_the_commit_and_unlocked`).
- **The Git that a killed step started went on without it** and made the
  commit after the next nv command had looked, which took the step's end
  for the end of the publishing: the commit was then taken in as one Git
  made on its own, and Git's index was never brought up to it. The step
  notes its Git, and every command waits for that Git while it lives and
  holds the index nv built for it
  (`the_git_a_killed_step_started_is_waited_for`; 100 rounds of the
  reviewer's kill loop at random moments, and a sweep of 29 moments, found
  nothing more).
- **A file the user staged under a directory that is a file now** (its
  only copy in Git's index), or a conflict Git has not settled there, was
  dropped from Git's index by committing the file, as `git add` of it
  would. nv refuses and names it
  (`a_file_staged_under_a_directory_made_a_file_is_not_dropped`).
- **A file made a directory could not be published beside the user's
  staging:** nv named the file to `git commit --only`, and Git took the
  directory for a repository with no commit. The files under it are named
  instead (`a_file_made_a_directory_is_published_beside_the_user_s_staging`).
- **A series of cherry-picks, stopped, settled and committed,** is still
  under way in Git with no `CHERRY_PICK_HEAD`, and nv published inside it.
  It is refused as the rest are
  (`a_cherry_pick_of_several_still_under_way_is_left_to_git`).

Not made again: a commit of an empty tree, and a `git fsck` that found a
commit missing, each seen once by the reviewer's kill loop; and a file
added with `git add -N` refused as staged in part beside other staging.

In `nv git`, with no Git beside it, the reviewer ran Git in a twin
directory as the oracle (about 470 seeds, 38,308 commands compared in the
last batch alone) and killed `switch`, `reset --hard`, `commit -a` and
`merge` at random (about 1,400 kills). Each finding is a line of a case or
a test that failed first:

- **A commit killed once it was the head, before it let go of what it
  had staged,** left that staging noted; a `switch` carried it to the
  other branch as staged, and the next commit there put this branch's
  edits on it. What is staged as the head has it is no staging
  (`what_a_killed_commit_staged_is_not_carried_to_another_branch`).
- **`merge --abort` wrote the commit's file over an untracked one** the
  merge had removed, where Git refuses and keeps it (case 118).
- **`mv` of a directory onto the name of one removed from disk dropped a
  file staged under that name**; Git keeps it (case 118).
- **`restore` of several files stopped half-way at the system's error**
  where one had to go under a file nobody tracks. Nothing is written now
  and the file is named
  (`a_restore_with_an_untracked_file_where_a_directory_goes_writes_nothing`;
  Git removes the file).
- **`show` of a merge settled by hand showed nothing.** Its files are
  named as Git names them, and the combined diff, which nv does not
  write, is refused (case 119).
- **On a branch with no commit,** `reset HEAD` and `reset --soft HEAD` were
  taken, `rev-parse --abbrev-ref HEAD` printed nothing, and `merge --no-ff`
  said there was nothing to merge; **`merge --ff-only` with something
  staged** was refused for the staging, not for the fast-forward. As Git
  now (case 119).
- **The tree of a commit of no files named through the commit** was
  refused in Git's words, as if unknown. It is refused as not supported
  (`docs/git.md`).

Left as differences (`docs/git.md`): a pathspec `.` in a directory that
was a tracked file, `add` under an ignored directory that was a tracked
file, `merge --abort` refusing in some cases where Git aborts, three lines
of output and two wordings. Speed, measured by the reviewer on a loaded
machine: `diff` of a clean tree 1.35 to 1.7 times Git's, `ls-tree -r`
1.2 to 1.7 times; `status` and `commit -a` ahead of Git's.

## The nineteenth round

Three reviewers on the build with the eighteenth round's fixes. The one
given the server's address alone sent about 300 hostile requests and 120
clones and found nothing. The local server stopped twenty minutes into the
sync reviewer's work, which then went on without one: forks of one store,
killed local commands, `nv verify`. Each finding below has a test that
failed first.

- **A push lost before the server saw it, a commit that undid it, and a
  sync that dropped the two as undoing each other** left a workspace that
  could never push again: the ref's tip, which the sync had brought, was
  taken for a commit of the workspace's own that the push not heard back
  from did not carry. Only commits made here are its own
  (`a_push_lost_and_undone_does_not_stop_every_push_after`, against the
  server).
- **`nv git add` and `nv git commit` went ahead while a restore was cut
  short,** where `nv commit` refused, and published a tree half the state
  gone to and half the one before. They refuse now, and a command that
  only looks says what it shows
  (`nv_git_commits_nothing_while_a_restore_is_cut_short`).
- **A restore cut short could not be finished over a file it had written
  back and the writer had edited since:** it took the file for one nv does
  not track, and the only way on was to move the file away. A file the
  state gone from has nothing of was not there when the restore began
  (it would have been refused then); its edit is kept as a state, as any
  edit after the cut
  (`a_restore_cut_short_finishes_over_a_file_it_wrote_back_and_that_was_edited`).

The reviewer of nv beside Git wrote a random tester with real Git in a
twin directory for an oracle: 183 seeds, 42,850 steps, 1,918 kills and
3,929 published commits checked against the twin. Everything it found came
with something of the developer's staged:

- **Git's index lock was let go of between Git's branch moving and Git's
  index being brought up to nv's commit,** for 5 to 15 ms. A `git commit`
  there committed the index from before, undoing the agent's commit (30
  of 30 tries); a `git merge` there left the index stale for good; a
  `git reset --soft` lost the developer's staging; a kill there left the
  undo for the developer's next commit. The step now brings the index up
  on a copy and puts it in place while it still holds the lock
  (`git_s_index_stays_locked_until_it_is_brought_up_to_nv_s_commit`; the
  reviewer's four scripts: 0 of 30, 0 of 20, as Git alone in 10 of 10, 0
  of 10).
- **A file, a directory and a link swapped for one another** (a file made
  a directory deeper down, or an empty one; a directory moved and a link
  put in its place) could not be published: `git commit --only` cannot be
  given the paths of either side. Such a commit is made in an index of
  its own built from Git's commit, as for a dropped file
  (`files_directories_and_links_swapped_are_published_beside_the_user_s_staging`).
  On the way, a file under a directory made a link was found through the
  link; nothing beside Git now looks beyond one.
- **The removal of a file made an empty directory** was never published,
  while `nv status` named it and `nv commit` found nothing to commit
  (`the_removal_of_a_file_made_an_empty_directory_is_published`).
- **A directory made a file, staged whole,** was refused as a file staged
  under it: the staged removal was taken for a copy
  (`a_directory_made_a_file_and_staged_whole_is_published`). **A file
  marked with `git add -N` under a file made a directory** was called
  staged in part, as `git status` given the directory named the files in
  it (`a_file_marked_to_be_added_under_a_file_made_a_directory_is_published`).
- **`git mv x x.log`, where the rules leave `*.log` out,** was published
  as the removal of `x` alone, its content left staged under the new name,
  which nv has no record of. The new name of a rename Git pairs with a
  removal nv publishes goes with it
  (`a_rename_to_a_name_the_rules_leave_out_is_published_whole`).

## The twentieth round

Four reviewers: one given the server's address alone, and one each for
sync, nv beside Git, and `nv git` against Git. Each wrote random testers
with an oracle of its own: real Git in a twin directory, libzstd and Git's
fsck for the server, a model of the ref for sync.

The server:

- **A frame the server unpacked and the client could not** (ruzstd takes
  frames libzstd refuses: literals longer than a block, a block longer
  than its window or its frame's content). One push of 17 bytes and no
  client could sync, clone or push to the ref again. The server now
  unpacks with libzstd at the client's version, compiled to WebAssembly.
- **`.gitmodules` and `.gitattributes` that `git fsck` refuses** (a
  submodule url or path that is an option, either name a directory, an
  attributes line of 2,048 bytes or more) were taken, and the exported
  history failed fsck. Both sides check the two files where they come in,
  against 2,712 cases generated from Git 2.43's own fsck
  (`tests/dotfile-cases.txt`). The server merged `merge=union` on a line
  Git ignores; the attributes are now read as Git reads them.
- **A push begun before its key was taken back landed after it.** The key
  is asked about again once the body has come, and before an object is
  placed.
- **Ref names two directories spell two ways** (`A/b` beside `a`, `FEAT/y`
  beside `feat/x`) were taken.
- **A body of unsaid length** was given the time of the largest body;
  it is given time for what has come.

Sync: a killed arrival in which a directory of the ref became a file
published the loss of the ref's file at the next sync (Y1), or stuck it
(Y2); a restore cut short after it made a directory where a file was could
not be finished (Y3). `nv since` listed paths the state never had as files
(a directory there, a file since: `D`, or `M` where it should be `A`; Y5,
and beside Git F5). A restore to a mark made before `restore pushed` takes
the workspace off the commits made since without a word (Y4). It needed
no server to reproduce: a mark made before `nv git reset --hard HEAD~1`
does the same. The restore now names each commit it leaves and the state
that goes back to them; history is looked at only when the restore moved
the published commit, so a restore still costs what differs.

Beside Git:

- **HEAD moved while Git made nv's commit.** The step took any move of
  HEAD for its commit: a hook that reset HEAD before the commit landed
  made Git refuse it, and nv said it had committed and named the commit
  HEAD was reset to; one that moved HEAD after named somebody else's
  commit as nv's; and a `git reset --soft` in another terminal while nv
  prepared (it takes no lock) put the commit on another parent, which nv
  took for none, leaving Git's index without the agent's change, so the
  user's next `git commit` took it back. The step now finds its commit in
  HEAD's log, the first commit written since it began, which nothing but
  it can write while nv holds Git's index lock, and brings the index up to
  that commit against its own parent
  (`a_head_moved_while_git_commits_is_not_taken_for_nvs_commit`).
- **What the model of the commit beside Git found** (`formal/colocated`,
  five cases in its `conformance/`, each now a test): a `git add` between
  nv reading what is staged and taking Git's lock went into nv's commit;
  a commit whose step was killed was brought into Git's index after the
  lock was let go of; HEAD moved was taken for nv's commit (above); nv's
  commit made on a commit of the user's, its step killed, was taken in as
  one of Git's; and a killed step's Git, slow to start, had its index
  removed from under it and committed an empty tree, removing every file.
- **A file left unmerged by `git stash pop`**, with no merge stopped: nv
  published the agent's other change beside it, where Git commits nothing
  (`nothing_is_published_while_git_has_a_file_unmerged`).
- **A file marked with `git add -N`** was left out by `--tracked`, where
  `git commit -a` commits it
  (`a_file_marked_with_add_n_is_tracked_to_a_look_at_the_tracked_files`).
- **`git add -f .` refuses** in an adopted directory, as the repository
  that keeps `git clean -fdx` off `.nv/` is what keeps `-f` from staging
  the store. Kept, and written down in `docs/git.md`.

`nv git` against Git (case 120): a trailing slash on a file's path, which
discarded edits; `merge --abort` over files edited since the merge
stopped, which lost them; `add 'd/*'` through a link; `show` and
`rev-parse` of a file named with no `--`; a mode-only change on one side
of a merge; a file staged with CRLF under `text=auto`; and smaller
differences in output. The merge of a file is Myers where ort's is
histogram, and differs from Git in 10 of 200 random merges: written down,
not changed, as gix-merge's histogram differs in 9.

## The twenty-first round

One reviewer, who wrote two random testers: `nv git` in a workspace with
no Git beside it against real Git in a twin directory (about 3,500
sequences, 200,000 steps; exit code, `status --porcelain`, `diff`, the
index, `rev-parse HEAD` and the bytes, modes and links on disk compared
after every step), and nv's own commands against an oracle of no loss
(about 1,160 sequences, 87,000 steps, 6,400 restores: every id printed is
the files of that moment, every content ever recorded is in some state at
the end). The second found no recorded content lost and no restore that
wrote wrong files. Between them, eight differences, each now a line of
case 121 or a test:

- **A merge that met an untracked file where a directory had to be**
  (a tracked directory replaced by a file, then a merge that stops for
  conflicts under it) wrote, failed at the file with exit 128, and left
  a merge half done; the next command finished it, and `commit -a` made
  a merge commit Git never started. Git refuses before it writes: a
  tracked file is let by as gone only when the file system says "no such
  file", not when a file stands where its directory was. The files the
  merge marks with both versions are now asked about with the rest.
- **An untracked link where a tracked directory was to be written** was
  removed without a word by `switch` and `reset --hard`, taken for the
  directory making way. Nothing had recorded it. To `switch` and `merge`
  it is in the way now, as to Git; `reset --hard` still puts the
  directory back over it, as Git does (case 28), and records it first.
- **`reset --hard`, `restore` and `checkout --` discarded edits nothing
  had recorded.** Git does too, but nv's rule is that a file it tracks is
  recorded before it is written over: what they discard is now a state of
  its own on the commit, which `nv restore` goes back to.
- **`nv record` refused a path whose directory was gone** ("not a path
  inside the workspace"), and dropped the other paths of the same report,
  so a write to another file was missed by `--recorded`. Run again on the
  fixed build, the tester found the same for a relative path through a
  link: it now answers for the link, and for where the link leads inside
  the workspace.
- A fast-forward merge over a file staged as the commit has it, with an
  edit on top, was refused (Git goes, and keeps the edit, as `switch`
  does here). `switch` refused over a directory holding only an ignored
  file where a file's removal was staged, and went over one holding an
  untracked file where Git refuses ("would lose untracked files"). `add`
  of an ignored path below a directory that had been a tracked file
  staged the file's removal.

Case 120, written for the twentieth round, had not been put in the list
of cases run (`tools/git-compat-allowlist.txt`); it is now.

### Found running the suites against a server, and on macOS in CI

- **The restore that names the commits it leaves (Y4) named the
  workspace's own commit after an undo of a sync was itself undone**
  (`restore . before-undo`). The sync had made the commit again on the
  ref's tip, with what it said; the restore took the new one for another
  commit and said the old one was left. A commit made again as the sync
  makes it (the same author, time and message, or folded into one whose
  subject lists its subject) is not taken for one left behind. Only the
  suite against a server reaches this; it had not been run since Y4.
- **Git's index left at an older commit's, beside Git, after many killed
  publishings.** Seen in CI on macOS, now and then since the eighteenth
  round: once a file short of the commit, once 33 files and a line short,
  and every publishing after it refused as staged in part. Kept output
  and a trace (`NV_TRACE_STEP`, read only by tests) showed Git's commit
  made and nv taking it for none. nv found its commit in HEAD's log, past
  where the log ended before the commit; Git 2.56 expires old entries in
  the background after a commit by writing the log anew, and the test's
  dates are of 2023, so around the hundredth commit the log was emptied
  under the commit. Git's index was never brought up to it, and a
  `git commit` then would have undone it. A `git gc --auto` does the same
  in any repository whose log has old entries. A log that is no longer the
  file it was is not read: the commit is found on `before` down HEAD's
  first parents, as where Git keeps no log. A test has a hook expire the
  log after the commit.
- Looking for it found a gap of its own. The step that makes Git's
  commit took the lock that the next publishing waits on only once it
  ran; a command killed after starting it and before that left a step
  alive and the lock free, and the next command removed the index the
  step was to commit, let go of Git's index lock and went on. The command
  now holds the lock from its wait, and the step inherits it held. A test
  pauses a step before it runs: before, the second commit was made on the
  first's parent and the first came after it.
- **What Git 2.56 says otherwise**, which macOS CI's Git had failed since
  it moved to that version. Of three differences, nv now says what 2.56
  does. A rename's score counts a last line with no line feed after it
  (2.43's 61% is 79%); `blame` keeps a column for a boundary's `^` only
  where a line shown is from one; and a `.gitmodules` whose `url` is a
  curl URL is refused where `url_normalize` refuses it, or where it makes
  a line feed once decoded (Git from 2.44 asks that, not
  `credential_from_url`): `https://u@e.com@f/x`, `https://%00/x`,
  `https::%0a://e` and `http://e.com/a%0` were taken. The server refuses
  the same; 14 of the 2,712 cases moved. The case that holds nv to
  2.56's output runs only on Git 2.56 or later (`# needs Git 2.56`, which
  the harness now reads), and the fsck test judges by the old rule where
  the Git here is older than 2.44, so both still pass beside Git 2.43.

The two causes above were then put into the model of committing beside
Git (`formal/colocated`), as choices whose absence it has to catch: a
step started and not yet running holds the lock only where it was handed
over (`step-lock-handed`; left out, an empty tree is committed in 19
steps), and HEAD's log may be written anew at any moment (`log-anew`;
left out, Git's index is left behind in 21). Each has a conformance case
that breaks the build before its fix and holds after. Reading the log as
the code does, the model found two more, each reproduced against nv
before it was fixed:

- **A commit of the developer's taken for nv's** (F8). A hook refused
  nv's commit; `nv commit` let go of Git's index lock and only then read
  HEAD's log for the commit, and a `git commit` made in between was the
  first it found: nv brought the index up to it, called it its own and
  printed its id. A step that ended of itself has said what it made; the
  log is read only for one that was killed, and before the lock is let go
  of (`a_commit_the_developer_made_after_the_step_is_not_taken_for_nvs`).
- **A commit missed once the log was written anew** (F9), where the Git
  that made it was killed after it moved the branch, or HEAD was reset
  under it: only a Git that said it committed, on where the publishing
  began, was believed, and Git's index was left before the commit. The
  commit is now the nearest with nv's message above where the
  publishing began, whatever Git said
  (`a_commit_is_found_when_its_git_was_killed_after_the_log_was_written_anew`).

## The twenty-second round

Four reviewers who had not written the code were given the binary. One
was given the server's address and nothing else. One worked beside Git,
one compared `nv git` with real Git in a twin directory (a random tester
whose oracle is Git), and one ran many writers at once against a server
that answered slowly or not at all. Every finding below was reproduced
before it was fixed, and each has a test that failed first.

The server:

- **A union merge put a file on the ref that every client refuses.**
  Given `merge=union` for `.gitmodules`, one writer's `update = \` and
  another's `!cmd` were joined into `update = !cmd`. A list the server
  merges is now held to what it would be held to if it had been pushed.
  Where it fails, nothing is merged and the second writer is told it is
  behind.
- **A key granted under a second label took the first label's place.**
  The first label was gone from the list and could not be taken back, but
  the key it named still opened the repository. A key now has one label
  in a repository, and a second grant is refused (409).
- **A key taken back between the server's question and its write still
  wrote.** The question is now asked again inside the repository's own
  transaction, with the write it allows. This covers a push, a merge the
  server lands, contents put, and an adoption. An adoption also asks again
  whether the key reads the repository it takes contents from. Before,
  that was asked once, before the body came, and contents read meanwhile
  were handed over.
- **A push could name contents it did not send.** It now gets 400, before
  anything is stored.
- **Deep paths cost their prefixes again and again.** Each directory on
  the way of each path was folded again from the root: 22 ms for a path of
  512 parts, and two minutes of the server's time for a megabyte. Folded
  prefixes are now kept for the request, and two spellings of one
  directory deep down are still found.
- **Two writers who added names differing only in case.** The
  limitations said both would land; the server refuses the second. Its
  sync made a commit that no server takes, and every later push was
  refused for good. The sync now refuses the clash, touches nothing, and
  names the way on (`nv restore <dir> pushed`, then make the change again
  under another name).

Beside Git:

- **A restore cut short, finished after Git had moved,** would have put
  the state's files over what Git committed in between. The next
  `nv commit` would then have published the undoing of that commit. The
  restore is now given up, as a fresh restore to that state is refused,
  and the workspace goes on from where Git is.
- **What the developer staged was dropped** where a path went between
  file and directory. This happened both for a staged file where the agent
  made a directory, and for a staged file under a directory the agent
  removed. Both exited 0.
- **A commit of the developer's taken for nv's.** Git lets go of the index
  before its hook runs. A developer's commit made during nv's hook moved
  HEAD first, so nv's Git failed to lock HEAD. nv then printed the
  developer's commit as its own and exited 0, and its own change was never
  committed. A Git that exits non-zero has made no commit. Only a log
  entry Git writes for a commit (`commit:` or `commit (initial):`) is
  taken as one.
- **A refused commit named an earlier one.** A `nv commit` was killed
  during its hook; the step finished its commit, and `git reset --soft`
  then took it away. The next `nv commit`, refused by its hook, printed
  the earlier commit as made, exit 0. The note of what was published is
  now removed before each publishing.
- **A linked `.git/info/exclude`** (one file of patterns that several
  repositories share) was replaced by a copy on `nv adopt`, and
  `--undo` left the copy in place. A link there is now neither written
  through nor replaced: adopt says what to add where, and goes on once the
  file has it. Undo leaves the link alone.
- **A restore finished after a directory became a link** read the file
  beyond the link into the state it kept. A later restore and commit
  published that file. Finishing now looks at the link and not at what it
  leads to.

Many writers:

- **One 503 was taken for another history.** When the server was busy and
  answered 503 to "where is the ref" or "where does this workspace stand",
  nv said the ref's history reached no commit of the workspace, and
  advised a clone. A server that did not answer is now said to have not
  answered, nothing is touched, and the next try goes on.
- **A push answered 503 printed "the server's answer is not JSON".** The
  next push landed it and then said there was nothing to push. Now a push
  with no answer is said to be unheard, and the next push asks which it
  was, sending nothing twice.
- **Advice that went round in circles.** After a `restore pushed` cut
  short while a file held both versions, `sync` and `push` advised
  `nv commit` or `restore before-sync`. Both were refused until the
  restore was finished, so an agent following the advice never got out.
  Each refusal now names the command that finishes the restore.
- **A commit dropped without a word.** Of three commits not pushed, the
  middle one made a change the ref already had. The sync put the other two
  on the tip and dropped the middle one, message and all, without saying
  so. Alone, it was said to be dropped. It is now counted with the rest.
- The reviewer's bench: 8 writers on separate paths had no refusal, and
  the server rebased 94 of 96 pushes. On a loaded 4-core VM the median
  push grew from 87 ms with one writer to 399 ms with eight. The time was
  in the local runtime's handling of the request, not in the ref.

`nv git` against Git (2.43 here):

- **Line endings and `text=auto`.** `add --renormalize` and status now run
  the line-ending rules even where the bytes on disk are the bytes
  recorded. The rule of a CRLF already in the index now applies only to
  `text=auto`.
- **Messages and output.**
  - A merge of `branch~N` is now "Merge branch 'b' (early part)".
  - `log -n -1` is no limit, as in Git; it was refused. A count that is
    not a whole number stays fatal, as newer Git has it (Git 2.43 takes
    what `atoi` makes of it).
  - `--name-only` with `--name-status` is fatal, as in Git, and either
    one wins over `--stat`.
  - `--stat` is as wide as `COLUMNS`.
  - The blank line after a tag's message follows the format.
  - `switch` does not list a path that was added and then removed.
  - `add` of a pattern under an ignored directory exits 1 with Git's
    hint. `add` with nothing gives the `addEmptyPathspec` hint.
- **Names and errors.**
  - `rev:path` with an empty, `.` or `..` part says what Git says.
  - A path with `..` is checked on disk as written.
  - `mv` of a file to a directory that does not exist says so.
  - A `--format` name Git does not know is fatal, as in Git. A prefix
    of a named format is refused, since Git takes it for the name.
- **Refused (exit 125) instead of approximated.** Pathspec magic and
  patterns in `rm`, `restore`, `reset`, `checkout`, and as a revision or
  path in `log` and `diff`. Also `checkout --` with no paths. The lines
  are in `tools/git-compat-unsupported.txt`.
- One difference is left as it is. A file literally named `*.txt` is
  matched as Git 2.50 and later match it. Git 2.43 here matches it
  otherwise.

Case 123 holds `nv git` to Git for all of the above.

## The twenty-third round

Four reviewers who had not written the code were given the binary, as in
the twenty-second round: one with the server's address and nothing else,
one beside Git, one comparing `nv git` with real Git in a twin directory,
and one running many writers against a server. The findings beside Git
and against Git were reproduced before they were fixed, and each has a
test that failed first. The local server stopped during the round and was
not started again. The server's findings and the many writers' were then
reproduced against a stand-in that runs the Worker under node
(`server/test/node-server.ts`, in [CONTRIBUTING](../CONTRIBUTING.md)), and
fixed test-first there; that is node and its SQLite, not workerd.

Beside Git:

- **An edit saved while a snapshot looked was lost for good.** A snapshot
  read a file, and only then asked the file system for its size and
  times. A save in between was noted with the save's times and the bytes
  from before it. From then on the file was taken as unchanged, and the
  edit was in no state and no commit. The reviewer found it as a restore
  that wrote over a file saved while it ran, and kept nothing of it.
  A file the file system says changed after the look began is now noted
  without a time it can be believed by. The next look reads it again.
  A file read and found the same is noted with the times from before
  the read.
- **A restore wrote over a file saved after it looked.** Each file is
  now looked at once more just before it is written over. One saved since
  the look is recorded first, as a state of its own, and the restore says
  which state it kept.
- **A restore went on after Git moved.** A branch switched while the
  restore looked had the state's files written over the other branch's
  checkout. The restore now refuses, having written nothing; what was on
  disk is recorded.
- **A commit of the developer's under nv's subject was taken for nv's.**
  `nv commit` was killed during Git's hook; the developer then committed a
  file of their own with the same message. A restore to a state from
  before it removed the developer's committed file. A commit is now nv's
  only if it also changed a path nv was committing.
- **`commit --recorded` left a new file out, exit 0.** The watcher
  followed links. A link to a directory of the tree, there when it
  started, had the directory watched under the link's name too. When the
  link went, the directory's watch went with it, and nothing written there
  was reported again. Links are now watched as links. The reviewer's
  random tester hit it about one run in three over 81 steps; the replay
  now passes every time.
- **Commands that only look cut a torn end of the store.** `status` and
  `since` wrote the trees they worked out, and an append cuts what a
  killed process left at the end. A command that only looks now leaves a
  torn end as it found it and keeps what it worked out to itself.
- **A file named like pathspec magic stopped every commit.** `:!notes`
  made `git check-ignore` fail. `:(top)secret` was read as `secret`, and
  left out without a word. Such names are now handed to Git as the files
  they are.
- A restore that exited 2 half done no longer does so on this build. It
  finishes, and keeps what the developer changed meanwhile as a state.

`nv git` against Git (2.43 here):

- **A merge took the first common ancestor it found** for its base, where
  Git takes the best one. A true merge was made as if from further back,
  and a merge Git makes clean conflicted. The base is now the common
  ancestor no other common ancestor descends from. Several of those with
  different trees (a criss-cross) are refused (exit 125), not merged from
  one of them.
- **`checkout -b` during a merge** left the unmerged files noted where
  later commands no longer looked, so `add` and `rm` did not settle them.
- **`restore` and `checkout --` of a file left unmerged** wrote over it.
  Git refuses (`error: path '…' is unmerged`), and so does nv.
- **A file of an old time, then said to be `text`, was committed
  converted.** The index's first save went to its log without noting the
  boot it was of. The next command took the whole index for another
  boot's, and read every file again, which Git does not. The boot is now
  noted with the first save. `nv git commit` also keeps the times of the
  files `add` read, where the files are still as they were.
- **A message that is not UTF-8** (`commit -F` of a Latin-1 file) was
  taken in with its bytes replaced. It is now refused (exit 125).
- **`checkout <branch>` with a file unmerged** said a merge was under way
  (exit 128). Git says which file needs merging (exit 1), and so does nv.
  `switch` still says a merge is under way, as Git does.
- Left as they are: the wording of `rm --cached` of an unmerged file
  (Git says it once for each stage), `reset -q` with unmerged files, the
  quoting of unmerged names, and other wording. Also `reset --hard` and
  `switch` of 300 changed files in 20,000, about three times Git's time.

Case 124 holds `nv git` to Git for the above.

The server, found by the reviewer who had its address, and fixed after
the local server had stopped. The first two have a test that runs the
repository's Durable Object on node's SQLite (`server/test/repo.test.ts`),
with a row held to 2 MB and an answer to the Worker to 32 MiB, as a
Durable Object holds them; the third, the bound in lines of a union
merge, has a test of the merge's own (`server/test/merger.test.ts`),
without a Durable Object. None was run against a live server then; the
first was in the twenty-fifth round, against workerd (below there).

- **A commit larger than 2 MB was refused by SQLite**, in SQLite's
  words (`SQLITE_TOOBIG`). A commit is now kept as rows of 1 MiB at most,
  in order, and read back whole.
- **Nine commits of 4 MB broke every sync from before them, and a push
  from behind them landed and was answered 400.** What the repository
  handed the Worker went in one value, and a value is 32 MiB at most.
  It now hands over 16 MiB at a time, and the Worker asks again from
  where an answer stopped. A push is answered with all it missed;
  `since` answers with one such part, as the ref was at its last commit
  (`docs/limitations.md`).
- **A push of four `merge=union` files of 131,000 short lines took 10 s
  to merge**, and the repository's other requests waited. The bounds
  were in bytes, and a merge costs more than its lines. A push is now
  merged on the server only if its paths come to 32,768 lines at most
  (116 ms in node 22 on the 4-core VM, densely changed); more is
  refused as a conflict, for the writer's sync to merge, as a file too
  large is.

Many writers, found by the reviewer who ran them against a server, each
reproduced from the reviewer's script against the stand-in and fixed with a
test that failed first:

- **A commit the server merged was reopened and published again.** The
  writer's `.gitattributes` was changed and not committed. The push's
  catching-up judged whether the landed commit was its own by the rules on
  disk, which no longer said `merge=union`. So it held the file out of a
  copy of the commit. `nv commit` with no message then published the
  commit a second time, with the uncommitted edit in it. The rules are now
  read from the tree of the commit that landed.
- **Two names that differ only in case were committed**, and refused only
  by the server, after the push. `nv commit` now refuses them, naming
  both, for the directories that receive new names.
- **A fork pushing a commit it shares with its parent was refused.** The
  server now skips the commits at the start of a push that are on the ref
  already, and lands the rest. If all of them are there, it answers with
  where the last one is.
- **A 503 to the question that checks where the workspace stands** was
  told as "the ref's own history does not hold" its commit. It is now told
  as a server that did not answer. The push after it, which sent the
  commits again, said "nothing to push"; it now says it pushed them.
- **A refusal offered `nv restore <dir> before-sync` where there was
  nothing to undo:** markers a push's own catching-up left, which keeps no
  state to go back to. The command it named then refused. It is now
  offered only where there is a catching-up to undo, in the push's
  refusal and in `restore`'s.
- **Settling gave a commit a change that changed nothing.** The settled
  file went onto the commit the files were held out of, even where its
  parent already had that version. That commit then listed the path, and
  the server would have taken it for a writer of it. The no-op change is
  no longer recorded.
- **A workspace pointed at its ref under another address** (127.0.0.1 for
  localhost) was told there was nothing to push. `nv pending` went on
  listing its whole history as not pushed, because the push did not keep
  where it found the workspace stood. It does now. `pending` and
  `rebuild` say that the workspace has not yet asked where it stands, not
  that it has no ref.
- On the server, also looked at again against the stand-in: a link whose
  content id is a directory's is refused where the push lands (400), and
  a grant by a key's hash, which only the server's own key can make,
  opens nothing that no key has.
- Looked at and found as they should be: disjoint pushes into one
  directory (all land), settling with commits that each change the file
  (each keeps its own version), a push killed before it was sent or after
  it landed, and `before-sync` after a commit (refused, with the way to
  set the work aside).

## The twenty-fourth round

Four reviewers who had not written the code were given the binary and a
server: the Worker under node (`server/test/node-server.ts`), as the
local workerd server was still not running. One had the server's address
and nothing else, one worked beside Git, one compared `nv git` with real
Git in a twin directory, and one ran many writers. Each finding was
reproduced, and fixed with a test that failed first.

The server:

- **A name that starts with U+FEFF was read as the name without it.**
  A `TextDecoder` drops a leading byte-order mark unless told not to, and
  the server read every name from a commit or a tree with one that was
  not. So `﻿foo` was taken for `foo` itself. It went in beside `foo`
  as a spelling the ref already held, though macOS takes the two for one
  file. Removing it forgot `foo`, so that `FOO` was then taken beside
  `foo`. It was the `.gitattributes` whose rules let a stale writer's
  push be merged as a union, rules Git never reads. And a push that
  changed `foo` was rebased onto, or conflicted with, a change to the
  other file. Every name is now read with one decoder (`nameText` in
  `server/src/commit.ts`), which keeps every character.
  `server/test/names.test.ts` drives the Worker in-process.
- **A directory set whole was held to the ref's spellings one level
  down and no further.** `d/s/R` was taken beside `d/s/r` where `d` had
  been linked, and the same went for every deeper level. Spelling every
  name below a link when it is set would make a link cost what it holds.
  A link's own entries are spelled when it is set. Each directory among
  them is kept as one whose entries are not spelled yet
  (`live_unspelled`). A change below such a directory spells, first, the
  entries of each directory on its way. Links set before this change
  have no such rows (see [limitations](limitations.md)).
- **A linked directory that held another repository's commit could not
  be set at all.** The walk that checks a link has every file it names
  took a gitlink for a directory it had not been handed. Found writing the
  test above.

`nv git` against real Git in a twin directory (case 125, and a refusal
in `tests/git_compat.rs`):

- **A commit message with a NUL byte was committed.** Git refuses it,
  since its own commit object could not say where the message ends. nv
  stored a commit Git would read as a shorter message. It is refused,
  with Git's words, and the staging is left as it was.
- **A file staged under attributes that changed it was shown as
  modified.** `status` read what is on disk against what was staged and
  took the change the attributes made for an edit. A file staged with
  `add` and not touched since is now taken as what was staged.
- **A file added on one side to a directory the other side moved was
  merged under the old name.** Git moves the file with its directory (a
  directory rename) and stops for it. nv put it where it was added, in a
  directory that no longer exists on the other side. Such a merge is now
  refused with "not supported", the repository as it was. A directory
  only removed, not moved, merges as before.
- **A file left with both versions lost its mode.** An executable file
  in conflict was written as 0644. The mode is now kept with the bytes,
  in the note of what the merge left and on disk.
- **A switch did not see a file standing where a directory had to go**
  when the name was not a file of the commit switched to. It wrote
  around it and failed half-way. It is now named, and nothing written.
- **`--stat` of an empty binary file left empty** printed a count of
  lines; Git prints `Bin`.
- **`log --format=` with an empty format, and `tformat:`,** put the
  separators where Git does not.
- **`switch` to a name that is not a branch** printed checkout's message,
  and an ignored file removed by a switch was named as untracked.
- **`blame <file> <rev>`** (the file first) was refused; Git reads it.
- **An alias spelled with capitals** (`alias.Lg`) was not found; Git
  folds the key.
- **`pull` that only fast-forwarded** said the message option was
  ignored, which Git's pull does not say.
- **`--git-dir`, `--work-tree` or `GIT_DIR` naming no Git repository,**
  in a workspace with no Git beside it, were handed to Git, which
  failed with its own words and 128. They are refused with "not
  supported" (exit 125), as anything else `nv git` does not speak.

Left as they are, and listed in [git](git.md#speaking-git):
an alias whose value starts with blanks, and the wording of some
refusals (`rm`, local changes in the way of a switch or merge, a tag
that exists, blame's quoting of names).

Beside Git (a random tester with oracles of its own: every content nv overwrote or recorded can
be had again, a look leaves `.nv` and `.git` as they were, a Git command does what it does in a
twin without `.nv`; about 180 seeds of 250 to 300 steps, a quarter of nv's commands killed at
random). No content was lost and `git fsck` never failed. What it found:

- **A killed `nv commit`, then `git reset --hard HEAD~1`, and the next command moved Git
  forward again** to the commit the developer had taken back, with the files as the reset left
  them, so that the next commit published the reset as a revert. Killed after it had moved to
  Git's commit and before it wrote down that the two agreed there, nv took its own head for a
  move from a server. The note of the commit the publishing made now stays until the two agree,
  and a head that is that commit is Git's: Git moved last, and nv follows.
- **A command killed while it took in a move of Git's, then another move, and the next command
  made a branch `nv-kept-<id>` in Git's repository**, speaking of a server where there was none.
  What nv had came from Git. A commit Git has itself is not given to it again.
- **A snapshot killed between its head and its index left nv believing in a file that was
  gone**: listed by `status`, never seen to go, and every later commit failed on its name. A
  snapshot notes what the index is to say before it moves the head, as a commit does
  (`index-ahead`).
- **An interrupted `nv commit` made its commit.** At a terminal's Ctrl-C it went on and
  committed; given SIGINT alone it ended, and its step committed after it. An interrupted
  `git commit` makes none. The command now hands the signal to its step, which interrupts Git
  and its hooks as a terminal would and takes in whatever Git did; the command ends by the
  signal.
- **An edit made while a restore was cut short was in no state** once the restore was
  finished, though the restore said what was on disk was kept, where the edited file was one
  the restore had nothing to write at. Finishing records it in what is kept, and leaves it on
  disk, a change on top of the state.
- **What Git's hooks print was shown only when the commit was refused.** It is shown always.

The many writers (a random tester: three or four writers and an observer on one ref, a model
of the ref checked at every step, kills at every `NV_DIE_AT` point, bursts of pushes, and a
proxy that answers 503 or drops the answer; about 210 seeds). No lost update, no committed
change dropped, no workspace emptied, every push landed once. What it found:

- **A mark made while a sync's markers were unsettled, restored after the settling, and the
  push went ahead**: the workspace was back on the commit the file had been held out of, the
  markers on disk again, and the ref took the commit without its change to the file. A file a
  restore puts back with a sync's markers, apart from the commit it goes to, is unsettled
  again, and nothing moves until it is settled.
- **A push that landed and was killed while it caught up kept its note of a push not heard
  back from for good**: every push said so, and `restore pushed` was refused, with advice that
  did not help. Sent again and answered as landed, it is heard back from.

What the round left as it is is under ["Not done"](limitations.md).

## The twenty-fifth round

Before new reviewers, two of what the twenty-fourth round had left were taken up again, each
with a test that failed first (in `tests/remote.rs`, against the Worker under node):

- **A push that landed and whose catching up was refused** (an uncommitted removal of a file
  the ref had edited) left the workspace not knowing its commit was on the ref. `nv pending`
  listed it, `restore pushed` went back past it and took its files off the disk, and once the
  path was made what the ref has and committed, the next push was refused for the
  workspace's own file. The push now leaves a note of the last commit it landed
  (`landed-apart`): what it names is not pending, setting the work aside keeps it, and the
  next push catches up first, as the refused one would have, and pushes what is left. A sync
  that catches up removes the note.
- **Settling said what it did not do.** A file whose edit was never committed, holding both
  versions after a sync, was said by `nv pending` to go into the commit the sync held another
  file out of; it stays a change not committed, and that is what is said now. And `nv commit`
  with the held-out file settled to the ref's version said it "was committed apart, as" the
  commit's own id, where nothing was committed: it now says the commit stands as it is, and
  which files stay changes not committed.

Then four reviewers who had not written the code were given the binary, the documentation and
a use case each, and the server's address went to one of them alone. The reviewers had the
Worker on node (`server/test/node-server.ts`), as in the twenty-fourth round; the fixes were then run
against workerd as well (below). What they found, each fixed with a test that failed first:

**Writers at once** (`tests/remote.rs`):

- **A push that landed unheard, and a directory made a file meanwhile.** The push added
  `d/z.txt`; its answer was lost; another writer made `d` a file. The sync that followed said
  the workspace's own `d/z.txt` "is not nv's to remove". What came after the push is now taken
  in as from where the push left the ref (the commit the workspace published), not from where
  the workspace stood before it: its own files are its own.
- **A push found landed by a sync that could not merge.** The resend of an unheard push was
  answered, the catching up could not merge a file another writer had made binary, and every
  way out the tool named was refused: `restore pushed` said the push had not been heard back
  from. The refusal now notes the push as landed (`landed-apart`), so the work can be set
  aside, and the next push catches up first.
- **A workspace pointed again at its ref under another address** (`127.0.0.1` for
  `localhost`) pushed and synced, and `restore pushed` said it had never pushed or synced. A
  sync or a push that finds where the workspace stands on the ref now writes it down, under
  whatever address it was asked by.
- **A file edited after a sync was killed mid-write**, that could not be merged with what the
  ref brought: the sync refused, and so did `commit`, `restore pushed` and `restore
  before-sync`, each because the sync was cut short. A sync that finishes a killed one now
  leaves such a file as it is on disk, a change not committed on top of the ref's, and says
  so with the way on (commit it, or `nv git restore <path>` for the ref's).

**Beside Git** (`tests/colocated.rs`):

- **A merge begun while nv published was concluded by nv's commit.** `git merge` failed on
  the index lock nv held, and left `MERGE_HEAD` all the same; Git's commit, started after,
  read it and made a merge with none of the other branch's changes (3 of 4 tries). The step
  that runs Git's commit looks for a merge or a rebase under the locks, the moment before Git
  starts, and refuses (0 of 20 tries).
- **A commit stopped by SIGTERM or SIGINT while it held Git's index lock** left
  `.git/index.lock` behind, and every Git command that writes the index failed until some nv
  command ran (1 of 40 tries at a few milliseconds). A signal now lets go of the lock first,
  when it is still the one nv wrote.
- **`nv status` was 1.5 times slower than `git status`** on 20,000 files in 200
  directories at the top of the tree and none below them: only the second level of
  directories was walked on several threads. The first is now too: 10.9 ms against Git's
  21.8 ms (`docs/performance.md`).
- **What a pre-commit hook printed was held back** until Git was done: a hook that ran the
  tests showed nothing while they ran, and an interrupted commit showed none of it. What Git
  and its hooks say on their errors is now shown as it comes, as `git commit` shows it.

**The server, sent what the client never would** (`server/test`):

- **A removal was held to nothing.** A stale writer's removal of `D`, where the ref held
  `d/a`, landed as a change to a path nobody had touched, beside another writer's edit of
  `d/a` that macOS takes it to remove; and one push of 200,000 removals of paths that never
  were (2.4 MB) held the repository for 12 s, each removal indexed before anything looked at
  it. On a ref started from nothing, whose every path the server has spelled, a removal is now
  of a path the ref holds, under the spelling it holds it; and a commit's changes are checked
  before any of them is written. The same push is refused in 1.4 s, spent decoding it (on
  node, this machine). A ref started on a parent the server never held, or before the table
  of spellings, is taken as before: the server does not know all its paths.
- **`..` was not held to the fold `.git` is.** `．git` was refused as a name some program
  takes for `.git`, and `．．`, `․․` and `‥`, which Unicode compatibility folding makes `..`,
  were taken, also on the way to a file. Both sides now refuse a name that folds to `.` or
  `..`.

**Against Git, in a twin directory** (`tests/git-compat/cases/126`): a message's whitespace
as Git cleans it, `add d/` with its slash, an add below a tracked file made a directory, a
path above the top of the repository, a name that looks like a pattern, and the width a
`--stat` keeps for a binary change's "Bin X -> Y bytes", each as Git does it or refused as Git
refuses it.

**Against workerd.** Once the fixes were in, the Worker was run under `cf dev` (workerd, on
this 4-core Linux VM) and everything that takes a server's address was run against it: the
client's `tests/remote.rs` (149 tests), `tests/lying_server.rs` (13) and `tests/colocated.rs`
(92), and the server's own `test/e2e.ts` and `test/hostile.ts`, all passing. The reviewers'
reproductions behave there as on node: the stale removal of `D` and the names that fold to
`..` are refused with 400, and the push of 200,000 removals is refused in 2.5 s, during which
a read of the same repository waited 1.5 s (1.4 s on node). A commit of 26,000 files with long
paths (3.6 MB, kept as a row of 1 MiB and three parts: the twenty-third round's fix) was pushed
in 9.4 s and synced into a second workspace in 9.8 s, file for file the same. Nothing was
deployed.

Measured there against the server as it was at c877c8e, a push had become slower: 14% with 64
writers at once, 2–3% with 1 or 16. A push of one file ran 27 SQL statements where one had run
15, most of them asking for each directory of each change about links that a ref without any
does not have. They are asked once per push now, and a content or a commit is written without
being looked for first: 19 statements, and 100 pushes a second with 64 writers where it was 94
(116 at c877c8e). What is left is the checks added since, each found missing by a reviewer
(`docs/server.md`). A second set of runs, with `hex` built from a table, put the gap at 0%, 6%
and 8% with 1, 16 and 64 writers (91 pushes a second against 99).

## The twenty-sixth round

Four reviewers who had not written the code were given the binary, the documentation and a
use case each, and a server on workerd (`cf dev`, a 4-core Linux VM): the first round since
the twenty-second to have it. One had the server's address and nothing else; the others wrote
random testers with an oracle of their own. What they found, each reproduced and fixed with a
test that failed first, or written down where it is not fixed.

The server:

- **A commit that set a directory whole and something below it was taken.** It set `vend/A`
  and `vend/zz` and set `vend` whole, in either order. The server's tree had `vend` alone, a
  client's had the files on top of it, and no removal the client then made of what it saw was
  taken. Both decoders (`server/src/commit.ts`, `src/commit.rs`) refuse any change below a
  directory the commit sets whole, a removal included.
- **A ref started on a commit another ref holds** got none of the spelling or removal checks a
  ref with a history gets: `X` beside `x`, and 200,000 removals of paths that never existed
  landed and held the repository for 15.5 s. Written down (`docs/limitations.md`): what such a
  ref holds is spelled from its first push on, as for a ref started on a parent the server never
  held, since the server would have to walk the parent's tree whole to learn it. It is the
  writer's own ref, not one another writer is on.
- What held: a link set earlier in the same push and a twin below it, in seven spellings; races
  of 8 to 12 rounds between links and twins, and between identical pushes that are rebased;
  stale pushes against a directory set whole, both ways; ids of the wrong kind or from another
  repository.

Many writers (153 seeds in four modes, about 77,000 nv invocations, 2,101 pushes that landed,
867 commands killed, 83 links):

- **An uncommitted link broke the sync that put it back.** When a sync put the workspace's
  changes back on top, the link was handed to the write of one file; its own files were in the
  way, the sync was cut short, and every command named a sync that refused again. A directory
  set whole that the workspace already holds is now on disk as it is, and nothing is written.
- **`nv rebuild` while a sync's file was unsettled forgot what the commit was held out of**,
  and the push then landed it without the writer's change, the settled file left over as an
  uncommitted change. A rebuild is refused until the settling is committed, and the sync's
  advice says so.
- What held: every token in a landed commit on the ref unless removed on purpose by a writer
  that saw it; no token of uncommitted work and no marker on the ref; no message twice; no
  landed removal undone; "now at X" always the ref.

Beside Git (about 200 seeds, 45,000 steps, kills in 15–25% of nv commands):

- **A killed follow of a Git commit undid the developer's reset.** `nv snapshot` was killed
  after it had taken in a commit Git made and before it wrote down where the two agreed; the
  developer then ran `git reset HEAD~1`, and the next command took the commit for one of nv's
  and moved Git's branch forward to it again. With `--hard`, the next `nv commit` published the
  undoing of the developer's commit. The commit being followed is now noted first
  (`git-following`), and the next command takes it for Git's move.
- **A killed restore finished after `git reset --hard HEAD~1` left nv believing in a file the
  reset removed**, and every `nv commit` failed on its name. The restore went on from the files
  as they were when it began. Its note now says where the workspace stood; beside Git, a
  restore finished after Git moved at all is given up, as one after a forward move already was.
- Not made smaller: `nv status` during a cut restore once listed changes that were not there
  (`docs/limitations.md`).
- What held: no commit of either side unreachable, every recorded content recoverable, `git
  fsck` clean, looks that changed nothing of Git's, a `git add` made during `nv commit` kept,
  `nv commit` refused while Git was stopped mid-operation; `--recorded` never missed a write
  after Git's moves in 200 rounds of up to 2,000 files. On 17,000 files on ext4 (medians of 25,
  a noisy 4-core VM), `nv commit --recorded` took 127 ms against Git's 63 for `commit -qam`,
  `status` 36 ms against 48, and taking in a raw Git commit 18 ms.

`nv git` against real Git in a twin directory (397 seeds, about 101,500 operations, 57,194 Git
commands on both sides; case 127):

- **A file taken out of the index and added again was staged as it is on disk**: a CRLF file
  under `text=auto`, after `rm --cached` and `add -A`, was committed as another blob, where Git
  had nothing to commit. Read where only the index knows it, a file is now stored by its rules.
- **A file staged under `text` and then left out by `.gitignore`** was read again without its
  rules, listed `AM`, and committed with its CRLF. The same fix.
- **`switch` wrote files by an edit of `.gitattributes` not committed.** Git's checkout reads
  the attributes of the index it leaves first and the disk's only where the index has none; a
  move of the workspace now does too (`Eols::of_checkout`). A switch of 2,000 files of 5,000
  with 26 attributes files took 64.3 ms before and 64.4 ms after (medians of 15, tmpfs).
- **A tracked file made a directory, its removal not staged,** was switched over where Git
  refuses: Git takes it for changed when the directory is empty or holds only ignored files.
- **A directory removed with its `.gitattributes`** took its `binary` with it, and `diff` showed
  lines: the attributes are read from the index where the disk has none.
- Written down rather than copied (`docs/git.md`): a file whose size changed is modified to Git
  without being read, and its `restore` writes again a file whose times changed; a merge refused
  for local changes can remove an untracked file in Git, and leaves everything in nv; Git's `diff
  --cached` prints disk bytes under a staged blob's id once the attributes changed.
- What held: 1,474 refusals (exit 125), none of which changed the repository; no time-out.

## The twenty-seventh round

Four reviewers who had not written the code were given the binary, the documentation and a use
case each, and a server on workerd (`cf dev`, a 4-core Linux VM). One had the server's address
and nothing else; one wrote a random tester of many writers; one ran `nv git` against real Git
in a twin directory; one used nv for a task of its own and said where it got in the way. What
they found, each reproduced and fixed with a test that failed first, or written down where it
is not fixed.

The server:

- **A tree's id was answered as a content.** `GET objects/<id>` and `fetch/contents` gave a
  directory's object to whoever named it, as if it were a file's. Both now answer a tree's id as
  a content they do not have (`server/test/hostile.ts`).
- Written down (`docs/limitations.md`): a push holds its repository about 0.17 ms for each path
  it changes, so a push of 100,000 new paths held reads for 15 s on `cf dev`.

Many writers (seeds 2 to 28, 500 steps each, 20 or more writers, 56,764 commands, 806 killed,
6,067 pushes that landed, 5,543 commands under a proxy that refused, cut or delayed):

- **A cut request for a linked directory's trees left the store stuck.** The commits that named
  the directories were kept before the directories came, and nothing asked for them again:
  every sync and push of every workspace on that store was refused over a tree "not in the
  store", said to be a path too long. The directories are now fetched and checked before the
  first commit that names them is kept, a commit kept without them by an older build has them
  asked for again, and only a path too long is said to be one
  (`a_sync_whose_trees_did_not_come_asks_for_them_again`).
- **A killed `nv link` or `nv links --update` left half a directory and no note**, and the
  advised commit published the half as ordinary files, the link not written down. What a link
  changes is now noted, under the snapshot it makes, before the first file is written; nothing
  is recorded until it is finished, and the next `nv link`, `nv unlink` or `nv links update`
  finishes it, leaving a file changed since as it is
  (`a_link_killed_while_it_writes_is_not_committed_half_written`).
- **A link made in a workspace of one directory wrote `nv.links` from the copy on its disk**,
  outside its view and as old as the view, and the links of the rest of the tree left the ref.
  Links are read from the workspace's commit, and nothing a change makes outside the view is
  written to the disk (`a_link_made_in_a_view_keeps_the_links_it_cannot_see`).
- **A push of commits an earlier push had landed was told "pushed", and "now at" where that
  push left the ref.** A fork of a workspace with a commit not pushed, and a push after one not
  heard back from, both sent commits the server had already landed and got the answer that push
  got. The client knows the answer for one given again when what came since goes past where the
  commits landed: it says the commits were already on the ref, and the tip is the ref's
  (`a_fork_pushing_what_its_parent_landed_says_it_was_there_already`,
  `a_push_after_one_unheard_says_what_it_found_and_what_it_pushed`). The workspace's own commit
  that had landed is no longer named among the commits of others the new one was put on.
- **A killed `nv fork` of a workspace with its store inside kept copying**: the copy of that
  layout was not told when the command died, and filled the fork to its end. It is now, as the
  other copy was; and forking again onto a fork cut short says the directory is not a workspace
  (`a_fork_killed_while_it_copies_stops_copying`).
- A fork of a watched workspace is not watched, as the seventeenth round decided, and a command
  given `--recorded` there took only what was reported. `nv fork` now says so, and how to start
  one.
- What held: no landed token lost; nothing uncommitted and no marker on the ref; no message
  twice; no landed removal undone; a refused push never moved the ref; bursts of 16 to 22
  writers pushing at once to disjoint paths all landed with one request each.

`nv git` against real Git in a twin directory (case 128):

- A merge run in a directory the merged branch makes a file removed the directory the command
  stood in; it is refused, as Git refuses it.
- The conflict list in a merge's message, a name with a newline in it, `$EMAIL` and the
  password database's name as Git's identity, `merge --abort` over a directory made a file (in
  both directions), the long status of a merge settled back to HEAD, seven messages, `@` and
  `HEAD` as names: each made Git's.
- Written down: a name with a backslash at its start or end, or two together, is refused
  (`docs/limitations.md`); a merge of a file is Git's `ort` in more than its diff
  (`docs/git.md`).

Using it for a task of its own:

- `nv publish` with work not committed and nothing to push said it was done; it now says what
  is not committed and how to commit it.
- A settling that made a commit one with the next said only that it completed the next; it now
  names both.
- A push from a view named nv's id for the tip without saying why; `nv git status` in a view did
  not say files were written outside it.
- A sync refused over a file the ref removed or moved said "make those paths what the ref has",
  which drops the edit; it now says the ref removed the path, where the content went, and that
  taking the ref's side drops the edit (`a_sync_refused_over_a_file_the_ref_moved_says_where_it_went`).

The round also found two things in the suite itself: `merge --abort` took a path the merge
staged as removed, under a directory made a file, for an edit (case 30, fixed), and the test of
the watcher's lock failed when a process another test forked held the asking lock for a moment
(now tried again for a while).

macOS CI then found what the round's Linux runs could not. Git 2.56 refuses `HEAD` as a tag's
name (Git 2.43 makes the tag) and says where the rules of a branch's name are; nv now does both,
and case 129, which needs Git 2.56, holds it to them, while case 128 keeps what both Gits say.
Four tests of commands killed by `NV_DIE_AT` took the shell's 137 for the only sign of a kill,
where macOS's `sh` runs a last command in its own place and is killed with it; one used
`timeout`, which macOS lacks; one read `wc`'s count, which macOS pads. And the test of a fork
killed while it copies took a copy cut half way for the only outcome: on macOS the copy is one
`clonefile` call, made whole or not at all, and what a kill leaves is a copy nv did not finish,
whose index is a copy's. Cases 123 to 125 set a file's time with GNU `touch -d` and edited with
GNU `sed -i`, which macOS refuses: there they did not make the files they meant to, and case 124
then depended on whether Git took a file of this second for one to read again. They now use
`touch -t` and `sed -i.bak`, as the older cases do.

## The twenty-eighth round

The reviewer who had the server's address and nothing else, against `cf dev` on a 4-core Linux
VM, and a review of mizchi/newvcs#49. What they found, each reproduced and fixed with a test that
failed first, or written down where it is not fixed.

The server:

- **A union merge counted every commit of a push for each path, changed or not.** A path of
  400 lines changed in one of 90 commits came to 36,090 lines, over the bound of 32,768, and a
  push the server merges in a moment was refused for its writer to sync. Only the commits that
  change a path count now, in lines and in bytes, as `docs/server.md` says
  (`server/test/merger.test.ts`).
- **A key that may only read held a repository for 10 to 25 s with one request.** A
  `fetch/objects` or a `locate` naming 400,000 ids (26 MB) was a lookup for each while every
  other request of the repository, and on `cf dev` of every other, waited: 14.5 s and 9 s on
  the VM. A request that reads names 4,096 ids at most now, refused (413) before its body is
  read through; 4,096 take 0.5 s there. The client asks in parts of 4,096
  (`a read names at most 4,096 ids, and more is refused before the repository is asked` in
  `server/test/worker.test.ts`; `a_sync_of_more_files_than_one_request_names_brings_them_all`).
- **A fetch unpacked every content it named and held the whole answer.** Sixteen contents of
  16 MiB each, pushed one at a time as zstd frames of 550 bytes, cost `workerd` 977 MB while
  the asker read nothing; a deployed Worker has 128 MB. The answer is now made as it is read,
  a span of a pack at a time and a content unpacked in its turn: 32 MB
  (`a fetch hands contents over as they are read, not all of them at once`).
- **The answer to a push from far behind was held whole.** A push from behind forty commits of
  4 MiB had the Worker keep all of them before it answered, after the push had landed. Where
  the commits it missed are more than one answer from the repository holds, the answer is now
  made a page at a time as it is read, in JSON without contents, which the client fetches after
  (`the answer to a push from far behind carries every commit, and is not held whole`). Cutting
  it short at the first page, as `since` is, was not taken: the client checks that what landed
  stands on what it last saw, which takes every commit between.
- Written down (`docs/limitations.md`): a push of one path below a directory set whole spells
  every entry of each directory on its way while reads wait (300,000 entries: 7.4 s on the VM
  that day, 13 s in the reviewer's run), again for each name the same directory object is set
  under; and one `adopt/trees` of 100,000 trees held reads for 12.2 s (20 s in the reviewer's
  run). Both were tried in parts, other requests going between. On `cf dev` the parts made the
  push take 16 to 19 s and the adoption 49 s, and reads still waited 4 to 8 s, longer than any
  part took, for a reason not found; neither was kept. The directories
  below those a `fetch/trees` names are now asked of the repository 4,096 at a time, which
  writes nothing (`the directories below those a read names are asked of the repository in
  parts`).

A reviewer ran `nv git` against real Git in a twin directory with the configuration Git reads,
and a review of the pull request (CodeRabbit) read the code. What they found, each with a case or
a test that failed first, or written down where it is not fixed.

Configuration that changes what Git commits, or whether it commits (case 130):

- `nv git` in a workspace with no Git beside it read none of it: `author.*` and `committer.*`
  over `user.*`, `GIT_CONFIG_PARAMETERS` (`git -c`), `core.fileMode=false`, `merge.ff`,
  `core.autocrlf` and `core.eol`, `commit.cleanup`, `pull.ff`, and `pull.rebase` or
  `branch.<name>.rebase`, under which `pull` merged where Git would rebase. Each is now read as
  Git reads it, or the command is refused with exit 125 before anything changes: signing
  (`commit.gpgSign`, `tag.gpgSign`, `merge.verifySignatures`), `i18n.commitEncoding`,
  `core.symlinks=false`, `merge.log`, a `merge.conflictStyle` other than `merge` in a merge that
  makes a commit, `commit.cleanup=verbatim`, a `rebase` other than false without `--no-rebase`
  (`configuration_nv_does_not_speak_is_refused_with_nothing_changed`). `docs/limitations.md`
  and `docs/git.md` now say the same of it.
- The tests read the user's Git configuration, and with `commit.gpgSign` set there one failed:
  `tests/common` now gives each command `GIT_CONFIG_GLOBAL=/dev/null` unless it sets its own.

The review of the pull request:

- A settling commit given a message from a file with a NUL in it, or only blank lines, was made
  with it; Git refuses both, and so does nv now, after it has found there is something to commit,
  as Git does (`a_settling_commit_refuses_the_messages_git_refuses`).
- What `git add` read a file as was believed after a reboot, when a time the file system gives
  may be the same for another write; it is now kept with the boot it was read in
  (`what_add_read_a_file_as_is_not_believed_in_another_boot`).
- `log` and `show` took names after `--` that look like options for options; `show` checked its
  format only for what it showed; `add` under an ignored directory named the paths from where it
  was run, and once for each file; `add d d/` took `d/` for both; `add -A` where the last tracked
  file became a directory refused; `--work-tree` before `--git-dir` was not read (case 131).
- A test in `tests/remote.rs` assumed a file system that tells `README` from `readme`, and
  three of its lines new in this pull request used GNU `sed -i`. More than a hundred older ones
  still do: the file runs only against a server, on Linux.

Also from the twin directory (case 131):

- A path written with a slash at its end is a directory's to `log`, `show` and `diff`, as to
  Git: a file of that name in a commit is not under it. They had refused it where the name was a
  file on disk, and taken a file's history for it where it was a directory.
- A file the attributes say is not diffed is scored for renames as Git scores bytes, carriage
  returns and all: a rename Git does not see was made of it in `status`, `diff` and a commit's
  summary.
- What is said on the errors: every path `checkout` and `restore` did not match, the file of
  `commit -F` named from the top, a bad start point of `switch -c` and `checkout -b` before the
  name, and Git's hint when a merge is refused over unmerged files.
- Beside Git, a stopped `git am` was called a rebase in nv's refusal to publish; it is now
  called an am session.
- Written down (`docs/limitations.md`): a directory named `.gitattributes` or `.gitmodules` is
  refused by `add`, as Git's `fsck --strict` refuses the tree Git would make; a merge does not
  write over an ignored file to make way (already there).

The writers' and beside-Git reviewers (random testers with an oracle of their own, and real Git in
a twin directory):

- A publish whose push never reached the server, followed by a checkpoint, left a commit under
  the runner's provisional message: `nv publish` named `nv push`, which refused the provisional
  commit and named `nv rebuild`, which named `nv sync` or `nv push`, and nothing ever sent the push
  again. Publish and push now send the push not heard back from by itself, as it was sent, before
  they make or refuse anything else
  (`a_push_that_never_reached_the_server_is_sent_again_past_a_later_checkpoint`).
- A commit not pushed in two workspaces (a fork, or a copy), settled and pushed by one of them,
  came back from the other's settling with its own version of the file equal to what the ref had:
  an empty commit, pushed a second time under the same message. A commit before the one a
  settling completes that holds nothing after it goes, as Git's rebase drops it
  (`a_commit_its_settling_leaves_empty_is_dropped_not_pushed_again`).
- Beside Git, a file the rules leave out that Git tracks (`git add -f`), removed and written
  again between two snapshots, was in no state: the walk took it for an ignored file nv did not
  know (`a_tracked_file_the_rules_leave_out_written_again_is_in_the_state`).
- Beside Git, a new file a snapshot recorded and the rules left out before a commit took it was
  said by `nv status` to wait for `nv commit`, which said there was nothing to commit. Where the
  rules may have changed (rules outside the tree, a `.gitignore` among what was found, or a
  restore that moved the state), each path added since the last commit is held to the rules once,
  and one Git's index does not have leaves the state, the file left where it is
  (`a_new_file_the_rules_leave_out_before_it_is_committed_is_not_waiting_to_be`). Held to the
  rules on every snapshot it cost `snapshot --recorded` 230 ms with 3,000 paths added since the
  last commit (2.5 ms before); gated so, the numbers are as before.
- From the review of the pull request: an `index-ahead` note written over by a second killed
  snapshot keeps the first one's entries; a file changed after the look began is noted in doubt;
  a file left with both versions behind a link is not read through it. A directory made a file
  listed the removals of its files twice, once beside it and once more when the directory was
  opened, and an arrival finished after a kill made a commit with the path twice in it, which
  nothing decodes; each change is listed once (`manifest::expand`). And a file the writer edited
  after that kill, standing on top of what arrived, kept the arrival from writing the path above
  or below it (the file `d` where `d/z.txt` was, or `d/x.txt` where the file `d` was): that path
  stands as it is too, a difference not committed
  (`a_directory_made_a_file_arriving_after_a_kill_and_an_edit_lists_each_removal_once`,
  `a_file_made_a_directory_arriving_after_a_kill_and_an_edit_keeps_the_edit`). Beside Git, a
  hook's own commit under nv's subject, made on a second index before the hook refused Git's, was
  taken for the commit Git made and then failed after; that one must change one of the paths nv
  gave Git (`a_hook_s_own_commit_under_nv_s_subject_is_not_nv_s`). The tests' `sed -i` (GNU only)
  is Perl's `-i`, which macOS has too. `nv git commit -a` with a message Git refuses (a NUL in
  it) put the staging back but kept what that staging had noted of the files it read; that note
  goes back with it (`a_commit_all_refused_for_its_message_leaves_what_add_read_as_it_was`). A
  directory set whole by a link was looked in only where it stood, so a library with `Case` and
  `case` in one directory was linked and committed, and every push of it refused; its names are
  held to a commit's before any of its files is written, once per tree (the note a checkout
  keeps beside the tree), and again at commit
  (`a_link_to_a_directory_with_names_that_fold_together_is_refused`). A sync that found a push
  not heard back from on the ref, put there on top of someone else's commit, and was then
  refused for a name the ref spells otherwise, left the push "not heard back from", so the
  `restore pushed` its refusal named was refused; and where the push was a merge sent with
  `--flatten` and the refusal was for a file that does not merge, the note of what landed named
  the commit as sent, which no line of the workspace's has, so `nv pending` still listed the
  merge. Both refusals note the push as landed, by the workspace's own commit
  (`a_push_found_landed_by_a_sync_refused_for_a_spelling_can_be_set_aside`,
  `a_flattened_push_found_landed_by_a_refused_sync_is_not_pending`). Three tests that could pass
  without what they test: a kill that did not happen, a file not checked, a directory left by an
  earlier run.
- From the second part of that review: a command that only looks, following commits Git made on a
  store with a torn end, wrote the store's checkpoints over what it had withheld, and the next
  command could not read the store; nothing is checkpointed while appends are withheld
  (`following_git_while_only_looking_at_a_torn_store_leaves_it_readable`). The note of what
  landed outlived `nv remote` to another ref, so a commit never pushed there was taken as pushed
  (`what_landed_on_one_ref_is_not_taken_as_pushed_to_another`). A restore that put both versions
  of a file back, killed as it ended, left nothing to hold the next push
  (`a_restore_killed_as_it_ends_holds_the_push_for_both_versions`); one killed after keeping an
  edit saved while it wrote named the state from before the edit as what it kept
  (`a_restore_killed_after_keeping_an_edit_made_while_it_wrote_names_what_it_kept`); a note from
  an older build with a file's bytes and no mode made the file plain where it had been executable
  (`a_note_of_bytes_without_a_mode_keeps_the_mode_the_file_had`). A file the ref removed and the
  writer edited, while a sync was cut short, was named with no way on, and then with
  `nv git restore`, which leaves the file; such files are named apart, with removing the file
  as the way to take the ref's
  (`a_file_the_ref_removed_and_edited_while_a_sync_was_cut_short_is_told_how_to_go`). A push sent
  with `--flatten` and asked again after it landed unheard, rebased by the server, was not caught
  up with before the next push (`a_flattened_push_that_landed_unheard_is_caught_up_with_before_the_next`).
  Beside Git, a signal that came after the committing step began handing signals to Git and
  before Git started was handed to nothing, and Git made the commit
  (`a_signal_before_the_step_starts_git_stops_the_commit`). A hook's own commit under nv's
  subject that changed one of nv's paths, made before the hook refused Git's, was still taken for
  nv's; a commit Git made and then failed after is one it died after (exit 128), never one a hook
  refused (exit 1) (`a_hook_s_own_commit_of_nv_s_path_under_nv_s_subject_is_not_nv_s`). A second
  snapshot killed after noting what the index is to say, and before the head moved, left a note
  for a head that never was, and the first's new file was forgotten; the note says which head it
  carried lines of, and those lines stand while the head is still that one
  (`a_second_snapshot_killed_before_the_head_moved_forgets_no_file`). The paths a restore checks
  against what it changes are looked up in a set, not a list.
- From the third part of that review: a hook's own commit of nv's path under nv's subject, after
  which the hook let Git go on, made Git fail (HEAD moved under it, exit 128, as for an index it
  could not write) and was taken for nv's; a commit Git made and then failed after is one that
  has, at each of nv's paths, what the file there is, and changed no path nv did not give it
  (`a_hook_s_own_commit_that_made_git_fail_is_not_nv_s`,
  `a_hook_s_own_commit_of_nv_s_bytes_and_more_that_made_git_fail_is_not_nv_s`). A hook's commit
  of nothing but nv's paths as the files are is still taken for nv's: it is the commit nv meant.
  Where Git's own commit failed after a hook added a path of its own to it, the commit is not
  taken for nv's, and the next command follows it as a move of Git's. A second snapshot of the file the first
  had added, killed before the head moved, left the head before with no note of that file, and
  its removal was published as the file; a note carries every line of the one before
  (`a_second_snapshot_of_the_same_file_killed_before_the_head_moved_forgets_nothing`). The note of
  what landed, made by a push sent again with `--flatten`, named the commit as sent, and `nv
  pending` listed the landed merge when the catching up stopped; the note of a push not heard
  back from names the workspace's own last commit too
  (`a_flattened_push_found_landed_by_a_push_sent_again_is_not_pending`). `nv remote` killed after
  the workspace followed the new ref and before the note of what landed on the old one went left
  that note to hide the commit on the new one; the note names the ref it is of
  (`what_landed_on_one_ref_is_not_taken_as_pushed_to_another_after_a_kill`). Two tests of pushes
  killed unheard now check the note of the push is there.
- Not reproduced on this build: `nv commit` printing the id of a developer's commit made at the
  same moment (900 tries, none), and Git's index lock left by a killed `nv commit` (12 kills,
  none). A `merge=union` path that both sides left a line of untouched in can have it twice:
  that is Git's union rule, and Git does it too.
- `a_command_killed_at_any_moment_leaves_a_workspace_that_works` failed now and then (5 of 25
  runs of its loop alone, 8 at once, on a 4-core Linux VM): a snapshot killed after its head and
  before its index left the note of what the index is to say, the next snapshot found nothing
  new, kept the note, and left in doubt the entries it read in the same instant they were
  written, so they stood only in the note. The commit moved the head off the snapshot the note
  is for, and the index was the one from before the killed snapshot: `status` called the files
  changed. A snapshot that finds nothing new now saves the index with the note and lets the note
  go (`a_commit_after_a_killed_snapshot_and_nothing_new_leaves_nothing_changed`); 0 of 40 runs
  failed after.

## The twenty-ninth round

What reviewers found, each reproduced and fixed with a test that failed first, or written down
where it is not fixed.

Beside Git (a random tester with Git's hooks in it, kills of `nv commit` and of everything it
started; `tests/colocated.rs`):

- **A developer's commit landing as nv's step started was taken for nv's.** A plain `git
  commit` lets go of Git's index before its pre-commit hook runs; landing in that moment, it
  was the first commit in HEAD's log after nv's mark, so nv printed its id and brought Git's
  index up to it, behind HEAD for nv's file (`MM f`), for the developer's next commit to
  revert. Git's commit now runs without `-q`, and the summary it prints last (`[branch id]
  subject`) names the commit it made (0 of 45 tries after;
  `a_developer_s_commit_landing_as_nv_s_starts_is_not_taken_for_nv_s`).
- **A commit a post-commit hook made was staged for removal.** With something of the user's
  staged (`--only`), Git's index was brought up to nv's commit, so the file the hook added and
  committed after it stood as removed, for the next `git commit` to remove. The index Git wrote
  after its commit, with what hooks staged and committed after it, now takes the place of Git's
  in a `--only` commit as in the others, and what a pre-commit hook added to the commit is
  brought into it
  (`a_post_commit_hook_s_commit_stays_in_git_s_index_beside_the_user_s_staging`).
- **A post-commit hook that amended the commit** left Git's index at nv's commit, with the
  pre-commit hook's line staged that Git alone leaves unstaged. Same fix
  (`a_post_commit_amend_leaves_git_s_index_as_git_leaves_it`, against Git alone in a twin).
- **A pre-commit hook that committed nv's change itself** left Git's index behind HEAD and nv
  saying there was nothing to commit. A refused commit is nv's when the one commit since nv's
  mark holds nothing but nv's paths, as the files are; nv says so and brings the index up to it
  (`a_pre_commit_hook_s_commit_of_nv_s_change_is_nv_s`).
- **A hook's own commit was taken for nv's after a kill, and a restore then undid it.** With
  `nv commit` killed, Git died of SIGPIPE writing why it failed, and the step, hearing no
  failure, took the hook's commit (another message, other paths) for its Git's; a restore to a
  state from before then published the removal of the hook's file. The step now ignores
  SIGPIPE and hears Git's output itself; where Git was stopped and said nothing, nv's commit is
  the first since the mark under nv's message, or of nothing but nv's paths as the files are,
  in the step and in the command that finishes a killed one
  (`a_hook_s_own_commit_when_nv_commit_was_killed_is_not_nv_s`).
- **The same, interrupted (Ctrl-C) or killed with the user's staging**, dropped the user's
  `git add` and `git rm` (`A new` became `?? new`). Same fix
  (`a_hook_s_own_commit_when_nv_commit_was_interrupted_leaves_the_user_s_staging`).
- **What a post-commit hook staged and committed was lost when everything was killed.** The
  hook's `git add` went to nv's index, which the next command dropped, leaving the hook's file
  staged for removal. The note of the commit names that index now, and the next command puts
  it in Git's place when Git wrote it (`a_killed_commit_leaves_what_a_post_commit_hook_staged`).
- Written down, not fixed (`docs/limitations.md`): `nv commit` killed with everything it
  started after Git moved the branch and before nv's index took Git's place leaves Git's index
  behind and `.git/index.lock` in place, and removing the lock by hand, as Git says, lets the
  next `git commit` take nv's change back out; SIGKILL of `nv commit` alone while it prepares
  leaves the lock too. The lock now says to run `nv reconcile .`, which repairs both. A
  pre-commit hook's commit of nothing but nv's paths, under its own message, stays nv's
  commit after a kill, as the twenty-eighth round has it.
- Measured on 17,000 files (`docs/performance.md`): `nv commit --recorded` and `--tracked`
  beside Git did not move.

A reviewer ran `nv git` against real Git 2.43 in a twin directory again, now with Git's
configuration as a user's own files, the environment and `git -c` give it, and kept a
reproduction of each difference. What they found, each with a case or a test that failed first,
or written down where it is not fixed.

How the configuration is read (case 132):

- nv read Git's configuration files with a reader of its own that took what Git refuses and
  missed what Git takes: a key on the line of its section (`[user] name = x`), a byte order
  mark, a section and subsection parted by a tab, an escape in a subsection, the old
  `[section.Sub]` form, blanks and bytes in a value as Git keeps them, a line continued with a
  backslash. A file Git dies of (an unterminated quote, a bad escape, `na_me`, blanks inside the
  brackets, a value missing where Git reads text, an empty `core.commentChar`, a file
  that includes itself, an include with no path) was read past, and the command committed. The
  configuration is now read by a parser that follows Git's (`src/gitconfig.rs`), and what Git
  dies of makes `nv git` die with Git's message and exit 128 before the command does anything;
  so do a bad `GIT_CONFIG_COUNT`, `GIT_CONFIG_PARAMETERS` Git cannot read, a key with no section
  and a relative include from the command line. `git config <key>` of a key set without a value
  prints an empty line, as Git does, not `true`.
- A merge driver set without a value (`[merge "mf"] driver`) was taken as none and the file
  merged by its lines; Git dies of it when it first merges a content, with nothing written
  (case 133).

Who commits (cases 132 and 133):

- `author.name` or `committer.name` in the configuration is an identity Git counts as given, and
  then it makes up no name from the system for the other side: Git refused an empty committer
  name where nv committed as `root`, and committed with an empty address where nv refused. The
  identity is now worked out as Git's `fmt_ident` works it out, the author asked of before the
  committer, with Git's hint, `user.useConfigOnly` and its messages; `tag -a` the same.
- A name or address in the environment, or a message, that is not UTF-8 was taken as unset;
  Git takes it as Latin-1, makes it UTF-8 and warns, and so does nv now.

What the environment says (`environment_nv_does_not_speak_is_refused_with_nothing_changed`):

- `GIT_INDEX_FILE` was passed over: `git add` staged in the workspace's own index and `commit`
  committed it where a script had named another. A command that reads or writes the index is
  now refused (125) while it is set.
- `GIT_LITERAL_PATHSPECS`, `GIT_NOGLOB_PATHSPECS` and `GIT_ICASE_PATHSPECS` were passed over,
  and `add '*.c'` staged by the pattern where Git looked for a file of that name. They are
  refused where they would change what a path means, as the options of those names are.
- `GIT_CEILING_DIRECTORIES` was passed over, and a command run below a ceiling found the
  workspace above it; it is now read as Git reads it (case 133).

What the configuration says of a merge, a tag and the files (case 133,
`configuration_nv_does_not_speak_is_refused_with_nothing_changed`):

- `merge.suppressDest` was not read, and a merge's message named `into <branch>` where Git
  leaves it out, or left it out for `main` where the list did not have it.
- The message a stopped merge leaves had its notes behind `#` whatever `core.commentChar` said,
  and no scissors line under `commit.cleanup=scissors`; `tag -a -m` stripped lines beginning
  with `#` where Git strips those beginning with the comment character. Both follow it now.
- A file left with both sides in it was written with LF where its attributes or
  `core.autocrlf` give it CRLF, as every other checkout of it is.
- `tag.forceSignAnnotated` made Git sign a tag made with `-m` and nv made it unsigned; it is
  refused (125). `core.ignoreCase=true` on a file system that tells case apart had Git take
  `a.txt` for the tracked `A.txt` where nv staged a second file; it is refused for the commands
  that look at the files. Where the file system folds case, nv folds too, as before.

What the configuration says of what is printed (case 133,
`configuration_nv_does_not_speak_is_refused_with_nothing_changed`):

- Configuration that changes Git's output was passed over (the twenty-eighth round had found
  part of it). `core.quotePath`, `diff.noprefix`, `status.short`, `status.branch`,
  `status.showUntrackedFiles=no` and `advice.statusHints` are now read; the rest refuses the
  commands it bears on with 125 where it is set to what changes the output: `diff.renames`,
  `status.renames`, `merge.renames`, `diff.mnemonicPrefix`, `core.abbrev`, `log.abbrevCommit`,
  `format.pretty`, `log.decorate`, `log.date`, `log.showRoot`, `diff.statGraphWidth`,
  `color.ui`, `color.diff` and `color.status` set to `always`, other values of
  `status.showUntrackedFiles`, `diff.external`, and the variables `GIT_DIFF_OPTS` and
  `GIT_EXTERNAL_DIFF`.
- `--no-pager` and `-P` were refused; nv pages nothing, so they are taken, and handed on to a
  Git beside the workspace (case 133). `docs/git.md` listed `diff HEAD` and `diff <path>` among
  what is not spoken, which both run.

Not changed:

- `log -n=2`: Git 2.43 reads the count with `atoi` and prints nothing; nv reads it as newer Git
  does, and says `'=2': not an integer` (mizchi/newvcs#16).
- Git warns of a `.gitattributes` line whose name is no attribute's name (`f(): is not a valid
  attribute name`) each time it reads the file; nv says nothing. It is on the errors only, and
  written down in `docs/limitations.md`.
- `nv git diff --cached` appends Git's ids of what it hashed to `git.map`. That is a cache a
  command that only looks may write, as `docs/limitations.md` says, not a state.
- Case 132 as first written held nv to Git 2.43 where 2.56 reads the configuration otherwise,
  and failed on the macOS CI's Git 2.56.1: a tab inside a value, a `core.commentChar` of two
  characters, and an older-form parameter whose key has blanks. nv now reads these as 2.56
  does, from Git 2.55's source and the CI's output, as `docs/git.md` says; those lines are in
  case 134, which needs Git 2.56, and `core.commentString` and longer comment strings in a
  tag's and a stopped merge's message with them.
- Speed, recorded only: on the reviewer's history of 400 commits (a file of 3,000 lines, 50 small
  files, a new file every seventh commit), `log --name-status` took 124 ms where Git took 41,
  `log --name-only` 121 against 41, `log --stat` 364 against 252, and `log --oneline` 8.9 against
  14.8 (best of seven, 4-core Linux VM, ext4).

The writers (a random tester with an oracle of its own, against a server):

- **A full disk tore the index's log, and the next command read past the tear.** A commit whose
  append to `.nv/index.log` failed part-way (a file-size limit in the tester) left what it had
  written, and the next append went after it. Torn after five bytes, the next record was read
  as a path nobody had (`D "\002\010\000\000\000d/f"`), which every later commit refused, and
  `nv git diff` said a blob was missing; torn after three, the records after it were not read
  and a committed file was called changed. A save now writes after the last whole record it
  read, cutting what follows, and cuts back to where it began when the write fails; a record
  of no known kind ends the reading (`an_index_write_that_fails_part_way_leaves_the_log_as_it_was`).
  The workspace's other logs were looked at: the store's segment and maps already cut a torn end
  at the next append; the oplog, the journal of reported writes, the as-written and arrival
  notes and `git-config` are now cut back the same way when an append fails.
- **A fork killed while it linked the store left a workspace with no store.** `nv fork A F`
  killed there left F with a `.nv/store` that was not one (or an empty segment, "at no commit"),
  and a second fork said only that F existed. A fork is now made beside its target
  (`.F.nv-fork-<pid>`, which says what it is first), made a workspace there and put at F whole;
  a kill leaves no F, and the next fork there clears what was left
  (`a_fork_killed_before_it_is_done_leaves_nothing_at_its_name`, and the twenty-seventh round's
  `a_fork_killed_while_it_copies_stops_copying`, which now watches the directory beside). A
  clone killed before it had the ref's commit, which a new clone refused as a directory not
  empty, is finished by the next clone of that ref
  (`a_clone_killed_early_is_finished_by_the_next_clone`).
- **Back from another ref, a workspace took what it had fetched for its own.** Pointed at `alt`
  and back at `main`, a workspace asked where it stood as if it had never seen `main`, and all
  above the commit the server found was "made here": another writer's c1, alt's x1 and alt's
  copies of its own commits. Its push folded them into one commit on main (c1's message twice,
  the second with none of its change), its own w1, on main already, was merged with itself, and
  in a view of `y/` a commit of alt's outside the view could never be sent. The first push to
  `alt` had carried main's c1 there the same way. A workspace now keeps where it last stood on
  each ref it leaves and stands there again when it comes back; commits above its place on a
  ref that are of the history it last saw of another are refused with the ways on, and a sync's
  line in its log no longer passes for a commit made here
  (`a_workspace_back_from_another_ref_takes_nothing_it_fetched_for_its_own`). Carrying another
  ref's commits over is written down in `docs/limitations.md` as not done.
- **`nv pending --wait` said "committed" of an edit on disk nothing had recorded.** With no
  watcher, it answered for what was recorded, not for what was on disk as `docs/agents.md` says.
  Unwatched, it now looks at the files once settled and names what is not recorded
  (`waiting_unwatched_says_what_on_disk_is_not_recorded`).

The server (the reviewer who had the server's address and nothing else, against `cf dev` on a
4-core Linux VM; the numbers are `cf dev` on that VM, with the server before and after each run
fresh, and `workerd`'s peak resident memory over what it held before the request):

- **One `fetch/trees` naming one id handed back every directory below it.** The round before
  bounded the ids a read names, not what one id expands to: a directory with 50,101 directories
  below it, asked for twice at once by a key that may only read, took 11.9 s each and held a
  `refs` of the same repository 4.0 s. The answer now stops after 4,096 directories, or 8 MiB
  past the first, a level at a time, and the client asks again for the directories it still
  lacks: 1.7 s each, and `refs` waited 0.5 s (`a read hands back at most 4,096 directories, and
  what is below them is asked for in another`;
  `a_linked_directory_of_more_directories_than_one_answer_holds_comes_whole`).
- **An adoption of 20 to 31 MiB of directories was refused with workerd's words.** The
  directories crossed to the repository's object as objects of their entries, two to three
  times their bytes serialized, past the 32 MiB workerd lets cross. They cross now as bytes and
  numbers, in parts of 4 MiB, those below first, each part one step of the repository; a tree
  object of more than 31 MiB is refused (413). 31 MiB takes 23 s; 16 MiB 9.7–10.6 s, where one
  step took 8.0–8.8 s (`an adoption of as many directories as a request may carry is taken`).
- **Answers of commits were made whole before a byte went.** An answer to `since` of 16 commits
  of 1 MiB (30 MiB of JSON) took 402 MB more and 1.8 s; one commit of a 30 MiB message (60 MiB of
  JSON) 213 MB and 2.5 s; a push of 80,000 small commits 859 MB, each commit a value of its own
  as it crossed, held decoded on both sides, and handed back to the writer that had sent it.
  `since` and a push's answer now ask the repository for 1 MiB of commits at a time and write the
  JSON as it is read; a push's commits cross as one value of their bytes, and those it landed as
  sent are answered with their ids alone: 56 MB and 0.4 s, 121 MB and 0.3 s, and for a push of
  4,096 commits 76 MB where it was 109 MB (`an answer to since is made as it is read, from pages
  of a megabyte`; `a push hands its commits to the object as one value, and is not answered with
  them`). A push carries 4,096 commits at most, refused (413) before its body is read, and the
  client refuses to send more and says how to make them fewer
  (`a push carries 4,096 commits at most, said as a whole number, and more is refused before its
  body is read`; `a_push_of_more_commits_than_a_server_takes_is_refused_before_anything_is_sent`).
  A large message still costs about its size several times (`docs/limitations.md`).
- **Reads of large commits held the repository.** Four `since` of the 30 MiB answer at once held
  a `refs` of the same repository for 6.2 s; two of the 60 MiB one, 5.1 s. With the answer made a
  page of 1 MiB at a time, other requests go between: 0.5 s for both.
- **What a read named was taken loosely.** `commits=1.0` was taken for one commit; a line of
  `fetch/objects` or `fetch/trees` that was not 64 hex digits was passed over, as if it named
  nothing the repository had; a `locate` body not a whole number of ids was cut. Each is
  refused (400) now (`an id a read names is 64 hex digits, or 32 bytes, and anything else is
  refused, not passed over`). A push sent again with `after=` past where it landed is answered
  as `since` is from there, with nothing: that is what is after it, and it is written down in
  `docs/server.md`.

## The thirtieth round

What reviewers found, each reproduced and fixed with a test that failed first, or written down
where it is not fixed.

Found on macOS in CI:

- **One bit flipped in a record's length cut away every record after it.** The record then
  reached beyond the end of the segment, and reading stopped there, as at a record a crash cut
  short. The next command that appended (a `restore`, which records the files on disk first)
  cut the segment there, taking with it whole records behind the damage: a commit a mark named
  was gone, and `verify`, run after, found a store that was whole. A command that appends now
  looks at the record first: one whose bytes are all there, by its own length when stored as it
  is or by its zstd frame when compressed, with more after them, is damage, and the command
  refuses and names the byte, writing nothing. A record cut short is cut as before
  (`whole_records_behind_a_damaged_length_are_not_cut_away_as_a_torn_end`; the test that flips
  bits of the store, `what_a_reviewer_broke_in_a_fourth_round_stays_fixed`, met it on one run).

### The nv git twin (thirtieth round)

A reviewer ran `nv git` against real Git 2.43 in a twin directory, with Git's configuration as a
user's files and the environment give it, and kept a reproduction of each difference. What they
found, each with a case or a test that failed first, or written down where it is not fixed.

Line endings and the index (cases 136, 138 and 139):

- `crlf`, Git's older spelling of `text`, was passed over, and a file under `crlf` was stored
  with its CRLF. It is read as Git's `convert_attrs` reads it, where `text` says nothing Git
  understands; `text=input` with `eol=crlf` is CRLF, as in Git.
- A staged CRLF file moved with `mv` under a rule that converts it was `AM` where Git said `A`,
  and `commit -a` committed the converted content where Git committed what was staged. `mv`
  carries what `add` read the file as to the new name, as Git's `rename_index_entry_at` does.
- A rule taken away after `status` had looked at a staged file made it modified; `status` and
  `diff` now take a staged file's times anew where they find it as staged, as Git writes its
  refreshed index. Git decides by the second of a ctime where nv decides by the nanosecond;
  that is written down in `docs/git.md`.

The configuration (cases 137, 140 to 143):

- `core.excludesFile = ~//excl` was `/excl`; `~user` was not read; a home Git cannot find, an
  include that is a directory and an empty include path were passed over. Paths are read as
  Git's `interpolate_path` reads them, and nv dies of what Git dies of before it does anything;
  an excludes file that is a directory is Git's fatal error in `status` and `add` and refused in
  the other commands that look at files.
- Values Git cannot read (`bogus` as a boolean, `3000000000` as a number, `GIT_CONFIG_NOSYSTEM`
  of a word) were taken or passed over; `0k` was true. Booleans and numbers are read as Git's
  `git_parse_maybe_bool` and `git_parse_signed` read them, and a value of a key Git reads as a
  boolean, a number or one of some words is died of, with Git's words, in the commands that read
  it (`CHECKED` in `src/git.rs`). `status.showUntrackedFiles` is read as Git 2.46 and later read
  it, a boolean among its words (case 141, which needs Git 2.56).
- `merge.stat` and `merge.diffstat` false were passed over; they are read. `merge.autoStash` with
  changes to set aside is refused (125), not answered with Git's words for local changes.
- `init` read `init.defaultBranch` from the directory it ran in, so that an `includeIf
  "gitdir:…"` for the repository it makes was not seen.

What is printed (cases 144 to 151, and
`configuration_nv_does_not_speak_is_refused_with_nothing_changed`):

- A message of a form feed was taken for empty; to Git a blank is a space, a tab, a line feed or a
  carriage return (case 144).
- `.mailmap` and `mailmap.file` were not read; `log`, `show` and `blame` now show what they map
  an author to, `log.mailmap` false turns it off, and `mailmap.blob` is refused (case 145).
- `status.displayCommentPrefix` is spoken (case 146). `tag.sort` and `branch.sort` other than
  `refname`, `column.*` that lays out in columns, and `color.branch=always` are refused where
  they bear.
- `diff.context` and `diff.interHunkContext` are spoken (case 147); `diff.orderFile`,
  `diff.statNameWidth`, `log.follow` (a log or show of one file) and `GIT_PAGER_IN_USE` (where
  Git colours or decorates for its pager) are refused.
- A stat's names and blame's authors were padded by characters; they are padded by the columns
  Git gives them, a mark that combines none and a wide character two (case 148), and a name too
  long for its column is cut by columns as Git 2.56 cuts it (case 149, which needs Git 2.56;
  2.43 cut bytes). The tables are made from Unicode 15.1 by Git's rule; a character newer than
  that is one column to nv (`docs/git.md`).
- Where the committer's address was given nowhere, Git prints ` Committer:` and advice under the
  commit, and nv printed neither (case 150).
- `checkout -b feat/x HEAD` with a branch `feat` names the files that differ before Git's error,
  as Git does; from another commit, where Git has moved the files before it fails, nv still
  moves nothing (case 151, `docs/git.md`).

Not changed:

- `blame`'s column for a boundary's `^`, and the score of a rename of short files with no last
  line feed: the reviewer's Git 2.43 and nv differ where nv follows Git 2.56, checked against
  2.56's `builtin/blame.c` and `diffcore-delta.c`; case 122 holds nv to 2.56.
- Two failed merges, where nv is the safer side: Git 2.43 removes an untracked file standing
  where a tracked directory was when a merge is refused for an untracked file the other side
  adds, and under `core.autocrlf=input` writes a CRLF file staged as new back with LF as it puts
  back what it set aside. nv leaves the user's files (`docs/git.md`).
- The `commit -m` value ending in `m` (case 135) was fixed before this round's fixes.

Found on the macOS CI (Git 2.56.1) after the fixes:

- Cases 138 and 139 set a file's time with GNU's `touch -d @<seconds>`, which macOS's `touch`
  refused; the files kept the time they were written, as new as Git's index, and Git read them
  again. They use `touch -t`, which both take.
- Git 2.56 reads three values otherwise than 2.43, which case 140 had held nv to:
  `core.bigFileThreshold` only where a content is hashed or diffed, `merge.stat` as a word of a
  boolean with anything else the stat (case 142's `0k`), and `status.showUntrackedFiles` with no
  value as true. nv follows 2.56; those lines are in case 152, which needs Git 2.56, and
  `merge.stat=compact` is refused.

### The writers (thirtieth round)

A reviewer ran a random tester of many writers on one ref (workspaces, forks of them, kills of
any command, a proxy that refused, lost, cut and delayed answers) and wrote a reproduction of
each failure. Each was reproduced on the build before, and fixed with a test that failed first,
or written down where it is not fixed.

- **A commit of one's own was lost to another writer's of the same message.** Two writers who
  sign alike appended to a `merge=union` changelog under one message in the same second; the
  second's sync took the first's commit, as the server had merged it, for its own (same message,
  author, time and paths, the union path's content apart) and dropped its own line from every
  commit, ref and file. The union paths of such a commit are now made again on the client: each
  must be the union merge of exactly this workspace's content on what the ref had below it
  (`a_commit_alike_in_all_but_its_union_lines_is_not_taken_for_ones_own`).
- **After `restore before-sync`, a mark or `before-undo` brought the ref's files back as the
  writer's own.** A state recorded after a sync that was then undone stands on commits the
  workspace is no longer on; restored, the ref's files were additions not committed, for the
  next commit to publish. Such a state is refused, and the refusal and the undo's own message
  say that `nv sync` first makes it somewhere to go; a state on a commit made here that a sync
  made again (settling a stopped sync) is not caught
  (`a_state_on_what_an_undone_sync_brought_is_not_gone_back_to`;
  `what_an_undo_killed_before_it_said_so_kept_has_a_name`).
- **A fork replayed a commit its parent had since settled.** The fork held a commit its parent
  had not pushed; the parent's push was refused, it settled the clash (which makes the commit
  again with a `Settled:` line) and pushed. The fork's sync put its copy on the tip again: a file
  only the parent wrote came back with both versions. A landed commit alike but for its
  `Settled:` lines and the files they name, where every line the copy added is still there and
  every line it took out is gone, is now the workspace's own
  (`a_fork_knows_the_commit_its_parent_settled_and_pushed_for_its_own`).
- **Killed forks left `.<name>.nv-fork-<pid>` beside the target.** Killed with their parent,
  forks became orphans that nothing in the container reaped, and `kill(pid, 0)` still found them,
  so the next fork took each for running and left its partial copy. A process the kernel says is a
  zombie (`/proc` on Linux, `proc_pidinfo` on macOS) is gone (`a_fork_clears_what_a_fork_that_ended_unreaped_left_beside_it`). The refusal
  of a fork to a name that exists no longer says it is what a killed fork leaves, which no fork
  leaves since the twenty-ninth round.
- **`nv pending` and `nv push` after `nv remote` to a ref that did not exist yet** listed and
  carried another writer's commit synced from `main` as made here; with the new ref there,
  `pending` still listed it. For a workspace not yet placed on its ref, the newest commit of its
  line in another seen ref's history, and not committed here, ends what is pending, and the new
  ref begins on it (`a_commit_fetched_from_one_ref_is_not_pending_for_another`).
- **A killed `nv link` left a note whose advice did not work.** Killed after it had moved the
  head and before its index was written, it left a note saying `nv link ...` again finishes it;
  run again, the link's own files stood "in the way", refused in Git's words ("Your local changes
  to the following files would be overwritten"), as was `nv unlink`. Finishing now goes through
  the files whenever the head is already where the note says, and writes the index; the note
  names `nv links <dir> --update` (it said `update`), and link and unlink refuse in nv's words
  (`a_link_killed_before_its_index_is_written_is_finished_as_the_note_says`;
  `link_and_unlink_refuse_in_nvs_words`).
- **After an empty sync, `before-sync` was refused for what had not happened.** The last sync
  brought nothing, so there is nothing to undo, as the seventeenth round decided; the refusal
  said "has not synced since it was made, or has pushed since it last did". What takes the note
  away writes why, and the refusal says that
  (`a_sync_undone_after_an_empty_one_is_refused_for_what_happened`).
- **An answer cut short or garbled on its way was "not JSON".** It is no answer, as a 502 is: a
  push says it may have landed, and its note makes the next push ask which and send nothing
  twice; anything else took nothing from it, and the same command again asks again. Nothing
  retries by itself (`an_answer_cut_short_is_no_answer`).

Left, in `docs/limitations.md`:

- A fork pushing what its parent already pushed, where the server moved it onto a newer tip, is
  told "pushed 1 commit ... put on a newer tip", though nothing new landed: the server answers a
  push sent again as it answered the first, and does not say so to the client (it keeps
  `again` to itself). The reviewer's "pushed 2 commits: 2 as they were" was not reproduced on
  this build or on the reviewer's own, in five scenarios of forks and parents.
- Such a fork's push of a commit its parent landed moved is refused as a clash on the commit's
  own paths; the sync it is sent to takes the commit for its own, and the push after goes.
- `nv pending` in a fork lists a commit its parent pushed after the fork until the fork asks the
  server (a sync or a push): `pending` does not ask.
- The proof that a settled commit is one's own is by lines counted, not by the settling.

### Beside Git (thirtieth round)

One reviewer, beside Git (an adopted repository), with a random tester
that ran nv's commands and Git's in one directory against a twin Git
repository, and scripts for what it found. Of nine findings, seven are
fixed, each with a test that failed first (`tests/colocated.rs`); one is
fixed in part, and one is written down as not done.

- **A hook that commits in another repository** (fixed in part). A
  `post-commit` hook that commits in a mirror (`cd ../mirror && git add m
  && git commit`) runs, under `nv commit`, with nv's own index as
  `GIT_INDEX_FILE`, by its whole path: the mirror's `git add` staged its
  file there, and nv made that index Git's. Git's index named a blob the
  repository did not have, `git fsck` said so, and the next `git commit`
  failed. Under `git commit` the hook is given `.git/index`, which in the
  mirror is the mirror's. What Git gives each hook, measured on Git 2.43:
  a plain commit gives every hook `.git/index`, unlocked; `-a`, `-i` and
  `-o` give `pre-commit`, `prepare-commit-msg` and `commit-msg` the whole
  path of `.git/index.lock` or `.git/next-index-<pid>.lock` with Git's
  index locked; `post-commit` always gets `.git/index`, unlocked and
  brought up to the commit (and the whole path given, where the user set
  `GIT_INDEX_FILE`). nv's index now becomes Git's only once it names
  nothing the repository lacks: what a hook staged after the commit stays
  where its object is here, and goes back to the commit's where it is not
  (`a_hook_that_stages_in_another_repository_leaves_gits_index_whole`).
  The mirror's commit still fails under nv: see the next finding.
- **A `post-commit` hook that stages in Git's own index** (`unset
  GIT_INDEX_FILE; git add built.txt`; not done). nv holds Git's index
  lock while Git runs the hook, and Git's index is not yet the commit's,
  so the add is refused and its staging lost; under Git it stays. The
  cause is the first finding's: the hook runs inside Git's commit, before
  nv has made the commit's index Git's. Giving it what Git gives would
  take either nv's staging in Git's own index before the commit exists,
  which is the one thing that keeps a refused or killed publishing from
  changing Git's index, or running `post-commit` apart from the commit,
  and Git has no way to be told to leave one hook out (`core.hooksPath`
  would reach every Git the other hooks start, in this repository and in
  others). Written down in [Not done](limitations.md) and in
  [Git](git.md).
- **A job a hook leaves running held `nv commit` up.** A hook that starts
  `(…) &` without sending its output elsewhere held the pipe the commit's
  step read Git's errors from, and the step waited 5 s for its end
  (`limits::GIT_HEARD_AFTER_IT_ENDED`, from the twenty-ninth round) on
  every commit; `git commit` returns at once. What Git and its hooks say
  now goes to two files with no name in `.nv`, read as they grow: what is
  said on Git's errors is still shown as it comes, what Git printed is
  all there once Git has ended, and nothing waits for the job, which
  keeps the file it was given and is not stopped by a reader gone
  (`a_job_a_hook_leaves_running_does_not_hold_up_the_commit`: 5.0 s
  before, under 0.2 s after). The test of F8 (`log-held`), whose hook
  leaves a process that commits once Git's lock goes, waits for that
  commit now, where `nv commit` used to wait for it.
- **ORIG_HEAD written over.** Where a `pre-commit` hook committed nv's
  change itself, nv brought Git's index up to that commit with a `git
  reset` of no paths, which writes ORIG_HEAD: the commit a merge had left
  there, which `git reset --hard ORIG_HEAD` goes back to, was lost. It is
  a reset of the paths now, of the index alone
  (`a_commit_a_hook_made_leaves_orig_head_alone`).
- **The pathspec variables.** With `GIT_LITERAL_PATHSPECS`,
  `GIT_GLOB_PATHSPECS`, `GIT_NOGLOB_PATHSPECS` or `GIT_ICASE_PATHSPECS`
  set, `nv commit` of a new file failed: `git check-ignore` refuses any
  magic. The Git commands nv runs to look no longer take them on; the
  commit and its hooks do, as the sixteenth round wanted of
  `GIT_LITERAL_PATHSPECS`
  (`the_pathspec_variables_reach_the_hooks_and_not_nvs_own_git`).
- **`nv pending` took Git's commits in**: after a raw `git commit` it
  appended to the store and wrote `.nv/workspace`, `git-synced` and the
  index's log. It now looks as `status` does, and says that Git has moved
  (`pending_after_a_commit_of_gits_changes_nothing`). The test of an
  amended commit (`an_amended_commit_the_ref_had_leaves_the_history_before_it_pushed`)
  runs `nv reconcile` before `pending` for that reason.
- **A panic with stderr not writable.** `nv commit 2>/dev/full`, with a
  path to say it held back, ended 101 and made no commit: the warning was
  `eprintln!`, which panics. It is said through `output` now, where a
  write that fails is how the command ends: exit 2, the commit made
  (`a_warning_that_cannot_be_written_is_how_the_commit_ends_not_a_panic`).
  The runner of the conditions, whose output is a file that may be full,
  says what it says the same way, and no longer can panic.
- **`GIT_INDEX_FILE` left unread.** Beside Git, `nv commit` committed from
  and changed `.git/index` whatever the variable named. It is refused now,
  before anything is touched, where it names another index and `GIT_DIR`
  names no other repository (a hook of another repository, which names
  both, is left to it, as the fifth round wanted)
  (`an_index_the_environment_names_is_refused_beside_git`).
- **What a killed commit left was misnamed.** `nv check` called nv's own
  commit, made by a step whose command was killed, "Git moved"; `nv
  status` listed the change against the commit before it without saying
  why; neither named a lock on Git's index such a publishing leaves. Each
  says what it is now (`what_a_killed_commit_left_is_said_for_what_it_is`).
- Measured against the binary before the round on 20,000 files under load
  (`docs/performance.md`): `nv commit --recorded` 3.5% slower on average
  over four rounds, inside the noise between them, `--tracked` and `nv
  status` unmoved.

### The server (thirtieth round)

Found by the reviewer who had the server's address and nothing else, against `cf dev` on a
4-core Linux VM. The numbers are `cf dev` on that VM, a fresh server for each run, and
`workerd`'s peak resident memory over what it held before:

- **An answer to a push the server merged was cut short where a path was not ASCII.** The
  length said before the JSON counted its tail in JavaScript's characters; a path named
  `ché.txt` made it a byte short, and `nv push` said the answer was not JSON after the push had
  landed. It is counted in bytes (9015a7e;
  `a_push_merged_on_the_server_is_answered_whole_whatever_its_path_is_named`).
- **`divergent/<ref>` and `log/<ref>` broke past 32 MiB.** A refused push kept every path it
  clashed on in one row, more than a row holds for 5,000 paths of some 200 bytes, and seven such
  made `divergent` more than may cross from the object; a log was one value of the whole
  history, which failed for 409,601 commits. A refused push now keeps the first paths that fit
  in 64 KiB and how many there were, and `divergent` answers 0.45 MB; a log is asked for 8,192
  commits at a time and written as it is read, 35.5 MB in 1.85 s (`a push refused on more paths
  than a row holds is kept aside, and what is kept aside is answered whole`; `a log is answered
  as it is read, from pages of the history`). The client reads both as it did.
- **An adoption of one large directory cost thirty times its size.** Each entry was an object
  and each id a string of hex, in the Worker and in the repository: 520,000 entries (23.8 MiB)
  took 42.7 s and 1,329 MB more where the repository lacked their files, 12.1 s and 848 MB
  where it had them. The Worker now reads each directory from its bytes and holds ids end to
  end, the repository writes 25 entries to a statement, and what crosses is bytes: 7.3 s and 265
  MB, 7.2 s and 210 MB; 100,000 entries 2.5 s and 106 MB where they were 9.5 s and 370 MB (`an
  adoption of one large directory holds a few times its bytes, not an object for each entry`;
  `an adoption takes over what the repository it names has, in parts, and names the rest`).
  What is left, about eleven times the directory, is in `docs/limitations.md`.
- **Readers that stopped held the server's memory.** Twenty that read 64 KB of a content of 16
  MiB kept as a frame and stopped took 537 MB more (`GET objects`), 795 MB as a fetch without
  `z`: each answer unpacked its content whole and handed it to the runtime as one value. An
  answer now goes in pieces of 256 KiB, each made when the runtime asks for it; one whose asker
  takes nothing for 20 s is given up on; and the answers of an isolate hold 32 MiB of contents
  unpacked at most, the others waiting for their turn up to 30 s and then refused (503). A frame
  cannot be unpacked a piece at a time for less, which is why the bound is per isolate: 31–34
  MB and 77–165 MB after (`an answer is handed over in pieces of 256 KiB at most, each made as it
  is asked for`; `what answers hold of contents unpacked at once is bounded, and one waits until
  another is read`; `an asker that stops reading is given up on before one that waits for its
  turn is refused`). Eight stalled readers of a `since` of 16.8 MB of commits took 172–200 MB
  before and 136–206 MB after, as much as eight that read the whole answer: that is making
  eight answers at once, not holding them, and is in `docs/limitations.md`. A `since` read
  whole is 6% faster with pieces of 256 KiB; pieces of 64 KiB had made it a quarter slower.
- **A key taken back waited for a whole adoption, which landed under it.** Each part asks again
  whether the key may, but on `cf dev` each part, once answered, made the next call at once and
  nothing else got in. An adoption now lets others go first for 5 ms before each step that
  writes: of five parts, a key taken back 0.5 s in is refused after one, 1.2 s in after two,
  where all five landed (`a key taken back while its adoption is taken in parts lands between
  them, and the parts after are refused`). Taken back 2.6 s in, the request still reaches the
  Worker only once the adoption has answered, through `vite` or straight to `workerd`: written
  down in `docs/limitations.md`, not found.
- **Names and parameters were taken loosely.** A repository was made under a name with a NUL, a
  line end, a space, a zero-width space, a quote, a backslash or 3,000 letters in it, and `qé`
  and `qe` with a combining accent were two repositories. `commits=1&commits=5000` was a push of
  one commit, and a push that said `commits=4096` and carried one was told "a push carries a
  commit". Names are now 1 to 100 lowercase letters, digits, `.`, `_` and `-` (one in use under
  ASCII letters of either case is still reached by its name); each parameter but `under` is said
  once; and a push short of the commits it says is told both numbers (``a repository is named in
  lowercase letters, digits, `.`, `_` and `-`, and nothing is made under any other name``; `a
  repository made before names were held to these rules, in letters of either case, is still
  reached by its name`; `a parameter is said once, and a push carries as many commits as it
  says`).

## The thirty-first round

What reviewers found, each reproduced and fixed with a test that failed first, or written down
where it is not fixed.

### Beside Git (thirty-first round)

One reviewer, beside Git (an adopted repository), with scripts for what
it found and the random tester of the thirtieth round. Of four findings,
four are fixed, each with a test that failed first (`tests/colocated.rs`);
what was given up for the first is written down in
[Not done](limitations.md) and in [Git](git.md).

- **A name Git takes and nv does not stopped nv for good.** One raw
  `git commit` of `t/.NV`, `x/.nv.` or a path of 1,025 bytes, and every
  later command of nv's in the directory failed while taking Git's
  commit in: snapshots, marks, restores, `nv commit` and `nv check`, and
  adopting the repository again. The import had also stored the commit's
  trees before the commit was refused, so the store held a tree that
  nothing decodes. The two rules stand ("nv refuses names no tree may
  have", "Git is Git and nv follows"): such a commit is now not taken in,
  and nothing of it is written, as the name is found in `git log --raw`
  before any blob or tree is stored. nv stands on it instead
  (`.nv/git-standing`), with a private commit of its own made from what
  changed between the two Git commits, with no Git id, and leaves the
  paths it cannot have to Git: they are not recorded, listed, restored
  or published, and Git's commit keeps them as they are. Recording,
  marks, restoring an earlier mark and `nv commit` go on; the command
  that began to stand, and `nv check`, say what nv could not take in and
  how to get past it; what needs the history to be nv's (`push`, `sync`,
  `publish`, `export`, `link`, `unlink`, `links --update`, `rebuild`)
  is refused, touching nothing
  (`a_git_commit_nv_cannot_take_in_is_stood_on_and_nv_goes_on`, for `.NV`
  in a subdirectory and for a 1,025-byte path, each followed by a
  snapshot, a commit, a mark, a restore of an earlier mark and `nv
  check`; `a_repository_whose_history_nv_cannot_take_in_is_adopted`).
- **A restore cut short, then any move of Git's, stopped all recording.**
  Every snapshot, mark and `nv commit` was refused, the watcher ended,
  and the advice named a restore that only gave the cut one up. The
  first command that records after Git moved now gives the restore up,
  as the documentation said, says so, and records; until then `nv
  status` says that it will
  (`a_restore_cut_short_is_given_up_by_the_next_command_once_git_moved`).
- **`nv status` and `nv since base` left out a removal `nv commit`
  publishes**: a file taken out of Git's index with `git rm --cached`
  and then left out by `.gitignore`. Both list it now, as removed, with
  the file still on disk. To know of it they ask Git what is staged once
  each time Git's index file changes, and note the answer
  (`.nv/git-removals-staged`): on 10,000 files, `git diff --cached`
  costs 4.3 ms where `nv status` takes 16 to 33 ms
  (`a_removal_the_commit_publishes_is_listed_before_it`).
- **A command that only looked wrote to the store.** The first `nv
  status` after a snapshot appended the snapshot's trees and roots to
  `objects.seg` and `roots.map`, and `nv check` could too. A command that
  only looks now leaves the store byte for byte as it found it; the one
  exception is `since`, which builds on where the workspace stands and
  so takes Git's commits in where Git moved, as every command that
  builds does. What a look still writes is outside the store, the
  workspace's own notes and caches (the lock, `index.log`, `as-written`,
  `index.root`, `git-nothing-staged`, `git-removals-staged`, `folded`),
  each named in [Not done](limitations.md) with why it is allowed
  (`a_command_that_only_looks_leaves_the_store_byte_for_byte`). Working
  the trees out again costs nothing seen on 10,000 files after 30
  snapshots (`nv status` 43.4 ms before, 42.8 after;
  `docs/performance.md`).
- The random tester, run on six seeds with the binary after the round,
  found two things the binary before it also has: a `status` that did
  not agree with the oracle (seed 6, at the same step under both), and
  `nv commit` refusing, as it is meant to since the seventeenth round, an
  edit to a file Git is told to assume unchanged, where Git commits and
  leaves the edit out (seed 2). Neither is a change of this round's.

The review of the pull request (CodeRabbit), on what this round changed beside Git; each of its
seven findings was reproduced with a test that failed first, and fixed:

- Back on a commit of Git's stood on before (stood on, a raw commit on top, `git reset --hard`
  back), nv made a second commit of its own for it, on the one after, and a mark made there was
  refused as "from before Git moved". Each commit stood on is now noted with nv's commit for it
  (`.nv/git-stood/<id>`), apart from the map of Git's ids, and stood on as it was
  (`a_commit_stood_on_again_is_the_same_commit_to_nv`).
- A follow onto a commit stood on, killed after it moved the workspace and before it noted that
  the two agreed there, then a `git reset` back to where they last agreed: the next command took
  nv's private commit for a move of nv's, gave it to Git and moved Git's HEAD to it, over the
  reset. A commit made for one stood on is never a move of nv's, nor one given to Git under a name
  (`a_follow_killed_on_a_commit_stood_on_never_gives_git_the_private_commit`).
- A look (`since`) that took in Git's commits kept all of them in memory until it was done, where
  the store is written every 4 MB: 15 MB of new files were 0 bytes written when it was killed
  before the end. What is taken in is written as it goes, also by a look; what a look works out
  from the store is still not written, nor a torn end cut
  (`a_look_that_takes_git_in_writes_as_it_goes`).
- A raw commit that made a file `t/.gitmodules` a link (which no tree of nv's may have) left the
  file in nv's commit for it (`a_file_git_makes_a_name_nv_cannot_have_is_gone_from_nvs_commit`);
  one that made the link a file again went on leaving the path out, and an edit to it was never
  recorded nor published (`a_path_nv_left_out_is_recorded_once_git_makes_it_one_nv_can_have`).
- `nv watch --stop`, after the watcher meant to run had died and a raw commit added `t/.NV`,
  refused the file as new and failed, still expecting a watcher; and the watcher, started or
  running after a restore cut short and a commit of Git's, looked against where nv stood before
  the commit, did not give the restore up, and ended. Both follow Git before they look, as a
  command does (`a_stop_follows_git_before_it_looks`,
  `a_watcher_gives_up_a_restore_cut_short_once_git_moved`).

### The writers (thirty-first round)

A reviewer drove many writers and forks of them against one ref with a random tester and a model
of their own, killing commands at random, and wrote a reproduction of each failure.

- **A workspace was stuck with no way on.** A push killed before it heard back left its note;
  the workspace committed again and was forked, and the fork pushed. The server then answered
  where the workspace stands with the workspace's own commit, which the fork's push had carried
  and no push of the workspace's had: taken as a lying answer (the eighth pass), every `sync`
  and `push` was refused for it, and `restore pushed` and `restore before-sync` named `sync`.
  In the tester (seed 439) the commits had also been made again under new ids by a settled
  sync, and the fork settled the same clash its own way. Such a commit is now taken for where
  the workspace stands where the server hands it over and it hashes to its id: an id alone does
  not make the bytes it names, and only a push gives the server a commit
  (`a_commit_a_fork_pushed_after_a_push_not_heard_back_from_is_where_the_workspace_stands`,
  with the push killed after it was sent and before; the lying answers of
  `a_lying_answer_to_locate_is_not_taken` are still refused). The workspace the reviewer left
  stuck gets on, each step as the one before names it: `push` hears back from the old push
  (sent again, refused for a clash, its note gone), `sync` stops at a file the ref removed,
  `restore pushed` sets the work aside, and `sync` and `push` end with nothing left to push.
- **A sync that stopped at a file that cannot be merged named `restore pushed`, which a push not
  heard back from refuses, naming `sync`.** Following the advice went round. The sync now says
  first that `nv push <dir>` hears back from the push, and the refusal of `restore pushed`
  names `push` first (`a_sync_that_cannot_merge_after_a_push_not_heard_back_from_names_a_way_on`).
- **A fork made right after a write in a watched workspace lacked the write in what was
  reported.** The fork looks at every file before it copies and marks what differs in the
  copy's index, but the watcher had not yet reported the write: in the fork, `commit
  --recorded` said there was nothing to commit, and `restore --recorded` wrote nothing and left
  the edit. What the fork's look found is reported in the copy
  (`a_fork_made_right_after_a_write_in_a_watched_workspace_has_the_write_reported`).
- **`nv watch --stop` of a watcher that had died forgot that writes were going unreported.**
  `--recorded` commands then took the reported writes for all of them. Stopping a watcher that
  should be running and is not (or watches where the workspace used to be) looks at every file
  once first, as a watcher starting does; where that look is refused, nothing is stopped
  (`a_dead_watcher_stopped_leaves_no_write_unreported`).
- **A write made right before `nv watch --stop` was never recorded.** Found by the fixer, running
  the reviewer's tester (seed 6): the watcher waits for a burst of writes to end before it
  records it, and stopped in that wait it recorded nothing; a mark and a commit given
  `--recorded` after it named a state without the write (an edit in one workspace, a removal
  in another). A watcher is now asked to catch up before it is stopped, and one that does not
  say it has within two seconds is a look at every file
  (`a_write_right_before_the_watcher_is_stopped_is_recorded`).

After the fixes the tester ran 400 steps with a kill rate of 0.2 on seeds 1 to 11 and 439 (seed
11 with four writers), with no finding; the kills fall at other moments than on the reviewer's
run, so seed 439 is not the same run, and its stuck workspace was taken from the reviewer's copy
instead, as said above.
- **A clone of a ref begun on history from another repository said "imported from a Git
  repository".** It says the history came from elsewhere, from Git or from another repository,
  and the way on fits both (`a_clone_of_a_ref_begun_on_another_repositorys_history_says_so`).
- **That way on named a store that lacks the files** (a review of the pull request, CodeRabbit).
  It said a new `nv clone` of the other repository makes a store with that history. A clone
  holds the contents of its ref's tip: where that ref had since removed a file of 1 MiB or more,
  the checkout of the commit the advice names was refused ("blob ... is not in the store"), and
  the way ended there. The advice now names the store of a workspace that stood on that commit,
  and says why a new clone is not one
  (`the_way_on_from_a_ref_begun_on_another_repositorys_history_works_as_said`).
- **A commit a fork pushed to another ref was taken as where the workspace stood on this one** (a
  review of mizchi/newvcs#86, CodeRabbit). While a push was not heard back from, the workspace's
  own commit that no push of it carried was taken where the repository handed it over
  (`GET commits/<id>`), from whichever ref it came. With a fork's push of it to another ref, and
  answers to `locate` and `log` agreeing on it, it was saved as where the workspace stood and the
  note of the push was removed; the sync after refused the ref's true tip, which did not have it
  behind it, and every push and sync was refused until `nv remote` was run again. The commit is now
  held to this ref: the ref's history from that position (`GET since/<ref>`) has to begin with it,
  whole, and reach the ref's tip a first parent at a time, each commit hashed; otherwise nothing is
  saved and the note stays. The repository-wide request is gone, as the chain hands over the
  commit itself (`a_commit_a_fork_pushed_to_another_ref_is_not_where_the_workspace_stands`; the
  fork's push to the same ref is still taken).

Left, in `docs/limitations.md`:

- A server whose answers about a ref all agree on a lie, the ref's history with them, can name a
  commit of the workspace's that it was handed as where the workspace stands while a push of the
  workspace's is not heard back from; the client cannot tell a fork's push to the ref from that.
- A push not heard back from whose commits a sync has since made again is heard back from by
  `nv push`, not by `nv sync`.
- A ref begun on another repository's history is taken only through a store that has that
  commit's files; nothing fetches an older commit's contents from the other repository.

### The server (thirty-first round)

Found by the reviewer who had the server's address and nothing else, against `cf dev` on a
4-core Linux VM shared with two other servers. The numbers are `cf dev` on that VM:

- **A new ref was checked against nothing.** `readme`, refused on `main` beside `README`, landed
  as the first commit of a ref started on `main`'s tip, and the ref then held both; the pushes
  after it were checked only against what the ref itself had added (`SRC/b.c` beside the
  `src/a.c` it was started with, and the removal of a path it never held, were taken). A ref
  started on a commit one of the repository's refs has now holds what that commit holds there:
  the spellings that ref had at that commit are copied to it, a path the other ref changed since
  spelled again from what it was then, through every ref it was started on in turn, and below a
  directory set whole. One started on a commit the repository has on no ref (a push kept aside)
  is refused; one started on history the server was never given (imported from Git) begins on
  it as before, unchecked, as `docs/getting-started.md` says it may (ecbc6a0; `a ref started on
  a commit holds what the commit holds, and is checked against it`; `a ref is started on a
  commit one of the repository's refs has, on history the server was never given, or on
  nothing`; `a ref started on a commit the other ref has since gone past holds that commit's
  tree, not the other's tip`; `a ref started on a commit with a directory set whole holds what is
  below it`; and in `server/test/hostile.ts`). Starting a ref is now the one push that costs the
  tree's paths, once: 0.26 s for 100,000 on node, 0.7 to 4.7 s on `cf dev`; written down in
  `docs/server.md` and `docs/limitations.md`.
- **A deep push held the server.** Each path spelled every directory above it again, a statement
  each, and each content was looked up once for every path that named it: 200 paths 500
  directories deep took 45.2 ms a path, and 2,000 of them in directories they shared held the
  repository, and on `cf dev` every other, for 81.5 s. The names a push sets are now numbered
  and folded once each, looked up a hundred at a time, and what changed is written a hundred
  rows to a statement: 1.8 ms a path, 3.4 s (a `refs` of another repository waited 2.9 s), and
  100,000 paths in 9.3 s where they took 34.5 s (22b2d3a; `a push costs each path and each
  directory on their way once, however deep and however shared`, 104,223 statements before and
  70 after; `a push of many paths runs fewer statements than it has paths`, 90,123 and 751).
  Paths that are each in directories of their own still name the bytes of every directory: 200
  such, a push of 209 KB, were 50 MB of directory paths and 4.8 s. The directories a push names
  are now bounded at 16 MiB of paths, refused (413) by the Worker before the repository is asked
  anything, and the Worker lets others go first after each megabyte of commits it decodes
  (cdaf26d; `the directories a push names are bounded, each counted once a commit`).
  `workerd`'s peak over what it held was +95 MB before and +92 MB after for the 2,000 paths.
- **A storage failure was answered as a refusal.** A write to the bucket that failed was
  `400 put: Unspecified error (0)`; a client takes a 4xx for the server's last word. What the
  bucket fails to do, and an error the repository's storage marks `retryable` or `overloaded`,
  is now 503 with `Retry-After: 1` (`a bucket that fails is a server that cannot answer now, not
  a refusal`; `a repository whose storage says to ask again is a server that cannot answer
  now`). The client already took a 503 to a push as no answer, and asks at the next push whether
  it landed; to the write of a large file ahead of a push it said "the server refused a large
  file", and now says the file was not taken now and nothing was pushed (d0187f7;
  `a_large_file_the_server_could_not_take_now_is_not_said_refused`). And a push refused for
  what it named (a directory never handed over, a content neither sent nor held, a link that
  leads nowhere) had written its contents to the bucket first: those are asked before the
  bucket is written now, and the bucket is written last (`a push refused for what it names
  leaves nothing in the bucket`). A push refused as it lands, for a name beside one the ref
  has, still leaves its contents there: written down in `docs/limitations.md`.
- **Smaller things.** A parameter no operation takes (`bogus=1` on a push, `z=1` on the write
  of a content) was passed over; each operation now names what it takes, and refuses any other
  (400). Two `Authorization` headers were taken for no key (401); they are refused as two (400;
  on `cf dev` Node keeps the first alone, and the Worker never sees the second) (`a parameter
  the operation does not take is refused, not passed over`; `a request bears one key`).
  Granting a label again replaces its key, and takes the old key back: that is how a key is
  changed under its label, was already written down, and is kept. A tree may hold `a\b` beside
  `a/b`, on the server and on the client alike, which fold no `\`; Windows would take them for
  one path, nv does not run there and Git on Linux takes both, so it is written down and left.

### The nv git twin (thirty-first round)

A reviewer ran `nv git` in a workspace with no Git beside it against real Git 2.43 in a twin
directory, with random sequences of commands, Git's configuration as a user's files and the
environment give it, and a sweep of every key Git reads given `true`, and kept a reproduction of
each difference. What they found, each with a case or a test that failed first, or written down
where it is not fixed.

The index (case 153):

- **A look changed what a later commit recorded.** `nv git diff`, and `status` under
  `GIT_OPTIONAL_LOCKS=0`, noted a staged file's times anew where Git writes no index; a rule of
  line endings changed afterwards left the file as staged to nv and modified to Git, and the
  commit after was another blob and another id. nv's own commit, an `add` of another path,
  `checkout -b`, `restore --staged` and `rm --cached` left racy a file that Git's index, written
  by them, settled. What a look finds is now noted only where Git writes its index
  (`index_written`), and believed as Git believes it, by the second: a file that changed in the
  second the index was written, or later, is read, and an index written while it differs from
  what was staged notes it as changed, after which it is read at every look (`docs/git.md`).

Fetching (case 154):

- **`fetch` and `pull` set every tag to `origin`'s.** A tag `origin` had moved since the clone
  moved here too, and a tag of the user's own was replaced by `origin`'s of the same name. A
  fetch that names no tags takes a tag only where there is none of its name, as Git does. Git
  takes only tags that point into what it fetched, and nv takes every new one: written down.

Values Git dies of (case 155, and 152's lines of `diff.wsErrorHighlight`):

- **Given `true`, Git dies of ten keys nv went on past**: `index.version`, `core.maxTreeDepth`,
  `checkout.thresholdForParallelism`, `diff.wsErrorHighlight`, `diff.colorMovedWS`,
  `diff.ignoreSubmodules`, `log.diffMerges`, `grep.patternType`, and, where it merges trees,
  `merge.verbosity` and `merge.renameLimit`. Each is read in the commands that read it, with
  Git's words (Git 2.50's source, for the words of its own). `index.threads=true`, which Git
  takes, stopped every nv command. Where Git reads a key in more commands than nv does
  (`checkout.thresholdForParallelism` in `reset --hard`, `merge` and `clone`, `index.version` in
  `branch` and `tag`), nv goes on: written down.
- `blame` went on past a date format Git does not know and a `blame.ignoreRevsFile` it cannot
  open; it dies of both as Git does.

Refused, with nothing changed (`configuration_nv_does_not_speak_is_refused_with_nothing_changed`,
`a_refused_merge_or_removal_writes_nothing`):

- `rerere.enabled` where a merge stops for conflicts (Git records a resolution and would
  replay it), `merge.renormalize`, `init` and `clone` from a template that has files (its hooks
  and its `info/exclude` were not copied, and the files they leave out were added),
  `core.ignoreStat`, `attr.tree` and `GIT_ATTR_SOURCE`, `branch.autoSetupMerge` of `always` or
  `inherit` for a branch being made, `core.sparseCheckout`, `diff.relative` below the top of the
  tree, a `blame.date` other than ISO's, a `blame.ignoreRevsFile` that names commits, and
  `blame.showRoot`.
- **A refusal wrote first.** A merge refused for a conflict nv does not settle had appended the
  merged files to the store, and a refused `rm --cached` in a new repository had written
  `.nv/index.root`. Both refuse before they write. A refused command still leaves `.nv/lock`
  where none was; that is the lock's, and is in the round's work beside Git.

What is printed and named (cases 156 and 157):

- `diff.suppressBlankEmpty`, `status.relativePaths=false`, `blame.showEmail` and
  `blame.blankBoundary` were passed over; they are honoured. A commit that finds nothing to
  commit says "Initial commit" under `status.displayCommentPrefix`, as Git does.
- `clone` said nothing on its way, and `fetch` and `pull` nothing of what they took: they say
  "Cloning into", "done.", that the repository is empty, where from, and a line for each ref, as
  Git writes them.
- `branch -D` of the branch checked out before it has a commit said it was not found; the paths
  the rules leave out were named in the order given, not by name; `add` of several paths named
  the last that matched nothing, not the first; a refused `mv` named its paths from where it ran,
  not from the top; an empty alias was a fatal error (128), not Git's exit 1; `add .GIT`, on a
  file system that tells case apart, was "nothing specified" where Git says "invalid path".

Not changed:

- `add '[ab]'` where a file of that name exists, and `add '*star'` with `xstar` beside it: Git
  2.43 takes the name literally, Git 2.50 and later match the pattern as nv does
  (`docs/git.md`).
- A `push` to a branch checked out in a repository with no nv in it is refused with Git's first
  line and its exit code, not with the remote's whole advice.
- `nv git clone` reads the repository it copies with Git's `log`, under the user's
  configuration, and dies of a value `log` dies of where Git's clone goes on (`docs/git.md`).
- `color.<slot>.<name>=true`, of which Git dies ("invalid color value"): not yet read.
- A merge refused for local changes, with a file staged as new with LF under an `eol=crlf` not
  yet added: Git writes the file back with CRLF as it puts back what it set aside, and nv leaves
  the user's bytes, as with the thirtieth round's two of this kind (`docs/git.md`).
- In 600 sequences of 35 steps after the fixes, on the reviewer's seeds, the rest was in the
  words of errors already written down (Git's advice lines, which of an untracked file and a
  local change Git names first, `rev-parse` of a revision that is not one) and in the classes the
  reviewer's tester already knew: 329 of wording, 44 of the order and racing of line-ending
  warnings, 14 of dangling objects to `fsck`, 10 of an amend with nothing, 8 of the lock a
  refusal leaves, 4 of blame's id width between 2.43 and 2.56, and 2 of `diff --cached` of a
  file's bytes on disk. One `add '[ab]'` was 2.43's literal name. The reviewer's run of the same
  seeds before the fixes had 15 differences in what `add` said and two in what it staged; none of
  the first are left.

The review of the pull request (CodeRabbit), on what the twin's fixes changed; each finding was
reproduced with a case or a test that failed first and fixed, unless it says otherwise:

- **A look wrote down what Git does not.** A `status` under `GIT_OPTIONAL_LOCKS=0` that read a
  file whose time of last change alone had moved (`chmod` to the mode it had) took it for a file
  believed by its times and noted the new time; and a commit that read again a file staged in the
  second Git's index was written, and found it otherwise under a rule of line endings changed
  since, put the old note in the workspace's index all the same. Either way a file Git called
  modified was clean to nv (case 158). A file read is noted only where the command writes Git's
  index, and a commit keeps only the notes Git's index believed or that it read and found as
  staged.
- **A refusal wrote.** A merge refused for a change here in the way of a file it had merged
  cleanly still stored the merged file, which the store wrote as it was let go; it stores the
  merged files where it writes the first, past its last refusal
  (`a_refused_merge_or_removal_writes_nothing`). A `pull --no-rebase` whose merge nv refuses
  (`merge.renormalize`, `commit.gpgSign`) had moved `origin/main` first; origin's branches and
  the tags fetched are written once the merge is not refused, and the commits fetched stay in the
  store, named by nothing (`docs/limitations.md`). The test's own look at what changed had
  stopped at a `log --all` nv refuses, and compared only the status.
- `commit -m -q` below the top under `diff.relative` was taken for a quiet commit and went ahead;
  the options are read as options. `GIT_TEMPLATE_DIR` and `init.templateDir`, relative, are
  looked for from the repository `init` makes, as Git 2.43 looks (`clone` looks from where it is
  run, as Git does). A second look found every `..` in them taken as the words say, past a link
  too: `base/alias/../templates`, `alias` a link, was looked for in `base/templates` and not where
  Git copies a hook from. Only a `..` inside the directories not yet made is the words' now; one
  past them, or in a template named whole, is the file system's.
- A commit that read again many racy files with CRLF under `text=auto` read every staged entry
  again for each: the commit took 0.60 s for 1,000 files and 2.7 s for 2,000 before, 0.05 s and
  0.09 s after (`nv git commit` of files staged in the second before, on a 4-core Linux VM,
  release build). The rules are read once a command. A fetch walked the whole
  history of each branch that moved to say whether it moved forward, said or not; it asks only
  to say so, and stops at where the branch was. A tag a fetch takes is written only where there
  is still none: a tag made since in another workspace stays.
- **That write was not one.** A ref was moved by looking at it and then putting a file in its
  place, so that two workspaces on one store could both find a tag absent, or a branch where
  they left it, and the later write went over the first, each told it had made it; and the fetch
  said "[new tag]" before it wrote the tag, so a tag it did not make was said all the same. A
  ref is now written under the store's `refs.lock` (a `flock`, let go of with the process, waited
  for within `NV_LOCK_TIMEOUT`), looked at again once it is held, and made, where there was none,
  by a second name for the file written, which the file system refuses where one is there
  (`a_ref_made_after_the_look_is_not_written_over`,
  `two_writers_do_not_both_move_a_ref_from_what_they_saw`); where a hard link cannot be made
  (none on the file system, or one refused for any reason but a name taken), by putting the file in place under the lock alone, which keeps nv writers apart but not
  an nv from before the lock. A fetch makes each tag before it says it and says only those it
  made (`a_fetch_says_a_tag_is_new_only_where_it_made_it`); a pull whose merge nv refuses as not
  supported (exit 125) takes back the tags it made, where they are still its own. A pull that
  fails as Git's does, such as a diverged `pull --ff-only` (exit 128), keeps them, as Git 2.43
  does. `tag` and `checkout -b` that lose the race say the tag or branch exists, where they went
  on. An nv from before the lock takes none (`docs/limitations.md`).
- **The review of that.** `checkout -b` in a stopped merge forgot the merge before it made the
  branch, so that one made by another workspace in between left HEAD where it was and no merge
  under way: `merge --abort` found none, and a commit had one parent. The merge is left behind
  once HEAD is on the branch, as Git 2.43 leaves it behind
  (`a_checkout_b_that_loses_the_race_keeps_the_merge`). `checkout -b <name> <start>` from a
  commit other than HEAD made the branch after the files and HEAD had moved, and took one made
  in between at the same commit for its own, and moved HEAD onto one made elsewhere before it
  failed; the branch is made before anything moves, and one there says it exists
  (`a_checkout_b_from_elsewhere_that_loses_the_race_moves_nothing`). `checkout <name>` of a
  branch only origin has wrote the branch whatever it was by then, over one another workspace
  had made; it is made the same way, before anything moves
  (`a_checkout_of_origins_branch_that_loses_the_race_moves_nothing`). A ref that could not be
  removed was taken for one already gone, so that a refused pull said nothing of a tag it could
  not take back: it is an error, and the pull says it with exit 128
  (`a_ref_that_cannot_be_removed_is_an_error`).
- Case 153 checks that its times were set and stops where its setup failed, and has `restore`
  and `rm` be the first to write the index after the `sleep`; the test of a refused merge hashes
  with `shasum`, which macOS has.
- `docs/git.md` said a file noted as changed stays modified until it is added; it is read at
  every look and is clean once it holds what was staged. `docs/limitations.md` said a key may
  start a ref anywhere, where a commit the repository has on none of its refs is refused, and
  that a new clone never holds an older commit's files, where one whose ref is still on it does.

Not changed: an empty `blame.ignoreRevsFile` after one that names commits clears nothing in Git
2.43, which keeps the files in the order of their names, so that the empty one comes first
(`git -c blame.ignoreRevsFile=revs -c blame.ignoreRevsFile= blame` passes over the commits
`revs` names); nv refuses there, as for any list that names commits.

## The thirty-second round

What reviewers found, each reproduced and fixed with a test that failed first, or written down
where it is not fixed.

### The server (thirty-second round)

Found by the reviewer who had the server's address and a key and nothing else (mizchi/newvcs#89),
against `cf dev` on a 4-core Linux VM shared with other servers. The numbers are `cf dev` on that
VM, load 8 to 11, the code before and after run in turn:

- **A new ref began on a commit the repository was never given, checked against nothing.** A
  first push whose parent was 32 random bytes was taken; `log` listed an id `commits/<id>`
  answered 404 for. On such a ref a removal of a path nobody set was taken, and so was `a`
  beside `A`: commit G set `A` and was not pushed, ref `g` began on G with `a`, and G was then
  pushed to ref `h`; `g` held both. Another repository's commit as the base did the same
  across repositories. A ref now begins on a commit one of the repository's refs has, or on
  nothing: anything else is `unknown-base` (409), as for a ref that exists (`a ref is started on
  a commit one of the repository's refs has, or on nothing, and never on a commit the
  repository was not given`; and in `server/test/hostile.ts`). The client could no longer start
  a ref on history imported from Git, so it gives the ref that history first: it asks whether
  the server has the commit it stands on, and where not, sends every commit below it with the
  contents they name, in pushes the server takes (4,096 commits, 100,000 paths), the last with
  its own commits; a merge there is refused unless `--flatten`, and a store that lacks a
  content of that history says which and sends nothing
  (`a_push_that_starts_a_ref_on_history_the_server_lacks_gives_it_that_history`,
  `history_from_elsewhere_with_a_merge_is_flattened_or_not_sent`,
  `a_ref_begun_on_another_repositorys_history_is_given_that_history`,
  `a_ref_begun_on_another_repositorys_history_is_given_its_large_files`,
  `history_goes_in_pushes_the_server_takes`). `nv clone` of such a ref now works, where it was
  refused: `docs/getting-started.md` shows it. With the ref knowing what it holds from its first
  commit, the server refused a push the client had always made: a settling that completed a
  commit with a file it added and then moved (`git mv`) said it removed the old name, which the
  commit's parent never had. Such a path is now left out of the commit
  (`a_commit_given_no_message_completes_the_commit_a_settling_belongs_to`, which failed
  against the stricter server). The tests that counted the contents of a first push now count
  the imported commit's files too.
- **One push held every other request.** One commit of 300,000 paths held the server for 33.9 to
  40.3 s, a `refs` of another repository waiting as long; one with a message of 30 MiB, 13.9 to
  19.1 s. A commit's id was hashed five times by BLAKE3 in JavaScript, 0.6 s a MiB of message:
  it is hashed once by the compiled hash, and a commit of 100,000 paths now takes 6.2 to 9.6 s
  where it took 10.5 to 14.5 s, 62 to 96 µs a path, as `AGENTS.md` has it. And what a push
  carries is bounded, looked at in the commits' bytes before any is decoded: 100,000 paths
  over all its commits, and 1 MiB of a commit's header and message; past either it is refused
  (413) in 0.1 to 0.7 s, a `refs` waiting 0.6 s at most (`what one push carries is bounded:
  100,000 paths, and a commit's header and message of 1 MiB`). Within the bound a push still
  holds the others for as long as its paths take; written down in `docs/server.md` and
  `docs/limitations.md`, with Git's lack of either bound. Three tests of answers of large
  commits push commits of just under 1 MiB, more of them, in place of 2 and 4 MiB.
- **A content with a wrong id was written whole and then deleted.** `PUT objects/<id>` wrote
  the bytes under a name of their own, hashed them on the way, and then copied them to their
  id or removed them: 512 MiB with a wrong id cost 33.8 s and 521 MiB of disk at its peak, and a
  right id was written twice. The bytes now go under the id they claim, the last piece held
  back until the hash is known; bytes that do not hash to it fail the write before its end,
  and the bucket does not keep it. A content the bucket has is read through, checked, and not
  written again (`a content written by itself is stored once, and never where its bytes are not
  its id`). Contents of 8 and 15 MiB are written in 393 and 531 ms where they took 868 and
  1,238; a wrong id of 64 MiB is refused in 2.6 to 3.0 s where it took 3.4 to 3.6. `cf dev`'s
  local bucket keeps the bytes of a failed write on disk under no name; written down. The
  bound stays 4 GiB, the most a file nv records may be: the 16 MB is what a frame may unpack
  to, and a large file goes by itself because it is large.
- **Answers far past 32 MiB.** A `fetch/objects` of 60 contents of 16 MiB was 960 MiB without
  `z`, streamed. Not changed: an answer names 4,096 contents at most, each the repository's to
  hand over, is made as it is read, and holds 32 MiB of contents unpacked in an
  isolate; it is as many GETs. A commit is still hex in JSON, now 1 MiB of message and 100,000
  paths at most; sending it as bytes would change what both sides speak. Written down.
- **A commit put on a newer tip kept its `gpgsig`**, made over another parent and tree, which
  Git calls bad. The server now drops `gpgsig` and `gpgsig-sha256`, as Git's rebase does, also
  where it merges a file; a commit that lands as sent keeps its signature. The client knows its
  commits on the ref by header and message with the signature left out (`a commit put on a
  newer tip is put there unsigned, as Git's rebase puts it`;
  `a_commit_unsigned_keeps_all_but_its_signature`). A sync that makes the workspace's commits
  again on top still keeps theirs; written down.
- **Smaller things.** `z` and `stated` took any value (`stated=yes` was off): they are 1 or 0,
  and anything else is refused (400). `after` past the ref's end was taken by `push`, `since`
  and `log`; it is refused (400) (`a value an operation does not take is refused, and so is a
  position past the ref's end`). That a commit of 100,000 paths took 25 to 33 MB of disk
  (the repository's rows for each path, on `cf dev`) was not looked at.

### The pull request's review (thirty-second round)

An automated reviewer of the pull request that made the client give a new ref its history, and its
coordinator, found five things; each is a test that failed first.

- **History went in pushes bounded by commits and paths, not by bytes.** A commit says up to
  1 MiB, and a body is 32 MiB: thirty-six imported commits of a megabyte were one push, refused
  for its size (the server cut the connection), and the same push again was the same push. The
  history now goes in pushes of 16 MiB of commits at most too, the workspace's own commits still
  whole in the last (`history_of_long_commits_goes_in_pushes_a_server_takes`, and
  `history_goes_in_pushes_the_server_takes` counts the bytes). A commit past 16 MiB by itself goes
  alone, in a push past that: the server's own bounds (a body of 32 MiB, 100,000 paths) hold it.
- **A push stopped once part of the history landed was not taken up again.** The ref was there,
  so the push again took the rest of the history for the workspace's own commits: thousands of
  them were refused as too many, with advice to squash them, and a few long ones were one push
  past the body. The commits from the one the workspace was made at down to the ref are history
  still, and go ahead as before; a new stop point, `NV_DIE_AT=push-history-part`, kills the push
  after a part landed (`a_push_stopped_while_it_gives_a_ref_its_history_goes_on_from_there`). A
  push stopped part-way through history from another repository is still refused the next time;
  written down.
- **"Nothing was sent", after part of the history had started the ref.** A content the store
  lacks was looked for one push at a time. Every content every commit of the history and the
  push names is now looked for before the first part goes; one a later part still misses (below
  a directory set whole) says how much of the history the ref took
  (`a_content_the_history_lacks_is_found_before_any_of_it_is_sent`).
- **A signed commit that needed a union merge on the server was refused.** The merge was made
  unsigned, as a commit put on a newer tip is, and then held to the signed commit's header: "a
  merge on the server changed more than contents". It is held to that header unsigned; any
  other change of it is still refused (`a signed commit the server merges by union is put on the
  tip unsigned, and nothing else of its header changes`).
- **A Git repository could not be published as it was.** A workspace with no commit of its own
  (`nv git clone`) said there was nothing to push, and no ref was made; it said so before the
  pull request too (`nothing to push: no commit was made in this workspace`, since 87b6a6c),
  when a ref could not begin on a commit the server lacked. The push now starts the ref with that
  history alone, ending on the commit the workspace stands on, and `nv clone` takes it with Git's
  ids (`a_push_of_history_from_git_alone_starts_the_ref_with_it`). Two tests held the old way:
  `a_push_of_nothing_to_a_ref_that_is_not_says_so` now has such a workspace start the ref, and
  `a_sync_undone_after_an_empty_one_is_refused_for_what_happened` takes a second writer that never
  synced, as its setup's sync now finds the ref the first writer started.

The reviewer, given the change that fixed these, found two more, each a test that failed first,
and two places where the documentation said more than the code does.

- **A Git repository published on a second ref of a repository that had it was never published
  there.** The server had the commit the workspace stood on, so no history went, and the push
  caught up with a ref that was not there: it said nothing was wrong, and no ref was made. The
  push now carries that commit alone, without contents, and the ref starts there; a ref already
  at it is still nothing to push
  (`a_push_of_history_the_repository_has_on_another_ref_starts_the_ref_there`).
- **History alone whose last commit was past 16 MiB panicked.** All of it went ahead of the push,
  as none of it fitted in the last, which then had no commit to carry: nv panicked, after the
  ref had begun. The last push carries one commit at least
  (`history_alone_whose_last_commit_is_past_a_part_ends_in_a_push_of_it`: 17,000 paths of 989
  bytes, a commit of 17.5 MB).
- **The documentation said every content was looked for before the first part went, and that a
  part carried 16 MiB of commits at most.** A content below a linked directory is looked for when
  the push that carries it is made, and a commit past 16 MiB goes alone; both are written down as
  they are (`docs/server.md`, `docs/limitations.md`), with the message of a workspace's own push
  that still says nothing was sent after history went ahead of it.

### The writers (thirty-second round)

A reviewer drove many writers and forks against one ref with a random tester whose oracle keeps
"what was" and "what was meant" after each kill (about 24,400 steps against the development
server, over 800 kills), and wrote a reproduction of each failure. No lost update and no
published markers were found.

- **A commit made after going back to a state set aside dropped out of the next `restore
  pushed`.** `restore S`, S set aside before a commit c2 was made on it, left the workspace on c2
  and said it was at S, whose line goes to c2's parent; the next `restore pushed` set S aside
  again under its old id, and c2 was in nothing it named. A restore to a state that does not
  stand on the commit the workspace stands on now leaves the workspace at a new state on that
  commit with the state's files, and says so: what is set aside next has the commit
  (`a_commit_made_after_going_back_to_a_state_set_aside_is_set_aside_with_it`).
- **Undoing a sync that finished one cut short took away what was written after the kill.** A
  sync killed once it had noted or written the ref's files, a file written after the kill, a sync
  that finished the cut-short one, and `restore before-sync`: the file was gone, kept only as
  `before-undo`, and `restore before-undo` was refused, first for the sync undone and then, once
  the ref had moved, for being from before the last catching-up. Finishing an arrival after a
  kill records what was written since, in files the arrival does not touch as well as in those it
  does, on what the workspace had, and `before-sync` goes back to that: undoing the sync keeps
  it, as undoing one not cut short keeps what was there before it
  (`undoing_a_sync_that_finished_one_cut_short_keeps_what_was_written_after_the_kill`, killed at
  `arrive-noted`, `arrive-written` and `arrive-removed`). The refusals of a state on an undone
  sync's commits say that a sync and a restore reach it only while the ref is where that sync
  left it, and name the checkout that has its files otherwise (`docs/limitations.md`).
- **A push sent again after one not heard back from was said not to be on the ref, and an undo
  was offered that forgot it.** The push sent again landed on a newer tip; the catching-up after
  it left a file with both versions, and the command said the push "is not on the ref as it was
  sent" and offered `restore before-sync`, which put the workspace back to before the landing:
  `pending` listed the commit again, and the next push said "pushed 1 commit" a second time. The
  push sent again is said as what it did, the catching-up a landing calls for keeps no undo, as
  for any push, and nothing after it goes until the file is settled
  (`a_push_heard_back_from_that_then_cannot_merge_stops_and_keeps_what_landed`). The reviewer
  read the order as a sync and then a push of the commits below the file; what was pushed is the
  push not heard back from, sent again before the sync, and what comes after the sync was never
  sent, before or after this round.
- **A refused push finished a killed sync without a word.** After a sync killed at
  `arrive-noted`, `nv push` finished it (the ref's file written, another left with both
  versions) and was then refused for markers "from the last sync". It says that it finished the
  sync, what that wrote and left, and that nothing was pushed, and exits 1 as a sync does
  (`a_push_that_finishes_a_sync_cut_short_says_what_it_wrote`).
- **A sync that finished one cut short stopped short of the tip unsaid.** It goes to where the
  ref was when the cut-short one began; where it stops there at a file with both versions (one
  the writer edited after the kill), it asks where the ref is and says how many commits it has
  past that, for `nv sync` once the file is settled and committed
  (`a_sync_that_finishes_one_cut_short_says_the_ref_has_gone_on`).
- **"nothing to push" in the command that landed the commit.** A push not heard back from, sent
  again after a sync had made its commit again on the new tip, landed and was not counted; the
  command said "nothing to push". It is counted, whichever way it lands
  (`a_push_sent_again_after_a_sync_says_it_pushed`).
- **"what is on disk is what you left there", where it was not.** A commit changed a line, an
  edit not committed put it back, and the ref changed it: the sync left the file with the ref's
  line and no markers. The outcome stands: the commit and the edit together leave the line as it
  was before the commit, so the ref's change is what was meant, and the commit, settled so, is
  dropped as empty, as Git's rebase drops it. The wording was wrong, and is what was done: the
  edit merged with the ref's change from where the file was before the commit, the ref's lines
  where the edit put back what the commit changed
  (`a_stop_whose_file_has_no_markers_does_not_say_it_has`, which had the same case and asserted
  only "no markers").

The reviewer's tester, run again on the fixes: its two traces (`t62000000`, the undo that took
away what was written after a kill, and `t64000002`, which ended with no model that agreed) replay
clean, and seeds 56000000 to 56000006 and 71000000 to 71000003, 80 steps each, pass (880 steps,
1,926 commands, 23 kills). The first run of those seeds failed at 56000006, on the fixes
themselves: "nothing was pushed", added for a push that finished a sync cut short and held its
commits back, was said too by a push from a workspace with no commit the ref lacked, whose
catching-up left an edit with both versions; the tester took it for a push, and the catching-up's
undo for one nothing had kept. Nothing was held back there, and it says "nothing to push", as any
push of nothing does
(`a_push_of_nothing_whose_catching_up_stops_says_there_was_nothing_to_push`). The notes it leaves
that are not failures are refusals its model allows, and "short of tip" where a sync finishing
one cut short now says how far the ref has gone on.

Merged with the server's refusal of a ref begun on a commit it was never given, two of the tests
above failed: the push killed before it was sent was now the one to begin the ref, with the
commit imported from Git ahead of the workspace's own, and sent again after the ref was begun by
another writer it said "pushed 2 commits" and sent the imported commit's files again. The note of
a push not heard back from says how many of its commits are that history; sent again where the
server has it, the history goes no more (the server knows a push sent again by its last commit),
and only the workspace's own commits are counted
(`a_push_sent_again_after_a_sync_says_it_pushed`, now also on the contents sent).

### Beside Git (thirty-second round)

One reviewer, beside Git, with a random tester (35,920 steps in 361 episodes, kills by SIGKILL,
SIGTERM and SIGINT) whose oracles are a twin directory where only Git is used and a model of what
`nv commit` makes (mizchi/newvcs#90). Raw Git behaved as in the twin in every comparison, and
nothing committed by either side was lost. Of three findings, three are fixed, each with a test
that failed first (`tests/colocated.rs`); what was given up is written down in
[Not done](limitations.md) and in [Git](git.md).

- **A look appended to `roots.map` at a state seen before.** After a snapshot that brought the
  files back to a state the store had (the commit's, or an earlier snapshot's), the first
  `nv status`, `nv status --unrecorded` or `nv since . base` appended 65 bytes to
  `.nv/store/roots.map`, beside Git and with none: the state's trees were in the store, so
  nothing waited to be written with its root, and the root went straight to the file, past what
  the thirty-first round made a look keep to itself. A root a look works out now waits with the
  rest of what it worked out, and is written only where the look takes something in from Git
  (`a_command_that_only_looks_leaves_the_store_byte_for_byte_at_a_state_seen_before`, beside Git
  and with no Git beside it). With no Git beside the workspace, `nv git status` and `nv git diff`
  are not looks: they set the snapshots aside, which moves where the workspace stands, and write
  the trees they work out; the limitations now say so.
- **A name nv refuses, staged in Git's index, stopped every command that records.** After
  `git reset --soft HEAD~1` of a commit that added `d/.NV` (or a 1,025-byte path), the file was
  staged; snapshot, mark, commit and restore refused it as a new file, the watcher ended as it
  started, and `nv check` said "in step". Git has it, in its index, so it is Git's, as the paths
  of a commit nv stands on have been since the thirty-first round: a look that finds such a name
  beside Git asks `git ls-files` of those paths alone and leaves out the ones Git's index has. nv
  records nothing of them, never writes or removes them, `nv commit` leaves them staged, and
  `nv status` says so; Git's commit of one is then stood on as before
  (`a_name_nv_cannot_have_staged_in_git_is_left_to_git`, for `.NV` in a subdirectory and for a
  1,025-byte path, each followed by a snapshot, a mark, a restore, the watcher, `nv commit`,
  Git's commit of the file, and its removal with `git rm --cached` and `--amend`). A file of
  such a name that Git does not have, as after `git rm --cached` and `--amend`, is still refused
  where it would be recorded; `nv status` now says so and how to get past it. `nv check`, which
  looks at no file, does not.
- **What was said after `nv commit` was killed while it prepared.** `nv check` said that
  `nv reconcile` brings Git's index up to nv's commit, where no commit was made; `nv status` said
  nothing of the lock on Git's index, though Git refused every write until it was gone; and
  `nv reconcile` removed it and said only "in step". `check` and `status` now say the lock is
  there, whether Git made the commit (and which) or none was made, and that `nv reconcile .`
  takes it away; `reconcile` says it removed it, and what of the commit
  (`what_a_killed_commit_left_is_said_as_it_is`).
- **`nv check` said "in step" while a restore cut short stopped all recording.** Found by the
  reviewer's tester run on the fixes: a restore cut by SIGTERM, and every snapshot, mark, commit
  and other restore was refused until it was finished, as designed and as `nv status` said,
  while `nv check` said only "in step". It now says what was cut short and what finishes it
  (`check_says_what_was_cut_short`).

The reviewer's tester was run on the fixes: 300 episodes (29,239 steps) with its model as given,
and 120 more (11,927 steps) with its model of `nv commit` told that a name nv refuses, staged in
Git's index, is Git's and no reason to refuse. Every episode that ended in a finding was looked
at: the model's refusal for such a staged name (11, each one passing on replay with the model
told); a lock a killed `nv commit` left taken away by the next snapshot or reconcile, which the
tester counts as a change to Git (2); and refusals of `nv commit` the model does not have, each
written down where it is made, and the same on 1b44e46 where they replay: a removal staged by the user with the
file still on disk (3), a path staged where a file became a directory (1), a restore cut short
(1, which gave the `check` change above), and a file Git's index has staged in part (1). Raw Git
behaved as in the twin in every comparison.

### The nv git twin (thirty-second round)

A reviewer ran `nv git` in a workspace with no Git beside it against real Git 2.43 in a twin
directory, with random sequences of commands in three flavours, and kept a reproduction of each
difference (mizchi/newvcs#91). What they found, each with a case or a test that failed first, or
written down where it is not fixed.

State or exit code:

- **A ref in the way of a fetch** (findings 1 and 6, case 159). Origin replaced a branch `x` with
  `x/y`, or gained `rel/1` beside a local tag `rel`: `pull` fast-forwarded and wrote the files and
  then died of the system's "File exists" (exit 128), and `fetch` said `[new branch]` of a ref it
  had not made. Each ref in the way is now said in Git's "cannot lock ref" words with its `!`
  line, the other refs are made, `fetch` exits 1 and `pull` exits 1 with nothing merged. Git's
  hint about `remote prune` is said where the ref in the way is loose to Git, not where a clone
  made it and Git keeps it packed (`.nv/git-packed`). A ref made where one under its name had
  been deleted was refused as existing: the empty directory left among the store's refs is
  removed under the refs lock.
- **Another repository's commit in a tree** (finding 2, case 160). A gitlink (mode 160000) from
  Git imported with its id and then broke `show`, `log -p`, `diff`, `status` after `rm --cached`,
  a pull that merged one, `commit --amend` and `reset --soft`, all with "a blob is missing from
  the store". It is shown as Git shows it ("Subproject commit <id>"), named by `rev-parse`, and
  "bad object" where Git has no object; a directory of its name moved or removed is handled.
  Commands nv refuses on one (`checkout <rev> -- <path>`) stay refused: written down.
- **A clone of an origin whose HEAD is detached** (finding 3) made an empty unborn `master` with
  exit 0. It is refused, with nothing made
  (`a_clone_of_a_detached_head_is_refused_and_makes_nothing`); a clone of a branch with no commit
  warns as Git does (case 161).
- **Tags of a file or a directory** (finding 4, case 162): `fsck` called a sound store corrupt and
  `show` of an annotated tag of a file died. `fsck` follows them; `show` shows the tag and the
  file; where a commit is meant they are refused
  (`a_tag_of_a_directory_is_refused_where_a_commit_is_meant`).
- **`merge` after `checkout -b` in a stopped merge** (finding 5, case 163) said "Already up to
  date" or merged over the unmerged file. Git refuses any merge while a file is unmerged (exit
  128), `status` offers no merge to abort and says how to unstage the file, and a branch made
  where HEAD is is made there, except by a quiet `checkout -b`.

Output (cases 164 to 166):

- `branch -d` named origin's branch of the deleted branch's own name, not the one it follows
  (7); a new branch's tracking line came before the files that differ (8); `push` said nothing
  (9), and says what moved, or "Everything up-to-date".
- A merge refused for a staged move named both of its paths, where Git names where it went, and
  left the directory the file left empty, which Git's setting aside and putting back removes
  (11).
- Paths written from a directory were said as typed: a path of a revision (also in `cat-file`,
  `log` and `diff`, which now say what is wrong with the path, not that it is ambiguous), and
  what `mv` refuses; an untracked directory moved is "empty" to Git, and one that would land on
  something "already exists". `add` warns of a directory its names begin with that is not
  there. With no remote, `fetch` does nothing, `pull` exits 1 and `push` 128, each in Git's
  words (13).

Written down, not changed: `tag HEAD` (10), which Git 2.43 makes and 2.56 refuses, as nv does
(case 129 needs Git 2.56); a `.gitignore` or `.gitattributes` that is a link, of which Git warns
when it enters each directory it walks and nv, which reads a directory's rules only when a path
there is matched, says nothing (12).

The twin, rerun once these were fixed, found more where the fixes had made output comparable
(cases 164 and 166 to 168): `pull` in a stopped merge fetched before its merge was refused,
where Git says before it fetches that pulling is not possible, or that the merge is not
concluded; `commit -F` with a file not there said so where Git first says a file is unmerged; a
refused `push` said nv's own words, where Git says `! [rejected]`, "fetch first" or
"non-fast-forward", and its hints; `mv` named a directory gone from disk by one of its files, and
said a file moved to its own name was in its own way, where Git says it cannot be moved into
itself; and a pull or a merge that cannot go forward said its last line without Git's hints.
Two changed more than words: a fast-forward over a staged removal of a file still on disk moved
and left the file untracked, where Git refuses to take away a file it does not track (case 165);
and in a merge, `checkout -b` of a branch that exists said the merge was in the way, where Git
says the branch exists (case 163). A pull on a branch whose branch on origin was deleted merged
with what was still here of it, where Git fetches no such ref and says so (case 168), and an
untracked file moved onto itself was "not under version control" where Git first says it cannot
be moved into itself (case 166).

The twin's reviewer's script was run for 300 sequences of 50 steps in each of its three flavours
while these were being fixed, and then for 200 in each with all of them: no difference in state
is left that the script does not already know (as `reset --hard` over an untracked file nv
refuses, `commit --amend` of nothing, and a fetch that takes a tag that points into nothing it
fetched, all written down). What is left of words: `rm` of a file with staged changes and
`blame` of a boundary commit (written down); a fetch that follows tags of a file or a directory
lists them in another order, in the column of its branches; and one sequence of flavour b in
which a merge leaves a directory empty where Git removes it, not found again by hand.

### The pull request's review, second part (thirty-second round)

An automated reviewer of the pull request that brought this round's fixes together found eight
things more. Seven were so in the code, and each is a test or a case that failed first; one was a
sentence of the documentation that said more than the code does.

- **A gitlink was found by a path Git does not take as written.** `rev-parse HEAD:/sm` and
  `HEAD:d//sub` printed the gitlink's id: the path was put in order before it was held to what a
  path after `<rev>:` may be. `HEAD:sm/` was found too, and `HEAD:a/` of a file, where a path
  ended by `/` names a directory and nothing else. Each is held to that before it is looked for,
  in one place for a gitlink and for anything else (case 170).
- **A file where a gitlink was staged or committed was taken for the gitlink.** After
  `reset --soft` between two commits with different gitlinks at one path, a file at that path was
  not read, and `commit -a` recorded the staged gitlink; one the last commit had was the same, and
  `status` showed no change of type. A file or a link there is read as any other is. `reset
  --hard` back to the gitlink, with the file there, stopped half-way at "File exists"; the file
  makes way for the directory, as a file is written over by a file (case 171).
- **`fsck` passed a branch that names a file.** Once a tag could name a file or a directory, a
  branch that did was looked through as a tag is, and nothing was said. It is said as Git says it,
  `refs/heads/<name>: not a commit`, with Git's exit for a wrong ref, 8
  (`fsck_finds_a_branch_that_names_a_file`).
- **A reset run from inside an empty gitlink's directory removed it.** Git refuses the reset,
  saying the directory is the one it is run from; nv does now, and a gitlink's directory is not
  removed from under whoever stands in it (case 172).
- **`nv reconcile` looked at Git's index lock before it waited for a publishing's step.** With
  `nv commit` killed while its step was in a pre-commit hook, reconcile said no commit was made,
  and the step went on to make one. It also did not hold the workspace: run beside a living `nv
  commit`, it read where nv stood before that commit and, once it was made, put Git back there
  (`git reflog` showed HEAD go back one commit, and forward again at the next command). It holds
  the workspace, reads it once it holds it, waits for the step, and only then looks
  (`reconcile_says_what_a_step_it_waited_for_made`).
- **A push sent again left out history the ref did not have.** Whether the server had the commit
  that history led to was asked of the repository, not of the ref. With the ref begun since on the
  first commit of the history, and the rest of it on another ref, the push sent again was refused
  as standing on an unknown base, where the push as it was sent would have landed, and the note
  that it may have landed went with the refusal. The ref is asked now; and a push sent again
  without its history and refused on its base keeps that note, since the refusal says nothing of
  the push as it was sent (`a_push_sent_again_leaves_out_only_history_the_ref_has`, with a new stop
  point, `NV_DIE_AT=push-asked-again`, and against a lying server
  `a_push_sent_again_without_its_history_and_refused_on_its_base_is_still_unheard`).
- **A finished arrival was not said when the question after it failed.** A sync or a push that
  finishes a sync cut short, and leaves a file with both versions, then asks how far the ref has
  gone on, only to say so. An answer cut short there was the command's error, after the files were
  written and the note of the arrival removed, and what it had written and left was not said. The
  question is said to have failed, and the rest as before
  (`a_finished_arrival_is_said_when_the_question_after_it_fails`).
- **The documentation said `nv push` sends a push not heard back from again first.** A sync cut
  short since comes before it, and where finishing that sync leaves a file with both versions,
  nothing is sent until the file is settled. Written down in [Not done](limitations.md).

### The practicality evaluation (thirty-second round)

Five writers on click 8.1.7 through the dev server, 15 real changes, nine runs with nv and nine
with Git (mizchi/newvcs#93). One writer renamed `_textwrap.py` to `_wrap.py` and pushed; another
had two commits not pushed, an edit of `util.py` and then one of the old name. It happened in all
nine runs.

- **A file the ref moved and a commit here edited stopped the sync.** The refused push said the
  sync would merge; the sync refused, as text that does not merge, and with the edit not
  committed it named the new name and put nothing there. Git's `pull --rebase` carries the edit
  to the new name. A sync now does where the ref moved the file without changing it: the edit is
  made at the new name, in the commit that made it, under its message, and one not committed goes
  there still not committed (`an_edit_of_a_file_the_ref_moved_goes_to_where_it_moved`,
  `an_edit_not_committed_of_a_file_the_ref_moved_goes_to_where_it_moved`). A file moved and
  edited, which Git follows by likeness, is not followed (`docs/limitations.md`).
- **The way on the refusal named folded an unrelated commit into one that said what it did not
  do.** The old name removed and committed, the sync put the three commits on the tip as one,
  "Make util return 2; Explain wrap; Take the ref's removal", which changed `util.py` only. A
  change that does not merge on the way, at a path the commits together leave as the ref has it,
  is no longer made, and a commit left with nothing is dropped and said to be: `Make util return
  2` lands alone, under its own message
  (`taking_the_ref_s_removal_drops_the_commit_that_edited_the_file_and_keeps_the_others`). Where
  commits are still made one, the message names only those that changed a path the one commit
  changes (`commits_folded_into_one_are_named_only_where_the_one_has_what_they_changed`).
- **The refused push promised a merge.** It now says the sync merges what merges as text and
  names what does not; the refusal over a file the ref removed says that a commit that changed
  nothing else is dropped with the edit, message and all.

### A test that failed once (thirty-second round)

`the_git_a_killed_step_started_is_waited_for_before_it_reads_its_index` failed once in about
sixteen runs of the whole suite, and passed every time alone. It kills the step of a commit beside
Git as soon as the step's Git is seen to run. The step noted that Git only once it had started it,
and a kill between the two left a Git nobody knew of: the next command removed the index nv had
built for it, and the Git committed the empty index, a commit that removed every file. The Git
now notes itself before it begins; until then it shares the step's lock, which the next command
waits for (`the_git_a_step_killed_before_it_noted_it_is_waited_for`, killed at that point with
`NV_DIE_AT=step-git-unnoted`).

## The thirty-third round

One reviewer, given the binary, the documentation and the use case of many writers who amend
what they pushed, on the branch that closes mizchi/newvcs#93, #94 and #95. Five findings, each
reproduced, each now a test.

- **A commit of one's own the server put on a newer tip was not counted as one's own.** A push
  that landed on a tip someone else had moved came back as a commit nv had not made, and a later
  amend of it was taken for somebody else's work to merge with. The commits a push lands are
  noted as the workspace's (`landed` in the operation log), so a commit made again in place of one
  of them is merged on what was pushed
  (`a_pushed_commit_put_on_a_newer_tip_and_made_again_is_merged_on_what_was_pushed`).
- **What a commit made again took back came back.** Where an amend took a whole file back, the
  sync merged the amend with what was pushed and the pushed version stood. The rule is now one:
  each file is merged on what was pushed, so the newer version stands, and what the commits made
  again take back is taken back, and named
  (`what_a_pushed_commit_made_again_takes_back_is_taken_back_and_said`).
- **`nv checkout` did not take an annotated tag, nor `refs/heads/<name>`.** It now looks a name up
  as an id, a ref, a tag and a branch, and peels a tag to its commit
  (`a_branch_or_tag_is_checked_out_by_its_short_name`).
- **The refused push named the wrong commit as the ref's.** It said the workspace's tip where it
  meant the ref's; it now says "The ref has" and names the commit there.
- **In a view, `origin/<ref>` after a fetch was a name Git's commands died on.** `nv git log
  origin/main` said "blob … is not in the store" and exited 128: Git's id of the fetched tip needs
  files outside the view, and nothing fetched them. `nv git` now fetches them for the ref's tip as
  it does for the workspace's own commit; the fetch itself still fetches nothing outside the view
  and names the tip by nv's id (`in_a_view_the_fetched_tip_is_logged_by_its_remote_name`).

## The thirty-fourth round

One reviewer wrote a random tester rather than scenarios: two or three writers on one ref (beside
Git, without it, and in views), at random editing, committing, pushing, syncing, fetching, and
amending or resetting commits already pushed, against an oracle of each writer's own lines and
files and of every workspace agreeing with a fresh clone at the end. 434 seeds; no panic, no
"is not in the store", no exit code outside those documented. Five findings, each reproduced.

- **A pushed commit made again without a file landed, and the file came back.** Made again in
  place of a pushed commit that added `secret`, without it, the commit touched only `f`; the
  server put it on the tip it had made again, and `secret` stayed on the ref and came back on
  disk. The refusal of a commit made again came only where the server found a clash. It now
  comes before anything is sent, wherever the ref as last seen has a commit this workspace
  pushed that it no longer stands on; the sync takes `secret` back, and names it
  (`a_pushed_commit_made_again_without_a_file_is_refused_until_synced`).
- **A refused push called another writer's commit this workspace's.** A commit of another
  writer's, reset here, was said to be one this workspace pushed and made again. Only the
  workspace's own (committed or landed here) are
  (`a_refused_push_over_another_writer_s_commit_reset_here_does_not_call_it_ours`).
- **Without Git, a commit held out of a file settled to the ref's version was pushed empty.**
  With a commit after it, `nv commit` said the settling "was committed apart" and the commit
  stayed, with nothing in it. It is dropped, as Git's rebase drops a commit left empty
  (`a_held_commit_settled_to_the_ref_s_version_under_a_later_one_is_dropped`).
- **Beside Git, the same settling had no way on.** The amend or commit advised was refused by
  Git as empty, and the push kept advising it. Where every file held out is settled to what the
  ref has and the commit has nothing else, the way on said is `git rebase --onto <c>~1 <c>`,
  which drops it (`beside_git_a_held_commit_settled_to_the_ref_s_version_has_a_way_on`).
- **In a view, a soft reset and a commit removed a file outside the view.** What the reset
  moved outside the view went into the index, which no file on that disk could answer for: the
  next commit removed `d2/g`, and every sync after it was refused as text that does not merge.
  The index of a view now learns nothing outside it, and a reset that keeps the files and would
  move anything outside the view is refused, exit 125, nothing moved; a hard reset is done
  (`in_a_view_a_reset_never_takes_what_is_outside_it_for_gone`, `docs/limitations.md`).

## The thirty-fifth round

A reviewer given the build of the thirty-fourth round wrote a random tester of its own (writers
without Git, beside Git, in views and in forks, against a model of each writer's committed and
uncommitted lines), and turned what it found into scripts. Four findings, each reproduced.

- **A refused push took the workspace's view of the ref backwards, and the next push landed.**
  The refusal of a pushed commit made again (thirty-fourth round) came after the workspace had
  asked where it stands; asked, it found the commit below the one made again, and kept it. A
  second `nv push` then passed the refusal, and the commit made again landed on the one it was
  made in place of, the file it took out still on the ref; `restore pushed` and `since pushed`
  went to the commit below too. The refusal now comes before the workspace asks, and nothing
  of what it knows moves (`a_pushed_commit_made_again_without_a_file_is_refused_until_synced`).
- **A fork's commits after one its parent rebuilt and pushed were dropped.** Forked while its
  parent held an unpushed commit, the fork removed a file that commit added, and took back an
  edit of it, and committed. The parent's sync put the commit on a newer tip, merging a file,
  and pushed it. The fork's sync did not know the commit on the ref for the one it held, merged
  its commits on the point before both, and dropped them as what the ref already had: the file
  came back on disk and stayed on the ref. A commit the ref has with the same header and
  message, each change made as it was, merged with what the tip had there (every line it added
  still there), or left out where the tip had it already, is now known for the one the
  workspace holds, and what came after it is put on the ref
  (`a_fork_s_commit_after_one_its_parent_rebuilt_and_pushed_is_kept`).
- **Beside Git, a state `restore pushed` set aside came back without its commits.** Git stays
  on the pushed commit, and the commits come back as uncommitted changes, or the restore is
  refused where one of them was made again in place of a pushed one. Not changed: where Git
  stands is Git's to say. Written down, with the `git reset` that goes back
  (`docs/limitations.md`).
- **In a view, a committed edit of a file the ref moved out of the view was told "removed".**
  The same edit uncommitted was told where the file went. Where it went is found from what the
  file was where the two last agreed as well as from what was committed here
  (`in_a_view_a_committed_edit_of_a_file_moved_out_is_told_where_it_went`).

## The thirty-sixth round

A reviewer wrote a random tester of three to five writers on one ref (without Git, beside Git,
views, and forks of each), weighted towards kills mid-command followed by edits, removals and
renames before anything finished what was cut short, against a model of each writer's lines.
820 seeds: about 4,000 pushes, 1,100 clashes, 1,560 kills, 4,800 renames, 1,100 forks. No
panic, no "is not in the store", no exit code outside those documented, `nv verify` never
failed. Four findings, each reproduced.

- **A file removed while a sync was cut short took the ref's edit of it off the ref.** Killed
  before it wrote the ref's version, the sync was finished after the writer removed or renamed
  the file; the removal was taken for the writer's word, nothing was said, and the next commit
  and push removed another writer's line. Not cut short, the same removal is refused as a clash.
  The ref's version is now put back, and named; removing it again is the writer's to do
  (`a_file_removed_while_a_sync_is_cut_short_is_put_back_as_the_ref_has_it_and_named`). The
  thirteenth round's test of the same removal, which asked only that the workspace not be wedged
  and took the removal for the writer's, now asks for this. A directory or link made in the
  file's place still stands, unnamed (`docs/limitations.md`).
- **Beside Git, a file settled to the ref's version in a held commit with more in it had no way
  on.** The commit advised was refused by Git as empty, every time. A file settled to what the
  held commit has already needs nothing more of it, and the push goes
  (`beside_git_a_file_settled_to_what_its_held_commit_has_needs_no_commit`).
- **A setting aside finished after an edit named a state without what it set aside.** The state
  named had the edit made after the kill on top of what had been written; the uncommitted edit it
  was asked to set aside was only in the state below it. Both are named
  (`a_setting_aside_finished_after_an_edit_names_what_it_set_aside_too`).
- **In a view, an edit made while a sync was cut short, of a file the ref moved out of the
  view, was told the file was removed.** Where it went is said, and that an edit of a file moved
  is made again where it went
  (`in_a_view_an_edit_made_while_a_sync_was_cut_short_is_told_where_its_file_went`).

## The thirty-seventh round

One reviewer was given the server's address and the documentation, and nothing else; it worked
the wire format out from the answers and sent about 3,500 requests. Keys, reads across
repositories, names, folding, links, headers, compressed frames, refs and repeated pushes all
held. Four findings:

- **On a ref started on another ref's commit, a union push was merged on the base and rules the
  pusher stated.** A base with another writer's line in it dropped that line, and rules the ref
  never had merged where Git conflicts; on `main` both were refused. Since the thirty-first round
  every ref begins on a commit a ref of the repository has, so the server can say what was there,
  and now does, through the commit the ref was started on (`server/test/refs.test.ts`: a union
  push to a ref started on another ref's commit is merged on that commit's base and rules).
- **`adopt/trees` took a file entry naming a directory for a content it held.** Nothing was said
  to be missing; the push that set the directory was still refused. It is refused at the adoption
  now (`server/test/worker.test.ts`).
- **The time an upload of a megabyte or more takes says whether another repository holds it.**
  Contents are stored once for every repository; the writer must already have the bytes. Left as
  it is (`docs/limitations.md`).
- **On the local stack, a request with no key and a body said but not sent was held 15 s and
  answered with vite's error page.** The dev proxy, not the Worker (`docs/limitations.md`).

Another reviewer wrote a random tester beside Git, with a Git twin in another directory as its
oracle: about 650 seeds of 100 to 120 steps, 9,440 raw Git commands, 1,989 `nv commit`s, 1,574
syncs, 1,190 pushes and 155 kills. Every `nv commit` gave Git's commit id, index, status and files;
418 commits Git's hooks refused were refused alike; every restore gave the mark's files without
touching Git. Six findings:

- **A sync or push while Git was stopped in a cherry-pick, merge or revert wrote the ref's files.**
  It refused only when it came to move Git; once the stop was concluded, another writer's files
  were changes of this writer's, and the next `nv commit` published them as such. It is refused
  before anything is touched, as `git pull` is
  (`beside_git_a_sync_while_git_is_stopped_in_a_pick_or_merge_touches_nothing`).
- **Git's cleaning after a sync killed before Git was brought along took another writer's work off
  the ref.** Git showed what came as uncommitted changes; `git checkout -- .`, `git reset --hard`
  or `git clean` took them back, and the next command brought Git to the ref's commit without
  them, for the next commit to remove. What came and is back byte for byte as it was is put back
  as the ref has it, and named (`beside_git_files_of_a_killed_sync_discarded_with_git_are_put_back_and_named`).
- **The watcher moved Git's branch by itself**, at the next write after a sync cut short: under
  whatever Git command was running. The watcher and the hook after a tool's write take in what
  Git did and never move Git (`beside_git_a_watcher_does_not_move_gits_branch`).
- **A sync dropped commits `git pull --rebase` keeps**: one made with `--allow-empty`, and a
  commit and its revert when they were all there was. Each is made again on the tip
  (`beside_git_a_sync_keeps_commits_git_s_rebase_keeps`).
- **After a push not heard back from, a sync offered `before-sync`, which was then refused.** It
  says that it undoes the sync once the push is heard back from
  (`beside_git_a_sync_after_an_unheard_push_does_not_offer_what_is_refused`).
- **In a clean adopted directory `git stash push --all` saved an empty entry**, for `.nv/.git`.
  Nothing is lost; written down (`docs/limitations.md`).

## The thirty-eighth round

One reviewer wrote a random tester of many writers on one ref (clones, forks, views, kills), with
a model of what each writer committed as its oracle: 240 seeds. Five findings:

- **A fork that set its parent's commit aside took it off the ref.** The fork held a commit its
  parent had not pushed, set it aside (`nv restore <fork> pushed`, or `nv git reset --hard
  HEAD~1`), and the parent pushed it; the fork's next commit, of another file, was put on the ref
  as made on that commit and removed its line, exit 0. The fork's log is its parent's up to the
  fork and said it made the commit; a commit made again took back what commits of its own on the
  ref changed. What counts now is what this workspace sent in a push since it was forked: a push
  notes its commits in the log before it sends them, and a fork notes where its own log begins
  (`a_fork_that_set_its_parents_commit_aside_does_not_undo_it_on_the_ref`, the parent setting it
  aside and the fork pushing it as well).
- **Settling took a change not committed into the commit made again.** A file whose commit
  clashed with the ref's, with an edit not committed elsewhere in it, was left with both versions,
  the workspace's being the file with the edit; `nv commit <dir>` put the edit into the settled
  commit, in a fork under the parent's name. Such a sync is refused with nothing touched, as Git's
  `pull --rebase` is; once committed, the edit is a commit of its own
  (`a_sync_leaves_no_edit_not_committed_for_a_settled_commit_to_take_in`; the sixteenth round's
  `a_stop_whose_file_has_no_markers_does_not_say_it_has` is refused the same way now).
- **A commit whose changes the ref had already, built on by another, was merged again.** Two
  writers made the same edit; one built on it and synced: a removal was refused and an appended
  line was put between markers, where Git's rebase drops the commit whose patch is upstream. A
  commit of someone else's that made the very changes one of this workspace's made is taken for
  what the ref has of it; only one with its message says a push of its own landed
  (`a_commit_the_ref_has_the_changes_of_already_is_not_merged_again`).
- **A view stuck on a file moved out of it.** Told to make the edit again where the ref has the
  file, which the view does not have, it went on being refused. The sync says the way a view has:
  set the work aside and make the edit in a clone of the directory the file went to
  (`a_view_told_its_file_moved_out_of_it_is_given_a_way_on_it_can_take`). Following the move into
  a path the view does not have is left (`docs/limitations.md`).
- **A large file sent again on every push that is refused**, and on the one that landed: 6 MB
  four times. A large file the repository took is noted, and not sent to it again; a note the
  repository does not bear out costs one refused push and is dropped
  (`a_large_file_the_server_took_is_not_sent_again`,
  `a_note_of_a_large_file_the_repository_lacks_costs_one_refusal`).

Another reviewer ran a random tester of `nv git` with no Git beside it against a Git twin: 1,038
seeds, 99,928 steps. No data was lost and every commit id agreed. Findings:

- **`restore .` judged the files by the attributes it was replacing.** A file the old rules
  called clean was left with CRLF, and nv's own status then called it modified. An attributes file
  put back is written first and the rest looked at again (case 173).
- **`reset --hard` removed a directory the user's `rm` had left empty.** Git removes only the
  directories its own removals empty, and so does nv (case 174).
- **A switch over a file staged in a directory where the commit has a file called it
  untracked.** Git switches and drops it; nv refuses, and says it is staged
  (`a_switch_over_a_staged_file_names_it_staged`).
- `<rev>:..` from a subdirectory, two line-ending warnings, and six wordings: written down
  (`docs/limitations.md`).

## The thirty-ninth round

One reviewer was given the server's address and a key, and nothing else. It built the protocol
from what a client sends, through a proxy of its own, and sent what a client never would. Three
findings:

- **A push carried any number of contents its commits did not name.** One commit of one path and
  200,000 tiny contents, in 2.6 MB: each was hashed and kept, readable by id, while another
  repository's requests waited 6.2 s; at 420,000 the runtime failed after 4.7 s, with the pack
  written. A push now carries no more contents than its commits name, its statement of union paths
  names, and the directories it sets whole hold, counted before any is hashed (413); where it sets
  no directory whole, a content none of them names is refused before the bucket is written
  (`a push carries only contents its commits name, refused before any is hashed`,
  `server/test/refusals.test.ts`).
- **A push without `after` was answered with nothing the pusher missed.** That is what it asks
  for: the server does not know where such a pusher stands. Written down in
  [`docs/server.md`](server.md); the client always sends it.
- **A submodule at the all-zero id, and mode 100664, were taken**, and the export warns under
  `git fsck`. Git's own history has both, and every imported commit gives back its Git id: written
  down (`docs/limitations.md`).

The rest held: kinds of object taken for one another, a ref given two lines, history the
repository never had, reads across repositories, replays and races of pushes, forged union rules,
framing, headers, paths at 1,024 bytes through a link, ref names, and keys taken back mid-body.

Another reviewer wrote a random tester beside Git, with a twin directory of plain Git as its
oracle: about 1,100 seeds of 60 to 120 steps, a watcher in some, one mutating command in eight
killed. No commit or file was lost, 1,946 commits of nv's had the twin's Git id, Git's view always
matched the twin's, and no command hung. Two findings:

- **`nv since` answered two ways for the same files.** A file a snapshot recorded and nothing
  committed, that a rule then left out, was unchanged until a snapshot let go of it, and removed
  after. It is removed either way
  (`since_says_of_a_file_the_rules_now_leave_out_what_the_next_snapshot_does`).
- **`nv status --unrecorded` listed a removal no write made.** With a watcher that had kept up,
  `git rm --cached` of a file a rule leaves out was listed as unrecorded. What Git's index lets
  go of is not a write anyone missed; `nv status` and `nv commit` still have it
  (`a_removal_from_gits_index_is_not_a_write_the_watcher_missed`).

CI found case 173 of the round before flaky: a second that began between `git add` and the
writing of Git's index left Git trusting the file's time where nv looked at it again. The case
now gives the file a time after the index's, so that both look again.

## The fortieth round

A reviewer wrote a random tester of many writers against the dev server: workspaces sharing a
ref, each committing, syncing, pushing and restoring, with some commands killed, and a model of
which lines each writer had made as its oracle. Two findings:

- **A sync killed while it wrote a file with both versions left the file empty or cut short.**
  The sync that finished the arrival took that file for the writer's own edit, and the line the
  workspace had committed was gone. The file is written under a temporary name and renamed into
  place, as every other file is
  (`a_sync_killed_while_it_writes_both_versions_leaves_no_file_half_written`).
- **A sync merged a file moved on one side and removed, or moved elsewhere, on the other.** A
  removal here was taken for the ref's own once the ref had moved the file, and dropped; a
  removal on the ref met by a move here, or two moves, kept one side. Git's rebase stops there,
  and `nv git merge` already refused; a sync now refuses too, with nothing touched, naming the
  path and what each side did
  (`a_sync_refuses_a_file_moved_on_one_side_and_removed_or_moved_elsewhere_on_the_other`).
  A move is a file of the same content: one edited as it moved is not seen as a move
  (`docs/limitations.md`).

Another reviewer wrote a random tester of `nv git` with a twin directory of plain Git as its
oracle: about 3,800 seeds and 160,000 steps of edits, line endings and attributes, merges,
switches, resets, moves and removals, with both outputs, the index and every byte on disk
compared. Seven findings, each now a case that failed first:

- **`commit -a` and `add <dir>` read the rules of a `.gitattributes` already removed.** Git
  stages in its index's order, so a removed rules file is out of its index before the files
  after it are read, while a directory's rules read for an earlier file are kept for the rest of
  that directory. nv read them all by the rules as they stood before; the commit had another id
  (case 175). A file whose times leave Git in doubt has its rules read before anything is
  staged; nv does not follow that ([`docs/git.md`](git.md)).
- **A conflict the merge cannot settle line by line rewrote ours.** Git leaves a binary or
  `-merge` file as it is on disk when the merge keeps ours; nv wrote ours back, with the line
  endings the rules gave it then, or over a removal not staged (case 176).
- **`checkout` in a merge whose files are all settled was refused**, in `switch`'s words, and a
  later commit was a merge commit. Git goes, carrying what is staged, and leaves the merge
  behind. `commit -a` after that, with a file still unmerged, now stages it and commits (case 177).
- **A file gone from the disk and still in the index left its directories behind** when a
  switch or `reset --hard` took the entry out: Git removes the directories it empties (case 178).
- **`reset --hard` left a file the index had let go of with LF** where the commit's content,
  written by the rules, has CRLF: Git writes it again (case 179).
- **A merge that stopped on `.gitattributes` itself wrote the files it brought by the rules on
  disk before the merge.** Git writes the rules file, markers and all, and reads it (case 180).
- **`rm` of an unmerged file said it once.** Git says it once for each entry its index has of
  the file where a directory named it, and once where the file was named itself (case 181).

Not followed: `switch` listing a file it had just written as modified, which Git itself does in
some runs and not others, by the second the file was written in; and the wording of three
messages on stderr (a failed `mv`, an attribute name Git rejects, line-ending warnings), which
`docs/limitations.md` already says may differ.

## The forty-first round

A reviewer wrote a random tester of one workspace and a fork of it with no Git beside them,
pushing and syncing on the dev server: files of every kind written, moved and swapped,
recorded by every means nv has, restored to marks, ids, `pushed` and `before-sync`, the watcher
started and killed, and every recording command killed at 0.5 to 40 ms. Its oracle was a map of
every state's id to the files on disk when it was recorded. 2,106 seeds and about 163,000
steps: nothing hung, `nv verify` never failed, no state checked out wrong, no kill left a file
neither old nor new, and the watcher missed no write. Two findings:

- **A restore of a mark took the workspace off a commit it had pushed since, unsaid.** A mark
  made on a commit that `restore pushed` then set aside, restored after another commit was
  pushed: the workspace went back to standing on the commit set aside, the next push was
  refused, and the sync after it published the pushed commit's undoing under the other's
  message. A restore no longer takes the workspace off what it pushed: it stays on it, with the
  state's files on top, uncommitted, as a restore of any state from before that push does
  (`a_restore_does_not_take_the_workspace_off_a_commit_it_pushed`).
- **Finishing a restore cut short named nothing it left.** A file removed, or a new one made,
  after the kill, where the restore had nothing to write, stayed as it was (recorded, in the
  state the restore keeps) and the restore said only that it was done. It now names each, and
  the state that has them (`a_restore_cut_short_names_what_it_leaves_as_it_is`).

Another reviewer wrote a random tester beside Git with a twin of plain Git as its oracle: a
person's Git (commits, amends, resets, switches, merges, rebases, cherry-picks and reverts left
stopped and continued, stashes, moves and removals) and an agent's nv interleaved, nv's commands
killed at 2 to 120 ms, with `core.fileMode=false`, `core.autocrlf=input` and hooks in some
seeds. About 1,700 seeds and 120,000 steps: Git's commit ids, refs, index and files matched the
twin's, `git fsck` was clean, no commit was lost, and every state nv named gave back its files.
Findings:

- **With something staged by the person, a pre-commit hook's changes were not in Git's index
  after `nv commit`.** The commit is then one of some paths (`git commit --only`), and Git puts
  those paths in the index as the files were before the hook, committing what the hook added
  again from an index of its own. The commit and the files had the hook's formatting and the
  index did not, so the next commit made without the hook took it back out. nv's own paths that
  differ from the commit in the index Git leaves are now brought up to the commit, as after a
  `git commit` the person ran
  (`what_a_hook_staged_in_a_commit_of_some_paths_is_in_gits_index`).
- **The `nv checkout` that a refused restore offers writes a file's line endings as stored**,
  where `restore` writes those it was recorded with under `core.autocrlf=input`. Which bytes a
  file was recorded from is the workspace's note, and a checkout is of a store: written down
  (`docs/limitations.md`).
- Two differences under `core.autocrlf` (a commit refusing a file as staged in part, and `since`
  listing a file a restore then wrote with the same bytes) were seen once each, after a kill,
  and did not come again on rerunning the seed.

## The forty-second round

One reviewer was given the server's address and a key, and nothing else, and built a client from
what went over the wire. Nothing of one repository reached another, no ref went back, no
writer's commit was lost, nothing was stored that a client could not decode, and no request did
work out of proportion to what was sent. What it found, and why it stands:

- **A NUL byte in a commit's message, and a link at `.gitattributes`, `.gitignore` or `.mailmap`,
  are taken.** `.gitmodules` as a link, or as a directory, is refused, as Git's fsck refuses it.
  These four are warnings to Git's fsck (`nulInCommit`, `gitattributesSymlink`,
  `gitignoreSymlink`, `mailmapSymlink`), which a Git server checking objects takes by default,
  and histories have them: refused, such a history could not be pushed, and every imported
  commit has to give back its Git id. Neither side follows such a link: with `.gitattributes`
  and `.gitignore` links to rules outside the workspace, `nv git add -A` stages as Git does,
  by none of those rules (checked again on this build).
- **Paths in a push's statement of union rules are not checked where no merge is needed.** Where
  one is, every made-up or escaping path the reviewer tried was refused (409 or 400); where none
  is, the statement is not read.
- **The dev server's front end** (not the Worker) holds a request that announces a body and
  sends none for 15 s, and answers 500 with a page naming where it is installed; and
  `PUT objects/<id>` takes a body of any length, hashed as it streams (memory stayed under
  256 MB at 600 MB sent, and a body that is not its id is refused at its end): its cost is what
  is sent.

Another wrote a random tester of many writers against the dev server, with a model of what each
writer committed as its oracle, and ran 1,401 seeds, and 68 runs of writers pushing to one ref at
once with commands killed at random and then finished. No writer's committed work was lost: every
line of every push that was taken was on the ref at the end. It found two things, each fixed with a test that failed first:

- **A commit a sync brought could not be checked out by its Git id.** `nv checkout <store> <40
  digits>` said "unknown revision" until an `nv git` command had derived the Git ids of what the
  sync brought. It now derives the ids of what the store's refs reach and has none yet, which
  costs the commits with none.
- **A conflict settled to the ref's version was advised `git commit`**, which has nothing to
  commit there. It is now advised what completes the settling and drops the commit left empty:
  `nv commit <dir>`, or `git rebase --continue`.

## The forty-third round

This round broke the run of rounds that lost nothing a writer committed.

One reviewer wrote a random tester of views, links and forks, with a model of each workspace's
files as its oracle: 2,074 seeds, about 141,000 commands, 5,848 of them killed and then
finished. Each finding was fixed with a test that failed first:

- **A sync dropped a removal committed after commits the ref had made again.** A fork (or a
  rebuild) pushed a workspace's earlier commits; the workspace's own sync then took the ref's
  copies for someone else's, and its later commit that removed a file came out of the fold
  with the file back. An edit in the same place clashed with itself. A path the ref has as one
  of the workspace's own commits set it is now the workspace's, and its later change stands.
- **In a view, a look in Git's terms made the next commit remove `nv.links`** (and `unlink`
  remove every link): paths outside the view were put in the index the look built, and the
  commit found no file there. They are left out of it.
- **Two commits, one a link, were made one by a sync**, though nothing clashed, and a fork that
  held them could then not take its parent's pushed commits for its own: its push was refused
  and its sync left the edit with both versions. A directory set whole is now made again as it
  was set, where the tip has what was below it; one the ref changed too still makes them one.
- **`nv links` failed in a view** ("nv.links is not in the store"): the view's clone fetched no
  content outside it. The list of links is fetched with every view, and not written to its
  files. It also **failed where a link had become a file**, saying nothing of the others: such
  a link is listed as changed here, and `--update` says so. And it **wrote the latest state's
  trees into the store**: it now only looks.
- **`nv checkout` took any directory for a view** (`./a`, `a//s`, `../x`, `.nv`) and made an
  empty workspace, exit 0. A view's directories are held to what a tree may have, as `nv
  clone`'s were, before anything is made.

Another wrote a random tester of `nv git` against real Git in a twin directory: about 2,730
seeds and 130,000 operations. Each finding was fixed with a test or a case that failed first,
or is written down:

- **A file recorded by a snapshot, then ignored before anything added it, was published** (a
  `.env` among them). To Git it is an ignored file nobody added; `nv commit` now leaves it out.
  The eighth round's test of the same steps had it published both with a look and without; it
  is now left out both ways. **A file staged and then ignored was dropped**, and a move staged
  to an ignored name took the file off the branch: what is staged is committed, as Git commits
  it.
- **A file recorded before `.gitattributes` changed was committed as recorded**, CRLF and all;
  it is read again under the attributes as they are.
- **`nv commit` during a stopped `nv git merge` made a commit of one parent** and left the merge
  open. It is refused, with the ways on.
- **`nv commit` with nothing to commit left the staging behind**, and the next `git commit`
  emptied the tree by it. The staging is spent, as after a commit.
- **`git rm -f` and `git merge --abort` threw away edits nothing had recorded.** What they
  discard is recorded first, as `restore` records what it writes over.
- Differences from Git: control characters in names were quoted in octal where Git writes `\a
  \b \v \f \r` (case 182); `reset HEAD <path>` before the first commit unstaged, where Git exits
  128 (183); `config` of the keys `git init` writes answered nothing (184); of `--ff`, `--no-ff`
  and `--ff-only` the first given held, where Git takes the last (185); `diff HEAD -- .` in a
  directory that had replaced a file listed the file, and `ls-tree -r <rev> d/` was refused by
  what is on disk (186); short ids had seven characters where Git prints eight from 16,384
  objects on.
- What stands: renames paired where the tester's Git 2.43 does not pair them, and blame's
  eighth character, are Git 2.56's (case 187 is checked against 2.56 on macOS); the hint lines
  of an invalid branch name are 2.56's too. A push to a checked-out branch ignores
  `receive.denyCurrentBranch`, `nv commit` keeps a message's blank lines, and `log -p`,
  `log --stat` and `diff` of distant commits take about twice Git's time on 20,000 files:
  [limitations](limitations.md).

Cases 175 to 181 had been written and never added to the list the check runs; they are now, and
pass.

## The forty-fourth round

Two random testers with oracles of their own, on c1af1ca. One drove writers on a server with
views, links, forks, `rebuild`, kills and five writers at once, and checked a fresh clone of
the ref after every push (582 seeds, 142,833 commands, 6,436 kills). The other kept an adopted
repository beside a twin driven by plain Git, with line-ending rules, filters, hooks and a
watcher, and compared everything after each step (800 seeds, 71,401 steps, 1,582 kills of nv
and 207 of Git).

- **A view's sync dropped its own lines of `nv.links`.** A view without `nv.links` on its disk
  linked a directory (or followed one with `links --update`) and committed; another writer
  linked one beside it. The two lists were merged as text, the neighbouring lines clashed, and
  a file left with both versions outside the view was simply dropped from the view's commit:
  the directory stayed on the ref with no line, or the line named the old commit. `nv.links` is
  now merged line by line, by path; and a file outside the view that cannot be merged refuses
  the sync, its side kept.
- **A fork lost a removal of a linked directory.** A fork made its parent's commits again as
  one (or the parent did, and pushed), then took the link back; the sync took the directory on
  the ref for someone else's and kept it. A directory set whole that one of the workspace's own
  commits had, as the ref has it, is the workspace's own work now, as a file was since the
  forty-third round.
- **A restore kept a file's line endings in name only.** Under `core.autocrlf=input`, a file
  whose line endings alone changed is the same content, and no look records it; the restore
  wrote over it, said it kept what was on disk, and the state given back had LF. The bytes are
  now noted before the file is written over.
- **The safe range** ([trying nv](trial.md)): `nv safe on`, or `NV_SAFE=1`, refuses views,
  links and a fork of commits not pushed, where these rounds still find losses, before
  anything is written.
- What stands, in [limitations](limitations.md) and `TODO.md`: a restore over 10,000 files
  takes about twice Git's time and more under load, one `fdatasync` a file; a restore round
  trip can leave an ignored file behind; a view's clone killed in its first milliseconds is
  not finished by the next; four wordings.

## The forty-fifth round

The first round kept to the safe range (`NV_SAFE=1`, [trying nv](trial.md)), on 4bb5164.
Beside Git, against a twin driven by plain Git: 396 seeds, 26,815 steps, 1,127 kills of nv and
163 of Git, with line-ending rules, filters, hooks and a watcher varied per seed.

- **A restore's kept state gave back LF where Git had written CRLF** (`core.autocrlf=true`,
  `* text=auto`). nv had noted that it recorded the file with LF; Git wrote it again with CRLF,
  the same content; the restore wrote over it, and the state it said it kept took the note's
  LF. A note the file on disk no longer matches is now taken back before the file is written
  over. The reviewer reduced the seed to six commands: the note has to come from `nv commit`,
  Git has to write the same content again (`reset --hard`), and the disk has to differ from the
  last recorded state so that the restore keeps something. The test
  (`a_restore_does_not_keep_line_endings_the_file_no_longer_has`) is those commands, and gives
  LF without the fix.
- Going back where line endings are converted is now outside the safe range: two rounds in a
  row found losses there.
- Many writers, against a model of every world the runs allow: 1,478 seeds, about 317,000
  commands, 6,567 kills, 33,775 pushes (4,977 accepted), 2,897 rounds of concurrent pushes, and
  a fresh clone checked against the model after every push. No accepted push lost or changed
  work, and `nv verify` was clean throughout.
- **A `nv git commit -a` killed before its commit left what `-a` staged staged**, and the next
  commit, of one new file, published them under its own message. Git stages `-a`'s files in an
  index of its own, which a kill leaves behind. nv now notes the staging as it was, with the
  commit it was on, before `-a` stages anything; the next command to hold the workspace puts it
  back unless the commit was made (`a_commit_all_killed_before_its_commit_leaves_the_staging_as_it_was`).
- A push with nothing to send that caught up still leaves a `before-sync`; nothing is lost, and
  it stays in the TODO with the wording items.
- What stands, in [limitations](limitations.md): after `nv commit` beside Git, Git's index keeps
  the old size of a file whose line endings alone changed; a file not read since a rule of
  `.gitattributes` was taken away is not read again. `nv status` was level with `git status`
  on 21,000 files under a load of 6 on 4 cores (35.8 ms against 34.4 with hyperfine), where it
  has to stay ahead: within the noise, and to be measured again on a quiet machine.

## The forty-sixth round

Kept to the safe range (`NV_SAFE=1`), on 7e5c0ce, with three random testers, each with an
oracle of its own.

- **Many writers**, against a model of tokens: 255 seeds, 114,403 commands, 4,671 kills,
  13,566 pushes (5,243 accepted), 2,670 rounds of concurrent commands.
  - **What `nv git` had staged was not seen by `--recorded` or `--tracked`.** After
    `nv git mv a.txt b.txt` (or `git add` of a new file), `nv commit --recorded` or `--tracked`
    published the removal of `a.txt` and nothing of `b.txt`, and dropped the staging: pushed,
    the content was gone from the ref. What is staged now counts as reported, for both
    (`what_nv_git_staged_is_looked_at_by_recorded_and_tracked`).
  - **A restore left the staging of the files it wrote**, and the next commit published what
    had been staged before it. A restore now lets go of what was staged at the paths it writes
    (`a_restore_lets_go_of_what_was_staged_of_the_files_it_writes`).
  - **`mark --recorded` after a sync that clashed left out the files the sync wrote with both
    versions.** A sync now reports them as written
    (`a_mark_recorded_after_a_sync_that_clashed_has_what_the_sync_wrote`).
  - Not explained, and not made again by two scripts of 60 to 80 kills of syncs each: after a concurrent sync was
    killed, a file held only its first line (seed 223). It is in the TODO.
- **Beside Git**, against a twin driven by plain Git: about 850 seeds, 64,000 steps, 1,450
  kills of nv and 110 of Git.
  - **A state recorded while a rule converted line endings, restored after the rule was gone,
    gave back other bytes.** Where the safe range is on, a workspace now notes
    (`.nv/converted-once`) that it recorded under a conversion, and its restores are refused
    from then on.
  - **Rules in the user's attributes file (`core.attributesFile`, or the default under
    `$XDG_CONFIG_HOME`) and in the `.gitattributes` of directories below the top were not seen**
    by the refusal; nor were `working-tree-encoding`, `filter` and `ident`. They are now
    (`a_restore_where_line_endings_are_or_were_converted_is_outside_the_safe_range`).
- **Snapshots and restores**, against a model of states: 2,106 seeds, about 163,000 steps;
  scripts that killed 750 restores, 1,700 checkouts, and made 40 forks during restores.
  - **A restore killed while it made a link of a directory could not be finished**: the next
    restore found the link in its way and refused, about a third of the time in trees with many
    such changes. A link the restore itself made, at the path and pointing where the state says,
    is now taken as written
    (`a_restore_that_made_a_link_of_a_directory_is_finished_and_looks_at_links_not_through_them`).
  - **Looking for untracked files in a restore's way went on through a link** to the directory
    beyond it, outside the workspace. It now stops at the first parent that is not a directory
    (the same test).
  - **A fork made during a restore logged the other state**: its files were one state, its log's
    `fork <id>` the state before or after. The fork read where the workspace stood before it had
    the workspace's lock; it reads it with the lock now
    (`a_fork_made_while_a_restore_runs_logs_the_state_it_copied`).
  - **A ready tree of the store had some of its files.** The store keeps the newest two whole
    trees ready to clone, and removed an older one where it stood: killed half-way, the tree
    stayed under its name with its index, and every checkout of it after had some of its files
    (2,536 of 3,000, once in 85 kills of a script with the old build; none in 60 with the new,
    which is too few to tell the two apart: the kill point is what the test fixes).
    A tree is now taken away by moving its index aside, then the tree, and only then removing
    them; a checkout checks after its clone that the tree it cloned is still there, the same
    directory with its index, and builds it again if not
    (`a_checkout_after_a_ready_tree_was_retired_half_way_is_whole`). The trees were also kept
    by the wrong time: a tree cloned from another had that one's, so the one taken away was not
    the oldest. A tree has the time it was built now.
- A push with nothing to send that only caught up is undone as a sync, with `before-sync`
  (`a_push_with_nothing_to_send_that_caught_up_is_undone_as_a_sync`).

## The forty-seventh round

Kept to the safe range, on 6bd5c62, with the same three random testers as the forty-sixth.

- **Many writers**, against a model of tokens: 126 seeds, about 100,000 commands, 4,100 kills,
  6,550 pushes (3,890 accepted) and 4,000 fresh clones checked against the model, with scripts
  for concurrent syncs killed (seed 223 of the last round was not made again in 180 kills),
  forks sharing a store's logs, and `before-sync` of killed syncs. Nothing was found.
- **Beside Git**, against Git and a model of states: about 177 seeds, 20,000 steps, 470 kills of
  nv and 70 of Git.
  - **A state recorded under a conversion by the hook, the watcher, `checkpoint` or `adopt`
    noted nothing**, and a restore to it once nothing converted gave LF where the file had
    CRLF, inside the safe range. The note is now written where the workspace logs any state it
    recorded, and at `adopt`
    (`a_state_recorded_under_a_conversion_by_any_command_makes_restores_outside_the_safe_range`).
  - Beside Git, `nv commit --recorded` after `git mv a.txt c.txt` with `a.txt` reported published
    the removal and left `c.txt` staged. This is `git commit --only`, and the user's staging is
    the user's ("What must hold"): two earlier rounds' tests hold it. It is in the limitations,
    not changed.
  - `~0` after a restore is not the state the last snapshot recorded; nothing is lost. In the
    TODO.
- **Snapshots, restores, checkouts and forks**, against a model of states: 252 seeds, 44,049
  steps, 98,179 commands, 4,693 kills, 13,827 checkouts (3,395 in pairs at once), 1,168 forks.
  - **A ready tree was named before its tree was in the store.** A checkout put the copy of a
    tree under the tree's id, and wrote the tree to the store after: killed in between, or
    looked at by another checkout or `nv verify` in between, the copy named a tree no store had,
    and every checkout built from it, and `verify`, failed until something wrote that tree (5 of
    5 seeds with a kill; 16 of 100 checkouts at once with none). The store is written first now;
    a copy an earlier build left that way is not built on, and `verify` takes it away
    (`a_ready_tree_is_named_only_once_its_tree_is_in_the_store`). The reviewer's scripts gave
    0 of 110 after.
  - A snapshot killed after it logged its state and before the workspace stood on it leaves the
    log a state ahead; the next snapshot records the same state, and nothing is lost. The log is
    written first on purpose ("a state is logged before anything names it").

## The forty-eighth round

Kept to the safe range, on 796b7f3, with the same three random testers as the forty-seventh.

- **Many writers**, against a model of tokens: 925 seeds in five testers, about 611,000
  commands, 15,100 kills and 31,000 pushes (20,019 accepted in the main tester), with watchers
  killed, two to four commands at once on one workspace, and `before-sync` and undo of killed
  syncs. Nothing was lost.
  - **A clone killed after it was told the ref and before it had the ref's commit** left a
    workspace that nothing said was unfinished: `status` and `pending` said all was well, a
    commit there began a history of its own, and every sync and push after it was refused.
    A clone now notes the ref it is taking before it is told it, and takes the note away once
    it has the ref's commit; while the note is there nothing is recorded, `status` says so,
    and the same clone or a sync finishes it
    (`a_clone_killed_before_it_had_the_ref_records_nothing_until_finished`).
  - A sync that merges makes the commits not pushed one commit on top of the ref's, and says
    so. That is written down beside `nv sync` now, not only beside `nv rebuild`.
- **Beside Git**, against Git and a model of states: 1,294 seeds, 349,098 commands, 19,986
  kills of nv and 2,872 of Git, and a twin directory run by Git alone (101 seeds, no
  difference). Nothing was lost.
  - **A restore while a merge Git stopped in was under way** wrote the files the merge had
    brought in back to the state's; once the merge was concluded with Git, nv's next commit
    undid the other branch, and nothing said so. While Git is in the middle of a merge, a
    rebase, a cherry-pick, a revert, an `am` or a bisect, nothing is restored
    (`a_restore_waits_for_a_merge_git_stopped_in`).
  - A file a removed `eol` rule leaves with CRLF is changed to Git and not to nv, which says
    nothing differs. Nothing is lost; in the TODO.
- **Snapshots, restores, checkouts and forks**, against a model of states: about 255 seeds,
  226,000 commands, 5,566 kills of commands and 284 of watchers, 10,000 restores, 3,750
  checkouts and 1,700 forks.
  - **A file read while one long write to it went on was recorded part way**, seen once (seed
    532): a link replaced by a file of 17 MB written in one call, in a watched workspace, was
    recorded as its first 6 MB, and every look after took it as unchanged, until a restore
    wrote over it. Linux sets a file's times as such a write begins, and its size grows as the
    write goes on: the file was noted with the bytes read and the size and times of the
    finished file. A file whose size or times move while it is read, or that holds other than
    what was read, is now noted in doubt, and the next look reads it again
    (`a_file_that_moved_while_it_was_read_is_in_doubt`). On this machine's ext4 a read waits
    for such a write, and 80 rounds of a 128 and 256 MB write under a snapshot lost nothing
    before the change: the guard is checked by the unit test, not by the race.
  - **`nv verify` said a store was damaged while another workspace appended to it**: the
    record being written was taken for a torn end. A torn end is now looked at again holding
    the segment, once the append is done (`verify_waits_for_a_record_being_appended`).
  - A killed restore that wrote a name that is not UTF-8 cannot be finished; a restore refuses
    where a recorded link stands where the state has a directory, naming a path beyond the link;
    two `nv watch --start` at once leave one failed, and one said a process with no id. Nothing
    is lost in any; in the TODO.

## The forty-ninth round

Kept to the safe range, on 2057251, with the same three random testers.

- **Beside Git**, against Git and a model of states: 468 seeds and about 170,000 commands.
  Nothing was lost.
  - **A restore while Git had brought work in without a `MERGE_HEAD`**: a squash merge,
    stopped or not, a `cherry-pick -n` or a `stash pop` that left a conflict. The forty-eighth
    round's refusal looked for `MERGE_HEAD` and its like only, and the next nv commit undid what
    Git had brought in. A restore now refuses also while `SQUASH_MSG` is there or Git's index
    holds a conflict (`a_restore_waits_for_work_git_brought_in_without_a_merge`).
  - **A file the developer stopped tracking** (`git rm --cached` and a commit, or `git reset
    HEAD~1` of the commit that added it) was published again by the next `nv commit --recorded`
    or `--tracked`: following Git's move, nv handed the path back to the reported writes as if
    Git had moved without writing it. A path Git's commit and Git's index both lack is left
    untracked now (`a_file_git_stopped_tracking_is_not_published_again`).
- **Snapshots, restores, checkouts and forks**, against a model of states: about 56 seeds,
  50,000 commands and 2,400 kills. Nothing was lost.
  - **`nv verify` beside checkouts on a standalone store** took a ready tree that a checkout
    retired, or put in place again, while it was read for damage, and removed it: 31 of 595
    runs of the reviewer's script failed. A tree is now taken for damaged only if it is still
    the ready copy once it has been read (`verify_beside_checkouts_takes_no_retired_tree_for_damage`);
    0 of 602 runs failed after.
  - A killed restore, then a file written under a directory the state makes a file: finishing
    the restore refuses, naming the new file, and said "what was on disk and could be recorded,
    is", which was not so, since nothing is recorded until the restore is finished. It says now
    to move the file out, restore, and put it back. Nothing is lost; in the TODO.
- **Many writers on a local server**, against a model of what each writer committed: 1,008
  seeds, about 418,000 commands, 19,152 kills and 17,081 pushes. No work was lost: every edit
  committed is in the ref or in the workspace that made it.
  - **A commit whose own version of a file the sync held out was left without it.** A writer
    committed an edit to a file and to another file, then a second edit of the same file; the
    ref changed the file too. Settling it went into the last commit, and the first was pushed
    with the ref's version and its message, saying it changed a file whose change of its own was
    on no commit of the ref (it was in the writer's log). Where an earlier commit's own version of
    a settled file does not merge clean with what settled it, that commit is now one with the
    next, under both messages and with what else it changed
    (`a_commit_whose_own_version_does_not_merge_clean_keeps_it_by_joining_the_next`). An edit of
    a file followed by a commit that removes it, while the ref removed it too, is a series whose
    result is the ref's: no conflict is named, and the edit is in no commit of the ref. That is
    the series' net effect, and is in `docs/limitations.md`.
  - **A `--recorded` restore cut short, then an edit that was made before it reported**:
    finishing the restore left the file as it was and said it had changed after the cut. It
    cannot tell the two apart; it says so now, and that restoring again writes the state over
    the file (`a_cut_restore_does_not_say_an_edit_reported_late_was_made_after_it`).
  - After a killed `restore before-sync` every command refuses until it is run again, as meant;
    the refusal also offered `git rebase --abort` where there is no Git. It names `nv git rebase
    --abort` now, and Git's only beside Git.

Counted towards three clean rounds: not this one. Nothing was lost, but commits were published
that said less than their writer committed.

## The fiftieth round

Kept to the safe range, on 1a8677a, with the same three random testers and an adversary of the
promotion of candidates (#98), on a local server.

- **Beside Git**, against Git in a twin directory: about 505 seed runs (460 seeds), 38,000
  commands, 840 kills of nv, 100 of Git and 170 more of `nv commit`. Nothing was lost.
  - **A file Git stopped tracking, published by other ways in.** The forty-ninth round kept it
    out of `--recorded` and `--tracked` after Git's move; a plain `nv commit`, a `--recorded` one
    after an earlier recorded edit of the file, and the commit `nv` advised after Git's commit
    still published it. What Git stopped tracking is now written down in `.nv/git-untracked`, read
    as one more rules file of what is left out, until Git tracks it again
    (`a_file_git_stopped_tracking_stays_out_of_every_look_and_every_commit`, six ways).
- **Snapshots, restores, checkouts and forks**, against a model of states: 350 seeds, 59,985
  commands and 4,014 kills. Nothing was lost.
  - A restore that wrote some files and stopped at one it could not write said so and exited 2,
    without naming the state it had kept of what was on disk. It names it now
    (`a_restore_that_goes_through_in_part_names_what_it_kept`); the exit code is in the TODO, as
    is a killed checkout, seen once, that left no note of what it was.
- **Many writers on a local server**, against a model of what each writer committed: 177 seeds,
  108,147 commands and 3,307 kills, and 500 scenarios of one series against the ref's edits.
  No committed line was lost outright.
  - **A workspace no push could leave.** A commit joined with the next after a sync held out
    its file listed, as removed, a file the ref had never had; the server refused every push of
    it. A joined commit now holds only what differs from its parent
    (`a_joined_commit_holds_only_what_differs_from_its_parent`). This is inside the range, and
    nothing was lost, but the workspace was stuck.
  - **A commit published without its own version of a settled file, again.** The forty-ninth
    round's join was undone where a later settled file of the same commit merged clean: the
    clean one cleared what the other had said, and the commit went out with the ref's version
    under its message. Once one of its files is not had, a commit is now joined however its other
    files merge (`a_commit_with_one_settled_file_clean_and_one_not_is_joined_all_the_same`).
  - A commit that changed a line, followed by one that put it back, where the ref changed the
    line: no conflict, and the first commit's line is in no commit of the ref. That is the
    series' net effect, as for a file edited and then removed; it is in `docs/limitations.md`.
- **The promotion of candidates**, against a model of main, candidates, checks, policies, keys
  and receipts: about 120 seeds, 15,000 requests and 494 bursts of promotes at once, and 395
  kills of `check` and `promote`. Main never moved but as the model said.
  - **The checker's key reached the policy's commands**, which run the candidate's code: a test
    could read `NV_TOKEN` and record a pass of its own. Commands get neither `NV_TOKEN` nor
    `NV_KEYS`, and a home of their own; a key file kept under the user's home can still be read
    by its path, which is in `docs/limitations.md`.
  - **A policy taken back and approved again** passed candidates that had been stale while it
    was gone. Retiring a policy now marks its unpromoted candidates stale for good.
  - **A follow's place** was one number for every repository: following another one skipped its
    events. It is kept per repository now. A killed `check` left its directory; the next one
    clears those whose process is gone. A push refused by a promoted ref's rule now says so,
    rather than that the key was refused
    (`a_checker_keeps_its_key_from_the_candidate_and_a_follow_its_place_per_repository`).

Counted towards three clean rounds: not this one. Nothing was lost, but a workspace was stuck
inside the range and a commit was published that said less than its writer committed.

## The fifty-first round

Kept to the safe range, on d6afb80, with the same three random testers and the adversary of the
promotion of candidates (#98), on a local server.

- **Beside Git**, against Git in a twin directory: over 95 seeds, about 44,000 commands, 218 kills
  of nv and 24 of Git.
  - **A reported edit lost inside the range.** A file Git's index had (put there by `git add -f`,
    or left by a soft reset) and a rule of what is left out matched was not looked at: a write
    reported to it was in no state, and a `git checkout` afterwards took it. A file Git's index
    has is tracked now, whatever the rules say (`docs/git.md`).
  - A file Git stopped tracking was published again where it had been written again before nv
    looked, or removed in nv and put back by Git. It is taken by what Git had where the two last
    agreed.
  - `nv commit` published a `git merge --squash`, which leaves no `MERGE_HEAD`, under the
    agent's message. It waits for Git's commit or a reset now, as `restore` does.
  - Left in the TODO: a commit made and undone with Git between two nv commands, and a name
    with a newline, which cannot be noted as one Git stopped tracking.
- **Many writers on a local server**, against a model of what each writer committed: 281 seeds,
  129,636 commands, 2,240 kills and 1,290 pushes, and 900 scenarios. No committed line was lost.
  - A commit joined for a settled file was joined with the next commit only, where the settling
    completed one further on: it is joined up to that one now, and the settling says so.
  - A checkout of a snapshot stands on it as a commit, and a push from it publishes it
    (`docs/limitations.md` and the TODO).
- **The promotion of candidates**, against its model: 88 seeds, about 33,700 requests, 751
  kills, 1,651 candidates and 428 promotions. Main never moved but as the model said.
  - **`nv team check` ran the candidate's code with whatever key it was given**, one that may
    pin and promote included. It asks the server what its key may do first, and runs nothing
    with a key that may not record a check or that may also promote; on Linux the check is not
    dumpable before the candidate's code runs.
  - A ref started on another ref's commit could not be cloned (its history starts on that ref).
    `GET /refs/<ref>` names where it started, and the clone takes that ref's history first
    (`a_ref_started_on_another_refs_commit_can_be_cloned`). A follow's place is kept per
    repository and label.
- **Snapshots, restores, checkouts and forks**, against a model of states: 71 seeds, 92,074
  commands, 5,522 kills, 1,681 groups of commands at once, 11,862 checkouts, 6,147 restores and
  817 forks.
  - **Checkouts at once from one store took each other's ready tree away** (84 of 160 failed).
    A checkout holds the tree it clones, and retiring passes over a held one
    (`checkouts_at_once_from_one_store_each_get_their_tree`).
  - A `nv commit` killed after its log line and before the workspace named the commit left the
    commit in the log and the workspace a state behind it; the next command finishes it
    (`a_commit_killed_after_its_log_line_is_finished_by_the_next_command`). A `watch --stop`
    killed once the signal was sent left no watcher and none expected, and a write made then was
    missing from a `--recorded` mark; what is expected goes only once the watcher is gone
    (`a_stop_killed_once_the_watcher_is_gone_leaves_it_expected`).
  - A restore that could not write a file stopped there, exit 2, without naming the state it
    had kept; with a mount point in the workspace (no rename across it) every command then
    refused. It writes the rest, leaves that file, and names it and the state kept, exit 1
    (`a_restore_that_cannot_write_one_file_names_what_it_kept`). Writing under a mount point is
    in `docs/limitations.md`.
  - A restore over a recorded link to a directory outside the workspace listed what the link led
    to and refused, naming a file outside as one to move away. Nothing beyond a link is listed
    now; a recorded link makes way and one not recorded is named
    (`a_restore_over_a_recorded_link_does_not_look_beyond_it`), and the forty-eighth round's
    TODO of the same kind is done.
  - A walk failed on a directory that went away while it walked, and `nv verify` took a file
    beside a directory of its stem for damage. The test of the first, run in the full check
    under load, found two more of its kind: a file gone or made a directory between being
    looked at and being read, and a look that found a directory made a file and back as both,
    a file and files below it. The first is taken as gone; the second is looked at again, up
    to five times, and then refused with nothing recorded.

Counted towards three clean rounds: not this one. A reported edit was lost beside Git inside the
range.

## The fifty-second round

Kept to the safe range, on 32a1a47, with the same three random testers and the adversary of the
promotion of candidates (#98), on a local server.

- **Beside Git**, against Git in a twin directory: about 141 seed runs, 16,130 nv commands
  (2,278 commits, 1,977 restores), 314,294 Git invocations, 1,564 kills of nv and 299 of Git;
  and a race tester of 44 seeds, 1,760 rounds, 518 kills of nv and 162 of Git.
  - **Work lost inside the range.** A file Git took off the disk (`git rm` and a commit, a
    switch to a branch without it) and a writer wrote again before nv followed was taken for
    one Git stopped tracking, and what it held was in no state: a `git reset --hard` or a
    `git switch -f` afterwards took it. Where what it holds is not what Git had, nv keeps it
    as a state of its own, never published, and says so
    (`a_file_git_removed_and_written_again_before_nv_looked_is_kept`, `docs/git.md`).
  - A squash merge whose files were put back by hand left `SQUASH_MSG`, and `nv commit` said
    to abort it with Git, which has no abort for a squash. It says that `git commit` concludes
    it and `git reset` gives it up.
- **Many writers on a local server**, against a model of what each writer committed: about 204
  seeds, 77,900 commands, 6,045 kills, 4,727 pushes, 11,077 syncs, 223 forks and 511 checkouts
  of a shared store, about 60 seeds behind a proxy that dropped 325 answers. No committed line
  was lost.
  - A checkout of a store amended the commit it started on, the ref's first, and stood on a
    root commit of its own: every push and sync after was refused. Amending the commit a
    workspace was made at is refused, as amending the ref's tip is
    (`a_checkout_does_not_amend_the_commit_it_started_on`, `docs/safety.md`).
- **The promotion of candidates**, against its model: 39 runs, about 26,135 requests, 8,583 nv
  commands, 1,071 kills, 1,174 candidates, 419 promotions and 1,367 checks. Main never moved
  but as the model said.
  - **A check run by root let the candidate's code read the checker's key**, from the
    environment of the processes above it. Run by root, the candidate's commands run as
    `nobody` (`docs/server.md`).
  - A checker's key could be a supervisor's in another repository, and nothing asked. The
    server keeps what each key is in every repository, and a key is a checker's everywhere it
    is granted or nowhere (`a checker's key is granted nothing else, in any repository`,
    `server/test/promote.test.ts`).
- **Snapshots, restores, checkouts and forks**, against a model of states: 132 seeds, 73,250
  commands, 2,411 kills, 2,534 groups of commands at once, 8,768 checkouts, 3,999 restores, 684
  forks; and large restores, a writer that never stops, torn writes of up to 12 MB and a full
  disk, about 17,000 commands and 247 kills more. Nothing was lost.
  - A restore killed after it wrote a name that is not UTF-8 could not be finished: it took the
    file it had written for one in its way, comparing names as printed, and named a file with
    the byte replaced, which there was none of (the forty-eighth round's TODO). Names in the
    way are compared as bytes, and a name that is not UTF-8 is printed quoted, as Git prints it
    (`a_restore_cut_short_after_writing_a_name_that_is_not_utf8_is_finished`).

Counted towards three clean rounds: not this one. Work was lost beside Git inside the range.

## The fifty-third round

Kept to the safe range, on d600bfc, with the same three random testers and the adversary of the
promotion of candidates (#98), on a local server.

- **Beside Git**, against Git in a twin directory: 128 seeds, about 16,300 nv commands and
  16,900 Git commands, 1,381 kills of nv and 212 of Git, 13,101 comparisons of the twins. The
  watcher was not run.
  - **Work lost inside the range.** A file Git stopped tracking was kept once, when nv
    followed Git; a second write to it, reported by the hook, was recorded nowhere, and a
    `git switch -f` took it. The fifty-second round had written this down as a limit. Every
    reported write to such a file is now kept as a state of its own, never published, and the
    hook tells the session where (`every_reported_write_to_a_file_git_took_away_is_kept`,
    `docs/git.md`).
  - What was kept was said to come back with `nv restore`, which refuses it. The message names
    `nv checkout`, which writes it out.
- **Many writers on a local server**, against a model of what each writer committed: about 316
  seeds of 3 to 7 writers, at least 57,724 commands, 4,139 kills, 6,096 pushes, 6,320 syncs,
  5,637 restores, 332 forks and 445 checkouts of a shared store, and 1,688 answers to pushes
  dropped after they landed. No committed line was lost.
  - A mark made while a clash with uncommitted work was on disk, restored after the settling,
    put the sync's markers back as uncommitted changes, and the next sync merged them as text,
    markers within markers. Files a restore puts back with a sync's markers are unsettled
    again whichever commit the restore stands on
    (`a_restore_that_puts_both_versions_back_on_the_same_commit_holds_the_sync`).
  - A commit a workspace had not pushed was published by a checkout of the same store;
    `restore pushed` set it aside as what the ref did not have, and the next sync brought it
    back as somebody else's change. `restore pushed` asks the server which of the workspace's
    own commits the ref has first
    (`restore_pushed_keeps_what_another_workspace_on_the_store_published`, `docs/safety.md`).
- **The promotion of candidates**, against its model: 32 seeds, about 12,470 requests, 4,299 nv
  commands, 441 kills, 237 candidates pinned, 296 checks and 55 promotions; and 10 seeds of
  grants and revocations across repositories, 4,936 requests. Main never moved but as the
  model said. Outside the safe range, since promotion is not part of it:
  - The candidate's commands were given the checker's whole environment, a key kept under
    another name included. They are given `PATH`, the language, the time zone and `TERM`, and
    a home of their own.
  - Two checks at once, run by root, both ran the candidates' code as `nobody`, and one could
    write over the other's tree and pass it. Each runs as a user of its own, in a tree and a
    home no other user may enter (`docs/server.md`).
  - A candidate promoted before its policy was retired took new checks once the policy was
    approved again. A promoted candidate takes none
    (`a promoted candidate takes no check after, retired policy or not`).
- **Snapshots, restores, checkouts and forks**, against a model of states: about 70 seeds and
  16 of killed restores, about 35,900 commands and 1,860 kills; 14 seeds of watcher kills
  (about 280); 37 seeds on a full disk; 280 kills of checkouts and forks. Nothing was lost.
  - A file only others may execute (0655) was recorded as 100755; Git looks at the owner's bit
    alone, and the commit's Git id was not Git's. nv reads the owner's bit
    (`a_file_only_others_may_execute_is_not_executable_as_git_sees_it`, case 06).

Counted towards three clean rounds: not this one. Work was lost beside Git inside the range.

## The fifty-fourth round

Kept to the safe range, on 0b459f6, with the same three random testers and the adversary of the
promotion of candidates (#98), on a local server.

- **Beside Git**, against Git in a twin directory: 80 seeds, about 9,400 nv commands and 11,700
  Git commands, 1,380 kills of nv, 172 of Git and 299 of the watcher, 2,979 hook events and
  13,640 comparisons of the twins.
  - **Work lost inside the range, twice.** A write to a file Git had stopped tracking that no
    command named was looked at by nothing: one made by a shell command, which the hook takes
    in by looking at every file, and one made while the watcher was down, which its first look
    takes in. Both looks passed over such files, and `git reset --hard ORIG_HEAD` took the
    write. A look at every file now reads each of them and keeps what differs from what was
    last kept of it, or from what the workspace stands on, and says so
    (`a_write_nobody_named_to_a_file_git_took_away_is_kept_by_a_look_at_every_file`,
    `docs/git.md`).
- **Many writers on a local server**, against a model of the lines each writer added: 51 seeds
  of 3 to 7 writers, about 27,000 commands, 1,446 kills, 3,004 pushes, 3,113 syncs, 294
  clashes, 2,069 restores, 496 amends and 437 soft resets each followed by a commit, and at
  least 268 answers to pushes dropped after they landed.
  - **Work lost inside the range.** A clone whose tip was another writer's commit was reset
    below it (`nv git reset --soft HEAD~1`) and committed again, and `nv restore <dir> ~1` went
    to the commit below as back through a commit of its own: its files were from before the
    other writer's push, and the next commit took that push off the ref, unsaid. Going back
    through commits the workspace made stops at the newest commit of the ref, as last seen,
    that it did not make
    (`a_restore_back_through_a_commit_made_again_below_the_ref_keeps_another_writers_push`).
  - **Work lost inside the range.** A commit pushed by a checkout of the same store and then
    made again by the workspace that made it, without one of its lines: the line stayed on the
    ref. Only commits the workspace pushed counted as its own there; every commit its log says
    it made does now
    (`a_commit_made_again_takes_back_its_line_when_another_workspace_on_the_store_pushed_it`,
    `docs/safety.md`).
- **Snapshots, restores, checkouts and forks**, against a model of states: 246 seeds, about
  135,400 commands, 3,864 kills and 3,691 groups run at once; 68 seeds of killed restores
  (1,358 kills); Git ids of 669 commits checked against Git's. Nothing was lost.
  - `nv mark <dir> 9429e17b`, the start of a recorded state's id, was taken, and `nv restore`
    of that prefix went to the mark's state from then on. Six hex digits or more is no name
    (`a_mark_cannot_take_a_name_restore_takes_for_the_start_of_an_id`).
  - `nv help` did not say that `restore`, `mark` and `since` take `--tracked`.
- **The promotion of candidates**, against its model: 22 seeds, about 17,100 requests and 1,470
  nv commands, 119 kills of pushes, 197 checks and 43 promotions; 504 grants raced across
  repositories; 40 kills of `nv team check` and 25 of `nv team follow`. Main never moved but as
  the model said. Outside the safe range, since promotion is not part of it:
  - What a candidate's commands left running outlived the check, and the user it ran as comes
    back with the process id: a leftover of one repository's candidate wrote into another's
    check, and a failing candidate was promoted. Whatever the check's user runs is stopped
    before and after each command.
  - The clone of the repository being checked, history and all, and the logs were readable by
    every local user. The check's directory may not be listed, and they are root's alone.
  - The commands were handed the pipe the check stops itself through; writing to it ended the
    check with no outcome recorded and nothing said. Neither end goes to what nv starts.
  - A checker's key granted again in its own repository, under its own label, as a
    supervisor's was one, and then could be one anywhere. The repository itself is asked too
    (`a checker's key is granted nothing else, in any repository`).

Counted towards three clean rounds: not this one. Work was lost beside Git and between writers
inside the range.

## The fifty-fifth round

Kept to the safe range, on f62f03c (with the declarations and provenance of #98), with the same
three random testers and an adversary of the server, on a local server that stopped once for a
few minutes; what ran while it was down was set aside and run again on new repositories.

- **Beside Git**, against Git in a twin directory: about 275 seeds and 68,800 steps, 1,861 kills
  of nv, 302 of Git and 257 of the watcher, and 50,693 comparisons of the twins. Nothing was
  lost.
  - `nv check` said "in step" first, and exited 0, while a command was cut short. It says the two
    are at the same commit and that a command was cut short, and exits 1
    (`check_says_what_was_cut_short`).
- **Many writers on a local server**, against a model of the lines each writer added: about 59
  seeds of 3 to 7 writers, 153,000 commands, 3,417 kills (861 of them answers dropped after a
  push or sync landed), 19,755 pushes, 11,306 syncs, 9,817 restores, 4,243 declarations,
  releases and listings, and 1,395 looks at provenance.
  - **Work lost inside the range.** As in the fifty-fourth round, but to a mark of the
    workspace's own pushed commit, made before the sync that brought another writer's commit
    on top of it: after a soft reset below that commit and a commit made again, `nv restore`
    went to the mark, as to a commit the workspace made, and the next commit and push took the
    other writer's line off the ref. Nothing the ref had behind the other writer's commit is
    somewhere to go now, whoever made it
    (`a_restore_to_an_own_mark_below_another_writers_push_after_a_commit_made_again_is_refused`).
  - Seen once and not reduced: a settling `nv commit` killed with no message, many commits
    after it, then `nv git commit` completing the held commit beneath them; one of the writer's
    own lines left the ref. Probes of killed settling commits at many delays did not bring it
    back.
- **Snapshots, restores, checkouts and forks**, against a model of states: 606 seeds, about
  438,900 commands, 19,803 kills, 12,250 groups run at once, 23,935 restores and 3,050 forks;
  Git ids of 606 commits checked against Git's.
  - A restore cut short twice, the second time after it kept what the files had become, over a
    path that had been a file and was a directory of the state's files again: the run that
    finished it took the file for gone, said the directory was left on top, and the next
    snapshot dropped it from the head while the files stayed on disk; `since` said `D sub` and
    a commit went out without them. The index no longer keeps the file under the directory, and
    a file gone where the state kept has a directory is not taken for a removal
    (`a_restore_finished_after_two_cuts_keeps_a_directory_that_was_a_file`).
  - With `--tracked`, finishing a restore cut short passed over a directory made a link: the
    tracked files beyond it were skipped, the link was in no state and nothing was said. The
    link is kept and named, as without `--tracked`
    (`a_restore_finished_with_tracked_keeps_a_link_made_of_a_directory`).
  - With `--tracked` or `--recorded`, an untracked file `Q` where the state has a directory, with
    a tracked `q` leaving, was taken for `q` on a file system that tells them apart: the restore
    wrote, and failed half-way. Names are folded there only where the file system folds them
    (`a_restore_finds_an_untracked_file_in_the_way_beside_a_case_twin_leaving`).
  - That a watcher is not started while a restore is cut short was not written down
    (`docs/agents.md`).
- **The server, given its address and nothing else**: about 200,000 requests to some 160
  repositories, by a fuzzer with a model of each and by hand.
  - Every path pushed was compared with every path declared: 15,360 paths declared made a push
    of 100,000 paths take 38.4 s instead of 4.2, and a read of another repository waited as
    long. A path is asked about itself and its directories now: 3.4 s, beside 3.3 s with none
    declared (`docs/server.md`).
  - A push sent again was answered without the declarations it went into.
  - A key could be given the label `server`, which the server's own key is recorded as, and
    take over its declarations.
  - A declaration took `.gitmodules/x`, and refs no push can start (`MAIN` beside `main`).
  - A ref with no commit could be put under `promoted`, and then nothing could start it.
  - A push whose ref was put under the rule while it was sent was refused 400, not 403.
  - The documentation said a declaration holds from one minute; the server takes one second,
    and `nv team scope` minutes. It says so now.
  (`a declaration is held to what a push is: its ref, its paths, its label; a push sent again
  says what it said`, `a ref with no commit is not put under a rule, and a rule that lands while
  a push is sent refuses it as before`.)

Counted towards three clean rounds: not this one. Work was lost between writers inside the range.

## The fifty-sixth round

Kept to the safe range, on c22e836, with the same three random testers and an adversary of the
server, on a local server. A probe of one tester filled the disk part-way: 37 seeds failed with
`No space left on device` in that window, and all 37 passed when run again.

- **Beside Git**, against Git in a twin directory: 103 seeds and 21,736 steps, 11,185 nv and
  7,222 Git commands, 622 kills of nv, 121 of Git and 62 of the watcher, and 15,349 comparisons.
  - **Work lost inside the range.** Where Git stopped tracking a file and a directory of that
    name came in its place, `.nv/git-untracked` left out the directory, and what was written in
    it was in no state. A path Git let go of leaves out that file only
    (`a_directory_where_git_let_go_of_a_file_is_not_left_out`).
  - An edit that kept a file's size and its time to the second, made while Git's index called
    the file clean, was not in the commit nv had Git make: the commit's own index took Git's
    entry. Such entries are taken from the files (`an_edit_that_keeps_size_and_time_is_committed_beside_git`).
  - An edit nv recorded to a file outside a sparse checkout's definition was left out of the
    commit unsaid. It is refused, with the way to commit it with Git
    (`an_edit_outside_the_sparse_definition_is_not_left_out_unsaid`).
  - A linked worktree inside the directory was taken for its files; adopting a linked worktree
    failed without saying why; `nv rebuild` beside Git did half of what it does before it
    refused (`a_linked_worktree_inside_the_directory_is_not_its_files`,
    `adopting_a_linked_worktree_says_why_it_is_not_done`,
    `a_rebuild_beside_git_is_refused_before_anything_is_done`).
- **Many writers on a local server**, against a model of the lines each writer added: 115 seeds
  of 400 steps (59,018 commands, 1,429 kills, 6,666 pushes, 3,863 syncs, 3,381 restores) and 62
  more of about 260 writers in all (116,536 commands, 4,012 kills, 13,197 pushes landed). Nothing
  was lost inside the range.
  - A commit sent to two refs and put on a newer tip on each was known by its id as one landing.
  - A key taken back left its label's declarations holding others out until they lapsed.
  - The note `nv pending` keeps of a message written on another base was put under the base
    rather than under the commits it is of
    (`the_note_of_a_message_written_on_another_base_is_under_the_commit_it_is_of`).
- **Snapshots, restores, checkouts and forks**, against a model of states: 688 seeds, about
  506,000 commands, 3,039 of them paused at a moment of their own (`NV_PAUSE_AT`).
  - **Work lost inside the range.** A link a writer made where a directory of the tree stood,
    while a restore was between looking and writing, made way for the files the restore wrote
    beneath it and was in no state; a named pipe made then at a path it wrote was taken away.
    The link is kept first, as a file saved since is, and the pipe is left and named
    (`what_a_writer_makes_on_the_way_while_a_restore_runs_is_kept_or_left`).
  - A file whose name is not UTF-8 was committed, and the server refused every push after it.
    It is recorded and not committed (`a_name_that_is_not_utf8_is_recorded_and_not_committed`).
  - A restore that ran out of space after writing some files said only "No space left on
    device". It says that it was cut short, how it is finished, and which state has what was
    on disk (`a_restore_that_fails_after_writing_says_it_was_cut_short`).
- **The server, given its address and nothing else.**
  - A promotion read the chain from `main` to the candidate in one step, however long it was,
    and a pin took a candidate any distance ahead. Both are held to what a push may take.
  - What a push costs to check followed its paths' parts, not its paths: 10,000 paths of 400
    parts took 3.4 s. A push has at most a million parts now, and the client splits history at
    that bound.
  - A key taken back left its declarations (as above); a check asked again as it was recorded
    was refused as stale once its policy was retired.
  - Small ones, written down in `TODO.md`.
  (`a promotion takes no more than a push may`, `a push has at most a million parts of paths`,
  `a key taken back lets go of what it declared`, `a check asked again as it was is answered as
  it was, whatever the policy is now`, `a commit sent to two refs and put on a newer tip on each
  is known by its id as both landings`.)

Counted towards three clean rounds: not this one. Work was lost beside Git and in a restore,
inside the range.

## The fifty-seventh round

Kept to the safe range, on 93e2e47, with the same three random testers and an adversary of the
server, on a local server.

- **Beside Git**, against Git in a twin directory: 214 seeds and about 50,300 steps, 25,935 nv
  and 16,823 Git commands, 1,283 kills of nv, 289 of Git and 128 of the watcher, and 35,682
  comparisons. Nothing was lost inside the range.
  - A file Git was told to take as unchanged (`update-index --assume-unchanged`) was committed
    by nv from its entry in Git's index rather than from the file, beside a publish that left
    the user's staging alone
    (`publishing_leaves_what_the_user_staged_as_the_user_staged_it`).
  - A change to the user's own ignore patterns (`core.excludesFile`) was not a reason to look
    again, and a file the new patterns let through went unrecorded until something else was
    looked at (`a_change_to_the_users_patterns_is_a_reason_to_look`).
  - A file Git stopped tracking and then tracked again with `git add`, without a commit
    between, stayed in nv's note of what Git does not track
    (`a_file_git_tracks_again_without_a_commit_is_tracked_again`).
  - A commit whose tree Git would not write today (names out of order, a name twice, a mode
    with a leading zero) was taken in, and nv could not give its id back. It is stood on, not
    taken in (`a_tree_git_would_not_write_today_is_stood_on_not_taken_in`).
  - `git stash -a` leaves an empty entry: written down in the thirty-seventh round.
- **Many writers on a local server**, against a model of the lines each writer added: 272 seeds
  (about 152,300 commands, 2,730 kills, 14,758 pushes of which 9,069 landed, 8,531 syncs, 9,842
  restores, 5,125 history rewrites through `nv git`), and 21 runs of writers at once (90 writers,
  60,644 commands, 6,954 pushes landed).
  - **Work lost inside the range.** Two workspaces of one store, on one branch: one switched to
    the branch after the other had moved it with a sync, took the other's commits for its own,
    not yet pushed, and its next push took back what the ref had had on top of them. A switch
    to a branch at commits this workspace did not make is refused, with `nv sync` as the way on
    (`a_branch_another_workspace_moved_is_not_taken_for_this_ones`).
  - **Work lost inside the range.** A push whose answer did not come back landed; the
    workspace made the same commit again (`nv git reset --soft` and a commit) before it heard,
    and its next push undid the lines of the one that had landed. A push refuses when the
    commit that landed apart was made again here
    (`a_commit_made_again_after_a_push_not_heard_back_from_takes_nothing_back_unsaid`).
  - A commit the ref had below its tip could be amended after `reset --hard HEAD~1`; the
    refusal covered only the tip. Any commit the ref has is refused
    (`a_commit_the_ref_has_below_its_tip_is_not_amended`).
  - A push, `nv publish`, `nv rebuild` and `nv fork` went ahead while a move of `nv git` was
    cut short, from files half of one commit and half of the other. They are refused until it
    is finished (`nothing_goes_on_while_a_move_is_cut_short`).
  - The message of a push that takes something back left out one line of what it took:
    written down in `TODO.md`.
- **Snapshots, restores, checkouts and forks**, against a model of states: 106 seeds, about
  76,700 commands, 2,764 kills.
  - **Work lost inside the range.** A file a writer edited and made unreadable while a restore
    was between looking and writing was written over unsaid. A file that cannot be read and
    changed since the restore looked is left as it is and named.
  - **Work lost inside the range.** A restore that finished one cut short did not keep a file
    saved, or a link made, while it wrote: only a fresh restore did. Both keep them now
    (`a_restore_finishing_one_cut_short_keeps_what_is_saved_while_it_writes`).
  - **Work lost inside the range.** A sync wrote what the ref brought over a file saved while
    it wrote, over an untracked file made then, and removed a link made then where a directory
    stood. What was saved is left on disk as a change not committed on top of the ref's, and
    the sync says which files those are (`a_file_saved_while_a_sync_writes_is_the_writers`).
  - A sync wrote over a file that cannot be read and that the ref changed; `nv git switch`,
    `checkout` and `merge` wrote over an unreadable edit. They refuse before they write and
    name the file (`a_switch_does_not_write_over_an_unreadable_edit`).
  - A file whose name is not UTF-8, given with `--recorded`, was said to be recorded when it was
    not (`a_name_that_is_not_utf8_is_recorded_and_not_committed`).
  - Small ones, written down in `TODO.md`.
- **The server, given its address and nothing else.**
  - A push merged by `merge=union` held the server for the square of its paths: it looked up
    each path among every change of every commit, and read the bucket once for every side of
    every path, the same few contents over and over. 1,000 paths of two lines a side took 20 s
    on the local workerd server, and another repository's requests waited as long. Each
    content is read once, a pack a span at a time: 1,000 paths in 0.6 s, three commits of them
    in 0.8 s (`a union merge reads each content it needs once, and a pack a span at a time,
    however many paths have it`: 901 reads of the bucket for 300 paths before, at most 8 now).
  - What a push holds the server for follows the bytes of its paths, not their number: written
    down in `TODO.md`, with small ones.

Counted towards three clean rounds: not this one. Work was lost by writers sharing a store and by
a writer whose push was not heard back from, and in restores and syncs that a writer saved under.

## The fifty-eighth round

Kept to the safe range, on 694b458, with the same three random testers and an adversary of the
server, on a local server.

- **Many writers on a local server**, against a model of the lines each writer added: 33 seeds
  and 6 runs of writers at once, about 42,000 commands and 946 kills.
  - **Work lost inside the range.** `nv git fetch` and then `nv git merge origin/main` (or
    `--ff-only`) took the ref's commits in as this workspace's own, not yet pushed; a sync
    then put them back on top of what the ref had since, and took back a removal another
    writer had pushed. A merge that would bring in commits of the ref this workspace has not
    taken in is refused, with `nv sync` as the way on
    (`the_refs_commits_are_not_merged_in_as_this_workspaces_own`).
  - A merge commit this workspace made was not among the commits it had made, and a switch
    back to its branch was refused as at commits it did not make
    (`a_merge_this_workspace_made_is_its_own_to_go_back_to`). After `nv remote` is given
    again, the same refusal remains: written down in `TODO.md`.
- **Beside Git**, against Git in a twin directory: 65 seeds and 15,925 steps, 8,413 nv and 5,273
  Git commands, 354 kills of nv, 100 of Git and 43 of the watcher, and 11,012 comparisons.
  Nothing was lost.
  - With `core.symlinks` false beside Git, nv lists a link Git wrote as a file as changed for
    good: written down in `limitations.md`.
  - An edit undone with Git and then left out by a sparse checkout blocks every `nv commit`,
    and an untracked `.NV` stops every look over the tree: written down in `TODO.md`.
- **Snapshots, restores, checkouts and forks**, against a model of states: 166 seeds, 127,768
  commands, 5,490 kills, 6,698 restores and 751 forks, with 47 seeds of syncs and 16 of
  repeated cuts. Nothing was lost.
  - A file made, or a tracked file renamed, after `nv fork` looked and before it copied was in
    the fork but in no list of writes there: `commit --recorded` in the fork left the new file
    out, and published the renamed one as removed. The fork lists what is not tracked in each
    directory that changed since it looked
    (`a_file_made_or_renamed_while_a_fork_is_made_is_recorded_in_the_fork`; a fork of 20,000
    files in 1,000 directories took 338 to 351 ms before and after).
  - An undo of a sync (`before-sync`) over an edited file that may not be read, and that the
    undo had nothing to write at, stopped there and held the workspace as cut short: nothing
    could be recorded or committed. It finishes, as a plain restore does, and names the file
    (`an_undo_of_a_sync_over_a_file_that_may_not_be_read_is_done_but_for_it`, which runs only
    where permissions bind, not as root; checked here as `nobody`). Setting aside
    (`restore pushed`) finishes the same way.
- **The server, given its address and nothing else**: about 22,000 requests to 200
  repositories, with oracles of `git check-attr` and `git merge-file --union` for the union
  merge, which matched them everywhere.
  - The server's own key could be granted, by its hash, as a key of a repository, and was then
    taken for one there and in the index of keys. It is refused (`a declaration is held to what
    a push is`).
  - Starting a ref on an older commit of a ref that was itself started on an older one costs
    the tree once for each ref on that way (19.6 s for 14 refs of 20,000 paths): written down
    in `server.md` and `limitations.md`.
  - The union merge's bound of 1 MiB for a push was not written down: it is, in `server.md`.

Counted towards three clean rounds: not this one. Work was lost by a writer who merged the ref's
commits in with `nv git` rather than taking them in with a sync.

## The fifty-ninth round

Kept to the safe range, on 792af57, with the same three random testers and an adversary of the
server, on a local server.

- **Many writers on a local server**, against a model of the lines each writer added: 121 seeds
  and 590 workspaces, about 51,000 commands, 1,099 kills and 4,826 pushes, and 6 runs of 26
  writers at once (8,708 commands, 337 kills).
  - **Work lost inside the range.** The ref's commits were still taken in as this workspace's
    own without `nv git merge`: by `nv git reset --hard origin/main` after `nv git fetch`, and in
    a checkout of a shared store by `nv git merge main` or `reset --hard main` onto the other
    workspace's branch. `nv rebuild` then put back a removal another writer had pushed. A reset
    to commits the workspace did not make, and a merge of them, are refused with `nv sync` as
    the way on (`a_reset_to_the_refs_commits_is_not_taken_for_this_workspaces_own`), so the
    amend of another's commit that followed such a reset is not reached either.
  - After `nv remote` was given the same ref again, the workspace forgot where it stood: an amend
    of the ref's first commit went through and every push after it was refused, and `restore
    pushed` said the workspace had never pushed. The same ref given again keeps where the
    workspace stands, unless the server says the ref's history does not hold it, as after a lying
    server's answer (`the_same_ref_given_again_keeps_where_the_workspace_stands`); that also lets
    the switch back of the fifty-eighth round through.
  - A fetched commit could not be named by its Git id until something named `origin/main`
    (`a_fetched_commit_is_found_by_its_git_id`).
  - `nv sync` and `nv push` went ahead inside an `nv git merge` that stopped on a conflict
    (`nothing_is_synced_or_pushed_in_the_middle_of_a_merge_that_stopped`); a merge commit was
    named in a refusal by its message's last line, not its subject.
  - A push sent again after a kill does not name the declaration it went into, and provenance
    takes only nv ids: written down in `TODO.md`.
- **Beside Git**, against Git in a twin directory: 315 seeds and 82,433 steps, 43,769 nv and
  27,425 Git commands, 2,135 kills of nv, 602 of Git and 179 of the watcher, 60,266
  comparisons; and 75 seeds of two adopted repositories joined on one ref (11,250 steps).
  - **Work lost inside the range.** Git's own `git pull --no-rebase` of the ref's commit, over a
    commit of the workspace's own, made a merge nv took as the workspace's; after the ref took a
    revert of that commit, `nv sync` put the merge back on top as its change against its first
    parent, and the revert was undone on the ref. A sync or push whose commits not yet on the ref
    are merges of commits the ref has is refused, with `git reset --keep` and `nv sync` as the
    way on (`a_git_merge_of_the_refs_commits_is_not_made_again_on_the_ref`).
  - `nv fork` skipped the safe range's refusal of a workspace with commits not pushed when the
    commit was Git's and not yet followed
    (`a_fork_right_after_a_commit_git_made_is_outside_the_safe_range`).
  - After `git pull` of a removal, a sync over a later push that adds the file back is refused
    as if the workspace changed it: written down in `TODO.md`.
- **Snapshots, restores, checkouts and forks**, against a model of states: about 650,000
  commands, 25,000 kills, 57,000 restores, 3,800 forks and 45,000 checkouts, among them 251
  seeds run as a user that may not read some files.
  - **Work lost inside the range.** A restore and a sync wrote over what another process wrote
    to a file between their look at it and the rename of the new file into its place: a writer
    appending a line every millisecond lost 34 of 590 lines over ten restores, and 98 of 53,563
    over syncs. Both now hold the file open from before they look to after the rename, and keep
    what it says then as a state they name
    (`a_write_after_the_last_look_and_before_the_restore_writes_is_kept`; restoring 2,000 files
    took 196.5 ms before and 193.5 ms after). What is written after the rename is still lost:
    written down in `limitations.md`.
  - **A wrong commit published.** With no Git beside it, a change to the user's global excludes
    was not a reason to look again: a file newly left out was still published
    (`a_change_to_the_users_patterns_is_a_reason_to_look_with_no_git_beside`).
  - `nv verify` rewrote a fork's sorted tables after the workspace it came from appended. It
    only looks now (`verifying_a_store_leaves_it_byte_for_byte`).
  - A fork's list of writes leaves out what was made in a directory the index does not know, and
    a few names and messages are wrong: written down in `TODO.md`.
- **The server, given its address and nothing else**: about 39,000 requests to 2,250
  repositories.
  - A union-merged push sent eight times at once landed eight times, each sender told another
    commit (two sends 50 ms apart landed twice). The same push merged while another was merging
    is answered with the first landing (`the same push merged by union, sent eight times at
    once, lands once`, in `server/test/worker.test.ts`).
  - `events/all` is refused for everyone past 32 MiB of events, and a push whose stored answer
    or signed copy passes SQLite's bound for one value is refused: written down in
    `limitations.md` and `TODO.md`, with four minor ones.
  - `server/test/hostile.ts` had two cases left behind by the thirty-ninth round's bound on
    contents a push may carry; they are brought up to it, and it passes.

Counted towards three clean rounds: not this one. Work was lost between writers who took the
ref's commits in with a reset or with Git's own pull, and by a restore or sync under a writer
that kept writing.

## The sixtieth round

Kept to the safe range, on f93550f, with the same three random testers and an adversary of the
server, on a local server.

- **Many writers on a local server**, against a model of the lines each writer added: 247
  seeds and 1,267 writers, about 107,000 commands, 2,234 kills (and 300 just after the server
  answered, 415 dropped connections), 10,353 pushes and 5,883 syncs; and 23 seeds of 4 to 6
  writers at once (51,745 commands, 1,533 kills).
  - **Work lost inside the range.** A branch made at the ref's commits (`nv git switch -c t
    origin/main` after a fetch, `checkout -b t origin/main`, or a branch of another workspace of
    the store) took them for this workspace's own: a rebuild, an amend of the other's commit, or
    a restore of a state recorded there put a line the other had since removed back on the ref.
    Such a branch is refused as the resets and merges of the fifty-ninth round are
    (`a_branch_made_at_the_refs_commits_is_not_taken_for_this_workspaces_own`).
  - **Work lost inside the range.** After `nv git reset --hard HEAD~3` (or `--soft`) to below
    another writer's push, `nv restore` to a state from before the last sync went ahead, and the
    next push put back what the other had removed. The rule is now held below the place the
    workspace last caught up, wherever the head is
    (`a_state_from_before_the_last_sync_is_not_gone_to_after_a_reset_below_it`).
  - `nv restore` and `nv rebuild` went ahead inside an `nv git merge` that stopped, and the
    merge was then finished with the same commit as both parents. They wait for it, as sync and
    push do (`restore_and_rebuild_wait_for_a_stopped_merge`).
  - After `restore before-sync`, a commit the sync brought is not found by its Git id: written
    down in `TODO.md`.
- **Beside Git**, against Git in a twin directory: 76 seeds and 20,019 steps, 8,056 nv and
  5,850 Git commands, 919 races of a Git command with an nv one, about 250 kills, 1,001
  comparisons.
  - **A wrong commit published.** A sync whose ref changed a file marked `assume-unchanged` or
    `skip-worktree`, holding an edit Git does not see, merged the edit, took the flag off, and
    the next `nv commit`, made for another file, published the edit. The sync is refused with
    nothing touched, as `git pull` is, and a sync keeps the flags on the files it writes
    (`beside_git_a_sync_over_an_edit_git_is_told_to_leave_is_refused`).
  - With `ident` or a smudge filter a sync writes markers into a file the workspace never
    changed, and in a sparse checkout it widens the cone with a false message: written down in
    `TODO.md`, with four minor ones.
- **Snapshots, restores, checkouts and forks**, against a model of states: 767 seeds and
  516,087 commands, 18,577 kills, 41,864 restores and 28,800 checkouts.
  - **Work lost inside the range.** What was put at a path between a restore's or a sync's last
    look and its rename (a file saved as editors save it, a file made where there was none, a
    link, a change of mode, a rewrite that kept the size and put the time back) was taken away
    by the rename and in no state: 8 of about 700 lines over 20 restores, 34 of 8,788 over 40
    syncs. Each file is now exchanged with what is at the path (`renameat2` with
    `RENAME_EXCHANGE`), and what comes out is kept where it is not what was looked at
    (`a_file_put_in_place_after_the_last_look_and_before_the_restore_writes_is_kept`,
    `a_file_renamed_over_the_path_while_a_sync_writes_is_kept`; restoring 2,000 files took
    396.9 ms before and 400.2 ms after). A file system that cannot exchange two names keeps the
    loss: written down in `limitations.md`.
  - **Work lost inside the range.** `nv git reset --hard`, `nv git restore <path>` and
    `nv git checkout -- <path>`, with no Git beside them, recorded a file and then wrote over
    what reached it after that: 39 to 56 lines over 20 runs of each. They exchange their files
    in the same way (`a_write_after_nv_git_looked_and_before_it_writes_is_kept`).
  - The state those commands keep of what was on disk had the edits and not the removals, so
    going to it brought removed files back. It has the removals too
    (`the_state_kept_before_nv_git_discards_has_the_removals_too`).
  - `nv fork` started while a restore was at work said the restore was cut short. It waits for
    the workspace and looks then (`a_fork_waits_for_a_restore_at_work`).
  - A checkout of a shared store failed once on a directory of shared copies another checkout
    made at the same moment (`a_shared_copys_directory_made_by_another_meanwhile_is_written_into`).
- **The server, given its address and nothing else**: about 13,000 requests to about 220
  repositories. Nothing lost and no repository reaching another's. A union push of paths 500
  directories deep holds the server for 13 s, and sent four times at once for 50 s: written
  down in `TODO.md`.

Counted towards three clean rounds: not this one. Work was lost by a branch made at the ref's
commits, by a restore after a reset below another's push, and by restores, syncs and `nv git`
commands under a writer that saved by renaming.

## The sixty-first round

Kept to the safe range, on 93e08af, with the same three random testers and an adversary of the
server, on a local server.

- **Many writers on a local server**, against a model of the lines each writer added: 251 seeds
  and 1,243 writers, about 94,600 commands, 1,887 kills (and 230 just after the server
  answered, 369 dropped connections), 8,607 pushes and 5,085 syncs; and 14 runs of writers at
  once (about 39,000 commands, 1,419 kills).
  - **Work lost inside the range.** A fork went back to a state its parent recorded before the
    fork (by a mark, by `~N` or by its id), below what the parent had pushed since, and the
    fork's next commit took the parent's pushed line off the ref. The fork's copied log counted
    the parent's commits as the fork's own, and went below them as the parent may. What the
    parent pushed is now the floor a fork's restore stays above; what the parent made and did not
    push is still the fork's history (`a_fork_does_not_go_back_below_what_its_parent_pushed`).
  - A sync refusing a merge Git made of the ref's commits advised `git reset --keep`, which
    `nv git` refuses with no Git beside it. It names `nv git reset --hard` there.
  - A merge of the ref's commits after a reset below them, a `--flatten` the server refuses, and
    the spelling of `nv team scope`: written down in `TODO.md`.
- **Beside Git**, against Git in a twin directory: 50 seeds and 2,756 steps, 1,071 nv and 726
  Git commands, 110 saves and Git commands in the windows of paused commands, about 34 kills.
  - **Work lost inside the range.** A sync that wrote both versions of a file, or merged it
    cleanly, renamed its file over an editor's save made meanwhile
    (`a_file_renamed_over_the_path_while_a_sync_writes_both_versions_is_kept`).
  - **A wrong commit published.** A `git commit` made while a sync wrote left the ref's paths as
    edits of the workspace's, and the next `nv commit` took them back
    (`beside_git_a_git_commit_during_a_sync_does_not_make_the_refs_change_the_workspaces`).
  - **Work lost inside the range.** A `git switch` to another branch while a sync wrote had that
    branch moved to the ref. A sync that finds Git on another branch than the one the workspace
    publishes from does not bring Git along
    (`beside_git_a_branch_switched_to_during_a_sync_is_not_moved`).
  - A restore wrote through a directory made a link between two of its files
    (`a_directory_made_a_link_while_a_restore_writes_its_files_is_not_written_through`); a link
    made in the microseconds between its look and its write still is (`limitations.md`).
- **Snapshots, restores, checkouts and forks**, against a model of states: 667 seeds, about
  565,500 commands, about 20,000 kills, 53,200 restores and 42,700 checkouts.
  - **Work lost inside the range.** What a restore exchanged out of a path waited under
    `.nv/writing`, and when the restore was killed there the next command swept it away. It is
    moved to `.nv/aside` and named, where the store does not have its content
    (`a_save_swapped_out_by_a_restore_that_stopped_is_not_removed`).
  - **Work lost inside the range.** A save made while a sync or `nv git merge` wrote both
    versions of a file was put over (`a_save_made_while_a_merge_writes_both_versions_is_kept`).
  - A file nv could not read when it came out of an exchange was removed; a pipe there was
    opened, and the restore waited for ever
    (`a_pipe_put_at_the_path_while_a_restore_writes_does_not_stop_it`). Both are moved aside as
    they are.
  - A restore named the state of a file it held unchanged rather than the one with what was
    saved in its window (`a_restore_names_the_state_that_has_what_was_saved_in_its_window`).
- **The server, given its address and nothing else**: about 21,000 requests to about 300
  repositories. Nothing lost and no repository reaching another's.
  - A file of mode `100664` in a tree from Git, which Git reads as `100644`, was a change in
    every workspace that had it
    (`a_file_of_mode_100664_is_unchanged_until_it_is_made_executable`).
  - A push over 800,000 distinct directories, and 32 read-only `since` calls at once, held other
    repositories for seconds; a check's "again" was taken from another checker after the
    recorder's key was taken back: written down in `TODO.md`.

Counted towards three clean rounds: not this one. Work was lost by a fork going back below its
parent's push, by a sync renaming over a save and moving a branch Git had switched to, and by
saves a killed restore had set aside.

## The sixty-second round

Kept to the safe range, on 0f66506, with the same three random testers and an adversary of the
server, on a local server.

- **Beside Git**, against Git in a twin directory: 58 seeds and 3,449 steps, 1,384 nv commands
  (876 of them paused while they placed files) and 943 Git commands, 41 kills of nv (20 of them
  in the placing window) and 15 of `nv watch`, 74 saves, 67 Git commands and 18 odd acts (an
  unreadable file, a pipe, a directory, a link, a `chmod`) in the windows of paused commands.
  - **Work lost inside the range.** A Git commit made while a sync wrote (a `git commit` of
    something staged, a `cherry-pick`, a `merge`) had the workspace's uncommitted edits of files
    the ref never touched put back as Git's commit had them, with the edits in no state anything
    named. Only the files the sync wrote of the ref's, and the workspace had not changed since,
    are put back now
    (`beside_git_a_git_commit_during_a_sync_keeps_the_workspaces_own_edits`).
  - A file Git is told to leave out, standing where the ref brings a file of that name, was
    merged with the ref's between markers (a binary one was said to be saved while the sync
    wrote), and `restore before-sync` then removed it. The sync refuses and names it
    (`beside_git_a_sync_does_not_write_over_a_file_git_leaves_out`).
  - A `git mv` during a sync said to be a save, `nv status` after a switch during a sync, a
    slow `nv hook claude` in two seeds and twelve runs that did not agree with the twin in the
    end: written down in `TODO.md`.
- **Many writers on a local server**, against a model of the lines each writer added: 191 seeds,
  74,582 commands, 1,308 kills (and 239 just after the server answered), 6,482 pushes, 3,654
  syncs, 176 forks (44 of them forks of forks); and 35 runs of writers at once (67,152
  commands, 2,435 kills).
  - **A safe-range refusal got past.** A fork was refused only where the branch the parent was
    on had commits not pushed. One kept on another branch, reset away or set aside went with the
    fork, which could go to it, amend it and put back a line the parent had removed on the ref.
    In a fork, what the parent made before the fork is not the fork's to go to
    (`a_fork_does_not_take_the_parents_commits_not_pushed_for_its_own`).
  - **A safe-range refusal got past.** A commit made while `nv fork` started went with the fork:
    it was counted before the fork held the workspace. It is counted again once held
    (`a_commit_made_while_a_fork_starts_is_counted`).
  - A checkout of the store at a branch with another workspace's commits not pushed: written
    down in `TODO.md`.
- **Snapshots, restores, checkouts and forks**, against a model of states: 63 seeds and 47,168
  commands, 299 seeds of writers at once (273,702 commands, 9,657 kills), 454 seeds as a user
  that may not read everything, and 267 seeds of restores of 400 files under four writers.
  - **Work lost inside the range.** A small save taken out by an exchange waited in memory to be
    stored, and with the disk full the command's failure removed its file. It is in the store's
    segment before it is taken for kept.
  - **Work lost inside the range.** Under `.nv/aside`, a later command of the same process number
    replaced what an earlier one had kept there
    (`what_is_kept_aside_is_not_written_over_by_a_later_process_of_the_same_number`).
  - **Work lost inside the range.** What could not be moved to `.nv/aside` (no inode left) was
    swept away with the rest (`what_cannot_be_moved_aside_is_not_swept_away`).
  - **Work lost inside the range.** A restore that set a file aside to remove it then removed the
    path again, and with it a save renamed over the path in between; and a directory exchanged
    back put a second writer's save where the command's own file had been, which was then
    removed. Both are kept (the reviewer's races, 0 lost of about 14,000 paths taken from
    writers).
  - A fork stopped by an unreadable file in `.nv/aside`, a save in the window of a restore
    that finishes one cut short (`limitations.md`), and the change time a last look leaves out:
    written down.
- **The server, given its address and nothing else**: about 9,000 requests to about 230
  repositories. Nothing lost and no repository reaching another's.
  - A label granted a new key kept what its old key had declared, held by the new one, with no
    `released` event. A new grant lets go of them, as `revoke` does
    (`a label granted a new key lets go of what its old key declared`).
  - A rule asked for `MAIN` beside `main` was answered that `MAIN` had no commit yet, which no
    push can give it. It is told the ref it differs from in case
    (`a ref that differs from one here only in case is not told to push its first commit`).

Counted towards three clean rounds: not this one. Work was lost by a Git commit made while a
sync wrote, by saves a restore took out and could not keep, and two refusals of the safe range
were got past by forks.

## The sixty-third round

Kept to the safe range, on f6c4500, with the same three random testers, a fourth of forks and
many writers, and an adversary of the server, on a local server.

- **Beside Git**, against Git in a twin directory, with commands paused while they placed files:
  - **Work lost inside the range.** A Git commit made while `nv restore` went back over commits
    (`before-sync` over what a sync brought, `pushed` over the workspace's own) left the files the
    restore wrote as a revert of what Git's commit stood on, and the next `nv commit` and `nv push`
    took the other writer's work off the ref. They are put back as Git's commit has them
    (`beside_git_a_git_commit_during_a_restore_does_not_revert_what_it_stands_on`).
  - **Work lost inside the range.** A save renamed in while a sync or a restore that had been cut
    short was finished was written over: finishing, nv wrote without swapping. Finishing swaps as
    a first run does, and keeps what comes out (`a_save_made_while_a_sync_cut_short_is_finished_is_kept`,
    `a_save_made_while_a_restore_cut_short_is_finished_is_kept`). The sync's message named a
    restore that the restore refuses (the state is from before the sync); it names a checkout.
  - A file saved whole while a sync was to leave both versions in it was said to be the sync's
    merge, with "0 files written", and settling it as one published the save over the other
    writer's line. It is said to be a save made while the sync wrote
    (`a_file_saved_while_a_sync_writes_is_not_said_to_be_merged`).
  - A directory Git is told to leave out, where the ref brings a file, stopped a sync half-way
    on "Is a directory", and every command after was refused until the directory was moved. It
    is found before anything is written, and what is in it named
    (`beside_git_a_sync_does_not_stop_half_way_on_a_directory_git_leaves_out`).
  - A pipe's wording, an empty report from the hook during a sync, and a note left by a Git move
    while files were placed: written down in `TODO.md`.
- **Forks and many writers on a local server**, against a model of the lines each writer added:
  - **A safe-range refusal got past**, four ways. A fork took the parent's commit not pushed for
    its own by `nv git merge` of the parent's branch (only `switch` and `checkout` were held to
    the fork's own commits), by `nv restore` to the parent's mark of it or the id it was kept
    under, by sending again a push of the parent's not heard back from, and by settling a merge
    the parent had stopped. Each is refused now
    (`a_fork_does_not_take_the_parents_commits_not_pushed_for_its_own`,
    `a_fork_in_the_safe_range_waits_for_the_parents_push_to_be_heard`,
    `a_fork_in_the_safe_range_waits_for_a_stopped_merge`).
  - A sync after `git switch` and `nv remote` that took the older branch for a commit to make
    again, a raw Git commit during a fork's copy, and one seed not reduced: written down in
    `TODO.md`.
- **Snapshots, restores, checkouts and forks**, against a model of states:
  - **Work lost inside the range.** A writer that opened a file to write it in place before a
    restore swapped it out, and wrote after the restore had read it, wrote into the file the
    restore then removed. A file written to after it was read is moved to `.nv/aside` instead
    (`a_write_into_a_file_a_restore_swapped_out_after_it_was_read_is_kept`).
  - A save that is a copy of another file, taken out by a restore killed just after its
    exchange, was dropped by the next command as content the store had: its bytes are in the
    store, and which path held them is not. Written down in `limitations.md`.
- **The server, given its address and nothing else**: about 20,000 requests to about 230
  repositories. Nothing lost and no repository reaching another's.
  - A commit whose message held a NUL was taken: Git's commit makes none, and its
    `fsck --strict` calls it `nulInCommit`. Both sides now refuse a NUL anywhere in a commit one
    hands the other (`a NUL in a commit's message is refused, as Git's fsck refuses it`, and
    `commit::tests::a_header_is_held_to_what_git_takes_where_a_server_hands_it_over`).
  - A key could declare 256 paths on each of 6,000 refs nobody pushed to; none of it lapsed, and
    taking the key back let go of 1.5 million declarations in one step, holding the repository
    4.3 s. A label now holds declarations on at most 64 refs at once, and its own lapsed ones are
    let go of when it declares again
    (`a label holds declarations on a bounded number of refs, so taking its key back costs a bounded step`).
  - Links at `.gitattributes`, `.gitignore` and `.mailmap` (and their NTFS short names) are
    taken, which `git hash-object` refuses. Not changed: Git's own `git add` and `git commit`
    make them, `git fsck --strict` passes them with a warning, and a receiving Git with
    `receive.fsckObjects` takes them with one; Git and nv both read those files without following
    a link (`read_regular`), so nothing is read beyond one. Only a link at `.gitmodules` is
    refused, as Git refuses it.

Counted towards three clean rounds: not this one. Work was lost by a Git commit made while a
restore wrote, by saves made while a cut-short sync or restore was finished, and by a write in
place that straddled an exchange; and four refusals of the safe range were got past by forks.

## The sixty-fourth round

Kept to the safe range, on 42080e7, with the same three random testers and an adversary of the
server, on a local server.

- **Snapshots, restores, checkouts and forks**, against a model of states:
  - **Work lost inside the range.** A file under a directory, reported as written after the
    directory was made a file (or a link) of the same name, was committed without the file: the
    report named a path that no longer is one, and nothing looked at what stood in its place. A
    reported path now brings in the first of its directories that is not one any more
    (`a_reported_path_under_a_directory_made_a_file_brings_the_file_in`). Found in a fork.
  - **Work lost inside the range.** A workspace moved away, or a link put at its path, while a
    restore or a sync placed files: the command went on writing and removing at the path, in
    what was now another directory. Before each placing it now asks whether the workspace is
    still the one whose lock it holds, and stops, saying so, where it is not
    (`a_restore_does_not_write_into_what_was_put_where_the_workspace_was`).
  - A save a sync took out of a path, the sync killed just after the exchange, was left in
    `.nv/writing`, where no command looked for it. The sync that finishes it moves it to
    `.nv/aside` and says so
    (`a_save_taken_out_by_a_sync_killed_after_its_exchange_is_kept_by_the_finishing_sync`).
  - `restore pushed` cut short never naming the id it set aside, the watcher's reports after a
    restore cut short, and marks with names that look like checkpoints: written down in `TODO.md`.
- **Beside Git**, against Git in a twin directory, with commands paused while they placed files
  and killed in between:
  - **Work lost inside the range.** `nv restore <dir> before-sync` was killed, and a
    `git commit -am` was made while the restore that finished it wrote. Git's commit held the
    files as the undo had written them, a revert of what the sync brought; nv took it in, and
    the next `nv commit` and `nv push` took the other writer's work off the ref. The same
    happened when Git's commit caught part of a first run's writes. The files nv had written,
    still as it wrote them, are put back as they were where the two last agreed, a change on top
    of Git's commit, and said
    (`beside_git_a_git_commit_while_a_killed_restore_is_finished_does_not_revert_what_it_stands_on`).
  - **Work lost inside the range.** A `git commit` made after the undo was killed and before it
    was finished: the undo, finished, took Git back to before the sync, and Git's commit was on
    no branch. The undo is not finished over a move of Git's: nothing is written, commits and
    pushes stay refused, and the way on is said (`git reset --soft` to where the undo began)
    (`beside_git_a_git_commit_after_a_killed_restore_is_not_dropped_by_finishing_it`).
  - **Work lost inside the range.** A directory Git is told to leave out, made where a file the
    ref changed was, after a sync was killed: the sync that finished it went past, where a sync
    begun then refuses, and the next commit removed the ref's file from the ref. It refuses as
    one begun then
    (`beside_git_a_finishing_sync_refuses_what_is_left_out_where_the_ref_brings_a_file`).
  - A sync killed, then the commit it stood on (which the ref has) amended with Git: every
    command was refused, with no way out said. The way out is said, and works
    (`beside_git_a_sync_cut_short_and_an_amend_of_what_the_ref_has_says_the_way_out`).
  - A restore that could not remove a directory made where a file was stopped again naming only
    the path. It says why, and what to do
    (`a_restore_that_cannot_remove_a_directory_made_where_a_file_was_says_why`).
  - Two seeds stuck after the ref moved before a finishing run, and one asking for a settling
    already committed, not reduced; and four wordings: written down in `TODO.md`.
- **Many writers on a local server**, against a model of the lines each writer added: nothing
  lost. `nv git branch -D` of a branch another workspace on the store has checked out, and
  `nv git rev-parse HEAD^0` refused in words not Git's: written down in `TODO.md`.
- **The server, given its address and nothing else**: the adversary sent about 21,000 requests (10,364 from the old fuzzer over two seeds, 6,476
  from a new one that pushes files and whole directories against a model of each ref's tree and
  clones every ref with `nv` at the end, over seven seeds; the rest from 150 regression scripts and
  30 new probes) to about 350 repositories. Every earlier repro behaved as in the last round. No data
  was lost and no key reached what it may not. What it found:
  - **Provenance left out a second landing.** X landed on `dev` as X'; a writer that had synced
    `dev` sent X' to `feat`, where it landed as X''. Asked of X', provenance said only how X' came.
    The answer now has `sent`, where a landing went next, and `nv team provenance` says it.
  - **A key that only reads held the server.** `fetch/trees` bounds what comes after the first
    directory, not the first: a flat directory of 520,000 entries (23.8 MiB) was checked again and
    made an object of each entry on every read, 2.3–2.9 s, while another repository's `refs` waited
    2.2 s (four at once 6.3–7.5 s). A read now looks only for the directories it names: 0.51 s, four
    at once 1.6 s, the other repository waiting at most 1.2 s.
  - **Handing over a directory the repository has cost as much as a new one.** The same directory
    handed over again was checked and its 520,000 entries noted again: 4.5 s each, four at once
    15–16 s, another repository waiting 8–10 s. One the repository has is now neither checked nor
    noted again, and the files below are found once each by a table, not a sort: four at once 1.5 s,
    the other waiting 0.8 s.
  - **A pin asked again made a second candidate** and a second `pinned` event; it is now answered
    as it was, while the candidate stands.
  - **Commit headers Git takes and the server refuses** (a second `author` or `committer` after the
    committer's): kept, and written down in the limitations, since nv and another tool could then
    disagree on who made the commit.

Counted towards three clean rounds: not this one. Work was lost by a fork's report of a path
under a directory made a file, by a workspace moved while a command placed files, and, beside
Git, by Git commits made while or after an undo of a sync was cut short and by a finishing sync
that went past a directory left out.

## The sixty-fifth round

Kept to the safe range, on 88af03b, with the same three random testers and an adversary of the
server, on a local server.

- **Snapshots, restores, checkouts and forks**, against a model of states (31 seeds, 22,057
  commands, 852 kills), on one shared store (494 seeds, about 449,000 commands) and as a user who
  may not read every file (738 seeds, about 237,000 commands):
  - **Work lost inside the range.** A workspace swapped with its own fork (`mv w w.moved; mv f w`)
    while `nv commit` read a large file: what the commit recorded went by path into the fork,
    whose ref moved to the commit and whose own commit dropped off its branch; its next push
    published the other workspace's commit. Swapped with another workspace, or with a plain
    directory, the command set that one's head, ref and log to commits its store did not have, or
    gave it a `.nv`, and exited 0. A command checked only before each file it placed that the
    workspace was still the one whose lock it held. Every file that says where a workspace or a ref
    stands, and every log, is now written only once that holds of each workspace the command holds
    whose directory the file is under (`a_commit_writes_nothing_into_a_workspace_put_where_its_own_was`).
  - `since --recorded`, after a directory a reported path was under was made a file, left the
    file out. It looks at it now, as a snapshot does
    (`a_look_at_reported_paths_under_a_directory_made_a_file_sees_the_file`).
  - `restore --recorded` in the same case, to a state that does not need the directory: the file
    is left on disk, untracked, and the state kept as what was on disk does not have it (nothing is
    lost; where the state needs the directory, the restore refuses, as it should). And
    `nv record W ../w/a`, a path inside the workspace named through its parent, is refused: both
    written down in `TODO.md`.
- **Beside Git**, against Git in a twin directory, with commands paused while they placed files
  and the workspace moved in between:
  - **Work lost inside the range.** The workspace moved while the pre-commit hook of
    `nv commit` ran: Git, handed the path of nv's own index, found none there, and committed an
    empty tree, which nv then published. On Linux Git is now handed the index through the
    directory Git is handed open, which follows the move, and which Git holds for as long as it
    runs (`a_commit_whose_workspace_is_moved_while_its_hook_runs_holds_every_file`). Elsewhere this
    is still open (`limitations.md`).
  - **Work lost inside the range.** A blob replaced with `git replace`: nv read the commit
    through the replacement and published its content under the commit's Git id, which the
    other side then made into another commit. A commit or tree replaced left every push refused,
    naming a cause that was not it. nv's Git does not follow replacements
    (`a_replaced_object_is_not_what_a_commit_holds`); the hooks Git runs for nv still do as the
    user's environment says.
  - A command run as `.` from inside the workspace, the workspace moved while it placed files:
    the files followed the directory and the store kept the old path. The store was made again
    where the workspace had been, and the moved workspace's file was rewritten to name it, after
    which every command there said "is not a store". A workspace is now opened by its full path
    whatever it is given as, and the command stops as one given the full path does
    (`a_restore_run_as_dot_stops_when_the_workspace_is_moved`).
  - A file made a directory, staged whole with `git add -A`, is refused by `nv commit`; and
    three wordings: written down in `TODO.md`.
- **Many writers on a local server**, against a model of the lines each writer added: nothing
  lost.
  - A link put where a directory was while a restore placed files under it: the restore wrote
    through the link, outside the workspace. Each file is now written and removed from its
    directory opened one name at a time, never through a link
    (`a_restore_writes_nothing_beyond_a_link_made_where_a_directory_was_while_it_placed`,
    `a_hard_reset_writes_nothing_beyond_a_link_made_where_a_directory_was_while_it_placed`).
  - `nv team provenance` given a commit's Git id, as `nv git log` shows it, said it knew no such
    commit. It looks the id up in the workspace it is run from, in full or as a prefix.
  - A bare "No such file or directory" when the workspace was moved after the last file was
    placed, and one seed (9914) where a squash brought back lines another writer had taken out
    after a hard reset and a restore, not reduced: written down in `TODO.md`.
- **The server, given its address and nothing else**: the adversary sent about 29,000 requests,
  over the old fuzzers and new probes. No data was lost and no key reached what it may not. What
  it found:
  - A label granted again with its own key's hash, as `read` or `supervisor`, kept what it had
    declared: the key could no longer release it, and every other label was refused those paths
    until it lapsed. It is let go of, as when the label is given a new key.
  - Refs started on refs 66 deep were taken, and `nv clone` follows 64. The server takes a ref
    started on another no deeper than that (`STARTS_MAX`).
  - A ref started on another ref's commit does not find history below its start when a client
    asks where it stands, and sync, pin and push were refused as "started from other commits":
    written down in `limitations.md`.
  - `say/<label>` to a label no key has is taken; a key made `read` while its body came is
    refused in words that say it was taken back: written down in `TODO.md`.

## The sixty-sixth round

Kept to the safe range, on 28e4d37, with the same three random testers and an adversary of the
server, on a local server.

- **Beside Git**, against Git in a twin directory (169 seeds, about 17,700 steps, 958 kills,
  807 commits paused while an editor or Git acted, and 192 earlier scripts again):
  - **Work lost inside the range.** A file Git stopped tracking (`git rm --cached`) was
    published again where a `.gitignore` line negated a rule for it (`!keep.log`): the note of
    what Git stopped tracking was one rule among the others, and a later `!` undid it. The note
    now outranks every rule
    (`a_file_git_stopped_tracking_stays_out_whatever_the_rules_say_of_it`).
  - **Work lost inside the range.** A file Git added and stopped tracking in commits nv had not
    followed yet, one by one, was not known to be untracked: only the commit nv followed to was
    looked at. The first-parent line from there back to where nv last agreed with Git is looked
    at now, 256 commits at most
    (`a_file_git_added_and_stopped_tracking_since_nv_last_followed_stays_out`).
  - A path reported twice was kept aside twice, and the commit said two things of one path; a
    look while a killed commit's step still ran said Git's lock was left behind; a workspace moved
    while Git made the commit said Git had not made it. Fixed, each with a test.
- **Many writers on a local server**, against a model of the lines each writer added (199 seeds,
  1,526 writers, about 84,500 commands, 1,155 kills, 3,043 moves of workspaces, 624 forks), and a
  new tester of going back after history was rewritten (127 seeds, about 36,000 commands):
  - **Work lost inside the range.** After `nv git reset --hard` below what the workspace had
    pushed, `restore` to a snapshot on top of the pushed commit stood on the commit as its own,
    and a later commit brought back a line another writer had since taken out (seed 9914 of the
    sixty-fifth round, reduced). The commits between where the workspace was reset to and the
    pushed one must all be the workspace's own, or the restore is refused
    (`a_snapshot_below_what_was_pushed_is_not_gone_to_as_ones_own_after_a_hard_reset`).
  - **Work lost inside the range.** A fork made while its workspace was swapped with another
    (each moved to the other's path) copied the other's files under the first one's lock, said
    "forked", and its first push took the other workspace's work off the ref. A fork is refused
    unless the workspace it holds is still where it was once the copy is made
    (`a_fork_of_a_workspace_swapped_with_another_while_it_copies_is_refused`).
  - A store cut back, or put back from a copy, under a workspace that had committed and synced
    since: the files the sync wrote became the workspace's own change, and a commit took back
    what another writer had done; a clone in the same case fell back to no commit at all. A
    machine that goes down cannot do this (a commit is durable before anything names it), and nv
    said it had. It now falls back to the newest commit its log names that the store has, says
    the store was put back, and stops the command once before doing anything
    (`a_store_put_back_under_a_commit_is_not_called_a_crash`). What a sync wrote is still taken
    for the workspace's change: outside the safe range (`trial.md`).
  - Another store put at a checkout's store path, a path made again after a command noticed the
    workspace had moved, and two wordings: written down in `TODO.md`.
- **Snapshots, restores, checkouts and forks**, against a model of states (1,381 seeds, about
  1.05 million commands, 33,800 kills, 106,000 restores, 77,000 checkouts, 3,500 forks):
  - **Work lost.** On a file system that keeps whole seconds (ext3, ext4 with 128-byte inodes,
    HFS+, FAT, network file systems over these), an edit of the same size in the second nv looked
    at a file, or wrote it, was taken as unchanged: the next snapshot said nothing changed, and a
    restore wrote over the edit (5 of 5 with plain writes; Git saw it). A file whose change time
    falls on the second is taken to be on such a file system, and its times to stand for a whole
    tick, two seconds for FAT: such a file is read again until a look is that far past it (`a_time_kept_in_whole_seconds_is_doubted_for_its_whole_tick`, and the reviewer's
    four scripts on an ext4 with 128-byte inodes, which lost the edit before and keep it now).
  - **Work lost.** A restore, a sync or `nv git reset --hard` vouched for every file it wrote as
    unchanged up to the end of the command: an edit made while it went on writing other files,
    its time put back (`touch -r`, `cp -p`, `rsync -t`), was taken for nv's own and written over
    next time. Each file is vouched for up to the moment it was put in place
    (`an_edit_made_while_a_restore_writes_other_files_is_seen_whatever_its_time`).
  - A checkout of a snapshot by its id makes it a commit there, which a push publishes; names of
    marks over 64 characters, a doubled flag, a nested workspace's files listed as not recorded,
    files under `.NV` and the like that stop every snapshot, and a killed fork's copy left
    behind: written down in `TODO.md`.
- **The server, given its address and nothing else**: no data lost and no key reaching what it
  may not. An operation named past its first part (`fetch/objects/extra`) was taken as the
  first; it is "unknown operation" now. What a candidate answers is bounded (the newest 1,024
  checks, and how many there are).

## The sixty-seventh round

Kept to the safe range, on e63b86b, with the same three random testers and an adversary of the
server, on a local server. Three of the four ran part of their work on a file system that keeps
whole seconds (ext4 made with 128-byte inodes, loop-mounted), the gap the sixty-sixth round
opened.

- **Beside Git**, against Git in a twin directory (150 seeds, 11,882 steps, 299 kills, 203
  restores, 108 of them with a write in the window, and 199 earlier scripts again). On the
  whole-second file system only, each fixed and checked with the reviewer's script, which lost
  the work before and keeps it now:
  - **Work lost inside the range.** nv noted "nothing staged" with Git's index's device, inode,
    size and times. Git replaces the index through `index.lock`, so its inode goes back and forth
    between two numbers, and two more writes in the second nv looked gave the very stamp it had
    noted: a sync, then a push, wrote the ref's version over what the user had staged (3 of 3).
    An index written within its tick is not noted
    (`an_index_written_within_its_tick_is_not_known_by_its_stamp`).
  - **Work lost inside the range.** A commit beside Git checks, once it has Git's lock, that the
    index is the one it read what is staged from. Two `git update-index` writes in the same
    second brought back its inode, size and times, and the commit took in contents staged while
    it prepared, never on disk (8 of 8; the twentieth-round finding again). An index written
    within its tick is known by what it holds too.
  - **Work lost inside the range.** A restore or a sync that looked at a file, then had it
    written in place with the same size in that second, took it as it was looked at: the restore
    kept the bytes before the edit and wrote over it, and the sync said nothing (3 of 3). A look
    taken within the file's tick says nothing of what it holds, and the file is read again
    (`a_moment_taken_within_the_files_tick_does_not_name_what_it_holds`).
- **Many writers on a local server**, against a model of the lines each writer added (95 seeds,
  653 writers, about 41,700 commands, 384 kills, 3,451 writes followed at once by an edit of the
  same size in the same second, 223 forks), on the whole-second file system: no work lost. A
  fork on the same store and the same branch as its workspace moves the branch under it, and the
  workspace cannot switch back once it leaves: written down in `TODO.md`.
- **Snapshots, restores, checkouts and forks**, against a model of states (about 320 seeds and
  272,000 commands, 9,600 kills, 23,000 restores, 17,600 checkouts; 73 of the seeds on the
  whole-second file system):
  - **Work lost.** On a file system that keeps whole seconds, a `chmod` (even to the same mode),
    a hard link or nv's own fork moved a file's change time to the second and left its
    modification time old; a look noted both, and an edit of the same size in that second with
    its modification time put back had all three as noted. Every look from then on took the
    file as unchanged, a commit published the bytes before the edit, a restore wrote over it,
    and reporting the write did not help (5 of 5 looks, 8 of 8 reports, 3 of 3 with a watcher).
    The sixty-sixth round doubted a file whose modification time fell within its tick; one whose
    change time does is doubted too
    (`a_file_changed_in_any_way_within_its_tick_is_read_again`, and the reviewer's five
    scripts, which lose nothing now).
  - `restore --recorded` writes into a workspace checked out inside the workspace, `nv checkout`
    makes one inside a store, and `~+1` is taken as `~1`: written down in `TODO.md`.
- **The server, given its address and nothing else**: no data lost and no key reaching what it
  may not (about 13,500 new requests, and every earlier probe again). `provenance` listed every
  landing of a commit, 2.23 MB for 6,000 refs and past what may cross from the object at some
  90,000; it lists the first 64 and says how many there are. `log/<ref>` of a ref that does not
  exist answered 200 `[]`; it is 404, as `since` is.

## The sixty-eighth round

Kept to the safe range, on 8a82b2b, with the same three random testers and an adversary of the
server, on a local server, part of it again on a file system that keeps whole seconds.

- **Beside Git**, against Git in a twin directory (92 seeds, 6,657 steps, 4,244 nv commands, 223
  kills, 840 windows in which Git acted while nv wrote):
  - **Work lost inside the range.** A `git commit` made while `nv restore` wrote the files of a
    state was taken in by the next nv command as Git's move, and the files the restore had
    written, which were the state's and not Git's commit's, were published over it by the next
    `nv commit`: what Git had committed was reverted, on either file system (`commit -- path`,
    `commit -a`, `commit --amend`). A restore that finds Git moved once it has written notes the
    paths it wrote (`.nv/git-restored-over`), and following Git's move puts those of them Git's
    commit changed back as Git's commit has them, and says so; the state restored to still has
    them as they were (`a_git_commit_made_while_a_restore_writes_is_not_reverted`,
    `a_git_commit_of_every_file_made_while_a_restore_writes_is_not_reverted`, and the reviewer's
    script, which holds now).
  - On the whole-second file system, a file that a sync or a push had written of the ref's, then
    Git committed back as it was, was left as the ref's: whether it was still as nv wrote it
    rested on its times alone, and they were in doubt. Where the times are in doubt the content
    answers. A `git reset --hard` in the same window leaves `nv status` listing a file Git calls
    clean: written down in `TODO.md`.
- **Many writers on a local server**, against a model of the lines each writer added (56 seeds,
  368 writers, 24,360 commands, 181 kills, 1,014 pushes, 574 syncs, 705 restores, 102 forks):
  no work lost, and nothing found.
- **Snapshots, restores, checkouts and forks**, against a model of states (652 seeds, about
  526,000 commands, 19,800 kills, 47,200 restores, 38,700 checkouts and more than 1,100 forks):
  no work lost. The hook that records an agent's write said nothing when the write could not be
  noted (a full disk); it says so, and the snapshot it takes then looks at everything
  (`a_hook_that_cannot_note_a_write_says_so`). A plain restore stopped by a directory it may not
  write in names it in other words: written down in `TODO.md`.
- **The server, given its address and nothing else**: no data lost and no key reaching what it
  may not (about 45,000 requests to some 200 repositories). `divergent/<ref>` of a ref that does
  not exist answered 200; it is 404, as `log` and `since` are. A push's statement may carry
  contents nothing names, and `events/all` past the end answers with nothing: written down in
  `TODO.md`.

## The sixty-ninth round

Kept to the safe range, on 59cf18d, with the same three random testers and an adversary of the
server, on a local server, part of it on a file system that keeps whole seconds and part on small
disks filled while nv wrote.

- **Beside Git**, against Git in a twin directory and scenarios around each window in which Git
  acted while nv wrote (about 308 scenario runs, 8,000 commands, 244 kills, 1,500 checks against
  the oracle; the 224 regressions of earlier rounds held):
  - **Work lost inside the range, twice.** A `git commit --amend` or a `git reset [--soft]
    HEAD~1` made while a sync or a push wrote the ref's files left the ref's change on disk as the
    workspace's own, and the next push took another writer's later revert back: following Git's
    move put back what the sync wrote only where Git's commit stood on the point where the two
    last agreed, and an amend or a reset back does not. It is put back wherever the workspace kept
    its own commit
    (`beside_git_a_git_amend_or_reset_back_during_a_sync_does_not_make_the_refs_change_the_workspaces`).
    And a Git commit, amend or reset made while `nv restore before-sync` (or `pushed`) went back
    over the workspace's own commit published a revert of another writer's work with the next
    `nv commit`: a restore that went back over commits and finds Git moved notes what it wrote
    (`.nv/git-went-back-over`), and following Git puts those files back as Git's commit has them
    (`beside_git_a_git_move_during_before_sync_over_the_workspaces_own_commit_keeps_the_refs_work`).
  - A `git reset [--soft] HEAD~1` made while `nv restore` wrote a state of the commit reset from
    put the restore's file back "as Git's commit has it", the commit reset to, which neither had
    written: what is put back is what changed between where the first-parent lines of the two
    meet and Git's commit, and a move back changes nothing
    (`a_git_reset_back_made_while_a_restore_writes_keeps_what_the_restore_wrote`).
  - A `git reset --hard` in a sync's window left `nv status` listing a file Git called clean
    (the sixty-eighth round's `TODO.md`): a file the sync looked at and left unwritten is looked at
    again (`beside_git_a_git_reset_hard_during_a_sync_leaves_status_as_the_files_are`).
- **Many writers on a local server**, against a model of the lines each writer added (92 seeds,
  630 writers, 44,232 commands, 347 kills, 83 of them the moment the server answered, 1,764
  pushes landed, 1,017 syncs, 1,243 restores, 196 forks, 3,525 edits in the second a command
  looked): no work lost, and nothing found.
- **Snapshots, restores, checkouts and forks**, against a model of states, on small disks filled
  at random while nv wrote (about 840 seeds, 429,000 commands, 12,000 kills, 34,000 restores):
  no work lost. A restore cut short half-way by a full disk exited 2, which reads as a refusal
  that did nothing; it exits 1, as one done but for some files does
  (`a_restore_cut_short_is_one_that_did_something`). An append that ran out of room left part of
  a record at the segment's end, and `nv verify` called the store damaged until the next append;
  the command whose append failed cuts it (`an_append_that_ran_out_of_room_leaves_no_torn_end`).
  A restore that ran out of room left its own part-written copies, one of which the next command
  set aside for good as a writer's; they go with the failure
  (`a_restore_that_ran_out_of_room_leaves_no_copy_of_its_own_behind`). What a killed restore
  leaves in `.nv/writing`, and how looks fail on a full disk: written down in `TODO.md`.
- **The server, given its address and nothing else**: no data lost and no key reaching what it
  may not (about 40,000 requests to some 500 repositories). A pin from a ref that does not exist
  answered 409; it is 404. A declaration on a ref nobody had started was outlived by a push that
  started the same ref in another case; such a ref is refused, as one beside a ref there is. An
  adoption `from` another repository has it look up every content the directory names in one
  request: written down in `limitations.md`.

Beside Git lost work, and the sixty-ninth is not counted as clean.

## The seventieth round

Kept to the safe range, on 5556399, with the same three random testers and an adversary of the
server, on a local server, part of it on small disks filled while nv wrote and part with write
failures injected at every write of a command.

- **Beside Git**, against Git in a twin directory and scenarios around each window in which Git
  acted while nv wrote (about 200 scenario runs, 5,000 commands, 45 kills, 500 comparisons; the
  229 regressions of earlier rounds held):
  - **Work lost inside the range.** A Git operation started while `nv restore before-sync` went
    back over the workspace's own commits, and stopped without moving HEAD (a cherry-pick that
    conflicts or comes out empty, a `merge --no-commit`), was concluded with Git; the next
    `nv commit` took Git's commit in with the restore's files as the workspace's own change, and
    its push reverted another writer's work. The note of what the restore wrote over is now
    written where Git is in the middle of something too, not only where HEAD moved
    (`beside_git_a_git_operation_stopped_during_before_sync_keeps_the_refs_work`).
  - A sync or a restore that finds Git in the middle of an operation once its files are written
    exits 2, which elsewhere says nothing was touched; `nv check` then advises `nv reconcile .`,
    which refuses while Git is busy, and the branches nv keeps for Git pile up: written down in
    `TODO.md`.
- **Many writers on a local server**, against a model of the lines each writer added (114 seeds,
  700 writers, 47,618 commands, 502 kills, 2,202 pushes of which 2,045 landed, 1,262 syncs,
  1,434 restores, 191 forks, 508 disk fills, and about 811 scenarios on a disk with 0 to 3.4 MB
  free):
  - **Work lost inside the range.** After a sync, a `nv git reset --soft` below the synced commit,
    a commit and a push the server refused, `nv restore ~1` (or a mark, or a snapshot from before
    the sync) went ahead, and the commit after it took the other writer's work off the ref. The
    refused push had saved where the workspace stood as the place it last heard the ref, below
    the sync; a place below the one heard is not saved
    (`a_refused_push_does_not_open_a_way_back_past_a_sync`).
  - `nv publish` waited without end, and said nothing, where `.nv/checks` could not be made (a
    full disk, or a file under that name): the wait for the conditions took a lock it could not
    have for one another runner held, and asked again every 50 ms until the command's limit. It
    is an error that names the directory
    (`a_wait_that_cannot_have_the_runners_lock_says_so`).
  - A push that landed and then could not write `.nv/landed-apart` for room said only that, and
    `nv pending` listed the commit as not pushed. It says the push landed, as other failures
    after landing do, and the next push asks the ref
    (`a_push_that_landed_says_so_where_its_note_cannot_be_written`).
- **Snapshots, restores, checkouts and forks**, against a model of states (247 seeds, 78,000
  commands, 1,421 kills, 4,026 restores, 5,574 checkouts, 749 forks, 5,779 disk fills; 33 sweeps
  that fail a command at each of its writes, 480 runs cut twice, 253 seeds of two writers on one
  store with failures injected):
  - **Work lost inside the range, twice.** An `nv git` command (a look among them: `status`,
    `diff`, `log -1`) that set snapshots aside to show them as Git would, and was killed or ran
    out of room before the workspace file was replaced, left an index of the commit with a
    workspace of the snapshot; the next `nv commit` published a tree nobody had (a file of the
    snapshot's gone, a link of an older one back). Before the index is saved, what it held is
    noted ahead (`.nv/index-ahead`), as a move of the head does elsewhere
    (`a_look_in_gits_terms_cut_short_leaves_the_next_commit_what_is_on_disk`).
    And two workspaces on one store, with the disk filling now and then, left runs of zeros
    inside the segment and a snapshot naming an object that was gone: an append that failed cut
    the segment back to where it had begun, taking records another workspace had appended
    whole and taken in meanwhile. It cuts only the torn end past the last whole record, and a
    store whose segment is found shorter than what was read from it is written to no more
    (`a_failed_append_does_not_cut_what_another_workspace_took_in`).
  - A command that ran out of room after its work was done (a snapshot, a commit, `nv git
    commit`, a restore) exits 2 with the system's reason; a failed `nv git commit -a` leaves its
    files staged; a checkout that ran out of room leaves its copy of the tree in the store's
    cache until the next checkout: written down in `TODO.md`. A mark whose file could not be
    written left an empty `.nv/marks/.<name>.tmp<pid>`; a file replaced whole removes what it
    began with the failure (`a_whole_write_that_fails_leaves_no_copy_of_its_own`).
- **The server, given its address and nothing else**: no data lost and no key reaching what it
  may not (about 51,000 requests to some 170 repositories; 177 promotions raced by up to twelve
  threads). A `merge=union` path is not merged where its `.gitattributes` is over 256 KiB, and
  the 409 does not say why: written down in `server.md`.

Work was lost four times, and the seventieth is not counted as clean.

## The seventy-first round

Kept to the safe range, on 2992552, with the same three random testers and an adversary of the
server, on a local server, part of it on small disks filled while nv wrote and part with write
failures injected at every write of a command.

- **Beside Git**, against Git in a twin directory and scenarios around each window in which Git
  acted while nv wrote (280 runs of the stopped-operation matrix, 25 seeds of 631 commands with
  46 kills of nv and 32 of Git, 12 seeds of 360 steps with 148 kills; the 233 regressions of
  earlier rounds held):
  - **Work lost inside the range.** A `git merge --no-commit`, `git merge --squash` or
    `git am -3` that stopped while `nv restore` wrote the files of a state lost the note of what
    the restore wrote over: the next look found Git and nv in step and removed it, and the next
    `nv commit` reverted the merged side. The note stays while Git is in the middle of a merge
    (`a_git_merge_stopped_while_a_restore_writes_is_not_reverted`).
  - A `git merge --squash` in a push's catch-up window leaves `.git/SQUASH_MSG`, and `nv check`
    advises a `before-sync` that refuses: written down in `TODO.md`.
- **Many writers on a local server**, against a model of the lines each writer added (76 seeds,
  454 writers, about 29,500 commands, 244 kills, 1,355 pushes of which 1,324 landed, 745 syncs,
  855 restores, 110 forks, and about 330 scenario runs):
  - **Work lost inside the range.** After a sync, a `nv git reset --soft` below the synced commit
    and a commit, a sync that stopped (a file that cannot be merged, an untracked file in the
    way), a `nv publish` whose push was refused and whose catch-up stopped, or a sync undone
    with `before-sync` wrote down the place it had found on the ref, below the earlier sync;
    `nv restore` to a state from before that sync went ahead, and the next push took the other
    writer's work off the ref. The seventieth round's fix covered only the push's own save:
    a snapshot the sync records, its note for `before-sync` and a catch-up after a refused
    push each wrote the lower place too. While a sync or a push works from a place found
    below where the workspace last saw the ref, what is written down is where it last saw it
    (`a_stopped_or_undone_sync_does_not_open_a_way_back_past_a_sync`).
- **Snapshots, restores, checkouts and forks**, against a model of states (393 sweeps that fail
  a command at each of its writes, 8,308 faulted runs with 3,838 kills and 3,215 disk fills at
  44 die points; 328 seeds of two writers on one store with failures injected, 194,492 commands
  and 5,143 kills; 250 seeds of forks on full disks; 80 seeds of a watcher killed): no work lost.
  - `nv restore <dir> before-sync` after a sync killed between keeping where the workspace stood
    and standing where it went said the catching-up was undone already. It finishes the sync
    first, and says so
    (`before_sync_after_a_sync_killed_once_it_kept_where_it_stood_says_the_sync_was_cut_short`).
  - A sync that ran out of room once it had begun to write exited 2 with the system's reason,
    as a refusal that did nothing would. It says it was cut short and that `nv sync` finishes
    it, and exits 1 (`a_sync_that_fails_after_writing_says_it_was_cut_short`); one that stopped
    before it wrote a file still exits 2, and says the same of how it is finished.
  - `nv git merge` that only moves the branch forward, over a change not committed, said
    checkout's words: case 188. An untracked file in the way of a checkout or such a merge is
    called a local change: written down in `TODO.md`.
- **The server, given its address and nothing else**: no data lost and no key reaching what it
  may not (about 17,500 requests to some 35 repositories; a fuzzer of stale candidates with 162
  retirements and 55 promotions, and one of keys). A push that landed, sent again after its
  ref was put under the `promoted` rule, is answered 403: written down in `TODO.md`.

Work was lost twice, and the seventy-first is not counted as clean.

## The seventy-second round

Kept to the safe range, on 2495983, with the same three random testers and an adversary of the
server, on a local server, part of it with write failures injected at every write of a command.

- **Beside Git**, against Git in a twin directory and scenarios around each window in which Git
  acted while nv wrote:
  - **Work lost inside the range.** A later edit of a file a restore wrote in a merge's window
    was taken for the restore's and put back as Git's commit had it. What is put back is only
    what is still as the restore wrote it, read from the file
    (`a_later_edit_of_a_file_a_restore_wrote_in_a_merge_window_stays`).
  - **Work lost inside the range.** A series of Git's (`git cherry-pick A B`, `git am -3` of two)
    whose first step moved HEAD and whose second stopped, in a restore's or a sync's window: the
    note of what the restore wrote went with the first step, and a sync put a file back as HEAD
    had it over the version the second step had staged. The note stays while Git is bringing
    something in, and a file is put back as Git's index has it then
    (`a_series_of_git_s_stopped_in_a_restore_s_window_keeps_its_change_once_concluded`,
    `beside_git_a_series_stopped_during_a_sync_keeps_its_change_on_disk`).
  - **Work lost inside the range.** A restore killed in the window of a cherry-pick or a merge,
    after it wrote over what Git's move had written and before it noted it, was given up with
    its file left: the next commit reverted what Git brought in. Given up, what it wrote over
    Git's move is put back as Git has it, and said
    (`a_restore_killed_in_a_window_of_git_s_does_not_revert_what_git_brought_in`).
  - **Work lost inside the range.** A `git rebase` of a line holding another writer's synced
    commit made it again as one of the workspace's; after the other writer reverted it, the
    sync took the copy for the workspace's own change and the push took the revert back. Such a
    copy (the same author, message and changes) is merged from what the ref's commit left, as
    `git pull --rebase` drops it
    (`beside_git_a_copy_of_the_ref_s_commit_made_by_a_rebase_does_not_take_back_its_revert`).
  - `nv push` was not refused while Git's index held a conflict of a `cherry-pick -n` or a
    `merge --squash`; it is now (`a_push_waits_for_a_conflict_gits_index_holds`).
- **Many writers on a local server** (6,140 commands, 70 kills, 233 matrix cases, 162 runs on a
  full disk): no work lost. A sync killed once it had moved its head left a file in
  `.nv/writing` that nothing removed; the finishing sync removes it, and each command removes
  the directories it made there as it ends
  (`a_sync_killed_late_is_finished_with_nothing_left_in_writing`).
- **Snapshots, restores, checkouts and forks**, against a model of states (about 205,000 commands
  and 8,000 kills):
  - **Work lost inside the range.** A settling committed apart with a message, the file edited
    again and a commit given no message: the edit was folded into the commit held out of and the
    commit made apart put back on top, so the push published the settled version over the edit.
    The note of the settling is spent once it is committed apart
    (`an_edit_after_a_settling_committed_apart_is_not_folded_under_it`).
  - A link or a directory made where the ref changed a file, while a sync was cut short before
    it wrote, stood as the writer's without a word, and the next push took the other writer's
    change back (it is in the ref's history). It stands and is named with the other changes made
    while the sync was cut short (`a_file_removed_after_a_killed_sync_does_not_wedge_the_workspace`).
  - A sync cut short and finished after the writer made a directory where the ref brings a file
    (or made again, under a directory the ref makes a file of, what the cut sync had removed)
    wrote other files and then stopped on "Is a directory". It refuses first, naming the path,
    as a sync not cut short does (`a_finishing_sync_names_a_directory_in_the_way_before_it_writes`).
  - A `restore pushed` cut short by a full disk advised `nv restore <dir> <id>`, which refuses; it
    names `nv restore <dir> pushed` now
    (`a_restore_pushed_cut_short_by_a_full_disk_names_what_finishes_it`).
  - Smaller findings (exit codes and advice after a full disk) are written down in `TODO.md`.
- **The server, given its address and nothing else**: no data lost and no key reaching what it
  may not. An adoption's list of missing files leaves out files below a directory the repository
  already knows: written down in `TODO.md`.

Work was lost five times, and the seventy-second is not counted as clean.

## The seventy-third round

Kept to the safe range, on 923d2d0, with the same three random testers and an adversary of the
server, on a local server.

- **Beside Git**, against Git in a twin directory (about 960 runs, 231 kills, 2,900 checks):
  - **Work lost inside the range.** The fix of the seventy-second round for a series of Git's
    stopped in a restore's window missed `restore before-sync`: with the second step of a
    cherry-pick or an `am -3` stopped and its version of a file staged, the undo put the file
    back as Git's commit had it, and the next commit published the file without the picked
    change. It is put back as Git's index has it
    (`beside_git_a_series_stopped_during_a_before_sync_keeps_its_change_on_disk`).
  - A commit given no message after a conflicted sync cut short said only that a commit needs a
    message; it says the sync was cut short and what finishes it
    (`a_commit_without_a_message_after_a_cut_sync_says_the_sync_was_cut_short`).
  - Two smaller findings (an explanation that does not fit, a change left in a state unsaid) are
    written down in `TODO.md`.
- **Many writers on a local server** (about 36,000 commands, 261 kills): no work lost.
  `restore pushed` and `restore before-sync` that ended as they should left what they swapped
  out under `.nv/writing`; a sync that left files with both versions left its directory there;
  and a push cut short before it was sent, sent by the next push, was said to be an earlier push
  that had landed. None is left now, and the push says it sent it again
  (`commands_that_end_leave_nothing_under_writing_and_a_push_sent_again_says_so`).
- **Snapshots, restores, checkouts and forks**, against a model of states (about 24,000 commands
  of the settling tester and 892 kills):
  - **Work lost inside the range.** Where the ref made a file a link, or pointed a link
    elsewhere, a removal made after a sync was killed and before the link was written was taken
    for the writer's, and said nothing of; the next push took the other writer's link off the
    ref. The ref's link is put back and named, as a file of text is
    (`a_link_removed_after_a_killed_sync_is_put_back_as_the_ref_has_it`).
  - **Work lost inside the range.** Where the ref made a link a directory, a link pointed
    elsewhere after a sync was killed was named as standing, then put aside and the ref's
    directory written in its place; the next commit published the directory gone while the disk
    had it. The link stands, nothing is written beyond it, and what is published is what the
    disk has; where the kill came after the link was removed, the link made again is named
    before anything is written
    (`what_stands_where_the_ref_brings_a_directory_after_a_killed_sync_is_kept_or_named_first`).
  - A file made again where a sync cut short had removed it and the ref brings a directory: the
    finishing sync wrote other files, then stopped on "File exists", and every sync after it did
    the same. It is named first, and nothing is written (the same test).
  - An untouched directory the ref made a file was named as changed here while the sync was cut
    short, though the ref's file was written
    (`an_untouched_directory_the_ref_makes_a_file_is_not_named_as_changed_after_a_killed_sync`).
- **The server, given its address and nothing else** (about 2,300 requests): no data lost and no
  key reaching what it may not. A push that landed, sent again, got its own commits back with
  their bytes (107 KB in place of 30 KB for 200 commits), where the first answer named them by
  id; the answer is now the same both times (`server/test/e2e.ts`).

Work was lost three times, and the seventy-third is not counted as clean.

## The seventy-fourth round

Kept to the safe range, on 2fbfe9b, with the same three random testers and an adversary of the
server, on a local server.

- **Beside Git**, against Git in a twin directory:
  - **Work lost inside the range.** A `git revert HEAD` made in the window of `restore pushed`
    or `restore before-sync`, before the restore wrote, was taken for a Git commit that had
    taken the restored files in; the file was put back as the revert had it, and the next
    commit published that. Where each file stood in Git before the restore wrote is noted, and
    a commit of Git's that only had what the earlier one had is not taken for one that took
    nv's files in (`beside_git_a_git_revert_made_before_a_restore_wrote_is_not_taken_for_one_that_took_in_its_files`).
  - A push or sync that wrote over a file a stopped `git cherry-pick -n` of a range had staged
    left Git's `--abort` refused; nothing was lost, and it is written down in `TODO.md`.
- **Many writers on a local server**:
  - **Work lost inside the range.** A push killed before it was sent, its commit then taken
    back (a reset past it, or a soft reset and a commit made again): the next push sent the
    noted push again as it was, the commit the writer had taken back landed on the ref, and the
    push said it had been refused with nothing sent. The server now takes a request to withdraw
    a push not heard back from: it says whether the push landed, and where it did not, refuses
    it from then on, a sending still on its way included. The client withdraws a push whose
    commits are no longer on its line, and sends again only one that landed or that it still
    has (`a_push_not_sent_whose_commit_was_taken_back_does_not_publish_it`, and on the server
    "a push not heard back from is withdrawn").
  - `pending` listed the commits a push not heard back from had sent as any not pushed, though
    they had landed; they are marked as sent by that push
    (`pending_says_which_commits_a_push_not_heard_back_from_sent`).
  - `nv publish <dir> extra` printed the whole usage without naming the argument, and `nv
    publish <dir> --message` with no line made `.nv/checks` and its runner's lock first; both
    are refused, named, before anything is made
    (`a_publish_given_wrongly_names_what_and_creates_nothing`).
  - A push that sent 4,095 commits of history ahead of one of its own named all 4,096 ids on one
    line; it names the newest eight of its own and how many more
    (`a_push_put_on_a_newer_tip_names_a_few_of_its_own_commits`).
- **Snapshots, restores, checkouts and forks**, against a model of states:
  - **Work lost inside the range.** A change made while a sync was cut short, and undone after
    the finishing sync, was still listed by `status`, and the next commit published what the
    disk did not have. The files the finishing sync took back are put in the index as the head
    has them (`what_was_written_while_a_sync_was_cut_short_and_taken_back_after_is_not_published`).
  - **Work lost inside the range.** A finishing sync killed again (at `arrive-head`, or in the
    middle of its writes) forgot what it had found changed here while the first was cut short;
    the next commit and push took the other writer's change off the ref. What a finishing sync
    has to say is noted beside the arrival before it writes, and kept until the sync is done
    (`what_a_finishing_sync_names_is_named_after_it_is_killed_again`).
  - A link made inside a directory the ref makes a file, while a sync was cut short, had every
    sync after it fail on "Is a directory". It is taken for the writer's change, named, and
    stands (`a_link_made_where_the_ref_removes_a_file_while_a_sync_was_cut_short_is_named_and_stands`).
  - `nv since --recorded` while a restore or a sync was cut short answered as if neither had
    begun; it looks at every file then
    (`a_look_given_recorded_while_a_restore_is_cut_short_looks_at_everything`).
  - A restore cut short twice, finished, left a file the state does not have that was made
    again between the kills, unnamed: the index it compared against was the one from before the
    first kill. Files the index knows that are not as the state has them are now looked at too,
    and named and kept (`a_file_made_again_after_a_restore_was_cut_short_twice_is_named`).
  - A sync refused over a path did not say how to see what the ref has there; it names
    `nv fetch` and `nv git show origin/<ref>:<path>`
    (`a_sync_refused_over_a_path_says_how_to_see_what_the_ref_has`).
- **The server, given its address and nothing else**:
  - A push that clashed only on a path merged by union, refused as the merge landed (its key
    taken back meanwhile, or a name the ref has in another case), was answered 403 or 400 and
    stayed kept aside, its commits and contents readable. It is no longer kept aside
    ("a push refused once the server has merged it by union is not kept aside").
  - `since` with contents inline, over commits of 100,000 paths, held every repository's
    requests for 2.4 s at a go: each commit was checked again as it was read. Commits the server
    checked when they came in are read without checking them again, and other requests go
    between every megabyte of them; another repository's request waited 0.3 s (0.18 s without
    inline) ("an answer to since with contents inline lets other requests go between its
    commits").
  - A statement of union paths with a byte-order mark before it, or with keys nv never writes,
    `__proto__` among them, was taken; it is refused
    ("a statement of union paths is what nv writes, keys and all, or it is refused").

Work was lost five times, and the seventy-fourth is not counted as clean.

## The seventy-fifth round

Kept to the safe range, on e6bf5ac, with the same three random testers and an adversary of the
server, on a local server.

- **Beside Git**, against Git in a twin directory:
  - **Work lost inside the range.** A `git revert -n` in the window of a restore, committed by
    Git after the restore had written (or a `prepare-commit-msg` hook slow enough to let it
    write first), was taken for a Git commit that had taken the restored files in; the file was
    put back as the revert had it, and the next commit published that
    (`beside_git_a_git_revert_committed_after_a_restore_wrote_is_not_taken_for_one_that_took_in_its_files`).
  - **Work lost inside the range.** A `git merge --squash` stopped on conflicts leaves no
    `MERGE_HEAD`; `restore pushed` took Git for idle, brought it along, and reset the conflicting
    paths: the squash commit made after lacked the other side's changes. Bringing Git along waits
    for what Git is bringing in, a squash message or unmerged entries included
    (`beside_git_a_squash_merge_stopped_in_a_restores_window_keeps_its_conflicts`).
  - A restore that was never cut short said it had finished one cut short when a file was saved
    while it ran; it says the files were saved while it ran, and that the state it set aside has
    them.
- **Many writers on a local server** (31,600 commands, 1,291 kills): nothing was lost.
  - A push not heard back from that was withdrawn was withdrawn for good, by its ref and last
    commit: brought back (a reset to it, a restore of a mark, a merge of a branch that kept it)
    or pushed by a second workspace of the store, the commit was refused for ever with a bare
    `{"status":"withdrawn"}`. Each push now names its sending, and a withdrawal refuses that
    sending only (`a_push_not_sent_whose_commit_was_taken_back_does_not_publish_it`, and on the
    server "a push not heard back from is withdrawn: landed, it says so, and not landed, it
    never lands").
  - A workspace that went back below a commit it pushed, with nothing committed since, was told
    it had made the commit again and that a sync takes back what was taken back; the sync
    brings it back, and that is what is said
    (`a_push_after_a_reset_below_a_pushed_commit_says_the_sync_brings_it_back`). `pending` there
    no longer said which commits the push not heard back from had sent
    (`pending_says_which_commits_a_push_not_heard_back_from_sent`).
  - A push withdrawn after a sync put its commit on a newer tip said the commit had been taken
    back (`a_push_not_sent_whose_commit_a_sync_put_on_a_newer_tip_does_not_say_it_was_taken_back`).
  - A workspace made to follow a ref not there yet could not go back to its own commit: the
    commit the clone began at was named as made elsewhere
    (`a_workspace_on_a_new_ref_goes_back_to_its_own_commit`).
- **Snapshots, restores, checkouts and forks**, against a model of states (274,000 commands,
  29,700 kills):
  - **Work lost inside the range.** A file made again, with the same bytes, after a sync was cut
    short twice and the writer had removed it, was not seen, and the push went without it. What
    a finishing sync brings is put in the index as the workspace has it
    (`a_file_made_again_after_a_sync_was_cut_short_twice_is_committed`).
  - **Work lost inside the range.** A change to a file the cut-short sync had written, put back
    by the writer as the ref has it, was still listed after the finishing sync, and the next
    commit published the version undone
    (`an_edit_undone_after_a_cut_short_sync_was_finished_is_not_published`).
  - **Work lost inside the range.** A restore cut short twice over a directory the state has as
    a link kept its own link as a save, and the restore that finished it committed the link
    while the disk had the directory
    (`a_restore_cut_short_twice_over_a_link_commits_what_is_on_disk`).
  - A restore cut short in its writes and then again keeps, as the state it set aside, the state
    it went from with the writer's edits; that is written down in `docs/limitations.md`.
- **The server, given its address and nothing else**:
  - **Work lost inside the range** (with the client). A push held on its way, its commit then
    taken back, and the workspace pointed at another ref: the withdrawal went to the new ref,
    and the held sending landed the commit on the old one. A workspace with a push not heard
    back from does not follow another ref until it hears back; a fork's copy of the note does
    not name the sending, so a fork never withdraws its parent's push
    (`a_push_not_heard_back_from_keeps_its_workspace_on_its_ref_but_not_a_fork`).
  - Any key that could write could withdraw another's push, and the contents of a withdrawn push
    were still written to the bucket; a withdrawal names the sending, and is checked before
    anything is written.
  - A withdrawal took parameters it does not know, a body, names no ref may have, refs a rule
    promotes to, and answered "withdrawn" for a middle commit of a push that had landed; each is
    refused, and a commit any landed push carried is "landed".
  - A statement of union paths naming a path twice was answered 409 and kept aside, and
    spellings nv never writes (`33188.0`, a key twice) were taken; a statement is taken only as
    nv writes it, byte for byte, with each path once
    ("a statement of union paths is what nv writes, keys and all, or it is refused").

Work was lost six times, and the seventy-fifth is not counted as clean.

## The seventy-sixth round

Kept to the safe range, on 77d36c8, with the same three random testers and an adversary of the
server, on a local server.

- **The server, given its address and nothing else**:
  - A withdrawal named by a middle commit of a push, or of a push the server had rebased onto a
    newer tip, answered "withdrawn" where the push had landed, or left the rest of the sending
    able to land. A sending is withdrawn whole, by the ref and the sending, whichever of its
    commits names it, and a commit that landed as sent or made again is "landed"
    ("a sending is withdrawn whole, whichever of its commits names it, and landed on a newer tip
    is landed").
  - A withdrawal left a push the server had kept aside; it is dropped with it. Contents already
    in the bucket (those of a push kept aside, large files sent ahead) stay readable, as
    `docs/server.md` says.
- **Beside Git**, against Git in a twin directory:
  - A sync that met Git's lock after it had written its files said "Nothing was touched"; it says
    the files are as nv has them and that the next `nv commit` brings Git along
    (`beside_git_a_sync_that_meets_gits_lock_after_writing_does_not_say_nothing_was_touched`).
  - A save made in the window where nv puts files back as Git's commit has them was kept as a
    state nothing named; the state is named, with how to write it out
    (`a_save_made_as_a_file_is_put_back_as_gits_commit_has_it_is_kept_and_named`).
  - Sync, push and restore told a developer to abort a squash merge, a `cherry-pick -n` or a
    `stash pop` that had stopped on a conflict, for which Git has no abort; each says what Git
    has (`a_restore_waits_for_work_git_brought_in_without_a_merge`).
  - Following the advice to merge a commit nv kept aside, after a `git revert -n` concluded
    while a push caught up, ends in a merge every sync refuses; that is written down in
    `docs/limitations.md`.
- **Many writers**, against a model of the ref:
  - **Work lost inside the range.** Two pushes to a ref nobody had pushed to yet, the first not
    heard back from: the second was a new sending, and the first, sent again from a held
    connection, landed a commit the writer had since taken back. A push to a new ref not heard
    back from is settled before anything new is sent
    (`a_push_to_a_new_ref_not_heard_back_from_is_settled_before_a_new_sending`).
  - The way out of a merge of the ref's commits (a reset to below it) took off the commits made
    after the merge as well, unsaid; the refusal names them
    (`the_way_out_of_a_refused_merge_names_the_commits_made_after_it`). What else undoing such a
    merge gives back is written down in `docs/limitations.md`.
- **Snapshots, restores and kills**, against a model of what each state should hold:
  - **Work lost inside the range.** A sync cut short, the writer's removal or edit of a file it
    had brought, the sync that finished it cut short again once it had saved where the workspace
    stood, and the file put back as the ref had it: the third sync put in the index what the
    arrival had written, where the workspace had the writer's change. The file was listed as
    removed while the disk had it, and the next commit and push took the other writer's file off
    the ref (`a_change_undone_between_two_cut_syncs_is_not_published`).
  - **Work lost inside the range.** A sync that finished one cut short killed after it saved
    where the workspace stood and before its index, with an edit taken back in between: the
    index kept the edit, the workspace did not, and the edit made again had the index's bytes,
    unseen by every look and never published
    (`an_edit_made_again_after_a_kill_between_the_head_and_the_index_is_published`).
    Finishing one cut short now brings the index into line with where the workspace stands
    before the disk is compared with it.
  - A file the ref added, put in place by a sync killed before it noted it, and removed by the
    writer, is put back unsaid; that is written down in `docs/limitations.md`.

Work was lost three times, and the seventy-sixth is not counted as clean.

## The seventy-seventh round

Kept to the safe range, on 87aa195, with the same three random testers and an adversary of the
server, on a local server.

- **The server, given its address and nothing else**:
  - **Work lost.** A commit with no parent, pushed to a ref started on another ref's commit, was
    checked against the ref's own commits alone and landed over a file the history below the
    start had changed (on the ref it was started from, the same push was a conflict). It is
    refused as a push on a parent below the start is ("a commit with no parent does not land on
    a ref started on another's commit").
  - A commit with no parent put on a tip was said to have been signed, and its bytes kept.
  - A withdrawal refused for the ref's rule was reported as a refusal of the key; it carries the
    rule, as a push's refusal does.
- **Beside Git**, against Git in a twin directory:
  - **Work lost.** A sync that finished one cut short, killed once it had made a state of an edit
    and stood the workspace on it, left the edit in a state nothing named
    (`an_edit_carried_by_a_killed_sync_is_in_a_state_the_log_names`).
  - After a sync cut short before Git was brought along, `nv since`, `nv snapshot` and `nv mark`
    moved Git's branch under a `git commit` waiting in its editor, which then failed; they take
    in Git's moves and never move Git (`beside_git_a_look_or_a_record_does_not_move_gits_branch`).
  - `nv remote` to another ref was taken while a sync was cut short, and every sync and push
    after it failed; it is refused until the sync is finished
    (`a_workspace_is_not_pointed_at_another_ref_while_a_sync_is_cut_short`).
  - A push paused while Git began a squash merge or a `cherry-pick -n` told to abort it; it says
    what Git has.
  - A wrong commit published once in about thirty runs under heavy load, after `nv restore .
    pushed` and a `git revert -n` concluded in its window, is the case of the seventy-fifth
    round, still open.
- **Many writers**, against a model of the ref:
  - A push refused before the server read it (a ref under promotion, a key that may only read)
    left the note of a push not heard back from, and the workspace could not be pointed at
    another ref, as the refusal advised, nor restored
    (`a_push_refused_before_it_was_read_is_heard_back_from`).
- **Snapshots, restores and kills**, against a model of what each state should hold:
  - **Work lost inside the range, three times.** A sync cut short before it wrote, the ref having
    made a directory a file or a link, or changed a link, and the writer's change made in the
    window (and, twice, undone or taken away as the finishing sync advised): the ref's path was
    left unwritten, or the writer's old version stood as a change, and a commit and push took
    the other writer's change off the ref. A file the sync carried into the head and the writer
    removed since is the writer's removal
    (`a_carried_file_removed_after_a_second_cut_is_the_writers_removal`); a link put back as
    last committed is no change (`a_link_put_back_between_two_cut_syncs_is_no_change`); the
    ref's path a file of the writer's keeps from being written is named with the way to take it
    (`a_file_of_the_refs_kept_out_by_a_writers_file_is_named_with_the_way_to_take_it`).

Work was lost five times, and the seventy-seventh is not counted as clean.

## The seventy-eighth round

Kept to the safe range, on 87c90d4, with the same three random testers and an adversary of the
server, on a local server.

- **Beside Git**, against Git in a twin directory:
  - **Work lost.** A sync or a push cut short once it had written the ref's change of a file,
    then `git commit -a` and `git revert` of that commit: the finishing sync took the revert
    for the writer's own taking back of a change it had made, and the push took the other
    writer's change off the ref. What the arrival cut short wrote is known to the command that
    finishes it, and a revert to it is no change of the writer's
    (`a_git_commit_and_its_revert_on_a_cut_sync_do_not_take_the_refs_change_back`).
  - **Work lost.** `nv restore <dir> before-sync` killed once it was done, then `git stash`,
    `nv snapshot` (or `nv mark`) and `git stash pop`: the follow of Git's moves took the undo's
    files back from what the stash put back, and the commit and push published the undo's
    revert of the other writer's change
    (`a_stash_and_a_record_over_a_cut_before_sync_do_not_publish_its_revert`).
  - `nv since`, `nv restore` and `nv mark` given a name no state could have took in Git's
    commits first, and only then refused; the name is held to what a state's name can be
    first (`a_state_named_wrongly_is_refused_before_git_is_followed`).
- **Many writers**, against a model of the ref:
  - **Work lost.** A push held on its way as the ref was put under `rule=promoted`, the writer
    taking its commit back: the withdrawal was refused for the rule, and the held sending
    landed once the rule was taken away. And a push cut short under the rule left a workspace
    that could not follow the ref the refusal sent it to. The server takes a withdrawal under
    the rule, and the client withdraws the sending it noted when that sending, sent again, is
    refused before it is read (`a_push_cut_short_under_the_rule_is_withdrawn_when_sent_again`,
    and in the server's tests "a sending withdrawn while a ref is under its rule does not land
    once the rule is taken away"). With a key that may since only read, the workspace stays
    unsure (`docs/limitations.md`).
  - The refusal of a merge of the ref's commits named the commits a reset takes off by Git's
    id, which `nv restore` and `nv since` refuse; it names `nv git show` of each
    (`the_way_out_of_a_refused_merge_names_the_commits_made_after_it`).
- **Snapshots, restores and kills**, against a model of what each state should hold:
  - **Work lost inside the range.** A sync cut short, the writer's edit of a file the ref
    changed taken back to what was committed, and a second sync cut short: the finishing sync
    kept the writer's version as a change, and the push took the other writer's change off
    the ref. An edit taken back to what was committed is no change, and the ref's version is
    written, for a file, a link and a file removed
    (`an_edit_taken_back_between_two_cut_syncs_lets_the_refs_change_in`).
  - The finishing sync advised `nv git restore <path>` to take the ref's file where the
    writer's directory stood, which is refused; it says to move the directory away first
    (`the_advice_to_take_the_refs_file_over_a_directory_made_after_a_cut_sync_can_be_followed`).
  - After a sync cut short with the markers written and the file settled, `nv commit <dir>
    <message>` sent the writer to `nv commit <dir>`, which sent it to `nv sync`, which finished
    the sync and refused without saying it had. The commit says first that the sync is to be
    finished, and the sync says it finished it (exit 1)
    (`a_settled_file_after_a_cut_sync_is_led_one_way`).
  - An edit made while a sync stood cut short after it moved the commit is set aside by
    `before-sync`, as an edit after a whole sync is (`docs/limitations.md`).
- **The server, given its address and nothing else**: a withdrawal of a landed push under the
  rule answered 403 (fixed with the above); a statement of union paths spelled other than nv
  writes it, a withdrawal's reach (one ref, from its start), and the cost of starting a ref
  among 6,000 are written down (`docs/server.md`, `docs/limitations.md`).

Work was lost four times, and the seventy-eighth is not counted as clean.

## The seventy-ninth round

Four reviewers on e2353b2, in the safe range: beside Git, many writers and snapshots each with
a random tester and an oracle of its own, and the server given its address and nothing else.

- **Beside Git**, against real Git in a twin directory:
  - **Work lost.** After a sync cut short, Git's history over what the sync wrote took the
    ref's change back on the next push: a `git commit` of only the file the sync wrote and its
    `git revert`, the same for a file the sync removed, and a revert taken off with `git reset
    --soft HEAD~1`. A path the sync cut short wrote, which every commit of the writer's, the
    head and the disk hold as it was before or as the sync wrote it, is no change of the
    writer's, and the ref's version is written
    (`git_history_over_a_cut_sync_does_not_take_the_refs_change_back`).
  - **Work lost.** A whole file committed with Git over a sync cut short, where the ref had
    changed it too, was taken for the sync's own write and overwritten. It now stands as a
    clash with both versions in the file, as Git's rebase leaves it
    (`a_whole_file_committed_with_git_over_a_cut_sync_is_kept`).
- **Snapshots, restores and kills**, against a model of what each state should hold:
  - **Work lost**, brought by the seventy-eighth round's fix: an own commit settled as the
    writer's own version after a sync cut short was taken for an edit taken back, and the
    ref's version written over it (`an_own_commit_settled_as_its_own_after_a_cut_sync_is_kept`).
  - **Work lost.** A removal, a directory or a mode taken back between two cut syncs kept the
    writer's version as a change; only a file's content had been seen as taken back
    (`a_change_taken_back_after_a_cut_sync_lets_the_refs_removal_directory_or_mode_in`).
  - A path both put back and stood over after two cut syncs was named twice with opposite
    advice; it is named once (`a_path_put_back_after_two_cut_syncs_is_named_once`).
- **Many writers**, against a model of the ref: a workspace's own commit pushed to a new ref
  and then followed back to the ref it came from was taken as a commit fetched from the other
  ref, and the push refused (`a_workspaces_own_commit_pushed_to_a_new_ref_goes_back_with_it`).
- **The server, given its address and nothing else**: nothing wrong; how a withdrawal answers
  for a sending that was promoted, and a push refused for the rule just before it was taken
  away, are written down (`docs/server.md`).

- **Found by the suite** while the fixes were checked: the first form of the fix above took a
  path the cut sync wrote as untouched when the sync had written the writer's own edit into it
  (an edit carried to where the ref moved its file), and wrote the ref's version over the edit.
  A path is taken as untouched only where the sync wrote it as the ref has it
  (`a_sync_carrying_edits_to_a_moved_file_killed_on_the_way_is_finished`). And `nv git show
  HEAD:/<path>` said the path was not in the commit where Git, finding it on disk at the root of
  the machine, says it exists on disk; nv looks there too (case 27).

Work was lost four times, and the seventy-ninth is not counted as clean.

## The eightieth round

Four reviewers on ca504b5, in the safe range: beside Git, many writers and snapshots each with
a random tester and an oracle of its own, and the server given its address and nothing else.

- **Beside Git**, against real Git in a twin directory:
  - **Work lost.** A sync cut short once it had moved the workspace, its write taken in by `git
    commit -a` and out again by `git revert`, and the ref moved on: the ref's first change was
    taken back on the next push. What the sync wrote is judged against the tip it went to and
    the version it wrote over, not against where the ref is now
    (`git_history_over_a_cut_sync_holds_when_the_ref_moves_on`).
  - **Work lost.** A file the ref removed, removed by a sync cut short once it had moved the
    workspace and put back by `git checkout -- .`, `git stash` or `git reset --hard`, was
    committed and pushed back onto the ref. Each path the cut sync wrote is looked at when it
    is finished (`a_removal_a_cut_sync_made_and_git_put_back_stays_removed`).
  - A rename made with Git over a cut sync stops every sync after it, and two commits that
    change nothing the ref keeps are published as noise: written down (`TODO.md`).
- **Snapshots, restores and kills**, against a model of what each state should hold and a twin
  that syncs without being cut:
  - **Work lost.** The seventy-ninth round's own commit settled as its own was taken, beside
    Git, for Git's cleaning undoing the sync, and the ref's version written over it. A file the
    writer's commits changed since the workspace and the ref last agreed is the writer's when it
    is back as committed (`an_own_commit_settled_as_its_own_beside_git_after_a_cut_sync_is_kept`).
  - **Work lost.** The same, without Git, after two cut syncs with an edit between them: taken
    for an edit taken back
    (`an_own_commit_settled_as_its_own_after_two_cut_syncs_is_kept`).
  - **Work lost.** A directory the ref made a file or a link, a link it made a directory, and a
    file it made a directory, put back as committed after a sync cut short: the directory's
    files were removed and nothing written in their place, or the ref's file under the link was
    taken for the writer's removal, or every sync after failed on a file that exists. Where the
    ref changed what kind a path is, the whole of it is judged at once: back exactly as it was,
    it is the sync undone and the ref's is written
    (`a_kind_put_back_after_a_cut_sync_lets_the_refs_kind_in`).
  - **Work lost**, by the first of these fixes, found by re-running the tester's seeds: a file
    the sync merged with no clash, put back as committed, was taken for the writer settling to
    its own side, and the other writer's line went off the ref unsaid. Only a file the sync left
    with both versions is settled by being put back as committed; any other is the sync's write
    taken back, and the merge is written again
    (`a_clean_merge_put_back_as_committed_after_a_cut_sync_is_written_again`, and its twin
    beside Git).
  - Left as it is: a directory put back whole after a sync that clashed in one of its files and
    removed another is judged file by file, the clashing file settled as the writer's and the
    removal made again; the tester, judging the directory as one, called that neither side.
- **Many writers**, against a model of the ref: nothing lost; `nv pending` after following
  another ref and coming back lists another writer's commits as this one's (`TODO.md`).
- **The server, given its address and nothing else**: a push of many directories set whole cost
  what it pushed times what the ref held set whole, and held every repository while it ran:
  40,000 links, 62 s. Now 1.8 s (`docs/server.md`).

Work was lost seven times, and once more by a fix of this round, and the eightieth is not counted
as clean.

## The eighty-first round

Four reviewers on 7705784, in the safe range: beside Git, many writers and snapshots each with
a random tester and an oracle of its own, and the server given its address and nothing else.

- **Beside Git**, against real Git in a twin directory:
  - **Work lost.** A file the sync merged cleanly, with an edit not committed put back on top
    of it so that it was left with both versions, and the edit then discarded by Git's own
    cleaning (`git checkout -- m`, `git stash`, `git reset --hard`): taken for the writer
    settling to its own side, and the other writer's line went off the ref. A file is settled
    by being put back as committed only where the writer's commits and the ref clash in it
    (`an_edit_discarded_after_a_cut_sync_clashed_lets_the_clean_merge_in_beside_git`).
  - A commit the sync held a file out of, with another after it, settled as the sync said: the
    push refused the empty commit, and the way out it named folded everything into it under
    its message alone, so that the later commit's message and the `Settled:` trailer were gone
    from the ref. It now keeps every message
    (`the_way_out_of_an_empty_commit_keeps_every_message`).
- **Snapshots, restores and kills**, against a model of what each state should hold and a twin
  that syncs without being cut:
  - **Work lost.** A clean merge put back as committed after a sync cut short at
    `arrive-written` or `arrive-standing`, without Git: the eightieth round's fix covered a cut
    once the workspace had moved, not these, where the finish took the file put back for the
    writer's edit on top of what it had written. So too a mode the ref changed and an edit not
    committed (`a_clean_merge_put_back_as_committed_after_a_cut_sync_is_written_again`,
    `other_clean_merges_put_back_after_a_cut_sync_are_written_again`).
  - **Work lost.** A directory the ref made a file or a link, of which the writer put back only
    some files as committed: not taken for the sync undone, as the whole directory is, and the
    commit after took the ref's file off the ref. Files missing from the directory are the
    writer's removals, which lose nothing
    (`part_of_a_directory_put_back_after_a_cut_sync_lets_the_refs_kind_in`).
  - **Work lost.** The whole directory put back, and the sync that finished the first cut short
    in turn once it had removed the directory's files: the next took the path, missing, for the
    writer's removal of the ref's file. What the note says the arrival wrote under a directory
    put back is forgotten before anything is written again
    (`a_directory_put_back_then_a_finish_cut_short_lets_the_refs_kind_in`).
  - The refusal "not tracked here" at `arrive-removed` names a tracked file in three more kinds
    of change (`TODO.md`).
- **Many writers**, against a model of the ref: the clean merge put back above.
- **The server, given its address and nothing else**: a push of N links to one directory of K
  entries wrote N × K rows, as did the promotion of a candidate that set them, and held every
  repository while it ran; a thousand links to a wide directory filled the disk under the local
  server. A directory set whole is now one row until a push reaches below it
  (`docs/server.md`).

Work was lost five times, and the eighty-first round is not counted as clean.

## The eighty-second round

Four reviewers on faf9981, in the safe range: beside Git, many writers and snapshots each with
a random tester and an oracle of its own, and the server given its address and nothing else.

- **Snapshots, restores and kills**, against a model of what each state should hold:
  - **Work lost.** A sync killed after the head was saved and before Git was brought along,
    then Git's own cleaning (`git checkout -- L`, `git reset --hard`, `git restore`), which put
    back as committed what the ref had removed or made another kind: the next sync took that
    for the writer's, and the push took the ref's change off. Bringing Git along now takes such
    a put-back for the sync undone, removals and kinds as well as files
    (`git_cleaning_before_git_is_brought_along_lets_the_refs_removals_and_kinds_in`).
  - After a kill that left a file with both versions, a writer who made it a directory finds
    every command refusing, and the advised `nv git restore` refused too (`TODO.md`).
- **Beside Git**, against real Git in a twin directory:
  - **Work lost**, without Git too: a file whose commits merged cleanly with the ref's, left
    with both versions by an edit not committed on top of them, then put back as committed
    after a sync cut short: taken for the writer settling to its own side, and the push took
    the other writer's line off. The eighty-first round's fix covered Git's cleaning and a cut
    once the workspace had moved; the finish of a cut before that settles a file put back as
    committed only where the writer's commits clash with the ref
    (`a_file_left_with_both_for_an_edit_then_put_back_as_committed_lets_the_clean_merge_in`).
  - The advice for a file that cannot be merged as text names Git's `origin/<ref>`, which
    beside Git is Git's own remote's and may be older; a file Git's `stash` took and gave back
    with its markers is called settled; the `Settled:` trailer lands mid-message when a commit
    follows; a kept file goes unsaid when a watcher runs (`TODO.md`).
- **Many writers**, against a model of the ref:
  - Two pushed commits taken back with a reset and the first made again as it was: taken for
    the pushed one landed, and the second was written back unsaid; made again after another
    commit, the second went off the ref unnamed. Past commits found landed by what they change,
    a pushed commit the workspace no longer has is taken back all the same, and every file the
    commits made again leave other than it was pushed is named
    (`commits_made_again_after_a_reset_take_back_what_they_leave_out_and_say_so`).
  - A pushed commit under another writer's on the same file, reset away, stays on the ref
    unsaid; a push and a sync each name the other's way out after a hop to a new ref; a push
    cut short while sending history ahead, then a reset below what landed, is undone by the
    next push unsaid (`TODO.md`).
- **The server, given its address and nothing else**:
  - A ref started on a commit, where the ref it came from later changed a directory as one path
    (made it a file, removed it, or linked it again), held what was below the directory as the
    change that set it left it, or nothing: it took `L/d/Z` beside the commit's `L/d/z`, and
    `nv clone` of it wrote both. Nor did it hold a file a change below it made a directory
    since. A random tester of refs started on any commit found 2 to 16 such answers a seed; it
    finds none now (`server/test/refs.test.ts`, `docs/server.md`).
  - Links not yet spelled are spelled when a push reaches below them, all at once; and a ref
    started on a commit whose links its ref changed since spells all of them (`TODO.md`).

Work was lost twice, and the eighty-second round is not counted as clean.

## The eighty-third round

Four reviewers on cc3d368, in the safe range: beside Git, many writers and snapshots each with
a random tester and an oracle of its own, and the server given its address and nothing else.

- **Snapshots, restores and kills**, against a model of what each state should hold:
  - **Work lost.** A sync cut short before Git was brought along, Git's cleaning in the window,
    and an edit on top: the edit stood on what Git had before the sync and was taken for an
    edit of what the ref has, and the commit after took the other writer's line off the ref and
    put back a file it removed. Bringing Git along now merges such an edit with the ref's
    change; a clash is left with both versions, and an edit of a file the ref removed is named
    (`an_edit_after_git_cleaning_before_git_is_brought_along_is_merged_with_the_ref`).
  - **Work lost.** `nv restore <dir> before-sync` cut short before Git was brought along, after
    a sync that had put the workspace's commit on the ref's, then `git commit -a`: Git's commit
    took in a revert of the ref's change, and the push after published it. The revert is put
    back as changes not committed, and a push is refused until they are committed
    (`a_git_commit_after_a_cut_before_sync_over_a_rebased_commit_does_not_revert_the_ref`).
  - **Work lost.** In the same window, Git's cleaning named by a mark: the next sync put the
    files back as the ref has them, but the mark held the cleaning as the writer's edit, and
    going back to it took the other writer's change off the ref. What Git's cleaning put back
    of what the sync wrote is not recorded as the writer's while Git is still to be brought
    along (`a_mark_of_git_cleaning_before_git_is_brought_along_does_not_revert_the_ref`).
  - `nv restore <dir> pushed` cut short before Git was brought along, then `git commit -a` of
    what `git status` showed: taken for a revert nobody asked for, the commit set aside was put
    back and published. Setting aside is what was asked for
    (`a_git_commit_after_a_cut_restore_pushed_does_not_publish_what_was_set_aside`).
  - A file made again over the directory a cut sync had made of it, edited: every sync after
    failed with "File exists". The file in the way is named
    (`a_file_made_again_where_a_cut_sync_needs_a_directory_is_named`).
  - `nv restore <dir> ~1` after a sync goes back over a commit made with Git that the same
    restore before the sync refuses to (`TODO.md`).
- **Beside Git**, against real Git in a twin directory:
  - **Work lost.** `nv adopt <dir> --undo` took nv out while it held the only copy of an edit
    Git had written over, or of a file Git had stopped tracking: the store went with it. It now
    refuses and names them, and `--undo --drop` takes nv out all the same
    (`taking_nv_out_does_not_drop_unsaid_what_only_nv_holds`).
- **Many writers**, against a model of the ref:
  - After a push not heard back from and a reset below part of it, `nv pending` lists commits
    the ref has as not pushed (`TODO.md`).
- **The server, given its address and nothing else**:
  - A ref started on a commit that set a file where the same commit removed what was below it
    (`N/D` made a file, `N/D/x` removed) did not hold the file
    (`server/test/refs.test.ts`).
  - Starting a ref on an older commit costs what the ref changed below the paths it moved
    since, not the commit's tree: 7.5 s, 5.7 s and 17.7 s on three histories (`TODO.md`,
    `docs/server.md`).

Work was lost four times, and the eighty-third round is not counted as clean.

## The eighty-fourth round

Four reviewers on fba19fe, in the safe range: beside Git, many writers and snapshots each with
a random tester and an oracle of its own, and the server given its address and nothing else.

- **Beside Git**, against real Git in a twin directory:
  - **Work lost.** `nv adopt <dir> --undo` asked only about the last state of each path, and
    only where Git had not committed the path since. An edit held by a mark, one recorded again
    as Git wrote it over (by a watcher, a snapshot, a mark or an empty commit), one Git moved
    back over (`reset --hard`, `checkout -f`, `switch -f`, `rebase --abort`), a file Git let go
    of, kept by nv and then cleaned away, and an edit kept by nv's own restore went with `.nv`,
    unsaid. Every version any state recorded is now asked about, and the undo names each path
    with the state that holds it (`taking_nv_out_names_every_recorded_state_that_only_nv_holds`).
  - An object Git had and nothing of Git's named (a dropped stash, an autostash) was taken for
    one Git keeps; `git gc` removes it. Only what a commit, a stash, a reflog or the index
    reaches counts now (the same test).
  - The undo killed part way left `.nv` that no command could use, or one Git no longer left
    out. `.nv` goes into Git's directory first, in one rename, and the next undo or adopt
    finishes what is left (`an_undo_killed_part_way_is_finished_by_the_next`).
  - The commit where Git and nv last agreed, taken back by Git and pruned, with a commit of
    Git's on top before nv looked: every command of nv's failed with "bad object", and only
    `--undo --drop` got out (`a_pruned_agreed_commit_does_not_stop_nv`).
  - The refusal advised `nv restore`, which refuses a file Git let go of; it now advises
    `nv checkout .nv/store <state> <new dir>`, and names the state.
- **Many writers**, against a model of the ref:
  - A push not heard back from that landed on a newer tip, and a reset below the last of its
    commits: the push was refused saying `nv sync` brings it back, and the sync took the commits
    the workspace still stood on, on the ref under the server's ids, for commits made again, and
    took the last one off the ref and the disk
    (`a_reset_below_part_of_a_push_that_landed_on_a_newer_tip_is_brought_back_by_the_sync`).
  - The same refusal advised `nv git revert`, which nv refuses where no Git is beside it (the
    same test).
- **Snapshots, restores and kills**: two messages (`smaller_things_a_reviewer_tripped_on`).
- **The server, given its address and nothing else**: nothing new.

Work was lost by the undo beside Git, and the eighty-fourth round is not counted as clean.

## The eighty-fifth round

Four reviewers on 003880d, in the safe range: beside Git, many writers and snapshots each with
a random tester and an oracle of its own, and the server given its address and nothing else.
Beside Git: 3,145 seeds, 37,897 nv commands and 40,318 Git commands, 5,720 kills, 4,213 undos.
Many writers: 182 seeds, 84,771 commands, 11,551 pushes, 1,957 kills. Snapshots: about 748,000
commands and 29,900 kills. The server: about 35,000 requests.

- **Beside Git**, against real Git in a twin directory:
  - **Work lost.** `nv adopt <dir> --undo` removed a store another workspace stood on: one made
    by `nv checkout .nv/store <state> <dir>`, which the undo's own refusal advised. That
    workspace's snapshots and commits went, and every command there failed. A workspace made on
    a store is now noted in the store, and the undo refuses, `--drop` or not, while one stands
    on it (`taking_nv_out_keeps_a_store_another_workspace_stands_on`).
  - **Work lost.** A `.nv` directory that was there before `nv adopt`, tracked by Git or not,
    was taken for nv's own, and the undo removed it whole. Adopt now refuses it
    (`a_directory_named_nv_that_was_there_first_is_not_taken_for_nvs`).
  - An uncommitted edit that clashed with the ref was merged twice by the sync: markers inside
    markers, and a note about a sync cut short that never was; `restore before-sync` then gave
    back the markers. What is still as the index has it, and a clash already written, is not
    merged again (`an_uncommitted_edit_beside_git_that_clashes_with_the_ref_is_merged_once`).
  - The undo after a sync cut short went ahead and left the ref's changes as uncommitted edits
    of the user's; after a commit cut short it left nv's `index.lock`. The undo now refuses
    while a command is cut short, and removes a lock of its own
    (`taking_nv_out_after_a_command_was_cut_short_leaves_git_as_it_should_be`).
  - The refusal named only the newest state for each path, and an older draft went with
    `--drop` after every named state was written out. Every state is named now
    (`taking_nv_out_names_each_state_that_holds_a_version_only_nv_has`).
  - With `.git` on another file system, the undo failed after stopping the watcher. It refuses
    first now and says how to take nv out by hand (not tested: no second file system here).
  - `--undo --drop --drop` was taken; an option given twice is refused.
- **Many writers**, against a model of the ref: a push to begin a ref, withdrawn by a later push
  whose answer was lost and then brought back, said for ever that it was sent again and not
  settled, and nothing landed. The server's "withdrawn" settles the note now, and the push goes
  on (`a_push_to_begin_a_ref_whose_withdrawal_was_not_heard_is_not_stuck`).
- **Snapshots, restores and kills**:
  - A tracked file removed, then left out by a rule, then written again by a build: `status`
    and `since` said `D`, `--unrecorded` said nothing, and the commit took the build's file.
    As a snapshot is a change not yet committed, the commit is what `git commit -a` does with
    the same files; the looks now say `M`, as the commit takes it
    (`a_tracked_file_written_again_where_the_rules_leave_it_out_is_said_as_the_commit_takes_it`).
  - `nv fork <workspace>/sub <new>` failed with a raw error; it names the workspace
    (`a_fork_of_a_directory_inside_a_workspace_names_the_workspace`).
  - One loss in 380 seeds of a writer saving into a directory a cut restore was making
    (race85 seed 1069) did not come back in 1,620 targeted runs, and is not confirmed.
- **The server, given its address and nothing else**:
  - A ref started on a commit that had removed the last path below a directory that was once a
    file held the old file, once the ref it came from changed anything below that directory
    again (`a ref started on a commit holds no file a path set below it since took away`).
  - A directory named twice in one adoption was refused as "round in a circle"; it is refused
    as named twice (`test/hostile.ts`).

Work was lost by the undo beside Git, and the eighty-fifth round is not counted as clean.

## The eighty-sixth round

Four reviewers on 7d89afc, in the safe range, as in the eighty-fifth. Beside Git: 94 seeds,
about 1,750 nv and 900 Git commands, 85 kills, 230 undos. Many writers: 213 seeds, 101,435
commands, 13,310 pushes, 1,819 kills. Snapshots: 2,591 seeds, 926,982 commands, 49,100 kills,
84,485 restores, 2,556 forks. The server: about 7,000 requests.

- **Beside Git**, against real Git in a twin directory:
  - **Work lost.** `nv adopt <dir> --undo` still took the store from under a workspace the
    store's list missed: a fork of a workspace made on it, one moved with `mv`, one copied with
    `cp -a`. A fork is noted in the store now, and the undo asks about every commit in the store
    that Git has no id for and this workspace did not record, whoever made it; the refusal says
    another workspace made it, and `--drop` takes it with the store
    (`taking_nv_out_finds_what_a_forked_moved_or_copied_workspace_made`). The snapshots reviewer
    found the same with a fork of a checkout.
  - Adopt took a `.nv` that was a store of the user's, and a workspace of nv's own that Git was
    put beside, for what an adoption had left; the undo then removed it. Adopt refuses both
    (`adopt_takes_only_what_an_adoption_of_its_own_left`).
  - A refused undo appended to the store and wrote files in the directory; it writes nothing.
- **Many writers**, against a model of the ref: a push to begin a ref, not heard back from, was
  sent again after the push had found the ref not there; another writer began the ref
  meanwhile, and the sending landed on that writer's commit. The push said it had been sent
  again and not settled, nothing more sent, and the next counted it among the commits it pushed.
  It is noted as landed apart now, and the push catches up and goes on
  (`a_push_to_begin_a_ref_that_lands_on_anothers_beginning_is_settled`, in
  `tests/lying_server.rs`, whose proxy has the other writer push between the two requests).
  `nv git push origin feat` from the branch `main` pushed main's commits to `feat`, where Git
  has no branch `feat` to push; it is refused (`a_git_push_naming_the_ref_from_another_branch_is_refused`).
- **Snapshots, restores and kills**:
  - **Work lost.** A file staged where the last commit had a directory, committed by `nv git
    commit`, left nv's index with the file and the directory's files both. No walk looked into
    the directory, its files being known and unchanged to the index; `nv commit` published a
    tree without them, and `status` and `since` said nothing differed. A file set in the index
    takes what was below it now, and one below takes a file above
    (`a_file_committed_where_a_directory_was_takes_the_directory_out_of_the_index`).
  - **Work lost.** `nv commit` killed once its commit was logged was finished by the next
    command with `nv git add`'s staging kept against the commit before: `nv git commit --amend`
    put back a staged file the commit had replaced, and took out the file on disk. The staging
    is spent in the step that makes the commit the workspace's, and when a killed one is
    finished (`a_killed_commit_finished_spends_what_was_staged`).
  - A checkout into a directory whose path is 3,526 bytes, of a tree with an 805-byte path,
    reported success and left a workspace no command could list; see "Not done".
- **The server, given its address and nothing else**: starting a ref on an older commit takes
  back, one by one, every path added since, though the commit never had it: 7.15 s after 40,000
  were added. Written down beside the eighty-third round's finding, not fixed.

Work was lost beside Git and in the snapshots, and the eighty-sixth round is not counted as clean.

## The eighty-seventh round

Four reviewers on 75acad9, in the safe range, as in the eighty-sixth. Beside Git: 537 seeds,
21,480 steps, about 9,500 nv and 7,000 Git commands, 499 kills, 955 undos, 150 adoptions
killed. Many writers: 127 seeds, 381 writer runs, 65,327 commands, 8,767 pushes, 5,151 syncs,
938 kills. Snapshots: about 2,980 seeds, 1.36 million commands, 44,500 kills, 70,400
restores, 2,540 forks. The server: about 8,300 requests, about 4,500 of them pushes made up at
random.

- **Beside Git**, against real Git in a twin directory:
  - **Work lost.** `nv adopt <dir> --undo` asked Git which commits it knew by nv's map of Git
    ids, which every workspace on the store writes: a commit made with `nv git commit` in a
    workspace moved or copied elsewhere had a Git id in the map, and the undo took it for one
    Git had. It asks Git itself now
    (`taking_nv_out_finds_what_a_moved_workspace_committed_through_nv_git`).
  - **Work lost.** A file Git stopped tracking while a restore or a sync wrote (`git rm
    --cached`, `git rm -f`) was written over, or put back, as nv last knew it. A file whose
    entry in Git's index went while nv wrote is left as Git left it, and the restore says so
    (`a_file_git_stops_tracking_while_a_restore_writes_stays_on_disk`,
    `beside_git_a_file_git_stops_tracking_during_a_sync_stays_as_git_left_it`). That includes a
    file a squash merge left with conflicts in the window: it was written over and kept as a
    save before; it is now left as Git's merge, and said to be that
    (`beside_git_a_squash_merge_stopped_in_a_restores_window_keeps_its_conflicts`).
  - An adoption cut short and then finished after the watcher had run took the watcher's files
    for a `.nv` of the user's; and a `.nv` of the user's holding a file named `workspace` was
    taken for nv's. Only nv's own names, and a workspace file nv wrote, are taken for nv's
    (`an_adoption_cut_short_is_finished_after_the_watcher_ran`).
  - The undo hashed a file as its bytes where Git cleans it first (a clean filter), and took an
    empty file for one Git did not have (`taking_nv_out_asks_git_as_git_keeps_files`).
- **Snapshots, restores and kills**:
  - **Work lost.** A commit `nv git reset` had taken away came back: a later command finished
    the commit as if it had been killed, from the note the commit left. The note now says when
    the commit was finished (`a_commit_reset_away_does_not_come_back`).
  - `nv commit` that found nothing to commit let go of what `nv git add` had staged, files in
    no commit and not on disk. They are kept as a state first, and the command names it
    (`nothing_to_commit_keeps_what_was_only_staged`).
  - `nv git reset --hard` to a commit with a file where a directory held a file of HEAD's that
    the index had let go of wrote part of the commit and stopped. Git removes that file: so
    does nv, once it has kept it as a state beside the commit
    (`a_hard_reset_over_a_directory_of_a_file_let_go_keeps_it_and_finishes`, case 190).
  - `nv git commit --amend` that would leave the commit changing nothing against its parent
    made that commit; Git refuses it, and so does nv, in Git's words
    (`an_amend_that_would_make_the_commit_empty_is_refused_as_git_refuses_it`, case 190).
- **Many writers**, against a model of the ref:
  - A push to begin a ref, cut short, after which another writer began the ref from elsewhere:
    push and sync refused and named `nv remote`, which was refused while the push was not
    heard back from, and the push never sent it again. Only a new clone got out. The sending,
    which the ref's history does not hold, is withdrawn there, and never lands
    (`a_push_to_begin_a_ref_begun_meanwhile_from_elsewhere_lets_the_workspace_go_back`).
  - A push that landed unheard, its commit then taken back with `reset --hard`: the sync that
    brought the commit back from the ref left the push not heard back from until a second sync
    (`a_sync_that_brings_back_a_push_taken_back_hears_it_landed`).
- **The server, given its address and nothing else**: a commit beside a spelling its parent
  had (`readme` where the parent has `README`) was checked only on the tip it was put on, and
  landed where the ref had removed `README` since. What a ref changed is kept by its folded
  spelling too, and a path set under another spelling of one the ref changed since the
  commit's parent is a conflict, for the sync to merge (`a commit beside a spelling its parent
  has is refused, wherever the tip has gone since`, in `server/test/repo.test.ts`). The second
  of two writers adding `README` and `readme` is now told of a conflict on `readme`, and its
  sync names the clash, where the push was refused as a twin of `README` before
  (`two_writers_add_names_that_differ_only_in_case`).

Work was lost beside Git and in the snapshots, and the eighty-seventh round is not counted as
clean.

## The eighty-eighth round

Four reviewers on e1b1a69, in the safe range. Beside Git: about 75 runs of 21 Git commands in
the restore and sync windows against three Git twins each, 30 undo seeds (1,200 steps, 23
kills, 56 undos), last round's repros 19 times. Many writers: 109 seeds, 56,620 commands, 808
kills, 7,456 pushes, 3,994 syncs. Snapshots: 1,096 seeds, about 1.02 million commands, 9,657
kills and about 2,000 more at chosen system calls, 26,421 restores, 375 forks. The server:
about 6,800 requests of new probes and fuzzers, and about 10,000 of the older ones again. The
local server stopped answering for about 25 minutes in the middle of the round (the server's
finding below), and what ran in that time was set aside.

- **Beside Git**, against real Git in a twin directory:
  - **Work lost.** `git mv` or `git rm` of a path while a sync wrote the ref's version of it
    took the other writer's version off the ref with the next commit: the sync put the ref's
    entry back into Git's index without a word, and the file was not on disk. A path staged
    anew in a sync's window is now unstaged and kept as a state, and the sync names it, as it
    does for what was staged before it began
    (`beside_git_a_path_staged_anew_in_a_syncs_window_is_kept_and_said`).
  - **Work lost.** A version staged with `git add` in that window, and then edited on disk, was
    dropped from Git's index: the same test keeps it, and the state it is kept in writes it out.
  - **Work lost.** `nv adopt <dir> --undo` took a version Git holds only as a clean filter made
    it for the version itself, and let go of the only copy of what was recorded. A filtered
    version counts as Git's only where Git's smudge of it gives back the recorded bytes
    (`taking_nv_out_refuses_where_git_has_only_what_a_filter_made_of_a_version`). A CRLF file
    under `text=auto` is not this: nv records it as Git does.
  - A sparse checkout set in a sync's window is undone for a path the sync writes. Not fixed;
    in `TODO.md`.
- **Snapshots, restores and kills**:
  - **Work lost.** A commit reset away came back when the command that made it was killed
    between writing the workspace and noting the commit done, or when the workspace was left
    by an older build. The note is written before the workspace moves on
    (`a_commit_reset_away_does_not_come_back`, for `--soft`, `--mixed` and `--hard`).
  - **Work lost.** `nv commit` with no Git beside it let go of a version only `nv git add` had
    staged when the files had moved on since. It is kept as a state, and the command names it
    (`nothing_to_commit_keeps_what_was_only_staged`).
  - A restore beside Git skipped a file Git had never tracked when anything else changed in
    Git's index while it wrote. Only a file Git's HEAD has, or one Git is merging, is left as
    Git left it (`a_restore_writes_a_file_git_never_tracked_while_gits_index_changes`).
  - Not fixed, in `TODO.md`: a restore to a mark of another branch moves HEAD and not the
    branch; a killed `nv git reset` leaves the branch behind HEAD, unsaid; `nv watch --start`
    writes into a `.nv` that is not nv's; `switch` over an untracked directory in other words
    than Git's; a restore onto a commit reset away says nothing of it.
- **Many writers**, against a model of the ref: nothing lost. Not fixed, in `TODO.md`: after
  `reset --hard` to a commit of the workspace's own as it was made, push and sync send the
  writer to each other; a commit that copies the ref's file puts back a line another writer
  removed since, where Git's rebase drops it as applied; a merge refusal names `nv sync` where
  the workspace follows another ref.
- **The server, given its address and nothing else**: a push from behind that clashed on many
  paths cost the paths times the changes since its base, and held every repository while it
  did: 11 s for 8,000 paths, and the 90,000 paths of an older probe held the local server for
  about 25 minutes, where the last round answered in 10.9 s. The clash of a path under another
  spelling was one statement with an OR of every spelling on its way, which SQLite answered by
  reading every row the ref had changed. Each spelling is its own lookup by the key now
  (`a push from behind that clashes on many paths asks of each path by its own key`, in
  `server/test/repo.test.ts`): 8,000 paths in 1.0 s, and the 90,000 in 9.7 s, on the local
  server (workerd, 4-core Linux VM).

Work was lost beside Git and in the snapshots, and the eighty-eighth round is not counted as
clean.

## The eighty-ninth round

Four reviewers on 63dc252, in the safe range. Beside Git: 140 seeds of a random tester against
a Git twin (1,622 nv commands, 847 Git commands, 41 kills), about 100 scripted runs of Git
commands in the sync and restore windows, and last round's repros 11 times. Many writers: 160
seeds, 79,555 commands, 982 kills, 10,543 pushes, 5,806 syncs, 1,537 hops to new refs, and a
matrix of 48 ways of beginning a new ref. Snapshots: about 287,000 commands, 20,400 kills and
11,131 more at chosen system calls, 20,400 restores, 6,500 checkouts, 3,500 forks. The server:
about 4,500 requests to about 250 repositories. The session's disk filled for about 12 minutes
in the middle of the round and the local server stopped with it; what ran in that time was set
aside and run again.

- **Beside Git**, against real Git in a twin directory:
  - **Work lost.** A version staged with Git in a sync's window was still dropped from Git's
    index unsaid where the sync met the path by another road than the one the last round
    fixed: staged at a path the sync had written already, or at one it had not reached and
    that was edited again on disk. What Git has staged of a path nv changed, other than what
    the two last agreed on and what nv has now, is kept as a state as Git is brought along,
    before Git's index takes nv's version, and said
    (`beside_git_what_is_staged_in_a_syncs_window_is_kept_whenever_it_was_staged`). The check
    the last round made as the sync wrote each path is now made there, once, for every path.
  - **Work lost.** `git stash` in a sync's window took what the sync wrote for the writer's
    change; a `git mv` or `git rm` after it staged the removal of a path the ref changed, and
    the next commit took the other writer's change off the ref. The same test: the removal is
    kept as a state, and the ref's version is put back on disk and in Git's index.
  - Not fixed, in `TODO.md`: a file made a directory and staged in the window; two files
    swapped in the first pause.
- **Snapshots, restores and kills**:
  - **Work lost.** `nv git commit` killed after its log line and before the workspace named it
    was finished by no `nv git` command, which all showed the commit before as HEAD: it had set
    the snapshots aside first. The writer unstaged and removed the file, and the next command
    of nv's own took the snapshots up again, made the commit HEAD unsaid, and the next push
    published it. Such a commit is finished where the snapshots were set aside, by the first
    command after the kill, `nv git` or nv's own, as a killed `nv commit` is
    (`a_killed_commit_in_gits_terms_is_finished_where_git_looks_or_never`).
  - Not fixed, in `TODO.md`: a commit made and reset away by an older build comes back under
    this one; a restore lets go of a version only `nv git add` had staged.
- **Many writers**, against a model of the ref: nothing lost. Not fixed, in `TODO.md`: a writer
  that made again a commit it had pushed is stuck on a new ref begun above it; a ref begun by
  another writer in a push's window is answered with a false reason.
- **The server, given its address and nothing else**: a push that sets a directory whole could
  carry contents no path of it names, as many as the directory has files, and the server stored
  them. A push now carries the files of the directory by name, counted from the trees it sets,
  and is refused before any content is hashed where it carries more
  (`a push that sets a directory whole carries only the files of it, by name, refused before
  any is hashed`, in `server/test/worker.test.ts`). The cost of each part of a directory set
  whole is in `docs/limitations.md`.

The full check of the fixes found one more, older than the round: about one run in six of
`the Git a step killed before it noted it is waited for` ended with Git committing an empty index,
which removed every file. The wait for the Git a killed step started took it for another process
when its environment read empty, which it does for the moment a script given as `git` `exec`s
Git; the wait ended, the index copy was removed, and Git committed what was left. A live process
that shows no environment is now waited for unless the system says it has ended. The test passed
12 times of 12 after, and a loop of the same steps 120 times of 120 (1 in 80 before).

Work was lost beside Git and in the snapshots, and the eighty-ninth round is not counted as
clean.

## The ninetieth round

Four reviewers on 240f833, in the safe range. Beside Git: 50 seeds of a random tester against a
Git twin (581 nv commands, 319 Git commands, 10 kills), about 45 scripted runs, and a race loop
of about 30 runs of 700 `git add` or `git commit` each during a 2,000-path sync. Many writers: 320
seeds, 176,702 commands, 2,443 kills, 22,860 pushes, 12,185 syncs, 3,270 hops to other refs, and
26 directed scripts with a matrix of 96 runs. Snapshots: about 578,000 commands and 21,600 kills,
3,210 single and 6,083 double kill points of `nv git commit`. The server: about 2,200 requests
from new probes and a fuzzer, and the regressions of earlier rounds.

- **Beside Git**, against real Git in a twin directory:
  - **Work lost.** A `git add` between nv's look at what Git had staged and its write of Git's
    index, as Git was brought along after a sync, `before-sync` or a push's catching up, was
    replaced by nv's version and kept nowhere. Git's index lock is now held from the look to
    the move of Git's branch, as `git pull` holds it, and the index is written in a copy put in
    place under the lock (`beside_git_what_git_does_while_it_is_brought_along_is_refused_or_kept`).
  - A `git commit` made as Git was brought along was left on no branch, and its changes staged
    for nv's next commit. The same lock refuses it, and Git's branch is moved only from where it
    was; a commit made before is taken in by the next command.
  - Not fixed, in `TODO.md`: a sync killed after it kept states names them nowhere but the log;
    `git add -N` in the window is said to be staged.
- **Snapshots, restores and kills**:
  - **Work lost.** A save killed after it had taken snapshots set aside for `nv git` up again
    into the index and before it named the head hid what `nv git add` had staged: `nv git status`
    was clean, `nv git reset --hard` kept the file, and `nv git commit -am` left the staged file
    out and then called it committed, so a sync wrote over it. What is staged is put back in
    Git's view where the snapshots were set aside
    (`a_killed_take_up_of_set_aside_snapshots_leaves_git_s_view_as_it_was`).
  - `nv git reset --soft` killed between its two writes was a mixed reset, and the commit made
    again left out the file the undone commit added. The staging is written before HEAD moves
    (`a_soft_reset_killed_half_way_is_not_a_mixed_one`).
  - Not fixed, in `TODO.md`: `restore ~1` after a killed `--amend`; a fork after a killed
    `nv git commit`.
- **Many writers**, against a model of the ref: nothing lost. A part of the history sent ahead of
  a push that the server put on another writer's commit ("rebased", landed) was said to be
  refused, push after push, without naming `nv sync`. It is said as what it is, and a sync and a
  push give the ref every commit once
  (`a_part_of_history_the_server_put_on_another_writer_s_commit_is_not_called_refused`). Not
  fixed, in `TODO.md`: a merge's wording where another workspace moved the branch.
- **The server, given its address and nothing else**: nothing lost or read. An adoption that
  handed over a directory above one handed over before named none of the files still lacking
  below, and the push that then set it was refused for them. They are named, or taken over with
  `from=` (`an adoption names the files below a directory handed over before that the repository
  still lacks, and takes them over`, in `server/test/worker.test.ts`).

Work was lost beside Git and in the snapshots, and the ninetieth round is not counted as clean.

## The ninety-first round

Four reviewers on 6b2ac44, in the safe range. Beside Git: about 230 runs and 2,500 commands of a
random tester against a Git twin and of directed scripts, with about 81 kills. Many writers: 132
seeds, 68,280 commands, 976 kills, 8,925 pushes, 4,904 syncs (about 45 of 75 minutes; the machine
restarted). Snapshots: about 1,014,000 commands, 17,141 kills and 377 twin seeds. The server: about
35,000 requests to about 1,500 repositories, the regressions of earlier rounds among them.

- **Beside Git**:
  - **Work lost.** A `git commit -am` made while a push caught up, before the push took Git's
    index lock, or after a push killed holding it whose lock the user removed: the next push took
    the user's commit, on top of what the push had handed to Git, for a revert of the ref's change,
    and the ref lost it. A commit of Git's on what the workspace published, named
    `refs/nv/mirroring`, is taken as the user's
    (`beside_git_a_commit_of_git_s_while_a_push_catches_up_keeps_the_ref_s_change`).
  - `docs/git.md` said the index lock is held "as `git pull` holds it"; Git lets go of it before
    its branch moves. Said as it is, with the Git commands the lock does not hold off.
  - Not fixed, in `TODO.md`: a Git move that takes no index lock in the window; `git switch -c` in
    the window; what is said of a lock a killed command left; a sync killed holding the lock.
- **Snapshots, restores and kills**:
  - **Work lost.** A mixed reset killed once HEAD had moved kept the old staging on the new HEAD,
    and a commit of one file published the one the reset had unstaged; a soft reset killed once it
    had written the staging and before HEAD moved dropped the staged paths that agreed with the
    commit it went to (the order the ninetieth round chose). Both write a note first
    (`.nv/git-resetting`), the next `nv git` command that writes finishes the reset from it, a
    look says it is half done, and nv's own commands that record refuse until then
    (`a_soft_reset_killed_between_its_writes_is_finished_as_it_was_meant`,
    `a_mixed_reset_killed_between_its_writes_is_finished_as_it_was_meant`).
  - **Work lost**, a regression of the ninetieth round: a directory made a file and recorded was
    published by `nv git commit -am`, which Git leaves untracked: the snapshots set aside were
    taken for ones half taken up again, and the directory's own entry was put in the index under
    its name (`a_directory_made_a_file_and_recorded_is_left_untracked_by_commit_a`).
  - `nv git merge --abort` killed in its writes left the merge under way with nothing staged, and
    nothing said so; `nv git commit` then concluded a merge with none of the other side's changes.
    It writes a note first (`.nv/git-aborting`), everything that commits refuses until
    `merge --abort` again finishes it
    (`a_merge_abort_killed_in_its_writes_is_finished_before_anything_commits`).
  - Not fixed, in `TODO.md`: a staged resolution dropped by `merge --abort` (as Git drops it); a
    merge commit killed before the merge's state is removed; an exit code of `restore --staged`.
- **Many writers**, against a model of the ref: nothing lost. Not fixed, in `TODO.md`: the words of
  a resent `push --flatten`.
- **The server, given its address and nothing else**: nothing lost or read. Three waits one write
  key can make every repository share, each 7–19 s on `cf dev`; in `docs/limitations.md` and
  `TODO.md`, not fixed.

Work was lost beside Git and in the snapshots, and the ninety-first round is not counted as clean.

## The ninety-second round

Four reviewers on 57837b5, in the safe range. Beside Git: 538 runs of a matrix of Git commands in
nv's windows, about 360 kills and 13,000 commands. Many writers: 129 seeds, 73,686 commands, 1,224
kills, 9,449 pushes, 5,146 syncs. Snapshots: about 1,900,000 commands and 69,000 kills. The server:
about 30,000 requests.

- **Beside Git**:
  - **Work lost.** A Git amend, a squash (`git reset --soft HEAD~` and a commit), a mixed or kept
    reset and a commit, or a fixup and an autosquash, made while `nv restore . before-sync` wrote
    its files and before it brought Git along: the restore said Git had committed meanwhile, and
    left nothing for the follow that took the commit in, which took the files written for the
    user's change. The next push took the ref's change off it. A restore that goes back notes what
    it wrote whether or not Git has moved yet, as pending; bringing Git along makes the note good
    where it finds Git moved (or its move of Git's branch is refused because Git moved, which also
    closes the ninety-first round's `git reset --soft` in the window of `before-sync`), and removes
    it otherwise. A first version that kept every such note took a commit of Git's made after a
    restore cut short for one made in its window, which an existing test caught
    (`beside_git_a_commit_of_git_s_while_a_push_catches_up_keeps_the_ref_s_change`, four new
    cases).
  - Not fixed, in `TODO.md`: a push or `before-sync` killed holding Git's index lock, the lock
    removed by hand and a commit made (a false conflict, or a revert and its undo published
    together); an empty `HEAD.lock`; `git gc --prune=now` in the window.
- **Snapshots, restores and kills**: nothing lost.
  - `nv git reset --hard` refused where a file let go of (`rm --cached`) stood where the commit
    has a directory, and left its note, so that a later command carried the reset out; with an
    untracked link there, a false "written to meanwhile". The file is kept as a state and makes
    way, as Git removes an untracked file in the way of a tracked one
    (`a_hard_reset_makes_way_for_a_directory_where_a_let_go_file_stands`).
  - `nv git branch x` and `nv git tag x` after a reset cut short made the name at the commit the
    reset left, not where it went; they finish the reset first
    (`a_branch_made_after_a_reset_cut_short_is_made_where_the_reset_went`).
  - Not fixed, in `TODO.md`: `nv pending` and `nv since` on a half reset; `rm`, `mv` and
    `switch -c` killed as Git is; words after an abort cut short; `reset -- d/e/z` under a file.
- **Many writers**, against a model of the ref: nothing lost. Following a sync's advice to undo a
  merge of the ref's commits took off a commit of the workspace's own, never pushed, that the merge
  had brought back by its id, and a conflict the merge had settled, unsaid (both kept in the
  state the reset keeps). The refusal names them, with the way to bring them in again
  (`the_way_out_of_a_refused_merge_names_the_commits_it_carried`).
- **The server, given its address and nothing else**: nothing lost or read. A push of more than
  1,000 `merge=union` files was refused as "not well formed", every time; nv refuses it before
  sending, with the bound and the way on
  (`a_push_of_more_union_files_than_the_server_takes_is_refused_before_it_is_sent`). A union push
  on a ref that took a chain of commits held every repository for 68–72 s; in
  `docs/limitations.md` and `TODO.md`, not fixed.

Work was lost beside Git, and the ninety-second round is not counted as clean.

## The ninety-third round

Four reviewers on f68471f, in the safe range. Beside Git: about 495 runs, 20,000 commands and 98
kills. Many writers: 56 seeds, 37,579 commands, 546 kills, 4,228 pushes, 3,194 syncs, and 278 runs
that followed a refused merge's way out. Snapshots: about 924,000 commands against a twin and 2,562
kills. The server: about 15,000 requests.

- **Beside Git**:
  - **Work lost.** A `git commit` or amend made while `nv restore . pushed` looked at the files
    (after it took Git's moves in, before it wrote): the restore took the commit in at its end,
    wrote the pushed files over it, and the next commit published the revert. A restore that finds
    Git moved since that first look refuses before it writes anything
    (`beside_git_a_commit_made_while_restore_pushed_looks_is_not_reverted`).
  - **Work lost.** In the window of `before-sync`, a Git commit that holds a lock (`HEAD.lock`
    while its ref transaction is under way, or `index.lock`) as the restore brings Git along: the
    note of what the restore wrote was dropped, and the ref's change was published reverted. A
    move refused for a lock Git holds keeps the note, as one refused because Git moved does (a new
    case, `back-ref-in-flight`, in
    `beside_git_a_commit_of_git_s_while_a_push_catches_up_keeps_the_ref_s_change`).
- **Snapshots, restores and kills**: nothing lost. `nv git commit` killed once its commit was the
  head and its index written left what it committed staged, and a merge's note: a `switch` carried
  the staging to another branch and the next commit there put this branch's edits on it, and the
  next commit after a merge was a second, empty merge. The commit's note of what the index is to
  say now stays until those are let go, and while it stands they read as the commit's
  (`a_commit_killed_after_it_was_made_leaves_nothing_staged_and_no_merge`). Not fixed, in
  `TODO.md`: tag and branch on a half move, a branch deleted under a switch cut short, words after
  a finish, an abort logged twice, a link said written to, an ignored file unsaid, a checkout
  killed at its end.
- **Many writers**, against a model of the ref: nothing lost. The way out of a refused merge named
  `nv git show <merge>`, which refuses a merge that settled a conflict; named commits below where
  the two lines met, down to the root, whose `git cherry-pick` conflicts; named merges for `git
  cherry-pick`, which needs `-m`; and did not name the commit a later `--no-ff` merge joined. Only
  the workspace's own commits above that point are named, merges as merges and never to be picked
  or shown, and those a later merge joined with it
  (`a_refused_merge_names_its_own_commits_and_no_older_ones`).
- **The server, given its address and nothing else**: nothing lost or read. Declaring a scope
  costs every other label's paths on the ref; in `docs/limitations.md`, not fixed.

Work was lost beside Git, and the ninety-third round is not counted as clean.

## The ninety-fourth round

Four reviewers on d1c4bf9, in the safe range. Beside Git: about 2,600 commands and 290 kills. Many
writers: 34 seeds, 23,258 commands and 281 kills. Snapshots: about 1.23 million commands against a
twin and 12,425 kills. The server: about 38,000 requests.

- **Beside Git**:
  - **Work lost.** `nv restore . before-sync` killed before it moved Git, then a `git reset
    --soft HEAD~` (or `update-ref`, or a mixed reset) onto the commit the restore went back to,
    and a commit: taken in, the next commit published the ref's change reverted. Git's move went
    below what the restore went back over, so the move did not hold the commit it had noted; it is
    taken for one that stands on what went back when the two lines meet below where the
    workspace stands
    (`a_git_commit_on_what_a_cut_before_sync_went_back_over_does_not_publish_its_revert`).
  - Not fixed, in `TODO.md`: a `restore . pushed` whose move of Git failed because the user moved
    Git to its target puts the commit it went back over back, said; after a pushed root commit is
    amended, `nv push` advises a sync that refuses; a mirroring lock a kill left, and what `nv
    check` says of locks.
- **Snapshots, restores and kills**: Git killed inside `nv commit` after it wrote HEAD's reflog
  and before the branch moved: nv took the commit for made and brought Git's index up to it, and
  the user's next `git commit` committed what was not staged. A commit is taken for made only on
  the branch's line (`a_git_commit_killed_before_its_branch_moved_is_not_taken_for_made`). After a
  `nv git commit` killed once it was made, any recording command brought the merge note and the
  staging back (the ninety-third round's fix, undone by the next command that recorded): the note
  of what the index is to say is finished by the command that finds a commit killed
  (`a_commit_killed_after_it_was_made_leaves_nothing_staged_and_no_merge`).
- **Many writers**, against a model of the ref: the way out of a refused merge named a commit the
  ref had made again, put on a newer tip by the workspace's own push; once another writer had
  taken its line off the ref, `git cherry-pick` of it put the line back, unsaid. A commit the ref
  has made again, above or below where the workspace stands, is not named
  (`a_refused_merge_does_not_name_a_commit_the_ref_has_made_again`,
  `beside_git_a_refused_merge_does_not_name_a_commit_the_ref_has_made_again`).
- **The server, given its address and nothing else**: nothing lost or read. The names a push
  states (its `.gitattributes` entries and union paths) were not held to what a tree may have;
  they are now, and a push that states `.git/...`, `../...` or a path of 2,000 bytes is refused
  (`a push's statement is held to the names a tree may have`). Minors in `TODO.md`.

Work was lost beside Git, and the ninety-fourth round is not counted as clean.

## The ninety-fifth round

Four reviewers on 7e5524b, in the safe range. Beside Git: about 4,800 nv commands in 300 matrix
combinations with 286 kills, a twin-Git tester over 720 steps, and the targeted scripts. Many
writers: about 120 seeds, 3,500 commands and 70 kills. Snapshots: about 670,000 commands and
12,000 stops by KILL, TERM, INT and HUP, cut short at about 40 of its 75 minutes when the disk
filled. The server: about 25,000 requests; the local server stopped when the disk filled (the
local server's stored data of earlier rounds, 32 GB, was removed) and came back empty, and what
ran in that window was run again.

- **Beside Git**, each lost work:
  - `before-sync` cut short (or not), then `git reset --soft` to the commit it went back to, to
    the root or to another branch, and a commit: Git's commit took in the ref's change from Git's
    index, and the files the restore wrote, left on disk, were committed next as its revert. Where
    Git's commit has what the point the two last agreed had and nv's state does not, the files are
    put back as Git's commit has them
    (`a_git_commit_on_what_a_cut_before_sync_went_back_over_does_not_publish_its_revert`). The
    first version of this fix also took `git reset HEAD~1` back over a commit nv was taking in for
    such a commit, and put the developer's edit back as it was; an older test found it, and only a
    commit neither side has is taken for one now.
  - A push's or sync's catching up killed before Git was brought along, then `git reset` to the
    workspace's own commit as it was, `git add -A` and a commit: the catching up was taken for a
    going back (the ninety-fourth round's own fix read a commit made again as one gone back over),
    and the ref's change was put back as it was before
    (`beside_git_a_commit_of_git_s_after_a_cut_catch_up_keeps_the_ref_s_change`).
  - A sync killed once it had moved Git, then a commit and a merge of the workspace's own commit as
    it was before the sync: the same. A going back is now one that went back over a commit nv's
    line has neither nor made again
    (`beside_git_a_merge_of_git_s_after_a_sync_killed_at_its_end_keeps_the_ref_s_change`).
  - Not fixed, in `TODO.md`: a race with no kill in `before-sync`, also in the previous build;
    words of `nv check` and of the put-back.
- **Many writers**, against a model of the ref, each lost work: the way out of a refused merge left
  out a commit of the workspace's own that said what a commit of the ref said (one identity in one
  second, or one part of a fold), and followed, took it off unsaid; and it named a commit the ref
  had as part of a flattened merge, whose `git cherry-pick` put back what another writer had taken
  off. A copy is now known by what it changes, not what it says: a commit of the ref, not below
  this one, that makes each of its changes
  (`beside_git_a_refused_merge_names_its_own_commit_that_says_what_one_of_the_ref_s_says`,
  `beside_git_a_refused_merge_does_not_name_a_commit_a_flattened_merge_sent`).
- **Snapshots, restores and kills**: nothing lost. An adopt killed early leaves a `.nv` the next
  adopt refuses; in `TODO.md`.
- **The server, given its address and nothing else**: nothing lost or read. A ref started on a
  commit several refs hold takes its origin by name; in `TODO.md`.

Work was lost beside Git and among many writers, and the ninety-fifth round is not counted as
clean.

## The ninety-seventh round

Four reviewers on eab31ce, in the safe range. Beside Git: 108 combinations of the matrix, about 60
targeted scripts and 11 seeds of a random tester. Many writers: 51 seeds of a random tester with a
model of the ref, 35,446 commands and 492 kills. Snapshots: about 210,000 commands and 2,228
kills. The server: about 6,000 requests to about 400 repositories.

- **Beside Git**, a file made while a sync placed its files, where the ref changed the same file
  (the reviewer's `k4`): the sync merged the file as saved with the ref's, left the merge with
  markers on disk, and kept what was saved in no state, so that `restore before-sync` or an edit
  of the markers lost it. What was saved is now kept as a state of its own before the merge is
  written, and named (`a_file_made_while_a_sync_writes_and_merged_with_the_ref_s_is_kept_as_it_was_saved`).
- **Many writers**, against a model of the ref, lost work: the ninety-sixth round's twin commit
  (two writers of one identity, one commit object in one second, the first's sending never
  arriving) in the forms its fix did not cover. The first writer's sync or push before it took the
  commit back found the commit on the ref and took it for its own push landed; or its push after
  it took it back was cut short once the withdrawal was answered (before the answer was noted,
  or after, with its next sending noted). Each time the next push took the other writer's change
  off the ref. Wherever a push not heard back from is found on the ref (a sync, a push, an arrival
  that finishes one cut short), the server is now asked by the sending's name; a sync asks about
  one taken back since, as a push did; and a commit the server says is someone else's is not
  counted as pushed from here, though the workspace noted it as sent before it sent it
  (`a_twin_commit_found_on_the_ref_is_asked_after_before_it_is_taken_for_one_s_own`). A loop
  between `nv push` and `nv remote` after a hop to a new ref and a restore, nothing lost; in
  `TODO.md`.
- **Snapshots, restores and kills**, two wrong results:
  - `nv git reset` killed before Git's branch moved, and run again as it was, went back twice:
    the first was finished, and then the command ran once more. The same reset given again after a
    kill now only finishes the first
    (`the_same_reset_run_again_after_it_was_cut_short_goes_back_once`).
  - A killed `nv adopt` and then `nv commit`: the commit left out files removed since, nothing
    lost. An adoption cut short is now noted, `nv commit`, `nv status` and every snapshot refuse
    until `nv adopt` is run again, which finishes it
    (`an_adoption_cut_short_is_finished_before_anything_is_committed`).
- **The server, given its address and nothing else**: a withdrawal named by the commit a ref's
  first commit stands on (brought along at position 0, landed by nobody) was answered
  `{"landed":true}`; it is now answered as a commit not on the ref (a case in
  `server/test/worker.test.ts`). Nothing lost or read.

Work was lost beside Git and among many writers, and the ninety-seventh round is not counted as
clean.

## The ninety-sixth round

Four reviewers on d2c5927, in the safe range. Beside Git: 180 combinations of the matrix, about
4,500 commands and 150 kills, and the targeted scripts. Many writers: 98 seeds of a random tester
with a model of the ref, 63,604 commands and 836 kills. Snapshots: about 1.1 million commands and
35,000 stops. The server: about 5,000 to 8,000 requests.

- **Beside Git**, each lost work:
  - `before-sync` (or `restore pushed`) wrote Git's index, and its move of Git's branch was then
    refused, because Git's branch had been moved without the index's lock (`git commit-tree` and
    `git update-ref`). Git's index was left with the going back staged, `nv check` said the two
    were in step, and the next `git commit` published the revert. Git's index is now given back
    as it was before the restore wrote it, and the refusal says so where it cannot be
    (`beside_git_a_refused_move_of_head_leaves_git_s_index_as_it_was`; new pause point
    `mirror-looked`).
  - Not fixed, in `TODO.md` and `docs/limitations.md`: a race with no kill, a `git reset --soft`
    to a commit below and a commit made while `before-sync` places its files (two runs in twelve
    under load, none in forty-eight here).
- **Many writers**, against a model of the ref, each lost work:
  - The way out of a refused merge left out the workspace's own commit where another writer's
    commit made its change among others, and followed, took it off unsaid. A commit that makes
    more than one's own is now one's own copy only where this workspace pushed it
    (`beside_git_a_refused_merge_names_its_own_commit_another_writer_s_makes_among_others`).
  - Two writers of one identity made the same commit in the same second. The first's push never
    reached the server, the second's landed it, and the first withdrew its sending, was told the
    commit had landed, took it back as its own and pushed, and the second's change left the ref.
    The server now answers a withdrawal by sending: a commit on the ref only from other sendings
    is `{"withdrawn":true,"onRef":true}`, and the client takes it as the ref's
    (`a_commit_another_writer_landed_under_the_same_id_is_not_taken_back_as_one_s_own`). Where
    the first's own push landed it, it is the first's to take back; in `docs/limitations.md`.
- **Snapshots, restores and kills**: nothing lost. `nv restore w ~1` killed early and run again
  goes one state further back; in `TODO.md`. The reviewer stopped every `nv watch` on the machine
  (`pkill -f "nv watch"`), other rounds' and the user's among them.
- **The server, given its address and nothing else**: nothing lost or read.

Work was lost beside Git and among many writers, and the ninety-sixth round is not counted as
clean.

## The ninety-eighth round

Four reviewers on 3479099, in the safe range. Beside Git: 312 runs of a window matrix and 19 seeds
of a random tester (1,140 steps, 24 kills). Many writers: 69 seeds of a random tester, 46,377
commands and 669 kills, and 172 runs of a matrix of twin commits. Snapshots: about 207,000
commands and 6,900 kills, and 858 seeds of a tester against real Git. The server: about 16,000
requests to about 450 repositories.

- **Beside Git**, `nv restore . pushed` that could not write one of the ref's files (a directory
  made in its window), with nothing uncommitted: it wrote the rest, named no state for the commit
  it went back over, and did not log a setting aside; what was advised next left Git's commit in
  Git's reflog alone. What it set aside is now logged and named, whatever it could not write, as
  when it writes everything (`a_restore_pushed_that_cannot_write_a_file_still_keeps_the_commit_it_sets_aside`).
- **Many writers**, a twin commit (one commit object, made by two writers of one identity in one
  second) this workspace never sent, or whose sending never arrived, taken for its own and taken
  back off the ref, with the other writer's file. A commit is now this workspace's on the ref only
  where it was sent from here and not refused unread, withdrawn, or answered as another sending's:
  the server says `theirs` where a push it already has was landed by another sending. This turns
  the fifty-fourth round: a commit this workspace made and a checkout of its store pushed is that
  checkout's, and made again here, its line stays on the ref
  (`a_twin_commit_this_workspace_never_landed_is_not_its_own_to_take_back`,
  `a_twin_commit_whose_push_was_refused_unread_is_not_its_own_to_take_back`,
  `a_commit_made_again_leaves_its_line_when_another_workspace_on_the_store_pushed_it`). The
  reviewer's eight forms keep the other writer's file. The same rule now names what a push refuses
  as "made again": a commit made here that a checkout of the store landed, while this workspace's
  own sending never left, was called pushed from here, and the sync was said to take it back, which
  it did not (`a_commit_a_checkout_of_the_store_landed_is_not_said_to_be_pushed_from_here`).
- The server's answers to withdrawals, its cost with many commits in one push, and seven
  wrong states after kills in snapshots and `nv git`: open (TODO.md). None lost work.

## The ninety-ninth round

Four reviewers on ff76fae, in the safe range. Beside Git: about 400 runs and 92 kills in the
windows of restores, syncs and pushes. Many writers: about 160 runs of its own, 95 kills and 40
faults of a proxy, and every earlier repro. The server: about 16,000 requests to 600 repositories.

- **Beside Git**, a directory made a link to a copy of it while a restore placed its files: the
  restore made way, keeping the link, and wrote only the files of the directory it had to change.
  The rest were not on disk, it said it had restored, and the next commit published their removal,
  another writer's file among them. A directory made where a link stood is now given all the state
  has under it (`a_directory_a_restore_makes_where_a_link_stood_holds_all_the_state_has_there`).
- **Many writers and the server**, a commit counted as this workspace's on the ref where it was
  not: the log of what was pushed names no ref, a withdrawal notes only a sending's last commit,
  and the server's `theirs` is decided by a push's last commit, so a twin or a checkout's commit at
  the start of a chain, or landed on another ref, was taken back with another writer's file. The
  workspace now keeps the name of every sending it makes (`.nv/sendings`), and asks the server,
  by those names, which of the commits it would take back one of them landed on that ref
  (`POST /own/<ref>`); a push sent again is answered with the commits it landed, not every one it
  sent, and a withdrawal of a sending that landed anything answers `landed`
  (`a_twin_commit_at_the_start_of_a_push_is_not_its_own_to_take_back`,
  `a_twin_commit_this_workspace_landed_on_another_ref_is_not_its_own_to_take_back`,
  `every_commit_of_a_sending_that_never_landed_is_not_its_own_to_take_back`, and a server test).
- **Snapshots and kills**, an edit made in the moment after nv put a file in place and before it
  looked at it, its size kept and its time put back, was taken for the file nv wrote: dated by
  nv's clock, which the kernel's coarse change time can stand behind, or looked at after the edit.
  A sync then wrote over it (B, B3, C), or a switch or reset left it unseen (B2). A file placed is
  now vouched for only where it is read back as what was written, between two looks that agree,
  and dated by the file system's own clock; a checkout of a tree seen before dates its files by a
  file written beside them before they are put in place
  (`an_edit_made_while_a_checkout_is_placed_is_seen`,
  `an_edit_made_as_a_restore_puts_a_file_in_place_is_seen`). Also, no loss: a partial
  `restore . pushed` with an edit did not say what it set aside, nor that what it could not write
  still held it (A; `a_restore_pushed_that_cannot_write_a_file_says_what_it_set_aside`); and a
  command that looked at the files left to settle, after a sync cut short before it listed them,
  let go of what the sync had noted of them, its markers and the versions they were merged from
  (D; `a_command_refused_after_a_cut_sync_keeps_what_the_sync_noted_of_its_conflicts`). Open:
  wording (TODO.md).


## The hundredth round

Four reviewers on 8b1203b, in the safe range. Beside Git: 53 seeds of a random tester (3,180
steps, 56 kills, 1,065 loss checks, 131 comparisons with a twin Git directory) and about 260
scripted runs. Snapshots and kills: about 880 scenarios and 14 random seeds (10,428 commands),
nothing new. Many writers and the server: both stopped early at a usage limit, with no report;
they are given the next round's build.

- **Beside Git**, a directory made a link (to a copy of it, elsewhere, with more or fewer files,
  relative or not) while a command wrote files under it. The ninety-ninth round's fix held only
  where the link was made in the moment before a restore wrote the directory's first file, and
  nothing under it was removed. Made a moment earlier, before the look at that file or before the
  restore began to write, or with a file under it removed first, the link was taken for a
  writer's save and kept, and the directory made in its place held only what the restore wrote.
  A sync, a push catching up, `restore pushed`, `before-sync`, `nv git switch` and
  `nv git reset --hard` did the same. Each said it was done, `nv check` said the workspace was in
  step, and the next push published the removal of the rest, another writer's files among them.
  Every command that writes files now notes each directory it makes where a link stood, and
  gives it every file the workspace had there when it was last looked at that the command did not
  write or remove (`a_directory_a_restore_makes_where_a_link_stood_holds_all_there_whenever_the_link_was_made`,
  `a_directory_a_git_move_makes_where_a_link_stood_holds_all_there`,
  `a_directory_a_sync_makes_where_a_link_stood_holds_all_there`).
- **Beside Git**, a file saved in the moment after a sync put the ref's version in place, and
  before it brought Git along, was merged as an edit of Git's version from before the sync: left
  with both versions where the ref changed the same lines, or, saved as exactly that version, put
  back as the ref has it with words about a sync cut short. Nothing is lost. Kept as it is: such
  a save cannot be told from an editor's save of the version it had open, and taking it for an
  edit on top of the ref's would write the ref's change away unsaid. The words no longer speak of
  a sync cut short where none was (docs/limitations.md).
- **Also found**, running the round's tests under load: an existing test
  (`a_stash_and_a_record_over_a_cut_before_sync_do_not_publish_its_revert`) failed about one run
  in four. The other writer's commit that `before-sync` went back over said all an earlier commit
  of theirs said: same author, same message, same second, which a fast writer repeating its
  subject makes. nv took the ref's change for that earlier commit made again on the workspace's
  own line, so for nothing gone back over, and the commit of Git's that held the revert was
  published unsaid. A commit both sides already have is now shared history, not one made again,
  whatever it says
  (`a_cut_before_sync_over_a_commit_that_says_what_an_earlier_one_said_does_not_publish_its_revert`,
  which fixes the time and fails every run without the fix).

## The hundred and first round

Two reviewers on `comm` and `gh` (61b2672 with this round's renames and attributes), on the
Worker under `wrangler dev`. One was given the server's address and nothing else, and told to
send it what the client never would; the other wrote a random tester with real Git and `gh` as
its oracle.

**The server adversary.**

- **A pull request's diff could hold the runtime for good.** A head of 20 trees, each holding the
  next twice under two names, is a million paths from 21 objects. The bound on directories
  counted each directory once per id, not once per place it was met, so the walk went on until
  the runtime was out of memory and every request to the repository failed with it. Each
  directory is now counted where it is (`what a pull request's diff and patches cost is bounded
  by what they would show, not by what was sent`).
- **A pull request's patches cost a hundred times what was sent.** 100 commits that each flip a
  400 kB file between two contents are 800 kB sent and 80 MB compared. What is compared is now
  bounded too, 32 MiB counted once for each file that has it, for the diff and for the patches.
- **A query nested three deep held the server 26 s, four deep 85 s.** `issues(first: 100)` inside
  `issues(first: 100)` inside another is a million nodes. A query that could come to more than
  500,000 is refused before anything runs, counted and worded as GitHub counts and words it, and
  one that reaches 100,000 values as it runs is stopped whole, with no data.
- **Every pull request of a query was worked out each time it was asked for,** with no bound on
  how many: 100 aliases of the same listing each read it again. A listing, a diff and a commit
  list are now worked out once per request, and the pull requests one request asks of go over
  10,000 commits between them at most (`what one GraphQL request asks of issues and pull
  requests is worked out once, and as far as one request may`).
- **A commenter's key retitled another's issue and rewrote another's comment,** and the listing
  went on showing both under the key that wrote them first; `viewerCanUpdate` and
  `viewerCanMinimize` were true for a key that may only read. A key that may not write edits only
  what it wrote (403), may still hide anyone's, and the flags say what the key may do (`a
  commenter's key edits what it wrote and not what another key wrote; a writer's edits either`,
  `what the viewer may do to an issue and a comment is what the server lets its key do`).
- **A key learnt which repositories were there:** "this key opens nothing in o/x" of one that
  was, "Could not resolve" of one that was not. Both are answered alike.
- **`per_page=1.5` and `page=1e300` were a 500 from the database.** Both are 422 now, and a page
  far past the end is empty.
- **`pageInfo` was wrong** (`last` pages said there was a next page and no previous one,
  `startCursor` was never said), `first` with `last` answered as if `last` were not there, and
  an unused fragment or variable, a fragment on a type that cannot be there and a default of the
  wrong type were all answered. Each is now as GitHub and the specification have it.
- **A commenter could write `kind: merged`, `kind: zzz`,** kept for good for a later version to
  give a meaning to. The server now takes only the kinds it knows; a reader still passes over
  one it does not. **A review could name any commit,** and counted towards `reviewDecision`; it
  is now of the head's tip or a commit that landed on it.
- **A key asked of a kind there is not** was told the kinds without the value it sent.
- Not fixed, and written down (docs/comm.md, docs/limitations.md): `raw_url`, `blob_url` and
  `contents_url` of a pull request's files are not answered; URLs take the scheme the request
  came with, so behind a front that asks over http they are http; a GraphQL body over the bound
  was answered "Problems parsing JSON" on workerd, which node's stand-in answers 413 with the
  bound and which was not reproduced; a clone's pack has no deltas.
- Running the whole suite after these changes found the node count too strict for `gh` itself:
  `gh pr list --json` asks `reactionGroups { users { totalCount } }` of every pull request with
  neither `first` nor `last`. A connection asked only for its count is not a page, as on GitHub.

**The tester with Git and gh as its oracle.** It built random histories in nv and in a twin Git
repository, 630 seeds, about 25,400 commits and 5,441 pushes, and compared 1,754 pull requests:
1,661 diffs byte for byte with `git diff`, 1,292 patch series with `git format-patch`, and 409
refusals with the documented ones. Clones, fetches and `ls-remote` never served a wrong ref, id,
tree or file, and ordinary histories matched byte for byte. What differed came of headers and
tree entries Git's own commands do not write, which imported histories have:

- **Mode 100664 was shown as 100664,** and a change of 100644 to it alone as a change of mode,
  where Git reads every regular file's mode as 100644 or 100755 and shows nothing. The diff,
  the patches, the files and their counts now read modes as Git does (`a file's mode is shown as
  Git shows it, and a submodule at the all-zero id has no index line`).
- **A submodule at the all-zero id had `index 0000000..0000000`,** which Git writes only where
  the two ids differ. It is no longer written.
- **A commit with a NUL in its message, or an author line with no name or no date,** was
  refused by the server in one sentence, "not a commit's header and message as Git takes
  them", naming neither the commit nor what was wrong; and `docs/limitations.md` still said a
  NUL was taken. The refusal now says what is wrong and names the commit (its nv id and its
  place in the push), and the client refuses it before sending anything, by its Git id (`a
  commit refused for what it says is named, and so is what is wrong with it`, `a header Git
  would not take is refused for what is wrong with it`, and
  `a_commit_git_would_not_take_is_refused_before_anything_is_sent_and_named_by_its_git_id`
  against a server).
- **An author's date before 1970 where it was made** (`59 -2359`) got a patch, where Git's
  `format-patch` dies. It is refused in words.
- **An author's date past the year 275,760** was refused as "no author Git can read", which was
  untrue (Git writes it), and the author was lost from REST and GraphQL. The refusal now says
  why, and the author is listed with no date.
- **An author's date in the year 10,000** was `+010000-01-01T00:00:00Z`, which gh cannot read,
  and one such commit made `gh pr view --json commits` fail for the whole pull request. Such a
  date is now none, which gh reads as no date (`an author's date Git will not write a patch for
  is refused in words, and one gh cannot read is null`).
- **REST's pull request had no `commits`,** the count GitHub gives. It is now `base..head`'s.
- Checked and not the server's: gh asks for at most 100 commits of a pull request (`commits(first:
  100)`), and the server pages all of them; gh shows control characters in caret notation; Git's
  own `rev-list main..topic` listed the merge base itself when committer dates went backwards,
  where the server was right.

The review of mizchi/newvcs#110 (CodeRabbit, on the round's changes) found eight more, each
fixed with a test that failed first:

- **A file of a kind the server does not know made its issue unreadable,** as it was read back
  from `comm`, where an earlier or a later server may have kept it. It is refused as it comes
  and passed over as it is read.
- **A listing asked again after a write in the same request was the one before it.**
- **Each pull request was given the whole of a request's 10,000 commits,** so that one request
  went over 12,000; and patches were not counted. Each is now given what is left.
- **A fragment on a type the schema does not have was opened when nodes were counted,** though
  it was passed over when the query was checked: one that spread itself never ended, and thirty
  that each spread the one before twice were a billion fields.
- **A field asked twice under one name was counted twice** towards 500,000 nodes, and a query
  GitHub answers was refused.
- **`-diff` made a link's target and a submodule's commit binary,** where Git reads attributes
  for a regular file's contents only.
- **Each directory's `.gitattributes` on the way to a deep file looked up every directory above
  it again:** 161,202 lookups for a file 400 levels down, now 1,602 (four for each directory).
- **The tests that compare with Git took the developer's Git configuration:** `diff.renames=false`
  failed them. The defaults they compare with are set in the twin repositories.

Its second pass, on those fixes, found eight more, each fixed with a test that failed first:

- **Counting a pull request's commits, where their list was not worked out, was outside the
  request's 10,000:** two aliases of `commits(last: 1)` over ten pull requests went over 34,001.
  The count is given what is left, as a diff is.
- **A connection asked for its nodes with neither `first` nor `last` gave all of them,** though
  it was counted as 100. It gives a page of 100.
- **A file become a link of the same bytes was taken for a file unchanged** where its patch was
  made, and given as text where Git writes a binary patch. It is refused, as a binary file is.
- **-2,147,483,648 was refused as an `Int`,** the least of 32 bits.
- **The rules of attributes were read at the head's newest commit,** not the one its changes
  were read at: a push between the two showed a diff by rules it never had.
- **Every directory's `.gitattributes` was handed over for every file, and not counted:** a
  megabyte of them at the top over thousands of files was read thousands of times. A file is
  read by its own directories' alone, and those are counted with the 32 MiB as often as read.
- **A mutation stopped at 100,000 values gave no answer at all,** writes that had landed with
  it included. What it did is answered, and what it did not do is an error that says so.
- **A repository's labels were read whole for each time they were asked for:** a hundred
  aliases of `labels` read the list a hundred times before each was cut to a page. They are
  read once for the request.

Its third pass, on those, found four more, each fixed with a test that failed first, and asked
whether a review could be of a commit a pull request's head took from the ref it started on (it
can: the start is on the head's line, and a test now says so):

- **REST's pull request counted its commits again after its diff had gone over them:** 6,000
  commits gone over for a head 3,000 ahead. The diff's count is its answer.
- **Issues, pull requests and a search asked for their nodes with neither `first` nor `last` gave
  none,** though counted as 100. They give a page of 100, as other connections do.
- **The last second JavaScript has, in a zone east of Greenwich, was written as `undefined, NaN`**
  in a patch's `Date`. A date is held to that limit where it was made.
- **The directories read for a diff were bounded in number and not in size:** three directories
  set whole of 6 MB each, a file changed below each, were 18 MB of trees for one answer, and 4,096
  could be 31 MiB each. They are 16 MiB in all for one answer.

## The hundred and second round

The first review of `nv take`. Three reviewers were given the binary (e69a803) and the
documentation: one used it as two and three writers do in a day's work, with real Git doing the
same merges in twin clones; one tried to make it lose, leak or hang, with the other workspace's
`.nv` as hostile as a file system allows; one wrote a random tester with a model of its own. Each
finding below was reproduced, and is held by a test in `tests/take.rs` that failed on the reviewed
binary, or by the reviewer's own script run again.

**What it lost.**

- **A file saved while the taking wrote it was written over,** in no file and no state, exit 0. Each
  file is now swapped in, what comes out of its path is compared with what was last looked at, and
  anything else is kept as a state and named.
- **The same again, between two looks,** found by running the reviewer's script against the fix: the
  file was asked whether it had been saved and then read for the comparison, so that a save between
  the two was compared with itself. It is read first.
- **After a kill between two files, an edit to one not yet written had the taking noted as done.** The
  other's change to that file was never brought, and at the next taking the other way was removed
  from its writer's own files. A taking is noted only where a recorded state has what it comes to.
- **What was put back here counted as taken in still** (`git reset --hard`, `git stash`,
  `git checkout --`, or the `nv restore` the taking itself had printed, once anything was recorded
  after it): "is in already", and the writer of it lost it on taking this workspace. The files are
  asked now, path by path (`src/taken.rs`).

**What it brought back, or refused for nothing.**

- **A line its writer had taken back came back to them** by way of another who had taken it in.
- **A line taken in, committed, and then committed out was brought back.**
- **Two that took the same checkpoint merged from the commit before it,** and met: refused, or one's
  change left out and said to be in. So was a taking in turns with a fork, from the second round on.
- **After a commit made with Git, the takings before it were forgotten,** and the next met itself.
- **A writer gone back with `nv restore` was said to be in as they had been.** It is refused until
  they have a checkpoint of where they are.
- **A file under `ident` or a filter was "changed here"** though nobody had touched it.
- **A workspace made again under a name was taken for the one before it:** what that one had given
  was taken back out.

**What it did where it should have done nothing.**

- **It was done in the middle of a stopped `git merge`,** where neither the merge's commit nor its
  `--abort` was then what the writer meant. It is refused, with how to go on.
- **The other workspace's store was written:** an index brought up to date there, through a link in it
  to any file the user may write. It is only read, and only regular files of it are.
- **One wrong byte in the other's cache of trees had every file here removed as a change.** Trees are
  worked out from its commits.
- **A fifo in the other's `.nv` was waited on for half an hour with the lock here held; a link to
  `/dev/zero` was read into memory without end; 41 forged trees, each holding the next three times,
  were a walk without end.** What is read is bounded, by size, by depth, by how many there are and by
  the command's own time.
- **Removing the copy changed the modes of files outside it,** hard-linked into it by a condition (as
  package caches do), and of the store's logs here. Only directories are made writable.
- **A process a condition left running brought the copy back after it was removed,** for good. What a
  condition started is stopped with it.
- **`nv trust` printed a command's control characters as they were:** a terminal showed another
  command than the one that would run. They are escaped, in what a taking prints as well.
- **One file that could not be read was "cp failed".** The message is `cp`'s own.

**What was found on reading the fixes.**

- **A workspace named with a line end and a hash in it had its `nv.toml` run unread.** Where a file
  came from is noted on one line and what was here before on the next, and the name of the other
  directory was written as it is. That second line became what lets a file run in this very round.
- **A pipe named as a copy left behind was waited on,** and so was one put where a file had just been
  looked at. Neither is.
- **Of what a condition left running, each in a session of its own, eight levels were stopped.** All
  are now, and what starts others faster than that is an error after five seconds.
- **Notes over 4 MB of what the other had taken were written and then not read.** They are read up to
  64 MB, and refused before anything is run beyond that.

**Decided, and not changed.** The model had what is taken out by hand and not committed so as meant,
and the first reviewer had it as lost work. It is taken again, and said (`docs/agents.md`).

`tools/take-random.py` goes further since: half of its seeds are beside Git, with commits made by Git
and `git reset --hard`, and workspaces are removed and forked again under their names. That found
one more: **a checkpoint of a commit Git had made was in no line of the log,** only in its mark, and
so counted as newer than what was taken after it, and as nothing the two had in common. Its 96 seeds
of 40 steps (1,160 takings, 67 more killed on the way) find nothing now, nor do the third reviewer's
tester's (some 30 seeds of about 1,000 steps), and three runs of the race with an editor lost none of
4,899 saves.

**The second pass.** Two reviewers who had not seen the first were given what it had left (6277a87),
one for whether the merge is right, with a model of versions of its own as the oracle, and one for
what it can lose or leave behind. They had 22 findings, and seven of them lost or misplaced work with
exit 0. The merge had been worked out per pair of workspaces, from the last taking between them, with
a rule for each case met so far; each of the first reviewer's cases was one more. It is worked out
from the versions of each file now (`src/versions.rs`): which were made on top of which, by whose
state, commit or taking, over both workspaces and what they had taken in. The two are merged from
the latest versions both are on top of, as Git finds a merge base among commits. Where it is not
known which version a state had, it is taken to know less: that ends in a refusal, not in work gone.

What was wrong before, of the merge:

- **The refusal's own advice lost work.** Copied by hand as it says to, taken, and gone back from:
  what the other had written was then taken for this writer's to remove, out of the other's files.
- **Two takings of a file, and a `nv restore` to between them,** or a `git checkout` of the file and an
  edit before nv looked: the second taking counted as in, and what it had brought was taken out of
  its writer's files.
- **A file recorded, removed and made again** was removed where the other had taken the removal in.
- **What was taken out on purpose came back:** with `nv restore` to before the last checkpoint, with
  `git reset --hard`, and by a commit on top of one that had come by Git.
- **Refused where nobody disagreed:** after a taking of a removal, after a commit that had come both
  by Git and by a taking, after going back and forth again, with three writers in a row, and for an
  empty directory where a file was to come.

And of the rest:

- **After a kill, a file made here under the name of one still to come was taken for this writer's
  answer to it,** and replaced the other's own at their next taking. Where anything the taking was to
  write was changed since the kill, what it had written is put back, and it is taken anew.
- **After a kill and a commit made with Git, every command but `status` was refused** until a file in
  `.nv` was removed by hand. The taking is given up, said, and the next brings the rest.
- **A link in `.nv` where nv keeps its notes was followed,** and what lay beyond it removed: every
  file there named by 64 hex digits. It is refused.
- **The other's log and its note of where it stands were read whole, whatever their size,** and a
  pipe put in their place between the look and the open was waited on for half an hour.
- **A copy whose last note had gone when it was killed stayed for good,** as empty directories.
- **A taking stopped by an error half-way did not say that it was half-way.**
- **What a program writes through a file it had open is lost from when the file is replaced,** and
  not only after the taking has ended, as was written. It is written so now (`docs/limitations.md`).

The first reviewer's tester was corrected where its model was wrong (it had one's own work, gone back
from, as lost) and run against each version of the fix. It found a dozen more on the way, some of the
new graph's own and some older; the ones of note:

- **The same work recorded by two writers within a second was one state,** and the one's removal of it
  removed the other's. A state is known by when it was recorded, too.
- **Two lines side by side, of which one was out again, counted as in.**
- **A workspace gone back to a snapshot with the files of its last checkpoint was refused as gone
  back,** also after the checkpoint it was told to run.
- **Settled by copying over a commit of Git's, then `git reset --hard`:** the other's line counted as
  in, though this writer's own stood in its place, and was replaced by it at the other's next taking.
- **A commit gone back to with `nv restore` was taken for a private state,** and a file made here
  since was removed as one the other had removed.
- **Every file of the tree was noted at each taking on top of a first commit:** 14 MB at 20,000
  files, and a taking with nothing new took 430 ms for 15. No tester sees that; measuring did.

After the last fix, with new seeds: two writers, some 21,700 commands beside Git and without it, no
work lost and none brought back but where the documentation says so, and one refusal where nobody
disagreed. Three writers, 21,500 commands, one more such refusal. What the earlier seeds had with three
and still have is in `docs/limitations.md`: a third writer's work that comes to one by Git and to the
other by a taking. `tools/take-random.py`, 24 new seeds of 40 steps, finds nothing. Each of these is held by a test in
`tests/take.rs` that failed before, but for the race with a pipe and the two about removing the copy,
where the reviewer's scripts were run again.

**The third pass.** Three reviewers who had seen neither, given b9ad6af: one read the code that
merges and wrote a reproduction for each doubt, one wrote a random tester with a model of lines,
files, links and modes under every command of Git's a writer uses, and one killed, raced and forged.
They had 29 findings. The graph of versions said rightly which version was made on top of which, and
that was not enough: **a file as it was before a taking is on top of the taking, and so counted as a
removal of what had come in.** Nothing asked whether anybody had meant one.

A taking now asks it of each change of this workspace's that no commit of both has
(`src/warrant.rs`). It goes only where the other wrote it, or committed without it, or had it and put
something new in its place. Otherwise it stays and is named, or the two are merged from their last
common commit instead, and refused if they meet. What lost work before:

- **A `git stash`, `git checkout -- <file>` or `nv restore` by the one, after going on with what had
  come in, took it out of its writer's files** at their next taking. So did a switch to a branch that
  never had it, and a fork that began from the commit.
- **A line both files have many times (`}`, an empty one) counted as the other's being in,** so that a
  taking put back was "in already".
- **What was copied to settle a refusal, and then gone back from,** went from its writer's files.
- **What had been given up here and was then committed by the other did not come again.**
- **A line that its writer took out stayed with a third,** and came back from there.
- **A taking killed half-way was not finished where the other workspace was gone since;** the files
  stayed half one and half the other. It is finished from what was recorded.
- **One taking in some thirty failed while a build was writing,** as "cp failed". The copy is made
  again, up to four times, and then says why.
- **What a killed command had left in `.nv/writing` came into every copy,** and was said to be work
  saved there.
- **What a third workspace had was known only where a fork's store is the same files under a second
  name,** as it is on Linux without clones, where all of this was tried. On macOS its states are in
  neither store: work was refused, or put back, that had come by way of a third, and four tests
  failed in CI. Its tree is read from the note of the taking now, and `NV_COPY_STORE` has the tests
  and `tools/take-random.py` make on Linux what a fork is there.
- **A file that could not be removed, its directory made read-only while the taking wrote, was noted
  as removed,** and was one put back at the next look. It is an error now, and finished later.
- **A link put in the place of an empty directory as it made way was followed,** and empty directories
  beyond it removed.
- **A long chain of notes in the other's `.nv` exhausted the stack.** It is followed to a depth.
- **A thousand states of one large file took 4.7 s with nothing new there.** See
  [Performance](performance.md).

The first versions of this rule were too careful, and the testers said so: a link or a binary its
writer went on with was refused, a line put back after a committed removal was removed, a file gone
back to as committed was held for its own writer's, and `tools/take-random.py` failed in one seed of a
hundred, most of them a workspace removed and forked again under its name, whose log is another's. Each
was fixed, with a test.

In the last runs `tools/take-random.py`, 1,440 new seeds of 40 steps (some 17,600 takings, 1,150 more
killed), finds nothing. In the 720 that had found those it finds one, a refusal, which the binary from before
has too. The code reader's tester, 36 seeds, finds nothing. Of the second reviewer's, 48 seeds of
100 steps, 40 pass: the 14 without Git, and 26 of 34 with it. Two of the eight stop on an error of the
tester's own. In the other six a taking is refused, or something stays or comes again that the model
has gone, as after a `git reset` below a commit; none loses a writer's own work, and the binary from
before does not pass those seeds either.

Not fixed, and written down (`docs/limitations.md`): an amended or reset commit does not say that
something is to go; a line put in and then rewritten with its neighbours by the other, and a path that
was a file, a directory and a file again, are refused; a removal is not settled by copying.

`nv take` stays outside the safe range: the rule is that a review finds nothing that loses work, and
none of the three was that.

**What the third pass left open.** Its one new failure among the second reviewer's seeds, and what a
reader of the pull request had pointed at, gone through one by one. Each of these was fixed with a test
that failed first:

- **A checkpoint taken in, gone back from and taken in again within a second was noted once.** The two
  states have one id, which has whole seconds in it, and the second taking was not written down: what
  went with it looked like something this writer had taken out, and what its own writer did next was
  "in already". A taking is told by where in the log it is, too. That was the failure.
- **What a fork began with, uncommitted, and put back was "in already",** with nothing of it there. It
  comes again, as what was taken in does.
- **A workspace that recorded while another read it was read half before and half after.** Its log said
  a state it did not yet stand on, and it was noted as one gone back from that. Nothing was found that
  this lost. It is read again.
- **Two takings into one workspace at once: the one that ended first let go of the other's note,** and
  a line taken in then and changed by its writer since could meet itself.
- **A tracked file in a directory that could not be looked in was taken for one that is gone,** while
  the files were written. It is an error, and the taking is finished later.
- **What was kept of a file saved while the files were written was not said where a later file stopped
  the taking.** The same for `nv git` commands that write files.
- A note of a taking with no tree to be read is no note, where it was one of a state with no files; and
  `HEAD` of the other's repository is followed to a branch in it only.
- **A line that came by a merge of Git's and was committed out again came back,** where nv had looked
  at neither: the file was as nv had last seen it, and the commits between were not asked. The same the
  other way: its own writer's commit without it was "in already" where the other had it. What the
  commits between changed is asked about now. Found by making the failing seeds smaller.

Of 40 of the second reviewer's seeds with Git and stashes, 25 pass, and 24 with the binary from before.
Sixteen failing ones, of these and others, were made smaller. Twelve still have a `git switch`, a
`git reset` or an amended commit among their few steps, which say nothing of the line that is gone with
them (`docs/limitations.md`); not each was followed to its end. Two are errors of the tester's own, one
has its model behind what was taken, and one is refused as the same lines changed in both.
`tools/take-random.py`, 240 new seeds and some 2,900 takings, finds nothing.

Read once more after it was merged, three of these held less than they said:

- **What a taking under way had noted was kept for as long as the command that tidied up may run,**
  which says nothing of the other: with a short `NV_TIMEOUT` there, or a clock set forward, it was
  removed. A taking holds `.nv/takings` until its note is written, and nothing is removed while one does.
- **`nv restore` said in the log where it went, and then worked out where that stands.** It is said last,
  right before the workspace is there, so that what another reads in between is short.
- **`HEAD` of the other's repository was held to a name in it, and a link of that name was followed
  out of it.** What a link leads to has to be in the repository too.

## The open issues, gone through

No round of review: the known problems written down as issues, taken one by one with two testers.
`tools/missing-content.py` now holds every failure to say why (mizchi/newvcs#51) and has `nv verify`
read each workspace's store after each step (mizchi/newvcs#54): 13 seeds of 40 to 60 steps, a
quarter to a third of the commands killed and of the answers lost, found nothing in nv.
`tools/stops.py` is new (mizchi/newvcs#52): two writers of the same lines, killed and unheard, and at
every sync that stops, each way out that is documented is tried on a copy of the workspace. It found
the first four below in its first eight seeds, and nothing in the 13 seeds of 40 steps after them
(101 stops, each left in three ways). Each was fixed with a test that failed first.

- **A sync that stopped after a push that never arrived could not be left.** `restore before-sync`
  was refused until `nv push` heard back, and `nv push` was refused until the files were settled, or
  `restore before-sync` run. The push and the sync now ask what became of the earlier one before they
  refuse, and withdraw it where it never landed.
- **Asking could never succeed through a server that takes a request at its word.** The withdrawal
  was a POST with no body and no length, which such a server takes for one whose body is to come, and
  refuses. It says it has none (`Content-Length: 0`). The refusal went unsaid, too, and is said now.
- **Beside Git, a commit settled to nothing was advised a `git commit` that Git refuses as empty.**
  `nv commit` gives the way `nv push` gives, a `git rebase --onto` that drops it.
- **That rebase was refused with another file changed and not committed.** It is given with
  `--autostash`.
- **A CRLF file saved just before a sync was left out of the merge** and said to have been "saved here
  while the sync wrote" (mizchi/newvcs#59). Where the file's time was too late to be sure of, its bytes
  on disk were compared with what the store has, which is LF. Every time, 25 of 25, on tmpfs. A sync
  now reads each file as it would be recorded.
- **A link's commit had its changes in an order of its own** (mizchi/newvcs#67), as had one made of a
  rename taken apart by a sync, and a snapshot of paths reported in another order: another nv id for
  the same Git commit. All are in the order of a walk of the trees.
- **A fork that pushed what its parent had pushed was told it had pushed it**
  (mizchi/newvcs#85). The server says it gave the answer before.
- **`tools/merge-cst` made two merges that lost something** (mizchi/newvcs#65): an item one side moved
  and the other changed stayed as it was where it had been moved to, beside the changed one; and a
  comment ran into the statement before it. Both are conflicts now, left to the text merge. 30,000
  random merges of each kind made neither.
- **`nv git`**: `blame -L` takes several ranges, patterns and a function's name (mizchi/newvcs#60);
  `ls-tree` says what Git says of what is not there (mizchi/newvcs#58); a Git with a prefix of its own
  has its system files read (mizchi/newvcs#65); and where names fold, `add` passes over a name in
  other letters, as Git does (mizchi/newvcs#64, checked by a test that runs on macOS).
- **The index's log grew without end where the same paths changed** (found measuring
  mizchi/newvcs#57 again): 44 MB beside an index of 1.6 MB, read whole by every command. It is
  written again once it is mostly repetition (see [Performance](performance.md)). And a log written
  again since a process read it is appended to at its own end, not at the place noted before.
- **`ls-tree -r` took twice what Git takes** since every name read was folded to be compared with
  `.gitmodules`: 21.8 ms, now 15.6.
