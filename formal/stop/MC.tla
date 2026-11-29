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
=============================================================================
