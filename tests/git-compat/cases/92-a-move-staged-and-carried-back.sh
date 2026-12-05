# A move staged (`git mv D x`) and carried to a branch that has no D: there the removal of D is no
# difference from HEAD any more, and back on the branch that has D, Git writes D and has it in its
# index again (fifteenth round: nv wrote D and left it out of the index, and the next commit
# removed it).
git init -q -b main repo && cd repo
echo s > s && git add -A && git commit -q -m base
git switch -q -c b2 && echo d > D && git add D && git commit -q -m "add D"
git mv D x
git switch -q main; echo "switch: $?"
git status --porcelain; ls
git checkout -q b2; echo "checkout: $?"
git status --porcelain; ls
git commit -q -m next; git ls-tree -r --name-only HEAD; git rev-parse HEAD
echo "--- taken out of the index and off the disk, carried to a branch without it"
git rm -q --cached x && rm x
git switch -q main; echo "switch: $?"
git status --porcelain
git switch -q b2; echo "switch: $?"
git status --porcelain; ls
