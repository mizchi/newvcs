# The server

The ref everyone pushes to: how pushes land, who may read and write, and where contents are kept.

## Pushing at once

`server/test/e2e.ts`, against the Durable Object under `cf dev` on the same
laptop, at c877c8e (November 2026): older than every server change since,
and not measured again on that laptop. Every writer commits on top of its own
last accepted commit and never fetches, as an agent in its own workspace would.

| Writers | Pushes | Accepted without a retry | Kept aside as conflicts | Pushes/s | p50 | p99 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 400 | 400 | 0 | 212 | 4.0 ms | 14.4 ms |
| 16, disjoint paths | 1,600 | 1,600 | 0 | 419 | 35.0 ms | 74.0 ms |
| 64, disjoint paths | 3,200 | 3,200 | 0 | 524 | 117.6 ms | 167 ms |
| 16, every 10th push on one shared file | 1,600 | 1,450 | 150 | 479 | 31.1 ms | 60.5 ms |

Each push here carries the contents it names, and the server checks that
every content a commit names is there before it takes the commit. Before
that check existed the test named contents it never sent, and the same
table read 723 to 774 pushes a second: those were pushes no workspace
could have checked out.

The same pushes (the script as it was at c877c8e, so that both send the
same thing) against the server then and now, on a 4-core Linux VM, each
under `cf dev` on state of its own, three runs each, alternated, medians.
The VM is about six times slower than the laptop:

| Writers, disjoint paths | c877c8e | 3d1c64e | bda1d0b |
| --- | ---: | ---: | ---: |
| 1 | 33 pushes/s | 30 | 32 (−3%) |
| 16 | 89 | 79 | 87 (−2%) |
| 64 | 116 | 94 | 100 (−14%) |

With 64 writers the repository's one thread is never idle, and what it
does for each push is the number: 8.6 ms then, 10 ms now. In between came
what reviewers broke the server without: the spellings of every path a ref
holds and the refusal of a removal of one it does not (`live`), the index
of every change a merge on the server reads (`path_index`), the answer a
push sent twice gets again (`landed`), a fork's push of commits the ref
has, the bound on what a ref sets whole, and the check of every content a
commit names. At 3d1c64e a push of one file ran 27 SQL statements, where
one at c877c8e ran 15; asking once per push what a ref holds below links
and set whole, rather than for each directory of each change, and writing
a content or a commit without looking first, brought it to 19 (23 behind
the tip, held by `server/test/repo.test.ts`). On node's SQLite, which
prepares every statement again and so makes each cost more than a Durable
Object does, the same pushes went from 1,002 a second (c877c8e) to 623
(3d1c64e) and 678 (bda1d0b). The rest is those checks, and stays.

A push of many directories set whole once cost what it pushed times what
the ref held set whole: for each link it pushed, the server dropped what
was set below that link with one statement that read the ref's whole
table of links, and spelled each name of the link's tree with a query of
its own (eightieth round). 40,000 links in one push held every
repository of the Worker for 62 s on `cf dev`; 10,000 more links on a ref
that already held links took 5.4 s, then 21 s as the ref grew. Now what
is set below a link is dropped by the table's index, the depth of each
tree is worked out once, and the names are folded and written 99 to a
statement: 40,000 links take 1.83 s on `cf dev` (2.5 s on node's
SQLite), 10,000 take 0.54 s, 10,000 more on a ref of 30,000 take 0.63 to
0.74 s however many the ref holds, and a promotion of 10,000 links 0.38 s
where it took 4.27 s. One link pushed to a ref of 30,000 takes 79 ms (a
file: 54 ms). `server/test/worker.test.ts` asks SQLite how each statement
of such a push reads the table, and fails on one that reads all of it
more than once.

What a push set whole was then still spelled at once: the names directly
in each directory set whole went into `live`, and each directory among
them into the table of what is to be spelled later, so that a push of N
links to one directory of K entries wrote N × K rows and took that long,
every other repository waiting (eighty-first round: a thousand links to a
wide directory filled the disk under the local server). Now a directory
set whole is one row of what is to be spelled later, and its names are
spelled when a later push reaches below it, as those of its directories
already were. On `cf dev` on the 4-core VM, links to one directory of
20,000 empty directories: one link 0.66 s before and 0.47 s after, twenty
links 2.99 s before and 0.45 s after, and the promotion of a candidate
setting twenty of them 2.68 s before and 0.02 s after; a thousand links
to a directory of 2,000 take 0.19 s, where a reviewer measured 15 s.

A second set, later on the same VM, c877c8e alternated with bcff50a
(where `hex` builds a string from a table of pairs rather than one per
byte, which had been a tenth of a push's own time on node), three runs
each, medians: 29, 83 and 99 pushes a second at c877c8e, 29, 78 and 91
(0%, −6%, −8%) at bcff50a. The VM gave c877c8e 99 at 64 writers this time
where the first set had 116: numbers are compared within a set, never
across.

`cf dev` keeps every request's trace in one SQLite file for every
repository it has run: after a few weeks of tests, 16 GB of traces, 3.3 GB
of the bucket's stand-in and 67,482 repositories, the same pushes ran at
19, 41 and 64 pushes a second. A repository holding 74 MB pushed as fast
as a new one: that was the dev server's own files, not a repository's.

A refused push is its writer's to merge and send again. The server keeps
it aside for whoever wants to see what was refused (`divergent/<ref>`;
of a ref that does not exist, 404 "no such ref", as `log` answers),
and a ref keeps the newest 64 of them: the older ones leave, with those
of their commits that no push still kept holds and no ref took. Before
(#30) each stayed for ever, a row and its commits, which on the last line
of the table is 150 rows for 1,600 pushes. The contents that came with a
refused push stay: see ["Not done"](limitations.md). Of the paths a
refused push clashed on, the row keeps the first that fit in 64 KiB of
JSON, at least one, and how many there were (`clashes`); `divergent`
answers with those. Before (thirtieth round), the row kept them all: a
push refused on 5,000 paths of some 200 bytes was more than a row
holds, and seven such made `divergent/<ref>` fail past the 32 MiB that
may cross from the object. Now the same answer is 0.45 MB.

How the cost of one push grows (`server/test/bench.ts`, medians), on the
laptop before c877c8e, and on the 4-core Linux VM at bda1d0b, each under
`cf dev`:

| | 1 | 10 | 100 | 1,000 | 10,000 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Commits the writer's base is behind the tip (laptop) | 5.6 ms | 5.3 ms | 4.6 ms | 4.1 ms | 3.9 ms |
| Paths changed by the commit, a content each (laptop) | 4.3 ms | 4.7 ms | 11.3 ms | 74.3 ms | 328 ms |
| Commits the writer's base is behind the tip (VM) | 33.5 ms | 35.0 ms | 31.2 ms | 33.8 ms | 28.1 ms |
| Paths changed by the commit, a content each (VM) | 26.1 ms | 33.6 ms | 113 ms | 427 ms | 2,090 ms |
| The same, at cdaf26d (thirty-first round) | 25.6 ms | 25.2 ms | 46.7 ms | 225 ms | 1,718 ms |

On the VM, 64 writers pushed 107 times a second to one repository, 109 to
eight of eight writers each, and 112 to 64 of one each. At cdaf26d, with
two other servers on the VM, they were 30 to 90 pushes a second from one
run to the next, and 43 to 87 with the Worker before it (six runs each);
the spread hides any difference between the two.

Since the server merges `merge=union` paths, it also keeps every change to
every path (`path_index`, a row beside the one it had), to check what a push
says a path was at its base. Measured on a 4-core Linux VM, the code before and
after run back to back, twice each (the VM is far slower than the machine of
the table above, for both): a push of 1,000 paths 653 to 732 ms before and 722
to 724 after, of 10,000 paths 35.5 to 38.8 s before and 35.9 to 38.8 s after;
64 writers on one repository 126 to 128 pushes a second before and 107 to 111
after, which is the row. On 8 and 64 repositories, 124 to 128 before and 110 to
128 after.

How far behind a writer is does not matter: the server keeps, for each path,
the position at which it last changed, and looks up the pushed paths. What a
push costs is its own paths, each a row written and a content hashed.
Spreading 64 writers over 1, 8 or 64 repositories gave the same 515 to 557
pushes a second, because the local
runtime is one process; whether separate Durable Objects scale apart in
production has not been measured.

Through `nv` on the playwright store a push takes 13 to 27 ms: one request
carrying the commit and the contents it names, answered with what the ref
went through meanwhile. A sync with nothing to do takes 10 ms, and a
workspace's first contact with a ref 23 to 52 ms (it asks the server where it
stands instead of walking the history).

After each run the ref's history is one line (each commit's parent is the
commit before it), every commit's id is the hash of its bytes, and accepted
plus kept-aside equals pushed. These are local numbers: there is no network
and no replication in them. In production a Durable Object confirms each
write with three of five followers before answering.

`tests/remote.rs` runs three workspaces, each with its own store and its own
import of one Git history, against that server: one holding everything, one
holding a single directory, one arriving late. They push in turn and at
cross purposes, one of them is refused over a file both changed, and the
commit they end on is exported to Git and passes `git fsck`.

What a push and a sync promise, each with a test in `tests/remote.rs` or
`server/test/e2e.ts`, and each there because a reviewer broke the version
before:

- **A push of several commits is one request and lands whole or not at
  all.** Its paths, all of them together, are checked against everything
  the ref took since the chain's base. Sent a commit at a time, the second
  commit's parent was by then the tip, nothing was checked, and it wrote
  over a change it had never seen.
