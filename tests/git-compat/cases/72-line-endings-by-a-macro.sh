# Line endings asked for by way of a macro (`[attr]win text eol=crlf`), which nv read for `merge`
# alone (thirteenth round): what is stored and what comes back, as Git has them. A macro is
# defined at the top only; an attribute is filled once, by the line of highest priority that
# names it, and a macro that is taken off there fills nothing below.
git init -q -b main repo && cd repo
printf '[attr]win text eol=crlf\n[attr]raw -text\n[attr]nest win\n*.bat win\n*.dat raw\n*.n nest\nkeep.bat -win\nlate.bat !win\n*.mix win -text\n*.mix2 -text win\n*.e eol=crlf\nx.e eol=bogus\n*.b2 text\nx.b2 binary\n' > .gitattributes
mkdir sub && printf '[attr]win -text\n*.cmd win\n' > sub/.gitattributes
for f in a.bat keep.bat late.bat a.dat a.n a.mix a.mix2 a.e x.e a.b2 x.b2 sub/a.cmd sub/b.bat; do printf 'one\r\ntwo\r\n' > $f; done
printf 'one\ntwo\n' > lf.bat
git add -A 2>/dev/null && git commit -q -m "by macros"
echo "--- what is stored"; git ls-tree -r HEAD | cut -c8-
echo "--- clean after commit"; git status --porcelain
rm -f *.bat *.dat *.n *.mix *.mix2 *.e *.b2 sub/a.cmd sub/b.bat
git restore . 2>/dev/null
echo "--- what comes back"
for f in a.bat lf.bat keep.bat late.bat a.dat a.n a.mix a.mix2 a.e x.e a.b2 x.b2 sub/a.cmd sub/b.bat; do printf '%s: ' "$f"; od -c "$f" | head -1 | tr -s ' '; done
echo "--- clean after restore"; git status --porcelain
