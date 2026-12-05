# A name at or below a directory the rules leave out is staged where it is tracked, and the
# directory is said, with exit 1, as Git's walk comes across it before it asks the index; a tracked
# file left out by its own name is staged and nothing said (sixteenth round: nv said nothing).
git init -q -b main repo && cd repo
mkdir -p build/sub && echo a > build/out.o && echo a > build/sub/deep.o && echo a > top.o
git add -A && git commit -q -m one
printf 'build/\n*.o\n' > .gitignore
echo b >> build/out.o && echo b >> build/sub/deep.o && echo b >> top.o
for paths in top.o build/out.o build build/sub/deep.o build/sub "build/out.o top.o" "-A build" .; do
  git add $paths 2> /dev/null; echo "add $paths: $?"
  git status --porcelain
  git reset -q
done
