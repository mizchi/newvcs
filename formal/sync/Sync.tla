---------------------------- MODULE Sync ----------------------------
(***************************************************************************)
(* Writers pushing to and syncing with one ref, as nv does it.             *)
(*                                                                         *)
(* The server is `server/src/repo.ts` `push`: one push at a time; a push   *)
(* sent before gets the answer it got; a push on the tip lands as it is;   *)
(* one on an older commit is checked, path by path, against everything     *)
(* the ref took since that commit, and lands rebased or is refused.        *)
(*                                                                         *)
(* A workspace is `src/remote.rs` `push`, `sync` and `arrive_from`, and    *)
(* `src/workspace.rs` for going back: what it published and has not pushed *)
(* (`chain`) and its files (`disk`), on the position of the ref it last    *)
(* saw (`seen`). A sync recognises its own commits that the ref took       *)
(* without it hearing so by what they say and what they change, not by    *)
(* id, as `arrive_from` does.                                              *)
(*                                                                         *)
(* A file is two lines, merged line by line, as Git's three-way merge does *)
(* for lines far apart. A line is a content and a write: nv compares       *)
(* contents (a file is its bytes), the invariants follow writes. Every     *)
(* write remembers the writes its writer saw it replace (`wrote`). A line  *)
(* can be changed back to what it was: the same content, a new write.     *)
(*                                                                         *)
(* With `Remade` (mizchi/newvcs#83), commits have ids as nv makes them     *)
(* (their parent, what they say, what they change), a workspace logs the   *)
(* ids it made as its own (`.nv/oplog`), the note of a push not heard back *)
(* from names the last commit it carried, a sync puts the workspace's      *)
(* commits on the tip one by one where it can, settling completes the      *)
(* commit a sync held a file out of (`commit_state`), and where the        *)
(* workspace stands on the ref is asked of the server and checked as       *)
(* `find_place` checks it. A workspace can be forked (`nv fork`).          *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
  W,          \* the workspaces
  P,          \* the files
  MayWrite,   \* the lines each workspace may write: {<<w, p, l>>}
  MaxEdits,   \* [W -> lines a workspace writes, at most]
  MaxCommits, \* [W -> commits a workspace makes (amends included), at most]
  MaxChain,   \* commits published and not pushed, at most (2 at most: see Begin)
  MaxHist,    \* commits the ref takes, at most
  SameKeys,   \* TRUE: every commit says the same (one author, one message, one second)
  GoingBack,  \* which of these may happen too: {"amend", "aside" (`restore pushed`), "before-sync"}
  Fixed,      \* fixes of bugs this model found: {"landed-base", "unheard-guard"} (as nv has them),
              \* {"amend-own", "push-forgets"} (others that were tried), and for #83 {"held-by-ref"}
              \* (as nv has it since b7d911a) and {"keep-place"} (another that was tried)
  Known,      \* bugs found and not fixed in the model, whose counterexamples are let pass: {"aside"}
  Remade,     \* TRUE: ids, the log of a workspace's own commits, the note's commit, `find_place`
  ForkOf,     \* [forks -> the workspace each is forked from]; a fork is there once it is made
  ChangesBack \* TRUE: a writer may change a line back to what the ref had (FALSE keeps a search small)

L == {1, 2}
None == <<"none">>
V0 == [c |-> <<"i", 0>>, n |-> <<"i", 0>>]
Mark(o, t) == [c |-> <<"M", o.c, t.c>>, n |-> <<"M", o.n, t.n>>]
IsMark(v) == v.c[1] = "M"
Plain(v) == IF IsMark(v) THEN {[c |-> v.c[2], n |-> v.n[2]], [c |-> v.c[3], n |-> v.n[3]]} ELSE {v}

\* Files are compared by what they hold, as nv compares them by the id of their bytes.
Same(f, g) == \A l \in L : f[l].c = g[l].c
SameCh(a, b) == DOMAIN a = DOMAIN b /\ \A p \in DOMAIN a : Same(a[p], b[p])

Forks == DOMAIN ForkOf

VARIABLES
  hist,      \* the ref: <<[key, ch, tree, id]>>; hist[1] is the commit everyone started on
  landed,    \* the server's `landed` table: {<<sent, position>>}
  seen,      \* [W -> position of the ref the workspace last saw]
  chain,     \* [W -> <<[key, ch, tree, replaced, id, from]>>]: published here, not on the ref as far as it knows
  disk,      \* [W -> [P -> [L -> value]]]: its files
  unsettled, \* [W -> files a sync left with both versions in]
  edits,     \* [W -> lines written so far]
  commits,   \* [W -> commits made so far]
  waiting,   \* [W -> the push it waits to hear about (what it sent, or for the push of a note sent
             \*  again, <<"again", what that push sent, where the workspace found it stands>>), or None]
  net,       \* pushes sent and not yet taken by the server
  replies,   \* the server's answers, to workspaces that still wait for them
  wrote,     \* {[n, over]}: each write, and the writes its writer saw it replace
  committed, \* {<<writer, p, l, value>>}: what was in a commit when it was made
  kept,      \* [W -> values recorded and set aside by going back, under an id nv names]
  standing,  \* [W -> what `before-sync` goes back to, [was, left, note], or None]
  unheard,   \* [W -> how many commits a push not heard back from carried; 0 for none]
  ar,        \* [W -> an arrival under way, or None]
  alive,     \* [W -> whether the workspace is there: a fork is once it is made]
  own,       \* [W -> ids of the commits its log names as its own (`commit` in `.nv/oplog`)]
  noted,     \* [W -> the last commit the note of a push not heard back from names, or None]
  incomplete, \* [W -> the commit a sync held files out of, [at, paths, tip], or None]
  shared,    \* the writes made before a fork: the fork's and its parent's alike
  request,   \* [W -> what the push the note is of sent, <<chain, base>> (the note's count, last commit
             \*  and position), or None]
  cut        \* [W -> the tip a sync's arrival was going to when a kill cut it short (`.nv/arriving`),
             \*  which the next sync or push finishes; 0 for none]

vars == <<hist, landed, seen, chain, disk, unsettled, edits, commits, waiting, net, replies, wrote, committed, kept, standing, unheard, ar,
          alive, own, noted, incomplete, shared, request, cut>>

Start == [p \in P |-> [l \in L |-> V0]]
NoCh == [p \in {} |-> Start[p]]
Nothing == [p \in P |-> None]

Apply(t, ch) == [p \in P |-> IF p \in DOMAIN ch THEN ch[p] ELSE t[p]]
Diff(a, b) == [p \in {q \in P : ~Same(a[q], b[q])} |-> b[p]]
Pairs(f) == {<<p, f[p]>> : p \in DOMAIN f}
Vals(t) == {t[p][l] : p \in DOMAIN t, l \in L}
Marked(f) == \E l \in L : IsMark(f[l])

\* Git's three-way merge, line by line, of contents: a line both changed differently holds both.
Merge3(was, o, t) ==
  [l \in L |-> IF o[l].c = t[l].c THEN o[l]
               ELSE IF o[l].c = was[l].c THEN t[l]
               ELSE IF t[l].c = was[l].c THEN o[l]
               ELSE Mark(o[l], t[l])]

\* A commit's id, as nv makes it: of its parent, what it says (`key`) and what it changes, by contents.
Id0 == <<"init">>
Cont(ch) == [p \in DOMAIN ch |-> [l \in L |-> ch[p][l].c]]
MkId(parent, key, ch) == IF Remade THEN <<parent, key, Cont(ch)>> ELSE None
\* Its parent, and the line of first parents down from it (a ref holds at most MaxHist commits,
\* and a workspace at most MaxChain above it).
Par(x) == IF Len(x) = 3 THEN x[1] ELSE x
Line(x) == LET p1 == Par(x) p2 == Par(p1) p3 == Par(p2) p4 == Par(p3) p5 == Par(p4) p6 == Par(p5) p7 == Par(p6)
           IN {x, p1, p2, p3, p4, p5, p6, p7}

Tip == Len(hist)
BaseRoot(w) == IF chain[w] = <<>> THEN hist[seen[w]].tree ELSE chain[w][Len(chain[w])].tree
BaseId(w) == IF chain[w] = <<>> THEN hist[seen[w]].id ELSE chain[w][Len(chain[w])].id
KeyEq(a, b) == a.key = b.key /\ SameCh(a.ch, b.ch)

\* Whether a commit of the ref is `c`, as `arrive_from` tells: what it says and what it changes. With
\* "amend-own", also a commit `c` was made in place of (an amend), which is this workspace's too.
Is(r, c) == KeyEq(r, c) \/ ("amend-own" \in Fixed /\ \E x \in c.replaced : KeyEq(r, x))

\* The tree the commit of the ref that is `c` left, as this workspace made it.
LeftBy(r, c) == IF KeyEq(r, c) THEN c.tree ELSE (CHOOSE x \in c.replaced : KeyEq(r, x)).tree

\* The first commit of `refs` from position `from` on that is `c`; 0 for none.
FirstFrom(refs, c, from) ==
  IF \E j \in from..Len(refs) : Is(refs[j], c)
  THEN CHOOSE j \in from..Len(refs) : Is(refs[j], c) /\ \A i \in from..(j - 1) : ~Is(refs[i], c)
  ELSE 0

TypeOK ==
  /\ seen \in [W -> 1..Len(hist)]
  /\ \A w \in W : Len(chain[w]) <= MaxChain

---------------------------------------------------------------------------
(* Where a workspace stands on the ref, as `find_place` finds it (with     *)
(* `Remade`). A sync asks the server only where the workspace's commit     *)
(* does not stand, through commits its log names, on where it last saw the *)
(* ref; a push asks whenever a push of its was not heard back from. The    *)
(* server answers with the newest commit of the workspace's line that the  *)
(* ref has. While a push is not heard back from, an answer that is a       *)
(* commit of the workspace's own (logged as a commit) and not on the line  *)
(* of the last commit that push carried is refused: "a commit of its own   *)
(* that no push of it carried".                                            *)

\* Down from the workspace's commit through commits its log names, to where it last saw the ref.
WalkStands(w) == \A k \in 1..Len(chain[w]) : chain[w][k].id \in own[w]
OnRef(x) == \E i \in 1..Tip : hist[i].id = x
\* The newest of its commits the ref has; 0 for none.
LocK(w) ==
  IF \E k \in 1..Len(chain[w]) : OnRef(chain[w][k].id)
  THEN CHOOSE k \in 1..Len(chain[w]) : OnRef(chain[w][k].id) /\ \A j \in (k + 1)..Len(chain[w]) : ~OnRef(chain[w][j].id)
  ELSE 0
Located(w) == IF LocK(w) = 0 THEN seen[w] ELSE CHOOSE i \in 1..Tip : hist[i].id = chain[w][LocK(w)].id
\* With "held-by-ref" (b7d911a, `held_by_the_ref`), an answer the server hands over whole is taken:
\* every answer here is a commit the ref has, so nothing is refused.
CheckOK(w) ==
  LET at == hist[Located(w)].id
  IN noted[w] = None \/ at \notin own[w] \/ at \in Line(noted[w]) \/ "held-by-ref" \in Fixed
\* Where the workspace goes on from: the place the server named, where it asked and took the
\* answer; where it was, where it did not ask, or (with "keep-place") where the answer was refused.
Place(w, asks) ==
  IF asks /\ CheckOK(w)
  THEN [seen |-> Located(w), chain |-> SubSeq(chain[w], LocK(w) + 1, Len(chain[w]))]
  ELSE [seen |-> seen[w], chain |-> chain[w]]
\* Whether the command goes on after asking: refused where the check refuses, but with "keep-place".
Asked(w, asks) == ~asks \/ CheckOK(w) \/ "keep-place" \in Fixed
\* A push not heard back from whose last commit is on the line of where the workspace stands: landed.
HeardAt(w, at) == noted[w] # None /\ noted[w] \in Line(hist[at].id)

---------------------------------------------------------------------------
(* What `arrive_from` makes of a workspace arriving at position `tip`.     *)
(* In four steps, each from what the one before stored in `ar`, so that    *)
(* nothing is worked out twice. Nothing else happens meanwhile (`Calm`):   *)
(* an arrival reads its own workspace and a part of the ref that does not  *)
(* change, so no other order could make it come out differently.          *)

Calm == \A w \in W : ar[w] = None

\* Its own commits the ref has, in order (`own_landed`, `own_on_ref`), and the trees it stands on.
\* `common` is where it last saw the ref, `mine` what it published since. `how` is what began it: a
\* "sync", a "push" heard to have landed, or the "resume" of a sync's arrival a kill cut short.
Begin(w, tip, common, mine, how) ==
  LET refs == SubSeq(hist, common + 1, tip)
      i1 == IF Len(mine) >= 1 THEN FirstFrom(refs, mine[1], 1) ELSE 0
      i2 == IF i1 > 0 /\ Len(mine) >= 2 THEN FirstFrom(refs, mine[2], i1 + 1) ELSE 0
      count == IF i1 = 0 THEN 0 ELSE IF i2 = 0 THEN 1 ELSE 2
      ct == hist[common].tree
  IN ar' = [ar EXCEPT ![w] = [stage |-> 2, how |-> how, tip |-> tip, count |-> count,
                              own |-> UNION {Pairs(refs[IF k = 1 THEN i1 ELSE i2].ch) : k \in 1..count},
                              ct |-> ct, tt |-> hist[tip].tree, base |-> IF mine = <<>> THEN ct ELSE mine[Len(mine)].tree,
                              pf |-> IF count = 0 THEN ct ELSE LeftBy(refs[IF count = 1 THEN i1 ELSE i2], mine[count]),
                              key |-> IF mine = <<>> THEN None ELSE mine[Len(mine)].key,
                              mine |-> mine, tipId |-> hist[tip].id,
                              ownId |-> IF count = 0 THEN None ELSE mine[count].id,
                              \* What `before-sync` would go back to: the workspace as it is now.
                              was |-> [seen |-> common, chain |-> mine, disk |-> disk[w], inc |-> incomplete[w]],
                              th |-> Nothing, pub |-> Nothing, uns |-> {}, pub2 |-> Nothing, moved |-> Nothing]]

\* Theirs and what was published here, without what both have alike.
Sides(w) ==
  LET a == ar[w]
      th1(p) == IF Same(a.ct[p], a.tt[p]) THEN None
                ELSE IF a.count > 0 /\ \E x \in a.own : x[1] = p /\ Same(x[2], a.tt[p]) THEN None
                ELSE a.tt[p]
      pb0(p) == IF Same(a.pf[p], a.base[p]) THEN None ELSE a.base[p]
      alike(p) == pb0(p) # None /\ th1(p) # None /\ Same(pb0(p), th1(p))
  IN ar' = [ar EXCEPT ![w] = [a EXCEPT !.stage = 3,
                                       !.th = [p \in P |-> IF alike(p) THEN None ELSE th1(p)],
                                       !.pub = [p \in P |-> IF alike(p) THEN None ELSE pb0(p)]]]

\* What a commit published here is merged on: nv takes what the old common point had
\* (`was = at(from, path)`), even where its own commits landed since and changed the file.
MergeBase(a, p) == IF "landed-base" \in Fixed THEN a.pf[p] ELSE a.ct[p]

\* Commit against commit.
Commits(w) ==
  LET a == ar[w]
      mg == [p \in P |-> IF a.pub[p] # None /\ a.th[p] # None THEN Merge3(MergeBase(a, p), a.pub[p], a.th[p]) ELSE None]
      uns == {p \in P : mg[p] # None /\ Marked(mg[p])}
      mine(p) == IF mg[p] # None THEN mg[p] ELSE a.pub[p]
  IN ar' = [ar EXCEPT ![w] = [a EXCEPT !.stage = 4,
                                       !.uns = uns,
                                       !.pub2 = [p \in P |-> IF a.pub[p] = None \/ p \in uns THEN None
                                                              ELSE IF a.th[p] # None /\ Same(a.th[p], mine(p)) THEN None
                                                              ELSE mine(p)],
                                       !.moved = [p \in P |-> IF mg[p] # None /\ ~Marked(mg[p]) THEN mg[p] ELSE a.th[p]]]]

\* With `Remade`: the two commits published here put on the tip one by one, as `arrive_from` does
\* where it can. Each file each changed is merged with what is there; a file left with both versions
\* is left out of every commit, and its settling goes into the last that changed it (`owner`). A
\* commit whose change the tip has already is not made again. Where a merge does not come out clean,
\* or the commits do not come to the same files as the one commit would, they are that one commit.
Replay(a, ch) ==
  LET c1 == a.mine[1]
      c2 == a.mine[2]
      new(c, pt, r, p) == Merge3(pt[p], c.ch[p], r[p])
      fails(c, pt, r) == \E p \in DOMAIN c.ch \ a.uns : Marked(new(c, pt, r, p))
      changes(c, pt, r) == [p \in {q \in DOMAIN c.ch \ a.uns : ~Same(new(c, pt, r, q), r[q])} |-> new(c, pt, r, p)]
      leftOut(c) == DOMAIN c.ch \cap a.uns # {}
      n1 == changes(c1, a.ct, a.tt)
      d1 == DOMAIN n1 = {} /\ ~leftOut(c1)
      r1 == Apply(a.tt, n1)
      n2 == changes(c2, c1.tree, r1)
      d2 == DOMAIN n2 = {} /\ ~leftOut(c2)
      r2 == Apply(r1, n2)
      owner0 == IF leftOut(c2) THEN 2 ELSE IF leftOut(c1) THEN 1 ELSE 0
      one == Apply(a.tt, ch)
      id1 == MkId(a.tipId, c1.key, n1)
      e1 == [key |-> c1.key, ch |-> n1, tree |-> r1, replaced |-> {}, id |-> id1, from |-> [ch |-> c1.ch, tree |-> c1.tree]]
      e2 == [key |-> c2.key, ch |-> n2, tree |-> r2, replaced |-> {},
             id |-> MkId(IF d1 THEN a.tipId ELSE id1, c2.key, n2), from |-> [ch |-> c2.ch, tree |-> c2.tree]]
      made == (IF d1 THEN <<>> ELSE <<e1>>) \o (IF d2 THEN <<>> ELSE <<e2>>)
  IN [ok |-> ~fails(c1, a.ct, a.tt) /\ ~fails(c2, c1.tree, r1) /\ made # <<>>
             /\ (a.uns = {} \/ owner0 > 0) /\ \A p \in P : Same(r2[p], one[p]),
      chain |-> made,
      owner |-> IF owner0 = 2 THEN Len(made) ELSE 1]

\* Then the files onto that, and the workspace on the tip.
Files(w) ==
  LET a == ar[w]
      d == disk[w]
      changed(p) == ~Same(d[p], a.base[p])
      m(p) == Merge3(a.base[p], d[p], a.moved[p])
      merging(p) == p \notin a.uns /\ changed(p) /\ a.moved[p] # None /\ ~Same(d[p], a.moved[p])
      bothP == a.uns \cup {p \in P : merging(p) /\ Marked(m(p))}
      ch == [p \in {q \in P : a.pub2[q] # None} |-> a.pub2[p]]
      still == Len(a.mine) - a.count
      \* A commit whose every change is held out until the settling stays, with nothing in it.
      holds == DOMAIN ch # {} \/ (Remade /\ a.uns # {})
      rp == Replay(a, ch)
      replayed == Remade /\ still = 2 /\ rp.ok
      foldKey == IF Remade /\ still = 2 THEN <<"joined", a.mine[1].key, a.mine[2].key>> ELSE a.key
      fold == <<[key |-> foldKey, ch |-> ch, tree |-> Apply(a.tt, ch), replaced |-> {}, id |-> MkId(a.tipId, foldKey, ch), from |-> None]>>
      new == IF ~holds THEN <<>> ELSE IF replayed THEN rp.chain ELSE fold
  IN /\ disk' = [disk EXCEPT ![w] =
          [p \in P |-> IF p \in a.uns THEN Merge3(MergeBase(a, p), d[p], a.moved[p])
                       ELSE IF merging(p) THEN m(p)
                       ELSE IF changed(p) THEN d[p]
                       ELSE IF a.moved[p] # None THEN a.moved[p]
                       ELSE d[p]]]
     /\ chain' = [chain EXCEPT ![w] = new]
     /\ unsettled' = [unsettled EXCEPT ![w] = bothP]
     /\ seen' = [seen EXCEPT ![w] = a.tip]
     \* Found on the ref, as many as the push carried or its last: the push not heard back from landed.
     \* Its note goes, and is kept with what `before-sync` goes back to, which puts it back
     \* (`Standing::found_push_landed`): back before this arrival, the push is one not heard back
     \* from again. An arrival that found no note keeps none. (Kept only where `before-sync` can
     \* read it: elsewhere it would only make states apart that nothing tells apart.)
     /\ LET found == unheard[w] > 0 /\ (a.count >= unheard[w] \/ (Remade /\ a.ownId # None /\ a.ownId = noted[w]))
        IN /\ unheard' = [unheard EXCEPT ![w] = IF found THEN 0 ELSE @]
           /\ noted' = [noted EXCEPT ![w] = IF found THEN None ELSE @]
           /\ request' = [request EXCEPT ![w] = IF found THEN None ELSE @]
           /\ standing' = [standing EXCEPT ![w] =
                \* Finishing an arrival a kill cut short keeps nothing anew: what `before-sync` goes
                \* back to was kept before the kill (`arrive_from`, `resuming`).
                [was |-> IF a.how = "resume" THEN standing[w].was ELSE a.was, left |-> new,
                 note |-> IF found /\ "before-sync" \in GoingBack THEN [unheard |-> unheard[w], noted |-> noted[w], request |-> request[w]] ELSE None]]
     /\ own' = IF Remade THEN [own EXCEPT ![w] = @ \cup {new[k].id : k \in 1..Len(new)}] ELSE own
     /\ incomplete' = [incomplete EXCEPT ![w] =
          IF Remade /\ a.uns # {} /\ new # <<>> THEN [at |-> IF replayed THEN rp.owner ELSE 1, paths |-> a.uns, tip |-> a.tipId] ELSE None]
     /\ ar' = [ar EXCEPT ![w] = None]

Arriving(w) ==
  /\ ar[w] # None
  /\ \/ ar[w].stage = 2 /\ Sides(w) /\ UNCHANGED <<seen, chain, disk, unsettled, standing, unheard, noted, own, incomplete, request>>
     \/ ar[w].stage = 3 /\ Commits(w) /\ UNCHANGED <<seen, chain, disk, unsettled, standing, unheard, noted, own, incomplete, request>>
     \/ ar[w].stage = 4 /\ Files(w)
  /\ UNCHANGED <<hist, landed, edits, commits, waiting, net, replies, wrote, committed, kept, alive, shared, cut>>

\* With `Remade`: a sync killed in its arrival once it has kept what `before-sync` goes back to and
\* noted the arrival (`arrive-noted`, `arrive-removed`, `arrive-written`), before the workspace stands
\* where it went. What `before-sync` goes back to is the workspace before this sync, with no note of a
\* push in it (`Standing::keep`); the workspace stands where it stood. The same of an arrival that was
\* finishing one cut short, which keeps what was kept. Not in it: a kill in the arrival after a push
\* heard to have landed. Without `Remade` an arrival finished later comes out as it would have at once
\* (it reads only its own workspace, and nothing else is done in it meanwhile), and nothing reads the
\* difference, since there a sync that brings nothing is left out (`Sync`).
KillArriving(w) ==
  /\ Remade
  /\ ar[w] # None
  /\ ar[w].stage = 4
  /\ ar[w].how \in {"sync", "resume"}
  /\ ar' = [ar EXCEPT ![w] = None]
  /\ cut' = [cut EXCEPT ![w] = ar[w].tip]
  /\ standing' = IF ar[w].how = "sync" THEN [standing EXCEPT ![w] = [was |-> ar[w].was, left |-> <<>>, note |-> None]] ELSE standing
  /\ UNCHANGED <<hist, landed, seen, chain, disk, unsettled, edits, commits, waiting, net, replies, wrote, committed, kept, unheard,
                 alive, own, noted, incomplete, shared, request>>

\* With `Remade`: the next `nv sync` or `nv push` finishes an arrival a kill cut short, before anything
\* else (`resume`). Where the workspace stands is asked again as a sync asks it (refused where the answer
\* is), and the arrival is worked out again from there, to the tip it was going to, from what the
\* workspace had recorded. It keeps nothing anew for `before-sync` (`Files`). The rest of the command is
\* one of its own here, as after a kill once the arrival is finished; and a sync that went on to find
\* nothing more would keep what `before-sync` goes back to, as this does: the arrival it finished is the
\* last (`sync_on`, "unless it finished one a kill cut short"). Not in it: a place found above the tip
\* the arrival was going to.
Resume(w) ==
  /\ Remade
  /\ alive[w] /\ waiting[w] = None /\ Calm
  /\ cut[w] # 0
  /\ Asked(w, ~WalkStands(w))
  /\ \E pl \in {Place(w, ~WalkStands(w))} :
       /\ pl.seen <= cut[w]
       /\ seen' = [seen EXCEPT ![w] = pl.seen]
       /\ chain' = [chain EXCEPT ![w] = pl.chain]
       /\ Begin(w, cut[w], pl.seen, pl.chain, "resume")
  /\ cut' = [cut EXCEPT ![w] = 0]
  /\ UNCHANGED <<hist, landed, disk, unsettled, edits, commits, waiting, net, replies, wrote, committed, kept, standing, unheard,
                 alive, own, noted, incomplete, shared, request>>

---------------------------------------------------------------------------

Init ==
  /\ hist = <<[key |-> <<"init">>, ch |-> NoCh, tree |-> Start, id |-> IF Remade THEN Id0 ELSE None]>>
  /\ landed = {}
  /\ seen = [w \in W |-> 1]
  /\ chain = [w \in W |-> <<>>]
  /\ disk = [w \in W |-> Start]
  /\ unsettled = [w \in W |-> {}]
  /\ edits = [w \in W |-> 0]
  /\ commits = [w \in W |-> 0]
  /\ waiting = [w \in W |-> None]
  /\ net = {}
  /\ replies = {}
  /\ wrote = {}
  /\ committed = {}
  /\ kept = [w \in W |-> {}]
  /\ standing = [w \in W |-> None]
  /\ unheard = [w \in W |-> 0]
  /\ ar = [w \in W |-> None]
  /\ alive = [w \in W |-> w \notin Forks]
  /\ shared = {}
  /\ own = [w \in W |-> {}]
  /\ noted = [w \in W |-> None]
  /\ incomplete = [w \in W |-> None]
  /\ request = [w \in W |-> None]
  /\ cut = [w \in W |-> 0]

\* Where a sync's arrival was cut short, only `Resume` goes on: nothing is recorded until it is finished
\* (`interrupted`), and a sync or a push finishes it first. (The writer may edit the files meanwhile, which
\* the finished arrival carries; here the writer writes nothing until then.)
Idle(w) == alive[w] /\ waiting[w] = None /\ Calm /\ cut[w] = 0

\* With "unheard-guard": nothing goes back past a push that may have landed unheard, nor makes its commits again.
Heard(w) == "unheard-guard" \notin Fixed \/ unheard[w] = 0

\* The writes the writer of write `n` saw it replace, closed: each write notes those of what it replaced.
Over(n) == UNION {x.over : x \in {y \in wrote : y.n = n}}

Write(w, p, l, content) ==
  LET n == <<w, edits[w] + 1>>
      old == disk[w][p][l]
      f == [disk[w][p] EXCEPT ![l] = [c |-> content, n |-> n]]
  IN /\ disk' = [disk EXCEPT ![w][p] = f]
     /\ wrote' = wrote \cup {[n |-> n, over |-> {x.n : x \in Plain(old)} \cup UNION {Over(x.n) : x \in Plain(old)}]}
     /\ unsettled' = [unsettled EXCEPT ![w] = IF Marked(f) THEN @ ELSE @ \ {p}]
     /\ edits' = [edits EXCEPT ![w] = @ + 1]

\* A writer writes one line. A line holding both versions is settled by writing it.
Edit(w, p, l) ==
  /\ <<w, p, l>> \in MayWrite
  /\ Idle(w)
  /\ edits[w] < MaxEdits[w]
  /\ Write(w, p, l, <<w, edits[w] + 1>>)
  /\ UNCHANGED <<hist, landed, seen, chain, commits, waiting, net, replies, committed, kept, standing, ar, unheard, alive, shared, own, noted, incomplete, request, cut>>

\* A writer changes a line back to what the ref had where the workspace last saw it.
ChangeBack(w, p, l) ==
  /\ ChangesBack
  /\ <<w, p, l>> \in MayWrite
  /\ Idle(w)
  /\ edits[w] < MaxEdits[w]
  /\ ~IsMark(disk[w][p][l])
  /\ disk[w][p][l].c # hist[seen[w]].tree[p][l].c
  /\ Write(w, p, l, hist[seen[w]].tree[p][l].c)
  /\ UNCHANGED <<hist, landed, seen, chain, commits, waiting, net, replies, committed, kept, standing, ar, unheard, alive, shared, own, noted, incomplete, request, cut>>

\* With `Remade`: a line holding both versions settled by taking one of them as it is (`side` 2 for
\* the workspace's own, 3 for the ref's), which is the same content in every workspace that does so.
Take(w, p, l, side) ==
  /\ Remade
  /\ Idle(w)
  /\ edits[w] < MaxEdits[w]
  /\ IsMark(disk[w][p][l])
  /\ Write(w, p, l, disk[w][p][l].c[side])
  /\ UNCHANGED <<hist, landed, seen, chain, commits, waiting, net, replies, committed, kept, standing, ar, unheard, alive, shared, own, noted, incomplete, request, cut>>

Record(w, ch) == {<<w, p, l, ch[p][l]>> : p \in DOMAIN ch, l \in L}

\* `nv commit`: refused while a file holds a sync's markers.
Commit(w) ==
  /\ Idle(w)
  /\ unsettled[w] = {}
  /\ incomplete[w] = None
  /\ commits[w] < MaxCommits[w]
  /\ Len(chain[w]) < MaxChain
  /\ LET ch == Diff(BaseRoot(w), disk[w])
         key == IF SameKeys THEN <<"m">> ELSE <<w, commits[w] + 1>>
         id == MkId(BaseId(w), key, ch)
     IN /\ DOMAIN ch # {}
        /\ \A p \in DOMAIN ch : ~Marked(ch[p])
        /\ chain' = [chain EXCEPT ![w] = Append(@, [key |-> key, ch |-> ch, tree |-> disk[w], replaced |-> {}, id |-> id, from |-> None])]
        /\ committed' = committed \cup Record(w, ch)
        /\ own' = IF Remade THEN [own EXCEPT ![w] = @ \cup {id}] ELSE own
  /\ commits' = [commits EXCEPT ![w] = @ + 1]
  /\ UNCHANGED <<hist, landed, seen, disk, unsettled, edits, waiting, net, replies, wrote, kept, standing, ar, unheard, alive, shared, noted, incomplete, request, cut>>

\* With `Remade`: `nv commit` with no message once the files a sync held out of a commit are settled
\* (`complete_settling`, `commit_state`). The settling completes the commit they were held out of,
\* under its message with a `Settled:` line (which names what it was settled against: here the
\* tip); a commit before it that changed a settled file gets its
\* own version of it with what the settling brought in, where that merges clean (`earlier_settled`),
\* and one left with nothing is one with the next; commits after it are put on what it became. Each
\* is made again, and only the last is logged as a commit of the workspace's own (`log_commits`).
\* Not in it: a settling to what the commit below has (`as_below`), and one with other changes.
Complete(w) ==
  /\ Remade
  /\ Idle(w)
  /\ unsettled[w] = {}
  /\ incomplete[w] # None
  /\ commits[w] < MaxCommits[w]
  /\ LET inc == incomplete[w]
         at == inc.at
         c == chain[w]
         n == Len(c)
         changes == Diff(BaseRoot(w), disk[w])
         settled == [p \in DOMAIN changes \cap inc.paths |-> changes[p]]
         lastFrom == c[at].from
         merged(p) == Merge3(lastFrom.tree[p], c[1].from.ch[p], settled[p])
         early == IF at = 2 /\ lastFrom # None /\ c[1].from # None
                  THEN [p \in {q \in DOMAIN settled : q \in DOMAIN c[1].from.ch /\ ~Marked(merged(q))} |-> merged(p)]
                  ELSE NoCh
         empty1 == at = 2 /\ DOMAIN c[1].ch = {} /\ DOMAIN early = {}
         first == IF at = 2 /\ (DOMAIN early # {} \/ empty1) THEN 1 ELSE at
         below == IF first = 1 THEN [tree |-> hist[seen[w]].tree, id |-> hist[seen[w]].id] ELSE [tree |-> c[1].tree, id |-> c[1].id]
         \* A commit's changes with `add` over them: a path it did not change only where its parent has it otherwise.
         whole(ch, add, pt) == [p \in DOMAIN ch \cup {q \in DOMAIN add : ~Same(pt[q], add[q])} |-> IF p \in DOMAIN add THEN add[p] ELSE ch[p]]
         mk(key, ch, b) == [key |-> key, ch |-> ch, tree |-> Apply(b.tree, ch), replaced |-> {}, id |-> MkId(b.id, key, ch), from |-> None]
         \* The commit before the one completed, where the settling reaches it.
         w1 == whole(c[1].ch, early, below.tree)
         made1 == mk(IF DOMAIN early = {} THEN c[1].key ELSE <<"settled", c[1].key, inc.tip>>, w1, below)
         has1 == at = 2 /\ first = 1 /\ ~empty1 /\ DOMAIN w1 # {}
         b2 == IF has1 THEN [tree |-> made1.tree, id |-> made1.id] ELSE below
         rest == IF first = 1 /\ empty1 THEN <<"joined", c[1].key, c[at].key>> ELSE c[at].key
         made2 == mk(<<"settled", rest, inc.tip>>, whole(c[at].ch, settled, b2.tree), b2)
         \* A commit after the one completed, put on what it became.
         made3 == mk(c[n].key, c[n].ch, [tree |-> made2.tree, id |-> made2.id])
         new == (IF first = 2 THEN <<c[1]>> ELSE <<>>) \o (IF has1 THEN <<made1>> ELSE <<>>) \o <<made2>>
                \o (IF at < n THEN <<made3>> ELSE <<>>)
     IN /\ DOMAIN changes # {}
        /\ DOMAIN changes \subseteq inc.paths
        /\ \A p \in DOMAIN changes : ~Marked(changes[p])
        /\ chain' = [chain EXCEPT ![w] = new]
        /\ committed' = committed \cup Record(w, changes)
        /\ own' = [own EXCEPT ![w] = @ \cup {new[Len(new)].id}]
  /\ incomplete' = [incomplete EXCEPT ![w] = None]
  /\ commits' = [commits EXCEPT ![w] = @ + 1]
  /\ UNCHANGED <<hist, landed, seen, disk, unsettled, edits, waiting, net, replies, wrote, kept, standing, ar, unheard, alive, shared, noted, request, cut>>

\* `nv git commit --amend`: the last commit published here and not pushed, made again with what
\* the files are now. Refused where there is none (on the ref's own commit after a sync).
Amend(w) ==
  /\ "amend" \in GoingBack
  /\ Heard(w)
  /\ Idle(w)
  /\ unsettled[w] = {}
  /\ incomplete[w] = None
  /\ commits[w] < MaxCommits[w]
  /\ chain[w] # <<>>
  /\ LET n == Len(chain[w])
         below == IF n = 1 THEN hist[seen[w]].tree ELSE chain[w][n - 1].tree
         belowId == IF n = 1 THEN hist[seen[w]].id ELSE chain[w][n - 1].id
         ch == Diff(below, disk[w])
         key == IF SameKeys THEN <<"m">> ELSE <<w, commits[w] + 1>>
         id == MkId(belowId, key, ch)
     IN /\ DOMAIN ch # {}
        /\ ~SameCh(ch, chain[w][n].ch)
        /\ \A p \in DOMAIN ch : ~Marked(ch[p])
        /\ chain' = [chain EXCEPT ![w][n] = [key |-> key, ch |-> ch, tree |-> disk[w], id |-> id, from |-> None,
                                             replaced |-> chain[w][n].replaced \cup
                                                          {[key |-> chain[w][n].key, ch |-> chain[w][n].ch, tree |-> chain[w][n].tree]}]]
        /\ committed' = committed \cup Record(w, ch)
        /\ own' = IF Remade THEN [own EXCEPT ![w] = @ \cup {id}] ELSE own
  /\ commits' = [commits EXCEPT ![w] = @ + 1]
  /\ UNCHANGED <<hist, landed, seen, disk, unsettled, edits, waiting, net, replies, wrote, kept, standing, ar, unheard, alive, shared, noted, incomplete, request, cut>>

\* `nv restore <dir> pushed`: to the ref as last seen, everything else recorded under an id.
SetAside(w) ==
  /\ "aside" \in GoingBack
  /\ Heard(w)
  /\ Idle(w)
  /\ chain[w] # <<>> \/ disk[w] # hist[seen[w]].tree
  /\ kept' = [kept EXCEPT ![w] = @ \cup UNION {Plain(v) : v \in Vals(disk[w])}
                                     \cup UNION {Vals(chain[w][k].tree) : k \in 1..Len(chain[w])}]
  /\ chain' = [chain EXCEPT ![w] = <<>>]
  /\ disk' = [disk EXCEPT ![w] = hist[seen[w]].tree]
  /\ unsettled' = [unsettled EXCEPT ![w] = {}]
  /\ incomplete' = [incomplete EXCEPT ![w] = None]
  /\ UNCHANGED <<hist, landed, seen, edits, commits, waiting, net, replies, wrote, committed, standing, ar, unheard, alive, shared, own, noted, request, cut>>

\* `nv restore <dir> before-sync`: what is on disk recorded, then the workspace as it was before
\* the last sync, refused if it committed since. A push forgets it. A note of a push not heard back
\* from that the sync's arrival found landed, and took away, comes back with it (`restore_before_sync`
\* writes `before-sync-pushing` back as the note): its commits are not taken for unpushed work.
BeforeSync(w) ==
  /\ "before-sync" \in GoingBack
  /\ Heard(w)
  /\ Idle(w)
  /\ standing[w] # None
  /\ chain[w] = standing[w].left
  /\ kept' = [kept EXCEPT ![w] = @ \cup UNION {Plain(v) : v \in Vals(disk[w])}]
  /\ seen' = [seen EXCEPT ![w] = standing[w].was.seen]
  /\ chain' = [chain EXCEPT ![w] = standing[w].was.chain]
  /\ disk' = [disk EXCEPT ![w] = standing[w].was.disk]
  /\ unsettled' = [unsettled EXCEPT ![w] = {}]
  /\ incomplete' = [incomplete EXCEPT ![w] = standing[w].was.inc]
  /\ LET note == standing[w].note
     IN /\ unheard' = [unheard EXCEPT ![w] = IF note = None THEN @ ELSE note.unheard]
        /\ noted' = [noted EXCEPT ![w] = IF note = None THEN @ ELSE note.noted]
        /\ request' = [request EXCEPT ![w] = IF note = None THEN @ ELSE note.request]
  /\ UNCHANGED <<hist, landed, edits, commits, waiting, net, replies, wrote, committed, standing, ar, alive, shared, own, cut>>

\* `nv push`: the chain and where the workspace last saw the ref, in one request. With `Remade`, where
\* the workspace stands is asked first (`find_place`), where a push of its was not heard back from or
\* its commit does not stand on what it last saw; and the push is refused where the answer is.
\* With `Remade`, as `push_on` goes on from there:
\* - A push not heard back from whose last commit is on the line of where the workspace stands
\*   landed (`landed_unheard`): its note goes, and so does what `before-sync` goes back to.
\* - Otherwise, while the note is there, the push it is of is sent again as it was sent, before
\*   anything else is (`ask_again`), whatever is left to push now; what comes of it is in `Hear`.
\*   The place found is not kept yet: `ask_again` comes before the workspace says where it stands.
\* - Then what is left: sent where there is some, and the place found kept where there is none
\*   (the sync `push_on` makes then is a `Sync` of its own here).
Push(w) ==
  /\ Idle(w)
  /\ unsettled[w] = {}
  /\ incomplete[w] = None
  /\ LET asks == Remade /\ (noted[w] # None \/ ~WalkStands(w))
     IN Asked(w, asks)
  \* Each worked out once (`\E x \in {e}`): idealis works a LET out again wherever it is named.
  /\ \E pl \in {Place(w, Remade /\ (noted[w] # None \/ ~WalkStands(w)))} :
     \E heard \in {Remade /\ HeardAt(w, pl.seen)} :
     LET again == noted[w] # None /\ ~heard
         sent == <<pl.chain, pl.seen>>
         ticket == <<"again", request[w], pl>>
     IN /\ IF again
           THEN /\ net' = net \cup {[w |-> w, chain |-> request[w][1], base |-> request[w][2], sent |-> request[w], ticket |-> ticket]}
                /\ waiting' = [waiting EXCEPT ![w] = ticket]
                /\ UNCHANGED <<seen, chain, unheard, noted, request, standing>>
           ELSE /\ seen' = [seen EXCEPT ![w] = pl.seen]
                /\ chain' = [chain EXCEPT ![w] = pl.chain]
                /\ IF pl.chain # <<>>
                   THEN /\ net' = net \cup {[w |-> w, chain |-> pl.chain, base |-> pl.seen, sent |-> sent, ticket |-> sent]}
                        /\ waiting' = [waiting EXCEPT ![w] = sent]
                        /\ unheard' = IF "unheard-guard" \in Fixed THEN [unheard EXCEPT ![w] = Len(pl.chain)] ELSE unheard
                        /\ noted' = IF Remade /\ "unheard-guard" \in Fixed THEN [noted EXCEPT ![w] = pl.chain[Len(pl.chain)].id] ELSE noted
                        /\ request' = IF Remade /\ "unheard-guard" \in Fixed THEN [request EXCEPT ![w] = sent] ELSE request
                   ELSE \* Nothing to push: only where it learnt something.
                        /\ pl.seen # seen[w] \/ heard
                        /\ unheard' = [unheard EXCEPT ![w] = IF heard THEN 0 ELSE @]
                        /\ noted' = [noted EXCEPT ![w] = IF heard THEN None ELSE @]
                        /\ request' = [request EXCEPT ![w] = IF heard THEN None ELSE @]
                        /\ UNCHANGED <<net, waiting>>
                \* With "push-forgets", what a sync made is not undone once a push of it is sent: it may land unheard.
                /\ standing' = IF heard \/ ("push-forgets" \in Fixed /\ pl.chain # <<>>) THEN [standing EXCEPT ![w] = None] ELSE standing
  /\ UNCHANGED <<hist, landed, disk, unsettled, edits, commits, replies, wrote, committed, kept, ar, alive, shared, own, incomplete, cut>>

\* A workspace killed while it waits: what it sent may still land, and it never hears so.
Kill(w) ==
  /\ Calm
  /\ waiting[w] # None
  /\ waiting' = [waiting EXCEPT ![w] = None]
  /\ replies' = {r \in replies : r.w # w}
  /\ UNCHANGED <<hist, landed, seen, chain, disk, unsettled, edits, commits, net, wrote, committed, kept, standing, ar, unheard,
                 alive, shared, own, noted, incomplete, request, cut>>

\* To the request the workspace waits for: a push sent again is another request than its first sending.
Answer(r, status, pos) ==
  replies' = IF waiting[r.w] = r.ticket
             THEN replies \cup {[w |-> r.w, sent |-> r.sent, ticket |-> r.ticket, status |-> status, pos |-> pos]}
             ELSE replies

\* The server takes one push.
Serve(r) ==
  /\ Calm
  /\ r \in net
  /\ net' = net \ {r}
  /\ IF \E x \in landed : x[1] = r.sent
     THEN \* Sent again: the answer it got.
          /\ Answer(r, "ok", (CHOOSE x \in landed : x[1] = r.sent)[2])
          /\ UNCHANGED <<hist, landed>>
     ELSE LET clash == {p \in UNION {DOMAIN r.chain[k].ch : k \in 1..Len(r.chain)} :
                          \E i \in (r.base + 1)..Tip : p \in DOMAIN hist[i].ch}
          IN IF r.base # Tip /\ clash # {}
             THEN /\ Answer(r, "conflict", Tip)
                  /\ UNCHANGED <<hist, landed>>
             ELSE \* On the tip as it is, or rebased onto it: the same changes, and on the tip the same ids.
                  LET n == Len(r.chain)
                      t1 == Apply(hist[Tip].tree, r.chain[1].ch)
                      id1 == MkId(hist[Tip].id, r.chain[1].key, r.chain[1].ch)
                      c1 == [key |-> r.chain[1].key, ch |-> r.chain[1].ch, tree |-> t1, id |-> id1]
                      new == IF n = 1 THEN <<c1>>
                             ELSE <<c1, [key |-> r.chain[2].key, ch |-> r.chain[2].ch, tree |-> Apply(t1, r.chain[2].ch),
                                         id |-> MkId(id1, r.chain[2].key, r.chain[2].ch)]>>
                  IN /\ Len(hist) + n <= MaxHist
                     /\ hist' = hist \o new
                     /\ landed' = landed \cup {<<r.sent, Len(hist) + n>>}
                     /\ Answer(r, "ok", Len(hist) + n)
  /\ UNCHANGED <<seen, chain, disk, unsettled, edits, commits, waiting, wrote, committed, kept, standing, ar, unheard, alive, shared, own, noted, incomplete, request, cut>>

\* The answer to a push: landed, and the workspace arrives where it landed, and forgets what it
\* could have undone; or refused, and nothing changes. Either way the note goes.
\*
\* The answer to a push sent again as it was sent (`ask_again`), with where the workspace found it
\* stands before sending it:
\* - Refused: it never lands, the first sending neither, and the note goes. The command goes on
\*   from the place it found, to send what is left there or, with nothing left, to keep the place.
\* - Landed, and its last commit still the workspace's, above that place (`holds_commit`): where the
\*   workspace stands is asked again, and found there, the push landed (`landed_unheard`).
\* - Landed, as commits the workspace has since made again: the note goes, as `note_landed_apart`
\*   takes it away. `push_on` then syncs before it pushes what is left; here a push may come first.
HearAgain(w, r) ==
  \E pl \in {Place(w, TRUE)} :
  \E found \in {Asked(w, TRUE)} :
  \E heard \in {found /\ HeardAt(w, pl.seen)} :
  LET place == r.ticket[3]
      holds == \E k \in 1..Len(place.chain) : place.chain[k].id = noted[w]
  IN /\ ar' = ar
     /\ IF r.status = "ok" /\ holds
        THEN /\ seen' = [seen EXCEPT ![w] = IF found THEN pl.seen ELSE @]
             /\ chain' = [chain EXCEPT ![w] = IF found THEN pl.chain ELSE @]
             /\ unheard' = [unheard EXCEPT ![w] = IF heard THEN 0 ELSE @]
             /\ noted' = [noted EXCEPT ![w] = IF heard THEN None ELSE @]
             /\ request' = [request EXCEPT ![w] = IF heard THEN None ELSE @]
             /\ standing' = [standing EXCEPT ![w] = IF heard THEN None ELSE @]
        ELSE /\ seen' = [seen EXCEPT ![w] = place.seen]
             /\ chain' = [chain EXCEPT ![w] = place.chain]
             /\ unheard' = [unheard EXCEPT ![w] = 0]
             /\ noted' = [noted EXCEPT ![w] = None]
             /\ request' = [request EXCEPT ![w] = None]
             /\ UNCHANGED standing

Hear(w) ==
  /\ Calm
  /\ \E r \in replies :
       /\ r.w = w /\ r.ticket = waiting[w]
       /\ replies' = replies \ {r}
       /\ waiting' = [waiting EXCEPT ![w] = None]
       /\ IF r.ticket = r.sent
          THEN /\ IF r.status = "ok"
                  THEN Begin(w, r.pos, seen[w], chain[w], "push") /\ standing' = [standing EXCEPT ![w] = None]
                  ELSE UNCHANGED <<ar, standing>>
               /\ unheard' = [unheard EXCEPT ![w] = 0]
               /\ noted' = [noted EXCEPT ![w] = None]
               /\ request' = [request EXCEPT ![w] = None]
               /\ UNCHANGED <<seen, chain>>
          ELSE HearAgain(w, r)
  /\ UNCHANGED <<hist, landed, disk, unsettled, edits, commits, net, wrote, committed, kept, alive, shared, own, incomplete, cut>>

\* `nv sync`: refused while a file holds a sync's markers, or one is settled and not yet committed.
\* With `Remade`, where the workspace stands is asked first where its commit does not stand, through
\* commits its log names, on what it last saw; refused where the answer is; and a push not heard back
\* from whose last commit is where it stands landed (`landed_unheard`). A sync that brings nothing
\* leaves nothing to undo: what `before-sync` would go back to is forgotten (`Standing::forget`, "the
\* last sync brought nothing"). nv keeps it where the sync finished an arrival a kill cut short,
\* which is then the last: that sync is `Resume` here, which forgets nothing.
Sync(w) ==
  /\ Idle(w)
  /\ unsettled[w] = {}
  /\ incomplete[w] = None
  /\ IF ~Remade
     \* Without `Remade`, a sync that brings nothing is left out: all it does is forget what
     \* `before-sync` would go back to, which takes an option away and changes nothing an invariant
     \* reads. (`WayOn`, which reads it, is checked with `Remade` only.)
     THEN /\ Tip > seen[w]
          /\ Begin(w, Tip, seen[w], chain[w], "sync")
          /\ UNCHANGED <<seen, chain, standing, unheard, noted, request>>
     ELSE /\ Asked(w, ~WalkStands(w))
          /\ \E pl \in {Place(w, ~WalkStands(w))} :
             \E heard \in {HeardAt(w, pl.seen)} :
             /\ Tip > pl.seen \/ pl.seen # seen[w] \/ heard \/ standing[w] # None
             /\ seen' = [seen EXCEPT ![w] = pl.seen]
             /\ chain' = [chain EXCEPT ![w] = pl.chain]
             /\ unheard' = [unheard EXCEPT ![w] = IF heard THEN 0 ELSE @]
             /\ noted' = [noted EXCEPT ![w] = IF heard THEN None ELSE @]
             /\ request' = [request EXCEPT ![w] = IF heard THEN None ELSE @]
             /\ IF Tip > pl.seen
                THEN Begin(w, Tip, pl.seen, pl.chain, "sync") /\ standing' = IF heard THEN [standing EXCEPT ![w] = None] ELSE standing
                \* Nothing came: there is no sync to undo.
                ELSE ar' = ar /\ standing' = [standing EXCEPT ![w] = None]
  /\ UNCHANGED <<hist, landed, disk, unsettled, edits, commits, waiting, net, replies, wrote, committed, kept, alive, shared, own, incomplete, cut>>

\* `nv fork`: a second workspace with everything the first has, its `.nv` included: what it published
\* and has not pushed, its files, where it last saw the ref, its log, what `before-sync` goes back to,
\* the note of a push not heard back from, and an arrival a kill cut short (`.nv/arriving`), which
\* each then finishes. Made while nothing runs in the first (it takes its lock).
Fork(f) ==
  /\ f \in Forks
  /\ ~alive[f]
  /\ LET w == ForkOf[f]
     IN /\ alive[w] /\ waiting[w] = None /\ Calm
        /\ alive' = [alive EXCEPT ![f] = TRUE]
        /\ seen' = [seen EXCEPT ![f] = seen[w]]
        /\ chain' = [chain EXCEPT ![f] = chain[w]]
        /\ disk' = [disk EXCEPT ![f] = disk[w]]
        /\ unsettled' = [unsettled EXCEPT ![f] = unsettled[w]]
        /\ kept' = [kept EXCEPT ![f] = kept[w]]
        /\ standing' = [standing EXCEPT ![f] = standing[w]]
        /\ unheard' = [unheard EXCEPT ![f] = unheard[w]]
        /\ noted' = [noted EXCEPT ![f] = noted[w]]
        /\ own' = [own EXCEPT ![f] = own[w]]
        /\ incomplete' = [incomplete EXCEPT ![f] = incomplete[w]]
        /\ request' = [request EXCEPT ![f] = request[w]]
        /\ cut' = [cut EXCEPT ![f] = cut[w]]
        /\ shared' = shared \cup {x.n : x \in wrote}
  /\ UNCHANGED <<hist, landed, edits, commits, waiting, net, replies, wrote, committed, ar>>

Next ==
  \/ \E w \in W, p \in P, l \in L : Edit(w, p, l) \/ ChangeBack(w, p, l) \/ Take(w, p, l, 2) \/ Take(w, p, l, 3)
  \/ \E w \in W : Commit(w) \/ Complete(w) \/ Amend(w) \/ SetAside(w) \/ BeforeSync(w)
  \/ \E w \in W : Push(w) \/ Kill(w) \/ Hear(w) \/ Sync(w) \/ Arriving(w) \/ KillArriving(w) \/ Resume(w)
  \/ \E f \in Forks : Fork(f)
  \/ \E r \in net : Serve(r)

Spec == Init /\ [][Next]_vars

---------------------------------------------------------------------------
(* What must hold.                                                         *)

\* A workspace and the forks made of it: a commit is still with its writer in either.
Family(w) == {w} \cup {g \in Forks : ForkOf[g] = w /\ alive[g]}

\* A line the ref changes is changed by someone who saw what it replaces. With `Remade`, from
\* where a push landed to where it left the ref: settling makes the earlier commits again
\* against the ours side (`earlier_settled`), so a commit in the middle of a push may hold the
\* workspace's own line over one it settled on, and the push's last commit gives it back.
NoLostUpdate ==
  IF Remade
  THEN \A x \in landed : \A p \in P, l \in L :
         LET old == hist[x[2] - Len(x[1][1])].tree[p][l]
             new == hist[x[2]].tree[p][l]
         IN old.c # new.c => old.n \in Over(new.n)
  ELSE \A i \in 2..Len(hist) : \A p \in P, l \in L :
         LET old == hist[i - 1].tree[p][l]
             new == hist[i].tree[p][l]
         IN old.c # new.c => old.n \in Over(new.n)

\* Nothing reaches the ref that was not committed, and no markers.
OnlyCommitted ==
  \A p \in P, l \in L :
    LET v == hist[Tip].tree[p][l]
    IN v = V0 \/ \E x \in committed : x[4].n = v.n

\* A committed write wins over what its writer saw it replace: the ref does not end up holding a
\* line that a commit replaced, unless that commit is still with its writer (in its files, in
\* what it has not pushed, or set aside under an id; or so in a fork of its workspace) or was
\* replaced in turn by someone who saw it. A write made before a fork and replaced after it in one
\* of the two workspaces is still the other's: a fork is a writer of its own from then on.
CommittedWins ==
  \A p \in P, l \in L : \A x \in committed :
    LET v == hist[Tip].tree[p][l]
        u == x[4]
        holds(f) == \E y \in Plain(f[l]) : y.c = u.c
    IN (x[2] = p /\ x[3] = l /\ u.c # v.c /\ v.n \in Over(u.n)) =>
         \/ \E w \in Family(x[1]) : holds(disk[w][p])
         \/ \E w \in Family(x[1]) : \E k \in 1..Len(chain[w]) : holds(chain[w][k].tree[p])
         \/ \E w \in Family(x[1]) : \E y \in kept[w] : y.n = u.n
         \/ v.n \in shared /\ u.n \notin shared
         \/ \E y \in wrote : u.n \in y.over

\* A sync never leaves a writer its own two versions of a line to choose between. (With "aside"
\* known: one that it set aside, after a push of it landed unheard, is still left so.) A fork and
\* the workspace it was made from are two writers from then on: each may hold a write made before
\* the fork that the other has changed since, and the two versions are theirs to choose between.
NoConflictWithSelf ==
  \A w \in W, p \in P, l \in L :
    LET v == disk[w][p][l]
        theirs == [c |-> v.c[3], n |-> v.n[3]]
    IN IsMark(v) => \/ v.n[2][1] # v.n[3][1]
                    \/ ("aside" \in Known /\ theirs \in kept[w])
                    \/ (v.n[2] \in shared) # (v.n[3] \in shared)

\* A push lands once.
LandsOnce ==
  \A i, j \in 2..Len(hist) : i < j => ~KeyEq(hist[i], hist[j])

\* A workspace with nothing under way (no arrival, no push waiting for its answer, no file left with
\* both versions or settled and not committed, where `nv commit` is the way on) has a way on: at least
\* one of `nv sync`, `nv push`, `restore pushed` and `restore before-sync` is accepted. Accepted is
\* the guard the code has passing, not that the command changes anything. Where an arrival was cut
\* short, a sync or a push first finishes it, asking where the workspace stands as a sync asks (which
\* the push's own asking implies), and the two restores are refused (`interrupted`).
SyncAccepted(w) == Asked(w, ~WalkStands(w))
PushAccepted(w) == Asked(w, noted[w] # None \/ ~WalkStands(w))
AsideAccepted(w) == Heard(w) /\ cut[w] = 0
BeforeSyncAccepted(w) == Heard(w) /\ cut[w] = 0 /\ standing[w] # None /\ chain[w] = standing[w].left
WayOn ==
  \A w \in W :
    (alive[w] /\ Calm /\ waiting[w] = None /\ unsettled[w] = {} /\ incomplete[w] = None) =>
      SyncAccepted(w) \/ PushAccepted(w) \/ AsideAccepted(w) \/ BeforeSyncAccepted(w)
=============================================================================
