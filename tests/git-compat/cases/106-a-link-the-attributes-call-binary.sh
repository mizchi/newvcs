# A link is shown by its target, whatever the attributes say of its name: `binary` is about the
# bytes of a file, and a link's change is a line (PR 46's review: "Binary files ... differ" for a
# link whose target changed). Where a link becomes a file, the file's half is binary.
git init -q -b main repo && cd repo
printf '*.bin binary\n' > .gitattributes
ln -s old l.bin && ln -s old m.bin
git add -A && git commit -q -m one
rm l.bin && ln -s new l.bin
git diff
git diff --stat
rm m.bin && printf 'bytes\n' > m.bin
git diff
git add -A && git commit -q -m two
git show --format=%s HEAD
git show --stat --format=%s HEAD
