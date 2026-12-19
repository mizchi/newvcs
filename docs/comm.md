# Issues and pull requests in the store (`comm`): a design

Nothing here is built yet. This is what is to be built, and why it is
shaped this way. Each part names the property in `AGENTS.md` it leans on,
and what it gives up.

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
  server rebases, it does not merge), so every reader sees the files of
  `comm` arrive in the same order. Within one commit, its files are taken
  in the order of their paths, byte by byte, so that two `open.md` files
  or two edits of one issue in one push are ordered too. The state of an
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
| `edit` | `of` (the file edited), `title` (optional) | Replaces the body of `open.md` or of a comment, or the title. |
| `close`, `reopen` | | Changes its state. |
| `label`, `unlabel` | `name` | Adds or takes away a label. |
| `assign`, `unassign` | `who` (a key's label) | |
| `review` | `verdict` (`approve`, `request-changes`, `comment`), `commit` | A review of the pull request at that commit. |
| `hide` | `of` | Hides a comment from what is shown. The file stays. |
| `merge` | `commit` | Written by the server alone, as `base` takes `head` (below). A push that carries one is refused. |

A kind a reader does not know is kept and passed over, so that later kinds
do not break older readers. An `edit` never rewrites the file it edits:
the edit is a new file, and the last edit to land is what is shown. Two
edits that land at once both land, and the later one wins. This is the
one place on `comm` where a writer's work can be put aside by another's
without a refusal, and it is shown: every edit stays in the history.

## What the server checks

`comm` is held to a rule, as a ref that only promotion moves is today
(`POST /<o>/<r>/rule/comm?rule=comm`). Under it a push is refused, before
anything of it is kept, unless:

- every change adds a path that was not there, under `issues/<id>/` or
  `pulls/<id>/`, named as above, with no removal, no change to a file
  that exists, no link and no directory set whole;
- every file is at most 64 KiB, has a `kind` it may have where it is
  (`open` only in `open.md`, and every other file only beside an
  `open.md` that landed before it or in the same push), and its header
  lines are UTF-8 with no NUL;
- a `pull` names a `head` and a `base` that are refs of this repository.

These are checked where a push comes in, all of it, as every other
arrival is (What must hold: what comes from outside is checked where it
comes in). A client that does not know the rule is refused with a reason,
never accepted and then misread.

## Who wrote it

A name in a file is whatever its writer typed. What is shown as the
author of a file is the label of the key whose push landed it, which only
the server knows. The server keeps that today only for a commit it put on
a newer tip (`provenance`). Under the rule `comm` it keeps it for every
commit that lands, and answers it with the file. A clone has the files
but not the labels unless it asks the server: shown from a clone alone,
a file's author is what the file claims, and says so.

This needs a kind of key the server does not have yet: one that reads the
repository and writes `comm` and nothing else (`commenter`). Keys today
are for a repository, not a ref (`docs/server.md`, "Not done"), so
without it, whoever may comment may also push code.

## A pull request and the code

A pull request names two refs of the same repository, `head` and `base`.
Its `review` events name the commit they were made on, so a review of an
older commit is known as one when `head` has moved.

Merging is promotion (`docs/server.md`, "Promoting a candidate"): `base`
takes the commits of `head` up to the candidate, as they are, in one
transaction of the repository. In the same transaction the server lands a
`merge` event on `comm`, which it writes itself under the label `server`.
Both refs are in one repository's object, so the event and the move are
one step: a pull request is never shown as merged when `base` did not
move, nor the other way round. A merge asked again gets the receipt it
had, as a promotion does.

## Reading

Listing issues by state or label folds every event of every issue. The
server keeps the fold in a table of its own (number, kind, state, title,
labels, who opened it, when it last changed), updated by the push that
lands the events, from the paths of that push alone, as `path_index` is.
A push costs its own files, never the number of issues (What must hold:
the cost scales with what changed). The table is derived: the server can
drop it and build it again from `comm` and its record of who landed each
commit.

## Through `gh`

`gh` speaks to a GitHub Enterprise host it is pointed at
(`GH_HOST=<server>`, a key in `GH_ENTERPRISE_TOKEN`). It reads and writes
through `https://<server>/api/v3/` (REST) and `https://<server>/api/graphql`.
`gh api` with a REST path needs only REST; `gh api graphql`, and most of
`gh issue` and `gh pr`, send GraphQL:
the server answers the queries `gh` sends, which are fixed strings in
`gh`, and nothing else, as `nv git` answers what it speaks and refuses
the rest.

A write from `gh` (an issue opened, a comment, a close) becomes a commit
on `comm` made by the server, with the label of the key that asked. It
lands as any push does.

`gh pr create` needs the head branch to be on the server, and
`gh pr checkout` fetches `refs/pull/<n>/head`; `gh repo clone` clones.
All three speak Git's own protocol to the server, which it does not speak
yet (Git's smart HTTP, `git-upload-pack` and `git-receive-pack`). That
comes before `gh`.

## Order of work

1. The rule `comm` and its checks on the server, numbering, and the label
   kept for each commit, with tests that a push breaking each check is
   refused before it is kept. Then the key kind `commenter`.
2. `nv issue` and `nv pr` on the client: write a file, push, print the
   number from the answer. Concurrent writers to one issue, all landing,
   tested against the local server.
3. The table for listing, and `GET` answers for it.
4. Git's smart HTTP, reading first.
5. `/api/v3/` and the GraphQL `gh` sends.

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
