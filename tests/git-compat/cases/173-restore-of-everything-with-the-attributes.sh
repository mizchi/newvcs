# `restore .` that also puts back `.gitattributes` writes the other files by the attributes it
# puts back, not the ones it replaces (thirty-eighth round: a file the replaced rules called clean
# was left with CRLF, and nv's own status then called it modified).
git init -q -b main repo && cd repo
echo '*.bin binary' > .gitattributes && git add .
printf 'z\r\ng\r\n' > b.txt && echo '* text=auto' > .gitattributes && git add b.txt 2>/dev/null
git restore .; echo "rc=$?"
git status --porcelain
od -c b.txt | head -1
git diff --stat
