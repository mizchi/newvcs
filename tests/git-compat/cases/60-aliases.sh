# A name the configuration gives as `alias.<name>` stands for the words it is set to, with what
# was typed after it; an alias may be made of another; one that begins with `!` is a line for
# the shell, run at the top of the tree. A command of Git's own is never an alias.
git init -q -b main repo && cd repo
git config alias.ci 'commit -q -m'
git config alias.st 'status --porcelain'
git config alias.last "log -n 1 --format='%s by %an'"
git config alias.again st
git config alias.status 'log --format=%s'
git config alias.where '!basename "$PWD"; echo "prefix: [$GIT_PREFIX]"; echo "words: $#"'
git config alias.say '!f() { echo "said $1 and $2"; }; f'
git config alias.st; echo "read back: $?"
git config alias.nothing; echo "not set: $?"
echo a > a.txt; mkdir sub; echo b > sub/b.txt
git add -A && git ci 'the first'; echo "ci: $?"
git last
echo c > c.txt; git st; echo "st: $?"; git again; git status --porcelain
(cd sub && git where one two); echo "shell: $?"
(cd sub && git st)
git say this 'that too'
# What does not end is said, and nothing is run.
git config alias.loop1 loop2; git config alias.loop2 loop1
git loop1; echo "a loop: $?"
git config alias.self self
git self; echo "itself: $?"
git config alias.open "log --format='%s"
git open; echo "a quote left open: $?"
# The shell's answer is the command's.
git config alias.fail '!exit 7'
git fail; echo "carried: $?"
# Set again, the later one is the alias.
git config alias.st 'status --short --branch'
git st
git ci 'the second' -a; git add c.txt && git ci 'the third'; git log --format='%H %s'
