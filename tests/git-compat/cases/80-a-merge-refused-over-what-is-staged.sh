# A merge Git will not start over what is staged leaves the files as they were, but for one thing:
# a file staged as new and then removed is written back, as the index has it (Git sets the state
# aside and puts it back, and putting it back writes what the index alone has).
git init -q -b main repo && cd repo
echo a > a && echo b > b && echo c > c && git add . && git commit -q -m one
git checkout -q -b left && echo l > a && git commit -q -am left
git checkout -q -b right main && echo r > a && git commit -q -am right
echo "--- staged as new, then gone"
echo n > n && git add n && rm n
git status --porcelain
git merge left 2>/dev/null; echo "merge: $?"
git status --porcelain; ls
git rm -q -f --cached n; rm -f n
echo "--- staged as changed, then gone"
echo b2 > b && git add b && rm b
git status --porcelain
git merge left 2>/dev/null; echo "merge: $?"
git status --porcelain; ls
git reset -q --hard
echo "--- gone, and the file the merge writes edited"
rm c && echo mine > a
git status --porcelain
git merge left 2>/dev/null; echo "merge: $?"
git status --porcelain; ls
git reset -q --hard
echo "--- staged as new and edited after"
echo n > n && git add n && echo more >> n
git merge left 2>/dev/null; echo "merge: $?"
git status --porcelain; cat n
