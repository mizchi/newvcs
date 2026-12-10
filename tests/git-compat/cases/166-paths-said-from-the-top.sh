# Paths named from a directory are said from the top: a path of a revision not found, and what
# `mv` refuses. An untracked directory moved is "empty" to Git, and one that would land on
# something is said to land there. `add` warns of the directory all its names begin with when it
# is not there, past the first directory that is. With no remote, `fetch` does nothing, and
# `pull` and `push` say why not. The thirty-second round found each said otherwise.
git init -q -b main w && cd w || exit 99
mkdir -p d/e; echo 1 > top; echo 1 > d/x; echo 1 > d/e/y; git add -A; git commit -q -m base
cd d
git rev-parse HEAD:./nope 2>&1 >/dev/null; echo "rev-parse: $?"
git show HEAD:../d/nope 2>&1; echo "show: $?"
echo z > z
git cat-file -p HEAD:./z 2>&1; echo "cat-file: $?"
git cat-file -e HEAD:nope 2>&1; echo "cat-file: $?"
git log HEAD:./z 2>&1; echo "log: $?"
git diff HEAD:./nope 2>&1; echo "diff: $?"
git mv x e/y 2>&1; echo "mv: $?"
# Into a directory that is not there: what Git 2.43 and 2.56 say differs (case 169 has 2.56's).
git mv x nodir/x >/dev/null 2>&1; echo "mv: $?"
cd ..
mkdir u; echo u > u/f
git mv u v 2>&1; echo "mv: $?"
git mv u d 2>&1; echo "mv: $?"
mkdir -p t/d; echo z > t/d/zz
git mv d t 2>&1; echo "mv: $?"
git mv d top 2>&1; echo "mv: $?"
git mv u u 2>&1; echo "mv: $?"
git mv u/f u/f 2>&1; echo "mv: $?"
git mv u u/w 2>&1; echo "mv: $?"
git add nodir/f 2>&1; echo "add: $?"
git add d/nodir/f 2>&1; echo "add: $?"
git add d/nodir/sub/f 2>&1; echo "add: $?"
git add d/nodir/ 2>&1; echo "add: $?"
git add d/x/f 2>&1; echo "add: $?"
git add d/x d/nodir/f 2>&1; echo "add: $?"
git add 'd/no*/f' 2>&1; echo "add: $?"
(cd d && git add nodir/f 2>&1; echo "add: $?")
rm -r d/e
git add d/e/y 2>&1; echo "add: $?"
git status --short
git fetch 2>&1; echo "fetch: $?"
git fetch origin 2>&1; echo "fetch origin: $?"
git pull 2>&1; echo "pull: $?"
git pull origin 2>&1; echo "pull origin: $?"
# Git 2.56 says more of a push with nowhere to go than 2.43 (case 169 has all of it).
{ git push 2>&1; echo "push: $?"; } | sed -n '1p;$p'
git push origin main 2>&1; echo "push origin: $?"
# A source not there is said first, then one moved onto or under itself, a file as a directory.
git mv top top 2>&1; echo "mv: $?"
git mv d d/x 2>&1; echo "mv: $?"
git mv d/x d 2>&1; echo "mv: $?"
mkdir -p g && echo 1 > g/1 && git add g && rm -r g
git mv g d/g2 2>&1; echo "mv: $?"
rm top
git mv top top 2>&1; echo "mv: $?"
git status --short
