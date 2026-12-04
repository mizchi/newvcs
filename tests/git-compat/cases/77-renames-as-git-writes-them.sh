# How a rename is written: what the two paths share is said once, around what differs, with
# nothing in the braces where one side has no more; a name Git quotes is written whole, quoted;
# a change of mode is said before the similarity; a binary file whose bytes are as they were has
# no byte counts.
git init -q -b main repo && cd repo
mkdir -p d1/s a/b/c x/y && seq 1 30 > d1/s/b && seq 1 30 > m.sh && printf 'bin\0ary\n' > bin
printf 'mov\0ed\n' > bin2 && seq 40 80 > 'é t' && seq 100 130 > f && seq 200 230 > a/b/c/d
seq 300 330 > x/y/z && seq 400 430 > top && seq 500 530 > 'q"uote'
git add . && git commit -q -m one
git mv d1/s/b d1/b && git mv m.sh n.sh && chmod +x n.sh && chmod +x bin && git mv f été
git mv a/b/c/d a/c/d 2>/dev/null || { mkdir -p a/c && git mv a/b/c/d a/c/d; }
mkdir -p x/w/y && git mv x/y/z x/w/y/z && mkdir sub && git mv top sub/top && git mv bin2 sub/bin2
git mv 'q"uote' sub/plain && seq 1 3 > 'tab	name' && git add -A
echo "--- diff --cached"
git diff --cached
echo "--- stat"
git diff --cached --stat
echo "--- name-status"
git diff --cached --name-status
echo "--- commit"
git commit -m two | sed 's/^\[main [0-9a-f]*\]/[main ID]/'
echo "--- show --stat"
git show --stat --format=%s
echo "--- what is left after a reset"
seq 1 5 >> 'é t' && git diff --stat
echo more >> été
git reset --soft -q HEAD^; git reset; echo "reset: $?"
git status --porcelain
