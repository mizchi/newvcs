# `includeIf` in the user's configuration: a file is included where the repository is at a place
# the condition names (`gitdir:`, `gitdir/i:`, a pattern as Git matches one: `~/` the home, `**/`
# put before one that does not start at the top, `**` after one that ends in a slash), or on a
# branch it names (`onbranch:`). Who a commit is by follows it, where the environment says nothing.
top=$PWD
mkdir -p cfg home/work/one home/work/two other/three
export HOME="$top/home" GIT_CONFIG_GLOBAL="$top/cfg/global"
cat > cfg/global <<EOF
[user]
	name = Everywhere
	email = every@where
[includeIf "gitdir:~/work/"]
	path = work.inc
[includeIf "gitdir/i:**/WORK/Two/.git"]
	path = two.inc
[includeIf "gitdir:three/"]
	path = three.inc
[includeIf "gitdir:$top/nowhere/"]
	path = work.inc
[includeIf "onbranch:feat/"]
	path = feat.inc
[includeIf "onbranch:ma?n"]
	path = main.inc
[includeIf "some:thing nobody defined"]
	path = two.inc
EOF
printf '[user]\n\tname = At Work\n[alias]\n\twho = config user.name\n' > cfg/work.inc
printf '[user]\n\temail = two@work\n' > cfg/two.inc
printf '[user]\n\tname = Three\n' > cfg/three.inc
printf '[user]\n\tname = On A Feature\n' > cfg/feat.inc
printf '[user]\n\temail = on@main\n' > cfg/main.inc
for dir in home/work/one home/work/two other/three; do
  (
    cd $dir && git init -q -b main . && echo "--- $dir"
    git config user.name; git config user.email
    git who 2>/dev/null || echo "no alias here"
    echo 1 > f && git add f
    env -u GIT_AUTHOR_NAME -u GIT_AUTHOR_EMAIL -u GIT_COMMITTER_NAME -u GIT_COMMITTER_EMAIL git commit -q -m one
    git log --format='%an <%ae> / %cn <%ce>'
    git checkout -q -b feat/x && git config user.name && git config user.email
    git checkout -q -b feature && git config user.name
  )
done
