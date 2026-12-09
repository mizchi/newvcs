# A message given to `-m` is the message, whatever its last letter: the thirtieth round's
# twin tester found one of three characters or more ending in "m" ("Fix the form") taken for
# `-am`, so that the argument after it went into the message as well (another commit id), and an
# "a" or "q" in it made the commit `-a` or quiet.
git init -q -b main repo && cd repo
echo one > f && git add f && git commit -q -m base
git commit -q --allow-empty -m "Fix the form" -m body
git log -1 --format=%B
echo two >> f
git commit -q -m "Rename the param" -a
git log -1 --format=%B
git status --short
git commit --allow-empty -m "the system" -m "a program"
git log -1 --format=%B
echo three >> f
git commit -m "aqm" -m q
git status --short
git log -1 --format=%B
git commit -am "Track the form" -q
git log -1 --format=%B
git commit --allow-empty -m -am
git log -1 --format=%B
git log --format=%H
