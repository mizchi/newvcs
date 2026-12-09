# The attribute `crlf` is Git's older spelling of `text`: `crlf` is `text`, `-crlf` is `-text`,
# `crlf=input` is `eol=lf`, and `text` (or `-text`) said of a file is asked before it. The
# thirtieth round's twin tester found nv passed it over, storing other bytes (another commit id).
git init -q -b main repo && cd repo
printf '*.txt crlf\n*.in crlf=input\n*.au crlf=auto\nboth.txt -text\nlf.txt eol=crlf\n' > .gitattributes
for f in x.txt y.in z.au both.txt lf.txt; do printf 'a\r\nb\r\n' > $f; done
git add -A && git commit -q -m one
for f in x.txt y.in z.au both.txt lf.txt; do echo $f; git cat-file -p HEAD:$f | od -c; done
git ls-tree -r HEAD
git rev-parse HEAD
rm x.txt lf.txt && git checkout -- x.txt lf.txt && od -c x.txt lf.txt | head -3
# `-crlf` under `core.autocrlf=true` is binary: kept as it is.
printf '*.bat -crlf\n' > .gitattributes
printf 'a\r\nb\r\n' > run.bat
GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.autocrlf GIT_CONFIG_VALUE_0=true git add -A && git commit -q -m two
git ls-tree -r HEAD run.bat
git rev-parse HEAD
# `text=input` (or `crlf=input`) with `eol=crlf` is written out with CRLF: `eol` decides.
printf '*.ti text=input eol=crlf\n*.ci crlf=input eol=crlf\n' > .gitattributes
printf 'a\nb\n' > a.ti && printf 'a\nb\n' > a.ci
git add -A && git commit -q -m three
rm a.ti a.ci && git checkout -- a.ti a.ci && od -c a.ti a.ci
