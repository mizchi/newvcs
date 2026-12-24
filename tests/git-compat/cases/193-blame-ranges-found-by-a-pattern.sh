# mizchi/newvcs#60: `blame -L` given several times, by a pattern (`/<pattern>/` on either side,
# from the line after the range before it, or from the top after a `^`) and by a function's name
# (`:<name>`), with what Git says of a pattern that finds nothing or is none.
git init -q -b main repo && cd repo
t=1700000100
tick() { t=$((t + 60)); export GIT_COMMITTER_DATE="$t -0500" GIT_AUTHOR_DATE="$t +0900"; }
printf 'top\nint one(void)\n{\n\treturn 1;\n}\n\nint two(void)\n{\n\treturn 2; /* a/b */\n}\n\nstatic int\nthree(void)\n{\n\treturn 3;\n}\nend \303\251' > f.c
: > empty
printf 'a\0b\nc\nd c\n' > nul
tick; git add -A && git commit -q -m base
export GIT_AUTHOR_NAME="Bo"
sed 's/return 2/return 22/; s/^three/_three/' f.c > g && mv g f.c
tick; git commit -qam 'Bo edits'
# (Read with seven digits of each id: where no line shown is a root commit's, Git 2.43 keeps the
# column for its `^`, as an eighth digit, and later Git does not.)
b() {
  echo "== blame $*"; git blame "$@" > ../out 2>&1; code=$?
  sed 's/^\(\^\{0,1\}[0-9a-f]\{7\}\)[0-9a-f]* /\1 /' ../out; echo "exit $code"
}
b -L 2,3 -L 7,8 f.c
b -L 7,8 -L 2,3 f.c
b -L 2,4 -L 3,6 -L 7,7 f.c
b -L 1 -L 2,3 f.c
b -L 5,6 -L 5,6 f.c
b -L /return/,+1 f.c
b -L /return/,+2 -L /return/,+1 f.c
b -L 6,8 -L /return/ f.c
b -L 6,8 -L ^/return/,+1 f.c
b -L 2,/^}/ f.c
b -L '/two/,/^}/' f.c
b -L ',/two/' f.c
b -L '/a\/b/,+1' f.c
b -L '/two\|three/,+1' f.c
b -L '/t.\{2\}(/,+1' f.c
b -L '/end .$/,+1' f.c
b -L '/END/,+1' f.c
b -L '/end/,/end/' f.c
b -L 17 -L /x/ f.c
b -L '/nothing/' f.c
b -L '3,/nothing/' f.c
b -L '/\(/' f.c
b -L '/open' f.c
b -L '/one/x' f.c
b -L '/one/,3x' f.c
b -L '//,+1' f.c
b -L ':one' f.c
b -L ':two' f.c
b -L ':three' f.c
b -L ':int' f.c
b -L ':int' -L ':int' f.c
b -L ':two' -L ':one' f.c
b -L ':two' -L '^:one' f.c
b -L ':return' f.c
b -L ':end' f.c
b -L ':' f.c
b -L ':one:two' f.c
b -L ':\(' f.c
b -L '/c/,+1' nul
b -L ':c' nul
b -L '/^/' empty
b -L ':a' empty
echo '*.c diff' > .gitattributes
b -L ':one' f.c
b -L /two/,+1 HEAD~1 -- f.c
