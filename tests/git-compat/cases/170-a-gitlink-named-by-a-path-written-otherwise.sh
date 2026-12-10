# Another repository's commit named after `<rev>:` by a path Git does not take as written: one
# that begins with `/`, has an empty or `.` part, or ends in `/` (a directory, which a gitlink is
# not, nor a file). Git finds none of them; written from a directory with `./` or `../`, they are
# found. A review of the thirty-second round's pull request found `rev-parse HEAD:/sm` and
# `HEAD:d//sub` print the gitlink's id.
"$REAL_GIT" init -q -b main src && cd src && echo a > a && "$REAL_GIT" add a || exit 99
"$REAL_GIT" update-index --add --cacheinfo 160000,06daa3ed43e9b33a1343cc1e431775a3b31b57cc,sm || exit 99
"$REAL_GIT" update-index --add --cacheinfo 160000,2222222222222222222222222222222222222222,d/sub && "$REAL_GIT" commit -q -m base || exit 99
cd .. && git clone -q src w && cd w || exit 99
for spec in HEAD:sm HEAD:sm/ HEAD:d/sub HEAD:/sm HEAD:d//sub HEAD:d/./sub HEAD:./d/sub HEAD:/d/sub HEAD:d/sub// HEAD:a/ HEAD:d/; do
  out=$(git rev-parse "$spec" 2>err); code=$?; echo "rev-parse $spec: $code $out"; cat err
done
git cat-file -t HEAD:/sm; echo "cat-file -t: $?"
git cat-file -e HEAD:d//sub; echo "cat-file -e: $?"
git cat-file -e HEAD:sm/; echo "cat-file -e: $?"
git show HEAD:/sm; echo "show: $?"
git ls-tree HEAD:d//sub; echo "ls-tree: $?"
cd d
for spec in HEAD:./sub HEAD:../sm HEAD:.//sub HEAD:./sub/ HEAD:./nope/ HEAD:../a/; do
  out=$(git rev-parse "$spec" 2>err); code=$?; echo "rev-parse $spec from d: $code $out"; cat err
done
