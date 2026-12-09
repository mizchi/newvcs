# `checkout -b feat/x HEAD` where a branch `feat` stands in the way: Git finds that only as it
# writes the branch, after it has named the files that differ, and so names them first. The
# thirtieth round's twin tester found nv named none. With no commit to start from, Git goes over
# no files, and names none; a name that is no branch's, or one there already, is refused first.
git init -q -b main repo && cd repo
echo a > a && echo b > b && git add a b && git commit -q -m first && git branch feat
echo more >> a && rm b && echo c > c && git add c
git checkout -b feat/x HEAD; echo "exit $?"
git checkout -b feat/x main; echo "exit $?"
git switch -c feat/x HEAD; echo "exit $?"
git checkout -q -b feat/x HEAD; echo "exit $?"
git checkout -b feat/x; echo "exit $?"
git checkout -b feat HEAD; echo "exit $?"
git checkout -b 'feat/x y' HEAD; echo "exit $?"
git checkout -b HEAD HEAD; echo "exit $?"
git branch -D feat >/dev/null && git branch feat/y/z
git checkout -b feat/y HEAD; echo "exit $?"
git status --short
git branch
