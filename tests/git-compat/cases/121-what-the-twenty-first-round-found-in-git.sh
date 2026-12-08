# What the twenty-first round's random testers found in `nv git` against Git (mizchi/newvcs#49).
t() { # <name>: a repository of its own
  cd "$top" && git init -q -b main "$1" && cd "$1" && echo "--- $1"
}
top=$(pwd)
# 05: a tracked directory replaced by an untracked file, then a merge that writes under it. Git
# refuses before it writes anything; nv wrote, met the file, and left a merge half done that the
# next command finished, and `commit -a` made a merge commit Git never started.
t merge-under-a-file
mkdir d; : > d/b; git add .; git commit -q -m one
git switch -q -c b2; echo theirs > d/b; git commit -q -a -m theirs
git switch -q -c b1 main; echo ours > d/b; git commit -q -a -m ours
rm -r d; echo precious > d
git merge -q -m merge b2; echo "merge $?"
git merge --abort; echo "abort $?"
# (Git 2.43 removes the untracked `d` it refused to write over; that is not compared.)
rm -f d
git status --porcelain
git commit -q -a -m after; echo "commit $?"
git log --format='%s %p' -2
# 04: an untracked link where a tracked directory is to be written. Git refuses; nv removed the
# link, which nothing had recorded.
t switch-over-a-link
mkdir d; echo a > d/a; git add -A; git commit -q -m one
git branch b1
echo e > d/e; git add .; git commit -q -m two
git switch -q b1
rm -r d; ln -s /some/where/precious d
git switch -q main; echo "switch $?"
git branch --show-current
test -L d && readlink d
# 08: a fast-forward merge where the index already has the file as the commit gone to does.
# Git goes forward and keeps the edit on disk; nv refused it as a change in the way.
t ff-over-a-staged-match
echo one > a; git add -A; git commit -q -m one
git switch -q -c b3; mkdir d; echo eps > d/b; git add .; git commit -q -m two
git switch -q -c b2; echo edit > d/b
git reset -q --soft HEAD~1
git merge -q b3; echo "merge $?"
git status --porcelain; git log --format=%s -1; cat d/b
# 10: a tracked file that became a directory holding only an ignored file, its removal staged.
# Nothing at `d` is written or removed by going to a branch without `d`: Git goes; nv refused.
t switch-over-an-ignored-directory
echo a > a; git add -A; git commit -q -m one
git switch -q -c b1; echo d > d; git add d; git commit -q -m two
echo d/e > .gitignore
rm d; mkdir -p d/e/f; echo ign > d/e/f/g
git add .
git switch -q main; echo "switch $?"
git branch --show-current; find d -type f; git status --porcelain
# 02: a tracked file that became a directory with an untracked file in it, and a branch without
# the file. Git refuses, as it would lose the untracked file; nv went.
t switch-over-a-directory-that-was-a-file
git commit -q --allow-empty -m e
git branch b1
mkdir d; echo x > d/e; git add .; git commit -q -m de
rm d/e; mkdir -p d/e/f; echo precious > d/e/f/g
git switch -q b1; echo "switch $?"
git branch --show-current; git status --porcelain; cat d/e/f/g
# 06: adding an ignored file under a directory that was a tracked file. Git stages nothing; nv
# staged the removal of the file.
t add-ignored-below-a-file
echo beta > d; git add d; git commit -q -m one
rm d; mkdir -p d/e/f; echo x > d/e/f/g
echo e/ > .gitignore
git add d/e/f/g; echo "add $?"
git status --porcelain
