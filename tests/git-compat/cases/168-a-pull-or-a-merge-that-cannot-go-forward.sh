# A pull of a branch that has gone another way than this one, told neither how to join them nor
# to go only forward, says how it may be told; one told to go only forward, and such a merge, say
# that branches that went apart cannot, unless `advice.diverging` is off. The thirty-second
# round's twin found neither hint said.
"$REAL_GIT" init -q -b main src && cd src && echo a > a && "$REAL_GIT" add a && "$REAL_GIT" commit -q -m base || exit 99
cd .. && "$REAL_GIT" clone -q --bare src origin && git clone -q origin w && cd w || exit 99
top=$(cd .. && pwd)
# A hint's empty line is "hint: " to Git 2.43 and "hint:" to 2.45 and later, and the way to turn
# it off `git config` to 2.43 and `git config set` to 2.56, which nv speaks: what is printed is
# kept aside and said in the later Git's words (case 169 has them as they are).
exec 4>&1 >"$top/said"
echo b > b; git add b; git commit -q -m b
git branch old HEAD~1
(cd ../src && echo n > n && "$REAL_GIT" add n && "$REAL_GIT" commit -q -m n && "$REAL_GIT" push -q ../origin main) || exit 99
git pull 2>&1 | sed "s|$top|TOP|"
git pull --ff-only 2>&1 | sed "s|$top|TOP|"
git merge --ff-only origin/main 2>&1; echo "merge: $?"
git checkout -q -b side old; echo s > s; git add s; git commit -q -m s
git merge --ff-only main 2>&1; echo "merge: $?"
git config advice.diverging false
git merge --ff-only main 2>&1; echo "merge: $?"
git checkout -q main
git pull --ff-only 2>&1; echo "pull: $?"
git log --oneline
# A branch origin has deleted is not fetched, whatever is still here of it: nothing to merge with.
(cd ../src && "$REAL_GIT" branch gone && "$REAL_GIT" push -q ../origin gone) || exit 99
git fetch -q && git switch -q gone && echo g > g && git add g && git commit -q -m g
"$REAL_GIT" -C ../origin branch -q -D gone || exit 99
git pull 2>&1; echo "pull: $?"
git pull --ff-only 2>&1; echo "pull --ff-only: $?"
git status --short --branch
exec 1>&4
sed -e 's/^hint: $/hint:/' -e 's/"git config advice\./"git config set advice./' "$top/said"
