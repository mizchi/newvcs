---------------------------- MODULE Stop ----------------------------
(***************************************************************************)
(* What nv means to do when writers push to and catch up with one ref, a   *)
(* catching-up stops on a file both changed, and the stop is completed or  *)
(* undone, with a kill possible between any two steps of any command.      *)
(*                                                                         *)
(* This is the design, not a copy of the code: `Sync.tla` follows the code *)
(* of pushing and syncing; this says what the commands are to leave, and   *)
(* in what order a command writes what it writes, so that a kill between   *)
(* any two of its steps leaves what was, or what was meant, or a note from *)
(* which the next command finishes it. The implementation is held to it   *)
(* by running the same steps on nv (`conformance/`).                       *)
(*                                                                         *)
(* A file is two lines. A line is a content and a write, as in Sync.tla:   *)
(* nv compares contents, the invariants follow writes.                     *)
(*                                                                         *)
(* A workspace keeps on disk: where it stands on the ref (`seen`), what it *)
(* committed and has not pushed (`chain`), its files (`disk`), what is     *)
(* staged (`index`), which files hold both versions (`unsettled`), the     *)
(* stop a catching-up left (`stop`), what `before-sync` goes back to       *)
(* (`standing`), and notes of commands under way: an arrival (`arriving`), *)
(* an undo (`undoing`), a push not heard back from (`unheard`). What a     *)
(* command has in memory (`pc`) is lost when it is killed.                 *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
  W,          \* the workspaces
  P,          \* the files
  MayWrite,   \* the lines each workspace may write: {<<w, p, l>>}
  MaxEdits,   \* [W -> lines a workspace writes, at most]
  MaxCommits, \* [W -> commits a workspace makes, at most]
  MaxHist,    \* commits the ref takes, at most
  MaxKills,   \* kills, in all
  MaxStages,  \* [W -> `git add`s a workspace makes, at most]
  Design      \* the choices of the design that are in force; leave one out to see what it is for:
              \*  "arrive-note"   an arrival notes what it goes to before it writes a file, and the next
              \*                  command finishes it from the note, not from the files
              \*  "undo-note"     an undo notes where it goes and from where before it writes a file
              \*  "keep-edits"    an arrival or undo finished from its note records first a file edited
              \*                  since the kill, that is neither what it went from nor what it goes to
              \*  "keep-unstaged" a catching-up that unstages a path the ref changed keeps what was staged
              \*  "staged-refuse" a sync refuses where the ref changed a path that is staged
              \*  "head-first"    a command saves where the workspace stands before the index

L == {1, 2}
None == <<"none">>
V0 == [c |-> <<"i", 0>>, n |-> <<"i", 0>>]
Mark(o, t) == [c |-> <<"M", o.c, t.c>>, n |-> <<"M", o.n, t.n>>]
IsMark(v) == v.c[1] = "M"
Plain(v) == IF IsMark(v) THEN {[c |-> v.c[2], n |-> v.n[2]], [c |-> v.c[3], n |-> v.n[3]]} ELSE {v}

Same(f, g) == \A l \in L : f[l].c = g[l].c
SameCh(a, b) == DOMAIN a = DOMAIN b /\ \A p \in DOMAIN a : Same(a[p], b[p])
Marked(f) == \E l \in L : IsMark(f[l])

VARIABLES
  \* The ref and the way to it.
  hist,      \* <<[key, ch, tree]>>; hist[1] is the commit everyone started on
  landed,    \* {<<sent, position>>}: pushes the server took, for one sent again
  net,       \* pushes sent and not yet taken
  replies,   \* the server's answers, to workspaces that still wait for them
  \* What a workspace keeps on disk.
  seen, chain, disk, index, unsettled, stop, standing, arriving, undoing, unheard,
  \* What a command has in memory: lost when it is killed.
  pc, waiting,
  \* What the invariants follow, and nothing reads.
  edits, commits, stages, kills, wrote, committed, kept, atom, torn

vars == <<hist, landed, net, replies, seen, chain, disk, index, unsettled, stop, standing, arriving, undoing, unheard,
          pc, waiting, edits, commits, stages, kills, wrote, committed, kept, atom, torn>>

Start == [p \in P |-> [l \in L |-> V0]]
NoCh == [p \in {} |-> Start[p]]
Nothing == [p \in P |-> None]

Apply(t, ch) == [p \in P |-> IF p \in DOMAIN ch THEN ch[p] ELSE t[p]]
Diff(a, b) == [p \in {q \in P : ~Same(a[q], b[q])} |-> b[p]]
Pairs(f) == {<<p, f[p]>> : p \in DOMAIN f}
Vals(f) == {f[l] : l \in L}
Tip == Len(hist)
KeyEq(a, b) == a.key = b.key /\ SameCh(a.ch, b.ch)

Merge3(was, o, t) ==
  [l \in L |-> IF o[l].c = t[l].c THEN o[l]
               ELSE IF o[l].c = was[l].c THEN t[l]
               ELSE IF t[l].c = was[l].c THEN o[l]
               ELSE Mark(o[l], t[l])]

HeadTree(s) == IF s.chain = <<>> THEN hist[s.seen].tree ELSE s.chain[Len(s.chain)].tree
IndexTree(s) == [p \in P |-> IF s.index[p] = None THEN HeadTree(s)[p] ELSE s.index[p]]

\* A workspace as it is on disk: what a kill leaves, and what the implementation is compared with.
Snap(w) == [seen |-> seen[w], chain |-> chain[w], disk |-> disk[w], index |-> index[w],
            unsettled |-> unsettled[w], stop |-> stop[w]]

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

Plan(s, tip) ==
  LET common == s.seen
      mine == s.chain
      refs == SubSeq(hist, common + 1, tip)
      i1 == IF Len(mine) >= 1 THEN FirstFrom(refs, mine[1], 1) ELSE 0
      i2 == IF i1 > 0 /\ Len(mine) >= 2 THEN FirstFrom(refs, mine[2], i1 + 1) ELSE 0
      count == IF i1 = 0 THEN 0 ELSE IF i2 = 0 THEN 1 ELSE 2
      ct == hist[common].tree
      tt == hist[tip].tree
      base == HeadTree(s)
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
      count |-> count, unstaged |-> unstaged]

