# A `.gitattributes` gone from the disk and still in the index is read from the index, as Git
# reads it for what goes in (sixteenth round: nv read none, stored the file with its CRLF, and the
# commit had another id).
git init -q -b main repo && cd repo
mkdir sub
echo "*.txt text" > .gitattributes && echo "*.md text" > sub/.gitattributes
git add -A && git commit -q -m attrs
rm .gitattributes sub/.gitattributes
printf 'one\r\ntwo\r\n' > a.txt && printf 'x\r\n' > sub/b.md && printf 'y\r\n' > sub/c.txt
git add a.txt sub/b.md sub/c.txt 2> /dev/null
git status --porcelain
git commit -q -m crlf
for r in HEAD HEAD:a.txt HEAD:sub/b.md HEAD:sub/c.txt; do git rev-parse $r; done
printf 'one\r\nthree\r\n' > a.txt
git diff --stat 2> /dev/null
git status --porcelain
# Removed from the index too, it says nothing more.
git rm -q --cached .gitattributes
printf 'z\r\n' > d.txt && git add d.txt 2> /dev/null && git commit -q -m d
git rev-parse HEAD:d.txt
