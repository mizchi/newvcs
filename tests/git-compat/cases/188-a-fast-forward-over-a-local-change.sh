# A merge that only moves the branch forward, refused for a change not committed where it writes:
# in merge's words, not a checkout's (seventy-first round). Git says where it is going on its
# output and what is in the way on its errors, each printed here after the other.
git init -q -b main repo && cd repo
echo a1 > a && echo b > b && git add -A && git commit -q -m first
git checkout -q -b b2 && echo a2 > a && git commit -q -am second && git checkout -q main
echo local > a
git merge -q -m mg b2 2>&1; echo "merge over a change: $?"
git merge b2 > ../out 2> ../err; echo "merge over a change, not quiet: $?"
cat ../out ../err
git status --porcelain
