#!/bin/sh
# "follow-line": a `git commit` of the developer's after `nv commit` began and before it took the lock,
# `nv commit` killed while its step makes the commit: the next command takes nv's commit in as the
# workspace's own, not as one Git made on its own.
. "$(dirname "$0")/common.sh"; fresh follow-line
printf '#!/bin/sh\nsleep 2\n' > .git/hooks/pre-commit; chmod +x .git/hooks/pre-commit
echo agent >> a.txt
NV_PAUSE_AT=snapshot-looked "$NV" commit . agent >/dev/null 2>&1 & nv=$!
sleep 1; echo s1 > s; git add s; git commit -q --no-verify -m developer
await "publish-step $PWD"; kill -9 $nv
while pgrep -f "publish-step $PWD" >/dev/null; do sleep 0.1; done
said=$("$NV" reconcile . 2>&1)
case "$said" in *"an earlier \`nv commit\` made"*) verdict ok ;; esac
verdict no "the next command said: $said"
