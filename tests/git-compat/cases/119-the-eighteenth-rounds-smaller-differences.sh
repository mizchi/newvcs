# The eighteenth round's smaller differences in `nv git` against Git (mizchi/newvcs#49).
git init -q -b main repo && cd repo
# F6: a branch with no commit yet. HEAD names nothing to reset to or to merge into.
echo a > a; git add a
git rev-parse --abbrev-ref HEAD; echo "rev-parse $?"
git merge --no-ff -m x main; echo "merge $?"
git reset --soft HEAD; echo "reset --soft $?"
git reset HEAD; echo "reset HEAD $?"
git status --porcelain
git reset -- a; echo "reset -- a $?"
git status --porcelain
git add a; git reset; echo "reset $?"
git status --porcelain
# F7: a commit of the empty tree. Named through the commit in other ways (`ls-tree -r HEAD^{tree}`,
# `diff HEAD^{tree}`, `HEAD:`) it is refused: nv stores no object for it (docs/git.md).
git commit -q --allow-empty -m empty
git rev-parse 'HEAD^{tree}'
git ls-tree HEAD; echo "ls-tree HEAD $?"
git cat-file -t 'HEAD^{tree}'
git add a; git commit -qm one
git ls-tree HEAD~1; echo "ls-tree HEAD~1 $?"
git diff --stat HEAD~1 HEAD
git rm -q a; git commit -qm gone
git ls-tree -r HEAD; echo "ls-tree $?"
# F12: only a fast-forward asked for, none to be had, and something staged.
cd .. && git init -q -b main ff && cd ff
echo a > a; git add a; git commit -qm one
git branch other
echo b > b; git add b; git commit -qm two
git switch -q other; echo c > c; git add c; git commit -qm three
echo d > d; git add d
git merge --ff-only main; echo "merge --ff-only $?"
git status --porcelain
# F4: a merge settled by hand: its file differs from both parents. Git names it in a combined
# diff; the lines of that diff nv does not write, and refuses.
cd .. && git init -q -b main merged && cd merged
echo base > c; echo k > k; git add .; git commit -qm one
git branch other
echo ours > c; git commit -qam ours
git switch -q other; echo theirs > c; echo k2 > k; git commit -qam theirs
git switch -q main
git merge other >/dev/null; echo settled > c; git add c; git commit -qm merged
git show --name-only
git show --name-status --format=%s
git show --name-only --format=
git show --stat --format=%s
git log -p -n1 --format=%s
