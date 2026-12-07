# The eighteenth round's findings in `nv git` against Git (mizchi/newvcs#49): each a line here
# before it was fixed.
git init -q -b main repo && cd repo
# F1: `merge --abort` where the other side removed a file and an untracked one of that name has
# been written since: Git refuses, and keeps the file.
printf '1\n2\n3\n' > c; echo a > a; git add .; git commit -qm one
git branch topic
git rm -q a; printf '1\nX\n3\n' > c; git commit -qam two
git switch -q topic
printf '1\nY\n3\n' > c; git commit -qam three
git merge main >/dev/null 2>&1; echo "merge $?"
echo 'precious, never committed' > a
git merge --abort; echo "merge --abort $?"
cat a
rm a; git merge --abort; echo "merge --abort $?"
git status --porcelain
cd .. && git init -q -b main mv && cd mv
# F3: a file staged under a directory gone from disk, and a move onto that directory's name.
mkdir -p d/e D; echo f > d/e/f; echo 'staged only' > D/x; git add -A
rm -r D
git mv d D; echo "mv $?"
git status --porcelain
git restore D/x; echo "restore $?"
cat D/x
git status --porcelain
