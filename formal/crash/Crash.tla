---------------------------- MODULE Crash ----------------------------
(* What a workspace finds after its machine went down, where `formal/loss` and `formal/stop` *)
(* take a kill, after which everything a finished system call did is there. Here a write is  *)
(* in the kernel's memory until it is written back, in an order the file system chooses, or *)
(* until a sync makes it durable; a crash keeps only what was written back. Three file       *)
(* systems choose differently (`FS`):                                                         *)
(*                                                                                           *)
(*   "kill"     nothing is lost: a process killed, the machine up. What nv is built for.     *)
(*   "ordered"  ext4, data=ordered, delayed allocation: renames and removals reach the disk  *)
(*              in the order they were made (the journal); what is appended to a file goes   *)
(*              when its blocks are given, in its own order, and may come after a rename made *)
(*              later. A rename over a file there carries the new file's data with it        *)
(*              (auto_da_alloc); a rename to a name that was free does not, and a crash may  *)
(*              leave the name on an empty file: a note, and a file a restore makes new.     *)
(*              (The first version of this model had every user's file existing, and so     *)
(*              found that restored files needed no sync on ext4; `tools/crash-states.py`    *)
(*              found a file a sync made new left empty.)                                    *)
(*   "weak"     APFS without F_FULLFSYNC, or POSIX at its weakest: each file in its own      *)
(*              order, no order between files, and any file renamed into place may be empty. *)
(*                                                                                           *)
(* One workspace, its store (`seg`, the records; `roots`, the log naming states), the file   *)
(* saying where it stands (`ws`: head, base, pushed), its notes (`push`: a push not heard    *)
(* back from; `rest`: a restore cut short), two files of the user's (`b` not there at first), *)
(* and a server that is durable when it answers. Each fix nv could make is a member of       *)
(* `Design`:                                                                                 *)
(*                                                                                           *)
(*   "sync-seg"    a commit, and what a restore recorded, durable before anything names it   *)
(*   "sync-snap"   every snapshot durable too (what nv does not do: a snapshot costs a sync) *)
(*   "sync-note"   a note durable before what it guards is done                              *)
(*   "sync-files"  the files a restore wrote durable before the workspace says it is there   *)
(*   "sync-ws"     the workspace's file durable whenever it changes                          *)
(*   "keep-ws"     the workspace's file durable at a commit, push or restore, with a copy kept  *)
(*                 (`workspace.kept`, synced before its rename); one left empty is read from   *)
(*                 the copy (`Workspace::open`)                                                *)
(*   "sync-whole"  every file of nv's own it replaces whole (the workspace's file and the    *)
(*                 notes) synced before its rename; the user's files are "sync-files"         *)
(*   "recover"     a workspace that names a state the store lost goes back to its last       *)
(*                 commit kept, its files as they are (`workspace::lost_to_a_crash`)          *)
(*                                                                                           *)
(* What nv does is {sync-seg, sync-note, sync-files, keep-ws, recover}: `check.sh ordered` and *)
(* `check.sh weak` pass with it, and fail without any one of them but keep-ws, which only the  *)
(* weak file system needs.                                                                    *)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS FS, Design, MaxObjs, MaxEdits, MaxRestores, MaxCrashes

Files == {"a", "b"}
Named == {"ws", "kept", "push", "rest"} \cup Files   \* files replaced whole, by a rename
Logs == {"seg", "roots"}                     \* files appended to

\* A user's file: its content, who wrote it ("u" the user, "r" a restore) and, for a restore, which one.
Val(v, by, t) == [v |-> v, by |-> by, t |-> t]
Torn == Val(0, "torn", 0)

VARIABLES
  obj,      \* the objects nv made, in memory: a state's files (its id is its place)
  commits,  \* which of them are commits: published, the rest snapshots
  vol,      \* the files as the kernel has them, what a running command reads
  dur,      \* the files as the disk has them
  soft,     \* the named files whose last rename is on the disk and whose data may not be
  pend,     \* the operations not yet on the disk, oldest first
  prog,     \* what is left of the command running
  server,   \* the ref's tip on the server
  crashes,
  after,    \* this state is what the machine came up to
  edits,
  durEdits, \* each file's last write of the user's that reached the disk: a crash cannot be blamed for losing it
  restores, \* restores begun: each is numbered, and the workspace's file says the last it saw
  lostOwn   \* the crash lost a file a restore wrote, under a workspace file that says it was written

vars == <<obj, commits, vol, dur, soft, pend, prog, server, crashes, after, edits, durEdits, restores, lostOwn>>

Init ==
  /\ obj = <<[a |-> 1, b |-> 0]>>
  /\ commits = {1}
  /\ vol = [seg |-> {1}, roots |-> {1}, head |-> 1, base |-> 1, pushed |-> 1, wsr |-> 0, wst |-> FALSE,
            kept |-> <<1, 1, 0, 1>>, push |-> 0, rest |-> 0, restfrom |-> 0, a |-> Val(1, "u", 0), b |-> Val(0, "u", 0)]
  /\ dur = vol
  /\ soft = {}
  /\ pend = <<>>
  /\ prog = <<>>
  /\ server = 1
  /\ crashes = 0
  /\ after = FALSE
  /\ edits = 0
  /\ durEdits = [f \in Files |-> 0]
  /\ restores = 0
  /\ lostOwn = FALSE

\* ---- Operations ----
\* `fresh`: a rename to a name nothing had.
App(f, id) == [k |-> "app", f |-> f, v |-> id, fresh |-> FALSE, whole |-> FALSE]
Rep(f, v) == [k |-> "rep", f |-> f, v |-> v, fresh |-> FALSE, whole |-> FALSE]
RepNew(f, v, fresh) == [k |-> "rep", f |-> f, v |-> v, fresh |-> fresh, whole |-> FALSE]
\* A file whose data was synced before its rename (`write_synced`, `write_durable`): never left empty.
RepWhole(f, v) == [k |-> "rep", f |-> f, v |-> v, fresh |-> FALSE, whole |-> TRUE]
Rm(f) == [k |-> "rm", f |-> f, v |-> 0, fresh |-> FALSE, whole |-> FALSE]
Write(f, v) == [k |-> "write", f |-> f, v |-> v, fresh |-> FALSE, whole |-> FALSE]   \* the user writing a file in place
Sync(f) == [k |-> "sync", f |-> f, v |-> 0, fresh |-> FALSE, whole |-> FALSE]
Send(id) == [k |-> "send", f |-> "server", v |-> id, fresh |-> FALSE, whole |-> FALSE]
If(c, s) == IF c THEN s ELSE <<>>

Dir(op) == op.k \in {"rep", "rm"}

\* The files in `.nv`: a sync of one is of the directory too (`write_durable`), which makes every
\* rename and removal made in it before durable, though not the data of a file renamed there.
Meta == {"ws", "kept", "push", "rest"}
SyncedBy(f, op) == op.f = f \/ (f \in Meta /\ op.f \in Meta /\ Dir(op))

Apply(st, op) ==
  CASE op.k = "app" -> [st EXCEPT ![op.f] = @ \cup {op.v}]
    [] op.k = "rep" /\ op.f = "ws" -> [st EXCEPT !.head = op.v[1], !.pushed = op.v[2], !.wsr = op.v[3], !.base = op.v[4], !.wst = FALSE]
    [] op.k = "rep" /\ op.f = "kept" -> [st EXCEPT !.kept = op.v]
    [] op.k = "rep" /\ op.f = "rest" -> [st EXCEPT !.rest = op.v[1], !.restfrom = op.v[2]]
    [] op.k \in {"rep", "write"} -> [st EXCEPT ![op.f] = op.v]
    [] op.k = "rm" -> [st EXCEPT ![op.f] = 0]

\* A rename that leaves the name on a file whose data may not be on the disk yet.
MayTear(op) ==
  /\ op.k = "rep"
  /\ "sync-whole" \notin Design \/ op.f \in Files   \* with it, a file of nv's own is synced before its rename (a user's file: sync-files)
  /\ ~op.whole
  /\ op.f \in Files => op.v.v # 0                     \* a removal has no data to lose
  /\ \/ FS = "weak"
     \/ FS = "ordered" /\ op.f \in {"push", "rest"}   \* a note takes a name that was free
     \/ FS = "ordered" /\ op.f \in Files /\ op.fresh

\* What a file holds when its name reached the disk without its data.
TornOf(st, f) == IF f = "ws" THEN [st EXCEPT !.wst = TRUE]
                 ELSE IF f = "kept" THEN st
                 ELSE IF f \in Files THEN [st EXCEPT ![f] = Torn]
                 ELSE [st EXCEPT ![f] = 0]   \* an empty note is no note: nv cannot read one

Fold(st, ops) == LET F[i \in 0..Len(ops)] == IF i = 0 THEN st ELSE Apply(F[i - 1], ops[i])
                 IN F[Len(ops)]

\* What the user's writes among ops, reaching the disk in order, leave as each file's last.
Reached(d, ops) == LET F[i \in 0..Len(ops)] ==
                         IF i = 0 THEN d
                         ELSE IF ops[i].k = "write" THEN [F[i - 1] EXCEPT ![ops[i].f] = ops[i].v.v]
                         ELSE F[i - 1]
                   IN F[Len(ops)]

Remove(s, keep) == LET idx == {i \in 1..Len(s) : keep[i]}
                       F[i \in 0..Len(s)] == IF i = 0 THEN <<>> ELSE IF keep[i] THEN Append(F[i - 1], s[i]) ELSE F[i - 1]
                   IN F[Len(s)]

\* ---- The kernel writing back, as each file system may ----
\* The first operation not yet on the disk of file f, if the file system may write it back now.
FirstOf(f) == LET is == {i \in 1..Len(pend) : pend[i].f = f}
              IN IF is = {} THEN 0 ELSE CHOOSE i \in is : \A j \in is : i <= j
FirstDir == LET is == {i \in 1..Len(pend) : Dir(pend[i])}
            IN IF is = {} THEN 0 ELSE CHOOSE i \in is : \A j \in is : i <= j

Writeback(f) ==
  /\ FS # "kill"
  /\ LET i == FirstOf(f)
     IN /\ i # 0
        /\ (FS = "ordered" /\ Dir(pend[i])) => i = FirstDir
        /\ dur' = Apply(dur, pend[i])
        /\ soft' = IF MayTear(pend[i]) THEN soft \cup {f} ELSE soft \ {f}
        /\ durEdits' = Reached(durEdits, <<pend[i]>>)
        /\ pend' = Remove(pend, [j \in 1..Len(pend) |-> j # i])
  /\ after' = FALSE
  /\ UNCHANGED <<obj, commits, vol, prog, server, crashes, edits, restores, lostOwn>>

\* The data of a file renamed into place reaches the disk.
Harden(f) ==
  /\ f \in soft
  /\ soft' = soft \ {f}
  /\ after' = FALSE
  /\ UNCHANGED <<obj, commits, vol, dur, pend, prog, server, crashes, edits, durEdits, restores, lostOwn>>

\* ---- A command, one operation at a time ----
Step ==
  /\ prog # <<>>
  /\ LET op == Head(prog)
     IN CASE op.k = "sync" ->
               \* fsync of the file and of its directory. On ext4 it commits the journal: every
               \* earlier operation goes with it.
               LET last == LET is == {i \in 1..Len(pend) : pend[i].f = op.f}
                           IN IF is = {} THEN 0 ELSE CHOOSE i \in is : \A j \in is : j <= i
                   \* Elsewhere, the file's own, and in `.nv` the directory's renames.
                   keep == [j \in 1..Len(pend) |->
                             IF FS = "ordered" THEN j > last ELSE ~SyncedBy(op.f, pend[j])]
                   gone == Remove(pend, [j \in 1..Len(pend) |-> ~keep[j]])
               IN /\ dur' = Fold(dur, gone)
                  \* The file synced is whole; another whose rename went with the journal may not be.
                  /\ soft' = LET torn == {g \in Named : \E j \in 1..Len(gone) : gone[j].f = g /\ MayTear(gone[j])}
                                 whole == {g \in Named : \E j \in 1..Len(gone) : gone[j].f = g /\ ~MayTear(gone[j])}
                             IN ((soft \ whole) \cup torn) \ {op.f}
                  /\ durEdits' = Reached(durEdits, gone)
                  /\ pend' = Remove(pend, keep)
                  /\ UNCHANGED <<vol, server>>
          [] op.k = "send" ->
               /\ server' = op.v
               /\ UNCHANGED <<vol, dur, soft, pend, durEdits>>
          [] OTHER ->
               /\ vol' = Apply(vol, op)
               /\ IF FS = "kill"
                  THEN /\ dur' = Apply(dur, op) /\ pend' = pend
                       /\ durEdits' = Reached(durEdits, <<op>>)
                  ELSE /\ pend' = Append(pend, op) /\ UNCHANGED <<dur, durEdits>>
               /\ UNCHANGED <<soft, server>>
  /\ prog' = Tail(prog)
  /\ after' = FALSE
  /\ UNCHANGED <<obj, commits, crashes, edits, restores, lostOwn>>

Idle == prog = <<>> /\ ~vol.wst /\ vol.rest = 0
Tree(st) == [a |-> st.a.v, b |-> st.b.v]
Room == Len(obj) < MaxObjs
New == Len(obj) + 1

\* The user writes a file, in place.
Edit(f) ==
  /\ Idle /\ edits < MaxEdits
  /\ prog' = <<Write(f, Val(10 + edits, "u", 0))>>
  /\ edits' = edits + 1
  /\ after' = FALSE
  /\ UNCHANGED <<obj, commits, vol, dur, soft, pend, server, crashes, durEdits, restores, lostOwn>>

\* What recording a state does: the records, then what names them (`ws`, the workspace's file
\* as it is to be). `durable`: the records and the line of the log on the disk first.
Record(n, ws, durable) ==
  <<App("seg", n)>> \o If(durable, <<Sync("seg")>>) \o
  <<App("roots", n)>> \o If(durable, <<Sync("roots")>>) \o
  <<Rep("ws", ws)>> \o If("sync-ws" \in Design, <<Sync("ws")>>)

\* Where the workspace stands, durable, and its copy (`save_durable`): at a commit, a push, a restore.
\* The copy first: the sync of the workspace's file is of the directory too, and makes the copy's
\* rename durable with it. (Written after, the copy's rename was not durable, and the copy read
\* when a later snapshot left the workspace's file empty was older than a push: the push was
\* forgotten. Found by this model at four objects and two edits.)
DurableWs(ws) ==
  IF "keep-ws" \in Design THEN <<RepWhole("kept", ws), RepWhole("ws", ws), Sync("ws")>>
  ELSE <<Rep("ws", ws)>> \o If("sync-ws" \in Design, <<Sync("ws")>>)

\* `nv snapshot`: private, and not synced unless the design says so.
Snapshot ==
  /\ Idle /\ Room /\ Tree(vol) # obj[vol.head]
  /\ obj' = Append(obj, Tree(vol))
  /\ prog' = Record(New, <<New, vol.pushed, restores, vol.base>>, "sync-snap" \in Design)
  /\ after' = FALSE
  /\ UNCHANGED <<commits, vol, dur, soft, pend, server, crashes, edits, durEdits, restores, lostOwn>>

\* `nv commit`: published, and durable before the workspace names it (`log_commits`).
Commit ==
  /\ Idle /\ Room /\ Tree(vol) # obj[vol.base]
  /\ obj' = Append(obj, Tree(vol))
  /\ commits' = commits \cup {New}
  /\ prog' = LET durable == "sync-seg" \in Design \/ "sync-snap" \in Design
             IN <<App("seg", New)>> \o If(durable, <<Sync("seg")>>) \o
                <<App("roots", New)>> \o If(durable, <<Sync("roots")>>) \o
                DurableWs(<<New, vol.pushed, restores, New>>)
  /\ after' = FALSE
  /\ UNCHANGED <<vol, dur, soft, pend, server, crashes, edits, durEdits, restores, lostOwn>>

\* `nv push`: the note, the request, the answer taken in, the note gone.
Push ==
  /\ Idle /\ vol.base # vol.pushed /\ vol.push = 0 /\ server = vol.pushed
  /\ prog' = <<Rep("push", vol.base)>> \o If("sync-note" \in Design, <<Sync("push")>>) \o
             <<Send(vol.base)>> \o DurableWs(<<vol.head, vol.base, restores, vol.base>>) \o <<Rm("push")>>
  /\ after' = FALSE
  /\ UNCHANGED <<obj, commits, vol, dur, soft, pend, server, crashes, edits, durEdits, restores, lostOwn>>

\* `nv restore <dir> <state>`: what is on disk recorded first, the note, the files, where the
\* workspace stands, the note gone.
\* (A state the store does not have is refused: `t \in vol.seg`.) The store and the log are made
\* durable before the note whether or not anything was recorded (`store.durable`, `sync_log`).
Restore(t) ==
  /\ Idle /\ t \in vol.roots /\ t \in vol.seg /\ t # vol.head /\ restores < MaxRestores
  /\ LET dirty == Tree(vol) # obj[vol.head]
         n == IF dirty THEN New ELSE vol.head
         first == IF dirty THEN Record(n, <<n, vol.pushed, restores, vol.base>>, FALSE) ELSE <<>>
         durable == If("sync-seg" \in Design, <<Sync("seg"), Sync("roots")>>)
         files == [f \in Files |-> If(obj[t][f] # Tree(vol)[f],
                                       <<RepNew(f, Val(obj[t][f], "r", restores + 1), Tree(vol)[f] = 0)>>)]
     IN /\ dirty => Room
        /\ obj' = IF dirty THEN Append(obj, Tree(vol)) ELSE obj
        /\ prog' = first \o durable \o <<Rep("rest", <<t, n>>)>> \o If("sync-note" \in Design, <<Sync("rest")>>) \o
                   files["a"] \o files["b"] \o
                   If("sync-files" \in Design, <<Sync("a"), Sync("b")>>) \o
                   DurableWs(<<t, vol.pushed, restores + 1, vol.base>>) \o <<Rm("rest")>>
  /\ restores' = restores + 1
  /\ after' = FALSE
  /\ UNCHANGED <<commits, vol, dur, soft, pend, server, crashes, edits, durEdits, lostOwn>>

\* A restore's write of a user's file that the workspace's file `wsr` says was made.
OwedWrite(ops, i, wsr) ==
  ops[i].k = "rep" /\ ops[i].f \in Files /\ ops[i].v.by = "r" /\ wsr >= ops[i].v.t

\* The machine goes down. What comes up is the disk, with any file renamed into place whose
\* data had not followed left empty; the command that was running is gone.
Crash ==
  /\ crashes < MaxCrashes
  /\ \E tear \in SUBSET soft :
       LET st == IF FS = "kill" THEN vol ELSE dur
           torn0 == LET F[S \in SUBSET Named] == IF S = {} THEN st
                                                ELSE LET h == CHOOSE x \in S : TRUE IN TornOf(F[S \ {h}], h)
                    IN F[tear]
           \* A workspace's file left empty is read from the copy.
           torn == IF "keep-ws" \in Design /\ torn0.wst
                   THEN [torn0 EXCEPT !.head = torn0.kept[1], !.pushed = torn0.kept[2], !.wsr = torn0.kept[3],
                                      !.base = torn0.kept[4], !.wst = FALSE]
                   ELSE torn0
           \* The next command, finding the workspace on a state the store does not have, goes back
           \* to the last commit it has; the files stay as they are, changes not committed.
           kept == IF torn.base \in torn.seg THEN torn.base ELSE torn.pushed
           up == IF "recover" \in Design /\ ~torn.wst /\ (torn.head \notin torn.seg \/ torn.base \notin torn.seg)
                 THEN [torn EXCEPT !.head = kept, !.base = kept]
                 ELSE torn
       IN /\ vol' = up
          /\ dur' = up
          \* A file a restore wrote that the crash lost, under a workspace file that says it was
          \* written: its rename still to reach the disk, or on it without its data.
          \* Only a file's last such write counts: one a later restore wrote over is not owed. (A
          \* file's operations reach the disk in the order they were made, so the last one pending
          \* is the last one made.)
          /\ lostOwn' = \/ \E i \in 1..Len(pend) :
                            /\ OwedWrite(pend, i, st.wsr)
                            /\ ~\E j \in i + 1..Len(pend) : pend[j].f = pend[i].f /\ OwedWrite(pend, j, st.wsr)
                            /\ st[pend[i].f].v # pend[i].v.v
                        \/ \E f \in tear \cap Files : st[f].by = "r" /\ st.wsr >= st[f].t
  /\ soft' = {}
  /\ pend' = <<>>
  /\ prog' = <<>>
  /\ crashes' = crashes + 1
  /\ after' = TRUE
  /\ UNCHANGED <<obj, commits, server, edits, durEdits, restores>>

\* The next command after a crash that left a restore's note finishes it (`restore_noted`): a
\* file on disk that is neither what the restore went from (the note names it) nor what it goes
\* to was written after, and is recorded first, on what it went from; then the files of the state
\* the note names are written, the workspace stands there, and the note goes. In one step, and
\* what the machine comes up to is checked again: with one crash, nothing it does can be lost
\* again. (With `MaxCrashes` above 1 it would have to be the operations of `Restore`, note last.)
Finish ==
  /\ crashes > 0 /\ prog = <<>> /\ ~vol.wst /\ vol.rest # 0
  /\ LET t == vol.rest
         from == vol.restfrom
         n == restores + 1
         edited == {f \in Files : vol[f].v \notin {obj[from][f], obj[t][f]}}
         kept == [f \in Files |-> IF f \in edited THEN vol[f].v ELSE obj[from][f]]
         put(f) == IF obj[t][f] # vol[f].v THEN Val(obj[t][f], "r", n) ELSE vol[f]
         seen == IF edited = {} THEN vol ELSE [vol EXCEPT !.seg = @ \cup {New}, !.roots = @ \cup {New}]
         up == [seen EXCEPT !.a = put("a"), !.b = put("b"), !.head = t, !.wsr = n, !.rest = 0]
     IN /\ obj' = IF edited = {} THEN obj ELSE Append(obj, kept)
        /\ vol' = up
        /\ dur' = up
  /\ restores' = restores + 1
  /\ lostOwn' = FALSE
  /\ after' = TRUE
  /\ UNCHANGED <<commits, soft, pend, prog, server, crashes, edits, durEdits>>

Next ==
  \/ Step \/ Finish
  \/ Snapshot \/ Commit \/ Push
  \/ \E f \in Files : Edit(f)
  \/ \E t \in 1..MaxObjs : Restore(t)
  \/ \E f \in Logs \cup Named : Writeback(f)
  \/ \E f \in Named : Harden(f)
  \/ Crash

Spec == Init /\ [][Next]_vars

\* ---- What the machine must come up to ----

\* Nothing names what the store does not have: a workspace that names a missing state cannot
\* be opened, and one whose own file is empty knows nothing. The log may name a snapshot the
\* machine lost (`nv log` lists it, and going there is refused); never a commit.
NothingNamedIsMissing ==
  after =>
    /\ ~vol.wst
    /\ vol.head \in vol.seg /\ vol.base \in vol.seg /\ vol.pushed \in vol.seg
    /\ vol.roots \cap commits \subseteq vol.seg
    /\ vol.push # 0 => vol.push \in vol.seg
    /\ vol.rest # 0 => vol.rest \in vol.seg

\* A write of the user's that reached the disk is on the disk still, or in a state the store has.
\* (One that never reached it the crash lost, with or without nv.)
NoEditLost ==
  after =>
    \A f \in Files : LET v == durEdits[f] IN
      \/ v = 0
      \/ v \in {vol.a.v, vol.b.v}
      \/ \E id \in vol.seg : id <= Len(obj) /\ v \in {obj[id].a, obj[id].b}

\* Files a restore wrote, with neither the restore's note nor the workspace saying it went there:
\* the next snapshot takes them for the user's edit of the state it stood on. (A restored file
\* left behind because the user's later write to it never reached the disk is the user's write
\* lost, as it would be without nv.)
NoHalfRestoreUnnoted ==
  (after /\ vol.rest = 0) =>
    \A f \in Files : (vol[f].by = "r" /\ vol.wsr < vol[f].t) => vol[f].v = obj[vol.head][f]

\* A file a restore wrote is on the disk if the workspace's file that says the restore was done is,
\* and the restore's note is gone (with the note, the next command writes the files again).
NoOwnWriteLost == (after /\ vol.rest = 0) => ~lostOwn

\* A push the server took is known to the workspace, or noted as not heard back from: else the
\* workspace takes its commit for one not pushed, and may amend it or set it aside.
NoPushForgotten ==
  after => (server # vol.pushed => vol.push # 0)
=============================================================================
