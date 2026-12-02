# `--no-verify` (and `-n` for a commit) leaves out the hooks that check a commit, a merge or a
# push. Where there are none it changes nothing.
git init -q -b main repo && cd repo
echo a > a.txt && git add a.txt && git commit --no-verify -q -m one; echo "commit: $?"
echo b > b.txt && git add b.txt && git commit -n -q -m two; echo "short: $?"
echo c >> a.txt && git commit -qnam three; echo "in a cluster: $?"
git checkout -q -b side && echo s > s.txt && git add s.txt && git commit -q --no-verify -m side
git checkout -q main && echo m > m.txt && git add m.txt && git commit -q -m main
git merge --no-verify -q -m merged side; echo "merge: $?"
git log --format='%H %s'; git status --porcelain
