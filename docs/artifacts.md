# Git through Cloudflare Artifacts (design)

This is the design, written before the tests, as [comm](comm.md) was.
It names the property in `AGENTS.md` each part leans on, what it gives
up, and what has to be measured before it is believed. Of it, the first
three steps of the order of work are built: the push client
(`server/src/gitpush.ts`), the mirror and the tokens for Git's readers
(`server/src/mirror.ts`); of the fifth, the pack reader and the changes
of a commit worked out from its trees. No deployment mirrors anything yet: the mirror needs the `ARTIFACTS`
binding, which `server/cloudflare.config.ts` does not declare, and the
deployment check comes first.

## What it is for

nv's writers push to the nv server, on Workers, and do not queue behind
each other: the server rebases a push behind the tip when it touches
other paths (property 4). Git's writers and readers need a Git server.
The nv server speaks Git's fetch itself ([Through Git](comm.md#through-git)),
but not its push, and what it serves has no deltas: a clone is about four
times the bytes of Git's own pack, and the first fetch of a long history
can be cut short by the Worker's limit on time.

[Cloudflare Artifacts](https://developers.cloudflare.com/artifacts/) is a
Git server on the same platform: one repository per name, smart HTTP
with version 1 and 2 of fetch and version 1 of push, tokens scoped to
one repository with a lifetime, and a binding a Worker reaches it by.
The design puts the two side by side:

- **nv's writers push to the nv server**, as now. Nothing about how a
  push lands changes, and a push is answered as fast as now.
- **The nv server mirrors each ref it is told to into an Artifacts
  repository**, after the push has landed. Git clones, fetches and
  pulls from Artifacts, with a token the nv server hands out.
- **What Git pushes to Artifacts is followed by the nv server**, later
  and not in the first steps: taken in as Git made it, and joined to
  what nv's writers did since by a merge the server makes.

The nv server stays the one place where the order of a ref's commits is
decided. Artifacts holds a copy of that order, and Git's writes are
asked into it rather than written over it.

## What Artifacts gives, and what it does not

From its documentation (read from the source of developers.cloudflare.com,
as of 2026-12-21), and to be checked against a real repository before
any of it is relied on (see [Checking a deployment](#checking-a-deployment)):

| | |
| --- | --- |
| A repository | `https://<account>.artifacts.cloudflare.net/git/<namespace>/<repo>.git`, made by the binding's `create(name)` or `import({source, target})` |
| Reads by Git | `git-upload-pack`, protocol v1 and v2 (`ls-refs`, `fetch`; shallow and deepen in v1; not `filter` or `include-tag`) |
| Writes by Git | `git-receive-pack`, protocol v1 only |
| Writes otherwise | none: the binding and the REST API create, import, fork, delete, mint and revoke tokens, and read refs, commits, trees and files. Every change to a ref is a Git push. |
| Tokens | `read` or `write`, for one repository and all of its refs, a lifetime of 60 s to 365 days; `Authorization: Bearer <token>` or Basic with the token as the password |
| Telling others | an event `cf.artifacts.repo.pushed` with the ref, `before`, `after` and the commits, through a queue's event subscription; `listRefs()` to look |
| Limits | 64 MiB and 50,000 objects a push; 32 MiB a file; 100,000 entries a directory; 1 GB a repository (made after 2026-09-29); 2,000 Git requests in 10 s for one repository |
| Errors that matter here | `UPSTREAM_UNAVAILABLE` (10401: busy with another write, retry after `Retry-After`), `RATE_LIMITED` (10403), `MEMORY_LIMIT` (10402), `REQUEST_TIMEOUT` (10107: a push upload stalled) |
| Cost | each push, clone or fetch is an operation; 10,000 a month, then $0.15 a thousand (Workers Paid). Storage $0.50 a GB-month past the first |
| Local tests | a simulator behind the binding, backed by a real Git on the machine, through `wrangler dev` or Workers Vitest |

What its documentation does not say, and what the design must not
assume until it is seen:

- whether a push's old value is checked, so that `<old> <new> <ref>`
  fails when the ref is no longer `<old>` (Git's own `receive-pack`
  does, under the ref's lock);
- whether a push that is not a fast-forward is refused or taken, and
  whether a ref can be kept from being moved by any write token;
- whether `atomic` is offered for a push of several refs;
- whether a pack it serves has deltas when the pack it was pushed had
  none;
- how long the `pushed` event takes to arrive, and whether it can be
  lost or come twice.
- how soon a token that was revoked is refused.

## A ref has one writer: the nv server

The mirrored ref in Artifacts is written by the nv server and by nobody
else, in the first steps. A token can not be kept to some refs, so this
is a rule of who is given a write token, not something Artifacts holds:

- A key that may read the nv repository can ask the nv server for a
  `read` token of its Artifacts repository. The key is checked first,
  and the token's lifetime is the shorter of an hour and what the key
  has left. That is what a Git reader clones with.
- A token outlives nothing it was minted for. Artifacts checks its own
  token, not the nv key, so the repository's object keeps the id of
  each token it minted (never the secret) under the label it was minted
  for, until the token expires. Taking a key back, or granting its
  label another key, revokes each of them through the binding
  (`revokeToken`) before it is answered, so that the next request with
  one is refused as the next request with the key is ("a key taken back
  is refused by the next request, not some seconds later"). A revoke
  Artifacts does not confirm leaves the token's id kept, is tried again
  on an alarm, and is said in the answer. How soon Artifacts refuses a
  token after it is revoked is not in its documentation, and is one of
  the deployment checks below.
- No key is handed a `write` token, the server's own included, until
  following outside pushes is built ([Following Git's
  writes](#following-gits-writes)). Then a key that may write may have
  one, and its pushes are followed, not refused. The mirror mints its
  own, below.
- The token the mirror pushes with is minted by the Worker through the
  binding, held in the memory of the repository's object until a minute
  before it expires, and never written to its storage, a log, an answer
  or the bucket.

(Leans on "the server knows who asks before it reads what they sent"
and "a key lives outside every workspace". Gives up: a Git writer who
is handed a write token can still move the mirrored ref; the mirror
then stops, as below, rather than being kept from it.)

## The mirror

Each repository that is mirrored names its Artifacts repository and the
refs that go to it (by default every ref but `comm`, which holds issues
and pull requests as nv's files and is read through `gh`). The
repository's object keeps, for each mirrored ref:

- `sent`: Git's id of the commit Artifacts is known to have on the ref,
  or none;
- `sending`: the one push a run has sent and not yet heard `ok` for,
  as its old value and the commit it moves the ref to, or none;
- `due`: whether the ref has moved since.

A push that lands sets `due` in the same write that moves the ref, and
nothing else: the push is answered as it is now (property 4, "no write
waits on the whole"). An alarm of the repository's object then runs the
mirror, at most once a second for each repository, so that a hundred
pushes in a second are one push to Artifacts. Each run:

1. Works out Git's ids of the ref's new commits, as a fetch from the nv
   server does now (`server/src/git.ts`), a round at a time and kept,
   so that a run cut short is taken up where it stopped.
2. Makes a pack of what the ref's tip has that `sent` does not: the
   commits, and the trees and contents each changed, as the fetch's
   pack is made. Past 64 MiB or 50,000 objects it is cut at a commit,
   and the ref is pushed to that commit first, then on from there. A
   commit is never cut: one that alone is past either limit (the nv
   server takes 100,000 paths in a push, `PUSH_PATHS_MAX`) stops the
   mirror of the ref at that commit, which is recorded with the limit it
   is past and shown as a diverged ref is (below). It is not tried again
   until the server's key says so, after the commit was replaced by
   smaller ones or the limit was raised.
3. Writes `sending`, the old value and the commit this push moves the
   ref to (the tip, or where the pack was cut), and only then pushes it
   with `receive-pack` version 1:
   `<sent or zeros> <that commit> refs/heads/<ref>` with
   `report-status`, and `atomic` where it is offered.
4. Only once Artifacts says `ok` for the ref, writes `sent` as that
   commit and clears `sending` in the same write, and clears `due` if
   the ref has not moved again meanwhile. An answer that is not `ok`
   clears `sending` too.

What it costs, and what it does not:

- A run sends what changed since `sent`, never the whole tree: a pack of
  the commits and of the trees and contents they changed (property 1,
  "costs what changed").
- Pushes that land close together are one run, and one Artifacts
  operation. At most one push a second for a repository is at most 2.6
  million operations a month, about $390 at the price above, however
  many writers there are; a repository pushed to every few seconds costs
  a fraction of that. A longer interval, set for the repository, trades
  how stale Git's copy is for that cost. The interval is a limit of
  `limits` and is measured before it is set.
- A contents is read from the bucket once for the pack and hashed as it
  is read, as for a fetch. A file over 32 MiB is a file Artifacts will
  not take: the mirror stops at the commit that adds it and says so.

### When a run is killed, refused or finds something else

- **Killed after Artifacts took the push, before `sent` was written:**
  the next run reads the ref from the advertisement of `receive-pack`
  (or `listRefs()`), finds the commit `sending` names, writes `sent` as
  it, clears `sending` and goes on. It pushes nothing twice ("a process
  killed at any moment leaves what was, or what was meant"). Finding
  `sending`'s old value instead, it knows the push did not land, clears
  `sending` and pushes again.
- **Refused for being busy, limited or out of time** (`UPSTREAM_UNAVAILABLE`,
  `RATE_LIMITED`, `REQUEST_TIMEOUT`): the run ends, `due` stays, and the
  alarm is set again after `Retry-After`, or after a wait that doubles to
  a limit. Every wait goes through `limits` ("nothing waits without
  end").
- **The ref in Artifacts is neither `sent` nor what `sending` names:**
  somebody else moved it. That it is a commit the nv ref has says
  nothing: a Git writer who moved it back to an older commit of nv's
  moved it too, and only the one push recorded in `sending` is taken as
  nv's own. The run stops, writes nothing to Artifacts, and records the
  ref as *diverged*, naming Git's id it found. nv's writers go on
  pushing to the nv server, and the ref goes on landing there; Git's
  copy of it stays where the other writer left it. A diverged ref is shown by `nv team events`
  and in the answer of each push to it, and the mirror of it starts
  again when the server's key says so (after a Git writer's commits
  were brought into nv by hand), or, once it is built, by following.
- **What the push says is wrong** (an `ng` the run does not know, a
  report that does not parse): the run stops for that ref, and says what
  Artifacts said, cut to a line. Nothing is retried that would push
  again what was refused.

### What a reader of the mirror sees

Every commit nv's writers pushed, under the ids Git would give it: the
ids the nv server already gives a fetch, the same as `src/git.rs` gives
on a client, and an imported Git commit's own. A snapshot never reaches
it ("a snapshot is private"). It is at most the interval behind the nv
server, more while Artifacts refuses, and the nv server says how far
behind it is (`sent` against the tip) for each ref.

## Following Git's writes

Later, and only once the mirror is in use. A push that Git makes to
Artifacts is taken in by the nv server; nothing a Git writer committed
is dropped, and nothing nv's writers committed is either.

- **Learning of it:** the `pushed` event, through a queue the Worker
  consumes, and a look at `listRefs()` at each mirror run in case an
  event was lost. An event that comes twice is a ref already followed.
  A lost event on a repository nv's writers have stopped pushing to
  would bring no mirror run, so a followed repository also has an alarm
  of its own that looks at `listRefs()` every so often whether or not
  anything is due: an interval of `limits`, set from what the deployment
  check finds of how often events are lost, and counted in the cost
  above (a `listRefs()` is a read, one hundredth of an operation).
- **Reading it:** `upload-pack` from Artifacts, asking for what is past
  the commits the nv server has. The pack is read in the Worker: inflated,
  its deltas resolved, each object's SHA-1 checked, held to the same
  sizes as a push to the nv server, and every commit and tree held to
  the checks a push is held to, in the one place they are made ("what
  comes from outside is checked where it comes in"). A commit that does
  not pass is not taken, and the ref is diverged as above. The making of
  an nv commit from a Git commit's changes was to be the client's (`nv
  import`), built into the Worker's WebAssembly as the merger is. It is
  not: what the client's import does beyond the two things below is
  bound to its store and to Git's command line, and what is left (a
  commit's parent, its changes, and the rest of Git's commit as it is)
  is a few lines on the server. What keeps the two from drifting is the
  check the client makes too: each commit made is worked out back to
  Git's tree and Git's id by the server's own derivation, the one a
  fetch and the mirror use, and is not taken unless both are Git's. Two
  things it leans on are Git's, and a Worker has no Git to ask:
  - **The changes of each commit.** The client has them from
    `git log --raw` and `git diff-tree`. The Worker works them out
    itself, from the commit's tree and its first parent's, going only
    into directories whose ids differ, so that it costs what changed
    and not the tree (property 1). Its output is held to `git log
    --raw`'s for the same commits in a test, before it is used.
  - **The objects in a pack.** The client reads loose objects itself
    and asks `git cat-file` for packed ones (`src/git.rs`). One has to
    be chosen or written: inflating a pack's objects and resolving their
    deltas, both kinds, held to the sizes above before an object is
    unpacked. A pack's format is Git's and nothing more, so gitoxide's
    (`gix-pack`'s decoding of pack data, not its store) is the first to
    be weighed, under "Borrowing from gitoxide" in `AGENTS.md`.

  What these add to the Worker's size, and how much memory a pack takes
  to read within its 128 MB, is measured before they are chosen; a pack
  too large to read at once is read a commit at a time, as Git ids are
  worked out now.
- **Taking it in:** Git's commits are kept as Git made them, with their
  own ids: they are what every Git clone of Artifacts already has, and a
  rebase would give them others. If nv's ref has not moved past the
  commit they stand on, the ref takes them as they are. If it has, the
  server makes a merge commit of the two, as it rebases a push now:
  paths only one side changed are taken from that side, a `merge=union`
  file is merged, and the merge lands on nv's ref and is mirrored as a
  fast-forward of the Git writer's tip. Where both sides changed one
  file otherwise, there is no merge: the ref is diverged, and the nv
  tip is pushed to Artifacts under `refs/heads/nv/<ref>` for a Git
  writer to merge and push.
- **What a merge needs of the nv server:** a ref there was one line of
  commits. The decoder refused a commit of more than one parent
  (`server/src/commit.ts`), and Git's ids were worked out with one parent
  each (`server/src/git.ts`). A Git writer's merge, or the server's own
  merge above, is neither, so following needs, before anything is taken
  in:
  - a commit of more than one parent kept and checked, as a commit is
    a list of parents and the paths changed against the first;
  - the line check of a push and of a sync made to allow a merge's other
    parents, as long as each is a commit the ref already had or one the
    same push brings;
  - history walks (what a sync is sent, what a pull request is ahead by,
    the rebase of a push behind the tip) along the first parent, with a
    merge's other parents' commits reachable for a fetch;
  - Git's ids of a commit with every parent it has.
  Each is its own step with a test that fails first. They are built for
  a Git writer's merges (step 5, its third part); the server's own merge
  above is not yet, and a ref both kinds of writer moved stays diverged.

(Leans on "where Git shares the directory, Git is Git and nv follows",
at the size of a server, and on "a push lands whole": a followed push
lands as one write. Gives up: Git's history of a ref that both kinds of
writer use has a merge each time they cross, where nv's own writers
would have had none.)

## What a Git writer may do instead, at the end

If following is not enough, the Worker can take Git's push itself: answer
`receive-pack` for the nv repository, read the pack as above, and land it
through its own push path, under the asking key, with refs a key may and
may not write. Artifacts is then a mirror only. This is the last step,
and only if the others leave a need.

## Checking a deployment

None of this can be checked from an agent's container: Artifacts needs
the deployer's Cloudflare account, and the Worker is not deployed by an
agent. The tests run against a stand-in made of a real Git: a bare
repository served by `git http-backend`, behind a binding that hands out
its address and a token. That checks the protocol against Git's own
`receive-pack`, including a push whose old value is no longer the ref's.
Before a mirror is used, the deployer checks against a real Artifacts
repository, with a script that:

1. pushes a ref with an old value that is no longer the ref's, and sees
   it refused;
2. pushes a commit that is not a fast-forward, and records whether it is
   taken;
3. pushes two refs with `atomic`, one of them stale, and records what
   lands;
4. pushes a history without deltas and clones it, recording the size of
   the clone's pack against `git clone --no-local` of the same history;
5. pushes once and times the `pushed` event's arrival in a queue;
6. mints a read token, revokes it, and times how long a fetch with it
   is still served;
7. times a mirror run of one commit of one file, of 1,000 paths, and of
   a history of 300 commits, on the deployed Worker.

The answers go in this document, with the date and the account's plan,
and decide the questions above before the mirror is turned on.

## Order of work

1. **A Git push client in the Worker:** `receive-pack` version 1 against
   the stand-in, with `report-status`, the old value checked, and the
   pack made as a fetch's is. Tests first: a push of one commit, of a
   history, of a ref whose old value is stale (refused, nothing
   written), and of one cut in two at the object limit. *Built*
   (`server/src/gitpush.ts`, `server/test/gitpush.test.ts`):
   - The advertisement is read first. A ref that is not at the old value
     is not pushed to (`moved`, naming what is there). One moved between
     that look and the push is refused by Git itself: `git http-backend`
     answers `atomic transaction failed` and keeps the other writer's
     commit.
   - Only a fast-forward is pushed. A tip that is behind the ref, or on a
     line of its own, is refused before anything is sent. Where two nv
     commits are one Git commit (one sets a file to what it already
     was), the ref's old value is found on the tip's own line, not
     taken from the one nv commit Git's id was first worked out for.
   - The pack holds what the ref's line has past the old value. Its size
     is bounded before it is sent: each object's bytes, as zlib holds
     them at their worst. The commits are sized oldest first, 64 at a
     time at most (`PLAN_COMMITS`), so that a long history is never
     planned whole. A part that does not fit is halved. Past a limit, the
     push goes to the last commit that fits (`tip: false`), and the
     caller pushes on from there. A commit past a limit by itself is not
     sent at all (`too large`, naming the commit and the limit).
   - `sending` is told the old value and the commit before the pack is
     sent, and only if it is.
   - An answer of 408, 429 or 5xx is `unavailable`, with `Retry-After`
     where it was given; any other refusal is `refused`. So is a report
     that is not exactly `unpack ok` and one line for the ref.
   - Each request and the reading of its answer is waited for for two
     minutes at most (`PUSH_WAIT_MS`).
   - The token is sent as a bearer on both requests.
   - Not done: a Git tree of more than 16 MiB (a directory of some
     hundreds of thousands of entries) is more than one answer from the
     repository's object holds, as for a fetch ([comm](comm.md)). A push
     that needs one fails with an error, rather than going as far as the
     commit before it.
2. **The mirror in the repository's object:** `sent` and `due`, the
   alarm, the run, and each way it is killed, refused or finds the ref
   moved (a lost `ok`, and a ref another writer moved back to an older
   commit of nv's, which is diverged), and a commit past a push's
   limits, each with a test that fails first. A push to the nv server is
   timed with the mirror on and off, against the 4–6 ms in `AGENTS.md`.
   *Built* (`server/src/mirror.ts`, `server/test/mirror.test.ts`):
   - `PUT /<o>/<r>/mirror/all?to=<name>` mirrors a repository to the
     Artifacts repository `name`, every ref but `comm` due at once, and
     `DELETE` of it stops the mirror and forgets what it knew. `POST
     /<o>/<r>/mirror/<ref>` starts a stopped ref again. All three take
     the server's own key alone. `GET /<o>/<r>/mirror/all`, by any key
     that reads, gives each ref's `sent`, `due` and `stopped`. A ref is
     started again naming the stop that was looked at: `to`, the
     Artifacts repository, and for a diverged ref `found`, the commit it
     was found at (or `none`). Another stop, of a repository the mirror
     was set to since or at another commit, is a 409 and stays stopped.
   - A mirror set to another repository, or taken back, ends the run
     under way: each mirror has an epoch, and a run that finds it is no
     longer the mirror's sends nothing more, cuts short a pack it is
     sending, and writes nothing of what it heard. A pack sent whole
     before may still land in the old repository.
   - The repository's object keeps `sent`, `sending` and `due` for each
     ref, and `stopped` with why. The push that lands a ref marks it due
     in the transaction that moves it. The object's alarm is set once
     that transaction is done, no sooner than a second after the last
     run, and not again while one is set: a push during a wait for
     `Retry-After` does not bring the run forward, and a run that has to
     wait moves an alarm a push set while it ran.
   - A run pushes each due ref with the push client, at most eight
     pushes a run (`MIRROR_PUSHES_PER_RUN`); a history cut at a push's
     limits goes on in the next run. A ref that moved while it was
     pushed stays due.
   - A push whose answer was lost keeps `sending`, and the next run
     takes the ref as landed when the advertisement shows the commit
     `sending` names, pushing nothing again. A busy answer keeps
     `sending` too: it may be the advertisement's, which says nothing of
     the push before. A ref found anywhere else,
     an older commit of nv's included, is *diverged*. A commit past a
     push's limits by itself, and a refusal, stop the ref too. Each
     stop is an event (`mirror`, which `nv team events` prints with its
     reason), and the answer of each push to the ref says it
     (`mirror.stopped`), and so does the answer to a push sent again
     after its answer was lost. Started again, a diverged ref goes on from
     where it was found, which the push client holds to a fast-forward.
   - A busy, limited or timed-out Artifacts is asked again after
     `Retry-After` (a second at least and an hour at most), or after a
     wait that starts at a second and doubles to ten minutes.
   - The write token is minted through the binding for an hour, held in
     the object's memory alone, and minted again a minute before it
     expires.
   - An alarm written down and never set (the object killed between the
     write and setting it) is set again by the next push, or the same
     push sent again, once it is a minute overdue.
   - What it costs a push, measured on node in this container (4 cores),
     2026-12-22: the mirror's own step (`mirrorLanded`) is 10–17 µs
     where the repository is not mirrored and 36–56 µs where it is, on
     pushes of one commit of one content that take 1.3–1.7 ms through
     the Worker (`server/test/mirror-bench.ts`), whose medians with the
     mirror on and off differ by less than their noise. Not measured on
     workerd.
   - Not done, and open:
     - The run is in the repository's object: building and hashing a
       pack of up to 64 MiB there is work on the thread every push to
       the repository shares, between the waits on Artifacts. How long
       a push waits behind a run is item 7 of the deployment check.
     - A file over 32 MiB is pushed, and Artifacts' refusal stops the
       ref, rather than the run stopping at the commit before sending.
     - `listRefs()` on an alarm, for following Git's writes, is step 5.
3. **Tokens for Git's readers**, minted for a key that may read, and
   revoked when it is taken back or replaced: tests first that a fetch
   with the token is refused after either.
   *Built* (`server/src/mirror.ts`, `server/test/tokens.test.ts`):
   - `POST /<o>/<r>/token/read`, by any key that may read a mirrored
     repository, answers `{ remote, token, expires }` with
     `Cache-Control: no-store`: a `read` token of its Artifacts
     repository for an hour (`READ_TOKEN_TTL_S`; keys have no end of
     their own to be shorter than). Git fetches with it as a bearer, or
     as the password of Basic. Given on Git's command line, a token is
     in the process list for anyone on the machine to read; from the
     environment it is not:
     `NV_GIT_AUTH="Authorization: Bearer $TOKEN" git
     --config-env=http.extraHeader=NV_GIT_AUTH clone $REMOTE` (Git
     2.31 or later), or a credential helper that says the token as the
     password. A write token is not handed out: `token/write` is a 404,
     for the server's own key as for any other, and the mirror's own
     stays in memory.
   - The object keeps each token's id, the label and hash of the key it
     went to, the Artifacts repository and when it expires; never the
     token. A token is stale when its key is no longer under its label
     (taken back, or the label given another key; granted again as
     itself, as another kind, it keeps its tokens, since every kind of
     key reads), or when its repository is not the mirror's (taken back
     or set elsewhere).
   - A token is set to be revoked in the write that makes it stale
     (`DELETE` of a key, a grant under its label, `PUT` or `DELETE` of
     the mirror), with the alarm set to try it a second later; then it
     is revoked through the binding before the change is answered. A
     request killed between the two leaves it to the alarm, and nothing
     has to be sent again. Once set, it is revoked whatever comes
     after: the key granted again as itself, or the mirror set again to
     the same repository, does not keep a token the answer said would
     go. A token minted while its key was taken back is revoked, and not
     handed out (403).
   - A revoke Artifacts does not confirm (a throw, or `false`) keeps
     the id, is said in the answer (`tokens: { unconfirmed }`; the
     `DELETE` of a key answers 200 with it rather than 204, and
     `nv revoke` and `nv grant` say it on standard error), and is tried
     again on the alarm after a wait that starts at a second and
     doubles to ten minutes. The object has one alarm: it is set for the
     soonest of the mirror's run and a revoke to try again, and a run
     whose time has not come waits when it goes off for a revoke.
   - Tokens past their time are let go of without a revoke, on the
     alarm, and when a token is handed out.
   - Not done, and open:
     - A token handed to the server's own key is not revoked when
       `NV_ADMIN` is changed: it lives its hour.
     - How soon Artifacts refuses a revoked token is item 6 of the
       deployment check. Until then, "refused by the next request" holds
       of the stand-in, not of Artifacts.
     - No client command asks for a token yet: it is the request above.
     - Nothing keeps two repositories from being mirrored to one
       Artifacts repository, or to one that holds another's refs: a
       reader of either is handed a token that reads both. The
       mirror's target is the server's own key's to choose, and is
       not checked.
     - A token outlives a Worker rolled back to before this step: that
       Worker neither revokes nor retries, and Artifacts takes the
       token until it expires. Before going back, take back the keys
       and the mirror, or wait an hour after the last token was
       handed out.
4. **The deployment check** above, by the deployer, and this document
   brought up to date with what it found.
5. **Following Git's writes:** first a pack reader for the Worker and
   the changes of a commit worked out from its trees, each chosen and
   measured as above; then fast-forwards of one line taken
   in; then merges, with the server's changes for commits of more than
   one parent listed above.
   *Built, its first part* (`server/src/packread.ts` with
   `server/packreader/`, `server/src/treediff.ts`, and their tests);
   nothing calls them yet:
   - **The pack reader** is `gix-pack`'s decoding of pack data, compiled
     to WebAssembly (`src/packreader.wasm`, 314 KB). Each object comes
     out as Git has it, named by the SHA-1 of what it is, the same as
     `git cat-file --batch` gives for packs with deltas against offsets
     and against ids. Its choice and numbers are in
     [performance](performance.md#reading-a-git-pack-in-the-worker).
   - What a pack is held to (`PACK_LIMITS`): its checksum, before
     anything of it is read. 200,000 objects at most, before anything
     is read. Each object is 16 MiB at most, as a content of a push is;
     a delta is held to the size it says it makes before it is made,
     and making one to 48 MiB: twice its chain's largest object, and
     the chain's deltas. A chain that needs more (its deltas each near
     the size they make) is refused as that, though each object of it
     is within its limit.
     All of it may unpack to 256 MiB at most, counting every object and
     every delta inflated. Refused too: a delta that stands on an
     object the pack does not have (a thin pack: the follower does not
     ask for one), and bytes past the last object.
   - Objects come out one at a time. What is held while a pack is read
     is the pack, the object being made, and the objects the deltas
     still to come stand on: 16 MiB of them, and twice the largest of a
     chain while it is made. A pack can be refused after objects of it
     came out, so nothing is taken from one until it is read to its end.
   - **The changes of a commit** come from its tree and its first
     parent's (`treeChanges`). They are what `git diff-tree -r --raw
     --no-renames` says, in its order, for twelve commits that edit,
     change modes, turn a file into a link, a file into a directory and
     back, remove a directory whole, and add, move and remove a
     submodule. Only directories whose ids differ on the two sides are
     read. A file of mode 100664, which the server takes, is read as
     Git reads it: as 100644. The tree diff is not borrowed: `gix-diff` asks for objects as
     it goes, and here a tree may be one the server works out of its own
     commits, from the bucket. An entry's name is held to `nameOk`, the
     one check of a name; the rest of what a tree is checked for is
     where a commit is taken in, the next part.
   - Not done, and open:
     - A pack is read in memory, and its worst case nears a Worker's
       128 MB: 32 MiB of pack (a request's body), 48 MiB to make a
       delta, 16 MiB of objects kept for
       deltas, the object handed out, and the ids of 200,000 objects.
       What the deployment check finds of `workerd` may lower the
       limits.
     - A history that unpacks to more than 256 MiB, such as this
       repository's whole history, is more than one pack. It is fetched
       a part at a time, when following asks for it.

   *Built, its second part* (`server/src/follow.ts`, the route
   `POST /<owner>/<repo>/follow/<ref>`, and `server/test/follow.test.ts`):
   a Git writer's fast-forward of a mirrored ref, taken in when asked.
   - **Who asks:** the server's own key, and nobody else (403). There is
     nothing yet that asks on its own: no queue consumer for `pushed`
     events and no look at `listRefs()`; until there is, whoever deploys
     the server calls the route, for instance from a scheduled job. A
     ref the repository does not mirror is 404.
   - **What it does:** looks at the ref in Artifacts (`upload-pack`'s
     advertisement, with a token of the mirror's, read), and, where it
     is not where the mirror left it (`sent`), fetches the pack of what
     is past `sent` (`upload-pack` version 1, not thin, 32 MiB at most,
     each request two minutes at most) and reads it whole with the pack
     reader, held to 48 MiB unpacked here (`FOLLOW_LIMITS`), since every
     object is kept until the pack is read to its end. The changes of its
     commits are held to what a push may change (100,000 paths, of a
     million parts: each directory on the way and the file's name), and
     the entries of trees read on the way to them to 400,000, all counted
     as they are worked out: a pack of a few hundred bytes whose
     trees name each other twice over at each of twenty levels names a
     million files, and is refused while it is read (409). Artifacts that
     cannot be reached, or does not answer in time, is 503. From the
     advertised tip back to `sent`, by first parents, each commit has to
     be in the pack: a line that does not reach `sent` (a history
     rewritten, a ref set elsewhere, a merge whose first parent is not
     the ref's) is refused as not a fast-forward (409). A ref taken away
     in Artifacts is refused too. Merges on the line are the third part,
     below.
   - **nv's ref has to be where Artifacts was:** its tip's Git id is
     `sent`. Where nv's writers pushed meanwhile, nothing is taken in
     (409, "moved past"): that is the merge of the next part. Where nv's
     tip already is Artifacts' (it was followed before), the answer is
     `followed: 0`.
   - **Making nv's commits:** each Git commit, oldest first, is an nv
     commit of its parents, the changes `treeChanges` finds from its
     first parent's tree to its own, and the rest of Git's commit after the
     parent lines as it is. A content is the pack's, or one the
     repository already has under that Git id (a file set back to what
     it was is not in the pack); anything else is refused. Before
     anything is sent on, the commit is worked out back to a Git tree
     and a Git id (`Deriving.apply` and the commit's bytes), and both
     have to be Git's: a tree nv would write otherwise (an entry of mode
     100664, which nv records as 100644, or entries out of Git's order)
     is refused (409, "not one nv gives back"), never taken under an id
     nobody else has.
   - **Landing:** through the push route itself, as a request of the
     Worker to its own handler with the server's key: every commit and
     content is checked there as every push is (a name no tree may have,
     two names a case-folding file system takes for one, `.gitmodules`,
     the sizes), and the push lands whole or not at all. It is a push
     with `ff=1`: it lands only where its first commit stands on the
     ref's tip, and is otherwise 409 `{ status: "moved" }`, never rebased
     and never kept aside, since a rebase would give Git's commits other
     ids. A refusal there is answered as 409 with its reason, and
     nothing lands.
   - **The mirror:** once landed, the ref's `sent` is Artifacts' tip, a
     stop of `diverged` is cleared, and the ref is due, so that the next
     run pushes on from there what nv's writers pushed after (a
     fast-forward of the Git writer's tip). A run that read the ref
     before a follow moved `sent`, and was waiting on Artifacts as it did,
     writes nothing of what it was answered (it would have found the Git
     writer's commit and stopped the ref as diverged): it looks again
     from where the ref is now. A ref that stopped for
     another reason (too large, refused) is not followed until it is
     started again (409), and one with a push of the mirror's on its way
     is answered 503.
   - **What it costs,** through the Worker on node, the stand-in's `git
     http-backend` answering, on a 4-core Linux VM (`node
     test/follow-bench.ts <files> 5`, the median of five follows, each
     commit an edit of one file; a merge of 10 is one line commit and a
     merge of a side line of ten, the third part below). Measured again
     with the third part, on a day the machine was slower: origin/main
     before it, run in turns with it on 10,000 files, took 51 ms, 103 to
     128 ms and 446 to 518 ms where it took 53 ms, 102 to 125 ms and 471
     to 498 ms, the same within the machine's spread.

     | Tree | 1 commit | 10 commits | 100 commits | A merge of 10 |
     | --- | --- | --- | --- | --- |
     | 1,000 files | 37 ms | 58 ms | 190 ms | 80 ms |
     | 10,000 files | 54 ms | 126 ms | 566 ms | 173 ms |

     The numbers before the third part, the same day as the second part's
     review, were 32, 53 and 178 ms on 1,000 files, and 43, 99 and 438 ms
     on 10,000. Of one commit's 43 ms then, 12 were the advertisement and
     17 the fetch, both `git http-backend` starting; reading the pack,
     working out the commit and landing it were 5 to 7 ms each. A merge
     of 10 is twelve commits worked out (the line's, the merge, and the
     ten it brought), against ten on the line: 80 and 173 ms against 58
     and 126. A commit's cost grows
     with how deep and how wide the directories it changes are (40
     directories of 25 and of 250 files here), as the tree diff and the
     derivation read each directory on the way to the file whole; not
     with the files elsewhere. Remembering a name's check, as a path's
     already was, took 100 commits on 10,000 files from 547 ms to 438.
     Holding the changes to a budget, after, was measured in turns with
     and without it, three times each: 441 to 539 ms with it, 452 to
     469 ms without, a spread of the machine's rather than of the budget,
     which is a subtraction for each tree read and each path changed.
   - Not done, and open:
     - Nothing asks on its own (above). A `pushed` event that comes
       twice, or a look that comes after a follow, finds the ref
       followed and does nothing.
     - No key is handed a write token of Artifacts yet ([A ref has one
       writer](#a-ref-has-one-writer-the-nv-server)): following is
       built for the writer who has one anyway, and handing them out is
       its own step.
     - A Git history past what one follow holds (a 32 MiB pack, 48 MiB
       unpacked, 100,000 paths changed, a million parts of them, or
       400,000 entries of trees read,
       a push of 32 MiB or of more commits than a push may have) is
       refused as too large, not taken in a part at a time.
     - A Git writer's file of mode 100664, or a tree in an order Git does
       not write today, is refused, as above.
     - A ref both kinds of writer moved is the next part.

   *Built, its third part* (`server/test/merges.test.ts`, the merge
   cases of `server/test/follow.test.ts`, `server/test/git.test.ts` and
   `server/test/mirror.test.ts`, and the client's in
   `tests/lying_server.rs`): a Git writer's merges, followed and kept
   whole.
   - **What a ref holds:** its history is still one line, each commit on
     the one before by its first parent, numbered as before. A merge on
     it is a commit of up to 128 parents, none twice, its changes against
     the first. The commits of the lines it merged, down to commits the
     ref has, are its side commits: kept beside the line (`sides`, which
     merge brought each), in no `since`, `log` or pull request of the
     line, and handed over by `GET /<owner>/<repo>/sides/<merge>`, oldest
     first, 4 MiB of commits a page (`docs/server.md`). A side commit is
     kept once for a ref: a later merge of a line on it brings only what
     is new. A promotion takes a merge's side commits to the ref it
     promotes to.
   - **A push of a merge** (`docs/server.md`, "Merges") carries the line
     and the side commits, each after what it stands on, and is taken
     from the server's own key alone: following lands through it. Every
     commit of it is checked as a line commit is, its contents too; a
     commit no merge of the line reaches, a side commit on what neither
     the push nor the ref has, or one that sets a directory whole is
     refused. Behind the tip, a merge is rebased on its first parent and
     keeps the others, as a rebase always did, unless a side commit stands
     on a commit of the push's own line, or another parent of a merge is
     one, side commits or none (409, "moved": the rebase would give that
     commit another id). A side commit the ref has already, on its line or
     a merge's, through the refs it was started on too, is not kept again
     as the new merge's. A conflict keeps the side commits aside with the
     rest.
   - **Following a merge:** the line is the advertised tip's first
     parents back to `sent`. Each merge's other parents bring the
     commits of the pack they reach that no merge before it brought,
     parents first; one that stands on a commit outside the pack stands
     on one this repository has under that Git id, or is refused (409),
     and a merged history with no commit in common with the ref's is
     refused too. Each side commit is made as a line commit is, from its
     first parent's tree, and its Git tree and id are worked out again
     with every parent; one whose tree has two names a case-folding file
     system takes for one, in a directory it changed, is refused (409),
     as the push holds the line to that. `followed` counts the line.
   - **Git's ids** of a merge and of its side commits name every parent
     (`Deriving.commitsTo`, side commits worked out before their merge).
     A fetch and a clone of the nv server's Git, and the mirror's push to
     Artifacts, send a merge's side commits with it; the mirror's line is
     still the first parents. A Git clone of the nv server has the Git
     writer's history, every id the same.
   - **A sync** (`src/remote.rs`) asks for the side commits of each merge
     it is handed, before it keeps any commit: each the commit its id
     says, its header one Git takes, on commits the store has or that
     came before it, setting no directory whole; a merge whose other
     parents did not all come is refused, and nothing moves. Their
     contents in view are fetched as the line's are, so that `nv git
     log` gives each the id Git gives it. A workspace commits on a merge
     and pushes as on any commit.
   - Not done, and open:
     - A client's merge is still pushed with `--flatten`: taking one
       whole would need its side commits' trees checked as following
       checks a Git writer's (`limitations.md`).
     - The server's own merge, where both kinds of writer moved the ref,
       and `refs/heads/nv/<ref>` where it cannot merge, are the next
       part.
     - Two spellings of one name are refused across the line's commits,
       not across a side line's: a side commit is never written out by
       nv as the line's commits are, one after another.
6. **The Worker taking Git's push**, if it is still needed.

## Given up, and open

- Git's copy of a ref is behind nv's by the mirror's interval at least.
  A Git reader who needs what was pushed a moment ago asks the nv server
  (its own `upload-pack` stays).
- Contents are stored twice, in the nv server's bucket and in Artifacts.
- A repository past 1 GB, a file past 32 MiB, or a directory of more
  than 100,000 entries can be in nv and not in Artifacts: its mirror
  stops there and says so.
- `comm` is not mirrored by default; issues and pull requests are read
  through `gh` from the nv server.
- If the deployment check finds that Artifacts goes on serving a token
  for some time after it is revoked, a key taken back can still fetch
  through a token minted for it for that long, and an hour at most, the
  longest a read token lives. That is accepted, and written here with
  the time measured, rather than putting every Git read through the
  Worker.
- Which of the behaviours above Artifacts has is not known until the
  deployment check.
