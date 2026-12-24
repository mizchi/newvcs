# needs Git 2.50
# mizchi/newvcs#79: a pattern that is also the name of a file. Since Git 2.50 it takes every
# file it matches, its own name and the others (Git 2.43 stopped at the first file of its very
# name, so that what it took hung on the order of the names).
t() { rm -rf repo; git init -q -b main repo && cd repo || exit 99; }
t; echo 1 > '[ab]' && echo 2 > a && echo 3 > b
git add '[ab]' && git status --porcelain; cd ..
t; echo 0 > '*star' && echo 1 > xstar && echo 2 > other
git add '*star' && git status --porcelain; cd ..
t; echo 0 > 'f?' && echo 1 > f1 && echo 2 > g1
git add 'f?' && git status --porcelain; cd ..
t; mkdir 'd[1]' d1 && echo 0 > 'd[1]/x' && echo 1 > d1/x
git add 'd[1]' && git status --porcelain; cd ..
