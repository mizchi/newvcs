# A directory the user's own removal left empty stays after `reset --hard`, as Git leaves it: Git
# removes only the directories its own removals empty (thirty-eighth round: nv removed `d/g` and
# `d`).
git init -q -b main repo && cd repo
echo a > a && git add -A && git commit -q -m init
mkdir -p d/g && echo h > d/g/h && git add -A && git commit -q -m two
rm d/g/h && git add -A
git reset -q --hard HEAD~1; echo "rc=$?"
ls -d d d/g 2>&1
mkdir -p e/f && echo x > e/f/x && git add -A && git commit -q -m three
git reset -q --hard HEAD~1; echo "rc=$?"
ls -d e 2>&1
