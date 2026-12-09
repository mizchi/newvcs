# The twenty-third round (a twin directory under real Git, random histories and command lines).
# The base of a merge is the best common ancestor, not the first one met walking back from the
# other side: there, the root was taken for the base, and main's revert of a line lost in a
# clean merge, with another commit id.
git init -q -b main base && cd base
seq 1 8 > e; git add e; git commit -q -m base
git switch -q -c b1
{ sed -i.bak "5s/.*/gamma/" e && rm e.bak; } || exit 99; git commit -q -am c1
git switch -q main
git merge -q --no-edit --no-ff b1
{ sed -i.bak "5s/.*/5/" e && rm e.bak; } || exit 99; git commit -q -am 'revert line 5'
git switch -q b1
echo other > o; git add o; git commit -q -m 'b1 goes on'
git merge -q --no-edit main; echo "merge exit $?"
git log --format='%H %P %s' -1; sed -n 5p e; git status --porcelain
cd ..

# The same base, where it was taken for a conflict Git does not see.
git init -q -b main spurious && cd spurious
seq 1 8 > e; git add e; git commit -q -m base
echo a > a; git add a; git commit -q -m c0
git switch -q -c b1
{ sed -i.bak "5s/.*/gamma/" e && rm e.bak; } || exit 99; git commit -q -am c1
git switch -q main
git merge -q --no-edit --no-ff b1; echo "merge1 exit $?"
{ sed -i.bak "5s/.*/x/" e && rm e.bak; } || exit 99; git commit -q -am c2
git switch -q b1
git merge -q --no-edit --no-ff main; echo "merge2 exit $?"
git log --format='%H %P %s' -1; cat e
cd ..

# A branch made during a merge leaves the merge behind and its file unmerged; added, it is
# settled, and a commit of one parent is made (it stayed unmerged for ever after).
git init -q -b main branched && cd branched
printf '1\n2\n3\n' > a; echo k > keep; git add -A; git commit -q -m base; git branch side
printf '1\nmain\n3\n' > a; git commit -q -am main
git switch -q side; printf '1\nside\n3\n' > a; git commit -q -am side; git switch -q main
git merge side >/dev/null; echo "merge exit $?"
git checkout -b topic; echo "exit $?"
git status --porcelain
printf '1\nresolved\n3\n' > a; git add a; git status --porcelain; git commit -q -m resolved; echo "exit $?"
git log --format='%H %P %s' -1; git status --porcelain
cd ..

# A binary file a merge left unmerged, as ours on disk: put back, it is the merge's to settle.
git init -q -b main binary && cd binary
printf 'b\0ase' > b; git add b; git commit -q -m base; git branch side
printf 'm\0ain' > b; git commit -q -am main
git switch -q side; printf 's\0ide' > b; git commit -q -am side; git switch -q main
git merge -q side >/dev/null 2>&1; echo "merge exit $?"
git restore b; echo "exit $?"; git checkout -- b; echo "exit $?"; git status --porcelain
cd ..

# A file of an old time, as an archive unpacks it, added and then said to be `text`: its times
# are as the index has them, Git does not read it again, and it stays as it was stored.
git init -q -b main old && cd old
printf 'one\r\ntwo\r\n' > a.txt; touch -t 202001010000 a.txt || exit 99
git add a.txt && git commit -q -m one
echo '*.txt text' > .gitattributes
git status --porcelain
git add .gitattributes; git commit -q -a -m two
git rev-parse HEAD; git ls-tree HEAD a.txt
cd ..

# `checkout <branch>` with a file unmerged: Git asks first whether the index is merged, and says
# which file needs merging, exit 1; `switch` says a merge is under way, exit 128.
git init -q -b main conflicted && cd conflicted
echo a > f; git add f; git commit -q -m a; git branch side
echo m > f; git commit -q -am m
git switch -q side; echo s > f; git commit -q -am s; git switch -q main
git merge side >/dev/null; echo "merge exit $?"
git checkout side; echo "exit $?"
git switch side; echo "exit $?"
git status --porcelain
cd ..
