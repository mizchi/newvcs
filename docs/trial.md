# Trying nv: the safe range

nv is reviewed in rounds by people and testers that did not write it ([what they
found](review-history.md)). Some of what it does has gone round after round with nothing
lost; some of it is newer, and the reviews still find ways to lose work there. The safe
range is the first part. Turned on, nv refuses the rest before it writes anything, so a
trial stays where losing work has not been seen.

## Turning it on

```bash
nv safe on
```

That is for this user, in every workspace: it leaves a file `nv/safe` in the user's
configuration directory (`$XDG_CONFIG_HOME`, or `~/.config`). `nv safe off` takes it away,
and `nv safe` says how it stands. `NV_SAFE=1` or `NV_SAFE=0` says it for one command, or for
a shell, whatever the file says; give it to the agents of a trial in their environment.

A command refused is refused with exit 2, "is outside the safe range", and nothing done.

## What is in it

- A whole checkout or clone, and `nv adopt` of a Git repository's directory.
- Recording and going back: `snapshot`, the hook and the watcher, `mark`, `since`,
  `restore`, `before-sync`.
- Committing and publishing: `commit`, `rebuild` and `publish` of the workspace's own commits,
  `nv git` and Git itself beside nv.
- Writers at once: `push`, `sync` and `fetch` against one server, many workspaces on one store,
  and `fork` of a workspace whose commits are all pushed.
- Looking at anything, links included (`nv links` without `--update`).

## What is outside it, and why

| Refused | Why |
| --- | --- |
| A clone or checkout of some directories of the tree (a view), and `commit`, `sync`, `push`, `publish`, `rebuild`, `restore` in a view made before | the forty-third and forty-fourth rounds lost work there: a line of `nv.links` dropped at a sync |
| `nv link`, `nv unlink`, `nv links --update` | the same rounds: a directory left on the ref with its line gone, a link's commit forgotten |
| `nv take` | new: each of the three passes of its review found work lost with exit 0 (hundred and second round), the third in what a `git stash`, `git checkout` or `nv restore` by one writer did to the other's files. Each finding has a test or is written down in [Limitations](limitations.md); the rule for the range is a review that finds nothing that loses work, and there has been none |
| `nv restore` (`before-sync` and `pushed` included) where line endings are converted, or were when something was recorded: `core.autocrlf` or `core.eol=crlf` set, or a `text`, `eol`, `crlf`, `working-tree-encoding`, `filter` or `ident` rule in any attributes file Git reads (the `.gitattributes` of any directory the index has, `.git/info/attributes`, the user's and the system's) | the forty-fourth to forty-sixth rounds found states that gave back other bytes than the disk had (CRLF made LF; a state recorded under a rule and restored after the rule was gone). Recording and committing there are in the range; going back is Git's (`git restore`, `git stash`). A workspace notes, in `.nv/converted-once`, that it recorded something while the configuration or a rule at the top converted (by any command that records a state: `snapshot`, `mark`, `commit`, the hook, the watcher, `checkpoint`, a restore's kept state, and `adopt`, whose first state is the files Git wrote); from then on its restores are refused |
| A store put back from a copy, or cut, under workspaces that committed or synced since | not refused, since nothing tells it apart before the store is opened: the workspace falls back to the newest commit its log names that the store still has and stops the command once, saying so. What a sync wrote since is then on disk as the workspace's own change, and a commit of it takes back what others did (sixty-sixth round). A machine that goes down does not do this: a commit is durable before anything names it |
| `nv fork` of a workspace with commits not pushed | the fork and its parent then share commits that either can make again (`rebuild`); a removal the other made on top of them was lost (forty-fourth round). Push first, then fork |

What those rounds found is fixed, each with a test. The range stays where it is until the
reviews have gone over it again with nothing found.

What is not refused, and is outside the range all the same: `nv git` in a view made before
the range was turned on, and a restore in a workspace where only a `.gitattributes` below the
top converted line endings when something was recorded, and no longer does (the note is
written from the top rules and the configuration; a rule below the top is looked at only when
the restore runs). The note is written only with the range on: a workspace that recorded
before it was turned on is not known to have converted. Until a conversion is noted, each
state recorded with the range on reads Git's configuration and the attributes files at the top
and outside the tree once: the hook after a tool wrote a file took 4.4 ms at least against 4.2
without it (hyperfine, 300 runs, 10,000 files beside Git, a 4-core VM under a load of 4); with
the range off nothing is read.

## How far it has been tried