AsSnap(t) == [seen |-> t.seen, chain |-> t.chain, disk |-> t.disk, index |-> t.index,
              unsettled |-> t.unsettled, stop |-> t.stop]

---------------------------------------------------------------------------

Init ==
  /\ hist = <<[key |-> <<"init">>, ch |-> NoCh, tree |-> Start]>>
  /\ landed = {}
  /\ net = {}
  /\ replies = {}
  /\ seen = [w \in W |-> 1]
  /\ chain = [w \in W |-> <<>>]
  /\ disk = [w \in W |-> Start]
  /\ index = [w \in W |-> Nothing]
  /\ unsettled = [w \in W |-> {}]
  /\ stop = [w \in W |-> None]
  /\ standing = [w \in W |-> None]
  /\ arriving = [w \in W |-> None]
  /\ undoing = [w \in W |-> None]
  /\ unheard = [w \in W |-> 0]
  /\ pc = [w \in W |-> None]
  /\ waiting = [w \in W |-> None]
  /\ edits = [w \in W |-> 0]
  /\ commits = [w \in W |-> 0]
  /\ stages = [w \in W |-> 0]
  /\ kills = 0
  /\ wrote = {}
  /\ committed = {}
  /\ kept = [w \in W |-> {}]
  /\ atom = [w \in W |-> None]
  /\ torn = {}

\* No command under way, and no note of one cut short: what an ordinary command needs.
Free(w) == pc[w] = None /\ waiting[w] = None /\ arriving[w] = None /\ undoing[w] = None

\* The server serves one push at a time and a workspace runs one command at a time; a step of a
\* command is one write. Steps of different workspaces interleave.

---------------------------------------------------------------------------
(* What a writer does by hand, with no nv command running in its workspace. *)

Over(n) == UNION {x.over : x \in {y \in wrote : y.n = n}}

