# What Git's index notes of a file's times is what a command that writes the index found, and only
# what it found to be as staged. A pull request review of the thirty-first round found two ways nv
# noted more. A file whose time alone changed (`chmod` to the mode it has), read and found as
# committed by a `status` under GIT_OPTIONAL_LOCKS=0, which writes nothing: nv noted its new time,
# and a rule of line endings that came after made it modified to Git and not to nv. And a file
# staged in the second Git's index was written in, which a commit after a rule changed reads and
# does not find as staged: Git notes it as changed (`ce_smudge_racily_clean_entry`), and nv noted
# it as believed by its times. The commit records the bytes that were staged.
old() { perl -e '$t = time - 10; utime($t, $t, @ARGV) == @ARGV or exit 1' "$@"; }
for step in locks racy; do
  git init -q -b main $step || exit 99
  (cd $step && git commit -q --allow-empty -m base) || exit 99
done
(cd locks && printf 'one\r\ntwo\r\n' > f && old f && git add f && git commit -q -m f) || exit 99
# Written early in a second and staged a moment later, in the same second.
perl -MTime::HiRes=time,sleep -e 'sleep(1.02 - (time - int(time)))' || exit 99
(cd racy && printf 'one\r\ntwo\r\n' > f && perl -MTime::HiRes=sleep -e 'sleep 0.1' && git add f) || exit 99
sleep 2
echo "-- locks"
(cd locks && chmod 644 f && GIT_OPTIONAL_LOCKS=0 git status --porcelain)
(cd locks && printf 'f text\n' > .gitattributes && git status --porcelain)
echo "-- racy"
(cd racy && printf 'f text\n' > .gitattributes && git commit -q -m f && git ls-tree HEAD f && git status --porcelain)
# Noted as changed, it is read at each look, and is clean where it reads as staged again.
(cd racy && mv .gitattributes ../racy-attributes && GIT_OPTIONAL_LOCKS=0 git status --porcelain && mv ../racy-attributes .gitattributes)
echo "-- racy once more"
(cd racy && git status --porcelain)
for step in locks racy; do
  echo "-- $step at the end"
  (cd $step && git commit -q -a -m done && git ls-tree HEAD f && git status --porcelain)
done
