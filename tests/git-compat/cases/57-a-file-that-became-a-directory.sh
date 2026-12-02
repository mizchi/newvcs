# A file that became a directory and a directory that became a file, added and then taken out
# of the index again (mizchi/newvcs#39).
git init -q -b main repo && cd repo
echo f > f && mkdir d && echo x > d/x.txt && echo k > keep && git add . && git commit -qm first
echo "--- a file became a directory, all added"
rm f && mkdir f && echo in > f/in.txt && git add -A && git status --porcelain
echo "--- restore --staged of the new side"
git restore --staged f/in.txt; echo "exit: $?"; git status --porcelain
git add -A
echo "--- restore --staged of the name"
git restore --staged f; echo "exit: $?"; git status --porcelain
git add -A && git commit -qm "f is a directory"
echo "--- a directory became a file, all added"
rm -r f && echo back > f && git add -A && git status --porcelain
echo "--- restore --staged of one file below"
git restore --staged f/in.txt; echo "exit: $?"; git status --porcelain
git add -A
echo "--- restore --staged of the name"
git restore --staged f; echo "exit: $?"; git status --porcelain
git add -A && git commit -qm "f is a file again" && git ls-tree -r --name-only HEAD
