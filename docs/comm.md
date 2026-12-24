# Issues and pull requests in the store (`comm`)

The five steps of the [order of work](#order-of-work) are built:
the rule `comm` on the server with its checks, numbers and the label kept
for each file; `nv issue` and `nv pr`; the server's listing;
[`git clone` and `git fetch`](#through-git) from the server; and
[`gh`](#through-gh) as a client of it. A pull request is
[merged by promotion](#merging). `git push` is not built
([Not built yet](#not-built-yet)). Each part names the property in `AGENTS.md` it
leans on, and what it gives up.

```
nv team rule <url> comm comm                       # with the server's own key, before anything is on `comm`
nv grant <url> bob commenter                       # a key that writes issues and pull requests, and no code
nv issue open <url> 'it crashes' 'on start'         # prints 1
nv issue comment <url> 1 'me too'
nv issue label <url> 1 bug
nv issue edit <url> 1 open 'on start, every time'  # the text of what opened it; or of a comment, by its id
nv issue hide <url> 1 <comment> spam               # a comment shown as hidden, its text not shown
nv issue retitle <url> 1 'it crashes on start'
nv pr open <url> 'fix the crash' fix main 'closes #1' # prints 2
nv pr review <url> 2 approve 'good'
nv pr pin <url> 2 <policy>                          # a supervisor: prints the candidate, 3
nv team check <url> 3                               # a checker
nv team promote <url> 3                             # a supervisor: `main` takes `fix`, and #2 is merged
nv issue close <url> 1
nv issue list <url> [open|closed|merged|all]
nv pr show <url> 2
```

## Where they live

A repository's issues and pull requests are files on a ref of its own,
`comm`, beside the refs that hold code. Whatever the server or a client
shows of an issue is derived from the files of `comm`, with one thing
more: who wrote each file, which only the server knows ([Who wrote
it](#who-wrote-it)). A clone of `comm` derives all the rest; with the
server's record of who landed each commit, it derives that too.

- **Not in the code's tree.** A directory such as `.comm/` on `main` would
  put every comment into the code's history, every checkout of the code
  would carry the conversation, and every key that writes code would edit
  it. A ref of its own keeps `nv git log` of the code about code.
- **Not Git notes.** bit keeps the same records under `refs/notes/bit-hub`
  (`docs/hub-protocol.md` there), which attaches them to commit ids. nv's
  ids are BLAKE3 and Git's are derived, and an issue is not about a commit.
  A plain ref of files is read by any client that reads a ref, partially
  too (`nv clone <url> comm comm issues/<id>`), and goes to Git as any
  other ref does.
- **Cloneable, like the code.** A clone of `comm` is the whole
  conversation, readable with no server: `cat issues/<id>/*.md`.

## Every write is a new file

Two writers who comment on one issue at the same moment must both land
(purpose 4: writers do not queue behind each other). The server already
lands two pushes that touch different paths, and refuses the later of two
that change the same file. So on `comm` nothing is ever changed or
removed: every write adds a file no one else can have named.

```
issues/<id>/open.md          the issue as it was opened
issues/<id>/<event>.md       every later thing that happened to it
pulls/<id>/open.md           the pull request as it was opened
pulls/<id>/<event>.md
```

- `<id>` and `<event>` are made by the writer, unique without asking
  anyone: 26 characters of Crockford base 32, the time in milliseconds
  then 80 random bits (ULID). The time in the name is the writer's claim
  and orders nothing.
- **Order is the order of landing.** A ref is one line of commits (the
  server rebases, it does not merge, and `comm` takes no merge), so every reader sees the files of
  `comm` arrive in the same order. Within one commit, its `open.md` files
  are taken first and then the rest, each in the order of their paths,
  byte by byte, so that two `open.md` files or two edits of one issue in
  one push are ordered too, and an issue opened in a commit is there for
  the comments on it in the same commit. The state of an
  issue is its events folded in that order. A writer whose clock is wrong
  does not reorder anything.
- **Numbers.** `#42` is not chosen by the writer, as two writers would
  choose the same one and the later would be refused. The server numbers
  an `open.md` when it lands: one more than the number of `open.md` files
  before it in that order, issues and pull requests counted together, as
  GitHub counts them. The number is derived from history, so a clone can
  work it out too, and the server keeps it in a table of its own so as
  not to count each time. A writer learns the number from the answer to
  its push.

### A file

Header lines, an empty line, then the body, as a commit is written:

```
kind: comment
reply-to: 01JFQ3V8Y6T0G3K2M9B7C5D4E1

Looks good, but the test does not cover the empty case.
```

| `kind` | Header lines | What it does |
| --- | --- | --- |
| `open` | `title`; for a pull request `head`, `base` | Opens it. Only in `open.md`. |
| `comment` | `reply-to` (optional) | Adds a comment. |
| `edit` | `of` (the file edited), `title` (optional), `body: kept` (optional) | Replaces the body of `open.md` or of a comment, and changes the title it names. With `body: kept`, the body stays as it was. Of any other file it is kept and changes nothing. |
| `close`, `reopen` | `reason` on a close (optional: `completed`, `not-planned`, `duplicate`) | Changes its state. |
| `label`, `unlabel` | `name` | Adds or takes away a label. |
| `assign`, `unassign` | `who` (a key's label) | |
| `review` | `verdict` (`approve`, `request-changes`, `comment`), `commit` | A review of the pull request at that commit. |
| `hide` | `of`, `reason` (optional: `spam`, `abuse`, `off-topic`, `outdated`, `duplicate`, `resolved`) | Hides a comment: it is shown as hidden, by whom and why, without its text. The file stays. Of any other file, `open.md` among them, it is kept and changes nothing. |
| `merge` | `candidate`, `commit` (where `base` was taken to), `base` | Written by the server alone, under the label `server`, as `base` takes `head` ([Merging](#merging)). A push that carries one is refused. |

A kind a reader does not know is kept and passed over, so that later kinds
do not break older readers. The server takes no kind it does not know
itself: a kind kept unread would take on whatever meaning a later version
gave it, so a kind is written only once a server gives it one. An `edit` never rewrites the file it edits:
the edit is a new file, and the last edit to land is what is shown. Two
edits that land at once both land, and the later one wins. This is the
one place on `comm` where a writer's work can be put aside by another's
without a refusal, and it is shown: every edit stays in the history.

## What the server checks

`comm` is held to a rule, as a ref that only promotion moves is
(`POST /<o>/<r>/rule/comm?rule=comm`, `nv team rule <url> comm comm`,
with the server's own key). The rule is put on a ref that has no commit
yet (409 otherwise): what landed before it was never checked nor
numbered. The ref's first commit has no parent. Under the rule a push is
refused (400, with `"rule": "comm"` in the answer), before anything of it
is kept, unless:

- every change adds a path that was not there, under `issues/<id>/` or
  `pulls/<id>/`, named as above, with no removal, no change to a file
  that exists, no link and no directory set whole;
- every file is at most 64 KiB, has a `kind` it may have where it is
  (`open` only in `open.md`, and every other file only beside an
  `open.md` that landed before it, in an earlier commit or in its own:
  never in a later commit of the same push, which neither the server's
  fold nor anyone numbering from the ref's history would have met yet),
  and its header lines are UTF-8 with no NUL. A file that names a content
  the repository holds, without sending it, is held to the size of that
  content as the repository has it before the content is read: an id
  says nothing of how large what it names is;
- a `pull` names a `head` and a `base` that are refs of this repository;
- `edit` and `hide` name what they are `of` (`open.md` or `<event>.md`),
  and an `edit` is of a file that landed before it or in its push;
  `label` and `unlabel` a `name`, `assign` and `unassign` a `who`, and a
  `review` is of a pull request, with a `verdict` and a `commit` of 64
  hex digits that is the tip of the pull request's head or landed on it;
  a kind is one of the table above, and no header line comes twice;
- no file is there already, nor twice in the push;
- an `edit` of what another key wrote is pushed with a key that may
  write (403 otherwise, see below).

A key that may push to the ref may withdraw what it sent there: a
commenter's key too, decided with the rule as it is when the withdrawal
is taken.

A pin onto a ref under the rule `comm` is refused (409), and the server
merges nothing onto it: a push to it lands as sent or not at all. A push
that came in before the rule was put and reaches the repository after it
is refused, to be sent again, rather than landed unchecked.

These are checked where a push comes in, all of it, as every other
arrival is (What must hold: what comes from outside is checked where it
comes in). A client that does not know the rule is refused with a reason,
never accepted and then misread.

## Who wrote it

A name in a file is whatever its writer typed. What is shown as the
author of a file is the label of the key whose push landed it, which only
the server knows. Under the rule `comm` the server keeps it for every file
that lands, with when it landed, and answers it with the file. A clone has
the files but not the labels unless it asks the server: shown from a
clone alone, a file's author is what the file claims. `nv issue` and
`nv pr` write no name in the commit (`nv <nv@comm.invalid>`): what they
show is the server's.

A `commenter` key (`nv grant <url> <label> commenter`) reads the
repository and pushes to a ref under the rule `comm`, and nothing else: a
push of code with it is refused (403) before its body is read. A key that
writes may comment too. Any key that may comment may close, reopen,
label, assign and hide on any issue or pull request: who opened one is not
who owns it. It edits only what it wrote itself, as GitHub's triage role
does: an edit is shown in place of the text, under the name of the key
that wrote the text, so an edit of another's would put words in their
name. A key that may write edits anyone's. `viewerCanUpdate` and
`viewerCanMinimize` say the same of the asking key.

## A pull request and the code

A pull request names two refs of the same repository, `head` and `base`.
Its `review` events name the commit they were made on, so a review of an
older commit is known as one when `head` has moved.

A `review` names the commit `head` was at when `nv pr review` asked the
server; the server holds it to 64 hex digits, not to being on `head`.

### Merging

Merging is promotion ([server.md](server.md#promoting-a-candidate-mizchinewvcs98)),
with `base` under the rule `promoted`. `nv pr pin <url> <n> <policy>
[<commit>]` reads the pull request's refs and pins a candidate of
`head` (its tip, unless a commit is named) for `base`, naming the pull
request (`pr=<n>` on the pin). The server pins it only for a pull
request that is open, of this `head` into this `base`, and only while
`base` is under the rule `promoted`: merged says `head` was checked into
`base`, which is not so of a ref any key that writes may move. A number
that is an issue, or no pull request, is refused (409, 404). The candidate is
checked as any is, and promoting it is the merge: `base` takes the
commits of `head` up to the candidate, as they are, and in the same
transaction the server lands a `merge` file on `comm`, written by
itself under the label `server`, on whatever `comm` took meanwhile. Both
refs are in one repository's object, so the file and the move are one
step: a pull request is never shown as merged when `base` did not move,
nor the other way round. The receipt says the pull request (`pr`) and
where the `merge` landed (`merged`: the ref, the commit, the file); a
merge asked again gets the receipt it had, as a promotion does, and
`comm` does not move again.

A pull request closed after its candidate was pinned is not merged, nor
is one whose `base` was taken out of the rule `promoted` since: the
promotion is refused (409) and nothing moves; reopened, or the rule put
back, it can be.
A merged pull request is not pinned for again. A candidate pinned with
no pull request is promoted as before and merges nothing: a pull request
of the same commits stays open until it is closed, or merged by a
candidate pinned for it.

The `merge` file's content is decided by the candidate (its number, its
commit and `base`), so the Worker writes it to the bucket before it asks
the repository to promote, and the repository records only that it may
read it: nothing names a content before it is kept. The Worker says which
content it wrote, and a candidate whose `merge` is not that one (pinned
for a pull request after the Worker looked) is refused, to be asked
again. A promotion that is
then refused leaves that content in the bucket, which no repository may
read, as a push refused after its contents were written does.

## Reading

Listing issues by state or label folds every event of every issue. The
server keeps the fold in a table of its own (number, kind, state, title,
labels, assignees, `head` and `base`, who opened it, when it was opened
and last changed, how many comments), updated by the push that lands the
events, from the files of that push alone, as `path_index` is. A push
costs its own files, never the number of issues (What must hold: the
cost scales with what changed). The fold is derived from the files and
the label kept for each.

- `GET /<o>/<r>/comm/<ref>?after=<n>&state=open|closed|merged&kind=issue|pull`
  lists them by number, after `n`, 1,000 at a time, with `more` where
  there are more.
- `GET /<o>/<r>/comm/<ref>?number=<n>` gives one, and its files in the
  order they landed, each with its path, kind, the label that landed it,
  when, and its content's id, which `GET /<o>/<r>/objects/<id>` gives.
- Both need a key that reads. A ref not under the rule is 404, and so is
  a number nothing has.

Taking the rule away (`nv team rule <url> comm none`) stops the checks
and the fold: what lands on the ref after that is not numbered nor
listed, and putting the rule back is refused, as the ref has commits.

## Through `gh`

`gh` speaks to the server as to a GitHub Enterprise host:

```
export GH_HOST=<server> GH_ENTERPRISE_TOKEN=<key>
gh issue create -R o/r -t 'it crashes' -b 'on start'
gh issue list -R o/r --label bug
gh pr create -R o/r --head fix --base main -t 'fix the crash' -b 'closes #1'
gh pr review 2 -R o/r --approve -b good
gh api repos/o/r/issues/1/comments
```

It reads and writes through `https://<server>/api/v3/` (REST) and
`https://<server>/api/graphql`. Only `/api/graphql`, `/api/v3/` and what
`gh` reads under it (`meta`, `user`, `repos`) are its, none of which is an
operation of a repository: a repository whose owner is `api` is reached
as it was. The key goes as `Authorization: token <key>`, as `gh`
sends it; a request with none is 401, and so is one with a key that opens
no repository. A repository that is not there and one the key opens
nothing in are answered alike, so that a key learns nothing of what it
may not read. Issues and pull requests are those of the ref `comm`
under the rule `comm`: a repository whose `comm` is not under it answers
that it keeps no issues.

**GraphQL is a part of GitHub's, checked whole before it runs.** `gh`
builds its queries from lists of fields, so the server does not match
strings: it parses the query, holds every field, argument, fragment and
variable to a schema of the part it answers (`server/src/gh.ts`), and
refuses the whole query, as GitHub does and in its words (`Field 'x'
doesn't exist on type 'T'`), before anything is read. Every operation of
a document is checked, not only the one that runs, and two fields asked
under one name must be the same field with the same arguments. A
fragment on a type the schema does not have is never met: it is not
opened, when the query is checked or when its nodes are counted. A query
of more than 1 MiB, 100,000 tokens, 24 levels, 50,000 fields once its
fragments are spread (counted as it is checked: fragments that spread
one another twice over are a billion fields from a few lines) or 100,000
values answered is refused, and so is a directive or a subscription. So
is one that could come to more than 500,000 nodes, counted before
anything runs as GitHub counts them (each connection's `first` or `last`,
times those above it; 100 where a connection's nodes are asked with
neither, and that is the page it gives, issues, pull requests and a
search included; none where only its `totalCount` is; a field asked twice under one name counted once, as it is run), in
GitHub's words; a query that reaches 100,000 values as it runs is stopped
there whole, with one error and no data. A mutation stopped there keeps
what it did: the fields before the one stopped are answered, that one is
an error at its path, and those after it are not done, each an error
that says so. What the specification refuses is refused: a fragment or a
variable never used, a fragment on a type that cannot be there, a
variable whose value or default is not of its type (an `Int` is 32 bits,
from -2,147,483,648), and `first` with `last` on one connection. A page says where it is as GitHub says
it: `startCursor`, and with `last` what comes before it, not after.
REST's `page` and `per_page` are whole numbers (422 otherwise), and a page
past the end is empty. Within one request, a pull request's diff and its
commits, and the labels a repository has used, are worked out once,
however often they are asked for, and the
pull requests it asks of go over 10,000 commits between them at most,
their patches and the counting of their commits included: each is given what is left of them before it
starts, and past that each is an error at its field, in words. A listing
asked again after a write in the same request is listed again. A field it has but
does not answer (who may be assigned, or the commits of a head that has
more than 10,000 its base has not) is an error at that field, in words,
with the rest answered. `/api/v3/meta` says the server is GitHub
Enterprise Server 3.17.0, which is what `gh` decides from that projects
(classic) and its newer search are not there.

**What a write from `gh` is.** An issue opened, a comment, an edit, a
close with its reason, a label, an assignee, a review: each is a file of
[the kinds above](#a-file), in a commit the server makes on the tip of
`comm` (`nv <nv@comm.invalid>`, as `nv issue` makes them) and lands by its
own push path with the key that asked, so the label kept for the file is
that key's, the checks are the ones every push meets, and a push that
lost a race to another is made again on the new tip, four times at most.
An issue opened with labels and assignees is one commit. A key that may
not comment is refused (403) before anything is written. Nothing is
opened on a repository whose `comm` is not under the rule (where the
push would land as any file, number nothing, and leave `comm` a commit
that the rule could no longer be set on); the server's push says it is
meant for the rule (`rule=comm`), and is refused (412) before its body
is read where the ref is not under it, should the rule be taken away
on the way.

**Edits from `gh`.** `gh issue edit --title` alone writes an `edit` of
`open.md` with the header `body: kept`, which changes the title and
leaves the body; an `edit` without it replaces the body, and with
`title` changes the title too; an edit of a comment with `body: kept`
leaves it as it was. `gh issue close --reason` writes the reason
(`completed`, `not-planned`, `duplicate`) on the `close`, as does a REST
`PATCH` with `state_reason`. A REST `PATCH` of an issue takes its title,
body, state, `state_reason`, labels and assignees, and refuses (422)
anything else rather than answer as if it had been done. Labels or
assignees given as a whole set (REST `labels` and `assignees`, GraphQL
`labelIds` and `assigneeIds`) are written as the `label`, `unlabel`,
`assign` and `unassign` files that take the item, as it was read in the
same request, to that set: a label another writer landed between that
read and this write is kept, not taken off. `gh`
shows a body with its last edit applied, and a comment named by a `hide`
as hidden (`isMinimized`), as `nv issue show` does.

**Who `gh` says the key is.** The label of the key in a repository
(`gh` takes it for `@me` and for `viewerDidAuthor`). A key has a label
in each repository it was granted in; `viewer` (and `GET /api/v3/user`)
answers the label when it is the same in every repository the key opens,
16 at most, and is an error that says so otherwise. The server's own key
is `server`. `gh auth status` reads the API's root and is answered
without `X-OAuth-Scopes`, which tells it a key has no OAuth scopes to
check.

**Labels** a repository has are those ever put on one of its issues: the
server keeps the names as `label` files land. A label is not made by
`gh label create` (not answered); it is made known by putting it on an issue
once (`nv issue label`), after which `gh issue edit --add-label` and
`--label` filters find it. Every label is the colour `ededed`. A store
made before the table of names fills it in once, from the labels its
issues have then, and its items' times from when their files landed.

**Listing.** `gh issue list` and `gh pr list` read the fold table, by
state, by number from either end, and by one label, author, assignee,
head or base, with `totalCount` (REST's `head` is `owner:branch`; an
owner other than the repository's has none). The state filter is the table's own;
a filter by label, author or assignee, and a count under one, looks at
every issue of the state asked for (`json_each` on the fold), which is
the cost of a listing and not of a push. The order is by number, which
is the order of opening (`orderBy: CREATED_AT`); any other order is
refused. `gh issue list --label` goes through `search`, which is
answered for the words `gh` writes into it (`repo:`, `is:`, `state:`,
`label:`, `author:`, `assignee:`, `sort:created-…`); a search with free
text (`--search crash`) is refused.

**A pull request's code is compared as Git compares it.** What `gh pr
diff` prints, the `files`, `additions`, `deletions` and `changedFiles`
of a pull request, and REST's `pulls/<n>` with `Accept: ...diff`,
`pulls/<n>` and `pulls/<n>/files`, are Git's `git diff base...head`: the
head's tip against the newest commit of `head`'s line that is on
`base`'s, found by walking `head`'s line as its commits are counted
below. The repository's object takes the paths that the head's commits
since then changed, from those commits alone, and each directory on the
way to one, and says what each was there and is at the tip
(`pullChanges` in `server/src/repo.ts`). The Worker opens what was set
whole a level at a time, leaving closed what is the same on both sides,
reads each content and holds it to its id, and diffs it with nv's own
line diff (`src/textdiff.rs`, compiled into `server/merger`): Git's
choice of lines and Git's hunks, so the bytes are the ones `git diff` and
`nv git diff` print. Names are quoted as Git quotes them by default,
Git's id of each side is worked out for the `index` lines, a file become
a link is shown removed and added, and a submodule as `Subproject
commit`. A test builds one history in nv and in Git (a file edited at
two ends, one removed, one added, a mode changed, a binary file, a link
retargeted, a file become a link, a name with a space and one beyond
ASCII, a file without a last line end, a submodule moved, a directory
set whole and files below it changed after it) and compares `gh pr
diff` with `git diff main...topic` byte for byte, and the counts with
`git diff --numstat`. What it costs is the head's commits and the files
they changed: never the tree, nor the base's history. A pull request of
1,000 files of 200 lines, each with a line changed, in a tree of 20,000
files, took 397 and 415 ms on `cf dev` in two runs (medians of 7, a
4-core Linux VM; in a run with each step timed, reading the 2,000
contents was 200 ms of it, the repository's object 100 ms, the diffs
30 ms) and 344 ms in node's stand-in; one file of 58,000 lines with 100
of them changed took 53 and 59 ms, and 26 ms. Those numbers are from
before the repository's object held what it asks of each ref for the
length of one reading, rather than asking again for each path: since,
the 1,000 files took 224 ms in node's stand-in (a median of 7, one run),
and `cf dev` has not been measured again. It is worked out once for a
request, whatever fields ask for it, and is not kept.

A file moved is shown moved, as Git, which looks for renames by default,
shows it: `rename from` and `rename to` with how alike the two are, the
REST file `renamed` with its `previous_filename`, and GraphQL's
`changeType` `RENAMED`. The pairs are the ones nv's own `nv git diff`
makes (`src/renames.rs`, compiled into `server/merger`): Git's order, the
same bytes first, then the same name, then the most alike, at most a
thousand files on each side scored. And a file is read by the rules of
`.gitattributes` at the commit of the head its changes were read at
(though the head moved on in between), each directory's on the way to
it and no other, as Git reads a diff by the rules of what is checked out: one marked
`-diff`, or `binary`, is shown as binary files that differ and counted as
no lines. As in Git, the rules are of a regular file's contents: a link
there is shown as its target and a submodule as its commit, and a file
become a link is the file removed, as binary, and the link added. The test moves files with an edit, with a change of mode, to a
name the same bytes have twice, as a link, with a space, a level deeper,
and removes one and adds one that are not alike; and marks files in the
top `.gitattributes` and one below it; and compares as above, the patches
too. A pull request moving 1,000 files of 200 lines, each with a line
changed (a million pairs to score), took 381 ms in node's stand-in (a
median of 7, a 4-core Linux VM); the 1,000 files edited in place took the
same with and without the pairing and the rules (283 and 299 ms before
them, 291 and 254 ms after, two runs each).

REST's pull request also says how many commits it has (`commits`), as
Git's `base..head` counts them, up to 10,000 (none past that): those its
diff went over, and counted apart only where the diff was refused.

It is refused in words where it is not worked out, and then `additions`,
`deletions` and `changedFiles` are null (which `gh` shows as 0): where
`head` and `base` share no commit, where `head` has more than 10,000
commits `base` has not, where those change more than 20,000 paths
(directories on the way counted), 3,000 files, or files in 4,096
directories (each directory counted where it is, so a tree that holds one
directory twice over is not walked twice) or in directories of more than
16 MiB in all (the trees read to find what changed below a directory set
whole, and the rules of attributes in one), where the contents to compare
are more than 16 MiB, or more than 32 MiB counted once for each file that
has them and once for each file a `.gitattributes` is read for, and
where what a path was is not in the server's index of a ref. Not done yet: a
merged pull request is compared as it is now, its head against a base
that has its commits, which is no change at all, where GitHub keeps the
diff it had. A REST listing of pull requests says nothing of their
lines and files, as GitHub's does not; one read alone does.

**A pull request's commits are Git's `base..head`, and its patches are
`git format-patch`'s.** `gh pr view --json commits`, the `commits` of a
pull request in GraphQL, and REST's `pulls/<n>/commits` list the commits
of `head`'s line that `base`'s has not, oldest first, as `git log
--reverse base..head` lists them; a head that shares no commit with its
base has all of its line listed, as Git lists it. Each commit is named
by nv's id (`oid`, `sha`), and says what the commit says: its author and
committer, their times, and its message, whose `messageHeadline` and
`messageBody` are Git's `%s` and `%b` (the first paragraph joined into
one line, and the rest). `authors` is the author alone: a
`Co-authored-by` line is left in the message, and no commit is tied to
an account (`user` and REST's `author` are null). REST's commit has its
parents and no tree.

`gh pr diff --patch`, and REST's `pulls/<n>` with `Accept: ...patch`,
are the commits as `git format-patch --stdout --no-signature base..head`
writes them, byte for byte: each a mail with
Git's id of the commit in its `From` line, its author as Git quotes and
encodes a name, the date in the author's own zone, the subject as
`[PATCH n/m]` with Git's wrapping and its RFC 2047 encoding where the
subject is not ASCII, MIME headers where the message is not, then the
body, Git's `--stat` at its width of 72, the summary, and each file's
diff as the pull request's diff makes it (above). Git's id of each
commit is worked out as a fetch works it out ([Through Git](#through-git))
and kept, so the first patches of a long history are slow and the next
are not. A test makes eleven commits in nv and in Git (an author and a
subject beyond ASCII, a subject of two lines with spaces at their ends,
an empty commit, a name that has to be quoted, every kind of change, an
escape in a message, `=?` in a subject, and five more to put the count
at two digits) and compares both answers with `git format-patch`'s,
and the commits with `git log`'s.

Refused in words, where Git would write something nv does not make: a
file that is binary on either side and changed, or become a link or a
file of the same bytes (Git writes a `GIT binary patch`, whose compressed bytes are its own; `gh pr diff` without
`--patch` shows it), a commit that holds a NUL, or one that says it is
in an encoding other than UTF-8. Refused too where Git's `format-patch`
dies or would write what is not worked out here: an author's date before
1970 where it was made (`59 -2359`, which Git calls a timestamp before
the Unix epoch), and one past the year 275,760 where it was made, beyond
JavaScript's dates (Git writes it; its author is still listed, with no date). A date
past the year 9999 is given to gh as none, since GitHub's form of a date
has four digits of year and gh cannot read `+010000-…`; its patch is
Git's. A file's mode is read as Git reads it from a tree (`canon_mode`):
100664 is 100644, and a submodule at the all-zero id has no `index`
line. The limits are the diff's, counted over
all the commits together: 10,000 commits, 20,000 paths, 3,000 files,
4,096 directories and 16 MiB of them, 16 MiB of contents, and 32 MiB counted once for each
file of each commit. A file changed by two commits is two files of the
count, and its contents are read once. What it costs is
the commits and the paths each changed: in node's stand-in, 100 commits
each changing 10 of 2,000 files of 200 lines took 428 and 485 ms (medians
of 6, a 4-core Linux VM) and 725 ms the first time, when Git's ids of the
commits were worked out. Not measured on `cf dev`.

How many
commits `head` has that `base` has not is counted by walking `head`'s
line, through the refs it was started on, until a commit of `base`'s
line, 10,000 at most. A review names the
commit given, or the tip of `head` when it asks. `reviewDecision` is
each reviewer's latest verdict, whatever commit it was of, as GitHub
counts it where stale approvals are not dismissed; each review still
says its commit.

`gh pr merge <n> --merge` promotes the newest candidate pinned for the
pull request and not promoted ([Merging](#merging)), with the asking
key, which has to be a supervisor's; what the promotion refuses (no
check passed, `base` moved, the candidate stale) is the error `gh`
shows. With no candidate pinned it is refused in words, saying to pin
one. `--squash` and `--rebase` would land commits no check saw, and a
subject or body would be a commit of the server's own on `base`: both
are refused in words. `--match-head-commit` is held to the candidate's
commit. `mergedAt` is when the `merge` landed; `mergedBy` and
`mergeCommit` are null, as the server writes no merge commit.

**Refused in words**, the query and the repository as they were:
merging other than by promotion, auto-merge, drafts, requesting reviews, a review with comments
on lines, deleting an issue or a comment (nothing on `comm` is removed),
locking, pinning, transferring, `gh label create`, who may be assigned or
mentioned (`assignableUsers`; a key's label is given to `--assignee` as
it is), `mentioned` and other filters, `gh issue status` (it asks by
mention and in an order other than opening) and `gh pr status` (it asks
for branch protection), and REST search (`gh search issues`). Projects
and milestones are empty.

`gh pr create` names a head branch that is already on the server, pushed
with nv; `gh pr checkout` of a pull request of the same repository
fetches that branch by its name, and `gh repo clone` clones, both by
Git's own protocol (below).

## Through Git

Git clones and fetches from the server over its smart HTTP, by version 2
of its protocol (Git 2.26 and later), with a key that reads:

    git -c http.extraHeader="Authorization: Bearer <key>" clone https://<server>/<owner>/<repo>

A key also goes as the password of Basic, under any name, so that a
credential helper keeps it. With no key the server answers 401 and
`WWW-Authenticate: Basic`, which is what makes Git ask for one; a key
that opens nothing is 401 too, so that a helper forgets it, and one that
may not read is 403. Refusals are plain text, which Git shows after
`remote:`.

Each ref is `refs/heads/<name>`, and `HEAD` is `main` where there is
one, the first ref by name where there is not. The server speaks
`ls-refs` and `fetch` and offers nothing more: `shallow`, `filter`,
`want-ref` and the rest are refused if sent (`ERR`), and so are version 0
of the protocol and the dumb protocol, with words saying so.

Git names everything by SHA-1 and nv by BLAKE3, so Git's names are worked
out in the Worker (`server/src/git.ts`), which reads the contents, the
first time Git asks for a ref. For each commit that has none yet, oldest
first, it puts the commit's changes on its parent's Git tree as
`manifest::apply` puts them on nv's; hashes each content it reads from
the bucket, checking its BLAKE3 on the way; turns a directory set whole
into Git's trees; and makes Git's commit of the rest nv kept. The ids are
the ones `src/git.rs` gives the same commits: a test clones what
`nv import` took from Git and finds Git's own ids, and another clones a
linked directory and a large file. What is worked out is kept in three
tables of the repository's object: `git_of` (nv's id to Git's, and a
commit's tree), `git_named` (Git's id back to nv's, for commits and
contents) and `git_trees` (Git's trees, which nv has nothing like). A
commit is kept only once its parent is, and last, so that nothing names
what is not kept; work cut short is taken up where it stopped. Nothing a
push does waits for any of it.

A fetch is sent, for each commit the asker does not have, the commit and
every tree and content of its tree that its parent's tree does not have
at the same path: what the commit changed, never the whole tree again.
The asker has everything below a commit its `have` lines name, on that
commit's line of refs: a ref started on another's commit goes on in that
one. The server says `ready` after the first `have`s; a commit it was
not told the asker has is sent again, which costs bytes and nothing else.
Contents are read from the bucket as nv's fetch reads them, and a large
one kept by itself streams through. No object is a delta.

On `cf dev` on a 4-core Linux VM, for a history of 301 commits of 2,000
files in 100 directories (6,003 Git objects; 0.54 s to push with nv),
measured at 6b38df8. Since then a tree is looked through once for each
tree it is compared with rather than once, which adds work only where a
tree comes back, and `ls-refs` works out only the refs asked for:

| | |
| --- | --- |
| First `git clone`, Git's ids worked out | 2.3 s |
| Each clone after | 1.27–1.36 s (`git clone --no-local` of the same repository on disk: 0.44 s) |
| `git ls-remote` | 77–87 ms |
| `git fetch` of one commit that changed one file | 119–150 ms, 5 objects |
| The pack of a clone | 1.9 MB (Git's own, with deltas: 489 KiB) |

`git push` is refused, before anything is read, with the advice to push
with nv: a Git repository beside an nv workspace (`nv adopt`) publishes
through `nv push`.

## Order of work

1. The rule `comm` and its checks on the server, numbering, and the label
   kept for each commit, with tests that a push breaking each check is
   refused before it is kept. Then the key kind `commenter`.
2. `nv issue` and `nv pr` on the client: write a file, push, print the
   number from the answer. Concurrent writers to one issue, all landing,
   tested against the local server.
3. The table for listing, and `GET` answers for it.
4. Git's smart HTTP, reading first: `git clone` and `git fetch` are done
   (above); `git push` is not.
5. `/api/v3/` and the GraphQL `gh` sends: done ([above](#through-gh)),
   tested with the `gh` binary against the server.
6. Merging by promotion ([above](#merging)): `nv pr pin`, the server's
   `merge` on `comm` in the step that moves `base`, and `gh pr merge`.
7. Edits and hides applied by `nv issue show` and `nv pr show` as `gh`
   applies them, and written with `nv issue edit`, `retitle` and `hide`.
8. A pull request's diff, as `git diff base...head` has it
   ([above](#through-gh)): `gh pr diff`, `gh pr view --json files`, and
   `pulls/<n>/files`.
9. A pull request's commits, as `git log base..head` has them, and its
   patches, as `git format-patch` writes them ([above](#through-gh)):
   `gh pr view --json commits`, `gh pr diff --patch`, and
   `pulls/<n>/commits`.

`nv issue show` and `list` show what others wrote without the control
characters a terminal takes for commands (an escape, a carriage return,
a backspace), which could rewrite or hide what was shown above it. The
files keep them. What the server says when it refuses, and the names it
gives in that answer, are shown the same way. A listing whose page says
there is more but does not move past where it began is an error, not a
request made again; a review is of a commit, and a head whose tip the
server gives as something else is refused before the review is written.

## Not built yet

- `git push` (`git-receive-pack`).
- Through `gh`: what [Through `gh`](#through-gh) lists as refused, and
  `gh issue status` and `gh pr status`. In a pull request's diff and its
  patches, the diff a merged pull request had, and a `diff` driver of
  `.gitattributes` (its `textconv` or its `funcname`); in its patches, binary files, a message with a NUL, and an
  encoding other than UTF-8.
- The first fetch of a long history works every commit's Git id out in
  that one request, and a Worker's limit on time can cut it short: what
  was worked out is kept, and the next request goes on from there. A Git
  tree of more than 16 MiB (a directory of some hundreds of thousands of
  entries) is more than one answer from the repository's object holds,
  and a fetch that needs it fails.
- A pack holds no deltas: a clone is the contents compressed one by one,
  about four times what Git's own pack of the same history is.
- In REST's files of a pull request, `raw_url`, `blob_url` and
  `contents_url` name pages the server does not answer (404). `gh` does
  not read them.
- Every URL the server writes takes the scheme and host the request came
  with: behind a front that takes https and asks the server over http,
  they are http.
- `reviewDecision` counts the reviews of every key that may comment, as
  long as each is of a commit of the head, where GitHub counts only those
  of people who may write.

## Given up, and open

- **Nothing on `comm` is removed.** A comment can be hidden, not deleted.
  Taking something out for good (a secret pasted into a comment, a
  person's data they ask to have removed) means a new history for
  `comm`, which only the server's own key can make and every clone keeps
  the old one of. Not designed yet.
- **The last edit wins.** Two edits of one body both land; there is no
  merge of text in a body.
- **A number is known after the push.** A writer that lost the answer
  sends the push again and gets the same answer, number included, as a
  push sent twice does today.
- Reactions, milestones, projects and inline review comments on lines of
  a diff are left for later kinds.
