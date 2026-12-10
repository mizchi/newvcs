# A reset to a commit without another repository's commit, run from inside that commit's
# directory, empty: the directory someone stands in stays, as Git leaves it, and so does one
# above it. A review of the thirty-second round's pull request found nv remove it.
"$REAL_GIT" init -q -b main src && cd src && echo a > a && "$REAL_GIT" add a && "$REAL_GIT" commit -q -m one || exit 99
"$REAL_GIT" update-index --add --cacheinfo 160000,06daa3ed43e9b33a1343cc1e431775a3b31b57cc,sm || exit 99
"$REAL_GIT" update-index --add --cacheinfo 160000,2222222222222222222222222222222222222222,d/sub && "$REAL_GIT" commit -q -m two || exit 99
cd .. && git clone -q src w && cd w || exit 99
(cd sm && git reset -q --hard HEAD~1; echo "reset: $?")
ls -A | grep -v '^\.nv$' | grep -v '^\.git$'
git status --short
git reset -q --hard origin/main && ls -A | grep -v '^\.nv$' | grep -v '^\.git$'
(cd d/sub && git reset -q --hard HEAD~1; echo "reset: $?")
ls -A | grep -v '^\.nv$' | grep -v '^\.git$'
ls -A d
git reset -q --hard origin/main && mkdir sm/x
(cd sm/x && git reset -q --hard HEAD~1; echo "reset: $?")
ls -A | grep -v '^\.nv$' | grep -v '^\.git$'
ls -A sm
git status --short
git reset -q --hard origin/main && rmdir sm/x && git reset -q --hard HEAD~1
ls -A | grep -v '^\.nv$' | grep -v '^\.git$'