Edit(w, p, l) ==
  /\ <<w, p, l>> \in MayWrite
  /\ pc[w] = None
  /\ edits[w] < MaxEdits[w]
  /\ LET n == <<w, edits[w] + 1>>
         old == disk[w][p][l]
         f == [disk[w][p] EXCEPT ![l] = [c |-> n, n |-> n]]
     IN /\ disk' = [disk EXCEPT ![w][p] = f]
        /\ wrote' = wrote \cup {[n |-> n, over |-> {x.n : x \in Plain(old)} \cup UNION {Over(x.n) : x \in Plain(old)}]}
        /\ unsettled' = [unsettled EXCEPT ![w] = IF Marked(f) THEN @ ELSE @ \ {p}]
  /\ edits' = [edits EXCEPT ![w] = @ + 1]
  /\ UNCHANGED <<hist, landed, net, replies, seen, chain, index, stop, standing, arriving, undoing, unheard,
                 pc, waiting, commits, stages, kills, committed, kept, atom, torn>>

---------------------------------------------------------------------------
(* Commands that are one write: refused whole, or done whole.             *)

\* `git add <p>`: refused while a command is cut short.
Stage(w, p) ==
  /\ Free(w)
  /\ stages[w] < MaxStages[w]
  /\ ~Same(disk[w][p], IndexTree(Snap(w))[p])
  /\ index' = [index EXCEPT ![w][p] = IF Same(disk[w][p], HeadTree(Snap(w))[p]) THEN None ELSE disk[w][p]]
  /\ stages' = [stages EXCEPT ![w] = @ + 1]
  /\ UNCHANGED <<hist, landed, net, replies, seen, chain, disk, unsettled, stop, standing, arriving, undoing, unheard,
                 pc, waiting, edits, commits, kills, wrote, committed, kept, atom, torn>>

Record(w, ch) == {<<w, p, l, ch[p][l]>> : p \in DOMAIN ch, l \in L}

\* `git commit` (of what is staged, `all` FALSE) or `git commit -a` / `nv commit` (of the files). At
\* a stop, it completes the commit the stop held files out of: that commit, the settling put in.
\* Refused, changing nothing, where a file holds both versions or a staged one does.
\* Two writes: where the workspace stands, then the index ("head-first"); a kill between leaves
\* an index naming what the commit has, which is no change.
CommitStart(w, all) ==
  /\ Free(w)
  /\ unsettled[w] = {}
  /\ commits[w] < MaxCommits[w]
  /\ LET s == Snap(w)
         t == IF all THEN disk[w] ELSE IndexTree(s)
         below == IF stop[w] # None /\ chain[w] # <<>> /\ chain[w][Len(chain[w])].key = stop[w].key
                  THEN (IF Len(chain[w]) = 1 THEN hist[seen[w]].tree ELSE chain[w][Len(chain[w]) - 1].tree)
                  ELSE HeadTree(s)
         ch == Diff(below, t)
         completes == stop[w] # None /\ chain[w] # <<>> /\ chain[w][Len(chain[w])].key = stop[w].key
         key == IF stop[w] # None THEN stop[w].key ELSE <<w, commits[w] + 1>>
         c == [key |-> key, ch |-> ch, tree |-> t]
         newChain == IF completes THEN [chain[w] EXCEPT ![Len(chain[w])] = c]
                     ELSE IF Len(chain[w]) < 2 THEN Append(chain[w], c) ELSE chain[w]
         goal == [s EXCEPT !.chain = newChain, !.index = Nothing, !.stop = None]
     IN /\ DOMAIN ch # {}
        /\ \A p \in DOMAIN ch : ~Marked(ch[p])
        /\ completes \/ Len(chain[w]) < 2
        /\ pc' = [pc EXCEPT ![w] = [cmd |-> "commit", step |-> 1, goal |-> goal, ch |-> ch]]
        /\ atom' = [atom EXCEPT ![w] = [before |-> s, goal |-> goal, edited |-> {}]]
  /\ commits' = [commits EXCEPT ![w] = @ + 1]
  /\ UNCHANGED <<hist, landed, net, replies, seen, chain, disk, index, unsettled, stop, standing, arriving, undoing, unheard,
                 waiting, edits, stages, kills, wrote, committed, kept, torn>>

