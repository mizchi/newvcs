# `blame -L`, one range of lines: `<start>,<end>`, `<start>,+<count>`, `<start>,` to the end, and
# the rest of Git's numbers (`<start>` alone, `,<end>`, `<start>,-<count>`, an end before the
# start, an end past the last line), with the columns as wide as the lines shown need. Then the
# ranges Git refuses, and what it says of them.
git init -q -b main repo && cd repo
t=1700000100
tick() { t=$((t + 60)); export GIT_COMMITTER_DATE="$t -0500" GIT_AUTHOR_DATE="$t +0900"; }
# (Every range here shows a line of the root commit: where none is shown, Git 2.43 keeps a
# column for its `^` and later Git does not.)
mkdir src && printf '1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n' > src/n.txt && printf 'one\n' > one.txt
tick; git add -A && git commit -q -m base
export GIT_AUTHOR_NAME="Bo"
printf '1\n2\nthree\n4\n5\n6\n7\n8\n9\n10\neleven\n12\n' > src/n.txt
tick; git commit -qam 'Bo adds'
export GIT_AUTHOR_NAME="Someone Longer"
printf '1\n2\nthree\n4\nfive\n6\n7\n8\n9\n10\neleven\n12\n' > src/n.txt
tick; git commit -qam 'five'
for range in 1,3 3,5 4,+2 2,+2 10, 4,4 5,3 3 ,4 4,-2 1,13 12,+5 ,+3 ,-3 +4,5 ' 4, 6' 12,; do
  echo "== blame -L '$range' src/n.txt"; git blame -L "$range" src/n.txt; echo "exit $?"
done
echo '== blame -L4,5 src/n.txt'; git blame -L4,5 src/n.txt
echo '== blame -L 1,2 HEAD~1 -- src/n.txt'; git blame -L 1,2 HEAD~1 -- src/n.txt
echo '== blame HEAD -L 2,4 src/n.txt'; git blame HEAD -L 2,4 src/n.txt
echo '== blame -L 1, one.txt'; git blame -L 1, one.txt
for range in 0,2 2,0 -3 13, 13,14 2,+0 4,-0 x,2 3,x 3,+ 3,4,5; do
  echo "== blame -L '$range' src/n.txt"; git blame -L "$range" src/n.txt 2>&1; echo "exit $?"
done
echo '== blame -L 2, one.txt'; git blame -L 2, one.txt 2>&1; echo "exit $?"
echo '== blame -L x,2 nosuch'; git blame -L x,2 nosuch 2>&1; echo "exit $?"
cd src
echo '== from a directory'; git blame -L 3,+2 -- n.txt
echo '== past the end, from a directory'; git blame -L 20, n.txt 2>&1; echo "exit $?"
