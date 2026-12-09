# What `push` says of what it moved, or that nothing moved; which of origin's branches `branch -d`
# says a branch was merged to; and the line saying what a new branch follows, after the files that
# differ. The thirty-second round found `push` say nothing, `branch -d` name origin's branch of
# the deleted branch's own name, and the line before the files.
"$REAL_GIT" init -q -b main src && cd src && echo a > a && "$REAL_GIT" add a && "$REAL_GIT" commit -q -m base || exit 99
"$REAL_GIT" checkout -q -b dev && echo d > d && "$REAL_GIT" add d && "$REAL_GIT" commit -q -m dev && "$REAL_GIT" checkout -q main || exit 99
cd .. && "$REAL_GIT" clone -q --bare src origin && git clone -q origin w && cd w || exit 99
top=$(cd .. && pwd)
git push 2>&1 | sed "s|$top|TOP|"
echo b > b && git add b && git commit -q -m b
git push 2>&1 | sed "s|$top|TOP|"
git push 2>&1 | sed "s|$top|TOP|"
echo c > c && git add c && git commit -q -m c
git push -q 2>&1; echo "push -q: $?"
git checkout -q -b fresh
git push origin fresh 2>&1 | sed "s|$top|TOP|"
git checkout -q main
git branch feat origin/dev
git branch -d feat 2>&1; echo "branch -d: $?"
echo changed > a
git checkout -b x origin/dev 2>/dev/null; echo "checkout -b: $?"
git switch -c y origin/dev 2>/dev/null; echo "switch -c: $?"
git checkout -q main 2>&1
git branch -d x 2>&1; echo "branch -d: $?"
"$REAL_GIT" -C ../origin for-each-ref --format='%(refname) %(objectname:short)'
# Refused, in Git's words, quiet or not: work there that is not here, then work here is behind.
(cd ../src && "$REAL_GIT" pull -q ../origin main && echo n > n && "$REAL_GIT" add n && "$REAL_GIT" commit -q -m n && "$REAL_GIT" push -q ../origin main) || exit 99
git push 2>&1 | sed "s|$top|TOP|"
git push -q 2>&1 | sed "s|$top|TOP|"
git fetch -q
git push 2>&1 | sed "s|$top|TOP|"
git config advice.pushNonFFCurrent false
git push 2>&1 | sed "s|$top|TOP|"
git push; echo "push: $?"
