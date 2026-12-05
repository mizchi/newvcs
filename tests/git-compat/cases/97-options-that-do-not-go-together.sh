# Options Git will not take together, and refuses with nothing done (sixteenth round: nv deleted
# the tag or the branch, made a branch of the name given after `--show-current`, and aborted the
# merge). Where Git says why in a line, nv says the same; where it prints its usage, nv refuses as
# not supported, and either way nothing is done.
git init -q -b main repo && cd repo
echo a > f && git add f && git commit -q -m one && git branch b1 && git tag v1 && git tag v2 && git tag v3
git tag -l -d v1; echo "tag -l -d: $?"
git tag --list -d v1; echo "tag --list -d: $?"
git tag -d -l v1; echo "tag -d -l: $?"
git tag -a -d v2 > /dev/null 2>&1 || echo "tag -a -d: refused"
git tag -m x -d v3 > /dev/null 2>&1 || echo "tag -m x -d: refused"
git tag -d -m x v3 > /dev/null 2>&1 || echo "tag -d -m x: refused"
git tag
git branch --show-current -D b1 > /dev/null 2>&1 || echo "branch --show-current -D: refused"
git branch -d --show-current b1 > /dev/null 2>&1 || echo "branch -d --show-current: refused"
git branch --show-current extra; echo "branch --show-current extra: $?"
git branch
git switch -q -c side && echo s > f && git commit -q -a -m s && git switch -q main && echo m > f && git commit -q -a -m m
git merge side > /dev/null; echo "merge: $?"
git merge --abort extra > /dev/null 2>&1 || echo "merge --abort extra: refused"
git status --porcelain
git merge --abort; echo "merge --abort: $?"
git status --porcelain
