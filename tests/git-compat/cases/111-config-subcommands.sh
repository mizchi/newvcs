# The forms of `config` a Git later than 2.43 names in its hints: `config set <key> <value>`,
# `config get <key>` and `config unset <key>`, as `config <key> <value>`, `config <key>` and
# `config --unset <key>` are: exit 1 where `get` finds nothing, 5 where `unset` does. Where the
# real Git is one that does not speak them (2.43, which takes `set` for a key), there is nothing
# to compare, and the case says only that.
if ! "$REAL_GIT" -c probe.key=x config get probe.key >/dev/null 2>&1; then
  echo "this Git does not speak config set"
  exit 0
fi
git init -q -b main repo && cd repo
git config get user.name; echo "never set: $?"
git config set user.name "First Name"; echo "set: $?"
git config get user.name; echo "get: $?"
git config set user.name "Second Name"
git config user.name
git config set --local user.email someone@example.com; echo "set, local: $?"
git config get --local user.email
git config set alias.st 'status --porcelain'
git config get alias.st
git config unset alias.st; echo "unset: $?"
git config get alias.st; echo "get after: $?"
git config unset alias.st; echo "unset again: $?"
git config unset --local user.email; echo "unset, local: $?"
git config get user.email; echo "get after: $?"
