# What `git init` writes into the repository's configuration, read back (forty-third round: nv
# answered nothing, exit 1, for each).
git init -q -b main repo && cd repo
for key in core.bare core.filemode core.repositoryformatversion core.logallrefupdates; do
  git config "$key"; echo "$key: $?"
done
git config --get core.bare
