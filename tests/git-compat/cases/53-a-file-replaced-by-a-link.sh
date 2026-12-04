# A file replaced by a link, and a link by a file: its type changed, as Git says
# (mizchi/newvcs#11: shown as modified).
git init -q -b main repo && cd repo
echo a > f && echo b > g && ln -s g l && git add . && git commit -qm first
rm f && ln -s g f && rm l && echo plain > l
echo "--- unstaged"
git status --porcelain; git status --short; git status
git diff --name-status; git diff --stat; git diff; git diff --diff-filter=T --name-only
echo "--- staged"
git add f l
git status --porcelain; git status
git diff --cached --name-status; git diff --cached --stat; git diff --cached
git commit -qm "types changed"; echo "commit: $?"
git show --name-status --format=%s HEAD
