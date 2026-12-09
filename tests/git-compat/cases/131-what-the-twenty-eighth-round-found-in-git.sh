# What the twenty-eighth round found in `nv git` against Git, and what a review of the pull
# request found (CodeRabbit).
t() { # <name>: a repository of its own
  cd "$top" && git init -q -b main "$1" && cd "$1" && echo "--- $1"
}
top=$(pwd)
# What a hint says is the Git version's (case 89): left out where only the refusal is the point.
nohint() { grep -v '^hint:'; }
# An ignored path is named from the top of the tree, and once: the directory the rules leave out,
# or the file, however it was written and wherever the command was run.
t ignored-names
mkdir -p d/e s && echo a > d/e/a.txt && echo k > s/k
git add -A && git commit -q -m one
printf 'd/\n*.o\n' > .gitignore
echo b >> d/e/a.txt; echo o > s/f.o
cd d/e
{ git add '*.txt' 2>&1; echo "add '*.txt' from d/e: $?"; } | nohint
git status --porcelain
git reset -q
{ git add a.txt 2>&1; echo "add a.txt from d/e: $?"; } | nohint
git reset -q
cd ../../s
{ git add f.o 2>&1; echo "add f.o from s: $?"; } | nohint
{ git add ./f.o ../s/f.o 2>&1; echo "add ./f.o ../s/f.o from s: $?"; } | nohint
cd ..
git status --porcelain
# What comes after `--` is paths to log and show, however it looks.
t after-dashes
echo a > ./--format=hello && echo b > ./--name-only && echo c > ./--name-status
git add -- --format=hello --name-only --name-status && git commit -q -m one
echo x > other && git add other && git commit -q -m two
git log --oneline -- --format=hello; echo "log -- --format=hello: $?"
git log --oneline -- --name-only --name-status; echo "log -- names: $?"
git log --oneline -- --name-only; echo "log -- --name-only: $?"
git show --format=%s HEAD~1 -- --format=hello; echo "show -- --format=hello: $?"
git show --format=%s HEAD~1 -- --name-only; echo "show -- --name-only: $?"
# show refuses a format or a listing it does not take whatever it shows: a commit the paths
# prune, a tag.
git tag -a -m 'tag msg' v1
git show --name-only --name-status -- nowhere 2>&1; echo "names both, pruned: $?"
git show --format=hello -- nowhere 2>&1; echo "bad format, pruned: $?"
git show --name-only --name-status v1 2>&1; echo "names both, tag: $?"
git show --format=hello v1 2>&1; echo "bad format, tag: $?"
# `d` beside `d/`, with `d` a tracked file made an empty directory: `d` names the file.
t file-and-directory-named
echo a > d && echo k > keep && git add -A && git commit -q -m one
rm d && mkdir d
for paths in "d d/" "d/ d" "d" "d/"; do
  git add $paths; echo "add $paths: $?"
  git status --porcelain
  git reset -q
