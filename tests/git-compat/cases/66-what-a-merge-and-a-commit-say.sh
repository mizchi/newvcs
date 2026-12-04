# What a merge says of the files it merges, whatever their names; what it says of a message it
# has no commit for; and the order in which a commit finds what is wrong (thirteenth round).
git init -q -b main . && printf 'a\n' > 'sp ace' && printf 'a\n' > 'été' && printf 'a\nb\nc\n' > plain && git add -A && git commit -q -m one
git checkout -q -b side && printf 's\n' > 'sp ace' && printf 's\n' > 'été' && printf 'a\nb\nside\n' > plain && git commit -q -am side
git checkout -q main && printf 'm\n' > 'sp ace' && printf 'm\n' > 'été' && printf 'main\nb\nc\n' > plain && git commit -q -am main
git merge side; echo "merge: $?"
git status --porcelain
git merge --abort; echo "abort: $?"
# A branch that is only ahead, merged with a message: no commit is made, and Git says so.
git checkout -q -b ahead && echo n > n && git add n && git commit -q -m ahead && git checkout -q main
git merge -m 'a message' ahead; echo "merge -m, forward: $?"
git log --format=%s -1
# Nothing to commit is found before an empty message is; with something staged, the message is.
git commit -m ''; echo "nothing and no message: $?"
echo more >> n && git add n
git commit -m ''; echo "no message: $?"; git status --porcelain
git commit -q -a -m ''; echo "no message, -a: $?"; git status --porcelain
# A name that is nothing, asked for its tree, is said again as any other is.
git rev-parse 'nosuch^{tree}'; echo "rev-parse: $?"
git rev-parse nosuch; echo "rev-parse: $?"
