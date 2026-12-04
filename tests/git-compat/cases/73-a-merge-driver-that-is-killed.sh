# A merge driver killed by a signal: the merge fails with exit 2 and nothing of it is left, as
# with Git ("failed to execute internal merge"); nv exited 128 (thirteenth round).
git init -q -b main repo && cd repo
git config merge.die.driver 'kill -9 $$'
printf '*.txt merge=die\n' > .gitattributes
printf 'one\n' > a.txt && echo x > other && git add -A && git commit -q -m one
git checkout -q -b side && printf 'side\n' > a.txt && echo y > new && git add -A && git commit -q -m side
git checkout -q main && printf 'main\n' > a.txt && git commit -q -am main
git merge side 2>/dev/null; echo "merge: $?"
git status --porcelain; cat a.txt; ls
git log --format=%s
# The same of a driver that exits as a shell does when what it ran was killed.
git config merge.die.driver 'exit 137'
git merge side 2>/dev/null; echo "merge: $?"
git status --porcelain; cat a.txt
