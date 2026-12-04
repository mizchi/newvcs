# A branch made from one of origin's follows that branch, whatever its own name: `status` says
# how far apart they are, `pull` merges that branch, and `push` with nothing named is refused
# where the names differ. And a name that is origin's branch and a path here is not guessed at.
"$REAL_GIT" init -q -b main origin && cd origin
echo a > a && mkdir docs && echo d > docs/d && "$REAL_GIT" add . && "$REAL_GIT" commit -q -m one
"$REAL_GIT" branch docs && "$REAL_GIT" checkout -q -b feature && echo f > f && "$REAL_GIT" add f
"$REAL_GIT" commit -q -m feature && "$REAL_GIT" checkout -q main && cd ..
git clone -q origin work && cd work

echo "--- a branch of origin's that is also a path"
git checkout docs 2>/dev/null; echo "checkout docs: $?"; git rev-parse --abbrev-ref HEAD
git checkout docs -- 2>/dev/null; echo "checkout docs --: $?"; git rev-parse --abbrev-ref HEAD
git status -sb
git checkout -q main

echo "--- made from another of origin's"
git checkout -b mine origin/feature 2>/dev/null; echo "checkout -b: $?"
git status -sb
echo more >> f && git commit -q -am more
git status -sb
git status | sed -n 1,3p
git push 2>/dev/null; echo "push with nothing named: $?"
git branch other origin/feature; echo "branch: $?"
git switch -q other && git status -sb
git switch -c third refs/remotes/origin/main 2>/dev/null; echo "switch -c: $?"
git status -sb

echo "--- pulled from the branch it follows"
(cd ../origin && "$REAL_GIT" checkout -q feature && echo g > g && "$REAL_GIT" add g && "$REAL_GIT" commit -q -m g && "$REAL_GIT" checkout -q main)
git switch -q other && git pull -q; echo "pull: $?"
git log -1 --format=%s; git status -sb
git switch -q mine && git pull -q --no-rebase; echo "pull: $?"
git log -1 --format='%s' | sed -e 's| of .*/origin| of ORIGIN|'
git status -sb

echo "--- deleted, and made again"
git switch -q main
git branch -d other 2>/dev/null; echo "branch -d: $?"
# (The merge a pull made names the directory of origin, which is another for each run.)
git branch -D mine | sed 's/(was [0-9a-f]*)/(was ID)/'
git checkout -q -b mine && git status -sb
git pull -q 2>/dev/null; echo "pull of a branch that follows nothing: $?"
