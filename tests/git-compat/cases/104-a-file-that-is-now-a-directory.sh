# A tracked file that is now a directory: what is in the directory is not listed as untracked
# while the index has a file of its name, staged or not; and `rm` of it stops at the directory, as
# Git's does, with the index as it was (sixteenth round: `?? b.txt/` was listed where the file had
# staged changes, and `rm -rf` took the file out of the index).
git init -q -b main repo && cd repo
echo a > b.txt && git add b.txt && git commit -q -m one
rm b.txt && mkdir b.txt && echo x > b.txt/x
git status --porcelain
rm -r b.txt && echo b > b.txt && git add b.txt && rm b.txt && mkdir b.txt && echo x > b.txt/x
git status --porcelain
git status
rm -r b.txt && git reset -q --hard
echo a > b && echo c > c && git add b c && git commit -q -m two && rm b && mkdir b && echo x > b/x
git rm -rf b 2> /dev/null; echo "rm: $?"
git status --porcelain
git rm -q -r b c 2> /dev/null; echo "rm: $?"
git status --porcelain
