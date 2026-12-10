# Tags Git made of a file and of a directory, lightweight and annotated, cloned and fetched: `fsck`
# finds a sound store sound, and `show` of an annotated tag of a file shows the tag and then the
# file. The thirty-second round found `fsck` say "a commit object is cut short" (exit 1), and
# `show` die of it (128). What nv does not show of them (a directory, a tag of one, a log or a
# diff from one) it refuses (`a_tag_of_a_directory_is_refused_where_a_commit_is_meant`).
"$REAL_GIT" init -q -b main src && cd src && echo a > a && mkdir d && echo b > d/b && "$REAL_GIT" add a d || exit 99
"$REAL_GIT" commit -q -m base && "$REAL_GIT" tag -a abt -m 'ann blob' HEAD:a && "$REAL_GIT" tag -a att -m 'ann tree' 'HEAD^{tree}' || exit 99
cd .. && "$REAL_GIT" clone -q --bare src origin && git clone -q origin w || exit 99
(cd src && "$REAL_GIT" tag bt HEAD:a && "$REAL_GIT" tag tt HEAD:d && "$REAL_GIT" push -q ../origin bt tt) || exit 99
cd w
git fetch -q; echo "fetch: $?"
git tag
git show abt
git show --stat abt
git show --format=%s abt
git show bt
git cat-file -p att
git cat-file -t tt
git rev-parse abt abt^{} att^{} bt tt
git fsck; echo "fsck: $?"
git fsck --full --strict; echo "fsck --strict: $?"
echo c > c && git add c && git commit -q -m c && git push -q; echo "push: $?"
git pull -q; echo "pull: $?"
git fsck --no-dangling; echo "fsck --no-dangling: $?"
