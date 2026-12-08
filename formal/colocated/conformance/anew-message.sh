#!/bin/sh
# "anew-message" (F9, proposed): the step's Git killed after it moved the branch (here by its own
# post-commit hook), with HEAD's log written anew first. nv's commit is found by its message, and
# Git's index is brought up to it.
. "$(dirname "$0")/common.sh"; fresh anew-message
printf '#!/bin/sh\n[ -n "$NV_PUBLISHING" ] || exit 0\ngit reflog expire --expire=all --all\nkill -9 $PPID\n' > .git/hooks/post-commit
chmod +x .git/hooks/post-commit
echo agent >> a.txt
"$NV" commit . agent > "$top/anew-message.out" 2>&1
[ "$(git log -1 --format=%s)" = agent ] && [ -z "$(git status --porcelain)" ] && verdict ok
verdict no "after commit '$(git log -1 --format=%s)' Git's index is not its commit's ($(git status --porcelain | tr '\n' ' ')); nv said: $(head -1 "$top/anew-message.out")"
