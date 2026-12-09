# needs Git 2.56
# Where Git 2.56 prints other than Git 2.43, nv prints what 2.56 does (macOS CI's Git; the
# harness passes over this case where the Git here is older).
t() { # <name>: a repository of its own
  cd "$top" && git init -q -b main "$1" && cd "$1" && echo "--- $1"
}
top=$(pwd)
# The score of a rename: a last line with no line feed after it is a span Git counts, as a
# line with one is.
t sim
printf 'line 1 of r\nline 2 of r\nline 3 of r\nline 4 of r\nline 5 of r' > r
printf 'X\nthe same last line, long enough to matter' > x
printf 'line 1 of s\nline 2 of s\nline 3 of s\nline 4 of s\nline 5 of s\n' > s
printf 'a\nb\nc\nd\ne\nf\ng\nh\ni\nj\nk' > u
git add . && git commit -q -m base
git mv r q && printf 'LINE 1 of r\nline 2 of r\nline 3 of r\nline 4 of r\nline 5 of r' > q
git mv x y && printf 'Y\nthe same last line, long enough to matter' > y
git mv s t && printf 'LINE 1 of s\nline 2 of s\nline 3 of s\nline 4 of s\nline 5 of s' > t
git mv u v && printf 'a\nb\nc\nd\ne\nf\ng\nh\ni\nJ\nk' > v
git add . && git commit -q -m moved
echo '== renames'; git diff HEAD~ HEAD | grep -E '^(similarity|rename|deleted|new)'; git show --format= --name-status HEAD
# `blame` keeps a column for a boundary's `^` only where a line shown is from one: a file
# whose lines all came after the root commit is shown with seven digits, one with a line
# from the root commit with eight, and a range of it that leaves that line out with seven.
t blame
t=1700000100
tick() { t=$((t + 60)); export GIT_COMMITTER_DATE="$t -0500" GIT_AUTHOR_DATE="$t +0900"; }
printf 'a\nb\nc\n' > rooted.txt && tick && git add . && git commit -q -m root
printf 'a\nB\nc\n' > rooted.txt && printf '1\n2\n' > later.txt && tick && git add . && git commit -q -m two
printf 'a\nB\nC\n' > rooted.txt && tick && git commit -q -am three
echo '== blame later.txt'; git blame later.txt
echo '== blame rooted.txt'; git blame rooted.txt
echo '== blame -L 2,3 rooted.txt'; git blame -L 2,3 rooted.txt
echo '== blame -L 1,1 rooted.txt'; git blame -L 1,1 rooted.txt
echo '== blame HEAD~1 -- later.txt'; git blame HEAD~1 -- later.txt
# A boundary left blank (`blame.blankBoundary`) has no `^` to keep a column for: its lines and
# the others are as wide as the others' ids (2.43 kept the column; the thirty-first round's case
# 156, as the macOS CI's Git 2.56.1 printed it).
echo '== blame rooted.txt, boundary blank'
GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=blame.blankBoundary GIT_CONFIG_VALUE_0=true git blame rooted.txt
# One line added to a long run of equal lines that goes on past 1,024 bytes of a common tail:
# `blame` puts it where its look stops (case 117 has the `show` of it).
{ echo a; for i in $(seq 1 1500); do echo x; done; echo end; } > v.txt
tick; git add v.txt && git commit -q -m v
{ echo a; for i in $(seq 1 1501); do echo x; done; echo end; } > v.txt
tick; git commit -q -am v2
echo '== blame v'; git blame v.txt | cut -c1-8 | uniq -c
