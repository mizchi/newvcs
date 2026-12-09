# The twenty-fifth round (a twin directory under real Git, random histories and command lines).
# Git's cleanup of a message takes only spaces, tabs and line ends for blank: a form feed, a
# vertical tab and spaces beyond ASCII stay, and nv stripped them, making other commit ids.
git init -q -b main msg && cd msg
git commit -q --allow-empty -m "$(printf 'subject\n\n\014\nend\014')"
git cat-file -p HEAD | od -c | sed -n '1,$p' | tail -4
git log -1 --format=%H
git commit -q --allow-empty -m "$(printf 'x\013\n\n\013')"
git log -1 --format=%H
git commit -q --allow-empty -m "$(printf 'wide\342\200\203\nno-break\302\240\n\343\200\200')"
git log -1 --format=%H
git tag -a -m "$(printf 'tag\302\240')" t1; git rev-parse t1
cd ..

# A name with a slash at its end takes what is below it, never the file of that name: a tracked
# file made an empty directory is not removed by `add d/`, and nv staged its removal.
git init -q -b main slash && cd slash
echo x > d; git add d; git commit -q -m one
echo y > d; git add d/; echo "file: $?"
rm d; git add d/; echo "gone: $?"
mkdir d; git add d/; echo "empty: $?"; git status --porcelain
git commit -q -m two; echo "commit: $?"
echo z > d/z; git add d/; echo "full: $?"; git status --porcelain
git commit -q -m three; git log -1 --format=%H
cd ..

# A file added right below a tracked file made a directory: Git stages the file's removal with it.
git init -q -b main below && cd below
echo x > d; echo e > e; git add -A; git commit -q -m one
rm d; mkdir -p d/sub; echo y > d/sub/h.txt; git add d/sub/h.txt; git status --porcelain
git commit -q -m two; git log -1 --format=%H
cd ..

# A path above the top of the tree is refused by every command that takes one, and in Git's
# words: `checkout --`, `reset --` and `ls-tree` took it for nothing, or for the top.
git init -q -b main above && cd above
echo a > a; git add a; git commit -q -m one
for c in "checkout --" "reset --" "ls-tree HEAD" "blame" "mv a"; do
  git $c ../x; echo "$c: $?"
done
git reset -q -- ../above/a; echo "reset inside: $?"
cd ..

# A name that looks like a pattern is a path to Git, with no `--`, even where it begins as a
# revision that is nothing: `rev-parse` says it again, as it says a file's name.
git init -q -b main pattern && cd pattern
echo b > '[br]'; git add -A; git commit -q -m one
git rev-parse 'nope:*star'; echo "rev-parse: $?"
git rev-parse HEAD 'HEAD~5:[br]' >/dev/null; echo "rev-parse two: $?"
cd ..

# A binary change in a stat takes room for its "Bin X -> Y bytes": Git keeps the graph column at
# least that wide less four, and a long name gives way to it.
git init -q -b main binstat && cd binstat
long=$(printf 'L%.0s' $(seq 1 120))
printf 'a\0b\n' > "$long"; printf 'x\ny\n' > short; git add -A; git commit -q -m one
printf 'a\0b and more bytes than before here\n' > "$long"; : > short
COLUMNS=80 git diff --stat
COLUMNS=80 git diff --stat | awk '{ print length($0) }'
git add -A; git commit -q -m two
COLUMNS=80 git show --stat --format=%s HEAD
cd ..
