# What Git says otherwise as its configuration has it, and nv said as without it (thirty-first
# round): an empty line of context with nothing before it (`diff.suppressBlankEmpty`), paths from
# the top under `status.relativePaths=false`, `blame` by the author's address, and "Initial
# commit" where a commit finds nothing to commit with its status's lines marked as comments. And
# what `clone` and `fetch` say on their way where they are not told to be quiet: where from, and
# each ref they took. A boundary left blank by `blame` is as wide as Git 2.56 makes it, which is
# not 2.43's width: case 122.
"$REAL_GIT" init -q -b main up && (cd up && printf 'a\n\nb\n' > f && "$REAL_GIT" add f && "$REAL_GIT" commit -q -m one)
git clone up repo 2>&1 | sed "s#$PWD#PWD#"
cd repo
printf 'a\n\nc\n' > f
cfg() { export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0="$1" GIT_CONFIG_VALUE_0="$2"; }
cfg diff.suppressBlankEmpty true
git diff | od -c | sed -n 1,12p
git log -p --format=%s | od -c | sed -n 1,6p
cfg diff.suppressBlankEmpty false
git diff | tail -4
mkdir d && echo x > d/x && echo n > d/n && git add d/x && git commit -q -a -m two && echo y >> d/x && echo y >> f
cd d
cfg status.relativePaths false
git status
git status --short
cfg status.relativePaths true
git status --short
cd ..
cfg blame.showEmail true
git blame HEAD -- f
unset GIT_CONFIG_COUNT
(cd ../up && echo more >> f && "$REAL_GIT" commit -q -a -m upstream && "$REAL_GIT" branch other && "$REAL_GIT" tag v1)
git fetch 2>&1 | sed "s#$PWD#PWD#; s#$(dirname "$PWD")#PWD#"
(cd ../up && "$REAL_GIT" commit -q --amend -m rewritten && "$REAL_GIT" branch long-name-of-a-branch && "$REAL_GIT" tag v2)
git fetch 2>&1 | sed "s#$(dirname "$PWD")#PWD#"
git fetch 2>&1; echo "nothing new: $?"
cd ..
"$REAL_GIT" init -q -b main empty
git clone empty copy 2>&1; echo "empty: $?"
git init -q -b main fresh && cd fresh && echo u > u
cfg status.displayCommentPrefix true
git commit -m x; echo "commit: $?"
git status
