# What the twentieth round found in `nv git` against Git (mizchi/newvcs#49).
git init -q -b main repo && cd repo
# G3: `merge --abort` where a file the merge staged was edited after it stopped. Git refuses and
# names the first such file the last commit has, else the first it does not have; nv put every
# file back and lost the edits.
printf '1\n2\n3\n' > f; echo s > s; echo t > t; git add .; git commit -q -m base
git switch -q -c side; printf '1\nS\n3\n' > f; echo s2 >> s; echo t2 >> t; echo new > n; git add n; git commit -q -a -m side
git switch -q main; printf '1\nM\n3\n' > f; git commit -q -a -m main
git merge side > /dev/null; echo "merge $?"
echo "edit n" >> n
git merge --abort; echo "abort $?"
git status --porcelain
echo "edit t" >> t; echo "edit s" >> s
git merge --abort; echo "abort $?"
git status --porcelain
cat n s t
# Put back as the index has them, and the file the merge left with both sides edited: that one
# Git puts back whatever it holds, and so does a file the merge staged and that is gone.
git checkout -- n s t; echo more >> f; rm t
git merge --abort; echo "abort $?"
git status --porcelain
cat f s
ls
# G6: a pattern whose directory is a link now. Git refuses it as it refuses the path; nv staged
# the removal of what the directory had held.
mkdir -p d/e real; echo deep > d/e/a; echo r > real/f; git add d real; git commit -q -m dirs
rm -r d; ln -s real d
git add 'd/*'; echo "add $?"
git add 'd/e/*'; echo "add $?"
git status --porcelain
# G7: a file named with no `--` and no revision before it is a path to `show`, and to `rev-parse`
# from the first name that is no revision; nv said they were neither.
rm d; git checkout -q -- d
git show --stat --format=%s s; echo "show $?"
git show --format=%s s; echo "show $?"
git rev-parse HEAD s f; echo "rev-parse $?"
git rev-parse HEAD s nothing; echo "rev-parse $?"
git rev-parse nothing s; echo "rev-parse $?"
echo x >> s; git commit -q -am "s again"
git show --stat --format=%s s; echo "show $?"
git show --format=%s f s; echo "show $?"
# G5: a file whose mode alone changed on one side and whose content changed on the other merges
# with nothing said of it, binary or not; nv took a binary one for a conflict, and said
# "Auto-merging" of a text one.
git switch -q -c modes
printf '\000bin' > g.bin; printf 'text\n' > g.txt; git add g.bin g.txt; git commit -q -m base
git switch -q -c only-mode; chmod 755 g.bin g.txt; git commit -q -a -m 'mode only'
git switch -q modes; printf '\000bin2' > g.bin; printf 'more text\n' > g.txt; git commit -q -a -m content
git merge -m merged only-mode; echo "merge $?"
git status --porcelain; git ls-tree HEAD g.bin; git ls-tree HEAD g.txt
git switch -q only-mode; git merge -m merged-back modes; echo "merge $?"
git ls-tree HEAD g.bin; git ls-tree HEAD g.txt
# G4: a file staged with CRLF and never committed, then `text=auto`: Git's index has CRLF for it,
# so Git keeps them; nv asked only what the last commit had, and stored LF.
printf 'alpha\r\niota\r\n' > A; git add A
printf '* text=auto\n' > .gitattributes
git status --porcelain
git add -A; git commit -q -m crlf; git rev-parse HEAD; git ls-tree HEAD A
# G8: `restore --staged .` where the index has nothing, and the stat of a binary file whose mode
# alone changed.
cd .. && git init -q -b main two && cd two
echo one > d; git add d; git commit -q -m c1
git rm -q d; git commit -q -m c2
git restore --staged .; echo "restore $?"
printf 'ab\0cd' > b2; git add b2; git commit -q -m c3; chmod +x b2; git diff --stat
git add b2; git diff --cached --stat; git commit -q -m c4; git show --stat --format=%s
echo e >> b2; git add b2; git reset -q --mixed b2; echo "reset $?"; git reset --mixed -- b2 2>&1; git status --porcelain
