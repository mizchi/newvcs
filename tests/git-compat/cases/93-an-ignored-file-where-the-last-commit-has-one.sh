# A file the rules leave out, at a path the last commit has and the index no longer has (moved,
# or taken out with `rm --cached`): to Git it is untracked and ignored, not listed and not added
# (fifteenth round: nv listed it and `add -A` committed it).
git init -q -b main repo && cd repo
printf 'three\none\n' > x.log && printf 'keep\n' > keep.log && git add -A && git commit -q -m one
mkdir k && mv x.log k/l && git add -A
printf '*.log\n' > .gitignore
printf 'six\n' > x.log
git status --porcelain
git add -A; git status --porcelain
git commit -q -m after; git ls-tree -r --name-only HEAD; git rev-parse HEAD
echo "--- taken out with rm --cached, then changed"
git rm -q --cached keep.log && printf 'changed\n' > keep.log
git status --porcelain
git add -A; git status --porcelain
git commit -q -m dropped; git ls-tree -r --name-only HEAD
