# A fetch that names no tags follows origin's new tags and moves none this repository has: not
# one origin moved since, nor the user's own of the same name. The thirty-first round found nv's
# `fetch` and `pull` set every tag to origin's.
"$REAL_GIT" init -q -b main up && cd up
echo a > f && "$REAL_GIT" add f && "$REAL_GIT" commit -q -m 1
echo b >> f && "$REAL_GIT" commit -q -a -m 2 && "$REAL_GIT" tag moved
cd .. && git clone -q up w && cd w
git rev-parse moved
echo mine > m && git add m && git commit -q -m mine && git tag release
(cd ../up && "$REAL_GIT" tag -f moved HEAD~1 >/dev/null && echo c >> f && "$REAL_GIT" commit -q -a -m 3 && "$REAL_GIT" tag release && "$REAL_GIT" tag new)
git fetch -q; echo "fetch: $?"
git rev-parse moved
git log --format=%s -1 release
git log --format=%s -1 new
git pull -q --no-rebase; echo "pull: $?"
git rev-parse moved
git log --format=%s -1 release
