# In a merge stopped on a conflict, `pull` fetches nothing while a file is unmerged, nor once it
# is added and the merge not committed; `commit` says the file is unmerged before it reads a
# message from a file that is not there. The thirty-second round's twin found `pull` fetch and
# then refuse the merge, and `commit -F` say the file could not be read.
"$REAL_GIT" init -q -b main src && cd src && printf '1\n2\n3\n' > f && "$REAL_GIT" add f && "$REAL_GIT" commit -q -m base || exit 99
cd .. && "$REAL_GIT" clone -q --bare src origin && git clone -q origin w && cd w || exit 99
git checkout -q -b dev; printf '1\nD\n3\n' > f; git commit -q -a -m dev
git checkout -q main; printf '1\nM\n3\n' > f; git commit -q -a -m main
(cd ../src && echo n > n && "$REAL_GIT" add n && "$REAL_GIT" commit -q -m n && "$REAL_GIT" push -q ../origin main) || exit 99
git merge -q dev 2>&1; echo "merge: $?"
git commit -F ../nomsg 2>&1 >/dev/null; echo "commit -F: $?"
git commit -a -F ../nomsg 2>&1; echo "commit -a -F: $?"
git pull 2>&1; echo "pull: $?"
git status --short
git add f
git pull 2>&1; echo "pull: $?"
git commit -F ../nomsg 2>&1 >/dev/null; echo "commit -F: $?"
git commit -q -m merged; echo "commit: $?"
git log --oneline
git rev-parse origin/main