CommitStep(w) ==
  /\ pc[w] # None /\ pc[w].cmd = "commit"
  /\ LET g == pc[w].goal
         first == IF "head-first" \in Design THEN 1 ELSE 2
     IN IF pc[w].step = first
        THEN /\ chain' = [chain EXCEPT ![w] = g.chain]
             /\ stop' = [stop EXCEPT ![w] = g.stop]
             \* The commit is made when it is where the workspace stands.
             /\ committed' = committed \cup Record(w, pc[w].ch)
             /\ UNCHANGED index
        ELSE /\ index' = [index EXCEPT ![w] = g.index]
             /\ UNCHANGED <<chain, stop, committed>>
  /\ pc' = [pc EXCEPT ![w] = IF @.step = 2 THEN None ELSE [@ EXCEPT !.step = 2]]
  /\ atom' = [atom EXCEPT ![w] = IF pc[w].step = 2 THEN None ELSE @]
  /\ UNCHANGED <<hist, landed, net, replies, seen, disk, unsettled, standing, arriving, undoing, unheard,
                 waiting, edits, commits, stages, kills, wrote, kept, torn>>

---------------------------------------------------------------------------
(* An arrival: a sync, or the catching-up of a push that landed on a newer *)
(* tip. Worked out whole; then, with "arrive-note", noted; then a file at a *)
(* time; then where the workspace stands, the index, the stop; then the    *)
(* note removed. Finished, after a kill, from the note.                    *)

\* What `before-sync` goes back to: the workspace as it was, and what it will have published.
Standing(s, goal) == [was |-> s, left |-> goal.chain]

ArriveBegin(w, tip, why) ==
  LET s == Snap(w)
      g == Plan(s, tip)
  IN /\ pc' = [pc EXCEPT ![w] = [cmd |-> "arrive", step |-> IF "arrive-note" \in Design THEN 0 ELSE 1,
                                  goal |-> AsSnap(g), from |-> s, todo |-> P, why |-> why,
                                  count |-> g.count, unstaged |-> g.unstaged]]
     /\ atom' = [atom EXCEPT ![w] = [before |-> s, goal |-> AsSnap(g), edited |-> {}]]

\* `nv sync` / `git pull --rebase`: refused at a stop, over a file with both versions, and (with
\* "staged-refuse") where the ref changed a staged path.
Sync(w) ==
  /\ Free(w)
  /\ unsettled[w] = {} /\ stop[w] = None
  /\ Tip > seen[w]
  /\ "staged-refuse" \in Design => Plan(Snap(w), Tip).unstaged = {}
  /\ ArriveBegin(w, Tip, "sync")
  /\ UNCHANGED <<hist, landed, net, replies, seen, chain, disk, index, unsettled, stop, standing, arriving, undoing, unheard,
                 waiting, edits, commits, stages, kills, wrote, committed, kept, torn>>

\* The next command finds an arrival cut short and finishes it from what was noted. With
\* "keep-edits", a file edited since, which is neither what the arrival went from nor where it goes,
\* is recorded first.
ArriveResume(w) ==
  /\ pc[w] = None /\ waiting[w] = None /\ undoing[w] = None
  /\ arriving[w] # None
  /\ LET a == arriving[w]
         edited == {p \in P : ~Same(disk[w][p], a.from.disk[p]) /\ ~Same(disk[w][p], a.goal.disk[p])}
     IN /\ pc' = [pc EXCEPT ![w] = [a EXCEPT !.step = 1, !.todo = P]]
        /\ kept' = IF "keep-edits" \in Design
                   THEN [kept EXCEPT ![w] = @ \cup UNION {UNION {Plain(v) : v \in Vals(disk[w][p])} : p \in edited}]
                   ELSE kept
  /\ UNCHANGED <<hist, landed, net, replies, seen, chain, disk, index, unsettled, stop, standing, arriving, undoing, unheard,
                 waiting, edits, commits, stages, kills, wrote, committed, atom, torn>>

