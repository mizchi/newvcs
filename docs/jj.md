# nv and Jujutsu

Both record work without being told to, and both keep Git as the format
others read. They start from different questions. Jujutsu (jj) asks how
one person rewrites history comfortably. nv asks how many writers, agents
above all, record often and publish without waiting for each other. What is
said of jj here is of jj 0.36, the version measured in
[performance](performance.md); jj moves fast, and some of it may have
changed.

## Following changes without being told

| | jj | nv |
| --- | --- | --- |
| What the work in progress is | A commit (`@`), rewritten as the files change; it has a change id that stays the same through rewrites | A snapshot, private to the workspace: not a commit, not in `nv git log`, never sent to Git or a server |
| When the files are looked at | At the start of every jj command, by walking the tree (or asking watchman, when configured) | When a writer reports what it wrote (`nv record`, `nv hook`, `--recorded`), when the watcher sees a write, or by a walk (`status`, a snapshot with nothing reported) |
| What a recording costs | A walk: 149–158 ms on oxc and lean4 | The files reported: 6.9–7.1 ms there, 1.9 ms at 100,000 files |
| What a commit is | Describing `@` and starting a new one (`jj commit`, `jj new`) | `nv commit`: the snapshots since the last commit published as one commit |
| Going back | `jj undo`, `jj op restore`: the operation log, repository-wide | `nv restore <dir> <state>` to a snapshot, a mark (`green`), `~N`, `pushed` or `before-sync`, which first records what is on disk |

The idea is shared: the working copy is always recorded, so nothing typed is
lost for lack of a command. The difference is what the record is. In jj
the working copy is a commit, and everything that rewrites commits applies
to it. In nv it is not: a snapshot is kept apart from history, so that an
agent recording hundreds of times between commits does not make history
noisy, and publishing stays a separate, deliberate step. And jj finds
changes by looking, while nv is told by the writer what it wrote, which is
what keeps recording at the cost of what changed, not of the tree.

## Many writers

| | jj | nv |
| --- | --- | --- |
| Workspaces on one store | `jj workspace add` | `nv fork` (a clone of the files on disk, build output included) and checkouts of a shared store |
| Two writers on one branch | Each pushes with Git; the second is rejected, fetches, rebases and pushes again | The server takes both if they touched different paths, and rebases; the client does not retry |
| Concurrent operations on one store | The operation log takes both, and divergence is resolved later | Appends to the store take in what others appended, then write; one writer at a time in a workspace |
| Part of the tree | Sparse patterns (`jj sparse`); the store still holds every commit's trees | A directory can be checked out, worked in and committed from without the rest being present |

## Conflicts

jj records a conflict in the commit. A rebase always succeeds, the commits
that conflict say so, and the descendants are rebased along with whatever
resolves them. A conflict can sit in history until somebody resolves it.

nv does not. A sync that meets the same lines changed on both sides writes
both versions into the file, between markers, and leaves that file out of
the commit it puts on the ref's tip. Nothing moves while a file is
unsettled: no other sync and no push, until an edit and a commit settle it
or `nv restore <dir> before-sync` undoes the sync. A conflict never reaches
the ref, a server or Git.

What first-class conflicts would take in nv:

- A commit would have to be able to say "this path is in conflict between
  these versions" without leaving Git's format. jj does this by writing
  the sides of the conflict as trees of its own, and handing Git a tree
  that holds them. nv's commits are already
  its own (a commit is its parents and the paths it changed, and the Git
  commit is derived), so the place for it exists, but every Git id nv
  derives from such a commit would be of a commit Git does not know is in
  conflict.
- The server would have to refuse, or keep apart, a push whose commits
  carry a conflict, so that no other writer's sync brings one in unasked.
- Rebasing on top of a conflict (jj's reason for having them) is done on
  the server in nv, path by path. It refuses rather than records a
  conflict, and the writer whose push was refused merges in its own sync.

That keeps one property nv holds now: what is on a ref has no conflict in
it. Whether to give it up is the question first-class conflicts ask.

## Beside Git

Both can share a directory with Git (jj calls it colocated). jj imports
Git's refs at the start of each command and exports its own at the end.
nv takes Git's moves in before any command that builds on where the
workspace stands, and a commit published there is made by Git, from the
files, so that Git's hooks and rules are the ones that apply. Neither
needs Git to be told about it.
