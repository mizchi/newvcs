# A merge that stops with `.gitattributes` itself left with both sides in it writes the files it
# brings by that file as written, markers and all: Git writes it first and reads it (fortieth
# round: nv wrote a file the other side added by the rules on disk before the merge).
git init -q -b main repo && cd repo
printf '*.u merge=union\n' > .gitattributes
git add -A && git commit -q -m base
git checkout -q -b side
printf '*.txt text eol=crlf\n' > .gitattributes && printf 'x\ny\n' > new.txt
git add -A && git commit -q -m side
git checkout -q main
printf '*.md -text\n' > .gitattributes && git commit -q -a -m main
git merge side
echo "exit $?"
git status --porcelain
od -c new.txt
git merge --abort
git status --porcelain
ls