ArriveStep(w) ==
  /\ pc[w] # None /\ pc[w].cmd = "arrive"
  /\ LET a == pc[w]
         g == a.goal
     IN \/ /\ a.step = 0
           /\ arriving' = [arriving EXCEPT ![w] = [a EXCEPT !.step = 1]]
           /\ pc' = [pc EXCEPT ![w] = [a EXCEPT !.step = 1]]
           /\ UNCHANGED <<seen, chain, disk, index, unsettled, stop, standing, unheard, kept>>
        \/ /\ a.step = 1 /\ a.todo # {}
           /\ \E p \in a.todo :
                /\ disk' = [disk EXCEPT ![w][p] = g.disk[p]]
                /\ pc' = [pc EXCEPT ![w] = [a EXCEPT !.todo = @ \ {p}]]
           /\ UNCHANGED <<arriving, seen, chain, index, unsettled, stop, standing, unheard, kept>>
        \/ /\ a.step = 1 /\ a.todo = {}
           \* Where it stands, what it may go back to, and what is no longer unheard.
           /\ seen' = [seen EXCEPT ![w] = g.seen]
           /\ chain' = [chain EXCEPT ![w] = g.chain]
           /\ unsettled' = [unsettled EXCEPT ![w] = g.unsettled]
           /\ stop' = [stop EXCEPT ![w] = g.stop]
           /\ standing' = [standing EXCEPT ![w] = IF a.why = "sync" THEN Standing(a.from, g) ELSE None]
           /\ unheard' = [unheard EXCEPT ![w] = IF @ > 0 /\ a.count >= @ THEN 0 ELSE @]
           /\ pc' = [pc EXCEPT ![w] = [a EXCEPT !.step = 2]]
           /\ UNCHANGED <<arriving, disk, index, kept>>
        \/ /\ a.step = 2
           \* The index; what is unstaged, kept ("keep-unstaged").
           /\ index' = [index EXCEPT ![w] = g.index]
           /\ kept' = IF "keep-unstaged" \in Design
                      THEN [kept EXCEPT ![w] = @ \cup UNION {UNION {Plain(v) : v \in Vals(a.from.index[p])} : p \in a.unstaged}]
                      ELSE kept
           /\ pc' = [pc EXCEPT ![w] = [a EXCEPT !.step = 3]]
           /\ UNCHANGED <<arriving, seen, chain, disk, unsettled, stop, standing, unheard>>
        \/ /\ a.step = 3
           /\ arriving' = [arriving EXCEPT ![w] = None]
           /\ pc' = [pc EXCEPT ![w] = None]
           /\ UNCHANGED <<seen, chain, disk, index, unsettled, stop, standing, unheard, kept>>
  /\ atom' = [atom EXCEPT ![w] = IF pc[w].step = 3 THEN None ELSE @]
  /\ UNCHANGED <<hist, landed, net, replies, undoing, waiting, edits, commits, stages, kills, wrote, committed, torn>>

---------------------------------------------------------------------------
(* `nv restore <dir> before-sync` / `git rebase --abort`: the workspace as *)
(* it was before the last catching-up, refused if it committed since. What *)
(* is on disk is recorded first; then, with "undo-note", the note; then a  *)
(* file at a time; then the rest; then the note removed.                   *)

UndoBegin(w) ==
  /\ Free(w)
  /\ standing[w] # None
  /\ chain[w] = standing[w].left
  /\ unheard[w] = 0
  /\ LET s == Snap(w)
         g == [standing[w].was EXCEPT !.unsettled = {}, !.stop = None]
     IN /\ kept' = [kept EXCEPT ![w] = @ \cup UNION {UNION {Plain(v) : v \in Vals(disk[w][p])} : p \in P}
                                          \cup UNION {UNION {Plain(v) : v \in Vals(index[w][p])} : p \in {q \in P : index[w][q] # None}}]
        /\ pc' = [pc EXCEPT ![w] = [cmd |-> "undo", step |-> IF "undo-note" \in Design THEN 0 ELSE 1,
                                     goal |-> g, from |-> s, todo |-> P]]
        /\ atom' = [atom EXCEPT ![w] = [before |-> s, goal |-> g, edited |-> {}]]
  /\ UNCHANGED <<hist, landed, net, replies, seen, chain, disk, index, unsettled, stop, standing, arriving, undoing, unheard,
                 waiting, edits, commits, stages, kills, wrote, committed, torn>>

