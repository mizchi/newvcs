# What the twelfth round found said differently in small things, and was still on the list.
git init -q -b main repo && cd repo
echo "--- before the first commit"
echo f > f && git add f
git reset -q HEAD -- f 2>/dev/null; echo "reset: $?"; git status --porcelain
git rev-parse 'HEAD^{tree}' 2>/dev/null; echo "rev-parse: $?"
git add f && rm f
git commit -q -a -m none 2>/dev/null; echo "commit -a of a file added and gone: $?"; git status --porcelain
echo f > f && mkdir d && echo x > d/x && git add -A && git commit -q -m one
echo "--- ls-tree of the top by a dot"
git ls-tree HEAD . | cut -c1-6,53-
git ls-tree -r HEAD . | cut -c1-6,53-
git ls-tree --name-only HEAD .
echo "--- a commit with no changes, shown with an empty format"
git commit -q --allow-empty -m empty
git show --pretty=format: HEAD | od -c | head -2
git show --pretty=format:%s HEAD | od -c | head -2
echo "--- a tag with a message, shown with a format"
git tag -a v1 -m 'the tag' HEAD~1
git show --format=%s v1 | sed 's/^Date: .*/Date: D/'
