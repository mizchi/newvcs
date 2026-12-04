# Names that differ only in case. On a file system that folds them (macOS, Windows), Git takes
# the file under its other spelling for the same file; where they are two names, two files.
# Either way nv says what Git says (mizchi/newvcs#9).
git init -q -b main repo && cd repo
echo w > way && mkdir d && echo x > d/x.txt && echo a > a.txt && git add . && git commit -qm first
echo "--- git rm, then add under another spelling"
git rm -q way; echo W > WAY; git add WAY; echo "add: $?"; git status --porcelain
git commit -qm "way to WAY"; echo "commit: $?"; git ls-tree -r --name-only HEAD
echo "--- a directory renamed only in case"
mv d tmp-d && mv tmp-d D; git add -A; git status --porcelain
git commit -qm "d to D"; echo "commit: $?"; git ls-tree -r --name-only HEAD
echo "--- a file renamed only in case with git mv"
git mv a.txt A.txt; echo "mv: $?"; git status --porcelain
git commit -qm "a to A"; echo "commit: $?"; git ls-tree -r --name-only HEAD; ls
git log --oneline
echo "--- git rm, then add the same content under another spelling"
echo s > same && git add same && git commit -qm same
git rm -q same; echo s > SAME; git add SAME; echo "add: $?"; git status --porcelain
git commit -qm "same to SAME"; echo "commit: $?"; git ls-tree -r --name-only HEAD
echo "--- a directory renamed only in case with git mv"
mkdir e && echo y > e/y.txt && git add e && git commit -qm e
git mv e E; echo "mv: $?"; git status --porcelain; ls