UndoResume(w) ==
  /\ pc[w] = None /\ waiting[w] = None /\ arriving[w] = None
  /\ undoing[w] # None
  /\ LET u == undoing[w]
         edited == {p \in P : ~Same(disk[w][p], u.from.disk[p]) /\ ~Same(disk[w][p], u.goal.disk[p])}
     IN /\ pc' = [pc EXCEPT ![w] = [u EXCEPT !.step = 1, !.todo = P]]
        /\ kept' = IF "keep-edits" \in Design
                   THEN [kept EXCEPT ![w] = @ \cup UNION {UNION {Plain(v) : v \in Vals(disk[w][p])} : p \in edited}]
                   ELSE kept
  /\ UNCHANGED <<hist, landed, net, replies, seen, chain, disk, index, unsettled, stop, standing, arriving, undoing, unheard,
                 waiting, edits, commits, stages, kills, wrote, committed, atom, torn>>

UndoStep(w) ==
  /\ pc[w] # None /\ pc[w].cmd = "undo"
  /\ LET u == pc[w]
         g == u.goal
     IN \/ /\ u.step = 0
           /\ undoing' = [undoing EXCEPT ![w] = [u EXCEPT !.step = 1]]
           /\ pc' = [pc EXCEPT ![w] = [u EXCEPT !.step = 1]]
           /\ UNCHANGED <<seen, chain, disk, index, unsettled, stop, standing>>
        \/ /\ u.step = 1 /\ u.todo # {}
           /\ \E p \in u.todo :
                /\ disk' = [disk EXCEPT ![w][p] = g.disk[p]]
                /\ pc' = [pc EXCEPT ![w] = [u EXCEPT !.todo = @ \ {p}]]
           /\ UNCHANGED <<undoing, seen, chain, index, unsettled, stop, standing>>
        \/ /\ u.step = 1 /\ u.todo = {}
           /\ seen' = [seen EXCEPT ![w] = g.seen]
           /\ chain' = [chain EXCEPT ![w] = g.chain]
           /\ unsettled' = [unsettled EXCEPT ![w] = {}]
           /\ stop' = [stop EXCEPT ![w] = None]
           /\ pc' = [pc EXCEPT ![w] = [u EXCEPT !.step = 2]]
           /\ UNCHANGED <<undoing, disk, index, standing>>
        \/ /\ u.step = 2
           /\ index' = [index EXCEPT ![w] = g.index]
           /\ standing' = [standing EXCEPT ![w] = None]
           /\ pc' = [pc EXCEPT ![w] = [u EXCEPT !.step = 3]]
           /\ UNCHANGED <<undoing, seen, chain, disk, unsettled, stop>>
        \/ /\ u.step = 3
           /\ undoing' = [undoing EXCEPT ![w] = None]
           /\ pc' = [pc EXCEPT ![w] = None]
           /\ UNCHANGED <<seen, chain, disk, index, unsettled, stop, standing>>
  /\ atom' = [atom EXCEPT ![w] = IF pc[w].step = 3 THEN None ELSE @]
  /\ UNCHANGED <<hist, landed, net, replies, arriving, unheard, waiting, edits, commits, stages, kills, wrote, committed, kept, torn>>

---------------------------------------------------------------------------
(* Pushing.                                                                *)

