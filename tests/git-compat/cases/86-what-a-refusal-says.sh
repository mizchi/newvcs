# What `nv git` says on its standard error where it refuses, as Git says it (twelfth round):
# a name that is no revision and no path, the lines that say how to tell them apart, `rm` and
# `mv` of what they will not touch, `show` of a path the revision lacks, and a path outside.
top=$PWD
git init -q -b main repo && cd repo
echo one > a && mkdir d && echo two > d/b && git add -A && git commit -q -m base
echo new > untracked
# Standard output first, then the error: the order the two reach a pipe in is not what is compared.
say() { echo "\$ $*"; "$@" 2>"$top/err"; code=$?; cat "$top/err"; echo "exit $code"; }
say git log nosuch
say git log -1 --oneline nosuch --
say git diff nosuch
say git show HEAD:untracked
say git show HEAD:nosuch
say git rm untracked
say git rm nosuch
say git rm d
echo changed > a
say git rm a
git checkout -q -- a
say git mv nosuch x
say git mv a d/b
say git mv untracked y
say git add ../outside | sed "s,$(pwd -P),REPO,"
say git log -- ../outside | sed "s,$(pwd -P),REPO,"
say git show nosuch
say git show nosuch --
say git rev-parse nosuch
say git cat-file -t nosuch
say git reset -q nosuch
say git branch x nosuch
say git diff nosuch --
say git diff HEAD nosuch
say git rm ../outside | sed "s,$(pwd -P),REPO,"
say git diff -- ../outside | sed "s,$(pwd -P),REPO,"
say git show HEAD:../outside | sed "s,$(pwd -P),REPO,"
