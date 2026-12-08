#!/bin/sh
# "wait-git-alive": `nv commit` and its step killed after the step started its Git and before that
# Git took the lock on nv's copy of the index (Git made slow to start). The next command waits for
# that Git; it does not remove the copy from under it, and no commit of an empty index is made.
. "$(dirname "$0")/common.sh"; fresh wait-git-alive
echo agent >> a.txt
NV_REAL_GIT="$here/slowgit.sh" SLOW_AT=stepgit "$NV" commit . agent >/dev/null 2>&1 & nv=$!
await "slowgit.sh -C .* commit"; kill -9 $nv; pkill -9 -f "publish-step $PWD"
"$NV" reconcile . >/dev/null 2>&1
while pgrep -f "slowgit.sh -C $PWD" >/dev/null || pgrep -f "git -C $PWD commit" >/dev/null; do sleep 0.1; done
[ -n "$(git ls-tree --name-only HEAD a.txt)" ] && verdict ok
verdict no "commit '$(git log -1 --format=%s)' removed every file: $(git show --stat --format= HEAD | tail -1)"
