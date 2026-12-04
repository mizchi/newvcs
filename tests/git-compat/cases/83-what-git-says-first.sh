# Where more than one thing is wrong with a command, what Git says first (thirteenth round): a
# kind of change it has no letter for is its error whatever else the command names, and a merge
# or pull that would only move the branch forward says where it is going before it finds a file
# in the way. One that cannot only move it forward says so, whatever was edited.
"$REAL_GIT" init -q -b main origin && cd origin
echo 1 > f && echo 1 > g && "$REAL_GIT" add -A && "$REAL_GIT" commit -q -m one && cd ..
git clone -q origin work 2>/dev/null && cd work
echo "--- a change class Git does not have"
git diff --diff-filter=Z 2>/dev/null; echo "diff: $?"
git diff --diff-filter=Z nothere 2>/dev/null; echo "with a name that is nothing: $?"
git diff --name-only --diff-filter=MZ -- f 2>/dev/null; echo "with a path: $?"
git log --diff-filter=Z --format=%s f 2>/dev/null; echo "log: $?"
git diff --name-only --diff-filter=M -- f; echo "one it has: $?"
echo "--- a move forward with a file in the way"
(cd ../origin && echo 2 > f && "$REAL_GIT" commit -q -am two)
short() { sed 's/[0-9a-f]\{7,\}\.\.[0-9a-f]\{7,\}/A..B/'; }
echo edit > f
git pull --no-rebase 2>/dev/null | short
git pull --no-rebase >/dev/null 2>&1; echo "pull: $?"
git pull --ff-only 2>/dev/null | short
git merge origin/main 2>/dev/null | short
git merge origin/main >/dev/null 2>&1; echo "merge: $?"
git merge -q origin/main 2>/dev/null; echo "quiet: $?"
git status --porcelain
git checkout -q -- f
(cd ../origin && echo n > new && "$REAL_GIT" add new && "$REAL_GIT" commit -q -m three)
echo mine > new
git pull --no-rebase 2>/dev/null | short
git pull --no-rebase >/dev/null 2>&1; echo "pull over an untracked file: $?"
git status --porcelain; cat new f
rm new && git pull -q --no-rebase; echo "pull: $?"; cat new f
echo "--- branches that went apart, and an edit"
echo 3 > g && git commit -q -am ours
(cd ../origin && echo 4 > f && "$REAL_GIT" commit -q -am four)
git fetch -q && echo edit > f
git merge --ff-only origin/main 2>/dev/null; echo "ff-only: $?"
git pull --ff-only 2>/dev/null; echo "pull --ff-only: $?"
git status --porcelain
