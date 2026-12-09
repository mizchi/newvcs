# needs Git 2.56
# Configuration that Git 2.56 reads otherwise than Git 2.43 (case 132 holds what both read
# alike): a blank inside a value is kept as it is, a tab too (2.45); a comment string may be
# more than one character, and `core.commentString` is another name for it (2.45); the key of
# a parameter of the older form is taken with its blanks (2.52), and so is no key.
t() { # <name>: a repository of its own
  cd "$top" && git init -q -b main "$1" && cd "$1" && echo "--- $1"
}
top=$(pwd)
hide() { sed "s#$top#TOP#g"; }
t blanks
(
unset GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL
printf '[User]\n\tName = Ann\tTab  Two \n\temail = "q;r@example.com" # comment\n' > "$top/cfg"
echo 1 > f && git add f
GIT_CONFIG_GLOBAL="$top/cfg" git commit -q -m blanks; echo "commit: $?"
git log -1 --format='%s: %an <%ae>'
)
t comment-string
echo 1 > f && git add f && git commit -q -m one
tries() { # <config text>
  printf "$1" > "$top/cfg"
  echo x >> f
  GIT_CONFIG_GLOBAL="$top/cfg" git commit -q -a -m two > "$top/said" 2>&1; echo "commit: $?"
  hide < "$top/said"
  git log --format=%s; git reset -q --hard HEAD~0
}
tries '[core]\n\tcommentChar = ab\n'
tries '[core]\n\tcommentString = ";;"\n'
# What `tag -a -m` strips, and the notes a stopped merge leaves, by a comment string.
git tag -m 'with # x
;; comment
; kept' -a t1 2>/dev/null; echo "tag without the string: $?"
GIT_CONFIG_PARAMETERS="'core.commentString'=';;'" git tag -a t2 -m 'with # x
;; comment
; kept'; echo "tag: $?"
git cat-file -p t2 | tail -n +6
printf 'a\nb\nc\n' > m && git add m && git commit -q -m base
git switch -q -c side && printf 'a\nSIDE\nc\n' > m && git commit -q -a -m side
git switch -q main && printf 'a\nMAIN\nc\n' > m && git commit -q -a -m main
GIT_CONFIG_PARAMETERS="'core.commentChar'='//'" git merge side >/dev/null 2>&1; echo "merge: $?"
printf 'a\nX\nc\n' > m && git add m
GIT_CONFIG_PARAMETERS="'core.commentChar'='//'" git commit -q --no-edit; echo "commit: $?"
git log -1 --format=%B
GIT_CONFIG_PARAMETERS="'user.name' 'a.b'= ' c.d = e'" git config c.d; echo "parameters read: $?"
git log -1 --format=%s
