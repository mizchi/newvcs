# A tracked link that became a file with text in it, and a file that became a link: `git rm`
# refuses both, as local modifications, and removes neither (fifteenth round: nv removed them, and
# the text, recorded nowhere, was lost).
git init -q -b main repo && cd repo
ln -s target notes && echo f > f && git add -A && git commit -q -m base
rm notes && printf 'an hour of work\n' > notes
rm f && ln -s elsewhere f
git status --porcelain
git rm -q notes; echo "rm notes: $?"
git rm -q f; echo "rm f: $?"
git rm -q -r .; echo "rm -r: $?"
ls -l notes f | cut -c1
cat notes
git rm -q -f notes; echo "rm -f: $?"
ls notes 2>&1 | wc -l
