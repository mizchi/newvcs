# A merge of a history that has nothing in common with this one is refused for that, before Git
# looks at what is staged; and nothing is written (fifteenth round: nv refused for the staged file
# and wrote back the one staged as new and then removed).
git init -q -b main repo && cd repo
echo a > a && git add -A && git commit -q -m one
git branch b1
echo c > c.txt && git add c.txt && git commit -q --amend -m again
echo d > d.txt && git add -A && rm d.txt
git status --porcelain
git merge --no-ff -m m b1 2>&1; echo "merge: $?"
git status --porcelain; ls
git merge -m m b1 2>&1; echo "merge: $?"
git merge --ff-only b1 2>&1; echo "merge: $?"
echo n > n && git add n
git merge -m m b1 2>&1; echo "merge: $?"
git status --porcelain; ls
