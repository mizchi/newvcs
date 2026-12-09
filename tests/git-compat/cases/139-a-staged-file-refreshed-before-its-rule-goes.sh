# A staged file whose times changed (a `chmod` to the mode it has) and that a `status` or a
# `diff` found as it was staged has its stat data taken anew into Git's index; a rule of line
# endings taken away after that does not make it modified. The thirtieth round's twin tester
# found nv read it again without the rule: `AM` where Git said `A`, and `commit -a` stored the
# file's CRLF where Git committed what was staged (another commit id).
git init -q -b main repo && cd repo
printf '* text=auto\n' > .gitattributes
printf 'a\r\nb\r\n' > f && printf 'c\r\nd\r\n' > g && touch -t 200109090146.40 f g
git add -A
chmod 644 f && git status --porcelain
chmod 644 g && git diff --stat
printf '*.none text\n' > .gitattributes
git status --porcelain
git commit -q -a -m one
git ls-tree -r HEAD
git rev-parse HEAD
