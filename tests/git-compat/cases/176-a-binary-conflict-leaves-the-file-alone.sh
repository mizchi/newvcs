# A file the merge cannot merge line by line (binary, `-merge`) keeps ours, and Git does not write
# it: what is on disk stays as it was, however the rules would write ours now, and a file removed
# here and not staged stays removed (fortieth round: nv wrote ours back, with CRLF, or over the
# removal).
git init -q -b main repo && cd repo
printf 'bin\000\n' > d.txt && printf 'a\nb\nc\n' > f
git add -A && git commit -q -m base
git checkout -q -b side
printf 'side\000\n' > d.txt && printf 'a\nB side\nc\n' > f && git commit -q -a -m side
git checkout -q main
printf 'main\nmore\n' > d.txt && printf 'bin\000main\n' > f && git commit -q -a -m main
printf '*.txt text eol=crlf\n' > .gitattributes
rm f
git merge side
echo "exit $?"
od -c d.txt
ls
git status --porcelain
git add d.txt && git rm -q f && git commit -q -m merged
git status --porcelain
git show --stat --format=%s HEAD
od -c d.txt
