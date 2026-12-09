# A path the configuration names is read as Git's `interpolate_path` reads it: `~` up to the
# first slash is the home, and what follows is put after it as written, so that `~//excl` is a
# file in the home (thirtieth round: nv read none, and committed what Git leaves out). What Git
# cannot use it dies of before it does anything: a home it cannot find (`~user`), an excludes
# file or an include that is a directory, an include with an empty path (the directory of the
# file that names it). nv went on.
top=$(pwd)
export HOME="$top/home" GIT_CONFIG_GLOBAL="$top/cfg"
mkdir -p home/dir && printf '*.o\n' > home/excl && printf '[user]\n\tname = Included\n' > home/user.cfg
cfg() { printf "$1" > "$top/cfg"; }
git init -q -b main repo && cd repo
echo o > x.o && echo c > y.c
cfg '[core]\n\texcludesFile = ~//excl\n'
git status --porcelain
git add -A && git commit -q -m first
git ls-tree -r --name-only HEAD
git rev-parse HEAD
echo d >> y.c
cfg '[core]\n\texcludesFile = ~/dir\n'
git status --porcelain; echo "status: $?"
git add -A; echo "add: $?"
git diff --stat; echo "diff: $?"
cfg '[core]\n\texcludesFile =\n'
git status --porcelain; echo "status: $?"
for key in core.excludesFile core.attributesFile core.hooksPath mailmap.file; do
  cfg "[${key%%.*}]\n\t${key#*.} = ~nosuchuser-nv/x\n"
  git log --oneline; echo "log with $key: $?"
done
cfg '[commit]\n\ttemplate = ~nosuchuser-nv/x\n'
git log --oneline; echo "log: $?"
git commit -q -a -m second; echo "commit: $?"
cfg '[include]\n\tpath =\n'
git status --porcelain; echo "status: $?"
cfg '[include]\n\tpath = home/dir\n'
git log --oneline; echo "log: $?"
cfg '[include]\n\tpath = ~nosuchuser-nv/x\n'
git log --oneline; echo "log: $?"
cfg '[include]\n\tpath = ~//user.cfg\n'
unset GIT_AUTHOR_NAME
git commit -q -a -m third; echo "commit: $?"
git log --format='%an %s'
