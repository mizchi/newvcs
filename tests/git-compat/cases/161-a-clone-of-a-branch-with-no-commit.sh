# A clone of a repository whose HEAD is a branch with no commit, beside branches that have
# commits: Git puts the clone on that branch, with no commit, and warns that it could not check
# it out. (One whose HEAD is detached is refused: the thirty-second round found an empty, unborn
# `master` and exit 0, where Git checks the commit out detached. See
# `a_clone_of_a_detached_head_is_refused_and_makes_nothing`.)
"$REAL_GIT" init -q -b main src && cd src || exit 99
echo a > a && "$REAL_GIT" add a && "$REAL_GIT" commit -q -m base && "$REAL_GIT" branch other || exit 99
"$REAL_GIT" checkout -q --orphan unborn && "$REAL_GIT" rm -q -r --cached . && cd .. || exit 99
git clone src w 2>&1 | sed "s#$PWD#PWD#"
cd w
git branch
git status --short
git checkout other 2>/dev/null
git log --oneline
