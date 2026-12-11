# A merge stopped on a conflict and left behind by `checkout -b`: the file stays unmerged, no merge
# is under way, and Git merges nothing over it, whatever is named, until it is added. Branches made
# where HEAD is are made (not by a quiet `checkout -b`), and `status` tells how to unstage it. The
# thirty-second round found `merge old` say "Already up to date." and `merge dev` make a commit,
# `status` speak of a merge to abort, and `switch -c` refused.
git init -q -b main w && cd w || exit 99
printf '1\n2\n3\n' > f; echo g > g; git add f g; git commit -q -m base; git branch old
git checkout -q -b dev; printf '1\nD\n3\n' > f; git commit -q -a -m dev
git checkout -q main; printf '1\nM\n3\n' > f; git commit -q -a -m main
git merge -q dev 2>&1; echo "merge: $?"
git checkout -b topic 2>&1; echo "checkout -b: $?"
git merge old 2>&1; echo "merge old: $?"
git merge --ff-only old 2>&1; echo "merge --ff-only: $?"
git merge --no-ff main 2>&1; echo "merge --no-ff: $?"
git merge dev 2>&1; echo "merge dev: $?"
git merge nope 2>&1; echo "merge nope: $?"
git merge --abort 2>&1; echo "merge --abort: $?"
git switch -q -c t1 2>&1; echo "switch -q -c: $?"
git switch -c t2 2>&1; echo "switch -c: $?"
git checkout -q -b t3 2>/dev/null; echo "checkout -q -b: $?"
git checkout -b t4 2>&1; echo "checkout -b: $?"
git checkout -b t5 HEAD 2>/dev/null; echo "checkout -b HEAD: $?"
git switch -c t6 main 2>/dev/null; echo "switch -c main: $?"
git branch
git status
echo x > g && git add g && git status
git add f && git status --short
git merge old 2>&1; echo "merge old: $?"
git commit -q -m resolved && git log --oneline
# In a merge, a branch to be made that is there is said first, once where it starts is known.
git checkout -q -b c2 old && printf '1\nX\n3\n' > f && git commit -q -a -m x && git checkout -q t4
git merge -q c2 2>&1; echo "merge: $?"
git checkout -b old HEAD 2>&1; echo "checkout -b: $?"
git switch -c old HEAD^ 2>&1; echo "switch -c: $?"
git checkout -q -b old 2>&1; echo "checkout -q -b: $?"
git checkout -b old nope 2>&1; echo "checkout -b: $?"
git switch -c old nope 2>&1; echo "switch -c: $?"
git checkout -b fresh nope 2>&1; echo "checkout -b: $?"
