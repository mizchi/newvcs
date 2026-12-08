#!/bin/sh
# "repair-held": the step killed after Git moved the branch and before Git's index is brought up;
# `nv commit` lets go of the lock it left only once the index is the commit's. A `git commit` of the
# developer's made while nv finishes the step's work does not undo nv's commit. (Git is made slow
# at the repair's first command, to show the gap.)
. "$(dirname "$0")/common.sh"; fresh repair-held
echo s1 > s; git add s; echo agent >> a.txt
NV_REAL_GIT="$here/slowgit.sh" SLOW_AT=repair NV_PAUSE_AT=publish-step-index-up "$NV" commit . agent >/dev/null 2>&1 & nv=$!
await "publish-step $PWD"; sleep 0.5; pkill -9 -f "publish-step $PWD"; sleep 0.5
git commit -q -m developer 2>/dev/null
wait $nv
git show HEAD:a.txt | grep -q agent && verdict ok
verdict no "the developer's commit ($(git log -1 --format=%s)) took a.txt back to before nv's commit"
