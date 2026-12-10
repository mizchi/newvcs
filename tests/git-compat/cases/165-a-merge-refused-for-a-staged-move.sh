# A merge refused for what is staged names the changes to the index as Git finds them, a move by
# where it went, and Git's setting aside and putting back of the files removes the directory a
# file moved out of left empty. The thirty-second round found `d/e e/new` named and `d` left.
git init -q -b main w && cd w || exit 99
mkdir d e; echo a > a; echo de > d/e; echo 1 > e/1; git add -A; git commit -q -m base
git checkout -q -b other; echo a2 > a; git commit -q -a -m other; git checkout -q main
echo m > m; git add m; git commit -q -m m
git mv d/e e/new
ls -d d
git merge other 2>&1; echo "merge: $?"
git status --short
ls -d d 2>/dev/null; echo "d: $?"
mkdir -p f/g && echo 1 > f/g/h && echo 2 > f/i && git add f && git commit -q -m f
rm f/g/h && git rm -q --cached f/i && echo n > n && git add n
git merge other 2>&1; echo "merge: $?"
git status --short
ls -d f f/g 2>/dev/null; echo "f: $?"
# A fast-forward that takes away a file whose removal is staged and which is still on disk would
# take away a file Git does not track: refused (the twin found nv move, leaving it untracked).
cd .. && git init -q -b main w2 && cd w2 || exit 99
mkdir d; echo a > a; echo e > d/e; echo f > d/f; git add -A; git commit -q -m base
git checkout -q -b feat; git rm -q d/e; echo a2 > a; git commit -q -a -m gone; git checkout -q main
git rm -r -q --cached d
git merge --no-edit feat 2>&1 >/dev/null; echo "merge: $?"
git status --short
ls d
git rm -q --cached d/e 2>&1; rm d/e
git merge --no-edit feat 2>&1; echo "merge: $?"
git status --short