\* `nv push` / `git push`: refused at a stop and over a file with both versions. The note that a
\* push may land unheard is written before it is sent.
Push(w) ==
  /\ Free(w)
  /\ unsettled[w] = {} /\ stop[w] = None
  /\ chain[w] # <<>>
  /\ LET sent == <<chain[w], seen[w]>>
     IN /\ net' = net \cup {[w |-> w, chain |-> chain[w], base |-> seen[w], sent |-> sent]}
        /\ waiting' = [waiting EXCEPT ![w] = sent]
  /\ unheard' = [unheard EXCEPT ![w] = Len(chain[w])]
  /\ standing' = [standing EXCEPT ![w] = None]
  /\ UNCHANGED <<hist, landed, replies, seen, chain, disk, index, unsettled, stop, arriving, undoing,
                 pc, edits, commits, stages, kills, wrote, committed, kept, atom, torn>>

Answer(r, status, pos) ==
  replies' = IF waiting[r.w] = r.sent THEN replies \cup {[w |-> r.w, sent |-> r.sent, status |-> status, pos |-> pos]} ELSE replies

Serve(r) ==
  /\ r \in net
  /\ net' = net \ {r}
  /\ IF \E x \in landed : x[1] = r.sent
     THEN /\ Answer(r, "ok", (CHOOSE x \in landed : x[1] = r.sent)[2])
          /\ UNCHANGED <<hist, landed>>
     ELSE LET clash == {p \in UNION {DOMAIN r.chain[k].ch : k \in 1..Len(r.chain)} :
                          \E i \in (r.base + 1)..Tip : p \in DOMAIN hist[i].ch}
          IN IF r.base # Tip /\ clash # {}
             THEN /\ Answer(r, "conflict", Tip)
                  /\ UNCHANGED <<hist, landed>>
             ELSE LET n == Len(r.chain)
                      t1 == Apply(hist[Tip].tree, r.chain[1].ch)
                      c1 == [key |-> r.chain[1].key, ch |-> r.chain[1].ch, tree |-> t1]
                      new == IF n = 1 THEN <<c1>>
                             ELSE <<c1, [key |-> r.chain[2].key, ch |-> r.chain[2].ch, tree |-> Apply(t1, r.chain[2].ch)]>>
                  IN /\ Len(hist) + n <= MaxHist
                     /\ hist' = hist \o new
                     /\ landed' = landed \cup {<<r.sent, Len(hist) + n>>}
                     /\ Answer(r, "ok", Len(hist) + n)
  /\ UNCHANGED <<seen, chain, disk, index, unsettled, stop, standing, arriving, undoing, unheard,
                 pc, waiting, edits, commits, stages, kills, wrote, committed, kept, atom, torn>>

\* The answer: landed, and the workspace catches up to where it landed; refused, and nothing changes
\* but that the push is heard.
Hear(w) ==
  /\ pc[w] = None
  /\ \E r \in replies :
       /\ r.w = w /\ r.sent = waiting[w]
       /\ replies' = replies \ {r}
       /\ waiting' = [waiting EXCEPT ![w] = None]
       /\ IF r.status = "ok"
          THEN /\ ArriveBegin(w, r.pos, "push")
               /\ UNCHANGED unheard
          ELSE /\ unheard' = [unheard EXCEPT ![w] = 0]
               /\ UNCHANGED <<pc, atom>>
  /\ UNCHANGED <<hist, landed, net, seen, chain, disk, index, unsettled, stop, standing, arriving, undoing,
                 edits, commits, stages, kills, wrote, committed, kept, torn>>

---------------------------------------------------------------------------
(* A kill: whatever the command had in memory is gone; what it wrote stays. *)

\* Two states of a workspace alike: the index compared by the tree it says a commit would have,
\* as an entry naming what the commit it stands on has is no entry.
SameAs(s, t) ==
  /\ s.seen = t.seen /\ s.chain = t.chain /\ s.unsettled = t.unsettled /\ s.stop = t.stop
  /\ \A p \in P : Same(IndexTree(s)[p], IndexTree(t)[p]) /\ Same(s.disk[p], t.disk[p])

