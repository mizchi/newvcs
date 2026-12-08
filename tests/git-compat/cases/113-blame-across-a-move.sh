# `blame` follows a file across a commit that moved it, as Git does by default for a whole
# file: moved as it was, moved with an edit, moved into a directory, moved on one side of a
# merge and edited on the other, and moved with too little kept to be the same file. Where a
# line came from another name, Git shows each line's name in a column of its own.
git init -q -b main repo && cd repo
t=1700000100
tick() { t=$((t + 60)); export GIT_COMMITTER_DATE="$t -0500" GIT_AUTHOR_DATE="$t +0900"; }
# Where no line shown is a root commit's, Git from 2.56 (and nv) keeps no column for its mark
# (`^`), and Git before it does: those outputs are read with seven digits, which all print
# (docs/git.md; case 122 holds nv to 2.56's). Where one is shown, all keep the column.
unmarked() { sed -E 's/^([0-9a-f]{7})[0-9a-f]? /\1 /'; }
printf 'a\nb\nc\nd\ne\nf\n' > old.txt && printf 'x\ny\n' > keep.txt && printf '1\n2\n3\n4\n' > other.txt
tick; git add -A && git commit -q -m base
export GIT_AUTHOR_NAME="Bo"
printf 'a\nB\nc\nd\ne\nf\n' > old.txt
tick; git commit -qam 'Bo edits'
git mv old.txt new-name.txt
tick; git commit -qm 'move as it was'
export GIT_AUTHOR_NAME="Cy"
printf 'a\nB\nc\nd\ne\nf\ng\n' > new-name.txt
tick; git commit -qam 'Cy adds'
echo '== blame new-name.txt'; git blame new-name.txt
echo '== blame HEAD~1 new-name.txt'; git blame HEAD~1 new-name.txt
echo '== blame HEAD~2 -- old.txt'; git blame HEAD~2 -- old.txt
# Moved into a directory, and edited in the same commit.
mkdir d && git mv new-name.txt d/n.txt && printf 'zero\na\nB\nc\nd\ne\nf\ng\n' > d/n.txt
tick; git commit -qam 'move with an edit'
echo '== blame d/n.txt'; git blame d/n.txt
cd d && echo '== from the directory'; git blame n.txt; cd ..
# With `-L`, the names column is there only where a line shown came from another name, and is
# as wide as the names of the lines shown.
echo '== -L 2,3 d/n.txt'; git blame -L 2,3 d/n.txt
echo '== -L 7,8 d/n.txt'; git blame -L 7,8 d/n.txt
echo '== -L 1,1 d/n.txt'; git blame -L 1,1 d/n.txt | unmarked
# A merge that moves the file itself (stopped by a clash elsewhere, and finished by hand): the
# first parent has the file under its old name with the very lines of the merge, the second
# under the new name with other lines. The whole file is the first parent's.
printf 'c\n' > clash.txt && git add clash.txt
tick; git commit -qm 'clash.txt'
git switch -q -c side
printf 'x\ny\nw\n' > kept.txt && printf 'side\n' > clash.txt && git add -A
tick; git commit -qm 'side: kept.txt'
git switch -q main
export GIT_AUTHOR_NAME="Di"
printf 'x\ny\nz\n' > keep.txt && printf 'main\n' > clash.txt
tick; git commit -qam 'main: z'
tick; git merge -q side > /dev/null; echo "merge: $?"
printf 'merged\n' > clash.txt && printf 'x\ny\nz\n' > kept.txt && git rm -q keep.txt && git add -A
git commit -qm 'Merge side, moving keep.txt'
echo '== blame kept.txt'; git blame kept.txt
# Too little kept: not the same file, so its lines are the commit's.
git rm -q other.txt && printf '1\nchanged\nall\nof\nit\n' > fresh.txt && git add fresh.txt
tick; git commit -qm 'not a move'
echo '== blame fresh.txt'; git blame fresh.txt | unmarked
# A copy is not a move: the file it was copied from is still there.
cp kept.txt copy.txt && git add copy.txt
tick; git commit -qm 'a copy'
echo '== blame copy.txt'; git blame copy.txt | unmarked
