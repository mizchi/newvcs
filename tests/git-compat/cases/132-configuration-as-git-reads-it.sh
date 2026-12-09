# Configuration as Git reads it, and what Git cannot read and dies of before it does anything
# (twenty-ninth round): nv read past a bad line and committed, took a key with no value for
# "true", and did not read a key on its section's line, the old `[section.sub]` form, a byte
# order mark, a tab before a subsection, an escape in one, or a value that is not UTF-8. What
# Git 2.56 reads otherwise than 2.43 is in case 134.
t() { # <name>: a repository of its own
  cd "$top" && git init -q -b main "$1" && cd "$1" && echo "--- $1"
}
top=$(pwd)
hide() { sed "s#$top#TOP#g"; }
# A commit with the configuration in a file of the user's, and who made it.
made() { # <config text> <message>
  printf "$1" > "$top/cfg"
  echo "$2" >> f; git add f
  GIT_CONFIG_GLOBAL="$top/cfg" git commit -q -m "$2" > "$top/said" 2>&1
  hide < "$top/said"
  git log -1 --format='%s: %an <%ae>' 2>&1
}
t forms
(
unset GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL
made '[user] name = Inline\n\temail = i@example.com\n' inline
made '[user]name=Glued\nemail=g@example.com\n' glued
made '\357\273\277[user]\n\tname = Marked\n\temail = m@example.com\n' bom
made '[User]\n\tName = Ann  Two \n\temail = "q;r@example.com" # comment\n' blanks
made '[user]\n\tname = "Con\\\n tinued" \\\n  line\n\temail = c@example.com\n' continued
made '[user]\n\tname = \377\376\n\temail = l@example.com\n' latin1
)
# Merge drivers named in each form Git reads, `true` merging cleanly where lines meet.
t drivers
printf 'a\nb\nc\n' > f.m; echo '*.m merge=mf' > .gitattributes; git add .; git commit -q -m base
git switch -q -c side; printf 'a\nSIDE\nc\n' > f.m; git commit -q -a -m side
git switch -q main; printf 'a\nMAIN\nc\n' > f.m; git commit -q -a -m main; git tag m
for header in '[merge\t"mf"]' '[merge "m\\f"]' '[merge.MF]' '[merge "mf"] driver = true\n[x]'; do
  printf "$header\n\tdriver = true\n" > "$top/cfg"
  git reset -q --hard m
  GIT_CONFIG_GLOBAL="$top/cfg" git merge -q --no-edit side >/dev/null 2>&1; echo "merge under $header: $?"
  git status --porcelain; git merge --abort 2>/dev/null
done
# What Git dies of, exit 128 and nothing done.
t refused
echo 1 > f; git add f; git commit -q -m one
tries() { # <config text>
  printf "$1" > "$top/cfg"
  echo x >> f
  GIT_CONFIG_GLOBAL="$top/cfg" git commit -q -a -m two > "$top/said" 2>&1; echo "commit: $?"
  hide < "$top/said"
  git checkout -q f; git log --format=%s
}
tries '[user]\n\tname = bad\\qescape\n'
tries '[user]\n\tname = "unterminated\n'
tries '[user]\n\tna_me = x\n'
tries '[ user ]\n\tname = x\n'
tries '[user]\n\tname # comment\n'
tries '[user]\n\tname\n'
tries '\357\273[user]\n'
tries "[include]\n\tpath\n"
tries "[include]\n\tpath = $top/cfg\n"
printf '[user]\n\tname\n' > "$top/cfg"
GIT_CONFIG_GLOBAL="$top/cfg" git status --short > "$top/said" 2>&1; echo "status: $?"
hide < "$top/said"
GIT_CONFIG_GLOBAL="$top/cfg" git config user.name; echo "config: $?"
for count in x '1 ' -1; do
  GIT_CONFIG_COUNT=$count GIT_CONFIG_KEY_0=user.name GIT_CONFIG_VALUE_0=X git status --short 2>&1; echo "count $count: $?"
done
GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=username GIT_CONFIG_VALUE_0=x git status 2>&1; echo "no section: $?"
GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=a.1b GIT_CONFIG_VALUE_0=x git status 2>&1; echo "invalid: $?"
env -u GIT_CONFIG_VALUE_1 GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=a.b GIT_CONFIG_VALUE_0=x GIT_CONFIG_KEY_1=c.d git status 2>&1; echo "missing value: $?"
GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=include.path GIT_CONFIG_VALUE_0=rel git status 2>&1; echo "relative include: $?"
for p in "user.name=bare" "'user.name'='x'junk" " 'merge.ff'='false'" "'user.name'" "'user.name'="; do
  GIT_CONFIG_PARAMETERS="$p" git log --format=%s 2>&1; echo "parameters $p: $?"
done
GIT_CONFIG_PARAMETERS="'user.name' 'a.b'= 'c.d= e'" git config c.d; echo "parameters read: $?"
git log --format=%s
