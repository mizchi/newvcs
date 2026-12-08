---------------------------- MODULE MC ----------------------------
(* The commands each configuration runs, and probes of what the invariants speak of. *)
EXTENDS Colocated
CommitThenLook == <<"commit", "look">>
CommitTwice == <<"commit", "commit">>
\* Reachability probes (`check.sh probes`): each is broken where the state it names is reached, so
\* that no invariant holds only because what it speaks of never happens.
NvCommitMade == nvMade = {}
TwoNvCommits == Cardinality(nvMade) < 2
DevCommitOnNv == ~\E c \in 1..Len(commits) : commits[c].by = "dev" /\ commits[commits[c].p1].by = "nv"
NvCommitOnAnotherParent == ~\E c \in nvMade : commits[c].p1 \notin commits[c].at
StepKilledHolding == ~(step.pc = "dead" /\ lock = "nv" /\ nvMade # {})
GitOutlivesStep == ~(step.pc = "dead" /\ Alive(sgit))
RefusedAndOver == ~(cmd.pc = "end" /\ cmd.i >= 1 /\ step.code = 1 /\ ~Alive(step) /\ ~Alive(sgit) /\ nvMade = {})
NvCommitLoggedOwn == nvOwn = {}
EndedAfterNvCommit == ~(cmd.pc = "end" /\ cmd.i = 2 /\ nvMade # {})
FollowTookNoted == ~(cmd.pc = "check" /\ cmd.i = 2 /\ nvOwn # {} /\ point \in nvMade)
IndexBroughtUpByStep == ~(step.pc = "letgo" /\ ~note.on /\ nvMade # {} /\ step.how = "some")
StepBegunAlone == ~(step.pc = "begun" /\ cmd.pc = "dead")
FoundInLogAnew == ~(step.made \in nvMade /\ step.mark.gen # hlog.gen)
DevLoggedBeforeCommitLooks == ~(cmd.pc = "after" /\ hlog.gen = cmd.mark.gen /\ \E i \in 1..Len(hlog.ent) : i > cmd.mark.len /\ commits[hlog.ent[i]].by = "dev")
KilledGitFoundAnew == ~(sgit.pc = "dead" /\ sgit.made # NoC /\ step.made = sgit.made /\ step.mark.gen # hlog.gen)
=============================================================================
