# Where the committer's address was given nowhere (no GIT_COMMITTER_EMAIL, user.email or
# committer.email, and no $EMAIL that Git read), Git says who it made the commit as, and how to
# say otherwise: the thirtieth round's twin tester found nv said neither. `advice.implicitIdentity`
# false keeps the advice back, and the advice is the other one where ~/.gitconfig is there.
mkdir home && HOME=$PWD/home && git init -q -b main repo && cd repo
unset GIT_COMMITTER_EMAIL EMAIL XDG_CONFIG_HOME
c() { # <key> <value> <commit options...>
  k=$1 v=$2
  shift 2
  GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=$k GIT_CONFIG_VALUE_0=$v git commit "$@"
  echo "exit $?"
}
c author.email a@example.com --allow-empty -m empty
echo one > f && git add f
c author.email a@example.com -m one
echo two > f
c author.email a@example.com -q -a -m two
c author.email a@example.com --amend -a -m amended
c user.email u@example.com --allow-empty -m given
c committer.email "" --allow-empty -m "given empty"
c author.email "" --allow-empty -m "author empty"
EMAIL=e@example.com c author.email a@example.com --allow-empty -m "EMAIL not read"
EMAIL=e@example.com c author.name A --allow-empty -m "EMAIL read"
GIT_COMMITTER_EMAIL= c author.email a@example.com --allow-empty -m "empty variable"
GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=author.email GIT_CONFIG_VALUE_0=a GIT_CONFIG_KEY_1=advice.implicitIdentity \
  GIT_CONFIG_VALUE_1=no git commit --allow-empty -m quiet
touch "$HOME/.gitconfig"
c author.email a@example.com --allow-empty -m "with a configuration"
rm "$HOME/.gitconfig"
mkdir -p "$HOME/.config/git" && touch "$HOME/.config/git/config"
c author.email a@example.com --allow-empty -m "with another"
rm -r "$HOME/.config"
git log --format='%s: %an <%ae> | %cn <%ce>'
