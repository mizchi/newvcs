# The twenty-fourth round (a twin directory under real Git, random histories and command lines).
# A message with a NUL in it is no commit message: Git refuses it, and nv made a commit of it.
git init -q -b main nul && cd nul
echo a > a; git add a; git commit -q -m one
printf 'x\0y\n' > msg; echo f > a; git commit -qa -F msg; echo "exit $?"
git log --format='%H %s' | cat -v
cd ..

# A file staged under rules that have changed since is what was staged: Git does not read it
# again while its times say it is unchanged, and nv read it again and committed other bytes.
git init -q -b main staged && cd staged
echo '* text=auto' > .gitattributes; echo x > x; git add -A; git commit -q -m one
printf 'a\r\nb\r\n' > b; touch -t 202001010000 b || exit 99
git add b
echo 'x -text' > .gitattributes; touch -t 202001010000 .gitattributes || exit 99
git status --porcelain
git diff --name-only
git commit -q -a -m two; git log -1 --format=%H; git ls-tree -r HEAD
cd ..

# A file left in conflict has the mode the merge gives it: the other side made it executable,
# and nv wrote it as it was, so the commit that resolved it had another tree.
git init -q -b main mode && cd mode
printf '1\n2\n3\n' > f; git add f; git commit -q -m base; git branch side
printf '1\nmain\n3\n' > f; git commit -q -am main
git switch -q side; printf '1\nside\n3\n' > f; chmod +x f; git commit -q -am side; git switch -q main
git merge side >/dev/null; echo "merge exit $?"
ls -l f | cut -c1-10
printf '1\nresolved\n3\n' > f; git add f; git commit -q --no-edit
git ls-tree HEAD; git log --format='%H %s' -1
cd ..

# (A file added on one side to a directory the other side moved whole: Git sees the directory
# renamed and stops with a conflict nv does not keep, and nv refuses the merge, where it made it:
# see tests/git_compat.rs.)

# An empty binary file in a stat is `Bin`, with no sizes.
git init -q -b main empty && cd empty
echo 'b binary' > .gitattributes; echo x > x; git add -A; git commit -q -m one
: > b; git add b
git diff --cached --stat
git commit -q -m two; git show --stat --format=; git log --stat -1 --format=
cd ..

# A switch that has to remove a file whose directory is a file now: to Git the file is changed
# here (not gone), and the switch stops; nv switched.
git init -q -b main notdir && cd notdir
echo x > x; git add x; git commit -q -m one
git switch -q -c side; mkdir d; echo f > d/f; git add d/f; git commit -q -m two
rm -rf d; echo file > d
git status --porcelain
git switch main; echo "exit $?"
git branch --show-current; git status --porcelain
cd ..

# An empty format still parts the commits: Git prints a newline between them, and a blank line
# before each list of names.
git init -q -b main format && cd format
echo a > a; git add a; git commit -q -m one; echo b > a; git commit -qam two; echo c > a; git commit -qam three
echo "[format: alone]"; git log --pretty=format: | od -c
echo "[format: --name-only]"; git log --pretty=format: --name-only
echo "[format: --name-status]"; git log --pretty=format: --name-status
echo "[tformat: --name-only]"; git log --pretty=tformat: --name-only
cd ..

# A file the rules leave out, whose removal is staged and which is on disk again: no file of the
# index, and nothing a switch removes. Git switches; nv refused it as an untracked file in the way.
git init -q -b main ignored && cd ignored
echo x > x; echo f > f; git add -A; git commit -q -m one
git rm -q f; git commit -q -m two; git branch b2
echo f > .gitignore
git reset -q --soft HEAD~1
echo new > f
git status --porcelain
git checkout b2; echo "exit $?"
git branch --show-current; git status --porcelain; cat f
cd ..

# `blame <file> <revision>`, the order Git still takes.
git init -q -b main blame && cd blame
seq 1 3 > f; git add f; git commit -q -m one; { sed -i.bak 2s/.*/two/ f && rm f.bak; } || exit 99; git commit -qam two
git blame f HEAD > out; echo "exit $?"; cut -c10- out
cd ..

# A name before `--` is a revision, and one that is no revision is an invalid reference, even
# where a file has that name.
git init -q -b main dashdash && cd dashdash
echo a > a; git add a; git commit -q -m one
git checkout nosuch --; echo "exit $?"
echo x > nosuch; git checkout nosuch --; echo "exit $?"
cd ..

# The last part of a configuration key is the same in any case: `alias.Lg` is the alias `lg`.
git init -q -b main alias && cd alias
echo a > a; git add a; git commit -q -m one
git config alias.Lg 'log --format=%s'
git config alias.lg; echo "exit $?"
git lg; echo "exit $?"
cd ..

# A pull that only moves the branch forward is a fast-forward, with no word of a message.
"$REAL_GIT" init -q -b main up && cd up
echo a > a && "$REAL_GIT" add a && "$REAL_GIT" commit -q -m one && cd ..
git clone -q up cl && cd cl
(cd ../up && echo u > u && "$REAL_GIT" add u && "$REAL_GIT" commit -qm upstream)
git pull --ff-only 2>/dev/null; echo "exit $?"
(cd ../up && echo w > w && "$REAL_GIT" add w && "$REAL_GIT" commit -qm up2)
git pull 2>/dev/null; echo "exit $?"
cd ..
