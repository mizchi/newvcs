# `diff.context` and `diff.interHunkContext` set how many lines a hunk shows around a change and
# how far apart two changes may be and still be one hunk. The thirtieth round's twin tester found
# nv showed three lines whatever they said.
git init -q -b main repo && cd repo
seq 1 40 > a && printf 'top\n  one\n  two\n  three\n  four\n' > f && git add -A && git commit -q -m base
seq 1 40 | sed -e s/^5$/five/ -e s/^12$/twelve/ -e s/^20$/twenty/ -e s/^40$/forty/ > a
printf 'top\n  one\n  TWO\n  three\n  four\n  five\n' > f
c() { # <key> <value> [<key> <value>] <command...>
  if [ "$3" = diff.interHunkContext ]; then
    k=$1 v=$2 k2=$3 v2=$4
    shift 4
    GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=$k GIT_CONFIG_VALUE_0=$v GIT_CONFIG_KEY_1=$k2 GIT_CONFIG_VALUE_1=$v2 git "$@"
  else
    k=$1 v=$2
    shift 2
    GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=$k GIT_CONFIG_VALUE_0=$v git "$@"
  fi
  echo "exit $?"
}
c diff.context 0 diff
c diff.context 1 diff
c diff.context 5 diff
c diff.context 2k diff
c diff.context 3 diff.interHunkContext 1 diff
c diff.context 3 diff.interHunkContext 4 diff
c diff.context 0 diff.interHunkContext 6 diff
c diff.interHunkContext 0 diff --stat
git commit -q -a -m second
c diff.context 1 show
c diff.context 0 log -p -1
c diff.context 2 diff HEAD~1 HEAD
c diff.context -1 diff HEAD~1 HEAD
