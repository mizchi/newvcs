# A ref a fetch would make where another ref is in the way, as a file where its directory has to
# be or the other way: origin's `x` became `x/y` and `y/1` became `y`, and origin has a tag `rel/1`
# where this repository has a tag `rel`. Git cannot lock each of those, says so, makes the others,
# and exits 1; a pull merges nothing. A ref in the way that a clone made, which Git keeps packed,
# is said without the hint about pruning, and one written since with it. The thirty-second
# round found nv's pull merged first and died with the system's "File exists" (exit 128), and its
# fetch said "[new branch]" of a ref it did not make.
"$REAL_GIT" init -q -b main src && cd src && echo a > a && "$REAL_GIT" add a && "$REAL_GIT" commit -q -m base || exit 99
"$REAL_GIT" branch x && "$REAL_GIT" branch y/1 && cd .. && "$REAL_GIT" clone -q --bare src origin || exit 99
git clone -q origin w || exit 99
(cd src && "$REAL_GIT" branch -q -D x y/1 && "$REAL_GIT" branch x/y && "$REAL_GIT" branch y && echo b > b && "$REAL_GIT" add b && "$REAL_GIT" commit -q -m b) || exit 99
(cd src && "$REAL_GIT" tag rel/1 && "$REAL_GIT" push -q -f ../origin :x :y/1 x/y y main rel/1) || exit 99
cd w
# Git 2.50 and later say a ref in the way in other words and another order, before the lines of
# the refs, and not for a tag, with the hint about pruning where 2.43 has none; nv says it as Git
# 2.43 does (docs/limitations.md). The errors and the hint are left out here: what is compared is
# which refs were made and said, what was merged, and how each command exits.
said() { grep -v "^error: \|^ 'git remote prune" | sed "s#$(dirname "$PWD")#PWD#"; }
git tag rel
{ git pull 2>&1; echo "pull: $?"; } | said
git log --oneline -n1
git status --short
ls
git rev-parse origin/main origin/x origin/y/1 rel
for ref in origin/x/y origin/y rel/1; do git log --oneline -n1 $ref 2>/dev/null; echo "$ref: $?"; done
{ git fetch 2>&1; echo "fetch: $?"; } | said
{ git fetch -q 2>&1; echo "fetch -q: $?"; } | said
git fsck; echo "fsck: $?"
# A tag made once its way is clear. A ref in the way written since the clone is loose to
# Git, and the hint is said.
git tag -d rel >/dev/null
git tag rel/2/x
(cd ../src && "$REAL_GIT" tag rel/2 && "$REAL_GIT" push -q ../origin rel/2) || exit 99
{ git fetch 2>&1; echo "fetch: $?"; } | said
git tag
{ git pull 2>&1; echo "pull: $?"; } | said
git log --oneline -n1
# A ref deleted is in nobody's way (a ref made where one under its name had been was refused as
# one that exists).
git branch q/r && git branch -d q/r && git branch q; echo "branch: $?"
git tag t/1 && git tag -d t/1 && git tag t; echo "tag: $?"
git branch
git tag
