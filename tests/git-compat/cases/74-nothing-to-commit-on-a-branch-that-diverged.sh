# `commit` with nothing to commit, on a branch that is ahead of, behind, or apart from what it
# follows: what Git says of the branch there (thirteenth round: nv added `git pull`'s hint).
"$REAL_GIT" init -q -b main origin && cd origin
echo a > a.txt && "$REAL_GIT" add a.txt && "$REAL_GIT" commit -q -m one && cd ..
git clone -q origin work && cd work
echo "--- level"; git commit -m x; echo "exit: $?"
echo b > b.txt && git add b.txt && git commit -q -m two
echo "--- ahead"; git commit -m x; echo "exit: $?"
cd ../origin && echo a2 >> a.txt && "$REAL_GIT" commit -q -am three && cd ../work
git fetch -q
echo "--- apart"; git commit -m x; echo "exit: $?"
echo "--- apart, as status has it"; git status
git reset -q --hard HEAD~1
echo "--- behind"; git commit -m x; echo "exit: $?"
echo c > c.txt
echo "--- behind, with a file not tracked"; git commit -m x; echo "exit: $?"
