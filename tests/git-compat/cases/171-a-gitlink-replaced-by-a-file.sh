# Another repository's commit whose directory became a file or a link: a change of type, as Git
# has it, staged by `commit -a` and `add` as the file; and the file made way for the directory by
# `reset --hard`. A review of the thirty-second round's pull request found a gitlink staged by
# `reset --soft` taken as unchanged, whatever stood at its name, and `commit -a` record the
# gitlink again; one the last commit has was the same, and `reset --hard` stopped half-way at
# "File exists".
"$REAL_GIT" init -q -b main src && cd src && echo a > a && "$REAL_GIT" add a || exit 99
"$REAL_GIT" update-index --add --cacheinfo 160000,06daa3ed43e9b33a1343cc1e431775a3b31b57cc,sm && "$REAL_GIT" commit -q -m one || exit 99
"$REAL_GIT" update-index --cacheinfo 160000,1111111111111111111111111111111111111111,sm && "$REAL_GIT" commit -q -m two || exit 99
cd .. && git clone -q src w && cd w || exit 99
git reset -q --soft HEAD~1
git status --short
rmdir sm && echo file > sm
git status --short
git diff --stat
git commit -q -a -m 'a file'; echo "commit: $?"
git ls-tree -r HEAD
git status --short
git reset -q --hard HEAD~1 && git ls-tree HEAD sm
rmdir sm && ln -s a sm
# Whether a link at a gitlink's name is a change before it is added: Git 2.43 says ` T`, as nv
# does, and macOS CI's Git 2.56 says nothing until it is added.
git add sm && git status --short
git commit -q -m 'a link'; echo "commit: $?"
git ls-tree -r HEAD
