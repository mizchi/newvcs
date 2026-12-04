# A name that is two things at once (thirteenth round): a revision and a file, where a command
# takes both without `--`; a branch and a tag, where a branch is made from it.
git init -q -b main . && echo a > dev && echo b > b && echo f > f && git add -A && git commit -q -m one
git branch dev && git branch b
git show dev >/dev/null; echo "show dev: $?"
git show dev -- >/dev/null; echo "show dev --: $?"
git show --format=%s dev -- | head -1; echo "show dev --, said: $?"
echo staged >> f && git add f
git reset b f; echo "reset b f: $?"; git status --porcelain
git reset b; echo "reset b: $?"; git status --porcelain
git reset b -- f; echo "reset b -- f: $?"; git status --porcelain
git add f && git reset -q -- b; echo "reset -- b: $?"; git status --porcelain
git log --format=%s dev; echo "log dev: $?"
git log --format=%s dev --; echo "log dev --: $?"
git diff dev; echo "diff dev: $?"
# A branch made from a name that is a tag and a branch: refused, and from the branch HEAD is on
# when that one's name is a tag's too; from HEAD by that name, made.
git tag t1 && git branch t1
git branch new t1; echo "branch new t1: $?"
git branch from-tag refs/tags/t1; echo "branch from the tag: $?"
git branch from-commit HEAD~0; echo "branch from a commit: $?"
git tag main
git branch other; echo "branch other: $?"
git branch other2 HEAD; echo "branch other2 HEAD: $?"
git checkout -q -b x; echo "checkout -b: $?"
git branch | cat
git branch nosuch-start nosuch; echo "branch from nothing: $?"
