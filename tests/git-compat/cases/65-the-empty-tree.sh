# The empty tree, by its id and as the tree of a commit of no files (thirteenth round, second
# pass: only `cat-file` knew it). Git has the object always, though nothing stored it.
E=4b825dc642cb6eb9a060e54bf8d69288fbee4904
git init -q -b main . && git commit -q --allow-empty -m empty
git rev-parse 'HEAD^{tree}'; echo "rev-parse of the commit's: $?"
git rev-parse $E; git rev-parse "$E^{tree}"; echo "rev-parse: $?"
git cat-file -t $E; git cat-file -e $E; echo "cat-file: $?"
git ls-tree HEAD; echo "ls-tree HEAD: $?"
git ls-tree $E; git ls-tree -r $E; echo "ls-tree: $?"
git show $E; echo "show: $?"
git show --stat --format=%s HEAD; echo "show of the commit: $?"
git diff $E HEAD; echo "diff with nothing: $?"
mkdir d && echo a > a && echo b > d/b && git add -A && git commit -q -m files
git diff --stat $E HEAD; echo "diff --stat: $?"
git diff --name-status $E HEAD; git diff --name-status HEAD $E; echo "diff --name-status: $?"
git diff $E HEAD -- d; echo "diff kept to a path: $?"
git diff --name-status HEAD~1 HEAD; echo "from the empty commit: $?"
