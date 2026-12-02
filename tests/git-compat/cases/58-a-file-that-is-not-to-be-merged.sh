# A path whose `.gitattributes` unsets `merge` (`-merge`, or `binary`, which says it too) is not
# merged line by line: changed on both sides it is a conflict, with ours left in the file and no
# markers written into it. `merge=binary` says the same by name. A change on one side alone is
# taken, as for any file.
git init -q -b main repo && cd repo
printf 'lock.txt -merge\nblob.dat binary\nnamed.txt merge=binary\n' > .gitattributes
for f in lock.txt blob.dat named.txt plain.txt one-side.txt; do printf '1\n2\n3\n' > $f; done
git add -A && git commit -q -m base
git checkout -q -b side
for f in lock.txt blob.dat named.txt plain.txt one-side.txt; do printf '1\n2\n3 side\n' > $f; done
git commit -q -am side
git checkout -q main
for f in lock.txt blob.dat named.txt plain.txt; do printf '1 main\n2\n3\n' > $f; done
git commit -q -am main
git merge side; echo "merge: $?"
for f in lock.txt blob.dat named.txt plain.txt one-side.txt; do echo "--- $f"; cat $f; done
echo "--- status"; git status --porcelain
# Nothing is committed while a file is unsettled.
git commit -q -m early; echo "early: $?"
# Settled by taking theirs for one and ours for the others.
git show side:lock.txt > lock.txt && git add lock.txt blob.dat named.txt && git commit -q -m "Merge side"; echo "commit: $?"
cat lock.txt; git status --porcelain; git log --format=%s -n 1
# A file that holds no lines, changed on both sides, is left the same way.
printf 'a\000b\n' > raw.bin && git add raw.bin && git commit -q -m raw
git checkout -q -b other && printf 'a\000other\n' > raw.bin && git commit -q -am other
git checkout -q main && printf 'a\000main\n' > raw.bin && git commit -q -am mine
git merge other; echo "merge: $?"
git status --porcelain; od -c raw.bin | head -2
git merge --abort; echo "abort: $?"; git status --porcelain; git log --format=%s -n 1
