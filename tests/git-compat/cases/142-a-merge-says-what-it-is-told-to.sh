# `merge.stat` false (or its older name `merge.diffstat`) has a merge say nothing of what it
# brought: the thirtieth round's twin tester found nv printed it all the same. The last of the two
# set is the one read. `merge.autoStash` with nothing to set aside changes nothing. What Git 2.56
# makes of a value that is no boolean's word is in case 152.
git init -q -b main repo && cd repo
seq 1 10 > a && seq 1 10 > b && git add -A && git commit -q -m base && git branch feat
seq 1 10 | sed s/^2$/main2/ > a && git commit -q -a -m main
git switch -q feat && seq 1 10 | sed s/^9$/feat9/ > b && echo new > c && git add c && git commit -q -a -m feat
git switch -q main
m() { # <key> <value> [<key> <value>]: a merge of feat under them, and the branch put back
  if [ $# -gt 2 ]; then
    GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=$1 GIT_CONFIG_VALUE_0=$2 GIT_CONFIG_KEY_1=$3 GIT_CONFIG_VALUE_1=$4 git merge --no-edit feat
  else
    GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=$1 GIT_CONFIG_VALUE_0=$2 git merge --no-edit feat
  fi
  echo "$*: $?"
  git reset -q --hard HEAD~1
}
m merge.stat false
m merge.diffstat no
m merge.diffstat false merge.stat true
m merge.stat false merge.diffstat yes
m merge.autoStash true
git switch -q -c ahead main~1
m merge.stat off
git log --format=%s
