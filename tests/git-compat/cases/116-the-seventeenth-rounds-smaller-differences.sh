# Smaller differences from Git the seventeenth round found with Git in a twin directory.
git init -q -b main repo && cd repo
echo a > a && echo c > c && git add . && git commit -q -m one
git switch -q -c side && echo b > b && echo a-side > a && git add . && git commit -q -m side
git switch -q main && echo c2 > c && git commit -q -am c2
# A merge stopped by an untracked file: a merge that is not a fast-forward fails as a strategy (2).
echo mine > b
echo '== merge over an untracked file'; git merge -q -m m side; echo "exit $?"
git merge -q --no-ff -m '' side; echo "exit $?"
echo '== a fast-forward over one'; git switch -q -c ff main~1; git merge -q side; echo "exit $?"
git switch -q main; rm b; git branch -q -D ff; git status --porcelain
# A file removed and not staged as removed, that the other side changed: not a local change to
# Git, which merges and writes it back.
rm a
echo '== a removed file the merge changes'; git merge -q -m m side; echo "exit $?"; git status --porcelain; cat a
git log --format=%s -n1
# Where the directory a command is run from would become a file, Git refuses to take it from
# under whoever stands there.
cd .. && git init -q -b main cwd && cd cwd
echo 1 > b && git add b && git commit -q -m file && git branch was-a-file
git rm -q b && mkdir b && echo 2 > b/f && git add b && git commit -q -m dir
cd b
echo '== reset --hard'; git reset -q --hard HEAD~1; echo "exit $?"; git status --porcelain; ls
echo '== switch'; git switch -q was-a-file; echo "exit $?"; git checkout -q was-a-file; echo "exit $?"
git switch -q -c x HEAD~1; echo "exit $?"; git status --porcelain; git branch --show-current
# A file of the index's where the directory a command is run from now is: `./` from inside it,
# `../` from below it.
cd ../.. && git init -q -b main dot && cd dot
echo 1 > b && echo x > x && git add . && git commit -q -m file
git rm -q --cached b && rm b && mkdir -p b/c && echo 2 > b/c/f
cd b; echo '== status in b'; git status --short; git status | grep -v '^$'
cd c; echo '== status in b/c'; git status --short
cd ../..
# A tracked directory that became a file the rules leave out: adding it stages the removal of
# what was in the directory, and is refused for the file.
cd .. && git init -q -b main ig && cd ig
mkdir y.o && echo x > y.o/x && git add y.o && git commit -q -m one
echo '*.o' > .gitignore && git add .gitignore && git commit -q -m ig
rm -r y.o && echo f > y.o
echo '== add of an ignored file where a directory was'; git add y.o; echo "exit $?"; git status --porcelain; git diff --cached --name-status
# The score of a rename: a last line with no line feed after it is not a span Git counts.
cd .. && git init -q -b main sim && cd sim
printf 'line 1 of r\nline 2 of r\nline 3 of r\nline 4 of r\nline 5 of r' > r
printf 'X\nthe same last line, long enough to matter' > x
printf 'line 1 of s\nline 2 of s\nline 3 of s\nline 4 of s\nline 5 of s\n' > s
git add . && git commit -q -m base
git mv r q && printf 'LINE 1 of r\nline 2 of r\nline 3 of r\nline 4 of r\nline 5 of r' > q
git mv x y && printf 'Y\nthe same last line, long enough to matter' > y
git mv s t && printf 'LINE 1 of s\nline 2 of s\nline 3 of s\nline 4 of s\nline 5 of s' > t
git add . && git commit -q -m moved
echo '== renames'; git diff HEAD~ HEAD | grep -E '^(similarity|rename|deleted|new)'; git show --format= --name-status HEAD
# A file the index let go of (`rm --cached`) that the rules leave out is not the index's to
# remove: a hard reset to a commit without it leaves it, as it leaves one the rules take.
cd .. && git init -q -b main letgo && cd letgo
echo a > a && git add a && git commit -q -m one
echo l > k.log && git add k.log && git commit -q -m log
echo '*.log' > .gitignore && git add .gitignore && git commit -q -m ig
git rm -q --cached k.log
echo '== reset --hard past an ignored file let go of'; git reset -q --hard HEAD~2; echo "exit $?"; ls; git status --porcelain
# A `.git` makes a directory a repository of its own only where Git could open it: an empty
# `.git` directory, or a `.git` file that names nothing, is passed over and the rest is this
# repository's.
cd .. && git init -q -b main nested && cd nested
echo a > a && git add a && git commit -q -m one
mkdir u4 && mkdir u4/.git
mkdir nest && mkdir nest/.git && echo n > nest/n
mkdir sub && (cd sub && git init -q && echo s > s && git add s && git commit -q -m s)
mkdir gf && echo 'gitdir: ../sub/.git' > gf/.git && echo g > gf/g
mkdir bad && echo 'nothing' > bad/.git && echo b > bad/b
echo '== .git that is no repository'; git status --porcelain
git add nest bad u4; echo "exit $?"; git status --porcelain
# Several revisions at once (dogfooding, DA5): each on a line of its own, in order, and one that
# is nothing stops the rest after it is said.
cd .. && git init -q -b main revs && cd revs
echo a > a && git add a && git commit -q -m one && echo b > b && git add b && git commit -q -m two
echo '== rev-parse of several'; git rev-parse HEAD main HEAD~1 'HEAD^{tree}'; echo "exit $?"
git rev-parse HEAD nosuch main; echo "exit $?"
