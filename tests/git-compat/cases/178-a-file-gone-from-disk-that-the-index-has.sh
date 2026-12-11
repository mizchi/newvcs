# A file removed from disk and not from the index, that a move takes out of the index, takes the
# directories it leaves empty with it: Git removes the entry, and its directories with it, though
# the file is gone already (fortieth round: nv left them). One whose removal was staged is not
# Git's to remove, and its directories stay (case 174).
git init -q -b main repo && cd repo
git commit -q --allow-empty -m one
mkdir -p d/e && echo x > d/e/i.u && git add -A && git commit -q -m two
rm d/e/i.u
git checkout -q -b b3 HEAD~1
ls -d d d/e 2>&1
git checkout -q main
rm d/e/i.u
git switch -q -c b4 HEAD~1
ls -d d d/e 2>&1
git checkout -q main
rm d/e/i.u
git reset -q --hard HEAD~1
ls -d d d/e 2>&1