Rounds 39 to 42 found no lost work. The forty-third found a sync that dropped work on
commits made again; the forty-fourth found views and links losing lines of `nv.links`, a fork
losing a removal, and a restore that kept a file's line endings in name only. All of it is
fixed. The forty-fifth, the first kept to the range, found one more state that gave back LF
for CRLF, beside Git with `core.autocrlf=true`; it is fixed, and going back where line endings
are converted is now outside the range. The forty-sixth found, inside the range, staging of
`nv git` that `--recorded` did not see, a state recorded under a conversion rule and restored
after the rule was gone, a ready tree of the store left with some of its files by a kill, and a
killed restore that could not be finished; all of it is fixed. The forty-seventh found nothing
lost among many writers; beside Git, states recorded under a conversion by the hook, the
watcher, `checkpoint` and `adopt` that a restore gave back with other line endings; and a ready
tree of the store named before its tree was written, which stopped checkouts and `nv verify`
until something wrote it. Both are fixed. The forty-eighth found, seen once, a file of 17 MB
recorded as its first 6 MB because it was read while one long write to it went on, and taken as
unchanged after; beside Git, a restore during a merge Git had stopped in, which the next commit
turned into a revert of the other branch. Both are fixed, with a killed clone that nothing said
was unfinished and a `verify` that took an append for damage, and the count starts again from
the forty-ninth. The forty-ninth lost nothing, but among many writers a commit was pushed
without its own version of a file a sync had held out, the version living on only in the
writer's log; beside Git, a restore during a squash merge, and a file Git stopped tracking
published again. All are fixed, and the forty-ninth is not counted as clean. The fiftieth lost
nothing either, but among many writers a sync left a workspace whose every push was refused,
and a commit went out without its own version of a file again; beside Git, a file Git stopped
tracking was published by other ways in; and the promotion of candidates (#98) let a policy
taken back and given again pass candidates it had stopped. All are fixed, and the fiftieth is
not counted as clean. The fifty-first lost a reported edit beside Git, to a file Git's index had
and a rule of what is left out matched; it found checkouts at once taking each other's tree
away, a killed commit that the workspace did not stand on, a restore that could not write one
file naming nothing it kept, and a check of a candidate that ran its code with a key that could
promote. All are fixed, and the fifty-first is not counted as clean. The fifty-second lost
work beside Git: a file Git took away and a writer wrote again before nv followed was in no
state, and a reset took it. It found a checkout that amended a ref's first commit and could not
push again, a restore cut short that could not be finished over a name that is not UTF-8, and a
check run by root whose candidate could read the checker's key. All are fixed, and the
fifty-second is not counted as clean. The fifty-third lost work beside Git again: a second
reported write to a file Git had stopped tracking was in no state, and a switch took it. It
found a restore that put a sync's markers back without holding the next sync, `restore pushed`
setting aside a commit another workspace on the store had published, a file only others may
run recorded as executable, and checks whose candidates were given the checker's environment
or could write over each other's tree. All are fixed, and the fifty-third is not counted as
clean. The fifty-fourth lost work three times: beside Git, a write nobody named to a file Git
had stopped tracking (a shell command's, or one made while the watcher was down) was in no
state, and a reset took it; between writers, `restore ~1` after a soft reset below another
writer's push went to files from before it, and the next commit took the push off the ref;
and a commit pushed by a checkout of the same store, then made again without a line, left the
line on the ref. It found a mark named like the start of an id, and checks whose candidates
could outlive them, read the repository's clone, or stop the check unsaid, and a checker's
key that could be made a supervisor's. All are fixed, and the fifty-fourth is not counted as
clean. The fifty-fifth lost work between writers: `restore` to a mark of the workspace's own
pushed commit, after a soft reset below another writer's push and a commit made again, went to
files from before that push, and the next push took it off the ref. It found a restore cut
short twice whose finish took a directory of the state's files for a file gone, so that a
commit went out without them; `--tracked` finishes that passed over a directory made a link,
or an untracked file beside a tracked one of the same name in another case; and on the server,
declarations that made a push cost what was declared, and a label taken for the server's own.
All are fixed, and the fifty-fifth is not counted as clean. The fifty-sixth lost work twice: beside
Git, what was written in a directory where Git had let go of a file of that name was left out;
and a link a writer made where a directory stood, while a restore ran, was taken away and was
in no state. It found edits beside Git that a commit left out (one that kept the size and the
second, one outside a sparse definition), a name that is not UTF-8 committed and then refused by
every push, and on the server a promotion of any length and a push whose cost followed the depth
of its paths. All are fixed, and the fifty-sixth is not counted as clean. The fifty-seventh lost
work between writers: a checkout of the same store that switched to a branch the other had moved
took the other's commits for its own and its push took back what the ref had on them; and a push
not heard back from, then made again, undid the one that had landed. It lost work under a writer
saving while nv wrote: a restore finishing one cut short, and a sync, wrote over a file saved
or made unreadable meanwhile. It found an amend of a pushed commit below the tip, pushes during
a move cut short, and beside Git, edits a commit took from Git's index where Git was told to
trust it; and on the server, a union merge whose cost was the square of its paths. All are fixed
but a message that names less than it took back, and the fifty-seventh is not counted as clean.
The fifty-eighth lost work once, between writers: `nv git merge` of the ref's commits fetched
with `nv git fetch` took them for the workspace's own, and the next sync took back a removal the
ref had on them. It found a fork that left a file made while it copied out of what was
recorded there, an undo of a sync held over a file it could not read, and on the server, the
server's own key granted as a repository's. All are fixed, and the fifty-eighth is not counted
as clean.
The fifty-ninth lost work three ways. Between writers, the ref's commits were still taken for the
workspace's own: by `nv git reset --hard origin/main` after a fetch, by a merge or reset onto a
branch of another workspace of the same store, and beside Git by Git's own `git pull`, which
makes a merge nv then put back on top of a revert the ref had since; a later sync or rebuild took
back what the ref had on them. A restore and a sync wrote over what another process wrote to a
file in the milliseconds between their look at it and the rename. And with no Git beside it, a
change to the user's global excludes was not a reason to look again, so a file newly left out was
published. It also found sync and push going on inside a merge that stopped, a fork that skipped
the safe range's refusal after a raw `git commit`, `nv verify` writing a store's tables, and on
the server, a union-merged push sent eight times at once landing eight times. Those are fixed;
the server's limits on what one value may hold (32 MiB of events, notes and signed copies over a
few megabytes) are written down, and the fifty-ninth is not counted as clean.
The sixtieth lost work three ways. Between writers, a branch made at the ref's commits
(`nv git switch -c t origin/main`) still took them for the workspace's own, and a restore to a
state from before the last sync went ahead after a reset below another's push; either way a later
push took back what the other had removed. And a restore, a sync and `nv git reset --hard` with no
Git beside it took away what a writer put at a path between their look and their rename: a file
saved as editors save, a file made, a link, a change of mode. Beside Git, a sync merged an edit
Git was told to leave alone and took the flag off, so the next commit published it. All are
fixed, files are now exchanged with what is at the path, and the sixtieth is not counted as clean.
The sixty-first lost work in new windows of the same kind. A fork went back to a state its
parent recorded before the fork, below what the parent had pushed since, and its next commit took
the parent's line off the ref. Beside Git, a sync that wrote both versions of a file renamed over
an editor's save, and one during which Git switched branches moved the new branch to the ref. And
what a restore exchanged out of a path was swept away when the restore was killed. All are
fixed, what is exchanged out and not kept is moved to `.nv/aside`, and the sixty-first is not
counted as clean.
The sixty-second lost work in the same windows, one step further. A Git commit made while a sync
wrote put the workspace's uncommitted edits of other files back as Git's commit had them. Saves a
restore took out were lost with the disk full, under a process number that came round, where
`.nv/aside` could not be made, and in two races between writers. And the refusal of a fork of
commits not pushed was got past by a commit kept on another branch and by one made while the fork
started. All are fixed, and the sixty-second is not counted as clean.
The sixty-third found the windows of commands that finish what a kill cut short, and of Git
committing while a restore wrote: saves written over, and files left as a revert of what Git's
commit stood on. A fork took its parent's commit not pushed by a merge, a restore, a push sent
again and a stopped merge settled. All are fixed or refused, and the sixty-third is not counted
as clean.
The sixty-fourth lost work where a command finishing what a kill cut short met a move of Git's: a
Git commit made while, or after, an undo of a sync was finished held the undo's half-written
files, and the next push took the other writer's work off the ref; and a finishing sync went past
a directory left out where the ref brought a file. A fork's report of a path under a directory
made a file left the file out, and a workspace moved while files were placed had them placed
in what was put at its path. All are fixed, and the sixty-fourth is not counted as clean.
The sixty-fifth lost work where the workspace moved under a command: Git, running a hook of
`nv commit`, lost the path of nv's index and committed an empty tree, which nv published; a
workspace swapped with its own fork while a commit read its files had the commit recorded in the
fork; and a link put where a directory was had a restore write through it. A blob replaced with `git replace`
had nv publish the replacement under the commit's Git id. All are fixed (the first on Linux
only), and the sixty-fifth is not counted as clean. The sixty-sixth lost work five ways: beside
Git, a file Git stopped tracking was published again where a `.gitignore` line negated a rule for
it, or where Git had added and dropped it in commits nv had not followed one by one; among many
writers, `restore` to a snapshot after a hard reset below what was pushed brought back another
writer's removal, and a fork made while its workspace was swapped with another pushed the other's
work away; and an edit was taken as unchanged on a file system that keeps whole seconds, or
when made, its time put back, while a restore went on writing other files. All are fixed, and
the sixty-sixth is not counted as clean. The sixty-seventh lost work four ways, all on a file
system that keeps whole seconds: Git's index written twice in the second nv looked came back as
the index nv had read, so that a sync wrote over what was staged and a commit took in what was
staged while it prepared; a file written in place in the second a restore or a sync looked at it
was taken as it was looked at; and a file whose change time alone fell on the second was taken as
unchanged after an edit with its time put back. All are fixed, and the sixty-seventh is not
counted as clean.
The sixty-eighth lost work once, beside Git: a Git commit made while `nv restore` wrote the
files of a state was reverted by the next `nv commit`, which published the state's files over
it. It is fixed, and the sixty-eighth is not counted as clean.
The sixty-ninth lost work twice, beside Git: an amend or a reset back made while a sync wrote left
the ref's change as the workspace's own, and a Git move made while `restore before-sync` went back
over the workspace's own commit published a revert of another writer's work. Both are fixed, and
the sixty-ninth is not counted as clean.
The seventieth lost work four times: a Git operation stopped during `restore before-sync` and
concluded later, a restore past a sync opened by a refused push, an `nv git` look cut short
between the index and the workspace file, and an append on a full disk that cut what another
workspace on the store had written. All are fixed, and the seventieth is not counted as clean.
The seventy-first lost work twice: a Git merge stopped while `nv restore` wrote, whose note the
next look removed, and a sync that stopped or was undone after a reset below what an earlier
sync brought, which wrote down a place below that sync and opened a restore past it. Both are
fixed, and the seventy-first is not counted as clean.
The seventy-second lost work five times: a later edit of a file a restore wrote in a merge's
window, a series of Git's (two cherry-picks, `am -3` of two) whose second step stopped while a
restore or a sync wrote, a restore killed in such a window, a `git rebase` copy of another
writer's synced commit that took back its revert, and an edit after a settling committed apart
folded under it. All are fixed, and the seventy-second is not counted as clean.
The seventy-third lost work three times: a `restore before-sync` in the window of a series of
Git's whose second step had staged a file, a link of the ref's removed after a sync was killed,
and a link pointed elsewhere after a kill where the ref brought a directory. All are fixed, and
the seventy-third is not counted as clean.

