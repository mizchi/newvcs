# Reading history (dogfooding: finding where a line came from took a loop of `show`): `log -p`,
# `log --stat`, `log --name-status`, `log -- <path>`, and the same kept to paths, on a history
# with a merge. A commit's clock moves on with each, so that the order is the clock's.
git init -q -b main repo && cd repo
t=1700000100
tick() { t=$((t + 60)); export GIT_COMMITTER_DATE="$t -0500" GIT_AUTHOR_DATE="$t +0900"; }
mkdir -p src docs && printf 'one\ntwo\nthree\n' > src/a.txt && printf 'doc\n' > docs/d.md && printf 'top\n' > top.txt
tick; git add -A && git commit -q -m base
printf 'one\n2\nthree\n' > src/a.txt
tick; git commit -qam 'a: two is a number'
git switch -q -c side HEAD~1
printf 'doc, from the side\n' > docs/d.md && echo b > src/b.txt
tick; git add -A && git commit -q -m 'side: docs and b'
git switch -q main
printf 'top2\n' > top.txt
tick; git commit -qam 'top changed'
tick; git merge -q --no-edit side
printf 'one\n2\n3\n' > src/a.txt
tick; git commit -qam 'a: three is a number'
echo '== log -p'; git log -p
echo '== log --stat'; git log --stat
echo '== log --name-status --format=%s'; git log --name-status --format=%s
echo '== log --oneline -- src/a.txt'; git log --oneline -- src/a.txt
echo '== log --oneline -- docs'; git log --oneline -- docs
echo '== log --oneline -- src'; git log --oneline -- src
echo '== log --oneline -- top.txt docs'; git log --oneline -- top.txt docs
echo '== log --oneline -- nowhere'; git log --oneline -- nowhere; echo "exit $?"
echo '== log -p -- src/a.txt'; git log -p -- src/a.txt
echo '== log --stat -2 -- src'; git log --stat -2 -- src
echo '== log -p side -- docs'; git log -p side -- docs
echo '== log --format=%s -p -1'; git log --format=%s -p -1
echo '== log --oneline --stat -3'; git log --oneline --stat -3
echo '== log --patch -n 1'; git log --patch -n 1
# `-S`: commits where the times a text is found in a file changed; with a diff, only those files.
echo '== log --oneline -S 2'; git log --oneline -S 2
echo '== log --oneline -Sthree -- src'; git log --oneline -Sthree -- src
echo '== log --format=%s -p -S ...'; git log --format=%s -p -S 'from the side'
echo '== log --oneline -S top'; git log --oneline -S top
echo '== log --format=%s --stat -S b'; git log --format=%s --stat -S b
cd src
echo '== from a directory'; git log --oneline -- a.txt ../top.txt
