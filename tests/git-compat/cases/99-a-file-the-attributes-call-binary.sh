# A file `.gitattributes` calls `binary`, or `-diff`, is shown as Git shows binary files, whatever
# it holds: "Binary files ... differ" in a patch, its bytes in a stat (sixteenth round: nv showed
# its lines). The attributes are the working tree's, for history too.
git init -q -b main repo && cd repo
printf 'one\ntwo\n' > x.bin && printf 'a\n' > y.dat && printf 'p\n' > z.txt
git add -A && git commit -q -m one
printf '*.bin binary\n*.dat -diff\n' > .gitattributes
printf 'three\n' > x.bin && printf 'b\nc\n' > y.dat && printf 'q\n' > z.txt
git diff
git diff --stat
git add -A && git diff --cached --stat && git diff --cached --name-status
git commit -q -m two
git show --format=%s HEAD
git show --stat --format=%s HEAD
git diff --stat HEAD~1 HEAD
git mv x.bin moved.bin && git commit -q -m moved && git show --stat --format=%s HEAD
