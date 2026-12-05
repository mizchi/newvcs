# The hints Git 2.43 prints, and the setting that turns one off: a hint names a command that
# works, and `advice.addIgnoredFile` set to false leaves the hint out and the refusal in.
git init -q -b main repo && cd repo
git commit -q --allow-empty -m first
echo kept > .gitignore && touch kept other
git add kept 2>&1; echo "add: $?"
git config advice.addIgnoredFile false; echo "config: $?"
git config advice.addIgnoredFile
git add kept 2>&1; echo "add: $?"
git add other 2>&1; echo "add: $?"
git checkout -b - 2>&1; echo "checkout: $?"
git branch - 2>&1; echo "branch: $?"
