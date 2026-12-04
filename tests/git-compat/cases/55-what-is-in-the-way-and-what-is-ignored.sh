# What stands in the way of a move, and a file staged or committed before a
# rule came to ignore it (mizchi/newvcs#21, #22).
git init -q -b main repo && cd repo
echo a > a && echo t > target && git add a && git commit -qm first
ln -s target b
git mv a b; echo "mv onto an untracked link: $?"
ls -l b | cut -c1; cat b
mkdir d && echo mine > d/a
git mv a d; echo "mv into a directory holding an untracked a: $?"
cat d/a
git status --porcelain
rm -r d b
echo "--- committed, then ignored"
echo keep > keep.log && git add keep.log && git commit -qm "add log"
echo "*.log" > .gitignore && git add .gitignore
echo more >> keep.log
git commit -qam "ignore logs"; echo "commit: $?"
git show --name-status --format=%s HEAD
git ls-tree -r --name-only HEAD
echo "--- staged, then ignored"
echo staged > staged.tmp && git add staged.tmp
echo "*.tmp" >> .gitignore
echo edited > staged.tmp
git status --porcelain
git commit -qam "ignore tmp"; echo "commit: $?"
git show --name-status --format=%s HEAD
git ls-tree -r --name-only HEAD
git status --porcelain
echo "--- staged, ignored, then removed from disk"
echo gone > gone.tmp
git add gone.tmp 2>/dev/null; echo "add ignored: $?"
echo "*.tmp" > .gitignore.new && echo x > x.txt && git add x.txt
mkdir -p sub && echo s > sub/s.tmp
git status --porcelain
echo "--- in a directory that a rule then ignores"
mkdir -p build/out && echo o > build/out/o.txt && echo p > build/p.txt
git add build && git commit -qm "build output"
echo "build/" >> .gitignore
echo o2 > build/out/o.txt
mkdir -p cache && echo c > cache/c.txt && git add cache/c.txt
echo "cache" >> .gitignore
echo c2 > cache/c.txt
git status --porcelain
git commit -qam "ignore build and cache"; echo "commit: $?"
git show --name-status --format=%s HEAD
git ls-tree -r --name-only HEAD
git status --porcelain
git diff HEAD --stat
echo "--- links in the way of a move"
echo m > m && mkdir realdir && git add m && git commit -qm "m"
ln -s realdir dirlink
git mv m dirlink; echo "mv onto a link to a directory: $?"
ls realdir; ls -l dirlink | cut -c1
ln -s nowhere dangling
git mv m dangling; echo "mv onto a dangling link: $?"
ls -l dangling | cut -c1
ln -s m selflink
git mv m selflink; echo "mv onto a link to itself: $?"
ls -l selflink | cut -c1
git status --porcelain
echo "--- added, nested rule, no edit"
mkdir -p s/t && echo n > s/t/n.dat && git add s/t/n.dat
echo "*.dat" > s/.gitignore
git commit -qam "nested"; echo "commit: $?"
git ls-tree -r --name-only HEAD
echo "--- added, info/exclude"
echo q > q.bin && git add q.bin
echo "*.bin" >> .git/info/exclude
git commit -qam "exclude"; echo "commit: $?"
git ls-tree -r --name-only HEAD
echo "--- added, rule that ignores its directory, from a subdirectory"
mkdir -p gen/x && echo g > gen/x/g.c && git add gen
echo "/gen/" > .gitignore && git add .gitignore
echo g2 > gen/x/g.c
(cd gen && git commit -qam "gen"; echo "commit: $?")
git ls-tree -r --name-only HEAD
echo "--- added in a directory ignored, file removed"
mkdir -p h && echo h > h/h.c && git add h && git commit -qm h
echo "h" >> .gitignore
rm h/h.c
git commit -qam "rm h"; echo "commit: $?"
git ls-tree -r --name-only HEAD
git status --porcelain
