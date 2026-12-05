# A hint is given where Git gives one, and `advice.addIgnoredFile` set to false leaves it out and
# the refusal in. What a hint says is Git's version's (2.43 says `git config advice.<name> false`,
# later ones `git config set ...` and more lines), so only whether one is given is compared.
nohint() { grep -v '^hint:'; }
hinted() { grep -q '^hint:' && echo "a hint" || echo "no hint"; }
git init -q -b main repo && cd repo
git commit -q --allow-empty -m first
echo kept > .gitignore && touch kept other
git add kept 2>&1 | nohint
git add kept 2>&1 | hinted
git config advice.addIgnoredFile false; echo "config: $?"
git config advice.addIgnoredFile
git config advice.addignoredfile
git config ADVICE.ADDIGNOREDFILE
git add kept 2>&1 | nohint
git add kept 2>&1 | hinted
git add kept >/dev/null 2>&1; echo "add: $?"
git add other 2>&1; echo "add: $?"
git checkout -b - 2>&1 | nohint
git checkout -b - >/dev/null 2>&1; echo "checkout: $?"
git branch - 2>&1 | nohint
git branch - >/dev/null 2>&1; echo "branch: $?"
