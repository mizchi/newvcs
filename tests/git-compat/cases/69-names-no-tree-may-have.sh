# Names Git will not put in a tree on any system: what NTFS takes for `.git` (its short name, a
# name in other case), and a link at `.gitmodules`. `add` adds nothing and exits 128; to `status`
# they are untracked files. (nv recorded them, and then could not read what it had recorded.)
git init -q -b main repo && cd repo
echo a > a.txt && git add a.txt && git commit -q -m one
mkdir sub && echo x > sub/git~1 && echo b > b.txt
git status --porcelain
git add -A 2>/dev/null; echo "add -A: $?"
git add sub/git~1 2>/dev/null; echo "add: $?"
git status --porcelain
rm -r sub && mkdir d && echo x > d/.GIT
git add . 2>/dev/null; echo "add .: $?"
git status --porcelain
rm -r d && echo t > target && ln -s target .gitmodules && ln -s target .GITMODULES
git add .gitmodules 2>/dev/null; echo "add link: $?"
git add .GITMODULES 2>/dev/null; echo "add link in capitals: $?"
git add -A 2>/dev/null; echo "add -A: $?"
git status --porcelain
git commit -q -am two 2>/dev/null; echo "commit -a: $?"
# A file there is a file, and the rest is added once the links are gone.
rm .gitmodules .GITMODULES && echo '[submodule "x"]' > .gitmodules
git add -A; echo "add -A: $?"
git status --porcelain
git commit -q -m three && git ls-tree -r HEAD | cut -c1-6,53-
