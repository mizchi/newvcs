# `config --unset` takes a key out of the repository's configuration: exit 0 where it was set
# (however often it was set), 5 where it is not, and the key reads as not set after. Section and
# variable are the same in any case, the name between them only as it is written. A value with a
# pattern, and keys nv does not set, are refused (tools/git-compat-unsupported.txt).
git init -q -b main repo && cd repo
git config --unset user.name; echo "never set: $?"
git config user.name "First Name"
git config user.name "Second Name"
git config --unset user.name; echo "set twice: $?"
git config user.name; echo "read after: $?"
git config --unset user.name; echo "again: $?"
git config --local --unset user.email; echo "local, never set: $?"
git config user.email someone@example.com
git config --local --unset user.email; echo "local: $?"
git config core.hooksPath hooks
git config --unset CORE.HOOKSPATH; echo "core.hooksPath in capitals: $?"
git config core.hooksPath; echo "read after: $?"
git config advice.addIgnoredFile false
git config --unset advice.addignoredfile; echo "advice in small letters: $?"
git config merge.Kept.driver 'true %A'
git config --unset merge.kept.driver; echo "a driver's name in other letters: $?"
git config merge.kept.driver; echo "read in other letters: $?"
git config merge.Kept.driver
git config --unset merge.Kept.driver; echo "the driver: $?"
git config alias.st 'status --porcelain'
git config user.name "Kept Name"
git config --unset alias.st; echo "alias: $?"
git config alias.st; echo "the alias after: $?"
git config user.name
git config --unset --get user.name 2>&1 | head -1
git config --unset --get user.name >/dev/null 2>&1; echo "two actions: $?"
