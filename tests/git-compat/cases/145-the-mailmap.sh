# `log` and `show` in Git's default format, and `blame`, show the name and email the mailmap
# gives (`.mailmap` at the top of the working tree, then `mailmap.file`), as Git's `mailmap.c`
# reads it: by the email in any case, then by the name where the map names one of its own; the
# later line for the same email wins. `log.mailmap` false leaves the names as committed, and
# `%an` is the name as committed. The thirtieth round's twin tester found nv read no mailmap.
# (Every line of `f` is blamed with one from the root among them: Git 2.43 and 2.56 print ids
# alike then.)
top=$(pwd)
git init -q -b main repo && cd repo
c() { # <name> <email> <line>: a commit by them
  echo "$3" >> f && git add f
  GIT_AUTHOR_NAME="$1" GIT_AUTHOR_EMAIL="$2" git commit -q -m "by $1"
}
c 'A U Thor' author@example.com a
c 'Some One' Some@Example.com b
c 'Other' other@example.com c
c 'Twin' twin@example.com d
c 'Twin Two' twin@example.com d
c 'Nobody' nobody@example.com e
cat > .mailmap <<'EOF'
# a comment, and lines of each form
Proper Name <author@example.com>
<some.one@example.com> <some@example.com>
First Name <first@example.com> <other@example.com>
Second Name <other@example.com>
  Twin Mapped   <twin@mapped.com> twin two <TWIN@example.com>
Not Read <>
EOF
git log
git show --stat HEAD~2
git blame f
git log --format='%an <%ae>'
GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=log.mailmap GIT_CONFIG_VALUE_0=false git log -1 HEAD~4
printf 'From File <file@example.com> <nobody@example.com>\nOver <author@example.com>\n' > "$top/mm"
GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=mailmap.file GIT_CONFIG_VALUE_0=../mm git log --format=%s -1 && \
  GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=mailmap.file GIT_CONFIG_VALUE_0=../mm git log
GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=mailmap.file GIT_CONFIG_VALUE_0=../mm git blame f
