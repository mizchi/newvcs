# What status lists as untracked with Git's defaults: a directory that holds no tracked file is
# one line if anything in it is not left out, and nothing if all of it is or it is empty
# (mizchi/newvcs#13: every file in it was read to say so).
git init -q -b main repo && cd repo
mkdir -p src/deep && echo a > src/a.txt && echo d > src/deep/d.txt && echo '*.log' > .gitignore
git add . && git commit -qm first
mkdir -p junk/a/b && touch junk/a/b/one junk/two
mkdir -p logs/x && touch logs/x/a.log logs/b.log
mkdir -p empty/inner
mkdir -p src/new/deeper && touch src/new/deeper/f
touch src/loose.txt src/deep/also.txt src/skip.log
mkdir -p mixed && touch mixed/keep.log && mkdir -p mixed/sub && touch mixed/sub/x
mkdir -p nested && (cd nested && git init -q && echo n > n && git add n && git commit -qm n)
ln -s src linkdir
mkdir -p rules && printf '*\n!.gitignore\n' > rules/.gitignore && touch rules/hidden
git status --porcelain
git status
git status --short
