# An option that takes a value, given last with none (dogfooding: nv said "option `-L` requires a
# value" with exit 129 for all of them). Git's parser says "switch `L'" of a letter and "option
# `file'" of a word; `log -n` is the revision parser's, which says it otherwise and exits 128.
git init -q -b main repo && cd repo
echo a > a.txt && git add a.txt && git commit -q -m one
echo '== blame a.txt -L'; git blame a.txt -L 2>&1; echo "exit $?"
echo '== commit -m'; git commit -m 2>&1; echo "exit $?"
echo '== commit -am'; git commit -am 2>&1; echo "exit $?"
echo '== commit --file'; git commit --file 2>&1; echo "exit $?"
echo '== tag -m'; git tag -m 2>&1; echo "exit $?"
echo '== log -S'; git log -S 2>&1; echo "exit $?"
echo '== log -n'; git log -n 2>&1; echo "exit $?"
echo '== switch -c'; git switch -c 2>&1; echo "exit $?"
echo '== log --oneline'; git log --oneline
