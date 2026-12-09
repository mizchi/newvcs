# Git believes a file is as its index notes it by the file's times only where the file last
# changed before the second the index was written in; a file that changed in that second or later
# is racily clean, and read. A command that writes the index (`add` of another file, `commit`,
# `checkout -b`, `restore --staged`, `rm --cached`, `status`) settles such a file where it is as
# noted, and one that does not (`diff` of a file merely racy, `status` under GIT_OPTIONAL_LOCKS=0)
# leaves it to be read again. An attribute that changes how the file is stored then shows which:
# a settled file is as it was staged or committed, a racy one is read under the new rule. The
# thirty-first round's twin tester found nv's `diff` and `status` under GIT_OPTIONAL_LOCKS=0 note
# the file anew where Git did not, and nv's `commit`, `add` of another path, `checkout -b`,
# `restore --staged` and `rm --cached` leave it unsettled where Git settled it: other blobs, and
# other commit ids. Each file's time is set a second ahead, so that every write of the index made
# before the `sleep` is in that second or before it.
# `restore` and `rm` have `other` staged before `f`, so that they are the first to write the index
# after the `sleep`.
ahead() { perl -e '$t = time + 1; utime($t, $t, @ARGV) == @ARGV or exit 1' "$@"; }
for step in diff locks status add commit checkout restore rm; do
  git init -q -b main $step || exit 99
  (cd $step && git commit -q --allow-empty -m base && printf 'one\r\ntwo\r\n' > f && printf 'x\n' > other) || exit 99
  case $step in restore | rm) (cd $step && git add other) || exit 99 ;; esac
  (cd $step && ahead f && git add f) || exit 99
done
sleep 2
(cd diff && git diff --stat)
(cd locks && GIT_OPTIONAL_LOCKS=0 git status --porcelain)
(cd status && git status --porcelain)
(cd add && git add other)
(cd commit && git commit -q -m f)
(cd checkout && git checkout -q -b side)
(cd restore && git restore --staged other)
(cd rm && git rm -q --cached other)
for step in diff locks status add commit checkout restore rm; do
  echo "-- $step"
  printf 'f text\n' > $step/.gitattributes || exit 99
  (cd $step && git status --porcelain && git commit -q -a -m done && git ls-tree HEAD f)
done
# A file still racy at the write is not settled by it, and is read under the new rule.
git init -q -b main racy && cd racy || exit 99
printf 'one\r\ntwo\r\n' > f && perl -e '$t = time + 100; utime($t, $t, @ARGV) == @ARGV or exit 1' f || exit 99
git add f && git status --porcelain && git commit -q -m one || exit 99
printf 'f text\n' > .gitattributes || exit 99
git status --porcelain
GIT_OPTIONAL_LOCKS=bogus git status --porcelain
echo "bogus optional locks: $?"
