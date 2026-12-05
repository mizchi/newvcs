# The system's configuration file is read under the user's: `GIT_CONFIG_SYSTEM` names it, and
# `GIT_CONFIG_NOSYSTEM` says it is not read at all. A merge driver, an alias and who a commit is
# by may be set there, and the user's file and the repository's say over it.
top=$PWD
mkdir -p home
export HOME="$top/home" GIT_CONFIG_GLOBAL="$top/global" GIT_CONFIG_SYSTEM="$top/system"
cat > keep.sh <<'SH'
echo "$3 merged $4" >> "$(dirname "$0")/drivers.log"
cat "$1" "$2" | awk '!seen[$0]++' > "$1.new" && mv "$1.new" "$1"
SH
cat > system <<CFG
[user]
	name = The System
	email = system@example.com
[merge "sys"]
	driver = sh $top/keep.sh %A %B from-the-system %P
[merge "both"]
	driver = sh $top/keep.sh %A %B both-from-the-system %P
[alias]
	subjects = log --format=%s
[include]
	path = system.inc
CFG
printf '[merge "inc"]\n\tdriver = sh %s/keep.sh %%A %%B included-by-the-system %%P\n' "$top" > system.inc
cat > global <<CFG
[user]
	email = user@example.com
[merge "both"]
	driver = sh $top/keep.sh %A %B both-from-the-user %P
CFG
git init -q -b main repo && cd repo
echo "--- read back"
git config user.name; git config user.email
git config merge.sys.driver | sed "s|$top|TOP|"
git config merge.both.driver | sed "s|$top|TOP|"
git config merge.inc.driver | sed "s|$top|TOP|"
printf 'sys.lst merge=sys\nboth.lst merge=both\ninc.lst merge=inc\n' > .gitattributes
files="sys.lst both.lst inc.lst"
for f in $files; do printf 'a\nb\n' > $f; done
git add -A
env -u GIT_AUTHOR_NAME -u GIT_AUTHOR_EMAIL -u GIT_COMMITTER_NAME -u GIT_COMMITTER_EMAIL git commit -q -m base
git log --format='%an <%ae>'
git checkout -q -b side
for f in $files; do printf 'a\nb\nside\n' > $f; done
git commit -q -am side
git checkout -q main
for f in $files; do printf 'a\nmain\nb\n' > $f; done
git commit -q -am main
git merge -q side; echo "merge: $?"
echo "--- drivers"; sort ../drivers.log
echo "--- files"; for f in $files; do echo "$f: $(tr '\n' ' ' < $f)"; done
git subjects -n 2
echo "--- not read"
export GIT_CONFIG_NOSYSTEM=1
git config user.name; echo "name: $?"
git config merge.sys.driver; echo "driver: $?"
git subjects -n 1 >/dev/null 2>&1 && echo "alias read" || echo "no alias"
git checkout -q -b more && printf 'a\nmain\nb\nside\nmore\n' > sys.lst && git commit -q -am more
git checkout -q main && printf 'first\na\nmain\nb\nside\n' > sys.lst && git commit -q -am first
git merge -q more; echo "merge: $?"
wc -l < ../drivers.log; tr '\n' ' ' < sys.lst; echo
