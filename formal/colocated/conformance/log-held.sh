#!/bin/sh
# "log-held" (F8, proposed): a hook refuses nv's commit, and the developer commits once the step has
# let go of Git's index lock and before `nv commit` reads HEAD's log (here a process the hook left,
# which holds the step's output open meanwhile). nv does not take the developer's commit for its own.
. "$(dirname "$0")/common.sh"; fresh log-held
cat > .git/hooks/pre-commit <<'HOOK'
#!/bin/sh
[ -n "$NV_PUBLISHING" ] || exit 0
( unset GIT_INDEX_FILE NV_PUBLISHING
  while [ -e .git/index.lock ]; do sleep 0.02; done
  git commit -q --no-verify --allow-empty -m developer; sleep 1 ) &
echo "refused by the hook" >&2; exit 1
HOOK
chmod +x .git/hooks/pre-commit
echo agent >> a.txt
"$NV" commit . agent > "$top/log-held.out" 2>&1
said=$(tail -1 "$top/log-held.out")
case "$said" in
  "$(git rev-parse HEAD)"*) verdict no "nv said it published $said, which is the developer's commit ($(git log -1 --format=%s))" ;;
esac
verdict ok
