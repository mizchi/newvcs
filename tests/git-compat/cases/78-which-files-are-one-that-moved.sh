# Which removed file and which added one Git takes for one file that moved: the same bytes
# first (a link too, and a file with nothing in it), then two files of one name where the name
# is on one file each side and three quarters is kept, then the most alike, of the four most
# alike each added file has.
lines() { i=$1; while [ "$i" -le "$2" ]; do echo "line $i of $3"; i=$((i + 1)); done; }
git init -q -b main one && cd one
mkdir a b && lines 1 20 util > a/util.txt && lines 1 20 other > b/other.txt
git add . && git commit -q -m one
mkdir c d
# `d/thing.txt` is all of `a/util.txt` but a line; `c/util.txt` four fifths of it.
{ lines 1 19 util; echo changed; } > d/thing.txt
{ lines 1 16 util; lines 1 4 new; } > c/util.txt
git rm -q -r a b && git add -A
echo "--- the same name before the most alike"
git status --porcelain
git diff --cached --name-status
git commit -q -m two && git show --name-status --format=%s
cd ..

git init -q -b main two && cd two
mkdir a b && lines 1 10 same > a/x && lines 1 10 same > b/y && ln -s target l && : > empty
git add . && git commit -q -m one
git rm -q -r . && mkdir c && lines 1 10 same > c/y && lines 1 10 same > c/z && ln -s target m && : > nothing
git add -A
echo "--- the same bytes: by name, then in order; a link; an empty file"
git status --porcelain
git diff --cached --name-status
cd ..

git init -q -b main three && cd three
mkdir a b && lines 1 20 util > a/util.txt && lines 1 20 util > b/util.txt && lines 1 30 solo > solo
git add . && git commit -q -m one
git rm -q -r . && mkdir c
# A name two files had is no name to go by; nor is three fifths enough for a name.
{ lines 1 18 util; echo changed; echo too; } > c/util.txt
{ lines 1 18 solo; lines 1 12 new; } > c/solo
git add -A
echo "--- a name on two files, and a name with too little kept"
git status --porcelain
git diff --cached --name-status
cd ..

git init -q -b main four && cd four
# Six files of one family: s1 to s4 are the base but for two lines each, s5 and s6 but for fifteen.
base() { lines 1 40 base | sed "$1"; }
base '1,2s/^/one /' > s1 && base '3,4s/^/two /' > s2 && base '5,6s/^/three /' > s3 && base '7,8s/^/four /' > s4
base '10,24s/^/five /' > s5 && base '26,40s/^/six /' > s6
git add . && git commit -q -m one
# Each of t1 to t4 is nearer to its own than `x`, the base itself, is to any; the four `x` is
# most like are taken then, and Git keeps no fifth for it, though s5 and s6 are free and like it.
for n in 1 2 3 4; do sed '40s/^/t /' "s$n" > "t$n"; done
base '' > x
git rm -q s1 s2 s3 s4 s5 s6 && git add -A
echo "--- the four most alike are all an added file has"
git status --porcelain
git diff --cached --name-status