done
# The last tracked file made a directory, named itself by what is added: Git stages its removal
# with what is below it.
t last-file-made-a-directory
echo a > a && echo d > d && git add -A && git commit -q -m one
rm d && mkdir -p d/sub && echo h > d/sub/h.txt
git add -A; echo "add -A: $?"
git status --porcelain
git commit -q -m two; echo "commit: $?"
git ls-tree -r --name-only HEAD
git reset -q --soft HEAD~1; git reset -q
git add .; echo "add .: $?"
git status --porcelain
git reset -q
git add d; echo "add d: $?"
git status --porcelain
# A Git directory and a work tree named, in either order, each value as the next word.
cd "$top" && echo "--- named-git-directory"
"$REAL_GIT" init -q --bare bare.git
git init -q -b main named && cd named && echo a > a && git add a && git commit -q -m one
B=$(cd ../bare.git && pwd); W=$(pwd)
git --git-dir "$B" --work-tree "$W" rev-parse --is-bare-repository; echo "git-dir first: $?"
git --work-tree "$W" --git-dir "$B" rev-parse --is-bare-repository; echo "work-tree first: $?"
git --work-tree="$W" --git-dir "$B" rev-parse --is-bare-repository; echo "work-tree= first: $?"
# A path written with a slash at its end is a directory's: a file of that name in a commit is not
# under it, to log, show and diff.
t directory-written-as-one
mkdir d && echo 1 > d/a && echo k > keep && git add . && git commit -q -m one
git rm -q -r d && echo file > d && git add d && git commit -q -m two
git rm -q d && mkdir d && echo 2 > d/b && git add d && git commit -q -m three
echo file > e && git add e && git commit -q -m four
git log --format=%s --name-status -- d/
git log --format=%s --name-status -- e/ keep
git show --format=%s --name-status HEAD~2 -- d/
git diff --name-status HEAD~3 HEAD~2 -- d/
git diff --name-status HEAD~3 HEAD~2 -- d
git log --format=%s --name-status HEAD d/
echo 3 > d/b && git diff --name-status -- d/; git diff --name-status HEAD -- d/
cd d && git log --format=%s -- ../d/ && cd ..
# Where the name is a file: nothing is under it.
echo edit >> e && git add e && echo again >> e
git log --format=%s -- e/; echo "log -- e/: $?"
git show --format=%s HEAD -- e/; echo "show HEAD -- e/: $?"
git diff -- e/; echo "diff -- e/: $?"
git diff --cached -- e/; echo "diff --cached -- e/: $?"
git diff HEAD -- e/; echo "diff HEAD -- e/: $?"
git diff e/ 2>&1; echo "diff e/: $?"
git log e/ 2>&1; echo "log e/: $?"
git show HEAD e/ 2>&1; echo "show HEAD e/: $?"
git log --format=%s d/ 2>&1; echo "log d/: $?"
git status --porcelain
# A file the attributes say is not diffed is cut into 64 bytes at a time when renames are looked
# for, its carriage returns kept, as Git cuts a binary file: no rename where the lines are alike.
t renamed-not-diffed
printf 'd/** -diff\n' > .gitattributes
mkdir -p d && printf 'x\r\nbeta\r\n    pass\r\ndef f():\r\n}\r\neta\r\ndelta\r\neta\n  return 0;\r\ntheta\r\n    pass\r\neps\r\n\n' > d/a.c
git add -A && git commit -q -m one
rm -f d/a.c && printf 'beta\r\n    pass\r\ndef f():\r\n}\r\neta\r\ndelta\r\neta\n  return 0;\r\ndelta\ntheta\r\n    pass\r\neps\r\n\n' > b.c
git add -A
git status --porcelain
git diff --cached --name-status
git commit -m two
git log --format=%s --name-status -1
git show --format=%s --stat HEAD
# What is said on the errors, as Git says it: every path that matched nothing, a file named from
# the top, the start point before the name, a directory written as one, and Git's hint.
t said-on-the-errors
mkdir -p d/e && echo a > a && echo b > d/e/b && git add -A && git commit -q -m one
git checkout -- a nope1 nope2 2>&1; echo "checkout: $?"
git restore --staged -- nope1 nope2 2>&1; echo "restore: $?"
(cd d/e && git commit -q --allow-empty -F ../nomsg.txt 2>&1; echo "commit -F from d/e: $?")
git switch -c main nosuch 2>&1; echo "switch -c main nosuch: $?"
git blame -- d/ 2>&1; echo "blame -- d/: $?"
git switch -q -c side && echo s > a && git commit -q -am s
git switch -q main && echo m > a && git commit -q -am m
git merge side >/dev/null 2>&1
git merge side 2>&1; echo "merge again: $?"
git merge --abort
git checkout -b main nosuch 2>&1; echo "checkout -b main nosuch: $?"
git switch -c main HEAD 2>&1; echo "switch -c main HEAD: $?"
git switch -c 'bad..name' nosuch 2>&1; echo "switch -c bad..name nosuch: $?"
