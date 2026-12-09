# A value Git reads as a boolean or a number is read as Git reads it (`0k` is nought, so false;
# `1k` is 1024, so true), and one it cannot read it dies of before it does anything, in every
# command that reads the key: the thirtieth round's twin tester found nv went on, and committed
# where Git refused. An advice Git does not know is passed over.
git init -q -b main repo && cd repo
echo hi > a && echo new > b && echo x > é && git add a
cfg() { export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0="$1" GIT_CONFIG_VALUE_0="$2"; }
t() { # <key> <value> [<command>...]: what the command prints and how it ends
  cfg "$1" "$2"; shift 2
  [ $# -gt 0 ] || set -- status --short
  git "$@"; echo "$*: $?"
}
t advice.statusHints 0k status
t status.short 1k status
t core.quotePath 0k
t core.quotePath 0x0
t core.quotePath 0x10
t advice.noSuchAdvice bogus
t core.autocrlf INPUT
t core.safecrlf Warn
t core.logAllRefUpdates Always
t color.ui Auto
t core.abbrev auto
t core.abbrev no
t diff.indentHeuristic 1g diff --cached
for value in bogus 08 '1 ' ' true' 3000000000 0kb; do
  t core.quotePath "$value"
done
t advice.statusHints bogus
t advice.detachedHead bogus log --oneline
t color.ui .true
t color.status bogus status
t color.diff bogus diff
t color.branch bogus branch
t color.advice bogus rev-parse --show-toplevel
t core.autocrlf bogus
t core.safecrlf bogus
t core.fileMode yess ls-tree HEAD
t core.abbrev 3 rev-parse --show-toplevel
t core.abbrev true rev-parse --show-toplevel
t core.bigFileThreshold -1 rev-parse --show-toplevel
t core.compression 1x rev-parse --show-toplevel
t diff.context '' diff --cached
t diff.context -1 diff --cached
t diff.interHunkContext x diff --cached
t diff.algorithm bogus diff --cached
t diff.renames bogus diff --cached
t status.renames bogus
t status.showUntrackedFiles bogus
t status.showUntrackedFiles All
t push.default bogus rev-parse --show-toplevel
t branch.autoSetupRebase bogus rev-parse --show-toplevel
t log.follow bogus log
t blame.showRoot bogus blame a
t merge.stat bogus merge main
t add.ignoreErrors bogus add b
t commit.status bogus commit -q -m first
t core.quotePath bogus commit -q -m first
unset GIT_CONFIG_COUNT
git log --oneline; echo "log: $?"
printf '[diff]\n\tcontext = x\n' > ../cfg
GIT_CONFIG_GLOBAL=../cfg git diff --cached; echo "context in a file: $?"
printf '[diff]\n\tcontext\n' > ../cfg
GIT_CONFIG_GLOBAL=../cfg git diff --cached; echo "context with no value: $?"
printf '[status]\n\tshowUntrackedFiles\n' > ../cfg
GIT_CONFIG_GLOBAL=../cfg git status --short; echo "untracked files with no value: $?"
GIT_CONFIG_NOSYSTEM=junk git status --short; echo "GIT_CONFIG_NOSYSTEM=junk: $?"
GIT_CONFIG_NOSYSTEM= git status --short; echo "GIT_CONFIG_NOSYSTEM empty: $?"
GIT_CONFIG_NOSYSTEM=0k git commit -q -m first; echo "GIT_CONFIG_NOSYSTEM=0k: $?"
git log --oneline
