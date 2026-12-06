# `blame` (dogfooding: where a line came from took a loop of `show`): lines from several
# commits and authors, through a merge whose sides each brought lines, a file whose last line
# has no newline, ten lines and more, and a revision and a path given.
git init -q -b main repo && cd repo
t=1700000100
tick() { t=$((t + 60)); export GIT_COMMITTER_DATE="$t -0500" GIT_AUTHOR_DATE="$t +0900"; }
# (Every blame here shows a line of the root commit: where none is shown, Git 2.43 keeps a
# column for its `^` and later Git does not.)
mkdir src && printf '1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n' > src/n.txt && printf 'top\n' > top.txt
tick; git add -A && git commit -q -m base
export GIT_AUTHOR_NAME="Bo"
printf '1\n2\ntwo-ish\n3\n4\n5\n6\n7\n8\n9\n10\n11\n' > src/n.txt && printf 'top\nmore' > top.txt
tick; git commit -qam 'Bo adds'
git switch -q -c side HEAD~1
export GIT_AUTHOR_NAME="Someone Longer" GIT_AUTHOR_DATE="1700001000 -0230"
printf '1\n2\n3\n4\n5\n6\n7\n8\n9\nten\n11\n' > src/n.txt
t=$((t + 60)); export GIT_COMMITTER_DATE="$t -0500"; git commit -qam 'side: ten'
git switch -q main
tick; git merge -q --no-edit side
export GIT_AUTHOR_NAME="A U Thor"
printf '1\n2\ntwo-ish\n3\n4\nfive\n6\n7\n8\n9\nten\n11\n12\n' > src/n.txt
tick; git commit -qam 'five and twelve'
echo '== blame src/n.txt'; git blame src/n.txt
echo '== blame top.txt'; git blame top.txt
echo '== blame HEAD~1 -- src/n.txt'; git blame HEAD~1 -- src/n.txt
echo '== blame side src/n.txt'; git blame side src/n.txt
echo '== blame nosuch top.txt'; git blame nosuch top.txt; echo "exit $?"
echo '== blame top.txt top.txt'; git blame top.txt top.txt; echo "exit $?"
echo '== blame -- nowhere'; git blame -- nowhere; echo "exit $?"
cd src
echo '== from a directory'; git blame -- n.txt
