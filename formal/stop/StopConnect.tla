---------------------------- MODULE StopConnect ----------------------------
(***************************************************************************)
(* The design of `Stop.tla` as nv commands, for the implementation to be   *)
(* held to: each step is one command run in one workspace (`a`), or a      *)
(* commit another writer pushes; `act` is the command, and `obs` what the  *)
(* workspace and the ref are to be after it. A command may be killed at a  *)
(* named point (`die`), as `NV_DIE_AT` makes nv kill itself there; the     *)
(* next command finishes what it left, as `Stop.tla` says. A command that  *)
(* is refused leaves everything as it was, and says so.                    *)
(*                                                                         *)
(* It shares with `Stop.tla` where a catching-up goes (`StopCore.tla`),    *)
(* and keeps nothing of what that model's invariants follow: it is the     *)
(* oracle, small enough to be walked whole.                                *)
(***************************************************************************)
EXTENDS StopCore

CONSTANTS
  MaxEdits,   \* lines `a` writes, at most
  MaxOthers,  \* commits the other writer pushes, at most
  EditLines,  \* the lines `a` writes
  OtherLines, \* the lines the other writer writes
  Dies        \* the points a command may be killed at

VARIABLES
  hist,      \* the ref
  ws,        \* `a` on disk: [seen, chain, disk, index, unsettled, stop]
  standing,  \* what `before-sync` goes back to, or None
  arriving,  \* the note of an arrival cut short, or None
  undoing,   \* the note of an undo cut short, or None
  unheard,   \* commits a push not heard back from carried
  edits,     \* lines `a` wrote
  others,    \* commits the other writer pushed
  act, obs

vars == <<hist, ws, standing, arriving, undoing, unheard, edits, others, act, obs>>

F == CHOOSE p \in P : TRUE
Tip == Len(hist)
HeadOf(s) == HeadTreeIn(hist, s)
Indexed(s) == IndexTreeIn(hist, s)

\* What nv is to show (whether a command was refused is told by what did not change): the file on disk, what a commit of the index would hold, how many commits
\* are not pushed and what the last holds, whether a file holds both versions, whether the
\* workspace is at a stop, which note is left, and the file on the ref.
Content(f) == <<f[1].c, f[2].c>>
Show(result, h, s, ar, un) ==
  [disk |-> Content(s.disk[F]),
   staged |-> Content(IndexTreeIn(h, s)[F]),
   \* The commit a stop completes is one: nv keeps it on the chain without the files held out.
   commits |-> s.kept,
   head |-> Content(HeadTreeIn(h, s)[F]),
   \* As nv says when asked: a file listed that no longer holds both versions is settled.
   unsettled |-> \E q \in s.unsettled : Marked(s.disk[q]),
   stopped |-> s.stop # None,
   noted |-> IF ar # None THEN "arrive" ELSE IF un # None THEN "undo" ELSE "none",
   ref |-> Content(h[Len(h)].tree[F])]

Start1 == [seen |-> 1, chain |-> <<>>, disk |-> Start, index |-> Nothing, unsettled |-> {}, stop |-> None, kept |-> 0]

\* Where a catching-up goes, with how many commits of its own nv keeps there (`kept`).
Arrived(p) == [seen |-> p.seen, chain |-> p.chain, disk |-> p.disk, index |-> p.index,
               unsettled |-> p.unsettled, stop |-> p.stop, kept |-> p.kept]

Init ==
  /\ hist = <<[key |-> <<"init">>, ch |-> NoCh, tree |-> Start]>>
  /\ ws = Start1
  /\ standing = None
  /\ arriving = None
  /\ undoing = None
  /\ unheard = 0
  /\ edits = 0
  /\ others = 0
  /\ act = <<"start">>
  /\ obs = Show("ok", hist, Start1, None, None)

\* A command refused: nothing changes, and it says so.
Refused(command) ==
  /\ act' = command
  /\ obs' = Show("refused", hist, ws, arriving, undoing)
  /\ UNCHANGED <<hist, ws, standing, arriving, undoing, unheard, edits, others>>

Done(command, s, ar, un) ==
  /\ act' = command
  /\ obs' = Show("ok", hist, s, ar, un)

\* The same, where the ref moved to `h`.
DoneOn(command, h, s, ar, un) ==
  /\ act' = command
  /\ obs' = Show("ok", h, s, ar, un)

---------------------------------------------------------------------------

\* A line written by hand. Settled where it no longer holds both versions.
Edit(l) ==
  /\ edits < MaxEdits
  /\ LET n == <<"a", edits + 1>>
         f == [ws.disk[F] EXCEPT ![l] = [c |-> n, n |-> n]]
         s == [ws EXCEPT !.disk[F] = f, !.unsettled = IF Marked(f) THEN @ ELSE @ \ {F}]
     IN /\ ws' = s
        /\ Done(<<"edit", l>>, s, arriving, undoing)
  /\ edits' = edits + 1
  /\ UNCHANGED <<hist, standing, arriving, undoing, unheard, others>>

\* Another writer pushes a commit that changes line `l`, on the tip.
Other(l) ==
  /\ others < MaxOthers
  /\ LET n == <<"b", others + 1>>
         t == [hist[Tip].tree EXCEPT ![F][l] = [c |-> n, n |-> n]]
         ch == [p \in {F} |-> t[p]]
     IN hist' = Append(hist, [key |-> <<"b", others + 1>>, ch |-> ch, tree |-> t])
  /\ others' = others + 1
  /\ act' = <<"other", l>>
  /\ obs' = Show("ok", hist', ws, arriving, undoing)
  /\ UNCHANGED <<ws, standing, arriving, undoing, unheard, edits>>

