# A checkout and a merge that only moves the branch forward, refused for a file Git does not
# track where they write: called untracked, not a local change (seventy-first round). Git says
# where it is going on its output and what is in the way on its errors, each printed here after
# the other.
git init -q -b main repo && cd repo
echo a > a && git add -A && git commit -q -m first
git checkout -q -b b2 && echo n > new && git add new && git commit -q -m second
git checkout -q main
echo mine > new
git checkout b2 > ../out 2> ../err; echo "checkout over untracked: $?"
cat ../out ../err
git switch b2 > ../out 2> ../err; echo "switch over untracked: $?"
cat ../out ../err
git merge b2 > ../out 2> ../err; echo "merge over untracked: $?"
cat ../out ../err
git merge -q b2 2>&1; echo "quiet merge over untracked: $?"
git status --porcelain
cat new
