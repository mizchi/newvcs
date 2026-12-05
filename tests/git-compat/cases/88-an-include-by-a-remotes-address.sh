# `includeIf "hasconfig:remote.*.url:<pattern>"`: a file is included where any remote's address,
# set anywhere in the configuration (the environment, the user's file, a file it includes, the
# system's), matches the pattern as Git matches a path: `*` within a part, `**` across them.
top=$PWD
mkdir -p home
export HOME="$top/home" GIT_CONFIG_GLOBAL="$top/global" GIT_CONFIG_SYSTEM="$top/system"
cat > global <<CFG
[user]
	name = Anyone
	email = any@where
[includeIf "hasconfig:remote.*.url:https://example.com/work/**"]
	path = work.inc
[includeIf "hasconfig:remote.*.url:*://example.com/*"]
	path = shallow.inc
[includeIf "hasconfig:remote.*.url:git@example.org:team/*"]
	path = team.inc
[includeIf "hasconfig:remote.*.url"]
	path = never.inc
[includeIf "hasconfig:remote.*.url:**/cloned-from"]
	path = cloned.inc
[include]
	path = remotes.inc
CFG
printf '[user]\n\temail = me@work\n' > work.inc
printf '[user]\n\tname = Shallow\n' > shallow.inc
printf '[user]\n\tname = On The Team\n' > team.inc
printf '[user]\n\tname = Never\n' > never.inc
printf '[user]\n\tname = From The Clone\n' > cloned.inc
: > remotes.inc
: > system
git init -q -b main repo && cd repo
echo 1 > f && git add f
who() {
  echo "--- $1"
  git config user.name; git config user.email
  env -u GIT_AUTHOR_NAME -u GIT_AUTHOR_EMAIL -u GIT_COMMITTER_NAME -u GIT_COMMITTER_EMAIL git commit -q --allow-empty -m "$1"
  git log -1 --format='%an <%ae>'
}
who "no remote"
export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=remote.origin.url GIT_CONFIG_VALUE_0=https://example.com/work/deep/proj.git
who "a remote of the environment"
export GIT_CONFIG_VALUE_0=https://example.com/play.git
who "one part deep"
export GIT_CONFIG_VALUE_0=https://example.com/play/deeper.git
who "two parts deep"
unset GIT_CONFIG_COUNT GIT_CONFIG_KEY_0 GIT_CONFIG_VALUE_0
printf '[remote "up"]\n\turl = git@example.org:team/x.git\n' > ../remotes.inc
who "a remote of an included file"
: > ../remotes.inc
printf '[remote "sys"]\n\turl = https://example.com/work/a\n' > ../system
who "a remote of the system's file"
printf '[remote\t"tab"]\n\turl = https://example.com/work/b\n' > ../system
who "a remote whose section a tab sets apart"
printf '[includeIf "hasconfig:something:else"]\n\tpath = other.inc\n' > ../system
printf '[remote "other"]\n\turl = https://example.com/work/c\n' > ../other.inc
who "a remote of a file an unknown condition would include"
: > ../system
