# A switch in which a directory becomes a link and a link becomes a directory, with many files
# on either side: each file is written inside the repository, never where a link leads, however
# many files of the same directory were written before it (mizchi/newvcs#34: a directory is now
# asked after once in a switch, not once for every file in it).
mkdir outside; echo kept > outside/kept.txt
git init -q -b main repo && cd repo
mkdir -p d/sub e
for i in 1 2 3 4 5; do echo "$i" > "d/f$i.txt"; echo "$i" > "d/sub/g$i.txt"; echo "$i" > "e/h$i.txt"; done
ln -s ../outside l
git add -A && git commit -q -m dirs
git checkout -q -b swapped
git rm -q -r d l && ln -s ../outside d && mkdir -p l/sub
for i in 1 2 3 4 5; do echo "s$i" > "l/f$i.txt"; echo "s$i" > "l/sub/g$i.txt"; echo "s$i" > "e/h$i.txt"; done
git add -A && git commit -q -m swapped
for to in main swapped main swapped; do
  git checkout -q "$to"; echo "to $to: $?"
  git status --porcelain
  find . -path ./.git -prune -o -path ./.nv -prune -o -type l -print -o -type f -print | sort
  cat e/h3.txt; ls ../outside
done
# The same with a hard reset, and with one file edited on the way.
echo edited > e/h1.txt
git reset -q --hard main; echo "reset: $?"; git status --porcelain; cat d/sub/g5.txt e/h1.txt; ls ../outside l
git log --format='%H %s' swapped
