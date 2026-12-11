# `.` run in a directory names that directory and nothing else, as `d/` does: where it replaced a
# file of the same name, the file's removal is not in what `.` names (forty-third round: nv's
# `diff HEAD -- .` showed it). And `ls-tree` matches the commit's tree, not the disk (`d/` was
# refused where `d` is a file on disk and a directory in the commit).
git init -q -b main repo && cd repo
mkdir d && echo a > d/a && echo x > f && git add -A && git commit -q -m one
rm -r d && echo now > d
git ls-tree -r HEAD d/; echo "exit $?"
git ls-tree HEAD d/; echo "exit $?"
git ls-tree HEAD f/; echo "exit $?"
rm f && mkdir f && echo in > f/g && cd f
git diff HEAD -- .; echo "exit $?"
git diff --stat HEAD -- .
git diff --name-status HEAD -- ..
git log --format=%s -- .
git add . && git diff --cached --name-status
