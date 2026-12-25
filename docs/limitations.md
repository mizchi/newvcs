# Not done

- A machine that goes down loses the snapshots it had not synced: they
  are not made durable, so that recording often costs what it did. The
  workspace comes back on its last commit, with what is on disk as
  changes not committed; the states in between are gone, and `nv log` may
  list one the store lost (going there is refused). Where `nv git` answers
  for Git, what was staged is put back to the head's then. The first command after a restart
  looks at every tracked file once, since the index's times are of the
  boot before. On a file system that keeps no order between files (APFS
  without `F_FULLFSYNC`, which nv asks for), nv is checked by the model
  and the explorer only, not on the machine; and both take one crash, not
  a crash during the recovery from one.

- An argument that is not UTF-8 (a file name in another encoding) is
  refused, by `nv git` as by the rest, and beside a Git repository too,
  where Git itself would take it. Such a file in the tree is recorded
  and committed as it is; it cannot be named on a command line.

- On a file system that folds case, a file or directory renamed only in
  case with `mv` keeps its old name in nv's commits, as in Git's there;
  `nv git mv` renames a file, and refuses a directory (`git mv d D`), as
  Git does. A file new to nv is put under each directory as the index
  spells it, and one reported (`nv record`, a hook) is spelt as its
  directory lists it: that costs a listing of each directory on its way,
  for a reported file the index does not have, where the file system
  folds case and nowhere else.

