---------------------------- MODULE Loss ----------------------------
(* One workspace, its store of states and commits, and a ref others push to: a model of the ways *)
(* a workspace goes back (`nv restore <state>`, `restore pushed`, `restore before-sync`,         *)
(* `git reset --hard`, `git commit --amend`), written to find where going back loses a write or *)
(* undoes someone else's. It follows `src/workspace.rs` as written: `restore_to` decides whether *)
(* a state is somewhere to go by walking first parents through what the workspace logged, and   *)
(* the model walks the same way, over the same log, so that a counterexample is a list of nv     *)
(* commands.                                                                                     *)
(*                                                                                               *)
(* Each fix nv has for a way of losing something is a member of `Design`. `check.sh` runs every *)
(* configuration with all of them, where nothing may break, and once without each, where an     *)
(* invariant has to break: so that each fix is seen to be needed and the invariants to see what *)
(* it is for.                                                                                    *)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
  MineP,      \* the files the workspace writes
  TheirP,     \* the files others write
  MaxEdits,   \* writes the workspace makes
  MaxOther,   \* commits others push
  MaxObjs,    \* states and commits in the store, the ref's included
  Start,      \* how the workspace began: "made" the ref's first commit, "cloned" it, "imported" it from Git
  Kills,      \* whether a restore or a setting aside can be killed half-way
  Design      \* the fixes nv has (see check.sh)

P == MineP \cup TheirP
None == 0
V0 == [c |-> <<"i", 0>>, n |-> <<"i", 0>>]
T0 == [p \in P |-> V0]
SameT(a, b) == \A p \in P : a[p].c = b[p].c

VARIABLES
  obj,       \* the store: each object a state or a commit, its first parent, its files, who made
             \* it, and `up`, itself and its first parents down to the first commit
  hist,      \* the ref: object ids, oldest first
  log,       \* what the workspace logged: <<what, id>> (`.nv/log`)
  head,      \* the state the workspace is at
  base,      \* the commit it stands on
  pushed,    \* the ref's commit as it last saw it
  disk,      \* its files
  wrote,     \* every write: its name and the writes its writer saw it replace
  edits,     \* writes made by the workspace
  others,    \* commits made by others
  standing,  \* `.nv/before-sync`: where it stood before it last caught up, and where that left it
  cut,       \* `.nv/restoring`: a restore cut short, what it went to and from
  kills      \* kills so far

vars == <<obj, hist, log, head, base, pushed, disk, wrote, edits, others, standing, cut, kills>>

Tip == hist[Len(hist)]
Ids(s) == {s[i] : i \in 1..Len(s)}
Rev(s) == [i \in 1..Len(s) |-> s[Len(s) + 1 - i]]
Logged(kinds) == {x[2] : x \in {y \in log : y[1] \in kinds}}
Made == Logged({"commit"})
\* With "sync-not-own", what a sync arrived at (the ref's tip, someone else's) is not the workspace's own.
Own == Logged(IF "sync-not-own" \in Design THEN {"snapshot", "commit", "restore", "set-aside"}
                                           ELSE {"snapshot", "commit", "restore", "set-aside", "sync"})

\* The first index of `s` whose element is (not) in `X`; 0 for none.
FirstIn(s, X) == IF \E k \in 1..Len(s) : s[k] \in X
                 THEN CHOOSE k \in 1..Len(s) : s[k] \in X /\ \A j \in 1..(k - 1) : s[j] \notin X ELSE 0
FirstOut(s, X) == IF \E k \in 1..Len(s) : s[k] \notin X
                  THEN CHOOSE k \in 1..Len(s) : s[k] \notin X /\ \A j \in 1..(k - 1) : s[j] \in X ELSE 0

Over(n) == UNION {x.over : x \in {y \in wrote : y.n = n}}

---------------------------------------------------------------------------
(* `restore_to`: where the workspace stands, and back through the commits it made itself; a     *)
(* state is somewhere to go when its first parents reach one of those, or (with nothing below)  *)
(* when every one of them was recorded here.                                                    *)

StandsOn == LET u == obj[base].up  k == FirstOut(u, Made)
            IN IF k = 0 THEN Ids(u) ELSE {u[j] : j \in 1..k}
\* Every commit below where the workspace stands was made here, down to the first.
AllMade == FirstOut(obj[base].up, Made) = 0

Within(t) ==
  LET s == obj[t].up
  IN \/ "stands-on" \notin Design
     \/ FirstIn(s, StandsOn) > 0
     \/ (\A k \in 1..Len(s) : s[k] \in Own) /\ ("root-made" \notin Design \/ AllMade)

\* The commit the state stood on, of those the walk went past: the first one published or committed.
StandOn(t) ==
  LET s == obj[t].up  i == FirstIn(s, StandsOn)
  IN IF i <= 1 \/ "stand-on" \notin Design THEN None
     ELSE LET pu == obj[pushed].up  j == FirstIn(pu, StandsOn)
              pub == IF j = 0 THEN Ids(pu) ELSE {pu[m] : m \in 1..(j - 1)}
              k == FirstIn(SubSeq(s, 1, i - 1), pub \cup Made)
          IN IF k = 0 THEN None ELSE s[k]

\* `pending`: the commits from where the workspace stands down to the ref as it last saw it,
\* newest first. A workspace whose first parents do not reach that is astray.
Astray == FirstIn(obj[base].up, {pushed}) = 0
Pend == SubSeq(obj[base].up, 1, FirstIn(obj[base].up, {pushed}) - 1)

---------------------------------------------------------------------------
(* Recording what is on disk: a state on the head, when the files differ from it.               *)

Rec(o, h, d) == IF SameT(o[h].tree, d) THEN o
                ELSE Append(o, [kind |-> "state", parent |-> h, tree |-> d, by |-> "w", up |-> <<Len(o) + 1>> \o o[h].up])
RecHead(o, h, d) == IF SameT(o[h].tree, d) THEN h ELSE Len(o) + 1
RecLog(o, h, d, lg) == IF SameT(o[h].tree, d) THEN lg ELSE lg \cup {<<"snapshot", Len(o) + 1>>}

NewCommit(o, parent, tree, by) == [kind |-> "commit", parent |-> parent, tree |-> tree, by |-> by, up |-> <<Len(o) + 1>> \o o[parent].up]

Init ==
  /\ obj = <<[kind |-> "commit", parent |-> None, tree |-> T0, by |-> IF Start = "made" THEN "w" ELSE "i", up |-> <<1>>]>>
  /\ hist = <<1>>
  /\ log = CASE Start = "made" -> {<<"commit", 1>>} [] Start = "cloned" -> {<<"sync", 1>>} [] OTHER -> {}
  /\ head = 1 /\ base = 1 /\ pushed = 1
  /\ disk = T0
  /\ wrote = {}
  /\ edits = 0 /\ others = 0
  /\ standing = NoStanding
  /\ cut = NoCut
  /\ kills = 0

Room(k) == Len(obj) + k <= MaxObjs
NoStanding == [on |-> FALSE, head |-> 0, base |-> 0, pushed |-> 0, left |-> 0]
NoCut == [on |-> FALSE, t |-> 0, at |-> 0, from |-> 0, aside |-> FALSE]
\* Nothing is recorded or moved while a restore is cut short (with "restore-note" it can be).
Free == ~cut.on

\* The workspace writes a file.
Edit(p) ==
  /\ p \in MineP
  /\ edits < MaxEdits
  /\ LET n == <<"w", edits + 1>>
     IN /\ disk' = [disk EXCEPT ![p] = [c |-> n, n |-> n]]
        /\ wrote' = wrote \cup {[n |-> n, over |-> {disk[p].n} \cup Over(disk[p].n)]}
  /\ edits' = edits + 1
  /\ UNCHANGED <<obj, hist, log, head, base, pushed, others, standing, cut, kills>>

\* Someone else commits a file on the ref's tip and pushes it.
Other(p) ==
  /\ p \in TheirP
  /\ others < MaxOther
  /\ Room(1)
  /\ LET n == <<"o", others + 1>>
         old == obj[Tip].tree[p]
         t == [obj[Tip].tree EXCEPT ![p] = [c |-> n, n |-> n]]
     IN /\ wrote' = wrote \cup {[n |-> n, over |-> {old.n} \cup Over(old.n)]}
        /\ obj' = Append(obj, NewCommit(obj, Tip, t, "o"))
        /\ hist' = Append(hist, Len(obj) + 1)
  /\ others' = others + 1
  /\ UNCHANGED <<log, head, base, pushed, disk, edits, standing, cut, kills>>

\* `nv snapshot`.
Snapshot ==
  /\ Free
  /\ ~SameT(obj[head].tree, disk)
  /\ Room(1)
  /\ obj' = Rec(obj, head, disk) /\ head' = RecHead(obj, head, disk) /\ log' = RecLog(obj, head, disk, log)
  /\ UNCHANGED <<hist, base, pushed, disk, wrote, edits, others, standing, cut, kills>>

\* `nv commit`: what is on disk, on the commit the workspace stands on.
Commit ==
  /\ Free
  /\ ~SameT(obj[base].tree, disk)
  /\ Room(1)
  /\ obj' = Append(obj, NewCommit(obj, base, disk, "w"))
  /\ log' = log \cup {<<"commit", Len(obj) + 1>>}
  /\ head' = Len(obj) + 1 /\ base' = Len(obj) + 1
  /\ UNCHANGED <<hist, pushed, disk, wrote, edits, others, standing, cut, kills>>

\* `nv git commit --amend`: the last commit made here and not pushed, made again with the files.
Amend ==
  /\ Free
  /\ base \in Made
  /\ base \notin Ids(hist)
  /\ base # pushed
  /\ ~SameT(obj[base].tree, disk)
  /\ Room(1)
  /\ obj' = Append(obj, NewCommit(obj, obj[base].parent, disk, "w"))
  /\ log' = log \cup {<<"commit", Len(obj) + 1>>}
  /\ head' = Len(obj) + 1 /\ base' = Len(obj) + 1
  /\ UNCHANGED <<hist, pushed, disk, wrote, edits, others, standing, cut, kills>>

\* `nv git reset --hard HEAD~k`: what is on disk recorded, then a commit below.
Reset(t) ==
  /\ Free
  /\ t \in Ids(obj[base].up) \ {base}
  /\ Room(1)
  /\ obj' = Rec(obj, head, disk) /\ log' = RecLog(obj, head, disk, log)
  /\ disk' = obj[t].tree
  /\ head' = t /\ base' = t
  /\ UNCHANGED <<hist, pushed, wrote, edits, others, standing, cut, kills>>

\* Files a commit or a change of the workspace's and the ref's both changed since it last saw it:
\* a clash. The model leaves those to `formal/sync`: a push is refused, a sync not taken.
RefChanged == {p \in P : obj[Tip].tree[p].c # obj[pushed].tree[p].c}
Committed == {p \in P : obj[base].tree[p].c # obj[pushed].tree[p].c}
Uncommitted == {p \in P : disk[p].c # obj[base].tree[p].c}

\* `nv push`, and the arrival that follows its answer.
Push ==
  /\ Free
  /\ base # pushed
  /\ ~Astray
  /\ Committed \cap RefChanged = {}
  /\ LET pend == Rev(Pend)
         n == Len(pend)
     IN IF pushed = Tip
        THEN \* On the tip: the commits land as they are.
             /\ hist' = hist \o pend
             /\ pushed' = base
             /\ log' = log \cup {<<"sync", head>>}
             /\ UNCHANGED <<obj, head, base, disk>>
        ELSE \* Rebased by the server onto the tip; the workspace arrives there.
             /\ Room(n + 1)
             /\ LET tt == obj[Tip].tree
                    tree(k) == [p \in P |-> IF obj[pend[k]].tree[p].c # obj[pushed].tree[p].c THEN obj[pend[k]].tree[p] ELSE tt[p]]
                    o1 == obj \o [k \in 1..n |-> [kind |-> "commit", parent |-> IF k = 1 THEN Tip ELSE Len(obj) + k - 1,
                                                  tree |-> tree(k), by |-> "w",
                                                  up |-> [j \in 1..k |-> Len(obj) + k + 1 - j] \o obj[Tip].up]]
                    nb == Len(obj) + n
                    d == [p \in P |-> IF p \in Uncommitted THEN disk[p] ELSE o1[nb].tree[p]]
                IN /\ obj' = Rec(o1, nb, d)
                   /\ head' = RecHead(o1, nb, d)
                   /\ log' = {<<"sync", RecHead(o1, nb, d)>>} \cup log
                   /\ hist' = hist \o [k \in 1..n |-> Len(obj) + k]
                   /\ pushed' = nb /\ base' = nb
                   /\ disk' = d
  /\ standing' = NoStanding
  /\ UNCHANGED <<wrote, edits, others, cut, kills>>

\* `nv sync`: what is on disk recorded, the commits not pushed made again on the tip, what was
\* not committed on top.
Sync ==
  /\ Free
  /\ Tip # pushed
  /\ ~Astray
  /\ (Committed \cup Uncommitted) \cap RefChanged = {}
  /\ LET o0 == Rec(obj, head, disk)
         h0 == RecHead(obj, head, disk)
         l0 == RecLog(obj, head, disk, log)
         pend == Rev(Pend)
         n == Len(pend)
         tt == obj[Tip].tree
         tree(k) == [p \in P |-> IF obj[pend[k]].tree[p].c # obj[pushed].tree[p].c THEN obj[pend[k]].tree[p] ELSE tt[p]]
         o1 == o0 \o [k \in 1..n |-> [kind |-> "commit", parent |-> IF k = 1 THEN Tip ELSE Len(o0) + k - 1,
                                      tree |-> tree(k), by |-> "w",
                                      up |-> [j \in 1..k |-> Len(o0) + k + 1 - j] \o obj[Tip].up]]
         nb == IF n = 0 THEN Tip ELSE Len(o0) + n
         d == [p \in P |-> IF p \in Uncommitted THEN disk[p] ELSE o1[nb].tree[p]]
     IN /\ Len(o0) + n + 1 <= MaxObjs
        /\ obj' = Rec(o1, nb, d)
        /\ head' = RecHead(o1, nb, d)
        /\ log' = l0 \cup {<<"commit", Len(o0) + k>> : k \in 1..n} \cup {<<"sync", RecHead(o1, nb, d)>>}
        /\ standing' = [on |-> TRUE, head |-> h0, base |-> base, pushed |-> pushed, left |-> nb]
        /\ base' = nb /\ pushed' = Tip
        /\ disk' = d
  /\ UNCHANGED <<hist, wrote, edits, others, cut, kills>>

\* A kill while a restore writes its files: any of them written. With "restore-note" a note was
\* left before the first, and nothing is recorded or moved until the restore is finished from
\* it; without, the workspace still said it was at the state it went from, and the next snapshot
\* took the files written as a change of that state's.
Mixed(t) == {[p \in P |-> IF p \in written THEN obj[t].tree[p] ELSE disk[p]] : written \in SUBSET P}

\* `nv restore <dir> pushed`: what is on disk recorded, then the ref as last seen. Killed after the
\* files are written: with "aside-one-write" the workspace is at the ref's commit and stands on
\* it in one write; without, it was left at the ref's commit standing on its own still.
SetAside ==
  /\ Free
  /\ ~(base = pushed /\ SameT(disk, obj[pushed].tree))
  /\ Room(1)
  /\ LET o0 == Rec(obj, head, disk)
         h0 == RecHead(obj, head, disk)
         l0 == RecLog(obj, head, disk, log)
     IN /\ obj' = o0
        /\ \/ /\ disk' = obj[pushed].tree
              /\ head' = pushed /\ base' = pushed
              /\ log' = l0 \cup {<<"restore", pushed>>} \cup (IF h0 # pushed THEN {<<"set-aside", h0>>} ELSE {})
              /\ UNCHANGED <<cut, kills>>
           \/ /\ Kills /\ kills = 0
              /\ kills' = 1
              /\ disk' = obj[pushed].tree
              /\ head' = pushed
              /\ base' = IF "aside-one-write" \in Design THEN pushed ELSE base
              /\ log' = l0 \cup {<<"restore", pushed>>}
              /\ UNCHANGED cut
           \/ /\ Kills /\ kills = 0
              /\ kills' = 1
              /\ disk' \in Mixed(pushed)
              /\ IF "restore-note" \in Design
                 THEN cut' = [on |-> TRUE, t |-> pushed, at |-> pushed, from |-> h0, aside |-> TRUE] /\ head' = head
                 ELSE cut' = cut /\ head' = h0
              /\ log' = l0 /\ UNCHANGED base
  /\ UNCHANGED <<hist, pushed, wrote, edits, others, standing>>

\* `nv restore <dir> before-sync`: refused once the workspace committed or moved since.
BeforeSync ==
  /\ Free
  /\ standing.on
  /\ base = standing.left
  /\ Room(1)
  /\ obj' = Rec(obj, head, disk)
  /\ log' = RecLog(obj, head, disk, log) \cup {<<"restore", standing.head>>}
  /\ disk' = obj[standing.head].tree
  /\ head' = standing.head /\ base' = standing.base /\ pushed' = standing.pushed
  /\ UNCHANGED <<hist, wrote, edits, others, standing, cut, kills>>

\* What `state_named` names: an id the workspace logged (a mark is one), `base`, `pushed`, and
\* (`~N` past the oldest) the commit it began at.
Restorable == Logged({"snapshot", "commit", "restore", "set-aside", "sync"}) \cup {base, pushed, 1}

\* `nv restore <dir> <state>`, for a state it names. With "snapshot-first", what is on disk is
\* recorded before a file is written.
Restore(t) ==
  /\ Free
  /\ t \in Restorable
  /\ t # head
  /\ Within(t)
  /\ Room(1)
  /\ LET first == "snapshot-first" \in Design
         o0 == IF first THEN Rec(obj, head, disk) ELSE obj
         h0 == IF first THEN RecHead(obj, head, disk) ELSE head
         l0 == IF first THEN RecLog(obj, head, disk, log) ELSE log
         at == IF StandOn(t) # None THEN StandOn(t) ELSE base
     IN /\ obj' = o0
        /\ \/ /\ disk' = obj[t].tree
              /\ log' = l0 \cup {<<"restore", t>>}
              /\ head' = t /\ base' = at
              /\ UNCHANGED <<cut, kills>>
           \/ /\ Kills /\ kills = 0
              /\ kills' = 1
              /\ disk' \in Mixed(t)
              /\ IF "restore-note" \in Design
                 THEN cut' = [on |-> TRUE, t |-> t, at |-> at, from |-> h0, aside |-> FALSE] /\ head' = head
                 ELSE cut' = cut /\ head' = h0
              /\ log' = l0 /\ UNCHANGED base
  /\ UNCHANGED <<hist, pushed, wrote, edits, others, standing>>

\* The restore cut short run again (`nv restore <dir> <state>`, or `pushed`). As `restore_noted`
\* does, it looks only at the paths where what it went from and what it goes to differ: a file
\* there that is neither was written after the kill, and is recorded first, on what it went from;
\* then those paths are written, and the workspace is at the state. A file edited after the kill
\* at a path the two agree on is left on disk, as a change not recorded yet. A new object only
\* where there is an edit to record: with none, the restore finishes in a full store.
Finish ==
  /\ cut.on
  /\ LET from == obj[cut.from].tree
         goal == obj[cut.t].tree
         differ == {p \in P : from[p].c # goal[p].c}
         edited == {p \in differ : disk[p].c # from[p].c /\ disk[p].c # goal[p].c}
         kept == [p \in P |-> IF p \in edited THEN disk[p] ELSE from[p]]
         o0 == IF edited = {} THEN obj ELSE Append(obj, [kind |-> "state", parent |-> cut.from, tree |-> kept, by |-> "w",
                                                          up |-> <<Len(obj) + 1>> \o obj[cut.from].up])
         l0 == IF edited = {} THEN log ELSE log \cup {<<"snapshot", Len(obj) + 1>>}
         was == IF edited = {} THEN cut.from ELSE Len(obj) + 1
     IN /\ edited # {} => Room(1)
        /\ obj' = o0
        /\ disk' = [p \in P |-> IF p \in differ THEN goal[p] ELSE disk[p]]
        /\ head' = cut.t /\ base' = cut.at
        /\ log' = l0 \cup {<<"restore", cut.t>>} \cup (IF cut.aside /\ was # cut.t THEN {<<"set-aside", was>>} ELSE {})
        /\ cut' = NoCut
  /\ UNCHANGED <<hist, pushed, wrote, edits, others, standing, kills>>

Next ==
  \/ \E p \in P : Edit(p) \/ Other(p)
  \/ Snapshot \/ Commit \/ Amend \/ Push \/ Sync \/ SetAside \/ BeforeSync \/ Finish
  \/ \E t \in 1..Len(obj) : Reset(t) \/ Restore(t)

Spec == Init /\ [][Next]_vars

---------------------------------------------------------------------------
(* What must hold.                                                         *)

\* A file the ref changes is changed by someone who saw what it replaces, or by the workspace
\* going back on its own write.
NoLostUpdate ==
  \A i \in 2..Len(hist) : \A p \in P :
    LET old == obj[hist[i - 1]].tree[p]
        new == obj[hist[i]].tree[p]
    IN old.c # new.c => old.n \in Over(new.n) \/ (old.n[1] = "w" /\ obj[hist[i]].by = "w")

\* The commit of the ref's that the workspace stands on: the first of its first parents the ref has.
RefBelow == LET u == obj[base].up IN u[FirstIn(u, Ids(hist))]

\* The workspace's files never undo what someone else did in the commit of the ref's it stands on:
\* they hold that write, or one whose writer saw it. (Relative to where it stands, not to the
\* ref's tip: a reset to an older commit is the workspace's to make, and what it then pushes is
\* `NoLostUpdate`'s. Nor to its own commits: one that took someone else's change as its own, by
\* a restore of a commit it had not caught up with, is its own to go back on.)
NoUndoOfOthers ==
  Free => \A p \in P :
    LET u == obj[RefBelow].tree[p]
    IN u.n[1] = "o" => disk[p].n = u.n \/ u.n \in Over(disk[p].n)

\* Every write is on disk, in the store, or was replaced by a writer who saw it.
NoWriteLost ==
  \A x \in wrote :
    \/ \E p \in P : disk[p].n = x.n
    \/ \E i \in 1..Len(obj) : \E p \in P : obj[i].tree[p].n = x.n
    \/ \E y \in wrote : x.n \in y.over

\* A probe, not a property nv claims: the commits the workspace stands on reach the ref as it
\* last saw it. Where they do not, `pending` walks to the first commit.
StandsOnRef == ~Astray

\* A probe: what `pending` would push is the workspace's own, not commits of others' already on
\* the ref below where it stands.
PendingOwn == ~Astray => \A k \in 1..Len(Pend) : obj[Pend[k]].by = "w"
=============================================================================
