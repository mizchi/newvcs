# `pull --no-rebase` where both sides changed the same line: the markers name the commit that
# was fetched by its id, as Git's do (thirteenth round: nv wrote `origin/main`).
"$REAL_GIT" init -q -b main origin && cd origin
printf 'one\ntwo\n' > a.txt && "$REAL_GIT" add a.txt && "$REAL_GIT" commit -q -m one && cd ..
git clone -q origin work && cd work
printf 'one\nours\n' > a.txt && git commit -q -am ours
cd ../origin && printf 'one\ntheirs\n' > a.txt && "$REAL_GIT" commit -q -am theirs && cd ../work
git pull -q --no-rebase 2>/dev/null; echo "pull: $?"
cat a.txt
git status --porcelain
# Settled, the merge is the one a pull makes.
printf 'one\nboth\n' > a.txt && git add a.txt && git commit -q --no-edit; echo "commit: $?"
git log --format='%s|%P' | sed -e 's/[0-9a-f]\{40\}/ID/g' -e 's| of .*/origin| of ORIGIN|'
