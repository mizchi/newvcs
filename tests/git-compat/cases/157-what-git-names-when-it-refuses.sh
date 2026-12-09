# What Git names when it refuses, as the thirty-first round found nv named otherwise: the branch
# checked out, which is not deleted though it has no commit yet; the paths the rules leave out, in
# the order of their names; the first of the paths given that matches nothing, a pattern among
# them; a source and a destination of `mv` from the top of the tree, into a directory as the name
# it would have there; an alias that is empty, whose first word is no command. How a hint says to
# turn it off is the Git version's (case 89: 2.43 says `git config advice.<name> false` on two
# lines, 2.56 `git config set ...` on one), and is left out.
turnoff() { grep -v -e '^hint: Turn this message off by running$' -e '^hint: "git config advice\.' -e '^hint: Disable this message with '; }
git init -q -b main repo && cd repo
git branch -D main 2>&1 | sed "s#$PWD#PWD#"
git branch -d main 2>&1 | sed "s#$PWD#PWD#"
git branch -d main 2>/dev/null; echo "delete: $?"
printf '*.log\nbuild/\n**/deep/*.tmp\n' > .gitignore && mkdir -p build a/deep && echo > build/o && echo > a/deep/q.tmp && echo > z.log
{ git add z.log build/o a/deep/q.tmp 2>&1; echo "add: $?"; } | turnoff
git add 'x*y' other 2>&1; echo "add: $?"
git add other 'x*y' 2>&1; echo "add: $?"
git add .gitignore 'x*y' 'z*q' 2>&1; echo "add: $?"
mkdir d && echo x > d/x && mkdir d/in && echo y > d/in/y && git add d && git commit -q -m one
cd d
git mv nope x2 2>&1; echo "mv: $?"
git mv nope in 2>&1; echo "mv: $?"
echo u > untracked && git mv untracked in 2>&1; echo "mv: $?"
cd ..
export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=alias.empty GIT_CONFIG_VALUE_0=
git empty 2>&1; echo "alias: $?"
git status --short
