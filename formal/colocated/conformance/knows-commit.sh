#!/bin/sh
# "knows-commit": a `git reset --soft` while the step's `git commit` runs (here a slow pre-commit hook)
# makes Git's commit fail; nv does not take the commit HEAD was reset to for the one it published.
. "$(dirname "$0")/common.sh"; fresh knows-commit
echo two > b; git add b; git commit -qm second; "$NV" reconcile . >/dev/null
printf '#!/bin/sh\nsleep 2\n' > .git/hooks/pre-commit; chmod +x .git/hooks/pre-commit
echo agent >> a.txt
"$NV" commit . agent > "$top/knows-commit.out" 2>&1 & nv=$!
sleep 1; git reset -q --soft HEAD~
wait $nv; said=$(tail -1 "$top/knows-commit.out")
case "$said" in
  "$(git rev-parse HEAD) "*) verdict no "nv said it published $said, which is the commit HEAD was reset to ($(git log -1 --format=%s))" ;;
esac
verdict ok
