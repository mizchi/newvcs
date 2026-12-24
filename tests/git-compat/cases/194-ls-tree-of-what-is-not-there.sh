# mizchi/newvcs#58: `ls-tree` says one thing of a name that is no revision and of a path its
# revision does not have, and another of a path that is no directory.
git init -q -b main repo && cd repo && mkdir d && echo 1 > d/f && git add -A && git commit -q -m one
for name in HEAD:nosuch HEAD:d/nosuch nosuch nosuch:x HEAD:d/f HEAD~3 HEAD:d; do
  echo "== $name"; git ls-tree "$name" 2>&1; echo "exit $?"
  git ls-tree -r --name-only "$name" 2>&1; echo "exit $?"
done
