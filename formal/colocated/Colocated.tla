---------------------------- MODULE Colocated ----------------------------
(***************************************************************************)
(* nv committing beside Git (`src/colocated.rs`: `commit`, `publish_step`, *)
(* `bring_index_up`, `follow`), with Git as an actor of its own.           *)
(*                                                                         *)
(* Four processes share a directory: nv's command (`nv commit`, or any     *)
(* command that builds on where the workspace stands, which runs `follow`  *)
(* first), the step it starts in a session of its own (`publish_step`),    *)
(* the Git that step runs to make the commit (`git commit` with nv's copy  *)
(* of the index), and the developer, who runs Git commands of their own at *)
(* any moment. nv's three may each be killed between any two of their      *)
(* steps; what a process wrote stays, what it held in memory is gone, and  *)
(* a lock it held on Git's index stays (it is a file). A step of a process *)
(* is one system call or one Git command that is atomic for the others.    *)
(*                                                                         *)
(* The developer's Git commands follow Git's lock-file protocol: `git add` *)
(* and `git merge` take `.git/index.lock` and give it back in one step;    *)
(* `git commit` takes it, reads HEAD, and later moves the branch only if   *)
(* it is still where it read it (a ref transaction), then gives the lock   *)
(* back; `git reset --soft` takes no lock on the index at all.             *)
(*                                                                         *)
(* Paths: `a` is what nv publishes (an agent's edit, on disk), `s` is the  *)
(* developer's to stage, `q` is what a side branch `git merge` brings      *)
(* changes. A file is 0 or 1; nv's `k`th command writes `a` as `k` first.  *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
  Cmds,      \* nv's commands, one after the other: a sequence of "commit" and "look" (a command that
             \* only runs `follow`, as any command of nv's, or the hook after a tool's write, does first)
  DevActs,   \* the developer's Git commands: a subset of {"add-a", "add-s", "commit", "reset-soft", "merge"}
  MaxDev,    \* how many of them the developer runs, at most
  MaxKills,  \* kills of nv's processes (the command, the step, the step's Git), in all
  Refusals,  \* TRUE: a hook of Git's may refuse nv's commit
  Design     \* the choices in force; each can be left out to see what it is for:
             \*  "own-index"     the commit is built in a copy of Git's index, not in Git's index
             \*  "hold-lock"     nv holds `.git/index.lock` from before it copies the index until the
             \*                  index is the commit's (round 18)
             \*  "written-check" the step renames its copy over Git's index only if its Git wrote the
             \*                  copy whole (exit 0, no lock of it left) (round 17)
             \*  "held-up"       the step brings Git's index up to the commit on a copy renamed into
             \*                  place while it still holds the lock, and only then lets go (round 19)
             \*  "wait-git"      a command waits for the Git a killed step started, while that Git
             \*                  holds the copy nv built for it (round 18)
             \*  "published"     the step notes the commit it made, for whoever lives to take it in
             \*                  (round 16)
             \* Proposed, not in the code (see README.md):
             \*  "staged-locked" whether the developer has anything staged is read once the lock is held
             \*  "repair-held"   a command that finds nv's lock left behind with a commit made brings
             \*                  the index up before it lets go of the lock
             \*  "knows-commit"  the step takes for nv's the commit its Git made, by its id, and no
             \*                  other move of HEAD
             \*  "wait-git-alive" that Git is waited for while it lives, not only while it holds the copy
             \*  "follow-line"   a command that finds a commit a publishing noted on the line Git is on
             \*                  takes it for nv's, whatever it was made on, not only when made on where
             \*                  nv and Git last agreed

NoC == 0          \* no commit
P == {"a", "s", "q"}
Mine == "a"
T0 == [p \in P |-> 0]
Side == 2         \* the side branch's commit, which `git merge` brings
Gone == 9         \* no file at the path

VARIABLES
  \* Git's repository.
  commits,  \* <<[p1, p2, tree, by, at, up]>>: `up` is the commit and every commit below it; `at`
            \* (nv's commits) the commits Git was on while nv copied its index and read where it was
  head,     \* the commit Git's branch is on
  index,    \* Git's index: [P -> 0..1]
  disk,     \* the files
  lock,     \* `.git/index.lock`: "free", "nv" (made by nv, and says so), "dev" (a Git of the developer's)
  devc,     \* a `git commit` of the developer's under way: [on, parent, tree]
  \* nv's files.
  own,      \* the copy of Git's index nv builds its commit in: [on, t]
  ownLock,  \* the lock on it that the step's Git holds while it runs (`own.lock`)
  note,     \* `.nv/git-publishing`: [on, before, how]
  pubd,     \* `.nv/git-published`: [on, before, after]
  point,    \* `.nv/git-synced`: the commit nv and Git last agreed on
  nvOwn,    \* the commits nv logged as the workspace's own
  \* nv's processes; what each holds in memory is lost when it is killed.
  cmd,      \* [i (of Cmds), pc, how, before, after]
  step,     \* [pc, how, before, code, from]
  sgit,     \* [pc, how, parent, tree, code, made]
  \* What the invariants follow, and nothing reads.
  ghost,    \* Git's index as the developer's commands would have it, with nv's commit made at the
            \* moment it landed as one `git commit` of nv's paths
  nvMade,   \* the commits the step's Git made
  devN, kills, missed

vars == <<commits, head, index, disk, lock, devc, own, ownLock, note, pubd, point, nvOwn,
          cmd, step, sgit, ghost, nvMade, devN, kills, missed>>

Tree(c) == commits[c].tree
NewId == Len(commits) + 1
Commit(p1, p2, t, by, at) ==
  [p1 |-> p1, p2 |-> p2, tree |-> t, by |-> by, at |-> at,
   up |-> {NewId} \cup commits[p1].up \cup (IF p2 = NoC THEN {} ELSE commits[p2].up)]

Alive(x) == x.pc \notin {"none", "end", "dead"}
Off == [on |-> FALSE, before |-> NoC, how |-> "", after |-> NoC, t |-> T0, parent |-> NoC]

\* Whether the developer has anything staged: Git's index is not its commit's.
HowNow == IF index = Tree(head) THEN "all" ELSE "some"

---------------------------------------------------------------------------

Init ==
  /\ commits = <<[p1 |-> NoC, p2 |-> NoC, tree |-> T0, by |-> "base", at |-> {}, up |-> {1}],
                 [p1 |-> 1, p2 |-> NoC, tree |-> [T0 EXCEPT !["q"] = 1], by |-> "side", at |-> {}, up |-> {1, 2}]>>
  /\ head = 1
  /\ index = T0
  /\ disk = [T0 EXCEPT !["s"] = 1]
  /\ lock = "free"
  /\ devc = Off
  /\ own = Off
  /\ ownLock = FALSE
  /\ note = Off
  /\ pubd = Off
  /\ point = 1
  /\ nvOwn = {}
  /\ cmd = [i |-> 0, pc |-> "end", how |-> "", before |-> NoC, after |-> NoC, copied |-> NoC]
  /\ step = [pc |-> "none", how |-> "", before |-> NoC, code |-> 0, from |-> NoC, copied |-> NoC]
  /\ sgit = [pc |-> "none", how |-> "", parent |-> NoC, tree |-> T0, code |-> 0, made |-> NoC]
  /\ ghost = T0
  /\ nvMade = {}
  /\ devN = 0
  /\ kills = 0
  /\ missed = FALSE

---------------------------------------------------------------------------
(* Bringing Git's index up to nv's commit (`bring_index_up`).              *)

\* For the paths the note names (nv's) and those the commit `from` changed (against where the
\* publishing began; with "knows-commit", against the commit it was made on), what HEAD (`to`) has
\* as the reset runs (with "knows-commit", what the commit has: `git reset <commit> -- paths`);
\* all of the index where all of it was nv's.
Up(ix, how, before, from, to) ==
  LET below == IF "knows-commit" \in Design THEN commits[from].p1 ELSE before
      t == IF "knows-commit" \in Design THEN Tree(from) ELSE Tree(to)
  IN IF how = "all" THEN t
     ELSE [p \in P |-> IF p = Mine \/ Tree(from)[p] # Tree(below)[p] THEN t[p] ELSE ix[p]]

\* Whether HEAD is the commit the publishing noted made: on where it began, with nv's message. With
\* "knows-commit", any commit with nv's message that is not below where it began (Git may have made
\* it on another commit, where the developer moved HEAD meanwhile).
Ours(n) == /\ head # n.before /\ commits[head].by = "nv"
           /\ IF "knows-commit" \in Design THEN head \notin commits[n.before].up ELSE commits[head].p1 = n.before

\* `repair` (`bring_index_up(root, false, held)`), as one step. Without the lock held, Git's own
\* `git reset` takes it, and finding it taken, nothing is done and the note stays.
Repair(held) ==
  IF ~note.on THEN UNCHANGED <<index, note, pubd>>
  ELSE IF ~Ours(note)
       \* No commit, or not this publishing's: the note goes, once no step can still make one.
       THEN /\ note' = IF Alive(step) THEN note ELSE Off
            /\ UNCHANGED <<index, pubd>>
       ELSE /\ pubd' = IF "published" \in Design THEN [Off EXCEPT !.on = TRUE, !.before = note.before, !.after = head] ELSE pubd
            /\ IF ~held /\ lock # "free"
               THEN UNCHANGED <<index, note>>
               ELSE /\ index' = Up(index, note.how, note.before, head, head)
                    /\ note' = Off

---------------------------------------------------------------------------
(* nv's command. Every command begins with `follow`; `nv commit` goes on   *)
(* with `commit`.                                                          *)

\* An `nv commit` publishes the agent's latest write of `a`: the `k`th command's is `k`.
CmdStart ==
  /\ ~Alive(cmd)
  /\ cmd.i < Len(Cmds)
  /\ cmd' = [i |-> cmd.i + 1, pc |-> "fwait", how |-> "", before |-> NoC, after |-> NoC, copied |-> NoC]
  /\ disk' = IF Cmds[cmd.i + 1] = "commit" THEN [disk EXCEPT ![Mine] = cmd.i + 1] ELSE disk
  /\ UNCHANGED <<commits, head, index, lock, devc, own, ownLock, note, pubd, point, nvOwn,
                 step, sgit, ghost, nvMade, devN, kills, missed>>

Go(pc) == cmd' = [cmd EXCEPT !.pc = pc]

\* A command ends, knowing these commits as its own: every commit of nv's that the branch holds has
\* to be one of them.
EndKnowing(known) == /\ Go("end")
                   /\ missed' = (missed \/ ~(\A c \in nvMade : c \in commits[head].up => c \in known))
End == EndKnowing(nvOwn)

CmdStep ==
  /\ Alive(cmd)
  /\ \/ \* `follow`: wait for a step still alive (its lock), and for the Git a killed one started
        \* while that Git holds nv's copy ("wait-git"); then what a publishing killed part-way left:
        \* Git's index lock if nv's, and nv's copies.
        /\ cmd.pc = "fwait"
        /\ ~Alive(step)
        /\ "wait-git" \in Design => ~(Alive(sgit) /\ (ownLock \/ "wait-git-alive" \in Design))
        /\ lock' = IF lock = "nv" /\ "repair-held" \notin Design THEN "free" ELSE lock
        /\ own' = Off
        /\ ownLock' = FALSE
        /\ Go("frepair")
        /\ UNCHANGED <<commits, head, index, disk, devc, note, pubd, point, nvOwn, step, sgit, ghost, nvMade, missed>>
     \/ \* `repair`, then (with "repair-held") the lock let go of once the index is up.
        /\ cmd.pc = "frepair"
        /\ Repair("repair-held" \in Design /\ lock = "nv")
        /\ lock' = IF lock = "nv" THEN "free" ELSE lock
        /\ Go("ftake")
        /\ UNCHANGED <<commits, head, disk, devc, own, ownLock, point, nvOwn, step, sgit, ghost, nvMade, missed>>
     \/ \* Git moved: its commit taken in, and a commit a publishing made and noted is nv's own.
        /\ cmd.pc = "ftake"
        /\ IF head # point
           THEN /\ nvOwn' = IF /\ pubd.on /\ pubd.after \in commits[head].up
                               /\ ("follow-line" \in Design \/ pubd.before = point)
                            THEN nvOwn \cup {pubd.after} ELSE nvOwn
                /\ pubd' = Off
                /\ point' = head
           ELSE UNCHANGED <<nvOwn, pubd, point>>
        /\ IF Cmds[cmd.i] = "commit" THEN Go("check") /\ UNCHANGED missed ELSE EndKnowing(nvOwn')
        /\ UNCHANGED <<commits, head, index, disk, lock, devc, own, ownLock, note, step, sgit, ghost, nvMade>>
     \/ \* `locked`: a lock of Git's refuses the commit, touching nothing. What the developer has
        \* staged is read here, before the lock is taken (unless "staged-locked").
        /\ cmd.pc = "check"
        /\ IF lock = "dev"
           THEN End
           ELSE /\ cmd' = [cmd EXCEPT !.pc = "steplock", !.how = IF "staged-locked" \in Design THEN "" ELSE HowNow]
                /\ UNCHANGED missed
        /\ lock' = IF lock = "nv" THEN "free" ELSE lock
        /\ UNCHANGED <<commits, head, index, disk, devc, own, ownLock, note, pubd, point, nvOwn, step, sgit, ghost, nvMade>>
     \/ \* An earlier publishing still making its commit is waited for; `repair`; nv's copies cleared.
        /\ cmd.pc = "steplock"
        /\ ~Alive(step)
        /\ Repair(FALSE)
        /\ own' = Off
        /\ ownLock' = FALSE
        /\ Go("hold")
        /\ UNCHANGED <<commits, head, disk, lock, devc, point, nvOwn, step, sgit, ghost, nvMade, missed>>
     \/ \* `hold_index`: the lock made whole under nv's own name and linked into place, or refused.
        /\ cmd.pc = "hold"
        /\ IF "hold-lock" \in Design
           THEN IF lock = "free"
                THEN /\ lock' = "nv"
                     /\ Go("copy")
                     /\ UNCHANGED missed
                ELSE /\ End /\ UNCHANGED lock
           ELSE /\ Go("copy")
                /\ UNCHANGED <<lock, missed>>
        /\ UNCHANGED <<commits, head, index, disk, devc, own, ownLock, note, pubd, point, nvOwn, step, sgit, ghost, nvMade>>
     \* Git's index copied (`publishing-copied`). With "staged-locked", whether the developer has
     \* anything staged is read of the copy, against the commit Git is on as it is made (HEAD read
     \* on either side of the copy, until the two agree).
     \/ /\ cmd.pc = "copy"
        /\ own' = IF "own-index" \in Design THEN [Off EXCEPT !.on = TRUE, !.t = index] ELSE Off
        /\ cmd' = [cmd EXCEPT !.pc = "note", !.copied = head, !.how = IF @ = "" THEN HowNow ELSE @]
        /\ UNCHANGED <<commits, head, index, disk, lock, devc, ownLock, note, pubd, point, nvOwn, step, sgit, ghost, nvMade, missed>>
     \/ \* Where Git is, read, and the note of what is about to be committed on it.
        /\ cmd.pc = "note"
        /\ cmd' = [cmd EXCEPT !.pc = "add", !.before = head]
        /\ note' = [Off EXCEPT !.on = TRUE, !.before = head, !.how = cmd.how]
        /\ UNCHANGED <<commits, head, index, disk, lock, devc, own, ownLock, pubd, point, nvOwn, step, sgit, ghost, nvMade, missed>>
     \/ \* `git add` of nv's paths, into nv's copy (or, without "own-index", into Git's index).
        /\ cmd.pc = "add"
        /\ IF "own-index" \in Design
           THEN /\ own' = [own EXCEPT !.t[Mine] = disk[Mine]] /\ UNCHANGED index
           ELSE /\ index' = [index EXCEPT ![Mine] = disk[Mine]] /\ UNCHANGED own
        /\ Go("spawn")
        /\ UNCHANGED <<commits, head, disk, lock, devc, ownLock, note, pubd, point, nvOwn, step, sgit, ghost, nvMade, missed>>
     \/ \* The step started: the lock is its to let go of now.
        /\ cmd.pc = "spawn"
        /\ step' = [pc |-> "run", how |-> cmd.how, before |-> cmd.before, code |-> 0, from |-> NoC, copied |-> cmd.copied]
        /\ Go("wait")
        /\ UNCHANGED <<commits, head, index, disk, lock, devc, own, ownLock, note, pubd, point, nvOwn, sgit, ghost, nvMade, missed>>
     \/ \* The step has ended, and the Git it started with it (they held its output open).
        /\ cmd.pc = "wait"
        /\ ~Alive(step) /\ ~Alive(sgit)
        /\ Go("letgo")
        /\ UNCHANGED <<commits, head, index, disk, lock, devc, own, ownLock, note, pubd, point, nvOwn, step, sgit, ghost, nvMade, missed>>
     \/ \* Whatever the step held of Git's is nobody's now (`let_go_of_index`); with "repair-held",
        \* the index is brought up first.
        /\ cmd.pc = "letgo"
        /\ Repair("repair-held" \in Design /\ lock = "nv")
        /\ lock' = IF lock = "nv" THEN "free" ELSE lock
        /\ Go("after")
        /\ UNCHANGED <<commits, head, disk, devc, own, ownLock, point, nvOwn, step, sgit, ghost, nvMade, missed>>
     \/ \* Where Git is now: no commit came, and nothing is half done; or the commit, after `repair`.
        /\ cmd.pc = "after"
        /\ LET after == IF "knows-commit" \in Design
                        THEN IF pubd.on /\ pubd.before = cmd.before THEN pubd.after ELSE cmd.before
                        ELSE head
           IN IF after = cmd.before
              THEN /\ note' = Off
                   /\ own' = Off
                   /\ End
                   /\ UNCHANGED <<index, pubd>>
              ELSE /\ Repair(FALSE)
                   /\ cmd' = [cmd EXCEPT !.pc = "takein", !.after = after]
                   /\ UNCHANGED <<own, missed>>
        /\ UNCHANGED <<commits, head, disk, lock, devc, ownLock, point, nvOwn, step, sgit, ghost, nvMade>>
     \/ \* `take_in`, `log_commits`, the published note gone, where they agree written.
        /\ cmd.pc = "takein"
        /\ nvOwn' = nvOwn \cup {cmd.after}
        /\ pubd' = Off
        /\ point' = cmd.after
        /\ EndKnowing(nvOwn')
        /\ UNCHANGED <<commits, head, index, disk, lock, devc, own, ownLock, note, step, sgit, ghost, nvMade>>

---------------------------------------------------------------------------
(* The step (`publish_step`), in a session of its own.                     *)

SGo(pc) == step' = [step EXCEPT !.pc = pc]
Note(before, after) == IF "published" \in Design THEN [Off EXCEPT !.on = TRUE, !.before = before, !.after = after] ELSE pubd

StepStep ==
  /\ Alive(step)
  /\ \/ \* Its Git started, with nv's copy for an index.
        /\ step.pc = "run"
        /\ sgit' = [pc |-> "read", how |-> step.how, parent |-> NoC, tree |-> T0, code |-> 0, made |-> NoC]
        /\ SGo("waitgit")
        /\ UNCHANGED <<commits, head, index, disk, lock, devc, own, ownLock, note, pubd, point, nvOwn, cmd, ghost, nvMade>>
     \/ /\ step.pc = "waitgit"
        /\ ~Alive(sgit)
        /\ step' = [step EXCEPT !.pc = "after", !.code = IF sgit.pc = "dead" THEN 137 ELSE sgit.code]
        /\ UNCHANGED <<commits, head, index, disk, lock, devc, own, ownLock, note, pubd, point, nvOwn, cmd, sgit, ghost, nvMade>>
     \/ \* Where Git is. Moved, the commit is nv's, whoever lives to take it in; where all of the
        \* index was nv's and its Git wrote the copy, the copy is Git's index.
        /\ step.pc = "after"
        /\ LET after == IF "knows-commit" \in Design
                        THEN IF sgit.made # NoC THEN sgit.made ELSE step.before
                        ELSE head
               written == "written-check" \notin Design \/ (step.code = 0 /\ ~ownLock)
           IN IF after # step.before
              THEN /\ pubd' = Note(step.before, after)
                   /\ IF step.how = "all" /\ written /\ own.on
                      THEN /\ index' = own.t
                           /\ own' = Off
                           /\ SGo("rmnote")
                      ELSE /\ SGo(IF "held-up" \in Design THEN "upread" ELSE "oldletgo")
                           /\ UNCHANGED <<index, own>>
              ELSE /\ SGo("letgo")
                   /\ UNCHANGED <<index, own, pubd>>
        /\ UNCHANGED <<commits, head, disk, lock, devc, ownLock, note, point, nvOwn, cmd, sgit, ghost, nvMade>>
     \/ \* (`publish-step-index-written`) The note goes, then the lock.
        /\ step.pc = "rmnote"
        /\ note' = Off
        /\ SGo("letgo")
        /\ UNCHANGED <<commits, head, index, disk, lock, devc, own, ownLock, pubd, point, nvOwn, cmd, sgit, ghost, nvMade>>
     \/ \* "held-up": `bring_index_up(dir, true, true)`. The note and where Git is read; the commit is
        \* nv's if it was made on where the publishing began.
        /\ step.pc = "upread"
        /\ IF note.on /\ head # note.before
              /\ (IF "knows-commit" \in Design THEN head = sgit.made ELSE commits[head].p1 = note.before)
           THEN /\ pubd' = Note(note.before, head)
                /\ step' = [step EXCEPT !.pc = "upwrite", !.from = head]
           ELSE /\ SGo("letgo") /\ UNCHANGED pubd
        /\ UNCHANGED <<commits, head, index, disk, lock, devc, own, ownLock, note, point, nvOwn, cmd, sgit, ghost, nvMade>>
     \/ \* The paths reset on a copy of Git's index, to what HEAD has as the reset runs, and the copy
        \* renamed into place; the note goes.
        /\ step.pc = "upwrite"
        /\ index' = Up(index, note.how, note.before, step.from, head)
        /\ note' = Off
        /\ SGo("letgo")
        /\ UNCHANGED <<commits, head, disk, lock, devc, own, ownLock, pubd, point, nvOwn, cmd, sgit, ghost, nvMade>>
     \/ \* The design before round 19: the lock let go of, then the index brought up by a `git reset`
        \* that takes the lock itself.
        /\ step.pc = "oldletgo"
        /\ lock' = IF lock = "nv" THEN "free" ELSE lock
        /\ SGo("oldup")
        /\ UNCHANGED <<commits, head, index, disk, devc, own, ownLock, note, pubd, point, nvOwn, cmd, sgit, ghost, nvMade>>
     \/ /\ step.pc = "oldup"
        /\ IF note.on /\ head # note.before /\ commits[head].p1 = note.before
           THEN /\ pubd' = Note(note.before, head)
                /\ IF lock # "free"
                   THEN UNCHANGED <<index, note>>
                   ELSE /\ index' = Up(index, note.how, note.before, head, head)
                        /\ note' = Off
           ELSE UNCHANGED <<index, note, pubd>>
        /\ SGo("letgo")
        /\ UNCHANGED <<commits, head, disk, lock, devc, own, ownLock, point, nvOwn, cmd, sgit, ghost, nvMade>>
     \/ \* Git's lock let go of; nv's copy, and what Git locked of it, gone.
        /\ step.pc = "letgo"
        /\ lock' = IF lock = "nv" THEN "free" ELSE lock
        /\ own' = Off
        /\ ownLock' = FALSE
        /\ SGo("end")
        /\ UNCHANGED <<commits, head, index, disk, devc, note, pubd, point, nvOwn, cmd, sgit, ghost, nvMade>>
  /\ UNCHANGED <<devN, kills, missed>>

---------------------------------------------------------------------------
(* The step's Git: `git commit` with GIT_INDEX_FILE set to nv's copy.      *)

GGo(pc) == sgit' = [sgit EXCEPT !.pc = pc]

GitStep ==
  /\ Alive(sgit)
  /\ \/ \* HEAD read, the copy locked, the tree made: with `--only`, what HEAD has and nv's paths from
        \* the files; else nv's copy with nv's paths from the files.
        /\ sgit.pc = "read"
        \* (A copy that is not there any more is an empty index to Git, and `git commit --include`
        \* of it commits an empty tree: every path is gone, nv's too, as Git 2.43 does.)
        /\ LET base == IF sgit.how = "some" THEN Tree(head)
                       ELSE IF "own-index" \notin Design THEN index
                       ELSE own.t
           IN sgit' = [sgit EXCEPT !.pc = "hook", !.parent = head,
                                   !.tree = IF sgit.how # "some" /\ "own-index" \in Design /\ ~own.on
                                            THEN [p \in P |-> Gone] ELSE [base EXCEPT ![Mine] = disk[Mine]]]
        /\ ownLock' = own.on
        /\ UNCHANGED <<commits, head, index, own, ghost, nvMade>>
     \/ \* A hook refuses: the copy's lock rolled back.
        /\ sgit.pc = "hook"
        /\ Refusals
        /\ sgit' = [sgit EXCEPT !.pc = "end", !.code = 1]
        /\ ownLock' = FALSE
        /\ UNCHANGED <<commits, head, index, own, ghost, nvMade>>
     \/ /\ sgit.pc = "hook"
        /\ GGo("cas")
        /\ UNCHANGED <<commits, head, index, own, ownLock, ghost, nvMade>>
     \/ \* The branch moved, only if it is where Git read it.
        /\ sgit.pc = "cas"
        /\ IF head = sgit.parent
           THEN /\ commits' = Append(commits, Commit(sgit.parent, NoC, sgit.tree, "nv", {step.before, step.copied}))
                /\ head' = NewId
                /\ nvMade' = nvMade \cup {NewId}
                /\ ghost' = [ghost EXCEPT ![Mine] = sgit.tree[Mine]]
                /\ sgit' = [sgit EXCEPT !.pc = "idx", !.made = NewId]
                /\ UNCHANGED ownLock
           ELSE /\ sgit' = [sgit EXCEPT !.pc = "end", !.code = 128]
                /\ ownLock' = FALSE
                /\ UNCHANGED <<commits, head, ghost, nvMade>>
        /\ UNCHANGED <<index, own>>
     \/ \* The copy's lock renamed over it: the copy is the commit's.
        /\ sgit.pc = "idx"
        /\ IF own.on
           THEN own' = [own EXCEPT !.t[Mine] = sgit.tree[Mine]] /\ UNCHANGED index
           ELSE index' = [index EXCEPT ![Mine] = sgit.tree[Mine]] /\ UNCHANGED own
        /\ ownLock' = FALSE
        /\ sgit' = [sgit EXCEPT !.pc = "end", !.code = 0]
        /\ UNCHANGED <<commits, head, ghost, nvMade>>
  /\ UNCHANGED <<disk, lock, devc, note, pubd, point, nvOwn, cmd, step, devN, kills, missed>>

---------------------------------------------------------------------------
(* Kills. A process killed is gone at once; what it wrote, and the locks   *)
(* it made as files, stay; a lock the kernel held for it (the step's lock) *)
(* is let go of.                                                           *)

Kill ==
  /\ kills < MaxKills
  /\ \/ Alive(cmd) /\ cmd' = [cmd EXCEPT !.pc = "dead"] /\ UNCHANGED <<step, sgit>>
     \/ Alive(step) /\ step' = [step EXCEPT !.pc = "dead"] /\ UNCHANGED <<cmd, sgit>>
     \/ Alive(sgit) /\ sgit' = [sgit EXCEPT !.pc = "dead"] /\ UNCHANGED <<cmd, step>>
  /\ kills' = kills + 1
  /\ UNCHANGED <<commits, head, index, disk, lock, devc, own, ownLock, note, pubd, point, nvOwn, ghost, nvMade, devN, missed>>

---------------------------------------------------------------------------
(* The developer's Git commands, at any moment.                            *)

Dev(act) == /\ act \in DevActs /\ devN < MaxDev /\ devN' = devN + 1

\* `git add <p>`: the lock taken, the index written, renamed into place.
DevAdd(p) ==
  /\ Dev("add-" \o p)
  /\ lock = "free"
  /\ index[p] # disk[p]
  /\ index' = [index EXCEPT ![p] = disk[p]]
  /\ ghost' = [ghost EXCEPT ![p] = disk[p]]
  /\ UNCHANGED <<commits, head, disk, lock, devc>>

\* `git commit`: the lock taken and HEAD read; later (`DevCommitEnd`) the branch moved if it is
\* still there, the index written, the lock given back. Refused with nothing to commit.
DevCommitBegin ==
  /\ Dev("commit")
  /\ lock = "free" /\ ~devc.on
  /\ index # Tree(head)
  /\ lock' = "dev"
  /\ devc' = [Off EXCEPT !.on = TRUE, !.parent = head, !.t = index]
  /\ UNCHANGED <<commits, head, index, disk, ghost>>

DevCommitEnd ==
  /\ devc.on
  /\ IF head = devc.parent
     THEN /\ commits' = Append(commits, Commit(devc.parent, NoC, devc.t, "dev", {}))
          /\ head' = NewId
     ELSE UNCHANGED <<commits, head>>
  /\ lock' = "free"
  /\ devc' = Off
  /\ UNCHANGED <<index, disk, ghost, devN>>

\* `git reset --soft HEAD~`: the branch moved; no lock on the index is taken.
DevResetSoft ==
  /\ Dev("reset-soft")
  /\ commits[head].p1 # NoC
  /\ head' = commits[head].p1
  /\ UNCHANGED <<commits, index, disk, lock, devc, ghost>>

\* `git merge side`: refused unless the index is HEAD's; the merge, its files and index, at once.
DevMerge ==
  /\ Dev("merge")
  /\ lock = "free"
  /\ index = Tree(head)
  /\ Side \notin commits[head].up
  /\ LET t == [Tree(head) EXCEPT !["q"] = 1]
     IN /\ commits' = Append(commits, Commit(head, Side, t, "merge", {}))
        /\ head' = NewId
        /\ index' = t
        /\ ghost' = [ghost EXCEPT !["q"] = 1]
        /\ disk' = [disk EXCEPT !["q"] = 1]
  /\ UNCHANGED <<lock, devc>>

DevStep ==
  /\ \/ DevAdd("a") \/ DevAdd("s") \/ DevCommitBegin \/ DevCommitEnd \/ DevResetSoft \/ DevMerge
  /\ UNCHANGED <<own, ownLock, note, pubd, point, nvOwn, cmd, step, sgit, nvMade, kills, missed>>

Next ==
  \/ CmdStart
  \/ CmdStep /\ UNCHANGED <<devN, kills>>
  \/ StepStep
  \/ GitStep
  \/ Kill
  \/ DevStep

Spec == Init /\ [][Next]_vars

---------------------------------------------------------------------------
(* What must hold.                                                         *)

\* The user's staging stays the user's: whenever Git may write its index (no lock on it), the index
\* holds, of every path not nv's, what the developer's own commands put there.
StagingKept == lock = "free" => \A p \in P \ {Mine} : index[p] = ghost[p]

\* No commit of the developer's can undo nv's: whenever Git may write its index, it does not hold an
\* older write of nv's path than HEAD has, which the developer's next `git commit` would publish.
IndexUp == lock = "free" => index[Mine] >= Tree(head)[Mine]

\* No commit of the developer's undoes nv's published commit: none takes nv's path back to an older
\* write of the agent's.
NoUndo ==
  \A c \in 1..Len(commits) :
    commits[c].by = "dev" => Tree(c)[Mine] >= Tree(commits[c].p1)[Mine]

\* nv's commit is of nv's paths: of every other, it has what the commit it was made on has, or what
\* the commit Git was on as nv copied its index or read where Git was has. (A `git reset --soft`
\* takes no lock nv can hold: one made while nv publishes puts what it left staged into nv's commit,
\* as into a `git commit` started just after it. That is let pass; nothing staged by `git add` is.)
NvCommitIsNvs ==
  \A c \in 1..Len(commits) :
    commits[c].by = "nv" =>
      \A p \in P \ {Mine} : Tree(c)[p] = Tree(commits[c].p1)[p] \/ \E x \in commits[c].at : Tree(c)[p] = Tree(x)[p]

\* If no commit comes of publishing, Git's index was never changed.
NoCommitNoChange ==
  (~Alive(cmd) /\ ~Alive(step) /\ ~Alive(sgit) /\ nvMade = {}) => index = ghost

\* What nv logs as its own is a commit it made.
OwnIsOwn == nvOwn \subseteq nvMade

\* A command that ended left every commit of nv's on the branch known to nv as its own.
OwnKnown == ~missed

=============================================================================
