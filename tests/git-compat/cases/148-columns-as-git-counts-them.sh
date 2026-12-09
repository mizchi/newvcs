# Git lines names up by the columns they take: a mark that combines with the letter before it takes
# none, a wide character two. The thirtieth round's twin tester found nv counted characters, so
# that a stat's bars stood out of line where `core.quotePath` is false; blame's authors were the
# same. Case 149 has a name too long for its column.
git init -q -b main repo && cd repo
printf 'x\n' > "$(printf 'e\314\201.txt')"
printf 'y\n' > link
mkdir 日本 && printf 'z\nz\n' > 日本/語.txt
git add -A && git commit -q -m first
q() {
  GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.quotePath GIT_CONFIG_VALUE_0=false git "$@"
}
q show --stat --format=
git show --stat --format=
q diff --stat HEAD~0 4b825dc642cb6eb9a060e54bf8d69288fbee4904
COLUMNS=30 q show --stat --format=
COLUMNS=26 q show --stat --format=
printf 'w\n' >> link
GIT_AUTHOR_NAME="$(printf 'Zoe\314\210 日本')" git commit -q -a -m second
GIT_AUTHOR_NAME='Ann' git commit -q --allow-empty -m third
printf 'v\n' >> link
GIT_AUTHOR_NAME='Bob Longername' git commit -q -a -m fourth
git blame link
git blame -L 1,2 link
# Quoted, a name is all ASCII, and Git 2.43 cuts it as 2.56 does.
mkdir -p 長い名前の/ディレクトリ && printf 'u\n' > 長い名前の/ディレクトリ/ファイル.txt
git add -A && git commit -q -m long
COLUMNS=30 git show --stat --format=
