# Of `--ff`, `--no-ff` and `--ff-only`, the last given holds (forty-third round: nv took
# `--no-ff --ff-only` for `--no-ff` and refused to fast-forward).
git init -q -b main repo && cd repo
echo a > a && git add a && git commit -q -m one
git branch b && git switch -q b && echo b > b && git add b && git commit -q -m two && git switch -q main
git branch c b
git merge --no-ff --ff-only b; echo "exit $?"
git log --oneline
git reset -q --hard HEAD~1
git merge --ff-only --no-ff -m merged c; echo "exit $?"
git log --oneline && git cat-file -p HEAD | grep -c '^parent '