- **A sync that brings small contents is one request, and so is a push
  put on a newer tip.** The answer carries up to 1 MiB of the contents its
  commits name (`inline`), and to a workspace that sees part of the tree
  only those of paths it sees (`under`); the client keeps only what a
  commit of the answer names, under the id it hashes to. Two requests where one would
  do cost a round trip and a connection each over a network
  ([Over a network](performance.md#over-a-network)).
- **A push that is sent again gets the answer it got.** The server keeps,
  for the last commit of each push that landed, where it landed. A writer
  that was killed before it heard back repeats the push and goes on. The
  answer has `"again":true` then, and `nv push` says the commits were on
  the ref already, landed by an earlier push (mizchi/newvcs#85). Where
  the push that landed them was another sending, the answer also has
  `"theirs":true`: the same commit objects, made by another writer of the
  same identity in the same second, landed by that writer. The client
  takes them as the ref's, not its own to take back when it makes them
  again (ninety-eighth round). A push that named no sending, or landed
  them with none, is not said to be anyone's. Where the push's first
  commits were on the ref already, landed by another sending, the server
  keeps how many of them this push landed (`landed_count`), and the push
  sent again gets those, not every commit it sent (ninety-ninth round:
  sent again, a push was answered with a twin commit another writer had
  landed, and the client took it back as its own).
- **Which commits on a ref a workspace landed is the server's to say.**
  The client keeps the name of every sending it made, in
  `.nv/sendings`, written before its note of the push. Before it takes a
  commit on the ref back as its own (made again, or set aside on a sync),
  it asks `POST /<o>/<r>/own/<ref>` with a body of lines: the names of
  its sendings (32 lowercase hex digits) and the ids of the commits it
  asks about (64), 2,048 of each at most. The answer is `{"own":[ids]}`:
  the ids, among those asked, that one of those sendings landed on that
  ref, as it was sent or made again on a newer tip, and that are in the
  ref's history. A key that may read is enough; a ref that does not exist
  answers an empty list. Knowing that it made a commit is not enough: a
  writer of the same identity makes the same commit in the same second,
  and a commit this workspace sent to another ref, or sent and never
  landed, is not its own on this one (ninety-ninth round: each of these
  was taken back, and another writer's work went with it). A server that
  does not know `own` (404 or 405) is answered from the client's own note
  of what it pushed, as before.
- **A push not heard back from can be withdrawn.** Each push names its
  sending: `sending=<32 lowercase hex digits>` on `push`, a random name the
  client draws and keeps with its note of the push until it hears back.
  Where the writer took its commits back since (a reset past them, an
  amend, a soft reset and a commit made again), or a sync put them on a
  newer tip, the client does not send them again; and where it finds the
  last commit it sent on the ref, it does not take that for its push
  landed (ninety-seventh round). Either way it asks
  `POST /<o>/<r>/withdraw/<ref>?sent=<id of the last commit sent>&sending=<its name>`,
  with no body, which answers `{"landed":true}` where a push of that
  sending, or a push that named no sending, landed that commit, as it was
  sent or made again on a newer tip, and where a push of that sending
  landed any commit at all (ninety-ninth round: a sending whose last
  commit was a twin another writer had landed first was answered
  `onRef`, though it had landed the commits below it); `{"withdrawn":true,"onRef":true}`
  where the commit is on the ref only from other sendings (a writer of the
  same identity that made the same commit: the client takes it as the
  ref's, not its own; ninety-sixth round); or, where the commit is not on
  the ref (the parent a ref's first commit brings along is not on it:
  ninety-seventh round, a sending that sent nothing was told it had landed
  the commit below a ref's start),
  `{"withdrawn":true}`, and from then on refuses that sending, all of it,
  whichever of its commits named it (409, `"status":"withdrawn"`), whenever
  it comes, before anything of it is written to the bucket. A push of it
  that was refused as a conflict and kept aside is not kept aside any more
  (seventy-sixth round: withdrawn by a commit in its middle, a sending still
  landed; a commit of a push landed on a newer tip was answered withdrawn;
  and a push kept aside stayed readable as a conflict of the ref's). What
  it carried that is in the bucket already stays readable by id: the
  contents of a push kept aside, and a file of 1 MB or more, which the
  client sends on its own ahead of the push. Asked in one step with every landing, so that a
  first sending still on its way either landed before or never lands
  (seventy-fourth round: sent again as noted, a commit taken back landed on
  the ref, and the push said it had been refused with nothing sent). Only
  that sending is refused: the same commit sent again, by this writer
  after bringing it back or by another workspace of its store, lands
  (seventy-fifth round: withdrawn by its ref and commit alone, the commit
  could never be pushed again as it was, any key that could write could
  withdraw another's push, and a withdrawn push's contents were still
  written to the bucket). A key that may write is needed. A ref under
  `rule=promoted` takes withdrawals too: a withdrawal moves nothing, and a
  sending made before the rule may still be on its way, to land once the
  rule is taken away. The client withdraws the sending it noted when that
  sending, sent again, is refused before it is read (the ref's rule, a key
  that may not write), and is then heard back from (seventy-eighth round:
  refused for the rule, a held sending landed once the rule was taken
  away, and a workspace whose push was cut short could not follow the ref
  the refusal sent it to). A withdrawal is of the ref it names: a sending
  to another ref, by the same commit, is that ref's to answer. It finds a
  commit only in the history the ref has, from the commit it was started
  on: a commit below that start is answered as never landed. And it finds
  the commit as it landed on that ref: a sending that landed on `dev`,
  put on a newer tip there, and then promoted to `main` is answered
  `withdrawn` by `main`, whose history has only the promoted commit, not
  the one that was sent (seventy-ninth round). A push from
  a client that names no sending is never withdrawn, and is sent again as
  before.
- **A commit put on a newer tip is put there unsigned**, as Git's rebase
  puts one: its `gpgsig` and `gpgsig-sha256` lines go when its first
  parent changes, and when the server merges a file for it. A signature
  is over the commit as its signer made it; kept on another parent, it
  vouched for a tree the signer never saw, and no checker could verify
  it (thirty-second round: kept).
  A commit that lands as it was sent keeps its signature. The client
  knows its own commits put on the tip by their header and message, the
  signature left out.
- **A ref started by a workspace holds every commit made since the
  workspace was**, not only the newest; the workspace remembers the commit
  it was made at.
- **A push that is refused has a way out, and it is `nv sync`.** Files both
  sides changed are merged as text, by the code `git merge` uses
  (`gix-merge`). Where the two changed different lines the result is the
  workspace's change on top of theirs, and the push then goes through.
  Where they changed the same lines the file is left holding both versions
  between Git's markers, as a change not yet recorded, unless
  `.gitattributes` gives it `merge=union` (below); the sync exits 1,
  as `git pull` does, and `nv commit` refuses while a file from that sync
  still holds the markers. A file that has both a line `<<<<<<< yours` and
  a line `>>>>>>> theirs` is taken for one whoever wrote them: text that
  shows a sync's markers at the start of lines (documentation of nv) is
  not committed or pushed as it is. The way out is Git's, for its own
  markers: the attribute `conflict-marker-size`. The markers of a path are
  as long as it says (`doc.md conflict-marker-size=32` in
  `.gitattributes`), for a sync and for `nv git merge`, a driver is told
  that length (`%L`), and a file is taken for unsettled by markers of that
  length only: lines of seven are text there. The refusals say so. The
  attribute is read from the files on disk, as `merge` is, when a command
  writes or looks for markers, and a marker is 255 long at most (the
  merge borrowed from gitoxide counts in a byte; Git has no limit). A file
  the ref moved to another name without changing it, and that the
  workspace changed, is followed, as Git's rebase follows it: the change
  is made at the new name, in the commit that made it, merged with what
  is there as any file is, and an edit not committed goes there too, still
  not committed (mizchi/newvcs#93). A move is a path the ref removed and
  the one path it added whose content is what the removed one had where
  the two sides last agreed; only the paths the two sides changed are
  looked at. The server does not follow moves: a push that changes a file
  the ref moved meets the ref at the old path and is refused, and the
  sync makes the change where the file went. What cannot be merged as
  text (a file one side removed, a binary file, a file `.gitattributes`
  says is not merged) stops the sync with nothing touched, and the push
  refused before it says the sync names what does not merge. The ways on
  from there are two. The path made what the ref has (removed, for a
  file the ref removed) and committed: the sync then puts each commit on
  the tip with its own message, and a commit whose change comes to
  nothing there (an edit of the file removed since) is dropped, and said
  to be, rather than named in a commit that does not have it. Or
  `nv restore <dir> pushed`: the workspace goes to the ref
  as it last saw it, and what it had beyond that (commits not pushed,
  snapshots, the files) is set aside under an id it prints, to be read
  with `nv since` or written out beside the workspace with `nv checkout`.
- **A list every writer adds to need not be a conflict.** A file of
  entries, one to a line (imports, a changelog, names exported), meets
  the same lines changed by every writer after the first, though no two
  disagree. Given `merge=union` in `.gitattributes`, as Git users give a
  changelog, a sync keeps both sides' lines and goes on. Union is only
  right where each entry is a line of its own and order does not matter:
  two writers who each wrote `__all__ = ["theirs"]` on one line get both
  lines, and the second assignment wins. Where the conditions run behind
  writes (`auto`), they are run on what a sync or a push made, so that
  `nv pending` says whether the merged commit passes; a union that went
  wrong is caught there, when the conditions look at it. A sync that put
  a commit of the workspace's own on a newer tip says so, and where to hear
  how they end; without `auto`, it says they have not run on it.
- **The server merges such a list itself, and the push lands.** A push
  refused only over paths `merge=union` gives would cost its writer a sync
  and a second push, every writer after the first, every time. So a push
  says, of each such path it changes, what the path was at its base and
  what the `.gitattributes` above it said there, and sends those contents
  with it. Where the ref clashes only on such paths, the server merges each
  one, commit by commit, on what the ref has, with the code a sync uses
  (`src/union.rs`, compiled to WebAssembly in `server/merger`, so that the
  bytes are the same), and the push lands with the merged contents. `nv
  push` names the paths; the workspace is brought to what landed, and a
  later sync knows the commits for its own though their contents differ:
  by the merge itself, made again on the client, each merged path being
  what the union of exactly this workspace's content gives on what the
  ref had below it. The same message, author, time and paths are not
  enough: two writers who sign alike and commit in the same second are
  common among agents, and a commit of another's taken for one's own
  dropped one's own (thirtieth round).
  What the pusher says is checked against the ref's own history wherever
  it has one: what a path was at the base, the rules at the base. A ref
  started on another ref's commit has that ref's history behind it, and is
  checked against it, through as many refs as it was started on
  (thirty-seventh round: the pusher's word was taken there, and a base
  with another writer's line in it dropped that line). A ref is started
  on another only where that one is fewer than 64 starts from a ref
  begun from nothing (`STARTS_MAX`), as deep as `nv clone` follows
  (sixty-fifth round: a ref 66 deep was taken, and no clone could take it). Where no history
  the server has says (below a directory set whole, or a ref begun before
  its paths were indexed), it is taken on the pusher's word. That gives a writer nothing it could not have by
  syncing and pushing whatever it liked on top, and a union never drops a
  line of anyone's. Not merged, and refused as before: rules that changed
  on the ref since the base or change in the push, a path removed, a mode
  changed, a binary file, a content the repository was not sent, a
  directory moving above or below the path, and a ref that began before
  the server indexed every change to every path (one row per path a commit
  changes, beside the row it had). A merged push writes the bucket twice:
  the contents it brought, then the merged ones. A file over 256 KiB is
  not merged here, nor one whose rules are read from a `.gitattributes`
  over 256 KiB (Git reads one up to 100 MB; seventieth round: the 409
  names the path and not why), nor a push whose paths come to more than 32,768 lines
  or more than 1 MiB (each path's largest side, once for each commit that
  changes it; fifty-eighth round: four paths of 240 KB merged and five were
  refused, as were 1,000 paths of 9 KB): the
  push is refused and its writer's sync merges it, so that no push holds
  the server for longer than a moment. What a merge costs follows its
  paths and commits: it reads each content it needs once, those of a pack
  a span at a time (a push of 1,000 union paths merged in 0.6 s on the
  local workerd server, 3 commits of them in 0.8 s). Where pushes
  arrive at once, a merge made on a tip that moved is made again, up to
  sixteen times. A push states at most 1,000 union paths; nv refuses a
  push of more before it sends it (`docs/limitations.md`). Macros of `.gitattributes` (`[attr]m merge=union`) are
  read as Git reads them, here and in a sync: set, a macro says what its
  attributes say; defined anywhere but the top file, it is not one. A
  file new on both sides, which the ref's history says was not there at
  the base, is merged on nothing, as Git and a sync merge it.
- **What a workspace pushed is its own work, not a change of someone
  else's.** A file committed, edited again and then pushed stays as
  edited, the edit an unpublished change on the commit; a file committed
  and then removed stays removed. The first version compared the pushed
  commit with the files as if another writer had made it: a conflict with
  oneself, a deletion undone, a push of bytes reported refused that had
  landed.
- **A workspace moved back catches up; it does not take back.** After a
  reset to an older commit the workspace asks the server where that
  commit stands, and a sync brings what the ref has since. Before, the
  difference was read as the workspace having removed those files, and
  its next push removed them for everyone.
- **A sync can be undone, and undone means undone.**
  `nv restore <dir> before-sync` puts back the files as they were, a file
  that was never recorded among them, and what the workspace believed of
  the ref, so that a push is refused again as it was. Going back to a
  state from before the last sync any other way is refused: the first
  version printed that state's id and invited a plain `restore` to it,
  which put the old files on top of the new commits, and the next commit
  and push then removed the other writer's work for everyone without a
  word. A reviewer followed the invitation and found that. The price is
  that a mark made before a sync is no longer somewhere to go back to;
  and once the workspace has pushed, there is no sync left to undo.
  Going back through commits the workspace made itself stops at the
  newest commit of the ref, as last seen, that it did not make: a soft
  reset below it and a commit put such a commit's parent under the
  workspace, and `restore ~1` went there (fifty-fourth round: its files
  were from before another writer's push, and the next commit took that
  push back on the ref). The
  other way round holds too: once the sync is undone, a state from after
  it (a mark, or `before-undo`, what the undo wrote over) is refused
  until a sync takes the ref's commits in again, since its files on the
  commits from before would be those commits made again as the writer's
  own (thirtieth round); and once the ref has gone on past where that sync
  left it, such a state is from before the last catching-up, and only its
  files are to be had, in a directory of their own (`nv checkout`). What
  was written after a sync was killed and before the sync that finished it
  is the writer's from before that sync: undoing it keeps it (thirty-second
  round: it was removed, kept only as `before-undo`).
- **Nothing moves while a file is unsettled.** Until the files a sync left
  with both versions are edited and committed, `nv sync` and `nv push`
  refuse, as `git pull` does. A second sync used to forget which files
  those were, and the next commit and push published the markers. A push
  that catches up on the way stops where the catching-up leaves such a
  file: what it sent before, a push not heard back from sent again, is on
  the ref, and nothing after it goes. No undo of that catching-up is
  offered, since going back to before it would have the workspace forget
  what it knows landed (thirty-second round).
- **A merge keeps what each side did to a file's mode** as well as to its
  text: one side making a file executable and the other editing it gives
  an executable file with the edit.
- **A sync that is killed is finished by the next one.** Before it writes
  the first file it notes which tip it is arriving at (`.nv/arriving`);
  whoever finds the note completes that arrival from what is recorded,
  rather than taking half-written files for the workspace's own work, and
  says that it did, and what it wrote. It goes to where the ref was when the
  killed one began: where it stops there at a file with both versions, it
  says how many commits the ref has past that, for `nv sync` once the file
  is settled (thirty-second round). Forty
  pushes killed at a random moment each, with another writer moving the
  ref in between, all recover by `nv push || (nv sync && nv push)`.
- **`nv export` after a sync fetches what it lacks.** A sync brings the
  contents of the tip, not of every commit on the way; writing that
  history into Git needs Git's id of each version, so the missing ones are
  fetched then.

The server still compares paths, not lines: two writers who change
different functions of one file do not both land without a retry. The
second is refused, syncs (which merges) and pushes again. That is one
round trip more than Git's `pull --rebase`, and it is the writer's client
that does the merging, where the files are.

## Who may read and who may write

The server took anything from anyone who could reach it
(mizchi/newvcs#29). Every request bears a key now
(`Authorization: Bearer <key>`), and the server looks at it before it
reads anything else of the request.

- **The server's own key** is a secret of the deployment, `NV_ADMIN`, of
  twenty characters or more. Whoever bears it may do anything in every
  repository, and it alone makes keys. A server given no such secret
  answers every request with 503: a deployment that forgot it is closed,
  not open. (`pnpm dev` writes one into `.dev.vars` for the local server,
  `local-dev-key-not-a-secret`, which is what the tests bear.)
- **A key of a repository** may read it, or read it and write to it,
  or be one of the kinds a team that promotes candidates uses (below).
  `nv grant <url> <label> read|write` asks the server to make one: 32
  random bytes, said once in the answer and kept on the server only as
  their SHA-256, under the label. `nv keys <url>` lists labels and what
  each may do; `nv revoke <url> <label>` takes one back, and the next
  request with it is refused; granting a label again replaces its key,
  and the key it replaced is taken back with it, as by `revoke`: that is
  how a key is changed without its label (asked of the thirty-first
  round, and kept).
  A key opens nothing in a repository it was not given. A key has one
  label in a repository: granting it under a second is refused (409,
  naming the first), as the second took the first's place and the first
  could then not be taken back (twenty-second round).
- **The same key for a second repository**: `nv grant <url> <label>
  read|write <url-of-the-other>` gives the key that has the label there
  the label here too, by its hash. That is how one person has one key
  on a server, and how `adopt/trees?from=` is allowed: taking contents
  over from another repository by naming their ids needs a key that may
  write to the one and read the other. It asked no permission before.
  The server takes the hash as given, from its own key alone: a hash no
  key has opens nothing, and one of a key taken back elsewhere is still
  refused there (twenty-third round, looked at against the node
  stand-in).
  A `from` that is not `/<owner>/<repo>` is refused (400): spelled any
  other way it was taken for no source at all and went past the check,
  which a reviewer given two keys and the server's address found. It
  took nothing over, so nothing was read; it is refused so that it
  never can be. It is held to the names below as the address is.
- **A repository's name.** An owner and a repository are each 1 to 100
  lowercase letters, digits, `.`, `_` and `-`, starting with a letter,
  a digit or `_`, not ending with `.`, with no `..`. Any other name is
  refused (400) before the repository is asked anything. Before
  (thirtieth round), a repository was made under a name with a NUL, a
  line end, a space, a zero-width space, a quote, a backslash or 3,000
  letters in it, and `qé` and `qe` with a combining accent were two
  repositories, as `Q` and `q` would have been. Nothing in these names
  folds or normalizes into another. A repository in use under ASCII
  letters of either case, made before the rule, is still reached by its
  name: the repository is asked, once the key is known and without
  being made, whether it holds a ref, a key or a content. A new one is
  refused.
- **A commenter's key** (`nv grant <url> <label> commenter`) reads, and
  pushes to a ref under the rule [`comm`](comm.md), where issues and pull
  requests are kept, and nowhere else: a push of code with it is refused
  (403) before its body is read.
- **Reading** is everything that changes nothing (`since`, `refs`, `log`,
  `locate`, `fetch`, a GET of an object); **writing** is `push`, `adopt`
  and the upload of a large file. A key that may only read gets 403 on a
  push before its body is read, so nothing of it reaches the bucket.

Whoever has no key cannot make the server keep anything. Asking whether
a key opens a repository stores nothing: a repository's tables are made
when someone with a key first needs them, where before any request for
any name made them (74 KB each on the local server; an empty 4 KB file
now, which is the local server's own doing).

On the client a key is kept outside every workspace, because a workspace
is cloned, forked and handed around: `nv key <url>` reads it from
standard input (so that it is in no shell history and no list of
processes) and keeps it in `~/.config/nv/keys` (`NV_KEYS` names another
file), which is created for its owner alone and is not used at all while
others may read it. A request bears the key kept for the longest address
it is under: a repository, an owner, or a whole server. `NV_TOKEN` gives
one to a single command. A key is never sent over plain http to another
machine: the command refuses before it sends anything.

```
printf '%s\n' "$NV_ADMIN" | nv key https://nv.example.com     # the deployer, once
nv grant https://nv.example.com/me/project ann write > ann.key  # and hands ann.key to Ann
nv key https://nv.example.com/me/project < ann.key              # Ann, once
nv clone https://nv.example.com/me/project main
```

What it costs: the server asks the repository's object whom a key
belongs to before it does anything, one more round trip to it. With
`server/test/bench.ts` cut down to its second row (31 pushes each, three
runs, the local server on a 4-core Linux VM, far slower than the machine
of the table in ["Pushing at once"](#pushing-at-once)): a push of one path took 24.9, 28.2
and 29.7 ms before; 24.3, 29.7 and 31.1 ms with the server's own key,
which is compared without asking the repository; 30.8, 33.6 and 34.4 ms
with a key of the repository. About 4 ms a request here, the same for a
push of 1,000 paths (539 to 634 ms before, 575 to 606 after). Keeping
the answer in the worker for some seconds would take it away, and a key
taken back would open the repository for those seconds: not done.

Speaking https at all was missing from the client: `ureq` was built
without TLS, so a deployed server could not have been reached. It is
built with `rustls` and the system's certificates now (`SSL_CERT_FILE`
too), and each request goes through the proxy `HTTPS_PROXY`,
`HTTP_PROXY` or `ALL_PROXY` names for it, except to this machine and to
hosts `NO_PROXY` names. Tried against three public https hosts through a
proxy that re-signs with a CA of its own: each answered 404, and `nv
clone` said the ref is not there. The price: 127.9 s to 141.6 s to
build from clean (the same VM), 4.87 MB to 6.19 MB stripped, and a
dependency tree of 464 lines where it was 393.

A reviewer who did not write it was given the server's address, a key
that reads one repository and one that writes to it, and told to read or
write another repository, to write with the reading key, to reach
`keys/` without the server's own key, and to make the server store
anything with no key or a made-up one. About 85 requests: odd spellings
of the path, every method, headers that proxies honour, two
`Authorization` headers, uploads of 2 MB with no key. None got through,
and a repository that exists answered as one that does not. The one
thing found is the `from` above. (A `HEAD` that took six seconds was
`curl -X HEAD` waiting for a body: `curl -I` is answered in 60 ms.)

Not done: a key that expires; a key for one ref, or for reading some
paths and not others; a limit on how much or how often a key may write;
a record of which key pushed which commit; a key anyone may read a
public repository with.

## Git reads from it

Git clones and fetches from the server by its own smart HTTP
(`GET /<owner>/<repo>/info/refs?service=git-upload-pack`, then `POST
/<owner>/<repo>/git-upload-pack`), version 2 of its protocol only; it does
not push. A key goes as a bearer, as for nv, or as the password of Basic,
and with none the answer is 401 with `WWW-Authenticate: Basic` so that
Git asks for one. Git's names for nv's commits, trees and contents are
worked out in the Worker the first time a ref is asked for and kept in
the repository's object, never by a push. What it costs and what it
leaves out are in [comm.md](comm.md#through-git).

## `gh` speaks to it

`gh` reads and writes a repository's issues and pull requests through
`/api/v3/` (REST) and `/api/graphql`, as it would a GitHub Enterprise
host. None of the paths it reads is an operation of a repository, so a
repository whose owner is `api` is reached as before. A write is a commit the
server makes on the ref `comm` and lands through its own push path, under
the asking key and its label. A pull request's diff is worked out when
it is asked for, from the paths its head's commits changed, with the
line diff the client uses (`src/textdiff.rs`, in `server/merger`, which
is 158,611 bytes with it where it was 150,121). What it answers and what
it refuses are in [comm.md](comm.md#through-gh).

## Checking a deployment

Every number and check on this page was made against `cf dev` or node's
stand-in. A deployment is checked from outside, by its deployer (no agent
deploys the Worker), with the deployment's own key:

```sh
NV_SERVER=https://nv.example.com NV_TOKEN=<NV_ADMIN of the deployment> tools/check-server.sh
```

It runs the server's scripted checks against that address (`keys.ts`,
`hostile.ts`, `tiers.ts`, `packed.ts`, `links.ts`), then a round trip
through `nv` with keys of a repository, each kept in a file of its own as
`nv key` keeps them: a key that writes starts a ref; a key that reads
clones it and has its file, and its push is refused; a second push lands
and a later clone has it; and once the writing key is taken back, its next
push is refused. It stops at the first check that fails, and names it.
Given a key that reads where it should write, or no `revoke`, it fails
where it should. The server's own key goes over https, or to this machine,
or the script refuses before it sends anything. Each check works in
repositories of its own under the owner `t`, named with the time, and
leaves them: the server removes no repository.

Against `cf dev` on the 4-core Linux VM, at the commit that added it, it
passed in 85 s. Running it found that `packed.ts` still expected the
refusal a push of a content its commit does not name had before the
thirty-ninth round ("not sent"), where the server now says the push
carries a content no commit of it names: the scripted checks are run by
hand, not by `pnpm test`, and one had fallen behind. The refusal was
right; the check now expects its words. And `hostile.ts` and `keys.ts`
send a few requests through node's own client (a body that stops coming,
one sent slowly), which went over plain http whatever the address said:
against a deployment, that was the server's own key, and a repository's,
in the clear on port 80. They go over https where the address says https
now (`test/raw.ts`, held by `test/raw.test.ts`), and no check names the
server's key in what it prints on a failure. `tools/check-server.sh`
leaves the caller's `GIT_DIR` and Git configuration out of the commits it
makes, and takes a push as refused only when the server refused its key,
not when the push failed some other way.

Not in it: `test/e2e.ts` and the benchmarks, which push thousands of times
and measure; and what a deployment is apart from its answers (that the
Durable Object confirms a write with three of five followers, how
repositories spread over machines). Neither has been measured deployed.

## Promoting a candidate (mizchi/newvcs#98)

A team of writers pushes to one ref, `dev`, in parallel. Another ref,
`main`, is moved by nothing but promotion: a supervisor pins a commit of
`dev` as a candidate, a checker records how the checks went on that very
commit, and the server advances `main` to it in one step, only if what
the candidate was pinned with still holds. The first experiment the issue
describes, on the local server: the server's half below, and the client's
in `nv team` (after the list).

- **Kinds of key.** Besides `read` and `write`, a key may be a `worker`
  (it reads and writes as `write` does), a `checker` (it reads, and
  records checks), or a `supervisor` (it reads, pins, promotes, and says
  what is to be repaired). `write` and `worker` keys do not check, pin or
  promote; checkers and supervisors do not push. A checker's key runs
  candidates' code, so it is a checker's in every repository it is
  granted in: granting it anything else anywhere, its own repository and
  its own label included, or making another key a checker's, is refused
  (409) and names the repositories (fifty-fourth round: granted again in
  its own repository as a supervisor's, it was one, and then could be one
  anywhere). Taken back everywhere first, it may be granted anew. The server keeps
  what each key is in every repository in one object of its own, asked
  in the same step as it is told, before the repository grants; a grant
  cut short leaves it refusing more, never less.
- **A ref only promotion moves**: `POST /<o>/<r>/rule/<ref>?rule=promoted`
  with the server's own key (`DELETE` takes the rule away). A push to it
  is refused (403) before its body is read, and again (403) in the step
  that would write, whoever sends it, the server's own key included. A
  push refused for the rule when its headers came stays refused, also when
  the rule is taken away before its body has ended; it is sent again
  (seventy-ninth round). A ref
  with no commit is not put under the rule (409): nothing could start it
  then, neither a push nor a pin (fifty-fifth round).
- **Approved policies**: `POST /<o>/<r>/policy/<id>` with the server's
  own key approves the check policy with that id (the id of the content
  of the file the checks are read from); `DELETE` takes it back, and
  every candidate pinned under it is stale from then on, for good: no
  check is recorded on it and it is not promoted, also once the policy is
  approved again (fiftieth round: a pass recorded while the policy was
  retired promoted the candidate once it was back). A stale candidate is
  pinned again.
- **Pin**: `POST /<o>/<r>/pin/main?from=dev&commit=<id>&expect=<id>&policy=<id>`,
  by a supervisor. Refused (409) unless the policy is approved, `main` is
  at `expect`, and `commit` is on `dev` past `expect`, at most 4,096
  commits past it (413 past that: what a push may take; pin one nearer
  first). The answer is the candidate's number. A later push to `dev` is
  not this candidate. The same pin asked again by the same supervisor
  (commit, `expect` and policy) while its candidate stands, not stale and
  not promoted, is answered with that candidate and `again`, and no second
  `pinned` event (sixty-fourth round: it made a second candidate, and
  checkers following the events checked one commit twice).
  With `pr=<n>` it is pinned for a pull request of `comm`: refused unless
  that pull request is open and of `dev` into `main`, and `main` is under
  the rule `promoted` (409; 404 where there is none), and promoted, it
  merges it ([comm.md](comm.md#merging)).
- **Check**: `POST /<o>/<r>/check/<n>?attempt=<name>&policy=<id>&outcome=pass|fail`,
  by a checker. Under the candidate's own policy, approved, on a
  candidate that is not stale and was not promoted, or refused (409); an
  attempt is recorded once, with who recorded it, and recorded again only
  as it was (also once the candidate was promoted, or its policy retired,
  so that a check whose answer was lost can be asked again: fifty-sixth
  round, it was refused as stale once the policy was). A check that never finished
  records nothing. A promoted candidate takes no new check, whatever
  became of its policy (fifty-third round: one promoted before its policy
  was retired took checks again once the policy was approved again).
- **Promote**: `POST /<o>/<r>/promote/<n>`, by a supervisor. In one
  transaction of the repository: the last check recorded on the candidate
  passed, under its policy, by a key that may still check; the policy is
  still approved; `main` is at the tip the candidate expects; and the
  commits of `dev` from there to the candidate are a line, each on the
  one before, no more of them, nor of their paths and path parts, than a
  push may have (413, fifty-sixth round: a promotion read a chain of any
  length in one step). Then `main` takes those commits as they are, ending at the
  candidate's exact id, and a `promoted` event is appended. Anything else
  is refused (409) with `main` where it was. Two promotions from the same
  tip advance it once: the second finds `main` moved. A promotion asked
  again after its answer was lost gets the receipt it had, and no second
  event. A candidate pinned for a pull request is refused here too if
  the pull request was closed since, or `main` is no longer under the
  rule `promoted`; promoted, the same transaction lands
  the server's `merge` on `comm`, and the receipt says `pr` and `merged`
  (the ref, the commit and the file), both null for a candidate pinned
  for none.
- **Read**: `GET /<o>/<r>/candidate/<n>`, by any key that reads, gives the
  candidate as it was pinned (ref, source, commit, `expect`, policy, who
  pinned it and when), its checks (attempt, policy, outcome, the checker's
  label, when), the newest 1,024 of them in the order they were recorded
  with how many there are (`checked`), and its promotion's receipt, or
  null (sixty-sixth round: every check was listed, about 200 bytes each,
  so that enough of them made an answer larger than may cross from the
  repository's object).
- **Events**: `GET /<o>/<r>/events/all?after=<seq>`, by any key that
  reads, gives the events after a cursor in order (`pinned`, `checked`,
  `promoted`, `said`), each with a number that never changes, a thousand
  at most at a time. `POST /<o>/<r>/say/<label>?candidate=<n>` lets a
  supervisor say what is to be repaired, to the key with that label, as
  one more event (4 KiB at most).

The client (`nv team`, each with the key kept for the repository):

```sh
nv team rule $URL main promoted          # the server's own key
P=$(nv team policy nv.toml)              # the id of main's nv.toml
nv team approve $URL $P                  # the server's own key
N=$(nv team pin $URL main dev $P)        # a supervisor: dev's tip, main where it is now
nv team check $URL $N                    # a checker
nv team promote $URL $N                  # a supervisor; asked again, the same receipt
nv team say $URL w 'f fails: make it pass' $N
nv team follow ./w w                     # a worker: the events since its cursor, into `nv inbox`
```

- `nv team check` clones the candidate's source ref into a directory of
  its own (removed after), reads `nv.toml` from the tip of the target the
  candidate expects, never from the candidate, and records nothing unless
  that file's id is the policy the candidate was pinned with. It checks
  out the candidate's exact commit, which a later push to the source does
  not change, runs the policy's conditions there, and records `pass` or
  `fail` under an attempt of its own. It exits 1 on a failed check. A
  clone or a checkout that fails, or a run that ends without an outcome,
  records nothing. The policy's commands run what the candidate holds,
  so they are given none of the checker's keys: no `NV_TOKEN`, no
  `NV_KEYS`, and a `HOME` and `XDG_CONFIG_HOME` of their own, empty
  (fiftieth round: a worker's test copied `NV_TOKEN` and recorded a pass
  with it on a candidate that had failed). Before it runs anything it asks
  the server what its key may do, with requests refused before they do
  anything (a check and a promotion of candidate 0): a key that may not
  record a check, or that may pin and promote too (a supervisor's, the
  server's own), runs nothing (fifty-first round: a supervisor's and the
  server's own key were there for the candidate's code to find, and the
  server said the key could not record a check only after the code ran).
  On Linux the check makes itself not dumpable before the code runs, so
  that a process of the same user cannot read its `/proc/<pid>/environ`
  or its memory; what started it (a shell, `timeout`) is not covered, and
  a key given in `NV_TOKEN` is in their environment too (`docs/limitations.md`).
  Root reads any process, dumpable or not: a check run by root runs the
  candidate's commands as a user and group of their own, numbered from the
  check's process id (`0x7F000000` and up, which no account is expected to
  have), in a tree and a home given to them that no other user may enter
  (fifty-second round: as root, a test read the key from the check's own
  environment and recorded a pass; fifty-third round: two checks at once
  both ran as user 65534, and one candidate's code wrote over the other's
  tree, which then passed). The commands are given none of the checker's
  environment but `PATH`, `LANG`, `LC_*`, `TZ` and `TERM`, and a `HOME`,
  `XDG_CONFIG_HOME`, `USER` and `NV_STATE` of their own (fifty-third round:
  a key the checker kept in another variable reached them).
  Whatever the commands leave running as that user (a process in a session
  of its own) is stopped and killed when each ends, and before a check
  runs anything as that user: the number comes back with the process id,
  and what one candidate left would write into another repository's check
  (fifty-fourth round: it did, and a failing candidate was promoted). The
  check's directory is root's and may not be listed; the clone of the
  repository and the logs in it are root's alone (fifty-fourth round: any
  local user read the clone, history and all, while a check ran). Nothing
  the check holds open goes to the commands (fifty-fourth round: they were
  handed the pipe the check stops itself through, and a failing candidate
  ended its check with no outcome recorded and nothing said). A check run
  by root needs the `nv` it runs reachable by that user: under a directory
  only root may enter, every condition fails to start, and nothing is
  recorded.
  A check that was killed leaves its directory; the next check removes
  those whose process is gone.
- A ref started on a commit another ref has (`nv remote <dir> <url> dev`
  in a clone of `main`, then a push) is cloned with that ref's history up
  to there: the answer to `GET /refs/<ref>` names the ref and the position
  (`origin`), and a workspace with no commit takes that history first
  (fifty-first round: such a ref could not be cloned, nor a candidate of
  it checked).
- `nv team follow` takes the events after the workspace's cursor
  (`.nv/team-events`, a number in the events of the repository it names,
  for the label it follows as: in another repository, or as another label,
  the workspace starts at the first event) into its
  inbox, in order; what is said to another
  label is passed over. The inbox is written before the cursor moves: a
  kill between the two gives an event again, with its number, and never
  loses one.

### Who works where, and where a commit came from

- `nv team scope <url> <ref> <minutes> <path>...` declares the paths the
  key works on in a ref (`POST /<o>/<r>/scope/<ref>?ttl=<seconds>`, a
  path to a line, from a key that may write): in place of what the same
  label declared there before. Refused, naming the holder and until when,
  while another label's declaration holds one of them, or a directory above
  or below one, the names folded as for spellings (`SRC/A` is `src/a`); a
  path no tree may have is refused as a push's would be, and so is one with
  `.gitmodules` or `.gitattributes` as a directory on its way. A ref a push
  could not start (`MAIN` beside `main`, `main/x`) takes no declaration. At
  most 256 paths, and a label holds declarations on at most 64 refs at once:
  a 65th is refused (409) until one is released or lapses, so taking a key
  back lets go of at most 16,384 paths in its one step (sixty-third round:
  6,000 refs of 256 paths each, on refs nobody pushed to, held the
  repository 4.3 s). The server takes a time in seconds, from one second to
  a day (`ttl`), 1,800 seconds where none is given; `nv team scope` takes
  minutes, from one to 1,440.
- A declaration holds for its time after its holder last declared or pushed
  to the ref: a push by its label keeps it. Past that it lapses, with a
  `lapsed` event, at the next write to the ref's declarations, the next
  push to the ref, or the next declaration by its label on any ref; `GET /<o>/<r>/scope/<ref>` (`nv team scopes`) leaves out
  what has lapsed and writes nothing. `nv team release` (`DELETE`) lets go,
  with a `released` event. Declaring is `scoped`. `nv team events` and
  `nv team follow` give all three.
- A declaration refuses nothing but another declaration. A push into what
  another label declared lands, as any push of different paths does (writers
  do not queue behind each other), and its answer names each such path, who
  declared it and the path declared; `nv push` says so on stderr. The same
  push sent again gets the same answer, these included. A ref with no
  declaration asks nothing more of a push than whether it has one. One with
  declarations asks, of each path pushed, about itself and each directory on
  its way: a push costs its own paths, not how much is declared. Measured
  under `cf dev` on the 4-core Linux VM, a push of 100,000 paths with 60
  labels of 256 paths each declared (15,360) took 38.4 s before and held a
  read of another repository as long; after, 3.4 s, beside 3.3 s with none
  declared (fifty-fifth round).
- The label `server` is what the server's own key is recorded as: no key is
  given it.
- A commit the server puts on a newer tip is another commit than the one its
  writer sent: its parent is the tip, and a signature made over the old
  parent is dropped (round 32). Both ids are kept, with the ref, the
  position, the label of the key that pushed and when; and where a signature
  was dropped, the commit as it was sent, so that the signature can be
  checked against what it was made over. `GET /<o>/<r>/provenance/<id>`
  (`nv team provenance <url> <id>`) answers for either id; a commit that
  landed as it was sent has nothing to answer (404). A commit sent to two
  refs and put on a newer tip on each is known by its id as both:
  `landings` lists them, and `nv team provenance` names the others
  (fifty-sixth round: it gave one and said nothing of the other). It lists
  the first 64, by when they landed, and `landingsCount` says how many there
  are; `sent` and `sentCount` likewise (sixty-seventh round: a commit sent to
  6,000 refs made an answer of 2.23 MB, and at some 90,000 it would pass what
  may cross from the object). A commit that landed as another and was then sent on itself, by a writer that had synced it, and landed again as a third, is answered for with `sent`: where it went next (sixty-fourth round: asked of the second, only how it came was said). The client holds the
  answer to the id it asked of, and the kept commit to the id it is said to
  have. Only a commit that landed as another is written down, and only one
  that lost a signature keeps its bytes twice; a commit that lands as sent
  is not hashed again for it. Measured on the 4-core Linux VM under
  `cf dev`, the code before and after alternately, twice each: a push put
  on a newer tip 22.6 and 22.9 ms before, 23.4 and 23.4 after (median of
  41); a push of 1,000 paths 143.0 and 143.9 ms before, 143.7 and 145.5
  after; 64 writers on one repository 131 and 132 pushes a second before,
  128 and 125 after.

Tested in `server/test/promote.test.ts`, through the Worker, and end to
end in `a_team_promotes_the_checked_candidate_and_nothing_else`,
`a_checker_keeps_its_key_from_the_candidate_and_a_follow_its_place_per_repository`
and `a_team_declares_what_it_works_on_and_finds_a_commit_by_the_id_it_was_sent_with`
(`tests/remote.rs`). Not done: a checker that reuses a checkout instead
of cloning the source each time, a check run in a sandbox (the policy's
commands run as the checker's user, in the clean checkout), and a
declaration that a workspace keeps alive by itself while its writer works
without pushing (it lapses unless declared again).

## Where the server keeps contents

The server kept each file's content as an object of its own in the bucket,
under the repository's name, and every byte went through the worker. It
now keeps two kinds of object, both named by what is in them and so
written once:

- `packs/<hash>`: the contents that came with one push, end to end. Where
  each is in the pack is a row in the repository's own table.
- `objects/<id>`: one content by itself, for what a writer sends outside a
  push because it is large (a megabyte or more). It is streamed into the
  bucket under its own name and hashed on the way, and never held whole:
  the last piece is held back until the hash is known, and bytes that do
  not hash to the id fail the write, which the bucket then never keeps.
  Before (thirty-second round) it was written under a name of its own,
  checked, copied and removed: a wrong id cost the bucket a write, a
  copy's read and a removal of all of it. A content the bucket has is
  read through and checked, and not written again. On `cf dev` (one run
  each, the code before and after in turn), contents of 8 and 15 MiB
  are written in 393 and 531 ms where they took 868 and 1,238 ms, and a
  wrong id of 64 MiB is refused in 2.6 to 3.0 s where it took 3.4 to
  3.6 s.

Names are not per repository, so the same content is stored once for all
of them. What a repository may read is what its table says it was given:
another repository asking for the same id gets a 404 until it has sent the
bytes itself. Knowing a hash is not having the content.

Against a local `cf dev`, the same requests before and after:

| | one object per file | packs | packs, compiled hash |
| --- | ---: | ---: | ---: |
| Push of 200 small files: writes to the bucket | 200 | 1 | 1 |
| Push of 200 small files (335 KB) | 99 ms | 46 ms | 21 ms |
| Fetch of those 200 | 54 ms | 15 ms | 14 ms |
| Push of 2,000 small files (3.5 MB) | 1,195 ms | 392 ms | 157 ms |
| Fetch of those 2,000 | 1,584 ms | 103 ms | 100 ms |
| 8 MB by itself | 597 ms | 362 ms | 106 ms |
| 256 MB by itself | 9.9 s | 11.4 s | 3.0 s |

The times are of a simulation on one machine, where a write to the bucket
costs no network; the count of writes is what carries over, since the real
bucket is billed and rate-limited per operation. Locally nothing stops a
worker from holding 256 MB, so the old server passes the last row where a
deployed one would not; after the same requests its `workerd` held 1.6 GB
against 0.9 GB for the new one, which is suggestive and no more.

The last column is the same server with its hashing changed. The first two
hash in JavaScript, which the local runtime does at about 25 MB a second,
and that was most of a push and nearly all of a large upload. The server
now hashes with the `blake3` crate nv itself uses, compiled to WebAssembly
with SIMD (`server/hasher`, 28 KB as `server/src/blake3.wasm`, rebuilt by
`pnpm run build:hasher`): 2.2 GB a second in node against 98 MB a second
for the JavaScript one there. With the hash left out altogether the 256 MB
upload still takes 2.75 s, so what is left is the stream and the local
bucket. The compiled side allocates nothing and holds one hasher; a
content being hashed while another arrives has its 1.9 KB of state kept on
the JavaScript side, so an upload that is abandoned leaves nothing behind.
A test hashes the same bytes with both, at sizes around every boundary and
in pieces of any size.

`nv push` sends a file of a megabyte or more by itself ahead of the push
that names it, and `nv sync` fetches such files one by one; a test pushes
fifty small files and one of 3 MB and finds one pack and one object in the
bucket.

### Compressed, one content at a time (#30)

The server kept every content as it is. For the last 300 commits of oxc
that is 207.5 MB, where Git's pack of the same commits is 16.9 MiB. A
client now sends each content of a push as a zstd frame where the frame
is the smaller (`?z=1`: a byte that says how, and for a frame how many
bytes it holds), the server keeps the frame as it came, and hands it back
as a frame to a client that asks for frames. The server never compresses.
It reads a frame for three things: to work out the name of what is in it,
which is still never taken on anyone's word; to merge a `merge=union`
path; and to answer a client that does not take frames.

A ref started from nothing, given oxc's last 300 commits with a push
each and then cloned three times (a 4-core Linux VM, the local `cf dev`,
both binaries against the same server):

| | as it is | frames |
| --- | ---: | ---: |
| What the bucket holds of 18,754 contents | 207.5 MB | 35.2 MB |
| The first push, the whole tree (17,535 files, 87 MB) | 9.7 s | 7.9 s |
| The other 299 pushes together | 33.1 s | 28.9 s |
| A clone | 6.1–6.5 s | 4.9–5.1 s |

Nothing is slower for it: there is less to send, to hash on the way in
and to write. A push of contents sent as they are, which the server's own
tests still make, costs what it did (`bench.ts`, one path: 24–31 ms
before, 23–27 ms now; a thousand paths: 538–582 ms before, 476–486 ms
now, on the same VM, where the numbers of the table further up are from
a faster machine).

What a frame may be is decided before it is read. It says how large its
content is and how much memory reading it takes; a frame that holds more
or less than was said of it, that has bytes after it, that needs a
dictionary, or that asks for a window of more than 16 MB is refused, and
a content sent compressed is 16 MB at most. A frame of 2 KB that unpacks
to 64 MB is refused after the megabyte it was said to be, not after 64.
The client holds a server's answer to the same: `tests/lying_server.rs`
has a server say a byte more, a byte less, eight megabytes of nothing
and no frame at all, and nothing is written. The decoder is the client's
own: libzstd, at the version the client links (1.5.7, held to it by a
test), compiled to WebAssembly (`server/unpacker`, 131 KB as
`server/src/unpacker.wasm`, rebuilt by `pnpm run build:unpacker`),
checked against Node's own zstd at three levels. Until round 20 it was
`ruzstd` 0.8.3, a decoder written apart, and it took frames libzstd
refuses: a block of literals that regenerates more than a block may hold,
a block larger than the frame's window or its content. One such push and
no client could sync or clone the ref. The server now takes only what the
client reads; `server/unpacker` checks that on thousands of frames made
by hand, with libzstd as the oracle. It is faster too: 10 MB of text at
level 3 unpacks at 350 MB a second in node 22, where `ruzstd` made 130
(4-core Linux VM).

Large is now what is large as it is sent. A snapshot of 1.7 MB is a frame
of some tens of kilobytes and goes with the push; before, each version of
it went to the bucket by itself, whole (21 of the 300 commits' contents,
30 MB of the 207). A file whose frame is a megabyte or more still goes by
itself and is kept as it is.

Not done: one content is compressed by itself, so two versions of a file
share nothing, which is where Git's pack is half the size; a large file
sent by itself is not compressed; contents the server took before this
stay as they are. A server from before this takes each frame for a
content and refuses every push of a new client ("names contents this
repository was not sent"), and the client says so; a new server takes
both.

### What a ref may hold, and what a push looks like

What the fifteenth round's server reviewer asked to have written down:

- **Names.** Two names are one on a ref, and the second is refused, when
  a file system that folds them takes them for one: case folded in full
  (`ß` and `SS`, `ı` and `I`), composed and decomposed characters (APFS,
  HFS+), the characters HFS+ leaves out of a name (U+200C to U+200F,
  U+202A to U+202E, U+206A to U+206F, U+FEFF), and what NTFS drops or
  stops at (dots and spaces at the end, a `:` and what follows). The check
  of `.git`, `.nv` and a link at `.gitmodules` folds further, through
  Unicode compatibility (`ｇｉｔ`) and NTFS's short names (`GIT~1`),
  since a name that is any of those to some program is refused whether or
  not a file system takes it so; two names of one ref are compared only
  as file systems compare them. A backslash, a `:` stream, and NTFS's
  reserved names (`CON`, `NUL`, `COM1`) are taken: nv does not run on
  Windows, and Git takes them. So `a\b` is one name beside the directory
  `a` and its `b`, on the server as on the client (`manifest::fold_name`
  folds no `\` either); the thirty-first round asked, and both were left
  as they are.
- **Names of refs.** A ref is started beside the others only where Git's
  loose refs could hold both on a file system that folds case: not where
  one name is a directory of the other's (`feat` and `feat/x`), nor where
  they differ only in case (`main` and `Main`), nor, as the twentieth
  round found, where the two hold together (`a` and `A/b`) or spell a
  directory they share two ways (`feat/x` and `FEAT/y`, which such a file
  system writes into `feat/` and lists back as `feat/y`).
- **The files Git reads from a tree** (round 20). Where Git reads
  `.gitmodules` or `.gitattributes`, under any name a file system takes
  for one, there is a file: no directory, no other repository's commit,
  no link at `.gitmodules`, and neither as a directory on the way to a
  path. And the file is held to what Git's `fsck` holds it to, as a Git
  remote that checks what it is pushed (GitHub does) would hold the
  exported history: of `.gitmodules`, each submodule's name has no `..`
  between slashes, its `url` and `path` are not options and its `url`
  writes no newline where Git asks for credentials, and its `update` is
  not a command; of `.gitattributes`, no line is 2,048 bytes or longer
  and the file is 100 MB at most. `server/src/fsck.ts` on this side and
  `src/fsck.rs` on the client's agree on 2,712 files made from pieces,
  and both agree with Git 2.56's own `fsck` on each
  (`tests/dotfile-cases.txt`; a Git before 2.44 took 14 of them that
  `url_normalize` refuses, such as `https://u@e.com@f/x`). A client holds what a server hands it to
  the same, before it writes. A directory handed over whole is checked
  for the names, not for the contents of the files below it (see
  `limitations.md`).
- **Merges** (`docs/artifacts.md`, step 5). A ref's history is one line
  of commits, each on the one before by its first parent; a merge on it
  is a commit of up to 128 parents, none twice, its changes against the
  first. The commits of the lines it merged are its side commits: kept
  beside the line, not on it, and handed over by
  `GET /<owner>/<repo>/sides/<merge>?after=N` (read permission), oldest
  first, with `more` where there are more. A page holds 4 MiB of
  commits as they are kept, and one commit at least, which may be larger;
  in hex in JSON the answer is twice that and more. A push
  of a merge brings its side commits, each after what it stands on, down
  to commits the ref has on its line or as side commits of its merges,
  through the refs it was started on up to where it was;
  a commit of the push that no merge of the line reaches, a side commit
  on what neither the push nor the ref has, or one that sets a directory
  whole is refused (400), and the contents of side commits are held to
  what a line commit's are. Only the server's own key may push a merge
  (403 otherwise), as following a Git writer does; a client sends its
  merges with `--flatten`. A merge pushed behind the tip is rebased on its
  first parent, its other parents kept, unless a side commit or another
  parent is a commit of the push's own line, which the rebase would give
  another id: that push is answered 409 `{ status: "moved" }`, and
  nothing lands. A side commit the ref has already, on its line or a
  merge's, is the ref's and not kept again as the new merge's. A merge
  promoted to another ref takes its side commits with it. A server or a
  client built before merges cannot read a ref that has one: the client
  refuses it, and the server would hand Git a merge of one parent. `comm` takes no merge, not even one that brings nothing. Git's ids
  of a merge and its side commits name every parent, and a fetch, a
  clone and the mirror send the side commits with the merge. A sync
  asks for the side commits of each merge it is handed before it keeps
  any commit, each held to its id and to standing on what the store has
  or what came before it.
- **A file where a directory is to be.** A change at `x/y` where the ref
  has a file `x` replaces the file: `x` is gone from the tree that
  follows, as when Git writes a directory where a file was.
- **A rename only in case** (`README` to `readme`) in one commit is a
  removal and an addition, and is pushed as one; two commits that each
  hold one of the spellings, the first never removed, are refused.
- **A push** is `POST /<owner>/<repo>/push/<ref>?after=N&commits=M`,
  its body frames (a little-endian u32 of the length, then the bytes):
  the `M` commits, oldest first, each on the one before (or, from the
  server's own key, a line with merges: see "Merges" below); with
  `stated=1`, one frame saying, for the paths the commits change
  that `.gitattributes` merges by union, what each was at the chain's
  base and the rules above it, so that the server can merge them: JSON as
  nv writes it, byte for byte (no whitespace, its keys in nv's order, each
  path once); any other spelling of the same statement is refused as not
  well formed (seventy-fifth round); then
  the contents the commits name. With `z=1` each content's frame (its
  u32 counts what follows) starts with a byte: 0, and the bytes as they
  are; or 1, a little-endian u32 of how many bytes the content holds
  unpacked (not the length of what follows it), and the zstd frame, to
  the frame's end. `after` is where the pusher last saw the ref; the
  answer carries what the ref took after it. A push without one is
  taken, and its answer carries nothing the pusher missed: the server
  does not know where it stands. The client always sends it.
  A zstd frame is one with nothing after it, no
  dictionary, no checksum, a window of 16 MB at most, and exactly the
  bytes it said it holds; anything else is refused (`server/unpacker`).
  A client takes a frame the server hands it when it unpacks to exactly
  the bytes it was said to hold, 16 MB at most, and those hash to the
  content's name; what the server took, a client can read.
- **What one request may be.** A push's body, a list of ids and the
  directories handed over are held whole in memory, and are 32 MiB at
  most; a content sent by itself is streamed into the bucket, and is
  4 GiB at most, the most a file nv records may be. What a push's
  commits carry is bounded too, and looked at in their bytes before any
  of them is decoded: 100,000 paths changed over all its commits, and a
  commit's header and message of 1 MiB; past either the push is refused
  (413) and nothing of it is taken. Its contents are the ones its
  commits name, what its statement names to merge with, and the files
  the files below a directory it sets whole: more frames than those come
  to, the files of each distinct directory below counted once, are
  refused (413) before any is hashed, and a content none of them names
  is refused (400) before anything is written to the bucket. Before
  (thirty-ninth round), a push of one path carried 200,000 tiny contents
  nothing named, in 2.6 MB: each was hashed and kept, readable by id,
  while another repository's requests waited 6.2 s; 420,000 failed in
  the runtime after 4.7 s, its pack written. And beside a directory set
  whole (eighty-ninth round), the room was the files below it counted
  once for each path, and what filled it was not held to their names:
  one link to 3,000 directories of the same 64 files carried 190,000
  contents nothing named, hashed and kept in 4.1 s while another
  repository waited; it is refused in 0.19 s now. Within the body's 32 MiB, one commit
  of 300,000 paths, or of a message of 30 MiB, held the server for 34 to
  40 s and 14 to 19 s, every other request waiting behind it (thirty-second
  round; **A push holds the server for as long as its paths**, below).
  The client keeps a push within the paths and the body: what it gives a
  new ref of the history below it goes in as many pushes as that takes. Its own
  commits past the bound are refused by the server, which says to push
  fewer at a time or to make a commit that changes more as several.
  A length said up front past either is refused (413)
  before a byte of the body is read, and a body that runs past it, said
  or not, is refused when it does. A body that has not come whole within
  30 s and a second for each 256 KiB it said it would be is given up on
  (408), and one that said no length is given a second for each 256 KiB
  that has come (twentieth round: it was given the time of the most it
  might be, 158 s for a byte every 5 s); one that said no length, and a content streamed into the bucket,
  also when nothing of it comes for 20 s. What a push unpacks in all is at most
  16 MB more than 32 times its body, or it is refused (413) before the
  frame that would take it past is read: a few kilobytes no longer make
  a gigabyte of work. The client keeps within both bounds and sends what
  would take a push past them by itself, as it sends a large file: the
  heaviest as sent first where the body is too long, the most compressed
  first where it would unpack too much. A push hashes its contents a
  megabyte at a time and lets other requests go between. None of it costs
  a push anything to speak of: `bench.ts`, run with the code before and
  after in turn on one local `cf dev` (a 4-core Linux VM, medians of 15,
  three rounds each), one path 29–35 ms before and 29–34 after, a
  thousand paths 504–537 ms before and 491–565 after.
- **What crosses to the repository's object.** workerd refuses a value
  of more than 32 MiB between the Worker and the object, counted as it
  is serialized, and a list of small objects serializes to two or three
  times its bytes. Directories handed over (`adopt/trees`) cross as
  bytes and numbers, in parts of 4 MiB or 65,536 directories, the
  directories below before those above, each part one step of the
  repository: a directory the repository knows has every directory below
  it known. One it knows already, handed over again, is neither checked
  nor noted again: only where its entries begin is read, for the files
  below it still to be sent. That reaches below it too: a directory
  handed over in an earlier adoption, whose files were never sent, is
  walked for them when a directory above it is handed over alone, 65,536
  entries a step, and they are named as missing, or taken over with
  `from=` (ninetieth round: they were not named, and the push that set
  the directory was refused for them). Other repositories are meant to be
  let in between the steps; on `cf dev` none got in (ninety-first round):
  a one-entry adoption above a chain of 6 directories of 65,536 files
  each, handed over level by level, took 6.7–7.1 s each time it was sent,
  with another repository's `GET refs` waiting as long, until a push set
  the chain; with 1,080,000 files below never sent it took 18.7 s and
  answered 72 MB of names (see `limitations.md`). Before (sixty-fourth round), a flat
  directory of 520,000 entries handed over again took 4.5 s, and four at
  once 15–16 s while another repository waited 8–10 s; now four at once
  take 1.5 s, and the other waited 0.8 s (`cf dev`, the 4-core Linux VM).
  The files below are found once each by a table of their ids rather
  than by sorting them (0.6 s of an adoption of 520,000 files of one
  content). A tree object of more than 31 MiB is refused (413). Before
  (twenty-ninth round), 20 to 31 MiB of directories, under the 32 MiB a
  body may be, were refused with workerd's own words. The parts cost:
  16 MiB of flat directories (66,314) took 8.0–8.8 s before and 9.7–10.6
  s after on `cf dev` (a 4-core Linux VM, two runs each), about 0.25 s
  for each step of the repository; 31 MiB took 23 s. An adoption under
  4 MiB, as linking a directory of oxc is, is one step as before.
  The Worker reads each directory from its bytes, its entries never
  objects of their own, and holds the ids of the files below them end to
  end, 32 bytes each, sorted once to be made unique. The ids it asks the
  repository about, those taken over `from` another, and those named in
  the answer cross and are written the same way; the repository writes
  what each directory holds 25 entries to a statement. Before (thirtieth
  round), every entry was an object and every id a string of hex on both
  sides. One directory of files the repository lacks, on `cf dev` (a
  4-core Linux VM, a fresh server for each run, `workerd`'s peak
  resident memory over what it held before):

  | Entries (tree) | Before | After |
  | --- | ---: | ---: |
  | 100,000 (4.6 MiB), all missing | 9.5 s, +370 MB | 2.5 s, +106 MB |
  | 100,000, none missing | 2.6 s, +236 MB | 1.0 s, +83 MB |
  | 520,000 (23.8 MiB), all missing | 42.7 s, +1,329 MB | 7.3 s, +265 MB |
  | 520,000, none missing | 12.1 s, +848 MB | 7.2 s, +210 MB |

  Measured again later on a busier VM, the third line took 8–10 s, with
  the same memory. Of the 265 MB, the body and the directory read from
  it take about 77 MB, the ids and the repository's answer about which
  it holds 60 MB, the bucket's write of the directory 76 MB, and the
  parts and what crosses 67 MB. Run in node, it is 68 MB where it was
  627 MB (`an adoption of one large directory holds a few times its
  bytes, not an object for each entry`). Before each step that writes
  (a part, contents taken over, placing them), an adoption lets other
  requests go first for 5 ms (below, **A key is taken back**). A push's
  commits cross as one value of their bytes end to end, each
  decoded once on each side, and the ids an adoption asks about in calls
  of 16,384. A push of one commit of 1,000 paths on the tip took 390–424
  ms before and 401–415 ms after (medians of 15, three runs before and
  two after, a fresh `cf dev` each).
- **What one request that reads may name.** `locate`, `fetch/objects`
  and `fetch/trees` name 4,096 ids at most. A body that would hold more
  is refused (413) before it is read through, and the repository is not
  asked: each id is a lookup in the repository's own table while every
  other request of the repository waits. Before the bound, 400,000 ids
  sent by a key that may only read held reads of the repository for
  14.5 s (`fetch/objects`) and 9 s (`locate`) on `cf dev` (a 4-core
  Linux VM, twenty-eighth round); now they are refused in 0.1 s, and
  4,096 take 0.5 s there, as many lookups as a request can make. The
  client asks for 4,096 at most at once, and for the rest in turn. An id
  is 64 hex digits (32 bytes in `locate`), and a list with anything else
  in it is refused (400), not passed over (twenty-ninth round: a line
  that was not an id was left out of the answer, as if it named nothing
  the repository has).
- **The directories a `fetch/trees` hands back** are those it names and
  the directories below them, a level at a time, until 4,096 directories
  or 8 MiB past the first of them; the client asks again for those it
  still lacks, as many times as it takes. Before (twenty-ninth round),
  one id of a directory with 50,101 directories below it, sent twice at
  once by a key that may only read, took 11.9 s each, and a `refs` of
  the same repository waited 4.0 s (3.7 s for another repository, on
  `cf dev`, a 4-core Linux VM); now each answer is 4,096 directories in
  1.7 s, and `refs` waited 0.5 s. The first directory is not bounded: one
  flat directory of 520,000 entries (23.8 MiB) is handed back whole. It
  was checked when it came in, and a read looks in it only for the
  directories it names. Before (sixty-fourth round), each read checked
  every entry again and made an object of each: one read by a key that
  may only read took 2.3–2.9 s, four at once 6.3–7.5 s, and a `refs` of
  another repository waited 2.2 s; now one takes 0.51 s, four at once
  1.6 s, and `refs` waited at most 1.2 s (`cf dev`, the 4-core Linux VM,
  with other reviewers' load on it).
- **An answer of contents is made as it is read.** A fetch reads the
  bucket a span of a pack at a time, at most 16 MiB and eight reads ahead
  of what it has handed over, and unpacks a content kept compressed only
  when its turn comes: it holds about that and one content, however many
  it names. Before, it unpacked every content named and held the whole
  answer before a byte of it went: sixteen contents of 16 MiB, pushed as
  550 bytes each, took 977 MB more of `workerd`'s memory while the asker
  had read nothing, where a deployed Worker has 128 MB; now 32 MB.
- **An answer goes a piece at a time, and an asker that stops is given
  up on.** Every answer made as it is read hands the runtime pieces of
  256 KiB at most, each made when the runtime asks for the next, which
  it does once the one before has gone on: an asker that stops reading
  holds a piece of its answer in the Worker, and what the network holds.
  An answer whose asker takes nothing for 20 s is given up on, and what
  it held is let go of. Before (thirtieth round), a content went to the
  runtime as one value and a commit as parts of 512 KB of hex. Pieces of
  64 KiB made a `since` of 16.8 MB of commits a quarter slower on `cf
  dev`; with 256 KiB it is read whole in 0.98 s where it took 1.04 s
  (1.20 s and 1.30 s with `inline`; medians of 15, two rounds each).
- **Contents unpacked for answers are bounded in each isolate.** A
  content kept as a zstd frame of a few hundred bytes may be 16 MiB
  unpacked, and an answer holds it until its asker has taken all of it.
  It cannot be unpacked a piece at a time for less: a frame may refer
  back across all it holds. So the answers of one isolate hold 32 MiB of
  contents unpacked at most, one content always let through where
  nothing else is held; an answer waits for its turn, 30 s at most, and
  is then refused (503, `Retry-After: 5`) where it has not begun, or cut
  where it has. A client that takes frames (`z=1`, as nv's does) is
  handed contents as they are kept, and never waits for this. What one
  answer holds is believed while its asker reads: one the runtime let go
  of without a word stops counting 25 s after its last piece. Twenty
  readers that read 64 KB and stopped, on `cf dev` (a 4-core Linux VM,
  a fresh server for each run, `workerd`'s peak over what it held
  before; each reader held its connection 6 s):

  | Twenty stalled readers of contents of 16 MiB kept as frames | Before | After |
  | --- | ---: | ---: |
  | `GET objects/<id>` | +537 MB | +31 to +34 MB |
  | `fetch/objects` of all of them, without `z` | +795 MB | +77 to +165 MB |

  After, all twenty took 36.5 s: two were served at a time, and those
  still waiting at 30 s were refused. The memory left over in the second
  line is contents unpacked one after another, two at a time, before
  the runtime let them go.
- **The answer to a push from far behind** carries every commit the
  pusher missed. Where they are more than one answer from the repository
  holds (16 MiB), it is JSON without contents, and the client fetches
  the contents it wants after it, as it does those it was not handed (a
  review of mizchi/newvcs#49: the Worker held all of them at once, more
  than it has, after the push had landed). The commits the push landed
  as they were sent come last, with their ids and no bytes: the pusher
  has them.
- **An answer of commits is made as it is read.** `since` and the answer
  to a push ask the repository for a page of commits of 1 MiB at a time,
  other requests going between, and write each commit's JSON, its bytes
  in hex, in parts of 128 KiB of the commit (256 KiB before the
  thirtieth round). With `inline`, the length of the JSON is
  worked out first from the commits' lengths, and the contents follow
  it. Measured on `cf dev` (a 4-core Linux VM; `workerd`'s peak resident
  memory over what it held before, a fresh server for each run): an
  answer of 16 commits of 1 MiB (30 MiB of JSON) took 402 MB more and
  1.8 s before, 56 MB and 0.4 s after; one commit of a 30 MiB message
  (60 MiB of JSON) 213 MB and 2.5 s before, 121 MB and 0.3 s after; a
  push of 4,096 small commits 109 MB before and 76 MB after, both in
  1.3 s (a push of 80,000, before the bound below, 859 MB and 471 MB).
  On `cf dev` the object runs in the same process, and the numbers count
  it too. Four of the first at once held a `refs` of the same repository
  for 6.2 s before, 0.5 s after; two of the second, 5.1 s and 0.5 s.
  Eight readers of a `since` of 16.8 MB of commits with `inline` (24
  commits of 700 KB) that read 64 KB and stopped took 172–200 MB more
  before the thirtieth round and 136–206 MB after (four runs before, five
  after); eight that read the whole answer took 187–204 MB before and
  137–219 MB after (two runs and three).
  That is the making of eight answers at once, each reading the commits
  twice, not what the stalled ones hold: each holds a page of commits and
  a piece.
- **`log/<ref>`** is asked of the repository 8,192 commits at a time
  and written as it is read. Before (thirtieth round) it was one value
  from the object, which failed past the 32 MiB that may cross (the
  reviewer's history of 409,601 commits); those 409,601 commits are now
  35.5 MB of JSON in 1.85 s on `cf dev`.
- **A push carries 4,096 commits at most** (`commits=` a whole number
  of 1 to 4,096, said as digits and nothing else). More is refused
  (413) before the body is read, and the client refuses to send it and
  says how to make the commits fewer: a push lands whole, and splitting
  it would land part of it. A push whose frames are fewer than the
  commits it says is refused (400) with both numbers, where before
  (thirtieth round) it was told "a push carries a commit".
- **Each parameter is said once**, but `under`, which names as many
  directories as a client sees: a request that says another twice is
  refused (400). Before (thirtieth round), `commits=1&commits=5000` was a
  push of one commit and `commits=5000&commits=1` was refused as too
  many; which of two a request meant is not the server's to guess.
- **A position past the ref's end is refused** (400), for `since`, `log`
  and a push alike: nothing has been there for anyone to have seen.
  Before (thirty-second round), `since` and `log` answered with no
  commits and the ref where it was, and a push with `after=` past the end
  was taken as if it were at the end. A ref that does not exist is 404
  ("no such ref") for `log` as for `since` (sixty-seventh round: `log`
  answered 200 `[]` whatever `after` said). `z` and `stated` are 1 or 0, and
  anything else is refused (400), where before any value but 1 was 0.
- **A key is taken back** by `DELETE /<owner>/<repo>/keys/<label>` with
  the server's own key, which `nv revoke <url> <label>` sends: 204, or 404
  where no key has that label. What its label declared it works on goes
  with it, with a `released` event for each ref (fifty-sixth round: the
  declarations held others out until they lapsed). A request it began whose body was still
  coming is asked about its key again once the body has come, and refused
  (403) before anything is made of it (twentieth round: a push begun
  before the key was taken back landed after). The question is asked
  again inside the repository's own transaction, with the write it
  allows: a push, a merge the server lands, contents put, and an
  adoption, which also asks again whether the key reads the repository
  it takes contents over from (twenty-second round: a key taken back
  between the first question and the write still landed a push, and
  still had another repository's contents handed over).
  An adoption in parts asks in each part's transaction, so a key taken
  back before a part is refused by it (403), and the parts before it
  stay: each is a directory whose directories below are all known, and
  nothing of a ref. Deployed, the repository's object takes requests in
  the order they come, so a key taken back should land between two
  parts; that was not measured. Where the Worker and the objects run in one process (`cf dev`,
  `workerd`), each part, once answered, made the next call at once and
  nothing else got in: a key taken back 0.5 s or 1.2 s into an adoption
  of five parts of 60,000 entries was taken back once all five had
  landed, under it (thirtieth round). An adoption now lets other
  requests go first for 5 ms before each step that writes, and the same
  adoption is refused after one part and after two. A key taken back
  2.6 s in, while the last parts are written, still reaches the Worker
  only once the adoption has answered, through `vite` or straight to
  `workerd`, and all five land; why the runtime holds it is not found.
  An adoption of 520,000 entries took 9.9 s before and 10.2 s after
  (medians of three, alternated), with the same memory. Letting others
  go first inside the Worker's own loops as well cost 11% more memory,
  and was left out.
- **A ref is started on a commit one of the repository's refs has, and
  holds what that commit holds.** Its first push is checked against that
  commit's tree, and so is every push after it: a name beside one the
  commit has that a file system folding case takes for it is refused,
  and so is the removal of a path it does not have. Before (thirty-first
  round), a new ref held only what its own pushes had added: `readme`,
  refused on `main` beside `README`, landed as the first commit of a ref
  started on `main`'s tip, and the ref then held both. The spellings the
  ref the commit is on held at that commit are copied to the new ref, as
  they were there and then (a path the other ref changed since is spelled
  again from what it was at that commit, through every ref it was started
  on in turn: what the change that last set it or a directory above it
  left there, then every change below it after that one, in order, and a
  file above it that a change below made a directory since; eighty-second
  round: a directory made a file after that commit was spelled as the
  link that set it, or as nothing, and the new ref took `L/d/Z` beside
  the commit's `L/d/z`). That is the one push whose cost is the tree's and not the
  push's: starting a ref on a commit of 100,000 paths takes 0.26 s on
  node and 0.7 to 4.7 s on `cf dev` (a 4-core Linux VM shared with other
  servers; the next push to it is 1 ms on node), and the ref keeps rows
  of its own for every path, as `main` does. It is the tree's once for
  each ref on that way whose paths changed since: the fifty-eighth round
  started each of 14 refs on the first commit of the one before, after
  that one had changed all of 20,000 paths, and the start took 3.2 s at
  the second level and 19.6 s at the fourteenth (`cf dev`), holding every
  repository's requests that long. A ref started on an older commit of a
  ref that was itself started on an older one is the costly case; a ref
  started on a ref's tip costs the tree once. And it is not only the tree's: what the ref it
  came from changed below a path it moved since is replayed change by change, and paths at depth
  cost their depth (eighty-third round, `cf dev`: 7.5 s where 100,000 changes below `A` came
  before the commit and `A` was made a file after it, the commit's tree being 3 files; 5.7 s
  for one file changed 64,000 times before it; 17.7 s for 2,000 files at depth 100 edited after
  it; a start refused with 400 pays it again). Every path the ref came to have after the commit
  is taken back one by one too, though the commit never had it (eighty-sixth round, `cf dev`:
  7.15 s for a commit of 2 files after one commit added 40,000, 12–13 s after 80,000, where a
  start on the tip took 0.47 s). This is in "Not done". A ref is not started on a
  commit the repository was not given: that push is refused as
  `unknown-base` (409), as a push to a ref that never was at its base is,
  and the client gives the ref the history it stands on first (below).
  Before (thirty-second round), a ref began there, checked against
  nothing: a commit named first and pushed to another ref after had its
  `A`, and a ref begun on it took `a` beside it; and it named a commit
  that no request could fetch. One started on a commit the repository
  has on none of its refs (a push kept aside as a conflict), whose tree
  nothing here says, is refused (400), and that commit itself may start
  it.
- **A workspace that stands on history the server does not have** (from
  Git, or from another repository) gives a new ref that history first,
  from its first commit, as `git push` to an empty remote does: the
  client asks whether the server has the commit its own commits stand
  on (`GET commits/<id>`), and where it does not, sends the commits
  below it, with every content they name, in pushes of at most 4,096
  commits, 100,000 paths and 16 MiB of commits (half of a body; a
  commit says up to 1 MiB), the last of them with its own. A commit
  past 16 MiB by itself (thousands of long paths) goes alone, in a push
  past 16 MiB of commits: what the server takes in one body (32 MiB)
  and in one push (100,000 paths) still bounds it, and past those it is
  refused. A workspace that made no commit of its own (`nv git clone`
  of a Git repository, to publish it) starts the ref with that history
  alone, and the ref ends on the commit the workspace stands on; the
  last push carries one commit of it at least. Where the repository has
  that commit already (on another ref), nothing of the history goes:
  the push carries that commit alone, without contents, and the ref
  starts there. Such a push not heard back from is sent again without
  that history only where the ref, if it is there, has it in its own
  history; where it has not, the push goes as it was sent. Refused then
  as standing on a commit the ref has not, it is not the push as sent
  that was refused, and the workspace still takes it as one that may
  have landed. A merge in that history is refused before anything is
  sent, as any push of a merge is, and `--flatten` sends each as one
  commit; so is a content the store lacks that a commit names, looked
  for in every commit before the first push goes. A content below a
  directory a commit sets whole (a linked directory), which the server
  may find for itself, is looked for only when the push that carries
  that commit is made, after the parts before it may have landed: the
  push stops there, saying the content is not in this store, and once
  the store has it the push again goes on from where the ref is. A push
  stopped after part of the history landed goes on, the next time, from
  where the ref is: the commits from the one the workspace was made at
  down to the ref are history still, not the workspace's own. `nv push`
  says how many commits of history went.
- **A push costs each name on its way once.** The directories a push
  names are numbered once each, folded once each, looked up a hundred at
  a time, and what changed is written a hundred rows to a statement; each
  content and each directory named is looked up once, however many paths
  name it. Before (thirty-first round) each path spelled each directory
  above it again, a statement each, and a content named by 50,000 paths
  was looked up 50,000 times. On `cf dev` (a 4-core Linux VM shared with
  two other servers):

  | Push | Before | After |
  | --- | ---: | ---: |
  | 200 paths, each 50 / 100 / 200 / 400 / 500 directories deep (ms a path) | 4.6 / 5.7 / 10.8 / 30.7 / 45.2 | 0.5 / 0.5 / 0.6 / 1.1 / 1.8 |
  | 2,000 paths 500 deep in directories they share (2 MB) | 81.5 s | 3.4 s |
  | a `refs` of another repository meanwhile | 81.5 s | 2.9 s |
  | `workerd`'s peak over what it held before | +95 MB | +92 MB |
  | 10,000 paths in 100 directories | 3.03 s | 0.75 s |
  | 100,000 | 34.5 s | 9.3 s |
  | 300,000 (15 MB) | 91.6 s | 30.7 s |

  A test counts the statements: 500 paths 200 deep took 104,223 and
  take 70; 10,000 paths in 100 directories took 90,123 and take 751. On
  node, 100,000 paths are decoded in 0.8 to 1.4 s and landed in 4.9 to
  7.4 s, nearly a third of it garbage collection
  (`server/test/push-bench.ts`). On `cf dev` the repositories and the
  Worker share one thread, and a push holds the others for as long as
  its repository's step takes.
  Put on a tip that moved since its base, a push asked again for each
  directory of each path whether it had moved, and a union merge asked
  it twice more and named each directory of each path again (sixtieth
  round). Each directory is now asked once, and a path looks no higher
  than the first directory above it that was looked at before; a test
  counts 2,100 statements at most where 500 paths 200 deep one commit
  behind took 102,055. On `cf dev` (the same VM, with four reviewers at
  work beside it), paths 500 directories deep:

  | Push | Before | After |
  | --- | ---: | ---: |
  | 1,990 paths, one commit behind (on the tip: 2.6 s) | 9.5 s | 2.7 s |
  | 1,000 union paths, merged here | 13.5 s | 2.9 s |
  | the same, with 8 writers moving the ref | 14 to 22 s | 4.1 s |
  | the same, sent 4 times at once (lands once) | 50 to 54 s | 8.1 s |
  | 1,000 union paths 3 deep, for comparison | 1.1 s | 0.8 s |

  A push sent again while the first is still being worked is checked in
  full, as every arrival is: four at once cost about four pushes, and
  land once.
- **A push holds the server for as long as its paths, and its paths are
  bounded.** Its cost a path is a statement's share of writing it, and
  the commit decoded in the Worker and again in the repository: 62 to
  96 µs a path on `cf dev` now, as `AGENTS.md` has it (74 ms for 1,000),
  where it was 105 to 145.
  A commit's id was hashed five times by BLAKE3 in JavaScript, 0.6 s for
  each MiB of its message, and is hashed once by the compiled hash. So
  that no push holds the others for longer than 100,000 paths take, a
  push changes 100,000 paths at most and a commit's header and message
  are 1 MiB at most (**What one request may be**, above). The reviewer's
  scripts on `cf dev` (a 4-core Linux VM shared with other servers, load
  8 to 11; a small `refs` of another repository every 0.1 s while the
  push ran; the code before and after in turn, two runs each, four of
  100,000 paths):

  | Push | Before | After | Longest wait of a `refs`, before | After |
  | --- | ---: | ---: | ---: | ---: |
  | one commit of 100,000 paths (5.2 MiB) | 10.5 to 14.5 s | 6.2 to 9.6 s | 10.5 to 14.4 s | 6.1 to 9.5 s |
  | one commit of 300,000 paths (15.5 MiB) | 33.9 / 40.3 s | refused, 0.6 / 0.1 s | 33.6 / 40.4 s | 0.5 / 0.1 s |
  | a message of 30 MiB | 13.9 / 19.1 s | refused, 0.7 / 0.3 s | 13.6 / 18.7 s | 0.6 / 0.2 s |
  | a message of 1,023 KiB | 0.7 / 1.0 s | 0.2 / 0.1 s | 0.7 / 1.0 s | 0.2 / 0.04 s |

  `workerd`'s peak over what it held before turned on what it held
  then, more than on the code: +46 to +175 MB for the 100,000 paths
  before, +35 to +300 MB after (the most in a fresh process), and +428
  to +438 MB for the 300,000 before. A `refs` alone took 28 to 56 ms.
- **The directories a push names come to 16 MiB of paths at most**, each
  directory counted once in each commit that names it (413, before the
  repository is asked anything). The repository keeps a row for each, and
  a path 1,000 bytes long, 500 directories deep, each its own, names
  250 KB of them: 200 such paths, a push of 209 KB, were 50 MB of
  directory paths and held the repository 4.8 s on `cf dev` (thirty-first
  round). 60 of them, just under the bound, take 1.75 s. A tree of 91,497
  files in 9,219 directories (`/usr` of that VM) names 352 KiB. The Worker
  lets other requests go first after each megabyte of commits it decodes,
  as it does after each it hashes.
- **Storage that fails is a 503**, with `Retry-After: 1`: a call to the
  bucket that fails, and an error the repository's storage marks
  `retryable` or `overloaded`, as Durable Objects mark theirs. Before
  (thirty-first round), a write to the bucket that failed was answered
  `400 put: Unspecified error (0)`, a refusal. nv's client takes any 5xx
  to a push as no answer: the push may have landed or not, and the next
  push asks which; to the write of a large file ahead of a push, as a
  file not taken now, and nothing pushed.
- **A push is written to the bucket last.** What the repository is to
  have already (each directory set whole, handed over before; each
  content named and not sent, held; no file named by a directory's id)
  is asked of it before the contents go to the bucket, and so are links
  and the files Git reads. Before (thirty-first round), a push refused
  for one of these had written its contents first, and they stayed.
  What the repository refuses only as the push lands (a name beside one
  the ref has, a directory whose files are not all here) still leaves
  them: asking that first would cost the push twice.
- **An operation takes its own parameters and no others**: a push
  `after`, `commits`, `stated`, `z`, `inline` and `under`; `since`
  `after`, `inline` and `under`; `log` `after`; `fetch` `z`; `adopt`
  `from`; making a key `may` and `hash`; the rest none. Any other is
  refused (400) and named. Before (thirty-first round), `bogus=1` on a
  push and `z=1` on the write of a content were passed over.
- **A request bears one key.** Two `Authorization` headers reach the
  Worker joined by `, `, which no key has in it, and are refused (400)
  as two; before (thirty-first round), as no key (401). On `cf dev`,
  Node keeps the first of them alone before the Worker sees the request.
