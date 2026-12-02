# `git add` with a pattern: `*`, `?` and `[...]` match across directories (a pattern is not held to
# one path component), the part before the first of them is taken as it is written, and the
# pattern is read from the directory the command is run in. What the rules ignore is passed over
# without a word; a pattern nothing matches is an error and nothing is added.
git init -q -b main repo && cd repo
mkdir -p src/a docs
echo 1 > src/a/x.rs; echo 2 > src/y.rs; echo 3 > z.txt; echo 4 > docs/n.txt; echo 5 > src/t.txt
printf '*.log\n' > .gitignore; echo l > x.log; echo l > src/s.log
git add 'src/*.rs'; echo "one directory and below: $?"; git status --porcelain
git add '*.log'; echo "only what is ignored: $?"
git add 'nothing*' z.txt; echo "one that matches nothing: $?"; git status --porcelain
git add '*.txt' .gitignore; echo "everywhere: $?"; git status --porcelain
git commit -q -m base
# What is tracked and changed, or gone, is matched as what is new is.
echo 1b > src/a/x.rs; rm src/y.rs; echo 6 > src/n.rs; echo 3b > z.txt
git add 'src/?.rs'; echo "one character: $?"; git status --porcelain
git add 's[rq]c/*'; echo "a class: $?"; git status --porcelain
git commit -q -m second
# From inside a directory, a pattern reaches only what is below it.
echo 7 > top.md; echo 8 > docs/in.md; echo 9 > docs/deep.md
(cd docs && git add '*.md'); echo "from inside: $?"; git status --porcelain
git add 'top.m?'; git commit -q -m third
# A name that is itself a pattern: a file of exactly that name is matched as it is written.
# (Beside other files the pattern matches, Git before 2.50 stopped at the file of that name and
# Git since adds them all, as nv does: `tests/agent.rs` has that, which no one Git can say here.)
echo a > 'w*.txt'
git add 'w*.txt'; echo "the name itself: $?"; git status --porcelain
echo d > 'a[1].txt'; echo e > a1.txt
git add 'a[1].txt'; echo "the class and the name: $?"; git status --porcelain
mkdir 'd*' dx; echo f > 'd*/f'; echo g > dx/f
git add 'd*'; echo "a directory of that name: $?"; git status --porcelain
# A backslash takes the next character as it is written.
echo h > 'q*.txt'; echo i > qq.txt
git add 'q\*.txt'; echo "escaped: $?"; git status --porcelain
git add -A && git commit -q -m fourth
# A pattern and a path together, and a pattern beside what is unchanged.
echo j > new.rs; echo 3c > z.txt
git add '*.rs' z.txt; echo "together: $?"; git status --porcelain
git add 'docs/*'; echo "nothing to do: $?"; git status --porcelain
git commit -q -m fifth; git log --format='%H %s'
