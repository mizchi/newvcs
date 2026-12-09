# A model of pushing and syncing

`Sync.tla` is a model of several workspaces pushing to and syncing with one ref, written to
find the orders of events in which nv does the wrong thing. It follows the code, not a design
of it: the server is `server/src/repo.ts` `push`, a workspace is `src/remote.rs` `push`,
`sync` and `arrive_from`, and going back is `src/workspace.rs` (`restore pushed`,
`restore before-sync`) and `nv git commit --amend`. Where the code makes a choice (to tell its
own commits on the ref by what they say and change, to merge on a given tree), the model makes
the same one, so that a counterexample is a sequence of nv commands.

It is checked with [idealis](https://github.com/mizchi/idealis), a TLA+ checker in Rust.

## What is in it

- A ref, as the server keeps it: commits, and which push landed where. A push on the tip lands
  as it is; one on an older commit is checked, path by path, against everything the ref took
  since, and lands rebased or is refused; a push sent again gets the answer it got.
- Workspaces: what each published and has not pushed, its files, the position of the ref it
  last saw. They write lines, commit, push, sync, amend, set aside and undo a sync.
- A workspace can be killed while it waits for the answer to a push. What it sent may land all
  the same, before or after anything else.
- A file is two lines, merged line by line as Git's three-way merge does for lines far apart.
  A line can be written back to what it was: the same content, a new write. nv compares
  contents; the invariants follow writes.
- An arrival is worked out in four steps (`Begin`, `Sides`, `Commits`, `Files`), each from what
  the one before stored. Nothing else happens meanwhile: it reads only its own workspace and a
  part of the ref that does not change.
- With `Remade` (`Fork.cfg`), commits are made again as nv makes them again, and a workspace
  can be forked:
  - A commit's id is its parent, what it says and what it changes, so that a workspace and
    its fork that make the same commit again make it under the same id. A workspace logs the
    ids it made as its own (`commit` in `.nv/oplog`); the note a push leaves until its answer
    is heard (`.nv/pushing`) names the last commit the push carried.
  - A sync puts the workspace's two commits on the tip one by one, as `arrive_from` does, a
    file that clashes held out of them. Settling it (`nv commit <dir>` with no message, after
    taking one side of each line) completes the commit that changed it last and makes the one
    before it again with its own version of the file and what the settling brought in
    (`earlier_settled`). Only the last is logged.
  - Where the workspace stands is asked of the server as `find_place` asks it: a sync asks
    only where its commit does not stand, through commits its log names, on where it last
    saw the ref; a push asks also while the note is there. The answer, the newest commit of
    the workspace's line the ref has, is refused where the note is there and the answer is a
    commit of the workspace's own that is not on the line of the note's commit ("a commit of
    its own that no push of it carried"). `restore pushed` and `restore before-sync` are
    refused while the note is there.
  - `nv fork` copies the workspace whole, its `.nv` included: what it has not pushed, its
    files, the note, the log, what `before-sync` goes back to, a settling under way.
- Not in it: the server merging a path `merge=union` gives (a push refused only over such paths
  lands merged), nor the client knowing such a commit for its own when its contents differ.
  That is newer than the model and is checked by `tests/remote.rs` and `tests/lying_server.rs`
  only.
- Nor a server that lies, nor more than one ref: the server here answers as `server/` does,
  for its one ref. So the model cannot say what `held_by_the_ref` (b7d911a) takes when the
  answers of `locate` and `log` are false and the commit named is on another ref of the
  repository, which `GET /commits/<id>` hands over all the same. Nor does it have a workspace
  moved elsewhere (a reset, another branch), which is what the walk down its own commits in
  `find_place` is there to see; `keep-place` (below) trusts where the workspace last heard it
  stood even where that walk fails, and is sound only in a model without such moves.

## What must hold

- `NoLostUpdate`: a line the ref changes is changed by someone who saw what it replaces.
- `OnlyCommitted`: nothing reaches the ref that was not committed.
- `CommittedWins`: a committed write wins over what its writer saw it replace. The ref does
  not end up with a line a commit replaced, unless that commit is still with its writer (in
  its files, in what it has not pushed, set aside under an id) or was replaced in turn by
  someone who saw it.
- `NoConflictWithSelf`: a sync never leaves a writer its own two versions of a line to choose
  between.
- `LandsOnce`: a push lands once.
- `WayOn`: a workspace that is there, waits for nothing, has nothing unsettled and no settling
  under way, always has a way on: at least one of `sync`, `push`, `restore pushed` and
  `restore before-sync` gets past its checks (the check on the server's answer for the first
  two, the note for the last two). It is checked with `Remade` only; without it nothing is
  refused.

With forks, a commit is still with its writer where it is in a fork of the writer's workspace
too, and a write the fork was made with is the fork's as much as its parent's: the two settling
the same line, or a fork pushing a write its parent changed back after the fork, is not a lost
update. With `Remade`, `NoLostUpdate` is checked from where each push landed to where it left
the ref, not commit by commit (below).

`WayOn` asks that one of the four gets past its checks, not that taking it leads somewhere
from which the workspace can go on again. That would be a branching-time property (from every
state, some path to a state with nothing left to sync or push: AG EF), which is not an
invariant and cannot be written in LTL; idealis checks invariants and LTL. An LTL form
(`[]<>` nothing pending) would hold only under fairness for every action of every writer, and
would be checked over the whole graph, not at the first bad state. It is left out: where the
four are refused, as in the counterexample below, none of them changes anything, so nothing
anyone else does gives the workspace a way on; that the refusal is for good was seen with nv
(below), not checked by the model.

The invariants were checked against bugs put into the model by hand: a server that does not
check for clashes, a sync that puts uncommitted changes into the commit, and a sync that keeps
its own side of a conflict without markers were each caught. A sync that does not recognise its
own commits on the ref was not: a second check in `arrive_from` (a change both sides have
alike counts once) gives the same files.

## What it found

Each was then reproduced with nv against the server, and is a test that failed first.

1. **Work after a push that landed unheard was merged on the wrong tree.** A workspace's push
   lands and it never hears so (killed, timed out). It changes the same line again, or back,
   and commits. Someone else changes the file elsewhere. At the next sync the workspace
   recognises its landed commit as its own, but merged what it did since on the old common
   point: a line changed back looked unchanged and was silently taken from the ref (the
   workspace's own landed version), and a line changed again was a conflict with itself. It is
   merged now on what its own landed commits left. (`landed-base`;
   `tests/remote.rs`, `work_after_a_push_that_landed_unheard_is_merged_on_what_that_push_left`.)
2. **Going back past a push that may have landed made its commits again.** After a push that
   landed unheard: `restore pushed` set aside, as "what the ref does not have", a commit the
   ref had; `restore before-sync` undid the sync whose result had been pushed; and amending
   made the pushed commit again under another id. In each, the next sync was a conflict between
   two versions of the workspace's own. A push now leaves a note from before it is sent until
   its answer is heard, or a sync finds its commits on the ref; while it is there those three
   are refused. (`unheard-guard`; `tests/lying_server.rs`,
   `after_a_push_that_landed_unheard_nothing_goes_back_past_it`.)
3. Found while reproducing the second, outside the model: **amending a commit that was pushed
   and heard** made the next push a conflict and the sync after it a conflict with oneself. A
   ref only goes forward; the amend is refused, as it is for another writer's commit.
4. **A workspace whose commits a fork pushed had no way on** (mizchi/newvcs#83, found by the
   thirty-first round). `Fork.cfg` without `held-by-ref`, which is nv before b7d911a, breaks
   `WayOn` at depth 19 (20,120 states, 41 s; without `ForkLate`, the same counterexample after
   1,043,308 states and 30 min). As nv commands (`b` a clone, `f.txt` nine lines):

   ```
   nv commit b theirs; nv push b                # b changes line 1
   nv commit a one; nv commit a two             # a changes line 1, then line 9
   NV_DIE_AT=push-unheard nv push a             # refused for line 1; killed before it heard so
   nv sync a                                    # one and two made again; f.txt held out (exit 1)
   nv commit a                                  # f.txt settled: two completed, one made again
   nv fork a c
   nv push a                                    # lands, and a hears so
   nv sync c; nv push c                         # "the server says this workspace stands at …,
                                                #  a commit of its own that no push of it carried"
   nv restore c pushed; nv restore c before-sync  # refused: a push not heard back from
   ```

   The fork has `a`'s note, naming the `two` the lost push carried, and `a`'s log, which names
   the settled `two` and not the `one` the settling made again. So `c`'s commit does not stand,
   through commits its log names, on where it last saw the ref, and its sync asks where it
   stands; the answer is the settled `two`, which `a`'s push carried, a commit of `c`'s own
   that is not on the line of the note's. Refused, by both, and the note keeps the restores
   refused. It is the same with `a` and `c` the other way round (the fork pushes), and for
   good: after another writer's push, or a new commit in `c`, `c` is refused as before. With
   nv at 013e969 every one of the four is refused (exit 2), as the model has it.

   The simple form, which the round found first, needs no settling: a push killed after the
   server took it, a commit, and a fork that pushes both. The workspace's push is refused every
   time, but its sync is not (its commits stand, through its log, on where it last saw the ref),
   so `WayOn` holds there; `tests/remote.rs`,
   `a_commit_a_fork_pushed_after_a_push_not_heard_back_from_is_where_the_workspace_stands`.

   b7d911a takes an answer the server hands over whole (`held_by_the_ref`): a commit some push
   carried, since an id alone does not make the bytes it names. In the model every answer is a
   commit the ref has, so `held-by-ref` refuses nothing. With it, nothing the search of
   `Fork.cfg` reached was broken, `WayOn` included, but the search did not end (below). The
   settled form is a test, which failed at `nv sync c` before b7d911a and
   passes with it: `tests/remote.rs`,
   `a_workspace_whose_commits_made_again_a_fork_pushed_has_a_way_on`.

   `keep-place` was tried in its place: an answer the check refuses is not taken, and the
   command goes on from where the workspace last heard it stood, as it would have had it not
   asked; the arrival then finds the commits the ref took as its own, as for any push not heard
   back from. Its run, at the bounds of `Fork.cfg` without `ForkLate`, was stopped after
   45 min with nothing broken.

One observation, not a bug: a settled push can hold, in a commit other than its last, a line of
the workspace's own over one it settled on. Settling makes the earlier commit again from the
last commit's version, to the earlier one's own and to the settled file; where the settling
kept the workspace's side of the line, the earlier commit has its own version of it, a write
made before the workspace saw the other writer's, which it replaces there. The push's last
commit has the settled file. That is what a rebase that settled each
commit in turn would leave, but checked commit by commit, `NoLostUpdate` calls it a lost
update (depth 17). With `Remade` it is checked from where a push landed to where it left the
ref.

## Checking the model

```
formal/sync/check.sh
```

runs every configuration with the fixes nv has, where nothing may be violated; with
`Fixed = {}`, where the counterexample the configuration was written for has to be found again;
and once with each fix left out on its own, so that each is seen to be needed and not carried by
the other:

| Configuration | What happens | With the fixes | Without them |
| --- | --- | --- | --- |
| `Landed` | two writers on one file; pushes lost and landing late; lines written back | 2,435,451 states, 7.2 min | `NoConflictWithSelf`, depth 19 |
| `Back-amend` | and amending; `b` writes another line | 69,118 states, 11 s | `NoConflictWithSelf`, depth 11 |
| `Back-aside` | and `restore pushed` | 96,877 states, 14 s | `NoConflictWithSelf`, depth 11 |
| `Back-before-sync` | and `restore before-sync` | 2,839,796 states, 7.7 min | `NoConflictWithSelf`, depth 19 |
| `SameKeys` | as `Landed`, every commit saying the same (one author, message and second) | 2,435,451 states, 6.6 min | `NoConflictWithSelf`, depth 19 |
| `Fork` | `Remade`: a push lost and killed, commits made again by a sync and a settling, a fork made after (`ForkLate`) | not finished (below) | `WayOn`, depth 19, 20,120 states, 41 s (without `held-by-ref`) |

With the fixes nothing is violated; the times are on a 4-core VM (`Fork`'s on the same VM
shared with other work, a run of `Back-aside` taking 45 s there). `Fork` with its fixes is
too large for it: without `ForkLate` a run was stopped after an hour and a half, and with it after
two hours, each with nothing broken, as was one in which the fork only syncs and pushes
(`ThreeOneNone`), after an hour. `check.sh` runs it all the same, and says so if it
ends with something broken. Without them `Landed` also
violates `CommittedWins` (the line changed back and lost); the checker names the first
invariant it finds broken.

Each fix left out on its own (`NoConflictWithSelf` every time):

| Configuration | Without `landed-base` | Without `unheard-guard` |
| --- | --- | --- |
| `Landed` | depth 19, 201,218 states | nothing broken: not reachable (below) |
| `Back-amend` | depth 19, 13,975 states | depth 11, 1,422 states |
| `Back-aside` | depth 19, 20,366 states | depth 11, 2,939 states |
| `Back-before-sync` | depth 19, 32,037 states | depth 20, 37,873 states |
| `SameKeys` | depth 19, 201,218 states | nothing broken: not reachable (below) |

`Fork` names the fixes nv had before b7d911a on a line `\* Before:`, and without the fixes
means with only those: without `held-by-ref` (the table above). Its runs without `landed-base`
and without `unheard-guard` were not made, for the time a run of it takes here; `check.sh` makes
them, and fails if they break nothing, since `Fork.cfg` names neither as unexposed.

`unheard-guard` guards only going back (amending, `restore pushed`, `restore before-sync`), and
`Landed` and `SameKeys` have none (`GoingBack = {}`). There it breaks nothing, and each says so on
an `Unexposed:` line, which `check.sh` holds it to. Before the per-fix runs, `Fixed = {}` was the
only check, and it left out both fixes at once: nothing showed that `unheard-guard` was needed in
any configuration on its own, nor `landed-base` in the three that go back.

`SameKeys` reaches exactly as many states as `Landed`: 2,435,451 with the fixes, and 201,218
without `landed-base`. A key decides something only where two commits change the same files to
the same contents (`KeyEq`).

A probe on `Landed` shows that this happens. It found, at depth 10, a commit of `a`'s and one of
`b`'s that both change the line back. Each was its writer's second commit, though, and `Begin`
looks for a second commit only after it has found the first. A first commit carries a write of
its own writer's, so two of them never agree (this is reasoned from the model, not checked).

The equal state counts agree with that: at these bounds the keys decide nothing, and `SameKeys`
checks only that. It does not check what nv does when two commits agree in everything, author,
message and second included. Checking that would take first commits that can agree, for example
two writers making the same write.

A counterexample prints as a story with `trace.py`:

```
IDEALIS_IR=2 idealis tlc -difftrace -config Landed.cfg MC.tla | python3 trace.py
```

These are bounded: two writers, one or two files of two lines, a ref of at most three commits,
two writes and two commits a writer. A bug that needs more than that is not ruled out.

### idealis

The configurations need more than idealis's command line gives: its search bounds are fixed
(100,000 states, 10 million units of work, counted in 32 bits), it lowers to its first IR
unless told otherwise, and it stops at an evaluation nesting of 128. `idealis-local.patch`
(against idealis `bcf018be`) reads the bounds and the IR from the environment, counts work in
64 bits and allows a nesting of 250:

```
git clone https://github.com/mizchi/idealis && cd idealis && git checkout bcf018be
git apply /path/to/newvcs/formal/sync/idealis-local.patch
cargo install --path crates/idealis-cli --bin idealis --locked
```

With the first IR the model does not compile (an expression nests deeper than 40), and with
the second and the nesting left at 128 the check stops with "evaluation nesting exceeds 128".
