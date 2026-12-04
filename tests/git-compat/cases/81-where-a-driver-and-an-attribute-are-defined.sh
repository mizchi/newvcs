# Where Git looks for a merge driver and for the attribute that names one, beyond the
# repository's own configuration and the `.gitattributes` of its tree: a file the user's
# configuration includes (`include.path`, read where it is named, so that what follows it in the
# file that names it is said later), the environment (`GIT_CONFIG_COUNT`, said last of all), and
# the user's attributes file (`git/attributes` under `$XDG_CONFIG_HOME`, or the file
# `core.attributesFile` names), which every `.gitattributes` of the tree is above.
top=$PWD
mkdir -p cfg/git cfg/more home
export HOME="$top/home" XDG_CONFIG_HOME="$top/cfg" GIT_CONFIG_GLOBAL="$top/cfg/global"
cat > keep.sh <<'SH'
# Ours, then what theirs has that ours has not; and which driver was asked.
echo "$3 merged $4" >> "$(dirname "$0")/drivers.log"
cat "$1" "$2" | awk '!seen[$0]++' > "$1.new" && mv "$1.new" "$1"
SH
cat > cfg/global <<EOF
[merge "early"]
	driver = sh $top/keep.sh %A %B early-from-the-file %P
[include]
	path = more/drivers.inc
	path = $top/cfg/nowhere.inc
	path = ~/home.inc
[merge "late"]
	driver = sh $top/keep.sh %A %B late-from-the-file %P
EOF
cat > cfg/more/drivers.inc <<EOF
[merge "early"]
	driver = sh $top/keep.sh %A %B early-from-the-include %P
[merge "late"]
	driver = sh $top/keep.sh %A %B late-from-the-include %P
[merge "included"]
	driver = sh $top/keep.sh %A %B included %P
[include]
	path = deeper.inc
EOF
cat > cfg/more/deeper.inc <<EOF
[merge "deeper"]
	driver = sh $top/keep.sh %A %B deeper %P
EOF
cat > home/home.inc <<EOF
[merge "home"]
	driver = sh $top/keep.sh %A %B home %P
[alias]
	subjects = log --format=%s
EOF
printf '*.lst merge=included\n[attr]homely merge=home\n' > cfg/git/attributes
printf '*.lst merge=home\n' > home/attributes
git init -q -b main repo && cd repo
git config merge.env.driver "sh $top/keep.sh %A %B env-from-the-repository %P"
git config merge.own.driver "sh $top/keep.sh %A %B own %P"
export GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=merge.env.driver GIT_CONFIG_VALUE_0="sh $top/keep.sh %A %B env-said-first %P"
export GIT_CONFIG_KEY_1=merge.env.driver GIT_CONFIG_VALUE_1="sh $top/keep.sh %A %B env-from-the-environment %P"
echo "--- read back"
git config alias.subjects; echo "alias: $?"
git config merge.env.driver | sed "s|$top|TOP|"
git config merge.own.driver | sed "s|$top|TOP|"
git config merge.late.driver | sed "s|$top|TOP|"
git config merge.nobody.driver; echo "nobody: $?"
cat > .gitattributes <<'EOF'
early.lst merge=early
late.lst merge=late
deeper.lst merge=deeper
env.lst merge=env
own.lst merge=own
home.txt homely
plain.lst !merge
EOF
files="a.lst early.lst late.lst deeper.lst env.lst own.lst home.txt plain.lst other.txt"
for f in $files; do printf 'a\nb\n' > $f; done
git add -A && git commit -q -m base
git checkout -q -b side
for f in $files; do printf 'a\nb\nside\n' > $f; done
git commit -q -am side
git checkout -q main
for f in $files; do printf 'a\nmain\nb\n' > $f; done
git commit -q -am main
git merge -q side; echo "merge: $?"
echo "--- drivers"; sort ../drivers.log
echo "--- files"; for f in $files; do echo "$f: $(tr '\n' ' ' < $f)"; done
git status --porcelain
git subjects -n 2
# The file `core.attributesFile` names is read, and then the one under `$XDG_CONFIG_HOME` is not.
git checkout -q -b more && printf 'a\nmain\nb\nside\nmore\n' > a.lst && git commit -q -am more
git checkout -q main && printf 'first\na\nmain\nb\nside\n' > a.lst && git commit -q -am first
export GIT_CONFIG_COUNT=3 GIT_CONFIG_KEY_2=core.attributesFile GIT_CONFIG_VALUE_2='~/attributes'
git merge -q more; echo "merge: $?"
tail -n 1 ../drivers.log; tr '\n' ' ' < a.lst; echo
