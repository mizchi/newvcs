# `reset HEAD <path>` before the first commit: HEAD names nothing, and Git says so and exits 128,
# with what is staged left as it was (forty-third round: nv unstaged it, exit 0). With no
# revision the paths are unstaged, as Git does.
git init -q -b main repo && cd repo
echo a > a && echo b > b && git add a b
git reset HEAD a; echo "exit $?"
git status --short
git reset -q b; echo "exit $?"
git status --short
git reset -q -- a; echo "exit $?"
git status --short
git add a && git reset -q HEAD -- a; echo "exit $?"
git status --short
