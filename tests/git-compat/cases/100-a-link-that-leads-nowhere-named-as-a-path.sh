# A link that leads nowhere is a file to Git, named without `--` as named with it: Git looks at
# the name, not at where it leads (sixteenth round: nv took it for an ambiguous argument).
git init -q -b main repo && cd repo
echo a > f && ln -s nowhere l && git add f l && git commit -q -m one
git diff l; echo "diff: $?"
git diff --cached l; echo "diff --cached: $?"
git diff --name-only HEAD l; echo "diff HEAD: $?"
rm l && ln -s elsewhere l
git diff --stat l
git diff --name-status HEAD l
git add l && git diff --cached --name-only l
git show --format=%s --name-only HEAD -- l
git reset -q l; git status --porcelain
