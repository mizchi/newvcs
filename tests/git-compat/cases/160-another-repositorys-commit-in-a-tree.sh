# A tree from Git with another repository's commit in it (a gitlink, mode 160000), which no store
# here has. Git's diff reads it as the line "Subproject commit <id>"; `rev-parse` prints its id;
# the commands that would read it as an object find none; its directory, empty, is as staged, and
# gone, is a removal. The thirty-second round found the clone sound and the ids Git's, and then
# `show`, `log -p`, `log --stat`, `diff <rev>`, `status` after `rm --cached`, a pull that merged
# one, `commit --amend` and `reset --soft` die of "a blob is missing from the store". (A merge
# rather than a pull, whose message names where origin is.)
"$REAL_GIT" init -q -b main src && cd src && echo a > a && "$REAL_GIT" add a && "$REAL_GIT" commit -q -m base || exit 99
cd .. && "$REAL_GIT" clone -q --bare src origin && git clone -q origin w || exit 99
(cd src && "$REAL_GIT" update-index --add --cacheinfo 160000,06daa3ed43e9b33a1343cc1e431775a3b31b57cc,sm && "$REAL_GIT" commit -q -m gitlink) || exit 99
(cd src && "$REAL_GIT" update-index --cacheinfo 160000,1111111111111111111111111111111111111111,sm) || exit 99
(cd src && "$REAL_GIT" update-index --add --cacheinfo 160000,2222222222222222222222222222222222222222,d/sub && "$REAL_GIT" commit -q -m moved) || exit 99
(cd src && "$REAL_GIT" push -q ../origin main) || exit 99
cd w
echo l > l && git add l && git commit -q -m local
git fetch -q && git merge -q origin/main; echo "merge: $?"
git log --format='%H %P %s' -n 2
git status --short
ls -A | grep -v '^\.nv$' | grep -v '^\.git$'
git ls-tree -r HEAD
git show HEAD~1
git log -p --format=%s -n 2 HEAD~1
git log --stat --format=%s
git log --name-status --format=%s -n 2 HEAD~1
git diff HEAD~3 --stat
git diff HEAD~3 HEAD
git show --stat
git rev-parse HEAD:sm HEAD:d/sub
git rev-parse --short HEAD:sm
git cat-file -e HEAD:sm; echo "cat-file -e: $?"
git cat-file -t HEAD:sm 2>&1; echo "cat-file -t: $?"
git cat-file -p HEAD:sm 2>&1; echo "cat-file -p: $?"
git show HEAD:sm 2>&1; echo "show: $?"
git ls-tree HEAD:sm 2>&1; echo "ls-tree: $?"
git blame sm 2>&1; echo "blame: $?"
git commit -q --amend -m amended; echo "amend: $?"
git reset -q --soft HEAD~1; echo "reset: $?"
git status --short
git diff --cached --stat
git commit -q -m again && git rm -q --cached sm && git status --short
git diff --cached
git commit -q -m 'drop sm' && git show --stat
git reset -q --hard HEAD~1 && git status --short
rmdir d/sub
git status --short
git diff --stat
git commit -q -a -m 'no sub' && git show --stat --format=%s
git checkout -q -b old HEAD~3 && git status --short
ls -A | grep -v '^\.nv$' | grep -v '^\.git$'
git checkout -q main && git status --short
ls -A | grep -v '^\.nv$' | grep -v '^\.git$'
git fsck; echo "fsck: $?"
