# A staged file moved with `mv` keeps what Git's index knows of it: Git refreshes the entry under
# its new name, by the file's stat data, or by its content under the rules there as the move
# finds them, and a rule of line endings added after the move does not make it modified. The
# thirtieth round's twin tester found nv read the moved file again under the new rule: `AM`
# where Git said `A`, and `commit -a` stored other bytes (another commit id).
git init -q -b main repo && cd repo
printf 'x\r\ny\r\n' > c.bin && touch -t 200109090146.40 c.bin
mkdir d && printf 'p\r\nq\r\n' > d/f.bin && touch -t 200109090146.40 d/f.bin
git add c.bin d
git mv c.bin B.txt
git mv d e
printf '*.txt eol=crlf\ne/* eol=crlf\n' > .gitattributes
git status --porcelain
git commit -q -a -m one
git rev-parse HEAD
git ls-tree -r HEAD
git status --porcelain
# One edited after it was added is modified under its new name.
printf 'g\r\n' > g && git add g && printf 'g2\r\n' > g && touch -t 200109090146.40 g
git mv g g.txt
git status --porcelain
