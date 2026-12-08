#!/bin/sh
# "held-up" (round 19): with something of the developer's staged, a `git commit` of the developer's
# made as soon as nv's commit moved the branch is refused until Git's index is nv's commit's.
. "$(dirname "$0")/common.sh"; fresh held-up
echo s1 > s; git add s; echo agent >> a.txt
h0=$(git rev-parse HEAD)
NV_PAUSE_AT=publish-step-index-up "$NV" commit . agent >/dev/null 2>&1 & nv=$!
i=0; while [ "$(git rev-parse HEAD)" = "$h0" ] && [ $i -lt 1000 ]; do i=$((i+1)); sleep 0.01; done
git commit -q --allow-empty -m developer 2>/dev/null
wait $nv
git show HEAD:a.txt | grep -q agent && verdict ok
verdict no "the developer's commit took a.txt back to before nv's commit"
