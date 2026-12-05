# `conflict-marker-size`: how long the markers of a merge that stopped are for a path, read as
# Git reads the attribute (what is no number above zero is the usual seven), and the length a
# merge driver is told (`%L`). Not here: a value with something after its digits (`3x`), which
# is 3 to Git 2.43 and seven to a newer Git. nv does as the newer.
top=$PWD
git init -q -b main repo && cd repo
cat > .gitattributes <<'EOF2'
ten.txt conflict-marker-size=10
one.txt conflict-marker-size=1
plus.txt conflict-marker-size=+12
zero.txt conflict-marker-size=0
below.txt conflict-marker-size=-4
word.txt conflict-marker-size=abc
set.txt conflict-marker-size
unset.txt -conflict-marker-size
*.drv merge=told
long.drv conflict-marker-size=20
sub/* conflict-marker-size=9
sub/nearer.txt conflict-marker-size=4
EOF2
git config merge.told.driver "echo %P is told %L >> $top/told.log; exit 1"
mkdir sub
files="ten.txt one.txt plus.txt zero.txt below.txt word.txt set.txt unset.txt plain.txt usual.drv long.drv sub/dir.txt sub/nearer.txt"
for f in $files; do printf 'first\nline\nlast\n' > $f; done
git add -A && git commit -q -m base
git checkout -q -b side
for f in $files; do printf 'first\ntheirs\nlast\n' > $f; done
git commit -q -am side
git checkout -q main
for f in $files; do printf 'first\nours\nlast\n' > $f; done
git commit -q -am main
git merge side; echo "merge: $?"
git status --short
for f in $files; do echo "--- $f"; cat $f; done
echo "--- what the driver was told"
sort $top/told.log
