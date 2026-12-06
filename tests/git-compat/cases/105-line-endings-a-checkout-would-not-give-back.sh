# Git warns, as it reads a file to store it or to compare it, where the line endings stored would
# not come back as they are: CRLF made LF, or LF a checkout makes CRLF (sixteenth round: nv said
# nothing). The warnings are on its errors, shown here.
git init -q -b main repo && cd repo
printf '*.txt text\n*.bat eol=crlf\n*.auto text=auto\n*.bin -text\n' > .gitattributes
printf 'a\r\nb\r\n' > crlf.txt && printf 'a\nb\n' > lf.txt && printf 'a\nb\n' > lf.bat && printf 'a\r\nb\r\n' > crlf.bat
printf 'a\r\nb\n' > mixed.txt && printf 'a\r\nb\r\n' > crlf.auto && printf 'a\r\n' > crlf.bin && printf 'a\r\n' > plain
git add . 2>&1
git commit -q -m one
printf 'c\r\n' >> lf.txt && printf 'c\n' >> crlf.bat
git diff --stat 2>&1
git commit -q -a -m two 2> /dev/null
git status --porcelain