Inside the range, the last random testers ran, among others:

- beside Git, against plain Git in a twin directory: about 275 seeds and 68,800 steps, 1,861
  kills of nv, 302 of Git and 257 of the watcher, and 50,693 comparisons (the fifty-fifth
  round);
- snapshots, restores, checkouts and forks: 606 seeds, about 438,900 commands, 19,803 kills and
  23,935 restores, and 606 commits' Git ids checked against Git's (the fifty-fifth round), and
  688 seeds, about 506,000 commands, with commands paused for a writer to act (the fifty-sixth);
- many writers on one server: about 59 seeds, 153,000 commands, 3,417 kills and 19,755 pushes,
  with amends, soft resets, declarations and provenance (the fifty-fifth round), and 177 seeds,
  175,500 commands, 5,441 kills and 16,990 pushes landed (the fifty-sixth), and 272 seeds and
  21 runs of writers at once, about 213,000 commands, 2,730 kills and 16,023 pushes landed (the
  fifty-seventh);
- the server given its address alone: about 200,000 requests to 160 repositories, against a
  model of each (the promotion of candidates included).

## Keep Git as where the work lives

A trial is safest beside a Git repository that stays the one people push to: `nv adopt` it,
let the agents record and commit with nv, and push with Git. Git's history is Git's own;
what nv adds is recorded in `.nv` and can be taken out again with `nv adopt <dir> --undo`.
The server in `server/` is a part of the trial, not a place to keep the only copy.

What a trial finds is worth most as a script that does it again: [review history](review-history.md)
shows the form.
