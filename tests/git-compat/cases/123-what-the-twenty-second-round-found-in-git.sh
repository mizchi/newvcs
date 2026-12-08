# The twenty-second round (a twin directory under real Git, random command lines).
# A file stored with CRLF, then said to be `text`: once its times change, Git reads it again
# through the rule, and the file is modified, and committed without its CRs (nv kept the bytes
# as they were stored, the file clean, and the commit's id was another).
git init -q -b main repo && cd repo
printf 'one\r\ntwo\r\n' > a.txt
git add a.txt && git commit -q -m one
echo '*.txt text' > .gitattributes
touch -d '2030-01-01 00:00:00' a.txt
git status --porcelain
git add -A && git commit -q -m two
git rev-parse HEAD; git ls-tree HEAD a.txt
cd ..

# A merge of a step back on a branch is that branch's early part, in Git's message.
git init -q -b main early && cd early
seq 1 5 > a; git add a; git commit -q -m base; git branch side
sed -i 's/^1$/m1/' a; git commit -q -am m1
git switch -q side; echo 1 > s1; git add s1; git commit -q -m s1; echo 2 > s2; git add s2; git commit -q -m s2
git switch -q main
git merge -q --no-edit side~1; git log --format='%H %s' -1
git reset -q --hard HEAD~1; git merge -q --no-edit side^; git log --format='%H %s' -1
git reset -q --hard HEAD~1; git merge -q --no-edit side~0; git log --format='%H %s' -1
cd ..

# Two ways of listing names: refused before anything is shown. A stat with names: the names.
# A format word is a name Git has, or no format.
git init -q -b main listing && cd listing
echo a > a; git add a; git commit -q -m one; echo b >> a
git log --name-only --name-status; echo "exit $?"
git log --name-only --name-status -- nowhere; echo "exit $?"
git show --name-status --name-only; echo "exit $?"
git log --stat --name-only; echo "exit $?"
git log --name-status --stat --format=%s; echo "exit $?"
git diff --stat --name-only; echo "exit $?"
git show --stat --name-status --format=%s; echo "exit $?"
git log --format=hello; echo "exit $?"
git show --format=nothing-known; echo "exit $?"
git commit -q -am two
git log -n x; echo "exit $?"
git log --oneline -n -1; echo "exit $?"
git log --oneline -n 1x; echo "exit $?"
cd ..

# A path after a revision is taken as written, unless it begins with `./`.
git init -q -b main paths && cd paths
mkdir d; echo a > d/a; git add -A; git commit -q -m one
for p in d/ d// d//a ./d//a d/./a d/../d/a d//nowhere; do git rev-parse "HEAD:$p"; echo "exit $?"; done
git cat-file -p HEAD:d//a; echo "exit $?"
cd ..

# A pattern under a directory the rules leave out: the directory is named, exit 1, and what is
# tracked there is added all the same.
git init -q -b main ignored && cd ignored
mkdir -p d/e; echo one > d/x.txt; echo one > d/e/y.txt; git add -A; git commit -q -m one
echo 'd/' > .gitignore; echo two > d/x.txt; echo two > d/e/y.txt
git add 'd/*'; echo "add exit $?"
git status --porcelain
git add 'd/e/*.txt'; echo "add exit $?"
git status --porcelain
cd ..

# A directory moved to a name with a slash at its end that is not there takes that name; a file
# does not.
git init -q -b main moved && cd moved
mkdir d; echo x > d/x; echo a > a; git add -A; git commit -q -m one
git mv a g/; echo "mv exit $?"
git mv d g/; echo "mv exit $?"
git mv g h//; echo "mv exit $?"
git status --porcelain
cd ..

# A stat as wide as `COLUMNS` says.
git init -q -b main columns && cd columns
mkdir -p some/rather/long/directory/name; echo a > some/rather/long/directory/name/file.txt; seq 1 100 > big.txt
git add -A; git commit -q -m one
echo b >> some/rather/long/directory/name/file.txt; seq 1 300 > big.txt
COLUMNS=40 git diff --stat
COLUMNS=10 git diff --stat
COLUMNS=120 git diff --stat
cd ..

# Added, then gone from the disk: neither side has it, and a switch names nothing.
git init -q -b main gone && cd gone
git commit -q --allow-empty -m root
echo x > new.txt; git add new.txt; rm new.txt
echo y > kept.txt; git add kept.txt
git switch -c other HEAD; echo "exit $?"
git checkout -b third; echo "exit $?"
cd ..

# A tag shown with a format: a line between the tag and its commit where the format is `format:`.
git init -q -b main tagged && cd tagged
echo a > a; git add a; git commit -q -m 'commit subject'
git tag -a t1 -m 'tag message'
git show --pretty=format:%s --name-only t1
git show --format=%s --name-only t1
git show --pretty=format:%s --stat t1
git show --format=%s --stat t1
