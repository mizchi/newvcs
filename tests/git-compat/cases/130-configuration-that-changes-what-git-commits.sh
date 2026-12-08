# Configuration that changes what Git commits, or whether it does, that nv did not read
# (twenty-eighth round): each made a commit of another id, or a file of other bytes.
t() { # <name>: a repository of its own
  cd "$top" && git init -q -b main "$1" && cd "$1" && echo "--- $1"
}
top=$(pwd)
# author.* and committer.* say who over user.*, whatever file each is in.
t identity
printf '[user]\n\tname = User Name\n\temail = user@example.com\n[author]\n\tname = Writer\n\temail = writer@example.com\n[committer]\n\tname = Bot\n' > "$top/identity.config"
(
  unset GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL
  export GIT_CONFIG_GLOBAL="$top/identity.config"
  echo 1 > f; git add f; git commit -q -m one; echo "commit $?"
  git log --format='%H %an <%ae> / %cn <%ce>'
  # The environment says over both.
  export GIT_AUTHOR_NAME='From The Environment'
  echo 2 > f; git commit -q -a -m two; echo "commit $?"
  git log -1 --format='%H %an <%ae> / %cn <%ce>'
)
# GIT_CONFIG_PARAMETERS, as `git -c` hands configuration on: both of its forms, a quote in a
# value, and GIT_CONFIG_COUNT said after it.
t parameters
(
  unset GIT_AUTHOR_NAME GIT_AUTHOR_EMAIL GIT_COMMITTER_NAME GIT_COMMITTER_EMAIL
  export GIT_CONFIG_PARAMETERS="'user.name'='Param Name' 'user.email'='param@example.com'"
  echo 1 > f; git add f; git commit -q -m one; echo "commit $?"
  git log -1 --format='%H %an <%ae> %cn <%ce>'
  export GIT_CONFIG_PARAMETERS="'user.name=Old Form' 'user.email'='o'\\''brien@example.com'"
  echo 2 > f; git commit -q -a -m two; echo "commit $?"
  git log -1 --format='%H %an <%ae> %cn <%ce>'
  export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=user.name GIT_CONFIG_VALUE_0='Count Name'
  echo 3 > f; git commit -q -a -m three; echo "commit $?"
  git log -1 --format='%H %an <%ae> %cn <%ce>'
)
# core.fileMode=false given in the environment: a chmod is no change. (In the repository's own
# file `git init` writes it true, which says over the user's.)
t file-mode
echo 1 > f; git add f; git commit -q -m one
chmod +x f
(
  export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.fileMode GIT_CONFIG_VALUE_0=false
  git status --porcelain
  git commit -q -a -m two; echo "commit $?"
  echo 2 > g; chmod +x g; git add g; git commit -q -m three; echo "commit $?"
  git ls-tree HEAD
)
git status --porcelain
# merge.ff: false makes a merge commit where the branch could move forward, only refuses one
# that cannot; what is typed says over it.
t merge-ff
echo 1 > f; git add f; git commit -q -m one
git switch -q -c side; echo 2 > f; git commit -q -a -m two
git switch -q main
(
  export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=merge.ff GIT_CONFIG_VALUE_0=false
  git merge side; echo "merge $?"
  git log --format='%H %P %s' -1
  git reset -q --hard HEAD~1
  git merge --ff-only side; echo "merge --ff-only $?"
  git log --format='%H %s' -1
  git reset -q --hard HEAD~1
  export GIT_CONFIG_VALUE_0=only
  echo 3 > g; git add g; git commit -q -m three
  git merge --no-edit side; echo "merge $?"
  git log --format='%H %s' -1
  git merge --no-edit --no-ff side; echo "merge --no-ff $?"
  git log --format='%H %P %s' -1
)
# core.autocrlf=true writes CRLF for a file `text=auto` says is text, as for one no rule names;
# core.eol=crlf does the same for those the attributes call text, and not for the others.
t autocrlf
printf '* text=auto\n' > .gitattributes; printf 'a\nb\n' > f; git add .; git commit -q -m one
git switch -q -c side; printf 'a\nc\n' > f; git commit -q -a -m two
git switch -q main
(
  export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.autocrlf GIT_CONFIG_VALUE_0=true
  git switch -q side; echo "switch $?"
  od -c f
  git reset -q --hard HEAD~1; echo "reset $?"
  od -c f
  git status --porcelain
)
t eol
printf '*.t text\n' > .gitattributes; printf 'a\n' > f.t; printf 'a\n' > f.o; git add .; git commit -q -m one
git switch -q -c side; printf 'a\nb\n' > f.t; printf 'a\nb\n' > f.o; git commit -q -a -m two
git switch -q main
(
  export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.eol GIT_CONFIG_VALUE_0=crlf
  git switch -q side; echo "switch $?"
  od -c f.t; od -c f.o
  git status --porcelain
)
# commit.cleanup=strip takes out what a comment would be, from -m and -F alike; the modes that
# mean whitespace without an editor are what nv did; a mode that is none is refused.
t cleanup
echo 1 > f; git add f
(
  export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=commit.cleanup GIT_CONFIG_VALUE_0=strip
  git commit -q -m 'subject
# a comment

body  '; echo "commit $?"
  git log -1 --format='%H%n%B'
  printf 'from a file\n#comment\n\n\nmore\n' > ../message
  echo 2 > f; git commit -q -a -F ../message; echo "commit $?"
  git log -1 --format='%H%n%B'
  echo 3 > f; git commit -q -a -m '# only a comment'; echo "commit $?"
  for mode in whitespace default scissors; do
    export GIT_CONFIG_VALUE_0=$mode
    echo $mode > f; git commit -q -a -m "$mode
#kept"; echo "commit $?"
    git log -1 --format='%H%n%B'
  done
  export GIT_CONFIG_VALUE_0=bogus
  echo 4 > f; git commit -q -a -m four; echo "commit $?"
)
git log --format=%s
# pull.ff and pull.rebase say how a pull joins what has parted: only forward refuses, false
# merges as --no-rebase does, without asking how.
cd "$top" && echo "--- pull"
"$REAL_GIT" init -q -b main o && (cd o && echo 1 > f && "$REAL_GIT" add f && "$REAL_GIT" commit -q -m one)
git clone -q o w && cd w
"$REAL_GIT" -C ../o commit -q --allow-empty -m upstream
echo 2 > g; git add g; git commit -q -m mine
git pull -q; echo "pull $?"
GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=pull.ff GIT_CONFIG_VALUE_0=only git pull -q; echo "pull, only forward $?"
GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=pull.ff GIT_CONFIG_VALUE_0=bogus git pull -q; echo "pull, bogus $?"
GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=pull.rebase GIT_CONFIG_VALUE_0=false git pull -q; echo "pull, no rebase $?"
git log --format='%s' -1 | sed "s|$top|TOP|"
git log --format='%p' -1 | wc -w
