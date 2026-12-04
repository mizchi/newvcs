---------------------------- MODULE StopCore ----------------------------
(* What `Stop.tla` (the design, checked) and `StopConnect.tla` (the same, as nv commands, for    *)
(* the implementation to be held to) share: values, files, merges, and where a catching-up goes. *)
(* Each operator that reads the ref is given it (`h`).                                         *)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS P \* the files

L == {1, 2}
None == <<"none">>
V0 == [c |-> <<"i", 0>>, n |-> <<"i", 0>>]
Mark(o, t) == [c |-> <<"M", o.c, t.c>>, n |-> <<"M", o.n, t.n>>]
IsMark(v) == v.c[1] = "M"
Plain(v) == IF IsMark(v) THEN {[c |-> v.c[2], n |-> v.n[2]], [c |-> v.c[3], n |-> v.n[3]]} ELSE {v}

Same(f, g) == \A l \in L : f[l].c = g[l].c
SameCh(a, b) == DOMAIN a = DOMAIN b /\ \A p \in DOMAIN a : Same(a[p], b[p])
Marked(f) == \E l \in L : IsMark(f[l])

Start == [p \in P |-> [l \in L |-> V0]]
NoCh == [p \in {} |-> Start[p]]
Nothing == [p \in P |-> None]

Apply(t, ch) == [p \in P |-> IF p \in DOMAIN ch THEN ch[p] ELSE t[p]]
Diff(a, b) == [p \in {q \in P : ~Same(a[q], b[q])} |-> b[p]]
Pairs(f) == {<<p, f[p]>> : p \in DOMAIN f}
Vals(f) == {f[l] : l \in L}
KeyEq(a, b) == a.key = b.key /\ SameCh(a.ch, b.ch)

Merge3(was, o, t) ==
  [l \in L |-> IF o[l].c = t[l].c THEN o[l]
               ELSE IF o[l].c = was[l].c THEN t[l]
               ELSE IF t[l].c = was[l].c THEN o[l]
               ELSE Mark(o[l], t[l])]

HeadTreeIn(h, s) == IF s.chain = <<>> THEN h[s.seen].tree ELSE s.chain[Len(s.chain)].tree
IndexTreeIn(h, s) == [p \in P |-> IF s.index[p] = None THEN HeadTreeIn(h, s)[p] ELSE s.index[p]]

\* The first commit of `refs` from `from` on that is `c`; 0 for none.
FirstFrom(refs, c, from) ==
  IF \E j \in from..Len(refs) : KeyEq(refs[j], c)
  THEN CHOOSE j \in from..Len(refs) : KeyEq(refs[j], c) /\ \A i \in from..(j - 1) : ~KeyEq(refs[i], c)
  ELSE 0

---------------------------------------------------------------------------
(* Where a catching-up of `s` (a workspace's Snap) with the ref at `tip`   *)
(* goes: worked out whole before anything is written. Its own commits the  *)
(* ref has are told by what they say and change; what it published and has *)
(* not pushed goes on the tip, a file that meets the ref's change held out *)
(* of it with both versions on disk; what the files became since goes on   *)
(* top as changes still uncommitted; what is staged stays staged unless    *)
(* the ref changed its path.                                               *)

PlanIn(h, s, tip) ==
  LET common == s.seen
      mine == s.chain
      refs == SubSeq(h, common + 1, tip)
      i1 == IF Len(mine) >= 1 THEN FirstFrom(refs, mine[1], 1) ELSE 0
      i2 == IF i1 > 0 /\ Len(mine) >= 2 THEN FirstFrom(refs, mine[2], i1 + 1) ELSE 0
      count == IF i1 = 0 THEN 0 ELSE IF i2 = 0 THEN 1 ELSE 2
      ct == h[common].tree
      tt == h[tip].tree
      base == HeadTreeIn(h, s)
      own == UNION {Pairs(refs[IF k = 1 THEN i1 ELSE i2].ch) : k \in 1..count}
      \* What its own commits that landed left: what is published here is merged on that.
      pf == IF count = 0 THEN ct ELSE mine[count].tree
      th1(p) == IF Same(ct[p], tt[p]) THEN None
                ELSE IF count > 0 /\ \E x \in own : x[1] = p /\ Same(x[2], tt[p]) THEN None
                ELSE tt[p]
      pb0(p) == IF Same(pf[p], base[p]) THEN None ELSE base[p]
      alike(p) == pb0(p) # None /\ th1(p) # None /\ Same(pb0(p), th1(p))
      th(p) == IF alike(p) THEN None ELSE th1(p)
      pub(p) == IF alike(p) THEN None ELSE pb0(p)
      mg(p) == IF pub(p) # None /\ th(p) # None THEN Merge3(pf[p], pub(p), th(p)) ELSE None
      held == {p \in P : mg(p) # None /\ Marked(mg(p))}
      mineP(p) == IF mg(p) # None THEN mg(p) ELSE pub(p)
      pub2(p) == IF pub(p) = None \/ p \in held THEN None
                 ELSE IF th(p) # None /\ Same(th(p), mineP(p)) THEN None
                 ELSE mineP(p)
      moved(p) == IF mg(p) # None /\ ~Marked(mg(p)) THEN mg(p) ELSE th(p)
      d == s.disk
      changed(p) == ~Same(d[p], base[p])
      m(p) == Merge3(base[p], d[p], moved(p))
      merging(p) == p \notin held /\ changed(p) /\ moved(p) # None /\ ~Same(d[p], moved(p))
      both == held \cup {p \in P : merging(p) /\ Marked(m(p))}
      ch == [p \in {q \in P : pub2(q) # None} |-> pub2(p)]
      key == IF mine = <<>> THEN <<"none">> ELSE mine[Len(mine)].key
      newChain == IF DOMAIN ch = {} THEN <<>> ELSE <<[key |-> key, ch |-> ch, tree |-> Apply(tt, ch)]>>
      newDisk == [p \in P |-> IF p \in held THEN Merge3(pf[p], d[p], moved(p))
                              ELSE IF merging(p) THEN m(p)
                              ELSE IF changed(p) THEN d[p]
                              ELSE IF moved(p) # None THEN moved(p)
                              ELSE d[p]]
      unstaged == {p \in P : s.index[p] # None /\ moved(p) # None}
  IN [seen |-> tip, chain |-> newChain, disk |-> newDisk,
      index |-> [p \in P |-> IF p \in unstaged THEN None ELSE s.index[p]],
      unsettled |-> both,
      stop |-> IF held = {} THEN None ELSE [key |-> key, held |-> held],
      count |-> count, unstaged |-> unstaged,
      \* How many commits of its own nv keeps on the tip: it puts them there one by one, each with
      \* its message (a commit whose files are all held out, empty until they are settled), where
      \* the model puts them as one; none where nothing of them is left.
      kept |-> IF newChain = <<>> /\ held = {} THEN 0 ELSE Len(mine) - count]

AsSnap(t) == [seen |-> t.seen, chain |-> t.chain, disk |-> t.disk, index |-> t.index,
              unsettled |-> t.unsettled, stop |-> t.stop]

=============================================================================
