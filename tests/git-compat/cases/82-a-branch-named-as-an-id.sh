# A name of forty hex digits is the object of that id, whatever branch was given the same
# name: Git says the ref is ignored there, and warns. A branch named as the start of an id is the
# branch (Git warns of that too, on stderr), and a name that is both a tag and a branch warns
# once however often a command looks it up.
git init -q -b main repo && cd repo
echo 1 > f && git add f && git commit -q -m one
echo 2 > f && git commit -q -am two
full=$(git rev-parse HEAD); short=$(echo $full | cut -c1-6)
git branch $full HEAD~1; echo "branch full: $?"
git branch $short HEAD~1; echo "branch short: $?"
echo "--- the id"
git rev-parse $full 2>/dev/null
git log --format=%s -n 1 $full 2>/dev/null
git show --stat --format=%s $full 2>/dev/null
git diff --stat $full HEAD 2>/dev/null; echo "diff: $?"
git rev-parse heads/$full
echo "--- the branch"
git rev-parse $short 2>/dev/null
git log --format=%s -n 1 $short 2>/dev/null
git diff --stat $short HEAD 2>/dev/null
echo "--- said once"
git tag topic HEAD && git branch topic HEAD~1
git diff --stat topic 2>&1; echo "diff: $?"
git log --format=%s -n 1 topic 2>&1
git rev-parse $short 2>&1 | sed "s/$short/SHORT/"
