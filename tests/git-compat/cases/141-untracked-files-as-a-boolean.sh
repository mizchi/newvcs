# needs Git 2.56
# `status.showUntrackedFiles` is a boolean too to Git 2.46 and later: false (`NO`, `0`, `off`) is
# `no` and true (`1`, `yes`) is `normal`, where Git 2.43 died of each (thirtieth round: nv refused
# them). Anything else but `no`, `normal` and `all` is still an error.
git init -q -b main repo && cd repo
echo hi > a && git add a && echo new > b
for value in NO 0 off false true 1 yes normal no Normal; do
  GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=status.showUntrackedFiles GIT_CONFIG_VALUE_0=$value git status --short
  echo "$value: $?"
done
