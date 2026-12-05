# A merge that stopped over one file and staged nothing else: Git's status ends by saying no
# changes were added, not that the tree is clean (fifteenth round).
git init -q -b main repo && cd repo
echo 1 > f && git add f && git commit -q -m one
git checkout -q -b side && echo 2 > f && git commit -q -am two
git checkout -q main && echo 3 > f && git commit -q -am three
git merge side >/dev/null; echo "merge: $?"
git status; echo "status: $?"
git status --short
git add f
git status | tail -3
