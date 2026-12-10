# `reset --hard` writes a file the index let go of (`rm --cached`) that the commit has, by the rules
# as they are: Git checks it out, though what is on disk is the commit's content (fortieth round:
# nv left it as it was, with LF, where Git writes CRLF).
git init -q -b main repo && cd repo
mkdir dir && printf 'x\n' > dir/e.md && printf 'y\n' > dir/f.md
printf 'dir/** text eol=crlf\n' > .gitattributes
git add dir && git commit -q -m one
git rm -q --cached dir/e.md
git reset --hard -q HEAD
od -c dir/e.md
od -c dir/f.md
git status --porcelain
