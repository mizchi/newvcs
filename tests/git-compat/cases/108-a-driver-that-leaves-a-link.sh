# A merge driver that replaces %A with a link: the result is what the link leads to, as with Git,
# whose %A is a file in the repository's top directory, so a link of a relative name is read from
# there. nv's %A is under `.nv`, and a link to `../result` was read from there: "left no result".
git init -q -b main repo && cd repo
git config merge.out.driver 'printf "merged by the driver\n" > ../result && rm %A && ln -s ../result %A'
git config merge.tree.driver 'rm %A && ln -s kept.txt %A'
printf 'a.txt merge=out\nb.txt merge=tree\n' > .gitattributes
printf 'one\n' > a.txt; printf 'one\n' > b.txt; printf 'kept by the tree\n' > kept.txt
git add -A && git commit -q -m one
git checkout -q -b side && printf 'side\n' > a.txt && printf 'side\n' > b.txt && git commit -q -am side
git checkout -q main && printf 'main\n' > a.txt && printf 'main\n' > b.txt && git commit -q -am main
git merge side; echo "merge: $?"
for f in a.txt b.txt; do ls -l $f | cut -c1; cat $f; git show HEAD:$f; done
git status --porcelain; git log --format=%s -n 1
