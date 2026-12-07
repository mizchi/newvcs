#!/bin/sh
# "staged-locked": what the developer stages after `nv commit` read whether anything is staged, and
# before it took Git's index lock, is not taken into nv's commit. Here `s` is staged with what is not
# on disk (the file put back), so nv has no change of its own there.
. "$(dirname "$0")/common.sh"; fresh staged-locked
echo agent >> a.txt
NV_PAUSE_AT=snapshot-looked "$NV" commit . agent >/dev/null 2>&1 & nv=$!
sleep 1; echo s1 > s; git add s; echo s0 > s
wait $nv
[ "$(git diff --cached --name-only)" = s ] && [ "$(git show --name-only --format= HEAD)" = a.txt ] && verdict ok
verdict no "nv's commit has $(git show --name-only --format= HEAD | tr '\n' ' ')and the developer's staging of s is gone"
