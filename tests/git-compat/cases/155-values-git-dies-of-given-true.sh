# Values Git cannot read as what each key is, given `true`: Git dies of each before it does
# anything, in the commands that read the key, and nv went on (thirty-first round). `index.threads`
# is a boolean or a number, and `true` is as many threads as the machine has. A merge of trees reads
# `merge.verbosity` and `merge.renameLimit` where a fast-forward does not. `blame` dies of a date
# format it does not know and of a list of commits to pass over it cannot open; an empty list
# passes over none. A directory whose name only folds to `.git` is a directory of files no tree
# may have, where the file system does not take it for `.git` (macOS does, and there is no such
# directory to compare). A template directory that is not one is said to be none. What Git 2.56
# says otherwise of `diff.wsErrorHighlight`, and that its `branch` reads no `core.maxTreeDepth`,
# are in case 152.
git init -q -b main repo && cd repo
printf 'a\nb\nc\n' > a && echo x > b && git add a b && git commit -q -m base
git branch side && git branch ff
echo b2 >> b && git commit -q -a -m main
git switch -q ff && echo c2 >> b && git commit -q -a -m ff && git switch -q side
printf 'a\nB\nc\n' > a && git commit -q -a -m side && git switch -q main
echo more >> a
cfg() { export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0="$1" GIT_CONFIG_VALUE_0="$2"; }
t() { # <key> <value> <command>...: what the command prints and how it ends
  cfg "$1" "$2"; shift 2
  git "$@" 2>&1; echo "$*: $?"
}
t index.threads true status --short
t index.threads false diff --stat
t index.threads 2 status --short
t core.maxTreeDepth true status
t core.maxTreeDepth 100 log --oneline
t index.version true status
t index.version true log --oneline
t index.version 4 status --short
for command in status diff log show commit; do
  t diff.ignoreSubmodules true $command
  t diff.colorMovedWS true $command
done
t diff.ignoreSubmodules true checkout -q side
t diff.ignoreSubmodules all diff --stat
t diff.colorMovedWS ignore-all-space,no diff --stat
t diff.colorMovedWS 'allow-indentation-change, ignore-all-space' diff --stat
t diff.colorMovedWS 'bogus,ignore-space-at-eol,other' log -1 --oneline
t checkout.thresholdForParallelism true restore a
unset GIT_CONFIG_COUNT && git restore a
t checkout.thresholdForParallelism true checkout -q side
t checkout.thresholdForParallelism true switch -q side
t checkout.thresholdForParallelism 3 status --short
echo more >> a
t log.diffMerges true log --oneline
t log.diffMerges true show --stat
t log.diffMerges first-parent log --oneline
t log.diffMerges on status --short
t grep.patternType true log --oneline
t grep.patternType true status --short
t grep.patternType fixed show --stat
t blame.date true blame HEAD -- b
t blame.date format blame HEAD -- b
t blame.date iso blame HEAD -- b
t blame.ignoreRevsFile true blame HEAD -- b
touch ../none
t blame.ignoreRevsFile ../none blame HEAD -- b
t blame.ignoreRevsFile '' blame HEAD -- b
git restore a
t merge.verbosity true merge -q ff
t merge.verbosity true merge -q --no-edit side
t merge.renameLimit true merge -q --no-edit side
t merge.verbosity 2 merge -q --no-edit side
unset GIT_CONFIG_COUNT
git log --oneline
folds=$(echo > fold-probe && test -e FOLD-PROBE && echo yes; rm fold-probe)
if [ -z "$folds" ]; then
  mkdir .GIT && echo f > .GIT/f
  git add .GIT 2>&1; echo "add .GIT: $?"
  git add .GIT/f 2>&1; echo "add .GIT/f: $?"
fi
git status --porcelain
cd ..
cfg init.templateDir no-such-templates
git init -q -b main other 2>&1; echo "init: $?"
cd other && git status --short; echo "status: $?"
