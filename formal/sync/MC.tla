---------------------------- MODULE MC ----------------------------
(* The lines each configuration lets each writer write. *)
EXTENDS Sync
\* `a` writes and changes back line 1; `b` writes either line.
AOneBBoth == {<<"a", "f", 1>>, <<"b", "f", 1>>, <<"b", "f", 2>>}
\* `a` writes line 1 and `b` line 2: going back, with another writer elsewhere in the file.
AOneBTwo == {<<"a", "f", 1>>, <<"b", "f", 2>>}
\* Both write either line of either file.
Everything == {<<w, p, l>> : w \in {"a", "b"}, p \in {"f", "g"}, l \in {1, 2}}
\* How much each writer does.
TwoEach == [w \in {"a", "b"} |-> 2]
TwoAndOne == [w \in {"a", "b"} |-> IF w = "a" THEN 2 ELSE 1]
\* No workspace is a fork.
NoForks == [x \in {} |-> "a"]
\* `c` is a fork of `a`, made whenever `a` is idle.
CForkOfA == [x \in {"c"} |-> "a"]
\* `a` and `b` write line 1; the fork `c` writes nothing of its own, and only settles.
AOneBOne == {<<"a", "f", 1>>, <<"b", "f", 1>>}
\* `a` writes (and commits) three times, two of its own and a settling; `b` and the fork `c` once.
ThreeOneOne == [w \in {"a", "b", "c"} |-> IF w = "a" THEN 3 ELSE 1]
\* The same, and the fork writes and commits nothing: it only syncs and pushes.
ThreeOneNone == [w \in {"a", "b", "c"} |-> IF w = "a" THEN 3 ELSE IF w = "b" THEN 1 ELSE 0]
\* The fork is made once `a` has made every commit it makes: the fork has all of them.
ForkLate == alive["c"] => commits["a"] = MaxCommits["a"]
=============================================================================
