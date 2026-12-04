# `.gitignore` and `.gitattributes` that are symbolic links are not followed: Git reads neither
# (since 2.32), wherever the link leads, and nv read both: rules from a file outside the
# repository, which nothing is to be read from (twelfth round).
mkdir out && printf 'ignored.log\n' > out/ignore && printf '*.txt eol=crlf\n*.u merge=union\n' > out/attrs
git init -q -b main repo && cd repo
ln -s ../out/ignore .gitignore && ln -s ../out/attrs .gitattributes
mkdir sub && printf 'sub.log\n' > rules && ln -s ../rules sub/.gitignore
printf 'a\r\nb\r\n' > f.txt && echo x > ignored.log && echo y > sub/sub.log && printf '1\n' > l.u
git add -A 2>/dev/null; git status --porcelain
git commit -q -m one 2>/dev/null
git ls-tree -r HEAD | cut -c1-6,53-
git cat-file -p HEAD:f.txt | od -c | head -2
# Lines added to the same place on two branches: merged by union only where the rule is read.
git checkout -q -b side 2>/dev/null && printf '1\nside\n' > l.u && git commit -q -am side 2>/dev/null
git checkout -q main 2>/dev/null && printf '1\nmain\n' > l.u && git commit -q -am main 2>/dev/null
git merge side 2>/dev/null; echo "merge: $?"; cat l.u
git merge --abort 2>/dev/null
# Real files in their place are read as ever.
rm .gitignore .gitattributes && cp ../out/ignore .gitignore && printf '*.u merge=union\n' > .gitattributes
echo z > another.log && echo x2 >> ignored.log
git status --porcelain 2>/dev/null
git merge side 2>/dev/null; echo "merge: $?"
