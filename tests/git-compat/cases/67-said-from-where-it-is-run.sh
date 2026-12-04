# What is said, and where, in small things the thirteenth round found: a branch made where HEAD
# is names no files; paths are told from the directory a command is run in; a path named twice
# is one path; `add` with nothing given says so on its errors.
git init -q -b main . && mkdir d && echo a > a && echo b > b && echo x > d/x && echo t > top && git add -A && git commit -q -m one
echo more >> a && rm b
git switch -c other; echo "switch -c: $?"
git checkout -b third; echo "checkout -b: $?"
git checkout -b fourth HEAD; echo "checkout -b from HEAD: $?"
git switch -c fifth third; echo "switch -c from a branch: $?"
git checkout -q -- a b
# From a directory nothing tracked is in, and from one that holds tracked files.
mkdir u && echo f > u/f
(cd u && git status --short; git status --porcelain; git status | grep -v '^$')
echo more >> d/x && echo more >> top && echo n > d/new
(cd d && git status --short; git commit -m nothing; echo "commit from below: $?")
(cd d && git rm x x; echo "rm twice, changed: $?"; git checkout -q -- x; git rm x x; echo "rm twice: $?")
git status --porcelain
git add; echo "add with nothing: $?"