Cut == arriving # None \/ undoing # None

\* `git add`.
Add ==
  IF Cut THEN Refused(<<"add">>)
  ELSE LET s == [ws EXCEPT !.index[F] = IF Same(ws.disk[F], HeadOf(ws)[F]) THEN None ELSE ws.disk[F]]
       IN /\ ws' = s
          /\ Done(<<"add">>, s, arriving, undoing)
          /\ UNCHANGED <<hist, standing, arriving, undoing, unheard, edits, others>>

\* `git commit -a` (`all`) or `git commit`. At a stop, it completes the commit the stop held a file out of.
Commit(all) ==
  LET t == IF all THEN ws.disk ELSE Indexed(ws)
      completes == ws.stop # None /\ ws.chain # <<>> /\ ws.chain[Len(ws.chain)].key = ws.stop.key
      below == IF completes THEN (IF Len(ws.chain) = 1 THEN hist[ws.seen].tree ELSE ws.chain[Len(ws.chain) - 1].tree)
               ELSE HeadOf(ws)
      ch == Diff(below, t)
      key == IF ws.stop # None THEN ws.stop.key ELSE <<"a", edits>>
      c == [key |-> key, ch |-> ch, tree |-> t]
      chain2 == IF completes THEN [ws.chain EXCEPT ![Len(ws.chain)] = c] ELSE Append(ws.chain, c)
      \* Completing what a stop held is no commit more; any other is one.
      s == [ws EXCEPT !.chain = chain2, !.index = Nothing, !.stop = None, !.kept = IF ws.stop # None THEN @ ELSE @ + 1]
  IN IF Cut \/ ws.unsettled # {} \/ DOMAIN ch = {} \/ (\E p \in DOMAIN ch : Marked(ch[p])) \/ (~completes /\ Len(ws.chain) >= 2)
     THEN Refused(<<"commit", all>>)
     ELSE /\ ws' = s
          /\ Done(<<"commit", all>>, s, arriving, undoing)
          /\ UNCHANGED <<hist, standing, arriving, undoing, unheard, edits, others>>

---------------------------------------------------------------------------
(* An arrival, cut short at `die`: "noted" (the note written, nothing else), "written" (the files *)
(* too), "head" (where the workspace stands and the index too: all but the removal of the note), *)
(* or "none" (done).                                                                            *)

ArriveTo(command, g, from, rec, heard, wrote, die) ==
  LET written == [ws EXCEPT !.disk = g.disk]
      head == g
      \* Whether it has written files (nv notes each as it writes it): finished after a kill, a file
      \* it wrote is done, or the writer's on top of what arrived.
      note == [goal |-> g, from |-> from, rec |-> rec, heard |-> heard, wrote |-> wrote \/ die # "noted"]
      \* A push not heard back from is known of once it is found on the ref, and not before.
      un == IF heard THEN 0 ELSE unheard
  IN CASE die = "noted" ->
            /\ arriving' = note /\ UNCHANGED <<ws, standing, unheard>>
            /\ Done(command, ws, note, undoing)
       [] die = "written" ->
            /\ arriving' = note /\ ws' = written /\ UNCHANGED <<standing, unheard>>
            /\ Done(command, written, note, undoing)
       [] die = "head" ->
            /\ arriving' = note /\ ws' = head
            /\ standing' = [was |-> from, left |-> g.chain]
            /\ UNCHANGED unheard
            /\ Done(command, head, note, undoing)
       [] OTHER ->
            /\ arriving' = None /\ ws' = g
            /\ standing' = [was |-> from, left |-> g.chain]
            /\ unheard' = un
            /\ Done(command, g, None, undoing)

\* An arrival cut short, finished from its note: a file written since the kill (neither what the
\* workspace had recorded, `rec`, nor what the arrival writes, `g`) is the writer's, recorded first
\* as its own, and the arrival is worked out again on top of it to where the note goes; a file that
\* is either is the arrival's (nv's rule: the writer's line never written over, and never taken
\* for a settling of markers that may never have been written).
EditedSince(g, rec) == {p \in P : ~Same(ws.disk[p], rec.disk[p]) /\ ~Same(ws.disk[p], g.disk[p])}
Recorded(g, rec) == [rec EXCEPT !.disk = [p \in P |-> IF p \in EditedSince(g, rec) THEN ws.disk[p] ELSE rec.disk[p]]]
\* Once the arrival has written its files, a file edited since stands as the writer's, on top of
\* what arrived: never worked out again (nv: what it wrote is noted as it is written).
Resumed(g, rec, wrote) ==
  IF wrote THEN [g EXCEPT !.disk = [p \in P |-> IF Same(ws.disk[p], g.disk[p]) THEN g.disk[p] ELSE ws.disk[p]]]
  ELSE IF EditedSince(g, rec) = {} THEN g ELSE Arrived(PlanIn(hist, Recorded(g, rec), g.seen))

\* An arrival cut short once the workspace stood where it went (and the index was written): the
\* note is all that is left of it, and finishing it is removing that.
Stood == arriving # None /\ ws.seen = arriving.goal.seen /\ ws.chain = arriving.goal.chain

\* An arrival cut short, finished from its note (`s1`, where it went from `from`), and then the
\* sync that finished it going on to the ref's tip, as any sync, unless the arrival left it where
\* a sync would refuse (nv: `resume`, then the sync).
Continue(command, s1, from, heard) ==
  LET q == PlanIn(hist, s1, Tip)
      un == IF heard \/ q.count > 0 THEN 0 ELSE unheard
  IN /\ arriving' = None
     /\ IF Tip = s1.seen \/ s1.stop # None \/ s1.unsettled # {} \/ q.unstaged # {}
        THEN /\ ws' = s1 /\ standing' = [was |-> from, left |-> s1.chain]
             /\ unheard' = IF heard THEN 0 ELSE unheard
             /\ Done(command, s1, None, undoing)
        ELSE /\ ws' = Arrived(q) /\ standing' = [was |-> s1, left |-> q.chain]
             /\ unheard' = un
             /\ Done(command, Arrived(q), None, undoing)

\* `git pull --rebase`: refused at a stop, over a file with both versions, where the ref changed a
\* staged path, while an undo is cut short. With an arrival cut short, it finishes that, from the note.
Sync(die) ==
  LET command == <<"sync", die>>
      p == PlanIn(hist, ws, Tip)
  IN IF undoing # None THEN Refused(command)
     \* Cut short once it stood where it went: the note is all that is left of it, removed, and the
     \* sync goes on from there as any sync (nv: `resume`, then the sync).
     ELSE IF Stood /\ (ws.stop # None \/ ws.unsettled # {} \/ p.unstaged # {} \/ Tip = ws.seen)
     THEN /\ arriving' = None /\ Done(command, ws, None, undoing)
          /\ unheard' = IF arriving.heard THEN 0 ELSE unheard
          /\ UNCHANGED <<hist, ws, standing, undoing, edits, others>>
     ELSE IF Stood
     THEN /\ ArriveTo(command, Arrived(p), ws, ws, arriving.heard \/ p.count > 0, FALSE, die)
          /\ UNCHANGED <<hist, undoing, edits, others>>
     ELSE IF arriving # None /\ die = "none"
     THEN /\ Continue(command, Resumed(arriving.goal, arriving.rec, arriving.wrote), arriving.from, arriving.heard)
          /\ UNCHANGED <<hist, undoing, edits, others>>
     ELSE IF arriving # None
     THEN /\ ArriveTo(command, Resumed(arriving.goal, arriving.rec, arriving.wrote), arriving.from, Recorded(arriving.goal, arriving.rec), arriving.heard, arriving.wrote, die)
          /\ UNCHANGED <<hist, undoing, edits, others>>
     ELSE IF ws.stop # None \/ ws.unsettled # {} \/ p.unstaged # {}
     THEN Refused(command)
     \* What the ref took since is this workspace's own push, not heard back from: the workspace
     \* learns where it stands, and nothing is written (nv: no arrival, and nothing to kill).
     ELSE IF ws.chain # <<>> /\ p.count = Len(ws.chain) /\ Tip - ws.seen = p.count
     THEN LET s == [ws EXCEPT !.seen = Tip, !.chain = <<>>, !.kept = 0]
          IN /\ ws' = s /\ unheard' = 0 /\ Done(command, s, arriving, undoing)
             /\ UNCHANGED <<hist, standing, arriving, undoing, edits, others>>
     \* Nothing new on the ref: nothing to do, which is no refusal.
     ELSE IF Tip = ws.seen
     THEN /\ act' = command /\ obs' = Show("ok", hist, ws, arriving, undoing)
          /\ UNCHANGED <<hist, ws, standing, arriving, undoing, unheard, edits, others>>
     ELSE /\ ArriveTo(command, Arrived(p), ws, ws, p.count > 0, FALSE, die)
          /\ UNCHANGED <<hist, undoing, edits, others>>

\* `git rebase --abort`: refused but where a catching-up left something waiting (a stop, or a file
\* with both versions), nothing was committed since and no push is unheard of; with an undo cut
\* short, it finishes that, from the note.
UndoTo(command, cur, g, from, die) ==
  LET written == [cur EXCEPT !.disk = g.disk]
      \* nv's "head" of an undo is before what was staged is put back.
      head == [g EXCEPT !.index = cur.index]
      note == [goal |-> g, from |-> from]
  IN CASE die = "noted" ->
            /\ undoing' = note /\ ws' = cur /\ UNCHANGED standing
            /\ Done(command, cur, arriving, note)
       [] die = "written" ->
            /\ undoing' = note /\ ws' = written /\ UNCHANGED standing
            /\ Done(command, written, arriving, note)
       [] die = "head" ->
            /\ undoing' = note /\ ws' = head /\ UNCHANGED standing
            /\ Done(command, head, arriving, note)
       [] OTHER ->
            /\ undoing' = None /\ ws' = g /\ standing' = None
            /\ Done(command, g, arriving, None)

Abort(die) ==
  LET command == <<"abort", die>>
  IN IF arriving # None THEN Refused(command)
     ELSE IF undoing # None
     \* nv reads which files are still to be settled first, and a file that no longer holds both
     \* versions is not (the undo wrote some of them back before it was killed).
     THEN /\ UndoTo(command, [ws EXCEPT !.unsettled = {q \in @ : Marked(ws.disk[q])}], undoing.goal, undoing.from, die)
          /\ UNCHANGED <<hist, arriving, unheard, edits, others>>
     ELSE IF standing = None \/ ws.chain # standing.left \/ unheard > 0 \/ (ws.stop = None /\ ws.unsettled = {})
     THEN Refused(command)
     ELSE /\ UndoTo(command, ws, [standing.was EXCEPT !.unsettled = {}, !.stop = None], ws, die)
          /\ UNCHANGED <<hist, arriving, unheard, edits, others>>

---------------------------------------------------------------------------

\* `git push`: refused at a stop, over a file with both versions, while an undo is cut short, and
\* where the ref moved on (the file is the one path, and the other writer's commits change it). An
\* arrival cut short is finished first, from its note, as the next command that moves the workspace
\* finishes it (nv found this: the model refused, which loses nothing either). With nothing to push,
\* nothing more is done. With "unheard", killed after it landed and before it heard.
PushFrom(command, die, s0, st0) ==
  LET n == Len(s0.chain)
      t1 == Apply(hist[Tip].tree, s0.chain[1].ch)
      c1 == [key |-> s0.chain[1].key, ch |-> s0.chain[1].ch, tree |-> t1]
      new == IF n = 1 THEN <<c1>> ELSE <<c1, [key |-> s0.chain[2].key, ch |-> s0.chain[2].ch, tree |-> Apply(t1, s0.chain[2].ch)]>>
  IN /\ hist' = hist \o new
     /\ arriving' = None
     /\ IF die = "unheard"
        THEN /\ unheard' = n /\ standing' = None /\ ws' = s0
             /\ DoneOn(command, hist \o new, s0, None, undoing)
        ELSE LET s == [s0 EXCEPT !.seen = Tip + n, !.chain = <<>>, !.kept = 0]
             IN /\ ws' = s /\ standing' = None /\ unheard' = 0
                /\ DoneOn(command, hist \o new, s, None, undoing)

\* A push not heard back from, of commits the ref has (as they were, or rebased).
OwnAt == IF ws.chain = <<>> THEN 0 ELSE FirstFrom(SubSeq(hist, ws.seen + 1, Tip), ws.chain[Len(ws.chain)], 1)
Landed == unheard > 0 /\ arriving = None /\ ws.stop = None /\ ws.unsettled = {} /\ ws.chain # <<>>
          /\ PlanIn(hist, ws, Tip).count = Len(ws.chain)
AsIs == OwnAt > 0 /\ \A q \in P : Same(hist[ws.seen + OwnAt].tree[q], ws.chain[Len(ws.chain)].tree[q])

\* A push not heard back from of two commits, of which the ref has the first as it was sent and
\* not the second.
FirstAt == IF Len(ws.chain) < 2 THEN 0 ELSE FirstFrom(SubSeq(hist, ws.seen + 1, Tip), ws.chain[1], 1)
Partly == unheard > 0 /\ arriving = None /\ ws.stop = None /\ ws.unsettled = {} /\ Len(ws.chain) = 2
          /\ FirstAt > 0 /\ PlanIn(hist, ws, Tip).count = 1
          /\ \A q \in P : Same(hist[ws.seen + FirstAt].tree[q], ws.chain[1].tree[q])
PartLearned == [ws EXCEPT !.seen = ws.seen + FirstAt, !.chain = Tail(ws.chain), !.kept = @ - 1]

\* After a push not heard back from and not all found as it was sent: as far as it is found, the
\* workspace learns where it stands; then it catches up, and pushes what is left.
CatchUpThenPush(command, die) ==
  LET learned == IF Partly THEN PartLearned ELSE ws
      q == PlanIn(hist, learned, Tip)
      s1 == Arrived(q)
      st1 == [was |-> learned, left |-> q.chain]
      un == IF q.count > 0 THEN 0 ELSE unheard
  IN IF Tip # learned.seen /\ q.unstaged # {}
     THEN Refused(command)
     ELSE IF Tip = learned.seen
     THEN /\ PushFrom(command, die, learned, standing)
          /\ UNCHANGED <<undoing, edits, others>>
     ELSE IF s1.stop # None \/ (\E p \in s1.unsettled : Marked(s1.disk[p])) \/ s1.chain = <<>>
     THEN /\ ws' = s1 /\ standing' = st1 /\ arriving' = None /\ unheard' = un
          /\ Done(command, s1, None, undoing)
          /\ UNCHANGED <<hist, undoing, edits, others>>
     ELSE /\ PushFrom(command, die, s1, st1)
          /\ UNCHANGED <<undoing, edits, others>>

\* The workspace learns where it stands, and catches up from there unless a sync would refuse.
FindOut(command) ==
  LET learned == [ws EXCEPT !.seen = ws.seen + OwnAt, !.chain = <<>>, !.kept = 0]
      q == PlanIn(hist, learned, Tip)
  IN /\ unheard' = 0 /\ arriving' = None
     /\ IF Tip = learned.seen \/ q.unstaged # {}
        THEN /\ ws' = learned /\ Done(command, learned, None, undoing)
             /\ UNCHANGED standing
        ELSE /\ ws' = Arrived(q) /\ standing' = [was |-> learned, left |-> q.chain]
             /\ Done(command, Arrived(q), None, undoing)
     /\ UNCHANGED <<hist, undoing, edits, others>>

Push(die) ==
  LET command == <<"push", die>>
      s0 == IF arriving # None /\ ~Stood THEN Resumed(arriving.goal, arriving.rec, arriving.wrote) ELSE ws
      st0 == IF arriving # None /\ ~Stood THEN [was |-> arriving.from, left |-> arriving.goal.chain] ELSE standing
  IN IF undoing # None THEN Refused(command)
     \* After a push not heard back from that landed: where the workspace stands is asked for first.
     \* Found on the ref as it was sent, it is known, and the push catches up as a sync would, with
     \* nothing left to send; landed rebased (another commit than the one sent), it is sent again
     \* and gets the answer it got: killed before hearing it, nothing is known yet.
     ELSE IF Landed /\ AsIs
     THEN FindOut(command)
     \* Not all found as it was sent: it may have landed on a newer tip, or not at all. The
     \* workspace learns where it stands as far as it is found, catches up as a sync (which knows
     \* its own commits on the ref by what they say and change), and pushes what is left.
     ELSE IF unheard > 0 /\ arriving = None /\ ws.stop = None /\ ws.unsettled = {} /\ ws.chain # <<>>
     THEN CatchUpThenPush(command, die)
     \* Sent, and refused by the server (the ref moved, and the one file is on both sides): heard,
     \* nothing may have landed; killed before it heard, the workspace cannot know.
     ELSE IF ~(s0.stop # None \/ s0.unsettled # {} \/ s0.chain = <<>>) /\ s0.seen # Tip
     THEN /\ ws' = s0 /\ standing' = st0 /\ arriving' = None
          /\ unheard' = IF die = "unheard" THEN Len(s0.chain) ELSE 0
          /\ Done(command, s0, None, undoing)
          /\ UNCHANGED <<hist, undoing, edits, others>>
     ELSE IF s0.stop # None \/ s0.unsettled # {} \/ s0.chain = <<>> \/ s0.seen # Tip
     THEN IF arriving # None
          \* The arrival is finished; with nothing of its own to send, the push catches up as a sync.
          THEN IF s0.chain = <<>> /\ s0.stop = None /\ s0.unsettled = {}
               THEN /\ Continue(command, s0, st0.was, ~Stood /\ arriving.heard)
                    /\ UNCHANGED <<hist, undoing, edits, others>>
               ELSE /\ ws' = s0 /\ standing' = st0 /\ arriving' = None
                    /\ unheard' = IF ~Stood /\ arriving.heard THEN 0 ELSE unheard
                    /\ Done(command, s0, None, undoing)
                    /\ UNCHANGED <<hist, undoing, edits, others>>
          ELSE Refused(command)
     ELSE /\ PushFrom(command, die, s0, st0)
          /\ UNCHANGED <<undoing, edits, others>>

Next ==
  \/ \E l \in EditLines : Edit(l)
  \/ \E l \in OtherLines : Other(l)
  \/ Add
  \/ Commit(TRUE) \/ Commit(FALSE)
  \* "unheard" is a push's: a sync or an undo told to die there is one not killed, already here.
  \/ \E die \in Dies \ {"unheard"} : Sync(die) \/ Abort(die)
  \/ Push("none") \/ ("unheard" \in Dies /\ Push("unheard"))

Spec == Init /\ [][Next]_vars
=============================================================================
