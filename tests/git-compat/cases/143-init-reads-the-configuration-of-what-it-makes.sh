# `init` reads the configuration of the repository it makes: an `includeIf "gitdir:…"` holds of
# where that repository will be. The thirtieth round's twin tester found nv asked it of the
# directory `init` was run in, and made `master` where Git made the branch the included file named.
top=$(pwd)
export HOME="$top/home" GIT_CONFIG_GLOBAL="$top/home/cfg"
mkdir home
printf '[includeIf "gitdir:~/w/"]\n\tpath = inc.conf\n[includeIf "gitdir:**/x/sub/"]\n\tpath = sub.conf\n' > home/cfg
printf '[init]\n\tdefaultBranch = trunk\n' > home/inc.conf
printf '[init]\n\tdefaultBranch = deep\n' > home/sub.conf
cd "$top/home" && git init -q w && cd w && git branch --show-current
cd "$top/home" && git init -q other && cd other && git branch --show-current
cd "$top" && mkdir x && git init -q x/sub && cd x/sub && git branch --show-current
