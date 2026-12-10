# needs Git 2.56
# What cases 166 and 168 leave out, as Git 2.56 says it (macOS CI's Git): a move into a directory
# that is not there, a push with nowhere to go, and the empty lines of a hint, which 2.45 and
# later write without the space after "hint:". nv speaks these as 2.56 does.
"$REAL_GIT" init -q -b main src && cd src && echo a > a && "$REAL_GIT" add a && "$REAL_GIT" commit -q -m base || exit 99
cd .. && "$REAL_GIT" clone -q --bare src origin && git init -q -b main lone && cd lone || exit 99
mkdir d; echo 1 > d/x; git add -A; git commit -q -m base
cd d
git mv x nodir/x 2>&1; echo "mv: $?"
cd ..
git push 2>&1; echo "push: $?"
cd .. && git clone -q origin w && cd w || exit 99
echo b > b; git add b; git commit -q -m b
(cd ../src && echo n > n && "$REAL_GIT" add n && "$REAL_GIT" commit -q -m n && "$REAL_GIT" push -q ../origin main) || exit 99
git pull 2>&1 | grep '^hint'; echo "pull: $?"
git pull --ff-only 2>&1 | grep '^hint'
git merge --ff-only origin/main 2>&1; echo "merge: $?"
