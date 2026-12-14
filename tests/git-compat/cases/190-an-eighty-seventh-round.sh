# Found in the eighty-seventh round. An amend that would leave the commit changing nothing is
# refused, and what is said is of the index against the parent.
git init -q -b main repo && cd repo
echo a > a && echo b > b && git add a b && git commit -q -m c1
echo a2 > a && git commit -q -a -m c2
echo a > a && git add a && echo b2 > b && echo u > u
git commit -q --amend --no-edit 2>&1; echo "rc=$?"
git log --format=%s
git commit -q --amend --no-edit --allow-empty; echo "rc=$?"
git log --format='%s %T'; git checkout -q -- b; rm u
# A hard reset to a commit with a file where the directory holds a file of HEAD's that the index
# let go of: the file goes, and the commit's is written.
echo D > d && git add d && git commit -q -m c3
git rm -q --cached d && rm d && mkdir d && echo x > d/x && git add d/x && git commit -q -m c4
git rm -q --cached d/x
git status --porcelain
git reset -q --hard HEAD~1; echo "rc=$?"
cat a d; git status --porcelain
