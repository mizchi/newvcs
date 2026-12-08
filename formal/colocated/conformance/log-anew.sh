#!/bin/sh
# "log-anew" (F7): HEAD's log written anew under nv's commit (here by a post-commit hook, as Git's
# background maintenance or a `gc` does); the commit is found anyway, and Git's index brought up.
. "$(dirname "$0")/common.sh"; fresh log-anew
for i in 1 2 3; do echo $i >> a.txt; git commit -qam pad$i; done
printf '#!/bin/sh\ngit reflog expire --expire=all --all\n' > .git/hooks/post-commit; chmod +x .git/hooks/post-commit
echo first >> a.txt; echo new > new.txt
"$NV" commit . first >/dev/null 2>&1
[ "$(git log -1 --format=%s)" = first ] && [ -z "$(git status --porcelain)" ] && verdict ok
verdict no "after commit '$(git log -1 --format=%s)' Git's index is not its commit's: $(git status --porcelain | tr '\n' ' ')"