- Git clones and fetches from the server (Git's smart HTTP, version 2 of
  its protocol: [comm.md](comm.md#through-git)), but does not push to it
  (`git-receive-pack` is not there): Git's commits reach the server
  through nv, by `nv adopt` and `nv push`. A pack it is sent holds no
  deltas, and the first fetch of a long history works its Git ids out in
  one request. Issues and pull requests are kept on a ref under the rule
  [`comm`](comm.md) and written with `nv issue` and `nv pr`; a pull
  request is merged only by promoting a candidate pinned for it, onto a
  ref under the rule `promoted`. `gh` speaks to the server as to GitHub Enterprise
  ([comm.md](comm.md#through-gh)) for issues and pull requests, a pull
  request's diff, commits and patches included (but not the patches of a
  binary file), and not for `gh issue status`, `gh pr status`,
  free-text search, a merge other than by promotion (squash, rebase, a
  message of its own) or anything that removes. Any key that may comment
  may close or label any issue, and edit only what it wrote: who opened
  one does not own it. REST's `raw_url`, `blob_url` and `contents_url` of
  a pull request's files are not answered, and a front that takes https
  and asks the server over http makes every URL the server writes http. A pull request's diff and patches
  read `.gitattributes` at the tip of its head, not a `diff` driver's
  `textconv` or `funcname`; and a merged one's are empty.

- A deployed server has not been measured, nor checked by anyone but its
  deployer: `tools/check-server.sh` is what a deployer runs
  ([Checking a deployment](server.md#checking-a-deployment)). Every number
  in [The server](server.md) is from `cf dev` or node's stand-in.

- The server checks a push against the spellings of the ref's paths it
  has kept since those checks were added: a ref older than them was not
  gone over. It knows the entries of a directory set whole one level
  down, not all the way. A ref that took a commit making a directory a
  file before round 18 may have lost that name's spelling, and takes a
  file spelt otherwise beside it. A server that sends one byte a second is cut
  off only by the command's own limit (30 minutes). A push behind the tip
  that sets a path under another spelling of one the ref changed since its
  base is refused as a conflict, even where the ref added that spelling after
  the base and removed it again, so that the commit's parent never had it:
  the sync after it has nothing to merge, and the push after that lands
  (eighty-seventh round).

- The commands of an `nv.toml` that arrives by a `sync` or a `clone` are
  held until `nv trust`; one that comes in through Git (`nv git clone`, a
  `git pull` beside Git) is not held, and runs as a `Makefile` would, for
  whoever works in the directory. Git runs nothing a repository brings.

- Beside Git, a `post-commit` hook does not see what it sees after
  `git commit` (thirtieth round). It is given nv's own index as
  `GIT_INDEX_FILE`, not `.git/index`, and runs while nv still holds Git's
  index lock and before Git's index is brought up to the commit: Git runs
  the hook inside its commit, and nv makes Git's index the commit's only
  once that commit has ended. A hook that stages into Git's own index
  (`unset GIT_INDEX_FILE; git add built.txt`) is refused by the lock, and
  its staging is lost; one that commits in another repository with the
  index it was given (`cd ../mirror && git add m && git commit`) fails
  there. What a hook stages in the index it was given is kept, and what
  it stages there of another repository's objects is taken back before
  that index becomes Git's. Doing as Git does would take staging nv's
  paths in Git's own index before a commit exists, which is what keeps a
  refused or killed commit from leaving Git's index changed, or running
  `post-commit` apart from Git's commit, which Git cannot be told to leave
  out.

- Publishing a commit beside Git is two to four times slower than
  `git commit` (on a generated tree of 17,000 files, after Git's index
  stopped being written twice, 55–59 ms against Git's 24–27: see
  "Publishing beside Git on a generated tree" in
  [performance](performance.md); the oxc numbers below are older than
  that change). On oxc as it is now (17,002 files, 22,530 commits; a
  4-core Linux VM, ext4, Git 2.43; medians of 25 runs), `nv commit
  --recorded` takes 90 to 94 ms, `--tracked` 150, where `git commit -qam`
  takes 39. Until the eleventh round's fixes `--recorded` took 143 to 147
  ms there: looking for a sync's markers before publishing walked the whole
  tree, whatever the look, and now it looks where the commit does. Taking
  Git's commit in asks Git once where it asked twice. `--tracked` still
  looks at every tracked file twice, once for the markers and once to
  record. What makes a killed or refused publishing leave Git's index alone
  costs the rest: a look at what the user has staged, an index of nv's
  own, a process of its own for the commit; six Git commands are run where
  `git commit` is one. `git status` with fsmonitor and the untracked cache
  is quicker than `nv status`, which has no equivalent of either.

  Where the time of one `nv commit --recorded` goes (#33; oxc of 17,540
  files, the same VM and Git, on tmpfs, signing off; one run timed inside
  the command, 68 ms of the 72 to 107 the command takes, where `git commit
  -qam` takes 30 to 41):

  | Step | ms |
  | --- | --- |
  | `git diff --cached`: what the user has staged | 5.1 |
  | The snapshot of what was reported | 3.5 |
  | Looking for files that are gone | 2.3 |
  | Copying Git's index to nv's own | 0.9 |
  | `git ls-files` | 4.4 |
  | `git add` of the changed paths, in nv's index | 18.1 |
  | The process that outlives the command, and its `git commit` | 28.2 |
  | Taking the commit in (`git log --raw`, `cat-file --batch`) | 4.8 |

  `--tracked` differs by its snapshot alone, 13.6 ms. Git's own commit is
  the 28; the 40 beside it are the invariants (the commit is Git's, made in
  an index that is not the user's, by a process a kill of the command does
  not reach). `git commit --include <paths>` in place of the `git add`
  would save about 13 ms, only where no path is new (Git includes what it
  tracks, and a new file has to be added first), and a `pre-commit` hook
  is then handed the lock of the index and not the index. Two ways of
  making one commit for a sixth of its time: not done.

- After a push that was not heard back from, `restore pushed`, `restore before-sync` and
  `nv git commit --amend` are refused until the workspace knows where it stands: a push that
  is answered, or a sync that finds the push's commits on the ref. A push that never reached
  the server is known only by pushing again, which sends it again as it was and hears whether
  it lands or is refused; a sync does not send it, and leaves the workspace unsure. A commit
  a sync made again on top of the ref is not one the push carried, and settles as any.
- `restore pushed` sets the commits made since the last push aside, and a mark made before it
  still names a state on top of them (as does one made before a reset): restoring that mark
  takes the workspace off the commits made after it was set back. They leave `nv pending`;
  the restore names each of them and the state that goes back to them, files and all. It is
  not refused: going back to what one marked is what was asked, and nothing is lost by it.
  Where a commit was pushed since, the workspace stays on it: the commits set aside come back
  as their files only, uncommitted on top of what was pushed, as a restore of any state from
  before that push does. What was published is not undone unless a commit of those files says
  so.
- Beside Git, `restore pushed` brings Git along to the ref as last seen, and restoring the
  state it set aside does not bring Git back: Git stays on the pushed commit, and the commits
  set aside come back as their files only, uncommitted on top of it. Where Git is is Git's to
  say, and nv moves it only to where the ref is. The commits are still Git's (`git reflog`
  names them, `HEAD@{1}` right after `restore pushed`): `git reset --soft <commit>` once the
  state is restored, or `git reset --hard <commit>` in its place, stands on them again. Where
  one of them was made again in place of a commit already pushed, the restore of that state is
  refused as one from before Git moved, and the same `git reset` is the way back.
- Beside Git, a `restore pushed` whose own move of Git's branch fails because the user moved
  the branch to the restore's target meanwhile: the next push or `reconcile` puts back the commit
  the restore went back over, as a change still uncommitted, and the next commit publishes it,
  saying so in its message (ninety-fourth round). Not done.
- Beside Git, a `git update-ref` of Git's branch and a commit made while `nv restore <dir>
  before-sync` places its files, with nothing killed: about one run in sixteen, the restore
  finishes without seeing Git moved, Git's commit holds what the restore wrote, and the next push
  publishes the revert of the ref's change (ninety-fifth round). Guarded, not closed: see below.
- Beside Git, a `git reset --soft` to a commit below and a commit made on it while `nv restore
  <dir> before-sync` places its files, with nothing killed: two moves of Git's in the restore's
  window, of which the restore takes in the first and writes its files on top, and the next commit
  publishes the revert of the ref's change. Seen twice in twelve runs under load by a reviewer,
  never in forty-eight runs here (ninety-sixth round). Guarded, not closed: see below.
- The guard for the two above, until their window is closed another way: while `nv restore
  <dir> before-sync` or `pushed` writes its files beside Git, nv holds Git's index lock
  (`.git/index.lock`), as `git pull` does, so a `git commit` (or anything else that writes Git's
  index: `git add`, a mixed `git reset`, `git stash`) made then is refused by Git itself before it
  does anything. `git update-ref` and `git reset --soft` still move the branch, and the restore
  notes that Git moved, as before. The cost: an nv killed while it holds the lock leaves it, saying
  it is nv's, and Git refuses to stage until the next command of nv's (`nv reconcile .`, or any
  that records or publishes) lets go of it. The guard is to come out once the window is closed
  (`colocated::hold_while_going_back`, and the test
  `beside_git_a_commit_while_a_going_back_writes_is_refused_by_git`).
- Beside Git, a `git commit` made while `nv restore <dir> before-sync` (or `pushed`) writes can
  hold the files as nv had written them, a revert of what Git's commit stands on. nv cannot
  rewrite Git's commit: it puts those files back on disk as they were where the two last agreed,
  and the next commit takes the revert back out, so Git's history has both. Git's commit made
  after such an undo was killed and before it was finished stops the undo instead, with every
  commit and push refused until `git reset --soft` to where the undo began (sixty-fourth round).
  Likewise a sync cut short, then the commit it stood on amended or rebased: nothing goes on until
  Git is put back where the sync began (`git reset --soft HEAD@{1}` right after the amend).
- Beside Git, a restore that finds Git moved (a commit, an amend, a reset) after it took Git's
  moves in and before it writes a file is refused, with nothing written: restore again, from
  where Git is now (ninety-third round). A restore cut short is finished as before.
- A sync cut short before it wrote the ref's version of a file, and that file then removed, is
  finished with the ref's version put back and named. Made a directory or a link instead, the
  writer's directory or link stands, on top of what arrived, is shown as a change not
  committed, and is named by the sync that finishes ("changed here while the sync was cut
  short"), even when that sync is itself killed and a later one finishes it; a commit of it
  takes the ref's change to the file with the file.
- Beside Git, a file saved in the moment after a sync (or a push catching up, `restore pushed`,
  `before-sync`) put the ref's version in place, and before it brought Git along, cannot be told
  from a save by an editor that had Git's version from before the sync open: it is merged as an
  edit of that version. Where the ref changed the same lines, the file is left with both versions
  to settle, though the save may have been made on top of the ref's; and a save of exactly the
  version from before the sync is taken for Git's own cleaning and put back as the ref has it
  (the version before is in Git's commit from before the sync). Nothing is lost either way, and
  the sync says which it did (hundredth round). Taking such a save for an edit on top of the
  ref's would write the ref's change away unsaid wherever the editor had the old version open.
- A directory made a link while a command writes files under it makes way for the directory,
  and the command keeps the link as it keeps anything put where it writes. The directory then
  holds what the workspace had there when it was last looked at, and what the command wrote; a
  file the link's own target had and the workspace did not is not in it (it is where the link
  led, which nv does not read). A file of it that cannot be written is named, and shown as gone
  (hundredth round).
- Where the ref made a directory a file or a link and the writer edited a file in it while a
  sync was cut short before it wrote, the sync that finishes leaves the writer's file standing
  and the ref's file unwritten, and names both: "the ref's d is not written while it stands:
  once it is gone, `nv git restore d` writes it". Removing the writer's file alone leaves the
  ref's file shown as removed here, and a commit would take it off the ref; nothing writes it on
  its own (seventy-seventh round).
- A sync killed in the instant after it put a file the ref added in place, and before it noted
  that it had, leaves no word that it wrote it. A writer who removes that file before the sync
  is finished gets it back as the ref has it, and the sync that finishes does not name it
  (seventy-sixth round). Nothing is lost: the file is the ref's, and removed again, it is removed.
- A merge Git made of commits the ref has (`git pull --no-rebase`, or `git merge` of a commit
  this workspace pushed and then made again) is refused by sync and push, with a reset to below
  it as the way out. The reset takes off the commits made after the merge as well: the refusal
  names them, and they are made again once the sync is done (with `git cherry-pick` beside Git;
  without Git, by hand from the state the reset keeps). So does it name the commits the merge
  brought in that the ref does not have, a commit of the workspace's own merged back by its id,
  with the way to bring them in again (`git cherry-pick`, or `nv git merge` and
  `nv push --flatten`), and the merge itself, for a conflict it settled (ninety-second round:
  the reset took them off unsaid). A commit this workspace, or another on the same store,
  pushed, made again since, and merged back is not kept by undoing the merge: the sync takes it
  back from the ref, as commits made again in place of one pushed do (seventy-sixth round).
- Beside Git, a `git revert -n` concluded by Git while a push caught up with the ref: following
  the advice to merge the commit nv kept aside (`nv-kept-*`) makes a merge of the ref's commits,
  and every sync and push after it is refused as one, with the reset below it as the way out
  (seventy-sixth round). Nothing is lost; the way there is longer than it has to be.
- A sync rebases a series of commits by what each changed, and the ref's change to a file
  meets the series' result for it. A commit that edited a file, followed by one that removed it,
  where the ref removed it too, gives no conflict: the edit is in no commit of the ref (it is in
  the workspace's log). The same holds line by line: a commit that changed a line, followed by
  one that put it back, where the ref changed that line, gives no conflict, and the line the
  first commit wrote is in no commit of the ref; the first commit goes out with the ref's line.
  Git's rebase stops on that commit. Where a commit's own version of a file the sync held out
  does not merge clean with what settled it, that commit is joined with the next, under both
  messages.
- A sync sees a move only where the file kept its content. A file the ref moved and edited in
  one commit, where a commit here removed it, is taken as the ref's removal and a new file: the
  sync goes on, the file under its new name, where Git's rebase stops on a rename/delete. The
  removal made here is kept at the old name, but the new name is not removed.
- The model in `formal/sync` is checked for two writers, one file of two lines and a ref of
  three commits. A bug that needs more than that is not ruled out by it.
- Two writers who each add a file whose names differ only in case do not
  both land: the server refuses the second push, naming the file the ref
  has, and the second writer's sync refuses too rather than make a
  commit no server takes. The way on is by hand: `nv restore <dir>
  pushed` sets the unpushed work aside, a sync takes in the ref, and the
  change is made again under another name. Nothing renames it for the
  writer.
- The server knows a writer by a key and by nothing else (["Who may read
  and who may write"](server.md#who-may-read-and-who-may-write)): no expiry, no limit on how much or how often a key
  may write, no record of which key pushed what, and one permission for
  all of a repository. A file with a sync's markers in it
  is refused by the client's commit and push whatever became of
  `.nv/conflicts` (mizchi/newvcs#28); the server does not look for them.
- Starting a ref on an older commit of another ref costs the tree once for
  each ref on its way that changed its paths since, and holds every
  repository's requests for that long ([server.md](server.md), fifty-eighth
  round: 19.6 s for a chain of 14 refs of 20,000 paths each changed
  whole). Nor is it only the tree: what the other ref changed below a path it moved since is
  replayed change by change, and a path's depth counts (eighty-third round: 7.5 s for a commit of
  3 files after 100,000 changes below a path made a file later; 17.7 s for 2,000 files at depth
  100; eighty-sixth round: 7.15 s for a commit of 2 files after 40,000 paths were added, which
  the commit never had), and a start refused with 400 pays it again. A key that may write can start such refs one after another. The
  server keeps no history of a ref's rows that would let it read a path
  at an older commit at once.
- The store is one segment. Bytes cut from its end take the commits written
  last with them, and every mark that named them, until `nv recover` puts
  them back from a copy `nv mirror` made: what was written after the last
  `nv mirror` is not in the copy, and nothing runs `nv mirror` on its own.
  A store written to after it was cut, and recovered, is no longer one its
  old copy is a copy of: `nv mirror` says so, and a new copy is made in
  another directory. The copy is on the same machine unless it is put
  elsewhere; the ready copies of files and trees are not in it.
- Dates in `GIT_AUTHOR_DATE` are read as ISO 8601, as RFC 2822 (as mail
  writes them), or as seconds and a zone; Git's looser forms ("yesterday",
  "Apr 7 2005") are not read, and a command given one says so.
- `nv export` of 20,876 commits to a bare Git repository took 185 s, before
  mizchi/newvcs#34; 300 commits of oxc now take 2.8 s where they took 9.6,
  and the whole history has not been exported again. It writes loose
  objects, one file each, and into a repository that has packs it asks Git
  about every object.
- A file of 4 GiB or more is refused. Recording a large file holds it
  twice in memory, and three times while a delta against the version
  before is made (3.1 and 3.2 GB for a file of 1.5 GB, where it was 6.1:
  mizchi/newvcs#36); a diff of a changed one holds both versions. A byte
  changed in a large file is stored as a delta (tried at 1.5 GB); a delta
  reaches back 2 GiB at most, so a larger file is stored whole again.
  The 4 GiB limit is decided to stand (mizchi/newvcs#36): lifting it
  changes the record every store is made of, for files this is not for.
- `roots.map`, `git.map` and the two index files of the store are derived
  and are read without a checksum. `nv verify` recomputes every commit's
  Git id and so finds a changed bit that changes one; a reviewer flipped
  bits in `roots.map` and `git.map` 130 times and `verify` passed 109 of
  them, without a wrong checkout or a wrong id coming of any. A whole
  tree's ready copy is cloned without being read; `nv verify` reads it,
  and the index kept with it. One that differs is taken away, which is the
  one thing `verify` writes: a ready copy is made again from the store when
  next needed, and is not the store (fifty-ninth round: `verify` of a
  fork's store, after the workspace it came from appended, rewrote the
  store's sorted tables as a command that appends does; it now keeps what
  it works out to itself, as the other looks do).
- A restore lets go of what `nv git` had staged at the paths it writes: the
  file is the state's after it, and what was staged of the file before is not
  what is there. What was staged elsewhere stays staged.
- A file under an `eol` or `text` rule of `.gitattributes` comes back from
  `restore` with the line endings it had when it was recorded, but only
  where it differs from the workspace in what it stores: one whose stored
  bytes are the same and whose line endings alone changed is left as it is.
  A sync or a switch writes it as the rule says. What a file's line
  endings were is known from the last time nv read it: one not read since
  the rules changed (`core.autocrlf` set after it was written, with the
  file untouched) comes back as the rules are now, as Git's checkout
  writes it.
- `nv checkout <store> <state> <dir>` writes each file as stored, as Git's
  checkout would: a file recorded with line endings Git converts
  (`core.autocrlf=input`, an `eol` or `text` rule) comes out with the
  stored ones, where `restore` in the workspace writes the bytes it was
  recorded from. Those bytes are in the store; which file they were is
  the workspace's note (`.nv/as-written`), not the store's, and a checkout
  is of a store. A restore refused because Git moved offers this checkout
  as the way to a state's files; for such a file, its line endings are
  the stored ones (forty-first round). Not done.
- Beside Git: on a file system that folds case, a rename that changes only
  the case of a name (`git mv a.txt A.txt`) is not published (where case is
  not folded, as on Linux ext4, it is: checked again on this build).
- In nv's own Git commands: writing 30,000 files in a switch took three
  times as long as Git, and now takes 790 to 900 ms where Git takes 430 to
  1,000 (mizchi/newvcs#34); the first switch to a commit never checked out
  takes 1.8 to 2.3 s, since each file's ready copy is made first.
- A client's merge commit is not pushed as one: `nv push <dir> --flatten`
  sends it as one commit on its first parent, with its message and its
  changes, and the commits of the line it merged are not in the ref's
  history (mizchi/newvcs#31). Merging that line again later starts from
  where the two parted, as after any squash. A ref's history stays one
  line of first parents, which is what lets the server put a push on a
  newer tip; the merges on it are a Git writer's, followed from Artifacts
  with the lines they merged kept beside it as side commits, and only the
  server's own key pushes them (`docs/artifacts.md`, step 5). Taking a
  client's merge the same way is not done: it would need its side
  commits' trees checked as the follower checks a Git writer's.
- A workspace follows one ref at a time, and takes nothing of another ref's
  with it when it is pointed at a second (`nv remote <dir> <url> <ref>`).
  Where its commits stand on commits it fetched from the ref it left that
  the new one does not have (another writer's, or the server's copies of
  its own), a sync or a push there is refused, naming them and the ways
  on: following the ref they came from again, or a workspace of the new
  ref (`nv clone`) with what is its own brought over as files. Carrying
  them would merge one ref into the other, and a ref takes a push as the
  pusher's own work; a sync would make them again on the tip as made here
  (twenty-ninth round). What a workspace made on what the new ref has goes
  there as usual, and back on a ref it left it stands where it last stood.
- A workspace publishes from one branch, the one Git (or, with no Git
  beside it, `nv git`) was on when it was joined to its ref; from another
  branch, or from none, `nv push` and `nv sync` are refused, and a branch
  has no ref of its own until `nv remote` joins the workspace to one from
  it (see "Sharing a directory with Git" in `docs/git.md`). A workspace
  does not follow two branches to two refs at once, nor switch refs as
  Git switches branches: `nv remote` is run again for each move.
- `nv checkout` writes into an empty directory or a new one, never over
  files: there is no checkout "in place".
- A workspace made by `nv checkout` of a snapshot (a state, a mark, what
  `restore pushed` set aside) stands on that snapshot as if it were a
  commit: `nv push` from it, after `nv remote`, publishes the snapshot
  under its message, "snapshot" (fifty-first round). Nothing is lost, but
  a snapshot is meant never to reach a server. Take the files from such a
  checkout into a workspace that stands on a commit and commit them there,
  rather than pushing from it.
- `nv git rm` and `nv git mv` refuse a path beyond a link (Git, forced,
  removes and moves what the link leads to). `nv git switch -c` and
  `reset --soft` refuse in the middle of a merge, as Git does.
- A server refuses names that differ only in case or composition, on any
  platform: a repository with `README` and `readme` cannot be pushed,
  though Git on Linux holds it. nv checks a tree for such names once,
  the first time it is checked out on a file system that folds them.
- A name that an earlier build recorded and this one holds no tree may
  have (`‥`, which folds to `..`, refused since the twenty-fifth round) is
  not taken back: a commit or tree with it is refused where it is decoded,
  so a state that has it cannot be checked out, and its removal cannot be
  recorded either, being a change to a path no tree may have. There is no
  migration, and no way on in nv for a history that has such a name; a
  Git history that has one is refused where it is imported, as a server
  refuses a push of it.
- Each request to a server is made on a new connection, and over https
  pays for TLS again ([Over a network](performance.md#over-a-network)): a
  connection kept for the next request would be read and written with no
  limit on how long the server may stay silent, as `ureq` 2 sets none on a
  connection it hands back. It costs little because there is rarely a
  second request: a push, a sync, a fetch and a clone are one request each
  (counted with `NV_TRACE_HTTP=1`), with small contents in the answer. A
  workspace's first push asks where the ref is first; a sync makes one
  more request for each file over 1 MB, and one for small contents that
  did not fit in the first answer's megabyte.
- A workspace with commits of its own and none of the ref's is not
  brought onto the ref by a sync: it is told to clone, and what it has
  is brought over as files.
- A repository takes over another's contents by naming their ids when it
  is handed a directory (`adopt/trees?from=`), which is the linking of a
  directory of another repository. The key that asks has to read the
  other repository; whoever may read it may take any content of it whose
  id they know, which is what reading it is.
- Names Windows cannot write are taken, by the server and the client, as
  Git on Linux takes them: a backslash, a drive letter (`C:x`), an NTFS
  stream (`a.txt:s`), a device name (`nul`, `aux.c`, `lpt1.txt`), a name
  that ends in a dot or is only dots and spaces. What is refused is a
  name Windows takes for `.git` or `.nv`, a name Windows takes for `..`
  (`.. `, or `..` as a part between backslashes: `..\x`, `x\..`), a name
  with an empty part between backslashes, which Windows takes for the
  root of the drive or another name (`\x`, `b\`, `a\\b`: Git on Linux
  takes them, and nv refuses them with Git's "invalid path", the
  twenty-seventh round), and a link at any name Windows takes for
  `.gitmodules`; a regular file named `.gitmodules` is taken. A checkout of such a tree on Windows is not
  tested (sixteenth round).
- The contents of `.gitmodules` and `.gitattributes` are held to Git's
  `fsck` where a commit sets them, on the server and on the client. A
  directory linked from another repository and set whole is checked for
  the names of what is below it, not for the contents of such files
  below it: the server would have to read each one at the push, and it
  reads only what a link below leads to (round 20).
- An attributes file is read as Git reads one from disk: a line of 2,048
  bytes or more, its line ending not counted, says nothing. Git reads one
  from a blob otherwise (it stops at a NUL, counts a CR, and does not
  skip a byte-order mark); where nv reads attributes from the tree
  rather than the disk, it reads them as from disk too. Of long lines,
  where the two ways differ only by a CR, the server refuses the file as
  `fsck` does; a NUL or a byte-order mark in an attributes file is still
  read the disk's way (round 20).
- The server takes a path of up to 1,024 bytes, counted from the top of
  the tree. A client counts from the top of the disk, as macOS does, and
  refuses a sync or a clone that would write a longer one: a workspace
  deep in the disk cannot take what one near its top pushed (seventeenth
  round). The server does not know where its clients are. `nv checkout`
  does not count so yet: into a directory 3,526 bytes deep, a tree with
  an 805-byte path is written and said done, and no command can then list
  the workspace (eighty-sixth round).
- A fetch that does not ask for compressed contents (`z=1`) gets them as
  they are, unpacked by the server: what it costs is what the answer
  holds, as a read of any content by itself is. What one push unpacks is
  bounded (["The server"](server.md), "What one request may be").
- A commit that gives a file mode 100664, or a submodule at the all-zero
  id, is taken, by the server and the client: Git's history has them,
  and every imported commit has to give back its Git id. `git fsck` of
  such a history warns (`--strict` says `nullSha1` as an error); a
  remote that refuses warnings refuses its export. A pull request's diff
  and patches show 100664 as Git does, as 100644, and a change of mode
  between the two as none (hundred and first round).
- A commit whose message holds a NUL is read from Git and cannot be
  pushed: Git's commit will not write one and its `fsck --strict` calls
  it `nulInCommit` (sixty-third round). Nor can one whose author or
  committer line Git's `fsck` calls an error (no name before the email,
  no date, a date past 2^63-1). The client refuses such a commit before
  it sends anything, by its Git id, and says what is wrong with it; a
  server refusing one names it by its nv id and its place in the push
  (hundred and first round: one sentence for all of them, naming none).
- Changes in another order, or a removal of a path the parent does not
  have, make a commit another nv id for the same Git commit; neither the
  server nor the client refuses them (seventeenth round). nv makes every
  commit in the order of a walk of the trees (mizchi/newvcs#67: a link's
  had the directory before `nv.links`, `vendor/lib` and then
  `nv.links`), but refs hold
  such commits from before, and one moved onto another tip keeps the
  order it was sent in, so the order cannot be required without making
  those histories unreadable. A removal of a path the parent lacks is a
  question of the parent's tree, which the server does not keep for every
  commit. Two such commits are never on one ref (both are children of one
  parent, and a ref is one line), so the harm is a Git id that names two
  nv commits of two refs.
- Handing a directory over (`adopt/trees`) costs about 10 ms for each
  content the repository lacks, with no limit on how many but the one on
  files: a directory handed over holds at most 4,194,304 files below it
  (`MAX_FILES` in `server/src/tree.ts`), as a push's directories do. One of
  37,000 entries ran past 30 s, without delaying other repositories
  (sixteenth round). Handed `from` another repository, the source is
  asked for each content the repository lacks, 16,384 ids to a call with
  others let in between, however many that is: a key that may only read
  the source has it look up as many ids in one request as the directory
  names (about 800,000 in four adoptions of 200,000 entries), where a
  read of it names 4,096 at most. That is what linking a directory is
  for, and a client hands a linked directory over in one request; four
  such adoptions at once on `cf dev` took about three times as long as
  without `from`, and an unrelated repository's `refs` waited 10–12 s
  against 3.5 s, all of `cf dev`'s objects being in one process
  (sixty-ninth round).
- A tree a server stored before the sixteenth round with a link named
  `gi7eba~1` (one of the short names Windows can give `.gitmodules`) is
  no longer decoded: a fetch of a directory that holds it
  (`fetch/trees`) fails, a client that hands such a directory over is
  refused, and a client refuses it where it arrives, as it refuses such a link in
  a new tree. Such a tree is one Git would not check out either; it is
  not rewritten in place, since the store is append-only.
- Names that differ only in case, in nv's own Git commands on a file
  system that does not tell them apart: `nv git add Src/Lib` takes the
  name as typed where Git takes nothing, and a rename that changes only
  the case, then `reset --soft`, is published as a removal.
- A reviewer of the ninth round once saw a killed push leave an
  uncommitted edit as a commit; 500 tries on a later build, and 520 rounds
  on this one (a new file and an edit uncommitted, the push killed at a
  random moment or at each of its kill points, another writer pushing
  between), did not make it happen again (mizchi/newvcs#27).
- Workspaces that share a store (a fork of an `nv checkout` workspace)
  share its branch names: a branch one of them moves is not one the other
  can commit on, and `nv git commit` there says so.
- A ref of a store is written under the store's `refs.lock`, held from
  the look at the ref to its write. An nv from before the lock takes none:
  a ref it makes stays (a ref is made only where the file system says
  there is none), but a ref it moves or removes between another's look
  and write is written over, as every ref could be before (a review of
  the thirty-first round's pull request). Where a second name for a file
  cannot be made (a file system with no hard links, or one whose rules
  refuse them, for any reason but that the name is taken), a ref is made by putting the
  file in its place under the lock alone, and one that an nv from before
  the lock made between the look and that write is written over too.
- A `pull` makes the tags its fetch takes before it says them, and takes
  them back where nv refuses its merge as not supported (exit 125). Killed
  between the two, it leaves them, as the fetch alone would have. A tag
  it cannot remove is said, and the pull ends with exit 128. A pull that
  fails as Git's would (a diverged `--ff-only`, exit 128) keeps the tags
  it fetched, as Git 2.43 does.
- A ref a `fetch` or `pull` cannot make because another is in its way
  (origin's `x/y` where `x` is here) is said in Git 2.43's words: `cannot
  lock ref` before the line of each, a tag's too, and the hint about
  `git remote prune` last, only where a ref in the way is loose to Git.
  Git 2.56 (macOS CI) says them first, in other words and not for a tag,
  with the hint where 2.43 had none; which refs are made, what is merged
  and the exit code are the same (case 159). Not done: nothing here has
  a Git that late to capture all it says.
- In nv's own Git commands: `reset --hard` refuses where an untracked
  file stands in the place of a tracked directory, or an untracked
  directory in the place of a tracked file (Git removes them).
- A refused `nv git` command can leave behind what nv keeps for itself:
  a cache of the index (`.nv/index.root`, `.nv/index.log`), contents a
  merge stored before it found the conflict it does not keep, the lock
  file, the store's `refs.lock`. The files, the index Git would see, the refs and the log are as
  they were (twentieth round). A merge stores nothing before its last
  refusal since the thirty-first round; a `pull` whose merge is refused
  keeps the commits and contents it fetched in the store, named by no
  ref (a review of the thirty-first round's pull request).
- `nv git merge` merges a file by Myers' diff, as `git merge-file` does;
  `git merge` takes the histogram diff, and between one random merge of
  short files in twenty and one in a hundred comes out otherwise
  (docs/git.md). The diff is not all of it: `git merge -Xdiff-algorithm=myers`
  can part from `git merge-file` on the same three files too, so that
  nv's conflict is `merge-file`'s and not `git merge`'s with either diff
  (twenty-seventh round, a base and a side without a newline at the
  end).
- `nv git reset --hard` and `switch` that write many files take 2.6 to 2.8
  times what Git's do (90 to 100 ms for 2,000 files on a 4-core VM): each
  file is exchanged with what is at its path and both are read, so that an
  edit saved meanwhile is kept ([Performance](performance.md)).
- Beside Git, restoring a state after `git reset --hard` to an older
  commit brings back, as changes on the commit Git is on, files the
  commits reset away had, as `git checkout <state> -- .` does there; if
  someone has removed one since, Git's next merge keeps it.
- A watcher sees a change to `.gitignore`, and then every file is looked
  at; a change to `.nv/exclude` it does not see. A hard link to a tracked
  file made from outside the workspace while a watcher runs, and written
  through, is not seen until a command looks at everything: the operating
  system tells a watcher of directories nothing of either (Linux; macOS
  not tried). One made before the watcher started, or inside the
  workspace, is.
- `nv fork` fails when the tree holds a file or directory that may not be
  read.
- A command given `--recorded` waits at most 2 s for a running watcher to
  say it has caught up, and up to 30 s for one it starts (less when the
  watcher ends as it starts); a watcher that does not answer, or one meant
  to run that cannot be started, is not believed, and the command looks
  at every file. `--tracked` waits for nobody: it looks at every file the
  index knows itself. A reported `.gitignore` or `.nv/exclude` makes the
  next look a look at everything, since what is left out changed.
- A file nv tracks that it may no longer read is kept in each new state
  as it was last recorded, and said on stderr; it is not taken for gone.
- A copy of the workspace made by something other than `nv fork` (`cp -a`)
  reads every file the first time it is looked at, as Git does in a copy:
  its index says nothing anybody brought up to date, and a file edited with
  its size and time put back is told apart only by the time it last
  changed, which a copy does not keep (fifteenth round: one copy in eight
  lost such an edit). A fork brings its index up to date before it copies,
  and trusts it.
- A command that only looks (`status`, `since`, `log`, `pending`,
  `check`) leaves the store (`.nv/store`, or the store a workspace
  names) byte for byte as it found it: what it works out from the store
  (the tree of a snapshot, a root, Git's id of an object, an index of the
  segment) stays with it and is worked out again by the next, which costs
  each such look what the snapshots since the last commit changed
  (thirty-first round: the first `nv status` after a snapshot appended
  its trees to `objects.seg` and `roots.map`; thirty-second round: after
  a snapshot back to a state seen before, whose trees the store had, it
  still appended the state's root to `roots.map`). `nv git status`,
  `nv git diff` and Git's other looks, said where no Git is beside the
  workspace, are not among them: to answer in Git's terms they set the
  snapshots aside (`folded`), which moves where the workspace stands, and
  write the trees they work out, as a command that records does. Beside
  Git, `nv git` is Git, and writes nothing of nv's. The one exception is what
  is taken in from elsewhere: `since`, which builds on where the
  workspace stands, takes Git's commits in where Git moved, as every
  command that builds does, and writes them as it goes, every few
  megabytes, as a command that records writes them, with what it worked
  out of them; where the store ends in a torn record, it writes nothing and
  leaves the end for a command that records to cut. Outside the store, a
  look may write what is the workspace's and not the store's, each of
  which can be worked out again: the lock file it holds the workspace
  with (`.nv/lock`, made empty the first time a command holds the
  workspace; locking it is how "one writer at a time" holds, and nothing
  is recorded in it), the times of files the index learnt by looking
  (`index.log`), what a file is as written against what was recorded of
  it under line endings Git converts (`as-written`, from which an entry a
  look found outlived is dropped), where the index was written
  (`index.root`), whether Git's index had anything staged, and what it had staged as
  removed (`git-nothing-staged`, `git-removals-staged`),
  and, under `nv git`, the note of snapshots set aside to show them as
  Git would (`folded`), which nv's own commands take up again.
  `since --recorded` starts a watcher that should be running. None of it
  is a state, a change or a ref. "Writes what it found after it has let
  go" is about what a look says (`docs/safety.md`): it is written once the
  workspace is let go of; these notes are written while it is held, as
  the one writer.
- Going back over 10,000 changed files of 100,000 took 3.5 s where
  `git checkout` took 1.4 (on a Mac); on a Linux VM it now takes 580 to 610
  ms where Git takes 325 to 345 (mizchi/newvcs#34). With 100,000 small
  files the store's ready copies take 517 MB where `.git` is 16 MB.
  Beside Git, on a 4-core Linux VM under load (forty-fourth round),
  `restore . base` over 10,000 edited files of 20,000 took 1,675 ms, and
  once 4,003, where `git checkout -- .` took 786 and 465; over 1,000, 420
  ms against 86. Most of it is one `fdatasync` for each file written
  ([safety](safety.md)), which Git does not make.
- A checkout killed half-way leaves a directory that is not a workspace.
  The next checkout of the same commit into it finishes it; one of
  another commit, or one that finds a file there that is not the
  commit's, refuses and says which.
- A linked worktree of Git's (`git worktree add`, whose `.git` is a file)
  is not adopted: `nv adopt` there refuses and says so. The main worktree
  is adopted, and `nv fork` of it is the second working copy. A linked
  worktree made inside an adopted directory is, as to Git, a repository
  of its own there, and nv leaves its files alone.
- Beside Git, a submodule's pointer is not nv's to publish: after a commit
  inside a submodule `nv commit` says there is nothing to commit, and
  `git commit` is what records it.
- Beside Git, the store is inside the working tree (`.nv/`), kept from
  Git by a line of `.git/info/exclude` and by being, to Git, a repository
  of its own (`.nv/.git`): once that is there, `git clean -fdx` and
  `git stash --all` leave it, but `git clean -ffdx` removes it, and with
  it every snapshot and mark. `git clean -ffdx -e .nv` keeps it.
  In a clean directory, `git stash push --all` then says `Ignoring path
  .nv/` and saves an entry with nothing in it, where Git alone says
  "No local changes to save": the next `git stash pop` pops that empty
  entry, and the one under it stays in the list (thirty-seventh round).
  `.nv/.git` is made by `nv adopt`, and in a directory adopted before nv
  did this, by the next command that follows Git; until then, or where it
  could not be made (making it is not a reason for a command to fail),
  `git clean -fdx` and `git stash --all` remove `.nv/` too. The same
  repository makes `git add -f .` and `git add -f -A` refuse
  (`'.nv/' does not have a commit checked out`) and stage nothing, where
  Git alone stages every ignored file; without it they would stage the
  store. `git add -f <file>` is unaffected. A tool that
  removes untracked directories without asking Git removes it with every
  snapshot and mark; nothing of nv's can stop it, and the store is not
  moved out of the directory for it.
- Beside Git, a `git reset --soft` takes no lock that nv can hold. Made
  while `nv commit` prepares, after nv copied Git's index and before Git
  makes the commit, it puts nv's commit on the commit HEAD was reset to,
  and what the reset left staged goes into nv's commit with nv's change,
  as it would go into a `git commit` the user started just after the
  reset. The commit is nv's all the same, and Git's index is brought up to
  it (`formal/colocated/conformance/reset-soft-limit.sh`).
- Beside Git, a file whose removal the user staged while it is still on
  disk (`git rm --cached`, or after `git reset --soft`) is not published
  by `nv commit`, which names it and fails when nothing else is to be
  published, until the user stages it again or commits the removal. One
  Git's rules leave out is the exception: its removal is published with
  the rest, also when it is all there is, and the file stays on disk.
- In a workspace with no Git beside it, `nv git` reads the user's Git
  configuration for who they are (`author.*` and `committer.*` over
  `user.*`), what to leave out (`core.excludesFile`), line endings
  (`core.autocrlf`, `core.eol`), the first branch's name, aliases,
  `core.hooksPath`, `commit.cleanup`, `merge.ff`, `pull.ff` and
  `pull.rebase` set false, `merge.suppressDest`, `core.commentChar` or
  `core.commentString` (a string of any length, as Git 2.45 and later take
  it: in the message a stopped merge leaves, with a scissors line under
  `commit.cleanup=scissors`, and in what `tag -a -m` strips),
  and of what is printed `core.quotePath`, `diff.noprefix`, `status.short`,
  `status.branch`, `status.showUntrackedFiles=no`, `advice.statusHints`,
  `status.displayCommentPrefix`, `diff.context`, `diff.interHunkContext`,
  `merge.stat` (and its older name `merge.diffstat`; `compact` is refused), `advice.implicitIdentity`
  and the names `.mailmap` and `mailmap.file` give (in `log`, `show` and
  `blame`; `log.mailmap` false turns them off);
  `core.fileMode` only from the environment, as
  the repository's own file, where Git writes it true, says over the
  user's. It reads the configuration as Git's own parser does, and dies
  of what Git dies of (a line it cannot read, a value missing where Git
  needs one, an include too deep, a bad `GIT_CONFIG_COUNT` or
  `GIT_CONFIG_PARAMETERS`) with Git's message and exit 128, before the
  command does anything; a merge driver set without a value is died of
  where Git dies of it, when the merge first merges a content. An identity
  is made up only where Git makes one up (none for the other side when
  `author.*` or `committer.*` is set), and a name or message that is not
  UTF-8 is taken as Latin-1, with Git's warning. `GIT_CEILING_DIRECTORIES`
  is read. Configuration that changes what Git commits, or whether it
  does, and that nv does not speak, refuses a command it bears on (exit
  125, nothing changed): `commit.gpgSign` (a commit, a merge that makes
  one), `tag.gpgSign` (a tag made), `tag.forceSignAnnotated` (a tag made
  with `-m` and without `-a`), `core.ignoreCase` true on a file system that
  tells case apart (any command that looks at the files), `i18n.commitEncoding` other than
  UTF-8, `merge.log` or `merge.summary` and `merge.conflictStyle` other
  than `merge` (a merge that makes a commit or stops), `merge.verifySignatures`
  (a merge or pull), `commit.cleanup=verbatim` or `strip` with a comment
  character Git chooses (`auto`), `pull.rebase` or `branch.<name>.rebase`
  set to rebase (a pull without `--no-rebase`), `merge.autoStash` (a
  merge with changes to set aside), and `core.symlinks` false
  (any command that looks at or writes the files; beside Git, where Git
  answers, nv's own commands are not refused: a link Git wrote as a file
  that holds its target is listed by `nv status` as changed for as long as
  the setting stands, and no `nv commit` publishes it, as Git finds
  nothing to commit; fifty-eighth round). So does configuration
  that changes what Git prints, where it would: `diff.renames`,
  `status.renames` or `merge.renames` other than true, `diff.mnemonicPrefix`,
  `core.abbrev` other than `auto`, `log.abbrevCommit` and `format.pretty`
  (a log or show without a format), `log.decorate` other than `auto` or
  off, `log.date`, `log.showRoot` false, `diff.statGraphWidth`,
  `diff.statNameWidth`, `diff.orderFile`, `log.follow` (a log or show of
  one file), `mailmap.blob`, `color.ui`, `color.diff`, `color.status` or
  `color.branch` set to `always`, `tag.sort` and `branch.sort` other than
  `refname`, `column.ui`, `column.branch`, `column.tag` and `column.status`
  set to lay out in columns (a listing, or a status with untracked files),
  `status.showUntrackedFiles` other than `no` and `normal`, and
  `diff.external`; and so do the
  variables `GIT_INDEX_FILE` (a command that reads or writes the index),
  `GIT_LITERAL_PATHSPECS` and `GIT_NOGLOB_PATHSPECS` (a path with a
  pattern's characters in it), `GIT_ICASE_PATHSPECS` (any path),
  `GIT_DIFF_OPTS` (a patch), `GIT_EXTERNAL_DIFF` (`diff`) and
  `GIT_PAGER_IN_USE` (what Git colours or decorates for its pager). nv's
  own commands that make a commit are refused under `commit.gpgSign` and
  `i18n.commitEncoding` as `git commit` is, with exit 2, before anything
  is recorded: `nv commit` (before its conditions run), `nv checkpoint`
  under `[commit] each` (and the runner behind writes, which says why it
  did not commit where `nv pending --wait` sends one to read it),
  `nv rebuild` and `nv publish`. Beside Git, `nv commit` and a checkpoint
  are Git's commits, which Git signs; `nv rebuild` and `nv publish`, whose
  commits are nv's there too, are refused (thirty-second round's review,
  mizchi/newvcs#94: `nv commit` made the commit unsigned that
  `nv git commit` refused, and `nv push` published it). A commit made
  before the setting is not made again signed: a sync puts it on the
  ref's tip as it was. Git's
  warning of a `.gitattributes` line whose name is no attribute's is not
  printed. An alias is expanded as Git expands one (its words,
  another alias, a line for the shell after `!`), from what `nv git config
  alias.<name>` set or else from the user's configuration, and never in
  place of a command of Git's own (#37). It runs no hooks: where
  `core.hooksPath` names a directory with a hook Git would run for the
  command, the command is refused and says which, since a commit nobody
  checked is not `git commit`; `--no-verify` leaves out what it leaves
  out for Git, and `nv git config core.hooksPath /dev/null` says none is
  to be run in the workspace. nv's own commands (`nv commit`, `nv push`)
  are not Git's and run none. `nv git config` shows only what was set
  through it.
- `nv git reset --hard <commit>` refuses where an untracked file stands in
  the way of one the commit has; Git writes over it. Some of Git's hint
  lines and a few messages are worded differently (the exit codes are
  Git's). `nv git add` takes patterns as Git matches them without magic
  (`*`, `?`, `[...]`, across directories, from the directory the command
  is run in); `:(glob)`, `:!` and the other magic, a pattern that steps
  up (`../*.c`) and patterns for the other commands are refused. A
  pattern that is also the name of a file takes everything it matches, as
  Git does since 2.50; Git before that stopped at the file of that name
  (the macOS job's Git and the Linux one's disagreed, which is how it was
  found).
- `~N` counts recorded states, not restores: a restore is undone with the
  id it printed, not with `~1`. Nor syncs: `~0` is the newest state the
  workspace recorded, which after a sync is not where it stands, so that
  after two snapshots and a sync `~1` is the first snapshot.
- A push that had to catch up first (its commits put on a newer tip by
  the server, or a sync before it) leaves no sync to undo: `before-sync`
  undoes `nv sync` and `git pull`, and says there is nothing after a
  push. A push that had nothing to send and only caught up was a sync,
  and `before-sync` undoes it as one: nothing of the workspace's went to
  the ref, so going back undoes no one's published work. Undoing a sync moves what the workspace believes of the ref back
  with it (`origin/<ref>` included); it is the one way a ref goes back as
  a workspace sees it, and only to where that workspace saw it before.
- A state set aside by `nv restore <dir> pushed` holds the commits that
  were not pushed: restoring it puts the workspace back on them, its last
  commit included, as it was before it set them aside, and an amended
  commit set aside comes back as it was set aside. A state gone back to
  that does not stand on the commit the workspace stands on (one recorded
  before a commit made since, or an older commit) is its files on that
  commit, under an id of its own, which `nv restore` names: what is set
  aside after it has the commit.
- A state on what an undone sync brought (`before-undo` among them) is
  gone back to only after a sync has taken the ref's commits in again,
  and only while the ref is still where the undone sync left it. Once the
  ref has gone on, the state is from before the last catching-up, and its
  files are had only in a directory of their own (`nv checkout <store>
  <state> <new-dir>`), to copy from by hand: nothing merges a state's
  own changes onto a newer tip.
- `nv push` after a push not heard back from sends that push again first,
  and a commit made since goes after it only once the catching-up the
  landing calls for is done: where that catching-up leaves a file with
  both versions, what was sent again is on the ref and the rest waits.
  There is no `before-sync` for that catching-up, as for any a push makes.
  A sync cut short since that push comes before it: `nv push` finishes
  the sync first, and where that leaves a file with both versions, nothing
  is sent, the push not heard back from included, until the file is
  settled and committed (nothing moves while a file is unsettled); the
  push after that sends it again first.
- After `nv sync` stops, Git's verbs go on as at a `pull --rebase` that
  stopped: `git add` the settled file and `git rebase --continue`, or
  `git commit -m <message>`; while a file is not yet added both refuse,
  with Git's words for a commit with unmerged files.
- The server keeps each content compressed by itself (35 MB where Git's
  pack is 17, for 300 commits of oxc): the delta chains of the local store
  do not exist there, a large file sent by itself is kept as it is, and
  no content is ever collected: what came with a push that was refused,
  or with one that failed a check after its contents were written, stays
  in the bucket. Since the thirty-first round the checks that cost little
  (directories handed over, contents held, links, the files Git reads)
  are made before the bucket is written; a push refused as it lands, for
  a name beside one the ref has, still leaves its contents there.
  Collecting it is decided against (mizchi/newvcs#30):
  contents are shared by every repository, so it would be a sweep over
  all of them that deletes what a ref names if it is wrong, for the
  contents of refused pushes, once. Its check of a large upload has only
  been timed locally, and a worker's limits on time and memory have not
  been met by a real file of a gigabyte. Nothing fetches a large file only
  when it is opened, and it is decided that nothing will
  (mizchi/newvcs#36): that needs something standing in a workspace for a
  file that is not there. A directory checked out by itself is how part
  of a large tree is had.
- A workspace with several unpushed commits that has to catch up gets them
  put on the ref's tip one by one, each with its message, where each file of
  each merges as a sync merges and the last comes to the same files as one
  commit would; a file left with both versions belongs to the last commit
  that changed it, and its settling goes into that commit, those after it
  made again on top. Those before it that changed the file are held out of
  it too, and when it is settled each is given its own version with what
  the settling brought in (three-way: from the last commit's version, to
  its own and to the settled one), and the same trailer, as a rebase
  stopped at each would have them. A commit that changed nothing but such
  files is on the tip with nothing in it until then. Where a commit's own
  version of any of them does not merge clean, it is one commit with every
  commit after it up to the one the settling completes, under the lines
  of all of them, and the settling says so. While such a commit waits, the
  settling cannot be made a commit of its own (`nv commit <dir>
  <message>` is refused and says to give no message). A change that does
  not merge on the way, at a path the commits together leave as the ref
  has it (an edit of a file the ref removed, removed here since), is not
  made; a commit left with nothing is dropped, and said to be. Where none
  of this can be (a commit clashes with the ref on the way though the
  commits together do not; a directory set whole), they are one commit,
  under the lines of those of them that changed a path it changes (their
  summary lines joined by `; `, their bodies one after another), and the
  sync says so; one whose changes came to nothing on the tip is not named,
  and is said to be dropped. The model in
  `formal/sync` folds them always: it does not cover the commits put on the
  tip one by one, nor a file the ref moved.
- A sync follows a file the ref moved only where the ref did not change it
  (mizchi/newvcs#93): the content at the new name has to be exactly what
  the old name had where the two sides last agreed, and no other name the
  ref added may have it. Git's rebase also follows a file moved and edited
  (50% alike by default, as `diffcore-delta` measures it); nv refuses that
  as before, a file the ref removed and edited here. gitoxide's measure is
  not borrowed: it is private to `gix-diff`'s rewrite tracker, which wants
  Git's object ids and a store of its own to read from. Nor is a move made
  here followed: a file renamed in this workspace and edited on the ref
  clashes at the old name, where Git's rebase takes the ref's edit to the
  new one. A file the ref put under two names is refused, and both named.
- The server compares paths. Two changes to different functions of one file
  need a sync and a second push from one of the writers; the merge is the
  client's. Nor does it follow a move: a push that edits a file the ref
  moved is refused at the old path, and the sync makes the edit at the
  new one. A push that was refused is kept aside, the newest 64 of each
  ref, for whoever reads `divergent/<ref>` ([server](server.md)); the
  contents that came with it stay.
- A ref has to be started from history its writers share. The server knows
  the ref's own commits and the one before the first; a workspace on
  something older cannot find its place.
- A workspace that is a view of part of the tree does not see the
  `.gitignore` or `.gitattributes` of the directories above its view: they
  are not on its disk. Files written outside the view are pointed out by
  `status`, `snapshot` and `commit`, and not recorded.
- In a view, `nv git reset --soft` and `--mixed` to a commit that has
  anything outside the view otherwise are refused (exit 125): what is
  outside has no file on that disk to keep what the commit moved from
  had, so a commit made after it would take it back or remove it. A hard
  reset is done, and an amend or a reset of commits that changed only what
  the view sees is too. To make again a pushed commit that changed paths
  outside the view, do it where the whole tree is checked out (thirty-fourth
  round).
- `nv adopt` imports the whole history behind the commit Git is on: 20 s
  and a store about the size of `.git` on a repository of 20,000 commits.
  There is no shallow adoption, and it is decided there will be none
  (mizchi/newvcs#33): a commit's id says everything behind it, so the
  last commit of a shallow clone would get an id nobody with the whole
  history has. `nv adopt` refuses a shallow clone before it writes
  anything and names `git fetch --unshallow`.
- Segments are written in arrival order. Reading one old version may touch a
  chain scattered over the file; a compaction that puts a path's chain
  together is not written.
- A fork keeps build output, but whether a build tool still trusts it under
  a new absolute path has not been tried.
- In a workspace with no Git beside it, `.gitattributes` is read for line
  endings and for how a path is merged (`merge=union`, merge drivers,
  and `-merge`, `binary` or `merge=binary` for a path that is not merged:
  `nv git merge` keeps ours and leaves it to settle, as Git does, and a
  sync refuses with nothing touched, as for a file without lines). No
  filter is run and there is no LFS, and it is decided that nv will run
  none (mizchi/newvcs#37): a file at a path `.gitattributes` puts under
  a filter (`filter=<name>`) is recorded by snapshots as it is on disk
  and is not published so. `nv commit` refuses and names it; `nv git
  add` and `nv git commit -a` refuse with 125. The rule is the attribute
  alone: whether Git's configuration defines the filter is not asked, so
  a path under a filter Git knows nothing of, which Git stores as it is,
  is refused too. Removing such a file is not refused, and what came
  committed from elsewhere is taken and written as it was committed: an
  LFS pointer imported from Git stays a pointer in the workspace. Beside
  Git, commits are Git's and filters apply to them; nv's own snapshots
  hold the files as they are on disk.
- `.gitignore` is honoured, and `.nv/exclude` is a workspace's own list in
  the same form. Nothing is skipped by name, so a workspace without rules
  sees its `target` and `node_modules`.
- Nothing searches the snapshots for the one that broke a test.
- The watcher has been run at length on macOS; on Linux by the tests and
  by one round of agents dogfooding it, which found it never idle (fixed;
  [Writers that change files all day](agents.md)). On macOS a command
  given `--recorded` waits about 25 ms for a running watcher to say it
  has caught up (FSEvents keeps no order, so a pause in the writes is
  waited for), where a walk of a small tree takes less.
  Copy-on-write clones are APFS's, and Btrfs's and XFS's through
  `cp --reflink=auto`: on another file system (ext4) a checkout or fork
  copies, keeping the times files were written, so that the index that
  comes with them still vouches for them: 444 to 693 ms and 151 MB for a
  fork of oxc on ext4. A store inside the workspace (as `nv git clone`
  makes one) is no longer copied with a fork on Linux (#35): its logs are
  one file under two names. On such a file system the store's ready
  copies are a second copy of every file checked out (136 MB for oxc),
  which a fork leaves behind and a checkout still writes. On macOS a fork
  that cannot clone (a volume that is not APFS) copies everything.
- A tree whose entries are not in Git's order, or whose directory modes are
  written with a leading zero, would not round-trip. File modes Git no
  longer writes do. None of the former turned up in 271,812 commits.
- A restore cut short and finished later writes again what it was writing
  and keeps, as a state it names, each of those files the writer changed in
  between. A file the restore did not have to change, and that the writer
  changed in between, it neither records nor writes back: the change stays
  on disk, uncommitted, though the restore says it went to the state
  (nineteenth round). Cut short twice, the state it keeps is the state it
  went from with the writer's edits made since, not the disk exactly as
  the second run found it: a file the first run had already written is
  in it as the first run left it, and `nv since` against that state can
  list as changed what only the restore changed. What the writer edited
  is in it, and the files and the commit after it are as the state the
  restore went to (seventy-fifth round). Until it is finished, `nv status` says it was cut
  short and compares the half-written files with what the workspace
  stood on: once (twenty-sixth round, a random tester beside Git, not
  made smaller) it listed as added and changed files that were as the
  last commit has them, and as removed one that neither it nor the disk
  had. Finishing the restore wrote nothing Git saw, and `status` then
  agreed with Git. Beside Git, a restore cut short is given up, its files
  left as it and Git left them, when Git moved at all before it was
  finished, back as well as forward: by the first command that records
  after the move (a snapshot, a mark, `nv commit`, the watcher, which
  follows Git before it looks, as it starts and at each write), which
  says so and records; until then `nv status` says that it will be
  (thirty-first round: every one of them was refused, the watcher
  ended, and the advice named a restore that only gave it up).
- The hook after a tool's write cannot note the write on a full disk
  (the note is an append to `.nv/journal`). It tells the session ("nv
  did not record this write … No space left on device") and looks at
  every file for it, which fails too while the disk is full; a
  `--recorded` command once there is room again does not know of the
  write, and a plain one, or `nv record` of the path, takes it in
  (sixty-eighth round: the hook said nothing, and the next `commit
  --recorded` left the write out).
- A restore that cannot write a file (a full disk, an I/O error, a file
  made immutable) writes the rest, leaves that file as it was, and exits 1
  naming it and the state that keeps what was on disk before. The
  workspace then stands on the state restored, and the file is a change
  not yet recorded, which the next look finds (fifty-first round: it
  stopped at the first such file, exit 2, and named the state kept
  nowhere). A directory of the workspace that is a mount point of another
  file system is such a place: nv writes each file in `.nv` and renames it
  into place, which cannot cross file systems, so nothing under it is
  written by a restore, a sync or a checkout. Git writes there in place.
- A restore or a sync writing over a file that another process is still
  writing to keeps what that process wrote, as a state it names, when the
  write lands between the restore's look at the file and its new file
  taking the old one's place: the restore holds the old file open from
  before it looks to after the rename, and what the old file says then is
  kept (fifty-ninth round: a writer appending a line every millisecond
  lost about one line for each restore, 34 of 590 over ten, and a sync 98
  of 53,563). What that process writes after the rename goes into a file
  that is no longer there, as with any program that keeps a file open
  across another's rename, and is lost. A file written again each time
  the restore looks, eight times running, is left as it is and named (the
  restore does not wait on a writer that does not stop). A restore cut
  short and finished later does not hold its files open across the cut.
- What is put at a path in that same window, rather than written into
  the file that was there, is kept too: a file saved as editors save
  (written under another name and renamed over the path), a file made
  where there was none, a link, a change of mode. A restore, a sync and
  the `nv git` commands that put files back (with no Git beside them)
  put their file in place by exchanging it with whatever is at the path
  at that moment (`renameat2` on Linux, `renamex_np` on macOS), and keep
  what comes out as a state when it is not what they looked at
  (sixtieth round: such saves were in no state). A file system that cannot exchange
  two names gets the plain rename, and with it the loss. A directory
  with files in it made at the path in the window is exchanged back and
  the command stops naming it, with nothing lost; a file a second writer
  renamed over the path in between is what comes back, and is kept under
  `.nv/writing` as below (sixty-second round: it was removed as the
  command's own). A file removed by a restore is set aside, and a save
  renamed over the path just after stays where it is (sixty-second round:
  it was removed too). A restore or a sync that finishes one cut short
  exchanges as one begun does (sixty-third round: it did not, and a save
  renamed over a path it wrote in that window was lost). A writer that
  opened a file before it was exchanged out and writes into it after it
  was read writes into what comes out: one written to after it was read
  is moved to `.nv/aside`, not removed (sixty-third round); what is
  written after that last look goes to a file no name reaches any more,
  as it does when any program removes a file another has open. Writing through a link:
  where one of a file's directories is made a link in that window, the
  restore and the sync look at every directory of every file they put in
  place (sixty-first round: a directory made a link between two files was
  written through); a link made between that look and the exchange, a
  window of microseconds, is still written through.
- What comes out of such an exchange waits under `.nv/writing` until it
  is kept. A command killed in between leaves it there, and the next
  command moves it to `.nv/aside` and says so, unless the store already
  has its content (the killed command's own file, or what it recorded
  before writing over it). A writer's save that holds bytes the store
  already has (a copy of another file) is taken for one of those and
  removed: its bytes are in the store, and which path held them is not
  (sixty-third round). Nothing removes the rest
  (sixty-first round: the next command swept it away with the rest of
  the killed command's files). There it has a name made of the command
  and the file's name, not the path it was at, and a number after it
  where that name is taken (sixty-second round: a later command of the
  same process number replaced it). What cannot be moved there (no space,
  no inode) is left under `.nv/writing` and named, not removed. One that
  differed from what was looked at is in the store's segment before it is
  taken for kept (sixty-second round: with the disk full, it waited in
  memory, and the command's failure removed its file). What comes out and is not
  a file or a link (a pipe, a socket), or is a file nv may not read, is
  moved to `.nv/aside` as it is, unread and in no state, and the command
  says where (sixty-first round: a pipe there was opened and the restore
  waited for ever; an unreadable file was removed).
- A look at the files is not one moment. A file removed, or made a
  directory, while a snapshot looks is taken as gone; one the look found
  both as a file and as a directory with files in it is looked at again,
  up to five times, and a snapshot that still finds both records nothing
  and says so (fifty-first round: a build replacing directories while a
  snapshot walked).

- Beside Git, a commit of Git's that has a name no tree of nv's may have
  (`.nv` in any case, a path past 1,024 bytes), or stands on one that
  has, is stood on and not taken in (see `docs/git.md`). What was given
  up for it: the workspace's commit there is nv's private one, with no
  Git id, so nothing that needs the history to be nv's can be done
  until Git is on a commit whose history nv can read: `push`, `sync`,
  `publish`, `export`, `link`, `unlink`, `links --update` and `rebuild`
  refuse. The paths nv cannot have are Git's alone: nv does not record
  an edit to one, `nv commit` does not publish it (Git's `git commit -a`
  would), and a restore leaves it as it is. So is a file of such a name
  that Git has in its index and not in its commit (staged again by a
  `git reset --soft` of the commit that added it): nv records nothing of
  it, never writes or removes it, `nv commit` leaves it staged, and
  `nv status` says so (thirty-second round: snapshot, mark, commit and
  restore refused it as a new file, and the watcher ended, while
  `nv check` said "in step"). Telling it apart costs a look one
  `git ls-files` of those paths, and only a look that finds one. A new
  file of such a name that Git does not have (taken out of Git with
  `git rm --cached`) stops a snapshot, as anywhere, until it is renamed,
  removed or left out by a rule; `nv status` says so, and `nv check`,
  which looks at no file, does not. A state recorded
  before Git went to that commit is somewhere to go, as any is, only
  once Git is back where the state stood. Following Git while standing
  costs one `git merge-base` and one `git diff-tree` of the two
  commits; going to a commit that is not above the one stood on asks
  Git for every commit since the last nv took in; and a command killed
  between noting where it stands and saying the two agree there makes
  the next one list Git's whole tree once, to find the paths left out.
  None of it is measured. The note of each commit stood on
  (`.nv/git-stood/<id>`, a line and the paths left out) is kept for as
  long as the workspace is, so that going back there is going back to
  the same commit of nv's; nothing takes old ones away.

- Beside Git, a file the rules leave out that the user added with
  `git add -f`, or renamed to with `git mv` where Git does not pair the
  new name with the old (the content changed too much), is the user's
  staging and stays staged when nv publishes beside it: nv has no record
  of it. `git commit` would commit it.

- A sync that has to merge makes the commits not pushed one commit on top of the ref's, under
  the lines of all their messages, and says so; `git pull --rebase` would keep them apart. The
  states they passed through reach no ref. `nv restore <dir> before-sync` gives the commits back
  until the next sync, and the store keeps them (forty-eighth round).

- Beside Git, `nv commit --recorded` publishes what was reported and
  nothing the user staged, as `git commit --only <paths>` would: Git's
  index is the user's. After `git mv a.txt c.txt` with only `a.txt`
  reported, the commit has the removal of `a.txt`, and `c.txt` stays
  staged until a commit takes it (`nv commit` without a flag, or with
  `--tracked`, or `git commit`); a push in between sends the ref without
  it, though nothing is lost here. A writer that renames reports both
  names. Where Git is not beside nv, what `nv git` staged is nv's own and
  is published with reported writes (forty-sixth round). The
  forty-seventh round took the difference for a loss.

- `since` answers with at most 16 MiB of commits (one commit larger than
  that comes alone). A workspace further behind than that is brought as
  far as the answer goes, to a commit the ref was at, and the next sync
  goes on from there: catching up on more than 16 MiB of commits takes
  more than one `nv sync`, and each says where it went. The answer to a
  push from that far behind carries every commit it missed, made a part
  at a time as it is read, and without the contents they name, which the
  client then fetches.

- The twenty-third and twenty-fourth rounds' server and many-writers
  findings were reproduced and fixed against a stand-in that runs the
  Worker under node and its SQLite (`server/test/node-server.ts`), not
  against workerd: the local server had stopped. They have not been run
  against a live server.

- A directory linked before the twenty-fourth round holds its names
  below its first level unchecked. A case twin pushed deep inside it,
  `d/s/R` beside `d/s/r`, is still taken. Linking it again holds it to
  the ref's spellings from then on. Names
  that start with U+FEFF and were pushed before that round are kept in
  the server's tables without it. A repository that has such a name is
  checked against the name without the mark until the path is pushed
  again.

- A file whose bytes on disk are LF under `eol=crlf`, committed so and
  never recorded by nv, comes back CRLF from `nv restore`: nv keeps the
  bytes as they were on disk only for files it recorded, and Git's
  checkout writes CRLF there too.

- What the twenty-fourth round left as it is:
  - `merge=union` keeps every line of both sides, as
    `git merge-file --union` does: a line both added comes twice, and
    a line one writer removed comes back. A log many writers append to
    grows duplicate lines this way.
  - After a push not heard back from that turns out to have landed, the
    next push says "pushed N commits" of that landing, which reads as a
    push of its own.
  - A file whose removal the user staged (`git rm --cached`) and that
    stays on disk, held out of `nv commit`, is listed by
    `status --unrecorded` right after the commit: it is in no snapshot
    on top of the new commit until the next one.

- What the twenty-fifth round left as it is:
  - `git clean -fd` run while `nv commit` publishes a new file beside Git
    removes the file from disk after nv staged it in an index of its own,
    where Git still takes it for untracked: the commit has the file and
    the working tree does not (`git status` shows it deleted). Nothing is
    lost, as the commit holds it; the working tree is not what was
    committed until `git restore` of it.
  - A push of many removals is refused at the first path the ref does
    not hold, and is still decoded whole first: 200,000 of them (2.4 MB)
    hold the repository for 1.4 s on node and 2.5 s on workerd (`cf dev`, a
    4-core Linux VM). A body may be 32 MiB.
  - A ref started before the server kept every spelling of a ref takes
    a removal of a path it does not hold, and may hold a name beside one
    its parent has that a case-folding file system takes for it: what it
    holds is spelled from its first push on. A ref begins on a commit one
    of the repository's refs holds, and is then checked against that
    commit's tree (thirty-first round), or on nothing. One begun on a
    commit the repository was never given is refused as `unknown-base`
    (409), as a push to a ref that never was at its base is: until the
    thirty-second round it began there, checked against nothing, and
    took `a` beside the `A` of a commit named first and pushed to another
    ref after. On a commit the repository has on none of its refs (a
    push kept aside as a conflict) it cannot begin either: that push is
    refused (400), and the commit itself may start the ref. Refs begun
    on history the server was never given before the thirty-second round
    are left as they are.
  - `nv git` writes nothing over an ignored file to make way, where Git
    takes ignored files as expendable: `switch`, `merge` and
    `reset --hard` to a commit that tracks a file where an ignored one
    stands are refused, and the file is named.
  - `nv git merge` fast-forwards where Git refuses because an untracked
    file stands where a directory the merge empties was. The file is
    kept as it was; only the exit code and HEAD differ from Git's.
  - After a push that landed and whose answer was lost, a later request
    that fails is reported as a failure of the network, not as a push
    that landed: the next sync or push finds it landed.

- What the twenty-seventh round left as it is:
  - A push holds its repository while each path it changes is indexed
    and spelled, about 0.17 ms a path on `cf dev` (a 4-core Linux VM): one
    commit of 100,000 new paths (4.7 MiB) held reads of the same
    repository, and on `cf dev` of every other, for 15 s; 680,000 paths,
    as many as a 32 MiB body holds, for 118 s; a chain of 100,000 commits
    of one path each, 29 s. The work is linear in the paths of the push,
    as it is meant to be; what it costs a path is a few statements each,
    which could be made one statement for the whole push. A key that
    may write can do it, and again. (The thirty-first round made them a
    statement for a hundred paths: 100,000 paths in 100 directories now
    take 9.3 s on `cf dev`, where they took 34.5 s just before.)
  - nv refuses a name with a backslash at its start or end, or two
    together (`\x`, `b\`), which Git on Linux takes: on Windows it is
    the root of the drive or another name.
  - A fork of a watched workspace is not watched: the watcher is the
    workspace's. A command given `--recorded` in the fork takes only the
    writes reported to it until `nv watch <fork> --start`; `nv fork` says
    so. What differed from the index when the fork was made, a write the
    original's watcher had not yet reported among it, is reported in the
    fork (thirty-first round).
  - On macOS a fork killed once its copy is made (one `clonefile` call,
    whole or nothing) leaves a whole copy that nv did not finish: a
    workspace whose index is a copy's, so every file is read once, and
    which says a watcher is expected there, where none runs: a command
    given `--recorded` starts one, which looks at every file once. A
    second `nv fork` to it says only that it exists. On Linux a killed
    fork stops copying and leaves a directory that says it is no
    workspace.

- What the twenty-eighth round left as it is (measured on `cf dev`, a
  4-core Linux VM that other builds shared at the time):
  - A push of one path below a directory set whole spells, while every
    other request of the repository waits, every entry of each
    directory on its way that nothing pushed below before: what a
    case-folding file system would take for the new name has to be
    known. A directory of 300,000 entries held reads for 7.4 s here
    (13 s in the reviewer's run), at the first push below it. The same
    directory object set under four names is spelled again under each,
    one push each; a push below it after that costs what any push does
    (0.06 s). The push that sets the directory holds reads too, while
    the directories below it are walked once to know that their files
    were sent and their links lead somewhere: 10.5 s for that one
    directory of 300,000 files. What it costs scales with the entries
    of the directories on the way, not with the paths of the push. A
    key that may write can do it under any number of names. Spelling a
    directory a part at a time, other requests going between, was
    tried and not kept: with parts of 8,192 entries the push took 16 s
    and reads still waited up to 5 s, though no part took more than
    1.5 s (why was not found; a deployed object may differ); parts of
    2,048 took 17 to 19 s and reads waited 4 s.
  - `adopt/trees` takes the directories it is handed in one step of the
    repository: 100,000 small trees (5 MB, in one request) held reads of
    the repository for 12.2 s here (20 s in the reviewer's run). The
    work is linear in the trees and their entries, as a push is in its
    paths, and only a key that may write can ask for it. Taking them in
    steps of 2,048 trees, each list asked for in parts of 4,096, was
    tried and not kept: the request took 49 s, and reads still waited
    up to 8.3 s, as above.
    The twenty-ninth round takes them in parts of 4 MiB, for workerd's
    bound on what crosses to the object; see below.
  - `nv git add` refuses a directory named `.gitattributes` or
    `.gitmodules` (`.gitattributes/in.txt`, `lib/.gitmodules/m`), with
    Git's "invalid path", and adds nothing of what it was asked to. Git
    adds the files and makes a tree its own `fsck --strict` refuses, and
    that a server checking as strictly would refuse: nv does not record a
    commit that nothing past it would take.
  - `nv git add` does not warn of a `.gitattributes` line that names no
    valid attribute (`x = 1`), as Git does on its errors.
  - What is said on the errors is not compared by `tools/git-compat.sh`
    unless a case sends it to the output: wording may still differ where
    no case looked.
  - A `merge=union` path where both sides added lines next to one
    neither touched can have that line twice, as Git's union merge has
    it.

- What the twenty-ninth round left as it is, beside Git:
  - `nv commit` killed with every process it started (a SIGKILL of its
    process group, a machine that stops) after Git moved the branch and
    before nv's index took the place of Git's, a post-commit hook still
    running, leaves Git's index behind the commit and `.git/index.lock`
    in place; so does SIGKILL of `nv commit` alone while it prepares,
    before Git is started (the lock then over an index nothing changed).
    Git refuses to write its index and says to remove the lock. The lock
    says nv holds it and to run `nv reconcile .`, which brings the index
    up to the commit and removes it, as any command of nv's in the
    directory does. Removed by hand instead, the next `git commit` takes
    nv's change back out, as it would after Git itself was killed at that
    point: the files say nv's change and the index the commit before it.
    Not fixed: nothing of nv's may write Git's index before a commit
    exists, nor wrap Git's commit to stay alive with it. Until the lock
    is gone, `nv check` and `nv status` say it is there, whether Git made
    the commit (and which) or the command was killed before any was made,
    and that `nv reconcile .` takes it away; `nv reconcile` says that it
    removed it (thirty-second round: `check` spoke of nv's commit where
    none was made, `status` said nothing, and `reconcile` only "in
    step"). Where Git made the commit, telling which costs a look at
    HEAD's log since the publishing began, in `check` and `status` alike,
    and only while such a lock is there. `nv reconcile` holds the
    workspace as other commands do, waits for a step of a publishing
    that outlived its command, and only then looks at the lock: what it
    says is what came of the step (a review of the pull request: it
    looked first, and said no commit was made of one the step went on
    to make; run beside a living `nv commit`, it read where nv stood
    before that commit and put Git back there).
  - A commit a pre-commit hook makes from the index nv handed Git, of
    nothing but nv's paths as the files are, is nv's commit, under the
    hook's message, also when nv was killed while the hook ran: the next
    command says it took in "the commit an earlier `nv commit` made".
    It holds what nv was publishing, and nothing else tells it apart
    (twenty-eighth round's rule). A hook's commit of anything else is
    not taken for nv's.

- What the twenty-ninth round left as it is, on the server (measured on
  `cf dev`, a 4-core Linux VM):
  - A push carries 4,096 commits at most. The client refuses a push of
    more before it sends anything, and says how to make them fewer
    (`nv git reset --soft` of the newest and one commit of them); it does
    not split the push, which lands whole or not at all. A workspace
    that made more than 4,096 commits since it last pushed has to.
  - A directory whose tree object is more than 31 MiB (some 650,000
    entries with names of ten bytes) cannot be handed over: workerd does not let
    more than 32 MiB cross to the object in one call.
  - `adopt/trees` of more than 4 MiB is taken in parts, one step of the
    repository each, and costs about 0.25 s more for each part than one
    step did: 16 MiB of directories took 9.7–10.6 s, where one step took
    8.0–8.8 s. Reads of the same repository still waited for most of it
    on `cf dev` (4.5 s during 16 MiB, 13 s during 31 MiB), longer than
    any part takes, as in the twenty-eighth round, for a reason not found;
    on `cf dev` the Worker and every object share one process.
  - A part is 4 MiB or 65,536 directories (`ADOPT_PART_TREES`), and costs
    about 0.13 ms a directory: 50,000 directories of one file each, 2.5 MB
    and so one part, took 6.7 s, and another repository's `refs` waited
    5.9 s on `cf dev` (100,000: 13.2 s and 12.0 s; eighty-ninth round). A
    smaller part would hold the repository less long at a time and the
    adoption longer as a whole (0.25 s a part); it is left as it is.
  - Three waits one write key can make every repository share on `cf dev`
    (ninety-first round; not fixed, in `TODO.md`):
    - An adoption of one entry above a chain of wide directories handed
      over before walks everything below for files never sent, each time
      it is sent, until a push sets the chain: 6.7–7.1 s for 6 levels of
      65,536 files, 18.7 s and 72 MB of missing names for 1,080,000, and
      another repository's `refs` waited about as long.
    - A push of a link to a wide directory refused because its `after`
      is past the end of the ref is refused only once the directory is
      checked, every time: 7.4–7.6 s for 393,216 files, others waiting
      7.2–7.4 s. Other refusals of the same link come in 0.03–0.5 s.
    - The first link to land to a wide directory on a repository holds
      every repository for the walk of it (7.9 s for 393,216 files),
      though the push changes one path; a landing that fails does not
      count as the first. Later links take 0.06 s.
    - A push of union paths on a ref that took a chain of commits since
      its base costs the chain's length times the depth of the paths:
      68–72 s for one push, every repository waiting (ninety-second
      round, the server's adversary; the same paths one level deep, or
      on a ref that took one commit, are under 2 s).
  - A push changes at most 1,000 files that `.gitattributes` merges by
    union: the server refuses a larger statement of them, and nv refuses
    such a push before it sends anything, with the way on (commit them
    in parts). Before the ninety-second round the push was refused by
    the server as "not well formed", every time.
  - A large commit costs the Worker about its own size several times
    while it is answered: one commit of a 30 MiB message, answered by
    `since` as 60 MiB of JSON, took `workerd` (the object included) 121
    MB more, where a deployed Worker has 128 MB. nv makes the commit its
    writer asks for, whatever the message, and the server does not bound
    a message apart from the 32 MiB of a push's body. (Since the
    thirty-second round it does: 1 MiB, below.)
  - A `fetch/trees` answers with 4,096 directories or 8 MiB at most, and
    a client that wants a directory of more asks again for what it
    lacks: a linked directory of 5,000 directories is two requests.

- A fork holding a commit its parent then pushed, where the server moved
  that commit onto a newer tip, has its own push refused as a clash on
  the commit's paths; `nv sync` takes the ref's commit for its own and
  the push after it goes through. Until it asks the server, by a sync or
  a push, `nv pending` in the fork lists the commit too: `pending` does
  not ask.

- A commit on the ref with `Settled:` lines is taken for one of this
  workspace's own (a fork's copy of a commit its parent settled and
  pushed) by what is alike and by lines counted: the same message,
  author and time, the same paths, and, in each file a `Settled:` line
  names, every line the copy added still there as many times and every
  line it took out gone. A settling that kept all of it and also added
  lines of its own is taken for it; one that dropped a line the copy had
  added is not, and the copy is replayed on top, as before.

- While a push is not heard back from, a commit of the workspace's own
  that the server says it stands at, and that no push of its carried,
  is taken for where it stands only where the server hands over the
  ref's history from that position (`GET since/<ref>`), and it begins
  with that commit, each commit after it stands on the one before, the
  last is the ref's tip, and each hashes to its id: a fork, which shares
  the commits made before it, pushed it to this ref. A server that only
  knows the id cannot do that, nor one that has the commit from a push
  to another ref (a review of mizchi/newvcs#86). One whose answers about
  the ref all agree on a lie, `since` with them, still can: the client
  has nothing but the server's word for which commits a ref holds. The
  check is one more request, only where such a commit is named, and
  hands over at most one answer of commits (16 MiB) from there to the
  tip (thirty-first round).
- A push not heard back from whose commits a sync has since made again
  under new ids (settling a clash, or putting them on a newer tip) is
  heard back from by the next `nv push`, which withdraws the sending
  where it did not land and pushes the commits as the sync made them, or
  the next `nv sync`, which withdraws it so and leaves them for a push
  (since the ninety-seventh round). Until then `restore pushed` is
  refused, and a sync that stops at a file that cannot be merged says
  that `nv push` comes first (thirty-first and seventy-fifth rounds).
- While a push is not heard back from, the workspace does not follow
  another ref (`nv remote` to another ref or repository is refused): the
  sending is asked after, and withdrawn, where it was sent, and asked
  elsewhere, a sending held on its way landed where it was sent though
  its commit had been taken back (seventy-fifth round). Where that server
  is gone for good, the workspace cannot hear back, and a new one is
  made with `nv clone` (its files are copied over by hand).
- A fork of a workspace whose push was not heard back from (outside the
  safe range, which refuses that fork) has the note of the push, without
  the name of its sending: the fork never withdraws its parent's push,
  and its own `nv push` sends that push again, as pushes did before the
  seventy-fourth round. A fork that took the parent's commit back is then
  refused, as any workspace that went back below a commit on the ref,
  and its sync brings the commit back.
- A push that starts a ref from a workspace on history the server does
  not have (imported from Git, or taken from another repository) gives
  the ref that history first, from its first commit (thirty-second
  round): every content every commit of it names, a push of at most 4,096
  commits, 100,000 paths and 16 MiB of commits at a time, the last of
  them with the workspace's own commits (or alone, where the workspace
  made none, with one commit of it at least). A commit past 16 MiB by
  itself goes alone, and that push is past 16 MiB of commits; the
  server's own bounds (32 MiB a body, 100,000 paths a push) still hold
  it, and past them it is refused. For a history of many years that is what `git push` of it
  to an empty remote is, and it is done once. What does not fit in one
  push goes ahead in pushes of its own, which are not undone if a later
  one fails; the push again goes on from where the ref is. Another
  writer that starts the same ref meanwhile is told apart, and the push
  stops there, saying so.
  - Only history below the commit the workspace was made at is taken up
    again so: a push stopped part-way through history it took from a ref
    of another repository is refused the next time, as a workspace that
    stands on another ref's commits the ref does not have is (thirtieth
    round), and the ref stays at the part that landed.
  - History sent ahead of the push lands as it was sent, or the push
    stops; where another writer pushed to the ref between two parts, the
    server may put that part on the newer tip before the client sees it,
    and the ref then holds it under ids that are not Git's.
  - The 16 MiB of commits a push of history carries does not bound the
    16 MiB of directory paths a server takes in one push (each directory
    counted once in each commit, its whole path): a history of thousands
    of paths hundreds of directories deep in each commit can be past it,
    and that push is refused.
  - History with a merge in it is not one line, and a ref holds one: the
    push is refused before anything is sent, and `nv push --flatten`
    sends each merge as one commit on its first parent. The ref then
    has other ids than Git's history for those commits and the ones
    after them, as for any flattened push.
  - A workspace whose store lacks a content its history names (a clone
    of another repository, which holds the contents of its ref's tip,
    and not those of 1 MiB or more that the ref removed before) cannot
    give that history to another repository: the push says which content
    and sends nothing. Nothing fetches an older commit's contents on its
    own. That is looked for before anything is sent only for contents a
    commit names itself. One below a directory a commit sets whole (a
    linked directory), which the server may find for itself, is looked
    for when the push that carries that commit is made: parts of the
    history before it may have landed and started the ref, and the push
    stops there. Where the commit is in the history, it says how many
    commits of history the ref took; where it is one of the workspace's
    own, after history went ahead, it still says that nothing was sent.
    Once the store has the content, the push again goes on from where
    the ref is.
  - A ref begun on history the server was never given before the
    thirty-second round still cannot be taken from the server alone; the
    way on is a store that has that commit's files, as `nv clone` says.

- What the thirty-eighth round left as it is:
  - A view that edited a file another writer moved out of the view, and
    pushed, cannot sync or push: the edit "cannot be merged as text", and
    the advice to make it again where the ref has the file is about a path
    the view does not have. A full clone follows the move and keeps the
    edit. The sync says so, and the way on a view has: set the work aside
    (`nv restore <dir> pushed`, the edit kept as a state to go back to)
    and make it again in a workspace that has the directory the file went
    to (`nv clone <url> <ref> <dir> <that directory>`).
  - A push behind the ref that carries a large file sends the whole file
    before it is refused for paths the ref took. Since the thirty-eighth
    round it is sent once: the workspace notes the large files a repository
    took (`.nv/large-sent`) and does not send them to it again. A note the
    repository does not bear out costs one refused push, which drops the
    notes. Another workspace, or a fork made before the upload, sends it
    again.
  - A sync refuses a file that both commits changed in the same lines where
    the file also has changes not committed (Git's `pull --rebase` refuses
    over any change not committed). The change is committed first, and then
    settled as a commit of its own.
  - A commit made again after it was pushed (an amend, a reset and a
    commit) takes back on the ref only what commits pushed from this
    workspace changed, as its log says since the thirty-eighth round; a
    workspace that pushed before then, or whose log lost the line to a kill,
    merges such a file as someone else's, with both versions where the
    lines meet. Since the ninety-eighth round "pushed from this workspace"
    means sent from it and not refused unread, withdrawn, or answered as
    another sending's: a commit this workspace made and another workspace
    on its store pushed (a checkout of the store), or another writer of
    the same identity made as the same object in the same second, is that
    workspace's on the ref. Made again here without a line, the line stays
    on the ref (the fifty-fourth round took it back); taking it back is a
    commit on top of the ref. Since the ninety-ninth round the server says
    which of them are: the workspace asks it, by the names of the sendings
    it made (`.nv/sendings`), which of the commits it would take back one
    of them landed on that ref. A workspace that pushed before then has no
    names to ask by, and takes nothing back as its own until it pushes
    again; a server that does not answer `own` leaves the workspace to its
    log, as before, with what the ninety-ninth round found of it (a twin
    at the start of a chain, a commit landed on another ref).
  - `nv git`, against Git 2.43 (no Git beside it): `<rev>:..` from a
    subdirectory is taken for a path, where Git reads a range; `diff <rev>`
    and `diff --stat <rev>` never say that a file's line endings will be
    replaced, and `add` says it once where Git, reading a racily clean file
    again, says it each time; some refusals are worded otherwise (`cat-file`
    of a path with no commits, `branch <name> <rev>` where both are wrong,
    `ls-tree` or `show` of a path the revision does not have, `rev-parse
    HEAD:<path>` from a subdirectory, `mv` into a directory that is not
    there). Exit codes are Git's.
  - `nv git switch`/`checkout` refuses where a file staged as new stands in
    a directory where the commit gone to has a file; Git switches and drops
    the staged file. nv says it is staged, not untracked.

- What the thirty-seventh round left as it is, on the server (measured on
  `cf dev`, a 4-core Linux VM):
  - Contents are stored once for every repository, so a writer of one
    repository who has the bytes of a content of a megabyte or more can
    tell from how long its upload takes whether some repository on the
    server already holds it: one the bucket has is read through and
    checked, not written (a 16 MiB upload took about 350 ms where
    another repository held it, 750 ms where none did). Nothing of the
    content, nor which repository holds it, is given; the writer must
    already have it. Contents below a megabyte showed no difference.
  - On the local stack (`cf dev`, vite in front of `workerd`), a request
    with no key that says it has a body and sends none of it is held
    about 15 s and answered 500 with vite's error page, which names the
    paths of the server's files. With one byte of the body it is
    refused at once (401). The Worker itself refuses before reading a
    body; this is the dev proxy, and it is not deployed.

- What the thirtieth round left as it is, on the server (measured on
  `cf dev`, a 4-core Linux VM):
  - An adoption of one large directory still costs `workerd` about eleven
    times the directory: 520,000 entries (23.8 MiB) took 265 MB more,
    where a deployed Worker has 128 MB. The body, the bucket's write and
    the parts each hold a copy of it; they were 1,329 MB.
  - Contents kept as frames and asked for unpacked (`GET objects/<id>`,
    or `fetch/objects` without `z`) are handed over two of 16 MiB at a
    time in each isolate. Readers that stop hold their turn for 20 s, and
    one that waits more than 30 s is refused (503): a key that may only
    read can keep others waiting that long, as twenty stalled readers did.
    nv's client takes frames and is not held.
  - A refused push keeps the first of the paths it clashed on that fit in
    64 KiB of JSON, and how many there were; the rest are not kept.
  - Making several answers to `since` at once costs `workerd` what
    reading the commits twice costs each, whether their askers read or
    not: eight of 16.8 MB of commits took 136–219 MB more.
  - A key taken back while the last parts of an adoption are written
    reaches the Worker on `cf dev` only once the adoption has answered,
    and the parts land under it; why the runtime holds the request is not
    found. Deployed, the object is not in the Worker's process and should
    take it between parts; that was not measured.
  - A repository's name is lowercase, and one made before under letters
    of either case is reached only by that spelling: its other spellings
    are new names, and refused.
- What the thirty-first round left as it is, on the server (measured on
  `cf dev`, a 4-core Linux VM shared with two other servers):
  - Starting a ref on a commit another ref holds copies that ref's
    spellings of the commit's tree, a row for each path and directory:
    0.26 s for 100,000 paths on node, 0.7 to 4.7 s on `cf dev`, once for
    each ref, and the rows are the ref's for as long as it is. A
    repository of many refs of a large tree holds the tree's rows once
    for each. Rows a new ref shared with the one it was started from
    until it changed them would cost a ref what it changed; that was not
    done.
  - A push still holds its repository for as long as its own paths
    take, about 0.1 ms each (100,000 paths in 9.3 s, 300,000 in 30.7
    s), and a Durable Object's step cannot let others go first
    inside its transaction. On `cf dev` every repository shares the one
    thread, and a `refs` of another repository waited 7.8 s behind a
    push of 100,000 paths; deployed, other repositories' objects are
    apart, which was not measured. (Since the thirty-second round a push
    changes 100,000 paths at most, below.)
  - What a push names is checked before the bucket is written where it
    costs one question of the repository; what is checked only as the
    push lands (a name beside one the ref has, a directory whose files
    are not all here) leaves the pack in the bucket.
  - `a\b` is one name, beside the directory `a` and its `b`, on the
    server and on the client, which Windows takes for one path. nv does
    not run on Windows, and Git on Linux takes both.

- What the thirty-second round left as it is, on the server (measured on
  `cf dev`, a 4-core Linux VM shared with other servers, load 8 to 11):
  - A push changes at most 100,000 paths over all its commits, and a
    commit's header and message are at most 1 MiB; past either the push
    is refused (413) before anything of it is decoded. Its paths have at
    most 1,000,000 parts over all its commits (each directory on the way
    and the file's name), refused (413) the same way: what a push costs
    to check follows the parts, not the paths (fifty-sixth round, on
    node, decoding and pushing: 38,000 paths of one part 389 and
    1,386 ms; 10,000 paths of 400 parts 2,008 and 3,424 ms; 2,500 of
    400 parts, the bound, 614 and 804 ms). History given a new ref first
    is split at that bound too. Git bounds
    neither. A workspace whose commits not yet pushed change more paths
    than that, or one commit that does, or a commit with a longer
    message, cannot push them: the server's refusal says so, and nothing
    lands. The client does not split a workspace's own commits into
    several pushes, which would land part of them; history it gives a
    new ref first is split, a push of at most 100,000 paths at a time,
    and a single commit of history past either bound cannot be given.
    Pushing part of the work, and the rest after it, is the way on.
  - Within the bound a push still holds its repository, and on `cf dev`
    every other request, for as long as its paths take: 100,000 paths in
    6.2 to 9.6 s, a small `refs` of another repository waiting as long
    (10.5 to 14.5 s before the round). The cost a path is the
    statements that write it and the commit decoded twice, about 62 to
    96 µs; what was 0.6 s for each MiB of message was its id, hashed
    five times by BLAKE3 in JavaScript, now once by the compiled hash.
    Making a path cost less than a statement's share, or letting others
    go first inside the repository's transaction, was not done.
  - A content sent by itself is at most 4 GiB, the most a file nv records
    may be, and is bounded otherwise only by the time its body may take
    (30 s and a second for each 256 KiB). Its bytes go into the bucket
    under the id they claim, and a write whose bytes do not hash to it
    fails before its end, which the bucket does not keep. `cf dev`'s
    local bucket keeps the bytes of such a write on disk all the same,
    under no name (64 MiB for a wrong id of 64 MiB); that is the local
    simulation's, and was not measured deployed.
  - Answers are not bounded by size, but each is made as it is read: a
    `fetch/objects` names 4,096 contents at most, each the repository's
    to hand over, so 960 MiB of contents of 16 MiB is what
    asking for them one at a time would be, and memory is bounded in
    each isolate (32 MiB of contents unpacked). nv's client asks with
    `z=1` and is handed contents as they are kept. A commit is still
    hex in the JSON of `since` and of a push's answer, twice its bytes;
    it is now at most 1 MiB of message and 100,000 paths, so one commit
    is some MiB of JSON at most (one of 100,000 paths, 5.2 MiB, is 10.4
    MiB of it). Sending commits as bytes would change
    what client and server speak, and was not done.
  - A commit put on a newer tip by the server is put there without its
    signature (`gpgsig`, `gpgsig-sha256`). One a sync makes again on top
    of what it brought in keeps its signature as it was, over another
    parent, as before; Git's rebase would drop it. The client knows its
    commits on the ref by their header and message, the signature left
    out. A commit's other parents are kept as they are.

- `nv git push` to a repository on this machine with files checked out
  refuses to move the branch checked out there, as Git does by default,
  whatever that repository's `receive.denyCurrentBranch` says: `ignore`
  and `updateInstead`, with which Git pushes (and, with the second, writes
  that repository's files), are not read (forty-third round).

- `nv commit <dir> <message>` keeps the message as it is given; `git
  commit -m` (and `nv git commit -m`) take out runs of blank lines and the
  spaces at the ends of lines. The same files and dates under a message
  with such runs are another commit, with another id, made by each.

- `nv git log -p`, `log --stat` and `diff <old> <new>` of a large tree take
  about twice Git's time (forty-third round, a tree of 20,000 files in
  200 directories with 300 commits of one file each, on a 4-core VM:
  `log --stat -n 50` 30 ms where Git takes 12, `log -p` 215 ms to 128,
  `diff HEAD~300 --name-only` 52 ms to 23; `ls-tree -r` 17 ms to 12, and
  `status` the same). Where the time goes was not looked into yet.
- Restoring a state that a restore kept does not always come back to
  where it started: a tracked file a restore wrote back, under a
  directory a `.gitignore` written since leaves out, is not removed by a
  restore of the state kept before it, and stays, ignored and unseen by
  `git status` (forty-fourth round). Nothing is lost; the file is left
  over.
- A clone of some directories killed in its first milliseconds, before it
  made a workspace, is not finished by the next clone: that one refuses
  and says to remove the directory, which holds nothing of anyone's.
  `nv unlink` writes `nv.links` back in order, so a list that was not in
  order shows as changed (forty-fourth round).
- Beside Git, a file whose line endings alone changed (`core.autocrlf=input`)
  is the same content to nv, and `nv commit` leaves it to Git: Git's
  index keeps its old size, `git status` calls it modified while
  `git diff` shows nothing, and a later `git reset --hard` writes it again
  as stored, where `git commit -a` would have taken the new size in
  (forty-fifth round). Git does the same after `git commit <other paths>`.
- After a rule of `.gitattributes` is taken away, a file nv has not read
  since is not read again under the new rules unless something it
  recorded changed it; where Git's index was rebuilt by hand
  (`git read-tree HEAD`), Git sees the file as changed and nv does not
  (forty-fifth round).
- After a rule of line endings is added (`* text`, an `eol`), a file
  stored with CRLF and untouched since is changed (`M`) or clean to each
  of Git and nv depending on whether it reads the file again, which
  turns on time and not on the rule. Git does so where the file was
  written in the same second as its index (it compares whole seconds by
  default), and nv where the file's time is too close to its index's to
  trust. The same file showed `M` to Git and nothing to `nv git status`
  on macOS, and `M` to both on Linux (mizchi/newvcs#59, A8). A file
  written since is read again by both and agrees; `git add --renormalize`
  is Git's way to say which it is.

- Beside Git, elsewhere than Linux, nv hands Git the index of a commit by its path. A workspace
  moved while a hook of that commit runs leaves Git with no index there, and Git commits an empty
  tree, which nv publishes (sixty-fifth round). On Linux the index is handed through the
  directory nv holds open, which follows the move.

- A workspace is written by its path. A command asks, before each file it places and each file
  that says where the workspace stands, whether the directory at that path is still the one whose
  lock it holds, and stops where it is not; a workspace moved or swapped with another between that
  question and the write it comes before (microseconds) is not caught (sixty-fifth round).

- A ref started on another ref's commit does not find the history below its start when a client
  asks where it stands: a workspace on it whose last look was below the start is refused by
  sync, pin and push as "started from other commits" (sixty-fifth round). A clone of the ref
  works. The server takes a ref started on another only 64 deep, which is as deep as a clone
  follows.

- An edit made while a sync stood cut short, once that sync had moved the workspace's commit
  (killed at `arrive-head` or later), is an edit made after the sync: the sync that finishes it
  carries the edit on top, and `nv restore <dir> before-sync` then sets it aside with the rest, kept
  as `before-undo`, as it does an edit made after a sync that was never cut short. Killed before
  the commit moved, the finishing sync begins again, and the edit is one from before it, which
  `before-sync` keeps on disk (seventy-eighth round). `nv restore <dir> before-undo`, while the ref
  is where the undone sync left it, brings the edit back.

- A push not heard back from, sent again with a key that may since only read, is refused before it
  is read, and the first sending may still be on its way: the server takes a withdrawal only from
  a key that may write. The workspace stays unsure, and refuses to follow another ref or to set
  its work aside, until it has a key that may write (`nv key <url>`), with which the push sent
  again lands or is withdrawn (seventy-eighth round). Under a ref's rule the withdrawal is taken,
  and the workspace is not held.
- Two workspaces of one identity that make the same commit, with the same message in the same
  second on the same parent, make one commit object. The server takes it from whichever push of it
  lands first, and that workspace owns it: another's identical push lands nothing, and is told the
  commit is on the ref. Where the other's push landed it first, a workspace whose sending never
  arrived asks the server, by the name it gave its sending, wherever it finds the commit on the
  ref (a sync, a push, a sync that finishes one cut short), and is answered that someone else put
  it there: it takes the commit as the ref's, whether or not it took it back since, and a kill
  after the question is asked it again (ninety-sixth and ninety-seventh rounds). Since the
  ninety-ninth round each commit is asked after, not only a sending's last: two such workspaces
  that made two or more identical commits in a row take as their own only those their own sending
  landed. Where the first workspace's own push landed it, and
  that workspace then takes it back (`nv restore pushed` and a push), the commit leaves the ref for
  both, the other's change with it. Two writers that share an identity and a clock are one writer
  to Git, and to nv.

## Taking in another workspace's checkpoint (`nv take`)

- The other workspace has to be on this machine: it is read where it is, and
  nothing in it is written. A checkpoint does not go through a server. A
  writer elsewhere pushes to a ref of its own, and that is what is synced or
  checked there.
- What is taken in is committed under the name of whoever commits it here.
  Nothing says in the commit whose work it was.
- What each took in is kept in `.nv/taken`, the last 32 of each other
  workspace and 256 in all, and what is known of each state in `.nv/takings`.
  What is older is forgotten: what it brought and the other changed since then
  meets itself and is refused.
- **What was put back uncommitted is taken again,** said each time
  (`docs/agents.md` has why, and how to keep it out). Going back is by the
  file: where one file loses what was taken and something of the writer's own
  at once, all of it counts as put back, and the other workspace, taking this
  one, keeps the file's lines as it has them and says so. An edit made to the
  very lines that were just put back, before nv looked, is not told from the
  putting back, and the taking brings the other's over it or is refused. After `nv restore`
  to before a taking, what was taken comes again and one's own work that was
  gone back from does not.
- **Three or more workspaces may be refused where nobody disagrees.** Where a
  third's work came to the two by ways that crossed, what they are merged from
  is itself a merge, and where that has no one answer the taking is refused,
  with nothing touched. Taking from the third first settles it. How often that
  is depends on what they write: writers who each keep to lines of their own
  met it 5 times in 26,000 takings (`tools/take-random.py`), writers who edit
  the same lines, stash and rename in 41 of 913.
- **In doubt a change stays.** What this workspace has and the other had is
  taken out here only for a reason (`docs/agents.md`), so that a line, a file
  or a mode may stay that both writers thought gone, or the taking be refused.
  The message names the files.
- **`git commit --amend`, `git reset`, `git rebase` and `git switch` do not say
  that something is to go.** A line of one's own committed and then amended away,
  or a commit of it dropped or left for an earlier one, stays with whoever has it
  and comes back from them. A new commit without the line
  is what says so. And of a taken change that was gone on with, an amended
  commit of it is a second change to the same lines: refused.
- **A line put in on one side, and changed by the other together with the lines
  beside it,** is refused in both directions as the same lines changed in both.
  Commit both and settle it with `nv sync` or `git merge`.
- **A path that went from a file to a directory and back** on one side may be
  refused as a directory in one and a file in the other.
- **To remove something is not settled by copying.** After a refusal where one
  side removed a line or a file, copying the other's over one's own and removing
  it again meets them again until the removal is committed.
- **A third writer's work that comes by Git to one and by a taking to the
  other is two changes, as far as nv can tell.** A commit does not say whose
  uncommitted work is in it. Where B took A's line in and committed it, C
  pulled that commit with Git, and A has taken the line out since, A gets it
  back on taking C, or C keeps it on taking A. Among workspaces that take from
  each other only with `nv take`, or that exchange only commits, this does
  not happen.
- **A file settled by copying the other's over it is that file,** without what
  a third had in it here before. The message of the refusal says to copy the
  file and make one's change again on top: that is true of what was taken in
  from others too, and whoever takes this checkpoint gets the file without it.
- **What is put back is told from each file.** A later version that took a file
  out which was not here changes nothing here, and so is not put back with the
  rest: an earlier version that has the file does not bring it.
- A checkpoint is what its writer had then. What they threw away since with
  `git reset --hard` or an editor, and have not checked again, comes with it;
  only `nv restore` is seen for what it is, and refused.
- To rename or remove a file that was only taken in, uncommitted, is to put it
  back: it comes again. Commit it first.
- Two changes in one place, both taken back here, may be refused at the next
  taking as the same lines changed in both. Nothing is touched.
- A fork of a workspace with edits no state has: neither can tell whose they
  are. Changed on by either, they meet and are refused; a file among them that
  is removed in the fork comes back at the next taking, said. `nv snapshot`
  the workspace before forking it.
- A renamed file is one removed and one made: a change the other made to it
  under its old name is refused as changed there and removed here.
- A workspace that has part of the tree (a view) needs its `nv.toml` in the
  view, and a checkpoint that changes something outside the view is refused
  whole.
- An untracked file at a path that comes in is in the way, even with the very
  bytes that come. Add it, or move it.
- A file changed on both sides under a `filter` or `ident` is refused: the bytes merged would be those of the disk, not of the
  commit. A file under `ident` that only the other changed arrives with
  `$Id$` as the commit has it until Git next writes it.
- An ignore rule that the checkpoint drops is dropped here too: a file it
  covered (a `.env`) is then one more untracked file, and the next command
  that records it all has it.
- A file written while the copy is made is found before anything ran, and is
  exit 2 ("take it again"); one written while the conditions run is exit 1.
- **On macOS a process that a condition leaves running in a session of its own
  goes on after it.** Linux gives such a process to nv, which stops it; macOS
  gives it to the system. What stays in the condition's process group is stopped
  on both. The same holds for a merge driver.
- The conditions have the environment the command was started in, `NV_TOKEN`
  included, as `nv checkpoint`'s do, and what they print goes to a log of no
  bounded size. The code they run is the other writer's.
- A taking killed after the files were written and before it was noted is
  noted by the next one. That run says what it finished and not the state from
  before it, which is in `nv log`.
- Conditions that name the workspace by its absolute path run on the
  workspace and not on the copy the two are tried in.
- Where the file system has no clones, the copy is one of every byte of the
  build output, as `nv fork` is. One file that may not be read, ignored or
  not, and there is no copy: it is named, and nothing is taken.
- A taking killed while it wrote is finished by the next one. Where a file it
  was to write was changed here since, what it had written is put back instead
  and it is taken anew, and where Git made a commit since, it is given up and
  the files stay as they are. Both are said.
- A file saved while it is written over is kept as a state, and said. What a
  program writes through a file it had open since before goes, from when the
  new file is in its place, to one that is no longer there: that may be while
  the taking still runs, and nothing says so. An editor that writes a new file
  and renames it, as most do, is not one of these; a program that appends to
  a log is, and a log is better left out (`.gitignore`).

## Teams (mizchi/newvcs#98)

- A checker clones the whole source ref for each check: the cost is a
  clone's, not a checkout of one commit from a store already there.
- The policy's commands run as the checker's user in the clean checkout,
  with nothing more between them and the machine than any condition of
  `nv.toml` has. Approving a policy is trusting its commands, and where
  they run the candidate's own tests, trusting whoever wrote the
  candidate. They are not given the checker's environment (only `PATH`,
  the language and time zone, `TERM`, and a home and configuration
  directory of their own), but a
  test that knows where the checker keeps its keys file can still read
  it, as the same user, and so can it read the environment of the
  processes that started the check (a key given in `NV_TOKEN` is there,
  in the shell's and in `timeout`'s); only the check's own process is kept
  from it, on Linux, by being made not dumpable, and from root by running
  the commands as a user of their own when the check is run by root. Two
  checks run at once by one user who is not root are not kept from each
  other: one candidate's code can write over the other's tree. A checker
  whose key matters runs as a user of its own, or in a sandbox, with its
  keys out of the candidate's reach. A key that may do more than record a
  check in the candidate's repository runs nothing. Across repositories
  the server holds it: a key granted `checker` anywhere is granted
  nothing else anywhere, and no other key is made a checker's (fifty-second
  round: a checker's key granted as a supervisor's in another repository
  ran the candidate's code). Grants made before the server kept this are
  not known to it until they are made again.
- `nv team follow` can give an event twice after a kill (never none); the
  event's number tells the two apart.
- A name that is not UTF-8 is recorded and given back by `restore`, and
  not committed: `nv commit` refuses it, and `nv git commit` refuses it as
  not supported (125), since the server refuses every push of a commit
  that has one (fifty-sixth round). Beside Git, Git commits it, and the
  push of that commit is refused; a history imported from Git with such a
  name cannot be pushed either.
- `events` is answered as one value, which workerd bounds at 32 MiB: from a
  cursor before more events than that (a declaration carries every path it
  declares, so about 140 declarations of 256 long paths), the read is
  refused, for every reader, and `nv team events` and `nv team follow`
  exit 2 until a later cursor is given; `scope/<ref>` meets the same
  bound with about 130 labels of 256 long paths (fifty-ninth round).
- Declaring a scope looks at every path every other label declared on the ref, at each of its
  directories: with 100 labels of 50 paths each, a declaration took 1.67 s on a local server, and
  with 200 labels 5.9 s, during which other requests to that repository waited (ninety-third
  round, the reviewer's measure). Not fixed.
- What the server keeps of a push's answer, and of a signed commit as it
  was sent, is one value of SQLite's: past its bound (8 to 10 MB on a
  local server; Durable Objects say 2 MB) the push is refused with
  `SQLITE_TOOBIG` and nothing lands. That is a push of some 60,000 files
  into a directory another label declared, or a signed commit of about
  60,000 paths put on a newer tip (fifty-ninth round). The same push with
  nothing declared, or unsigned, lands.
- A commit whose header has a second `author` or `committer` line after
  the committer's is refused by the server and by a client asking of what
  a server hands over, where Git takes it (`git hash-object -t commit`
  writes one and `git fsck --strict` passes): a Git history holding such a
  commit is read, and cannot be pushed (sixty-fourth round). nv takes the
  first of each as who made the commit; a second, read by another tool as
  the one that counts, would make the two disagree, and refusing it was
  chosen over that.
- `say` sent twice is said twice: two events, as two messages are. A pin
  asked again is answered as it was (sixty-fourth round).
- Starting a ref looks at the name of every ref the repository has, for one it would be taken
  for on a case-folding file system: with 6,000 refs, starting one took about 20% longer than in
  a repository of one ref (seventy-eighth round, the reviewer's measure on a local server).
