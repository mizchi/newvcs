# `checkout` of a branch, or of a new one from a commit, in the middle of a merge whose files are
# all settled goes there, carrying what is staged, and leaves the merge behind: the next commit has
# one parent (fortieth round: nv refused it in `switch`'s words, and made a merge commit).
# `commit -a` after a merge was left behind with a file unmerged stages it and commits.
git init -q -b main repo && cd repo
printf 'a\nb\nc\n' > h && echo f0 > f && git add -A && git commit -q -m base
git checkout -q -b side
printf 'a\nB side\nc\n' > h && git commit -q -a -m side
git checkout -q main
printf 'a\nB main\nc\n' > h && git commit -q -a -m A
echo f1 > f && git commit -q -a -m B
git merge -q side
printf 'a\nresolved\nc\n' > h && git add h
git checkout -b x HEAD~1
echo "exit $?"
git status --porcelain
git commit -q -m after && git log --format='%s %p' -3
cat f
git checkout -q main
git merge -q side
printf 'a\nresolved\nc\n' > h && git add h
git checkout main
echo "exit $?"
git status --porcelain
git commit -q -m again && git log --format='%s %p' -2
git merge -q side
printf 'a\nresolved again\nc\n' > h && git add h
git checkout side
echo "exit $?"
git status --porcelain
git reset -q --hard
git merge -q x
git status --porcelain
git checkout -b other
echo "exit $?"
printf 'a\nsettled\nc\n' > h
git commit -q -a -m settled
echo "exit $?"
git status --porcelain
git log --format='%s %p' -2
git checkout -q main
git merge -q side
git checkout -b unsettled
git status --porcelain
printf 'a\nnow settled\nc\n' > h
git commit -a -q -m unsettled
echo "exit $?"
git status --porcelain
git log --format='%s %p' -2
