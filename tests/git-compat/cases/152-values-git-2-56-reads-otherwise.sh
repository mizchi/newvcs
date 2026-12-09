# needs Git 2.56
# Values Git 2.56 reads otherwise than Git 2.43, which case 140 holds nv to where they agree.
# `core.bigFileThreshold` is read only where Git hashes or diffs a file's content, and a command
# that does neither goes on whatever it says. `merge.stat` is a word of a boolean, and anything
# else is the stat as it is by default (2.43 read `0k` as false and died of `bogus`).
# `status.showUntrackedFiles` with no value is true, and so `normal` (2.43 died of it). Found on
# the macOS CI's Git 2.56.1 after the thirtieth round. `diff.wsErrorHighlight` that is none of its
# words is said to be one, before the entry is died of (Git 2.43 said only the entry; thirty-first
# round). `core.maxTreeDepth` that is no number is not read by a `branch` that lists branches (2.43
# died of it in every command; its `status` still does, as case 155 holds).
git init -q -b main repo && cd repo
seq 1 10 > a && seq 1 10 > b && git add -A && git commit -q -m base && git branch feat
GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.bigFileThreshold GIT_CONFIG_VALUE_0=-1 git rev-parse HEAD
echo "bigFileThreshold: $?"
GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.maxTreeDepth GIT_CONFIG_VALUE_0=true git branch
echo "maxTreeDepth: $?"
seq 1 10 | sed s/^2$/main2/ > a && git commit -q -a -m main
git switch -q feat && seq 1 10 | sed s/^9$/feat9/ > b && echo new > c && git add c && git commit -q -a -m feat
git switch -q main
for value in 0k bogus 1 '' off ON; do
  GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=merge.stat GIT_CONFIG_VALUE_0=$value git merge --no-edit feat
  echo "merge.stat '$value': $?"
  git reset -q --hard HEAD~1
done
printf '[merge]\n\tstat\n' > ../cfg
GIT_CONFIG_GLOBAL=../cfg git merge --no-edit feat; echo "merge.stat with no value: $?"
echo x > d
printf '[status]\n\tshowUntrackedFiles\n' > ../cfg
GIT_CONFIG_GLOBAL=../cfg git status --short; echo "untracked files with no value: $?"
for value in true old,bogus; do
  GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=diff.wsErrorHighlight GIT_CONFIG_VALUE_0=$value git diff 2>&1
  echo "diff.wsErrorHighlight $value: $?"
done
GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=diff.wsErrorHighlight GIT_CONFIG_VALUE_0=old,new, git diff --stat; echo "old,new,: $?"
