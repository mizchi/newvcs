# The twenty-seventh round (a twin directory under real Git, random histories and command lines).
# A merge run in a directory the merged branch makes a file: refused, as a switch is, and nothing
# changed (nv removed the directory the command stood in, wrote the file and moved the branch).
git init -q -b main cwd && cd cwd
mkdir d; printf 'x\n' > d/x; printf 'k\n' > k; git add -A; git commit -qm base
git switch -q -c feat
git rm -q -r d; printf 'file\n' > d; git add d; git commit -qm 'd is a file'
git switch -q main
cd d; git merge feat; echo "fast-forward: $?"; cd ..
git log --format='%h %s' -n1
test -d d && echo "d is a directory"
printf 'k2\n' > k; git commit -qam 'main edit'
cd d; git merge -m 'merge feat' feat; echo "merge: $?"; cd ..
git log --format='%h %s' -n1
test -d d && echo "d is a directory"
git status --porcelain
cd ..

# The list of what conflicted, in the message a merge that stopped leaves: each name as it is, and
# every line of one with a newline in it commented (nv left the second line uncommented, so the
# commit was another).
git init -q -b main odd-name && cd odd-name
N="$(printf 'nl\nname')"
printf 'a\nb\nc\n' > "$N"; printf 'a\nb\nc\n' > ü.txt; git add -A; git commit -qm base
git switch -q -c t; printf 'a\nT\nc\n' > "$N"; printf 'a\nT\nc\n' > ü.txt; git commit -qam t
git switch -q main; printf 'a\nM\nc\n' > "$N"; printf 'a\nM\nc\n' > ü.txt; git commit -qam m
git merge t >/dev/null 2>&1
printf 'r\n' > "$N"; printf 'r\n' > ü.txt
git commit -q -a --no-edit
git log --format='%H%n%B' -n1
cd ..

# No address set but `$EMAIL`: Git commits with it; and with an address but no name, the name of
# the password database's entry (nv said it could not find the address).
git init -q -b main who && cd who
echo a > a; git add a
env -u GIT_AUTHOR_EMAIL -u GIT_COMMITTER_EMAIL EMAIL=mail@example.org git commit -qm one; echo "commit: $?"
echo b > b; git add b
env -u GIT_AUTHOR_NAME -u GIT_COMMITTER_NAME git commit -qm two; echo "commit: $?"
git log --format='%an <%ae> | %cn <%ce>'
cd ..

# `merge --abort` puts back only what the merge staged: a directory the merge did not touch, made
# a file on disk, stays as it is (nv refused it as in the way); and a file the merge brought whose
# directory is now a file is not up to date, and the abort is refused (nv went on).
git init -q -b main abort-kept && cd abort-kept
mkdir -p lib/sub; printf 'eps\n' > lib/sub/three.c; printf 'a\nb\nc\n' > c; git add -A; git commit -qm base
git switch -q -c feat; printf 'a\nT\nc\n' > c; git commit -qam t
git switch -q main; printf 'a\nM\nc\n' > c; git commit -qam m
git merge --no-edit feat >/dev/null
rm -rf lib/sub; printf 'precious' > lib/sub
git merge --abort; echo "abort: $?"
git status --porcelain
cat lib/sub; echo
cd ..
git init -q -b main abort-brought && cd abort-brought
printf 'a\nb\nc\n' > c; git add c; git commit -qm base
git switch -q -c feat; mkdir -p lib/sub; printf 'eps\n' > lib/sub/three.c; printf 'a\nT\nc\n' > c; git add -A; git commit -qm t
git switch -q main; printf 'a\nM\nc\n' > c; git commit -qam m
git merge --no-edit feat >/dev/null
rm -rf lib/sub; printf 'mine' > lib/sub
git merge --abort; echo "abort: $?"
git status --porcelain
cat lib/sub; echo
cd ..

# A merge whose conflict is settled back to what HEAD has: Git's long status says nothing of what
# there is to commit (nv: "nothing to commit, working tree clean"); and the refusal to commit with
# a path still unmerged lists its name as it is (nv quoted it).
git init -q -b main settled && cd settled
printf 'a\nb\nc\n' > ü.txt; git add -A; git commit -qm base
git switch -q -c t; printf 'a\nT\nc\n' > ü.txt; git commit -qam t
git switch -q main; printf 'a\nM\nc\n' > ü.txt; git commit -qam m
git merge t >/dev/null
git commit --no-edit 2>/dev/null; echo "commit: $?"
printf 'a\nM\nc\n' > ü.txt; git add ü.txt
git status
echo x > untracked; git status | tail -2
cd ..

# Messages: a branch before the first commit, a path beyond a link, a control character in a
# pathspec, a tag given to `switch`, a reset of paths during a merge, a merge during a merge that
# is settled, and a message file that is not there.
git init -q -b main words && cd words
git branch x 2>&1; echo "branch: $?"
mkdir real; echo r > real/r; ln -s real lnk; printf 'a\nb\nc\n' > f; printf "c\n" > "$(printf 'ctl\001x')"; git add -A; git commit -qm one; git tag -a v1 -m t
git add lnk/ 2>&1; echo "add: $?"
git checkout -- "$(printf 'no\001pe')" 2>&1; echo "checkout: $?"
git switch v1 2>&1; echo "switch: $?"
git switch -q -c t; printf 'a\nT\nc\n' > f; git commit -qam t
git switch -q main; printf 'a\nM\nc\n' > f; git commit -qam m
git merge t >/dev/null 2>&1
git reset -q -- lnk 2>&1; echo "reset: $?"
printf 'a\nM\nc\n' > f; git add f
git merge t 2>&1; echo "merge: $?"
git commit -F ../no-such-file 2>&1; echo "commit: $?"
cd ..

# `@` is a name for a tag and for a branch (nv refused it), and a tag's name Git refuses is said
# with a stop at its end.
git init -q -b main at && cd at
echo a > a; git add a; git commit -qm one
git tag @; echo "tag: $?"
git tag
git branch @; echo "branch: $?"
git branch
git tag a..b 2>&1; echo "tag: $?"
git branch a..b 2>&1; echo "branch: $?"
cd ..

# `HEAD` is a tag's name too, and not a branch's.
git init -q -b main head-tag && cd head-tag
echo a > a; git add a; git commit -qm one
git tag HEAD; echo "tag: $?"
git tag
git branch HEAD 2>&1; echo "branch: $?"
cd ..
