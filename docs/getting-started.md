# Getting started

A walk through nv for someone who has used Git and not nv: build it, bring
a Git repository in, work in a workspace, push to a local server from two
workspaces, settle a clash, and go back.

Every command below was run as written, on Linux, in a scratch directory,
and the output shown is what it printed. Ids, times and the author will
differ for you. Read the warning at the top of the [README](../README.md)
first: nv is a prototype, so try it on a throwaway copy.

## Build nv

You need stable Rust (1.85 or later) and Git on the path
([`CONTRIBUTING.md`](../CONTRIBUTING.md#what-you-need) has the rest). From
the top of the repository:

```bash
cargo build --release
```

The binary is `target/release/nv`; put it on your `PATH`. The release
build is linked whole, so it is slow from clean: 6 minutes 31 seconds
here, in a fresh copy of the repository. `nv --version` says it is
there, `nv help` lists the everyday commands, `nv help all` every one,
and `nv help <command>` one.

## Start with nothing

`nv git init` starts a workspace with no Git beside it and a store of its
own inside it (`.nv/store`); in it, `nv git` answers Git's commands
itself:

```bash
nv git init -q -b main fresh
cd fresh
printf '# Fresh\n' > README.md
nv commit . "First commit"
nv git log --oneline
cd ..
```

```
85fa7c5ca1fbd2d2373d0b05911c94da50c392034b6e0b0a2de782a650bdf9f1 in 5 ms
af115cd First commit
```

The rest of this page starts from a Git repository instead, which is
where most projects are.

## Bring in a Git repository

A project that is a Git repository already is either imported, its
history copied into a store of nv's, or adopted in place. Here is a toy
one:

```bash
git init -q -b main hello
cd hello
printf '# Hello\n\nA toy project.\n' > README.md
printf 'def greet(name):\n    return "Hello, " + name\n' > greet.py
git add .
git commit -qm "First commit"
git log --oneline
cd ..
```

```
e733af4 First commit
```

### Import it into a store

A store holds objects for any number of workspaces. `nv import` copies
the history in and checks that every commit gives back the id Git gave it:

```bash
nv import hello store
```

```
imported 1 commits and 2 blobs (0 commits were already there) in 43 ms
store: 4 objects (0 as deltas), 0.0 MB raw, 0.0 MB in the segment, 0.0 MB of git ids, 0.0 MB of derived roots
  full blobs          2 objects       0.0 MB raw      0.0 MB stored
  delta blobs         0 objects       0.0 MB raw      0.0 MB stored
  trees               1 objects       0.0 MB raw      0.0 MB stored
  commits             1 objects       0.0 MB raw      0.0 MB stored
git ids reproduced: 1 of 1
a workspace of it: nv checkout store HEAD <dir>
```

The Git repository is left as it was. The store names what was imported
`HEAD`, and by the branch the repository was on (`main`).

### Make a workspace

A workspace is a directory of files checked out of a store. Name the
commit to check out by a ref of the store (`HEAD`, `main`), or by a full
40-digit Git id or a full nv id:

```bash
nv checkout store HEAD alice
```

```
2 files, 0.0 MB, 2 blobs read from the store, in 39 ms
```

Short ids (`e733af4`) are not taken here: `nv checkout store e733af4
<dir>` says ``unknown revision `e733af4`: a commit is named by a ref of
the store (HEAD, main), or by its id in full, Git's (40 digits) or nv's
(64)`` and writes nothing. Inside the workspace, `nv git` answers Git's everyday commands
from the store:

```bash
cd alice
nv git log --oneline
```

```
e733af4 First commit
```

The workspace has a `.nv` directory and no `.git`. A path given to `nv`
commands may be the workspace's top or any directory inside it; the
examples use `.`.

### Or adopt it in place

To keep using Git and have nv follow it, adopt the repository instead. Git
stays as it was; nv keeps its own state in `.nv`. From the directory
that holds `hello`:

```bash
git clone -q hello hello-nv
cd hello-nv
nv adopt .
echo "Run it with python3." >> README.md
nv commit . "Say how to run it"
git log --oneline
```

```
adopted: on main, 2 files, 0 that differ from the commit
585693bde2078a9cf2487d21c26a692195c19a5c in 265 ms
585693b Say how to run it
e733af4 First commit
```

An `nv commit` there is made by Git, from the files, so it is in
`git log` and prints Git's id (in a workspace of a store it prints nv's,
below). A commit Git makes on its own is taken in the next time nv is
used: `nv check .` says who moved, and `nv reconcile .` takes it in at
once. [Git](git.md) has the details. The rest of this page is in the
imported workspace, `alice` (`cd ../alice`).

## Edit, snapshot, commit

Change a file and ask what changed:

```bash
printf 'def greet(name):\n    return "Hello, " + name + "!"\n\n\ndef farewell(name):\n    return "Goodbye, " + name\n' > greet.py
nv status .
```

```
M greet.py
looked at 2 files, read 1, in 0.3 ms
```

A snapshot records what is on disk as a state only this workspace sees.
It costs about a millisecond, so record as often as you like:

```bash
nv snapshot .
```

```
a6141452e852e9207dd368ec57c290642bf42eef1cb7c269c718ba5134441667 in 0.7 ms
```

`nv status` compares the files with the last commit, recorded or not, so
after the snapshot it still lists `greet.py`, and says on standard error
that it is recorded and waits only to be published:

```
M greet.py
looked at 2 files, read 1, in 0.9 ms
nv: 1 of these are recorded in snapshots and not yet published: `nv commit` publishes them
```

`nv status . --unrecorded` lists only what no snapshot has yet, here
nothing: it is how to see that a watcher or a hook kept up.

To see what the next commit holds, ask against `base` (the last commit),
or as Git would:

```bash
nv since . base
nv git diff
```

```
M greet.py
diff --git a/greet.py b/greet.py
index d282150..c0cf041 100644
--- a/greet.py
+++ b/greet.py
@@ -1,2 +1,6 @@
 def greet(name):
-    return "Hello, " + name
+    return "Hello, " + name + "!"
+
+
+def farewell(name):
+    return "Goodbye, " + name
```

`nv commit` publishes everything since the last commit as one commit.
There is no staging: it takes what is on disk, new files included, and
records first, so a snapshot before it is not needed:

```bash
nv commit . "Add farewell"
nv git log --oneline
```

```
5663ef4b31e9d06e4da641df35d96158b959897ba8e2776288022cc48ab15131 in 88 ms
e3e5045 Add farewell
e733af4 First commit
```

The long id `nv commit` prints is nv's own (BLAKE3); `e3e5045` is the
same commit's Git id. `nv pending .` shows both. The author and committer
come from Git's configuration (`user.name`, `user.email`), even though no
Git repository is involved.

A new file is committed without being added. `nv status` calls it `A`
while `nv git status` calls it untracked, as Git would before `git add`:

```bash
printf 'from greet import greet\n\nprint(greet("world"))\n' > main.py
nv status .
nv git status --short
nv commit . "Add a script that greets the world"
```

```
A main.py
looked at 3 files, read 1, in 0.3 ms
?? main.py
4740bd06396ca356c044936aa1463b31442e03b69a172111c2ea1871877ffc27 in 99 ms
```

A writer that changes files all day can leave recording to a watcher,
which snapshots whatever is written:

```bash
nv watch . --start
nv watch . --status
```

```
watched by process 7857
watched by process 7857
```

`nv watch . --stop` ends it, and answers `stopped the watcher (process <pid>); not watched`.
[Writers that change files all day](agents.md) has the watcher, the hook
for agents, and checkpoints.

## A local server

Workspaces exchange commits through a server: a Cloudflare Worker that
runs locally. As in [`CONTRIBUTING.md`](../CONTRIBUTING.md#the-server),
from the top of the repository:

```bash
cd server && pnpm install
pnpm dev -- --port 8799
```

`pnpm dev` stays in the foreground, so give it a terminal of its own. It
gives the local server the key `local-dev-key-not-a-secret`, and every nv
command that talks to it needs a key. For one shell:

```bash
export NV_TOKEN=local-dev-key-not-a-secret
```

The examples on this page used a server started this way and left
running. A repository on the server is
`http://localhost:8799/<owner>/<name>`; it comes into being with the
first push. [The server](server.md) says how to give others keys of
their own (`nv grant`, `nv key`).

## Push and sync between two workspaces

Back in the directory that holds `alice`, point it at a ref and push.
`nv pending` lists what a push would send:

```bash
cd ..
nv remote alice http://localhost:8799/dog/hello-walk-b main
nv pending alice
nv push alice
```

```
`alice` follows `main` on http://localhost:8799/dog/hello-walk-b: `nv sync` catches up with it, `nv push` publishes to it
  1  git e3e5045  nv 5663ef4b31e9  Add farewell  (conditions not run on it)
       M greet.py
  2  git d102f3f  nv 4740bd06396c  Add a script that greets the world  (conditions not run on it)
       A main.py
pushed 2 commits: 2 as they were, 0 put on a newer tip; `main` on http://localhost:8799/dog/hello-walk-b is now at d102f3f
`main` was given the 1 commit of history this workspace stands on first, which the server did not have as they are (from Git, from another repository, or pushed before and put on a newer tip there): a ref begins on a commit the repository has, or on nothing, and `nv clone` takes it whole
4 file contents sent; nothing else came from the ref in 332 ms
```

The commit imported from Git went first, with its two files: a ref begins
on a commit the server has, or on nothing. (Since the thirty-second
round; before, the ref began on top of the imported commit, and `nv
clone` was refused. The push's last three lines, and the clone's, are
from a run of the same steps against a local `cf dev`, with this page's
ids put back.) So anyone can take the ref from the server alone:

```bash
nv clone http://localhost:8799/dog/hello-walk-b main carol
```

```
caught up 3 commits: 3 files written, 0 removed, 4 contents fetched, 0 changes outside the view left alone into carol in 85 ms
```

A writer of one directory takes that directory alone. Given paths after
the directory to make, `nv clone` makes a workspace of them and fetches
the contents of nothing else: in a tree with a `docs/` directory,
`nv clone <url> main dan docs` makes `dan` of `docs/` alone, and the line
it prints counts the rest as "changes outside the view left alone". It
commits, syncs and pushes from there as any workspace does. (This toy
project has no directories; `tests/remote.rs`,
`a_clone_of_one_directory_fetches_nothing_else_and_pushes_from_there`,
runs the steps.)

A workspace of a store that has the history joins the ref without
fetching it. The second workspace, `bob`, is checked out of the store
and synced:

```bash
nv checkout store HEAD bob
nv remote bob http://localhost:8799/dog/hello-walk-b main
nv sync bob
```

```
2 files, 0.0 MB, 0 blobs read from the store, in 9 ms
`bob` follows `main` on http://localhost:8799/dog/hello-walk-b: `nv sync` catches up with it, `nv push` publishes to it
caught up 2 commits: 2 files written, 0 removed, 0 contents fetched, 0 changes outside the view left alone in 1042 ms
```

### A clash, and how it is settled

Now both change the same line. `alice` pushes first:

```bash
sed -i 's/"Goodbye, "/"See you, "/' alice/greet.py
nv commit alice "Say see you"
nv push alice
sed -i 's/"Goodbye, "/"Farewell, "/' bob/greet.py
nv commit bob "Say farewell"
nv push bob
```

`bob`'s push is refused, with exit code 2, and nothing of it lands:

```
the push was refused: the ref took 1 commit since this workspace last saw it, and has changes to the same paths: greet.py.
`nv sync` brings them in and merges them with yours where they merge as text, and names any that do not; then push again
```

`nv sync` brings in `alice`'s commit and puts `bob`'s on top of it. Where
the same lines changed, it leaves both versions in the file and exits
with 1:

```bash
nv sync bob
```

```
caught up 1 commit: 0 files written, 0 removed, 0 contents fetched, 0 changes outside the view left alone
your commit is now on top of commits that change the same files: Say see you. Its message was written before them: what it says of what was there may not hold (`nv rebuild` writes it again)
both sides changed the same lines of: greet.py
Each holds both versions between <<<<<<< and >>>>>>> markers, and each is left out of the commit put on the ref's tip. Edit them, then `nv commit <dir>` with no message: each commit of yours that changed them gets its own version of them, with what the settling brought in, and the last of them the settled one, each under its message (`nv pending` lists what each is held out of). Then `nv push`.
the workspace as it was before is kept: `nv restore <dir> before-sync` undoes this catching-up, files and all in 1060 ms
```

```bash
cat bob/greet.py
```

```
def greet(name):
    return "Hello, " + name + "!"


def farewell(name):
<<<<<<< yours
    return "Farewell, " + name
=======
    return "See you, " + name
>>>>>>> theirs
```

The commit `Say farewell` is now on `alice`'s, without its change to
`greet.py`: the file is held out of it until settled. Until then nothing
moves. `nv push bob` and `nv commit bob` both refuse, exit 2:

```
these still hold both versions between markers, from the last sync: greet.py
Edit them to what they should be and `nv commit`; or `nv restore <dir> before-sync` to undo that sync.
```

Edit the file to what it should be, and commit **with no message**. That
puts the settled file back into the commit it was held out of, under that
commit's message, rather than making a new one:

```bash
printf 'def greet(name):\n    return "Hello, " + name + "!"\n\n\ndef farewell(name):\n    return "Farewell, see you, " + name\n' > bob/greet.py
nv commit bob
nv push bob
```

```
d015a3e8fa441dce976f395143103589c51ac6bde203abce98b8a8fd430bd9df in 11 ms: the settling completes Say farewell, under its message, and what came after it is on top
pushed 1 commit: 1 as they were, 0 put on a newer tip; `main` on http://localhost:8799/dog/hello-walk-b is now at c9d6fba
1 file content sent; nothing else came from the ref in 235 ms
```

`nv pending` keeps a note on that commit until it is pushed, that its
message was written before `alice`'s change came under it; `nv rebuild`
writes the message again if it no longer holds, and the push does not
wait on it. `alice` then catches up:

```bash
nv sync alice
```

```
caught up 1 commit: 1 files written, 0 removed, 0 contents fetched, 0 changes outside the view left alone in 356 ms
```

If the edit was not committed when the clash came (`nv sync` with work
on disk), the markers are the same and the way out is too, except that
there is no commit to complete: `nv commit <dir> "<message>"` once it is
settled. If the merged result is simply `alice`'s version, there is
nothing to commit at all, and the next push or sync goes through.

To give up on a sync instead, files and all, go back to `before-sync`.
What the sync left on disk is kept, under the name `before-undo`:

```bash
nv restore <dir> before-sync
```

```
restored to 41afbc0314d2: 1 files written, 0 removed, in 88.8 ms; what was on disk is kept as 9dafed20d1dfadc4771f84f23726b34b0723e31b1775727bc0eca1fd1d5d5525 (`before-undo`)
```

The next `nv sync` brings the same clash back. `before-undo`, like any
state taken after the sync, stands on what the sync brought: `nv restore`
goes back to it only once `nv sync` has taken that in again, since its
files on the commits from before would be the other writers' work made
again as yours.

### Two pushes to different files both land

If they now commit to different files and both push, neither has to
sync first. The server puts the later push on top of the earlier
one, and the pusher catches up in the same command:

```bash
printf '\nRun it with `python3 main.py`.\n' >> alice/README.md
nv commit alice "Say how to run it"
printf 'from greet import farewell, greet\n\nprint(greet("world"))\nprint(farewell("world"))\n' > bob/main.py
nv commit bob "Say goodbye too"
nv push alice
nv push bob
```

```
93be2631e727c3df831999e44a00d6dc49cba10489eb8b6842ea994117a058bd in 54 ms
bb9da7fd521d2d748e1009cfa936e25a7ecb57f2a9ab65ff180b1ea3063439ca in 64 ms
pushed 1 commit: 1 as they were, 0 put on a newer tip; `main` on http://localhost:8799/dog/hello-walk-b is now at ec53351
1 file content sent; nothing else came from the ref in 1091 ms
pushed 1 commit: 0 as they were, 1 put on a newer tip (yours: b47156b); `main` on http://localhost:8799/dog/hello-walk-b is now at b47156b
1 file content sent; caught up 1 commit: 1 files written, 0 removed, 0 contents fetched, 0 changes outside the view left alone in 418 ms
```

`bob`'s commit has a new Git id (`b47156b`), since its parent changed.

## Go back

Every snapshot, commit, sync and restore is in the workspace's log,
`nv log .`, oldest first (the first column is the time, in UTC). Name a
state you may want again with `nv mark`:

```bash
cd alice
nv sync .
nv mark . working
echo 'print("oops")' > greet.py
rm main.py
nv since . working
nv restore . working
```

What the sync printed is left out here:

```
working is a9065863195f30461047d0d5f0ac0a611fe248cabd4fd480c8fa57ef81b95792
M greet.py
D main.py
restored to a9065863195f: 2 files written, 0 removed, in 234.2 ms; what was on disk is kept as 8af067ad154913ec94eaf28d47ae24768a405dd1e0fe8c7df129dbbf6422ef88
```

Nothing is lost by going back: what was on disk is recorded first, and
the id printed takes you there again (the start of an id is enough):

```bash
nv restore . 8af067
```

```
restored to 8af067ad1549: 1 files written, 1 removed, in 92.1 ms
```

The other names a state can have are `base` (the last commit),
`before-sync` (above), `pushed` (the ref as last seen) and `~N`. `~N`
counts the states the workspace recorded, newest first from `~0`; it
does not count restores or syncs, so it is not "N steps back" in
`nv log`. Right after the restore above, `~0` was the state with
`oops`, and `~1` a commit from before the last sync, which `restore`
refuses so as not to undo what others pushed:

```
that state is from before this workspace last caught up with its ref, or stands on commits the workspace is no longer on. Going back to its files would undo, in the next commit, what others pushed since.
To undo the last catching-up itself, files and all: nv restore <dir> before-sync
To see what that state had: nv since <dir> <state>
To have its files as they were, in a directory of their own: nv checkout /…/store 93be2631e727c3df831999e44a00d6dc49cba10489eb8b6842ea994117a058bd <new-dir>
```

Use a mark or a printed id when it matters which state you get.

## Where to go next

- [Trying nv: the safe range](trial.md): what to keep a trial to, and `nv safe on`.
- [Git](git.md): what `nv git` speaks, and `nv adopt` in full.
- [Writers that change files all day](agents.md): the hook, the watcher,
  checkpoints, `nv publish`.
- [The server](server.md): keys, and how pushes land at once.
- [Not done](limitations.md): what is missing or known to differ.