\* Killed with no note to finish it from, a command leaves what was or what was meant: noted in
\* `torn` where it does not.
Kill(w) ==
  /\ kills < MaxKills
  /\ pc[w] # None \/ waiting[w] # None
  /\ pc' = [pc EXCEPT ![w] = None]
  /\ waiting' = [waiting EXCEPT ![w] = None]
  /\ replies' = {r \in replies : r.w # w}
  /\ kills' = kills + 1
  /\ torn' = IF /\ atom[w] # None /\ arriving[w] = None /\ undoing[w] = None
                /\ ~SameAs(Snap(w), atom[w].before) /\ ~SameAs(Snap(w), atom[w].goal)
             THEN torn \cup {w} ELSE torn
  /\ atom' = [atom EXCEPT ![w] = None]
  /\ UNCHANGED <<hist, landed, net, seen, chain, disk, index, unsettled, stop, standing, arriving, undoing, unheard,
                 edits, commits, stages, wrote, committed, kept, torn>>

Next ==
  \/ \E w \in W, p \in P, l \in L : Edit(w, p, l)
  \/ \E w \in W, p \in P : Stage(w, p)
  \/ \E w \in W : \/ CommitStart(w, TRUE) \/ CommitStart(w, FALSE) \/ CommitStep(w)
                  \/ Sync(w) \/ ArriveResume(w) \/ ArriveStep(w)
                  \/ UndoBegin(w) \/ UndoResume(w) \/ UndoStep(w)
                  \/ Push(w) \/ Hear(w) \/ Kill(w)
  \/ \E r \in net : Serve(r)

Spec == Init /\ [][Next]_vars

---------------------------------------------------------------------------
(* What must hold.                                                         *)

\* A line the ref changes is changed by someone who saw what it replaces.
NoLostUpdate ==
  \A i \in 2..Len(hist) : \A p \in P, l \in L :
    LET old == hist[i - 1].tree[p][l]
        new == hist[i].tree[p][l]
    IN old.c # new.c => old.n \in Over(new.n)

\* Nothing reaches the ref that was not committed, and no file with both versions.
OnlyCommitted ==
  \A p \in P, l \in L :
    LET v == hist[Tip].tree[p][l]
    IN v = V0 \/ \E x \in committed : x[4].n = v.n

\* A committed write wins over what its writer saw it replace, unless the commit is still with its
\* writer (its files, its index, what it has not pushed, what it set aside) or someone who saw it
\* replaced it in turn.
CommittedWins ==
  \A p \in P, l \in L : \A x \in committed :
    LET v == hist[Tip].tree[p][l]
        w == x[1]  u == x[4]
        holds(f) == \E y \in Plain(f[l]) : y.c = u.c
    IN (x[2] = p /\ x[3] = l /\ u.c # v.c /\ v.n \in Over(u.n)) =>
         \/ holds(disk[w][p])
         \/ index[w][p] # None /\ holds(index[w][p])
         \/ \E k \in 1..Len(chain[w]) : holds(chain[w][k].tree[p])
         \/ \E y \in kept[w] : y.n = u.n
         \/ \E y \in wrote : u.n \in y.over

\* A catching-up never leaves a writer its own two versions of a line.
NoConflictWithSelf ==
  \A w \in W, p \in P, l \in L :
    LET v == disk[w][p][l]
    IN IsMark(v) => v.n[2][1] # v.n[3][1]

\* A push lands once.
LandsOnce ==
  \A i, j \in 2..Len(hist) : i < j => ~KeyEq(hist[i], hist[j])

\* Killed with no note to finish it from, a command left what was or what was meant.
WhatWasOrWhatWasMeant == torn = {}

\* No write is lost: each is in the workspace (its files, its index, what it has not pushed), in a
\* commit, kept under an id, or replaced by its writer, or by someone who saw it.
NoWriteLost ==
  \A x \in wrote :
    LET w == x.n[1]
        here(f) == \E l \in L : \E y \in Plain(f[l]) : y.n = x.n
    IN \/ \E p \in P : here(disk[w][p])
       \/ \E p \in P : index[w][p] # None /\ here(index[w][p])
       \/ \E k \in 1..Len(chain[w]) : \E p \in P : here(chain[w][k].tree[p])
       \/ \E c \in committed : c[4].n = x.n
       \/ \E y \in kept[w] : y.n = x.n
       \/ \E y \in wrote : x.n \in y.over
=============================================================================
