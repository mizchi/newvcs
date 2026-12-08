#!/bin/sh
# "step-lock-handed" (F6): `nv commit` killed after it started its step and before the step ran
# (paused at `publish-step-begun`). The next `nv commit` waits for that step, which makes its
# commit from the copy nv built for it; the next is made on it.
. "$(dirname "$0")/common.sh"; fresh step-lock-handed
echo first >> a.txt
NV_PAUSE_AT=publish-step-begun "$NV" commit . first >/dev/null 2>&1 & nv=$!
sleep 0.5; kill -9 $nv; wait $nv 2>/dev/null
echo second > new.txt; "$NV" commit . second >/dev/null 2>&1
while pgrep -f "publish-step $PWD" >/dev/null; do sleep 0.1; done
[ "$(git log --format=%s -2 | tr '\n' ' ')" = "second first " ] && [ "$(git show --format= --name-only HEAD~1)" = a.txt ] &&
  [ -z "$(git status --porcelain)" ] && verdict ok
verdict no "log: $(git log --format=%s -3 | tr '\n' ' ')'$(git log -1 --format=%s)' has$(git show --stat --format= HEAD | tail -1)"
