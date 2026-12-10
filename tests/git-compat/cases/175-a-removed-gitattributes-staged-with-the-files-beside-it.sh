# A `.gitattributes` gone from the disk and staged for removal in the same pass as the files beside
# it is out of Git's index before Git reads them: `commit -a` and `add <dir>` store them as no
# rule says (fortieth round: nv stored them by the removed file, and the commit had another id).
# A file Git reads ahead of it in the index's order has its directory's rules read while the file
# is still there, and Git keeps them for the rest of that directory. The files are given times
# well before the index's, so that Git takes each edit from its times and reads it once, in order:
# a file it has to read to know whether it changed reads the rules before anything is staged.
git init -q -b main repo && cd repo
printf '*.txt text eol=crlf\n' > .gitattributes
mkdir sub && printf '*.txt text eol=crlf\n' > sub/.gitattributes
printf 'a\r\nb\r\n' > d.txt && printf 'a\r\nb\r\n' > sub/e.txt && printf 'a\r\nb\r\n' > sub/-early.txt
touch -t 200001010000 d.txt sub/e.txt sub/-early.txt
git add -A && git commit -q -m one
printf 'a\r\nc\r\n' > d.txt && touch -t 200101010000 d.txt && rm .gitattributes
git commit -a -q -m two
git rev-parse HEAD HEAD:d.txt
git status --porcelain
printf 'a\r\nd\r\n' > sub/e.txt && touch -t 200101010000 sub/e.txt && rm sub/.gitattributes
git add sub && git commit -q -m three
git rev-parse HEAD HEAD:sub/e.txt
git status --porcelain
git show HEAD~1:sub/.gitattributes > sub/.gitattributes && git add sub/.gitattributes && git commit -q -m back
printf 'a\r\ne\r\n' > sub/e.txt && printf 'a\r\nf\r\n' > sub/-early.txt && touch -t 200201010000 sub/e.txt sub/-early.txt
rm sub/.gitattributes
git add sub && git commit -q -m four
git rev-parse HEAD HEAD:sub/e.txt HEAD:sub/-early.txt
git status --porcelain
