---------------------------- MODULE MC ----------------------------
(* The lines each configuration lets each writer write, and how much each writer does. *)
EXTENDS Stop
AOneBBoth == {<<"a", "f", 1>>, <<"b", "f", 1>>, <<"b", "f", 2>>}
BothBoth == {<<w, "f", l>> : w \in {"a", "b"}, l \in {1, 2}}
Two == [w \in {"a", "b"} |-> 2]
One == [w \in {"a", "b"} |-> 1]
TwoAndOne == [w \in {"a", "b"} |-> IF w = "a" THEN 2 ELSE 1]
OneEach == [w \in {"a", "b"} |-> 1]
OneAndNone == [w \in {"a", "b"} |-> IF w = "a" THEN 1 ELSE 0]
BOne == {<<"b", "f", 1>>}
NoneAndOne == [w \in {"a", "b"} |-> IF w = "a" THEN 0 ELSE 1]
NoneEach == [w \in {"a", "b"} |-> 0]
\* `a` writes `f` and `g`, `b` writes the other line of `g`: a push of `a`'s lands on `b`'s, and
\* catching up unstages what `a` staged of `g`.
StagedWrites == {<<"a", "f", 1>>, <<"a", "g", 1>>, <<"b", "g", 2>>}
TwoAndOneEdits == [w \in {"a", "b"} |-> IF w = "a" THEN 2 ELSE 1]
\* Reachability probes: each is broken where the state it names is reached.
NoArrivalWritten == ~(pc["a"] # None /\ pc["a"].cmd = "arrive" /\ pc["a"].todo = {})
NoArrivalBegun == ~(pc["a"] # None /\ pc["a"].cmd = "arrive")
NoKill == kills = 0
NoTornCandidate == ~(pc["a"] # None /\ pc["a"].cmd = "arrive" /\ pc["a"].todo = {} /\ atom["a"] # None
                     /\ ~SameAs(Snap("a"), atom["a"].before) /\ ~SameAs(Snap("a"), atom["a"].goal))
NoUnstaging == ~(pc["a"] # None /\ pc["a"].cmd = "arrive" /\ pc["a"].unstaged # {})
NoAtomWhileArriving == ~(pc["a"] # None /\ pc["a"].cmd = "arrive" /\ atom["a"] = None)
=============================================================================
