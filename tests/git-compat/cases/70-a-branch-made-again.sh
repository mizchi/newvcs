# A branch deleted and made again is a new branch: it follows nothing, where the one deleted
# followed origin's (thirteenth round: nv kept what the old branch followed under its name).
"$REAL_GIT" init -q -b main origin && cd origin
echo a > a.txt && "$REAL_GIT" add a.txt && "$REAL_GIT" commit -q -m one && cd ..
git clone -q origin copy && cd copy
git status -sb
git switch -q -c other && git branch -D main >/dev/null && git switch -q -c main
echo "--- made again"; git status -sb
echo b > b.txt && git add b.txt && git commit -q -m two
git status -sb
git push 2>/dev/null; echo "push with nothing to push to: $?"
# Made again by `checkout` of the name alone, it is origin's branch again, and follows it.
git switch -q other && git branch -D main >/dev/null && git checkout -q main 2>/dev/null
echo "--- from origin's"; git status -sb; git log --format=%s
