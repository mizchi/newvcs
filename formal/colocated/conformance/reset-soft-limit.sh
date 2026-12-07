#!/bin/sh
# A limitation, not a choice of the design (README.md, "What it lets pass"): `git reset --soft` takes
# no lock nv can hold. Made after nv copied Git's index and before the step's Git read HEAD (Git made
# slow to start), the commit is made on the commit HEAD was reset to, from nv's copy: what the reset
# left staged is in nv's commit, as it would be in a `git commit` the developer started just after.
# Says `held` when nv's commit has nv's change alone, which nv does not promise here.
. "$(dirname "$0")/common.sh"; fresh reset-soft-limit
echo two > b; git add b; git commit -qm second; "$NV" reconcile . >/dev/null
echo agent >> a.txt
NV_REAL_GIT="$here/slowgit.sh" SLOW_AT=stepgit "$NV" commit . agent >/dev/null 2>&1 & nv=$!
await "slowgit.sh -C .* commit"; git reset -q --soft HEAD~
wait $nv
[ "$(git show --name-only --format= HEAD | tr '\n' ' ')" = "a.txt " ] && verdict ok
verdict no "nv's commit '$(git log -1 --format=%s)' on '$(git log -1 --skip=1 --format=%s)' has $(git show --name-status --format= HEAD | tr '\n\t' '  ')"
