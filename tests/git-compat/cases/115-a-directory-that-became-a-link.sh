# A directory replaced by a link to another directory (seventeenth round): what is beyond the link
# is not the repository's. A file staged under it is gone from the working tree, and neither
# status nor `commit -a` reads it through the link; a tracked file under it is a file removed,
# also where the link's target has a file of that name.
git init -q -b main repo && cd repo
mkdir d && echo secret-of-d > d/g && echo 1 > top && git add . && git commit -q -m c
mkdir b && echo mine > b/g && git add b/g && rm -r b && ln -s d b
echo '== status, a staged file beyond the link'; git status --porcelain
echo '== commit -a'; git commit -q -a -m y; echo "exit $?"
git log --name-status --format=%s -n1
git reset -q -- b/g && rm b
mkdir e f && echo base > e/f && echo other > f/f && git add . && git commit -q -m two
rm -r e && ln -s f e
echo '== status, a tracked file beyond the link'; git status --porcelain
echo '== commit -a'; git commit -q -a -m x; echo "exit $?"
git log --name-status --format=%s -n1
