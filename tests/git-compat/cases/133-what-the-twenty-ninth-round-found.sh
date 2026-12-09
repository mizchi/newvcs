# What the twenty-ninth round found in `nv git` against Git: what the configuration says of how a
# merge is worded, a tag stripped, a conflicted file written and a status printed, and who
# commits when the configuration or the environment says so in part.
t() { # <name>: a repository of its own
  cd "$top" && git init -q -b main "$1" && cd "$1" && echo "--- $1"
}
top=$(pwd)
# GIT_CONFIG_PARAMETERS, as `git -c` hands configuration on.
with() { cfg=$1; shift; GIT_CONFIG_PARAMETERS="$cfg" "$@"; }
# merge.suppressDest: the branch merged into is named unless it is one the list leaves out
# (main and master when the list is not set; an empty value empties it).
t suppress-dest
echo 1 > f && git add f && git commit -q -m one
git switch -q -c b1 && echo 2 > g && git add g && git commit -q -m two
git switch -q main && echo 3 > h && git add h && git commit -q -m three && git tag base
for list in "'merge.suppressDest'='x'" "'merge.suppressDest'=''" "'merge.suppressDest'='ma*'"; do
  git reset -q --hard base
  with "$list" git merge -q --no-edit b1; echo "merge with $list: $?"
  git log -1 --format='%H %s'
done
git switch -q -c work base
with "'merge.suppressDest'='work'" git merge -q --no-edit b1
git log -1 --format='%H %s'
# The message a stopped merge leaves: its notes behind core.commentChar, and under
# commit.cleanup=scissors behind a scissors line.
t comment-char
printf 'a\nb\nc\n' > f && git add f && git commit -q -m one
git switch -q -c b1 && printf 'a\nB1\nc\n' > f && git commit -q -a -m two
git switch -q main && printf 'a\nMAIN\nc\n' > f && git commit -q -a -m three && git tag m3
for cfg in "'core.commentChar'=';'" "'core.commentChar'=';' 'commit.cleanup'='strip'" "'commit.cleanup'='scissors'"; do
  git reset -q --hard m3
  with "$cfg" git merge b1 >/dev/null 2>&1; echo "merge with $cfg: $?"
  printf 'a\nX\nc\n' > f && git add f
  with "$cfg" git commit -q --no-edit; echo "commit: $?"
  git log -1 --format='%H%n%B'
done
# `tag -a -m` strips what begins with core.commentChar, and keeps what begins with `#`.
t tag-comment-char
echo 1 > f && git add f && git commit -q -m one
with "'core.commentChar'=';'" git tag -a t1 -m 'with # x
# comment
; semi
kept'
git rev-parse t1 && git cat-file -p t1 | tail -n +6
# A file left with both sides in it is written as every checkout of it is: with CRLF where its
# attributes or core.autocrlf say so.
t conflict-crlf
printf '*.txt eol=crlf\n*.t2 text eol=crlf\n' > .gitattributes
for f in q.txt r.t2 s.au; do printf 'a\nb\nc\n' > $f; done
git add . && git commit -q -m base
git switch -q -c b1 && for f in q.txt r.t2 s.au; do printf 'a\nB1\nc\n' > $f; done && git commit -q -a -m b1
git switch -q main && for f in q.txt r.t2 s.au; do printf 'a\nMAIN\nc\n' > $f; done && git commit -q -a -m main
git merge -q -m m b1 >/dev/null 2>&1; echo "merge: $?"
od -c q.txt; od -c r.t2
git merge --abort
with "'core.autocrlf'='true'" git merge -q -m m b1 >/dev/null 2>&1; echo "merge with core.autocrlf: $?"
od -c s.au
# A merge driver set without a value is what Git dies of when it first merges a content, with
# nothing of the merge written.
t driver-without-value
printf '*.m merge=mf\n' > .gitattributes && printf 'a\nb\n' > f.m && git add . && git commit -q -m base
git switch -q -c b1 && printf 'a\nB\n' > f.m && git commit -q -a -m side
git switch -q main && printf 'a\nM\n' > f.m && git commit -q -a -m mine
with "'merge.mf.driver'" git merge -q --no-edit b1 >/dev/null 2>&1; echo "merge with merge.mf.driver: $?"
git status --porcelain; git log -1 --format=%s
# Who commits: author.* and committer.* are configured identity, so Git makes up no name for the
# other side (an empty one is refused, an empty address taken); the author is asked of first.
t identity
echo 1 > f && git add f && git commit -q -m one
echo 2 > f && git add f
(unset GIT_COMMITTER_NAME; with "'author.name'='Pat'" git commit -q -m two 2>/dev/null; echo "author.name, no committer name: $?")
(unset GIT_COMMITTER_EMAIL; with "'author.email'='p@x'" git commit -q -m three; echo "author.email, no committer email: $?")
git log -1 --format='%H %an <%ae> | %cn <%ce>'
(unset GIT_COMMITTER_NAME; with "'author.name'='Pat'" git tag -a t1 -m tagmsg 2>/dev/null; echo "tag -a: $?")
git tag
GIT_AUTHOR_NAME= GIT_COMMITTER_NAME= git commit -q --allow-empty -m x 2>&1; echo "both names empty: $?"
# A name in the environment that is not UTF-8 is taken as Latin-1, as Git takes it.
GIT_AUTHOR_NAME=$(printf 'caf\351') git commit -q --allow-empty -m latin 2>/dev/null; echo "Latin-1 author: $?"
git log -1 --format='%H %an'
# GIT_CEILING_DIRECTORIES: no repository is looked for at or above a ceiling.
t ceiling
mkdir -p sub/deeper && echo 1 > f && git add f && git commit -q -m one
cd sub/deeper
GIT_CEILING_DIRECTORIES="$top/ceiling" git status --porcelain 2>/dev/null; echo "ceiling at the top: $?"
GIT_CEILING_DIRECTORIES="$top/ceiling/sub" git status --porcelain 2>/dev/null; echo "ceiling below it: $?"
GIT_CEILING_DIRECTORIES="$top/elsewhere:$top" git status --porcelain 2>/dev/null; echo "ceiling above it: $?"
cd "$top/ceiling"
# What the configuration says of how status and patches are printed.
t printed
printf '1\n' > f && printf '1\n' > h && git add f h && git commit -q -m one
printf '2\n' > f && printf 'n\n' > "$(printf '\303\274.txt')" && git add . && rm h && echo u > u && mkdir d && echo x > d/x
git reset -q -- d u 2>/dev/null
for cfg in "'status.short'='true'" "'status.short' 'status.branch'" "'status.branch'='true'" "'status.showUntrackedFiles'='no'" \
  "'advice.statusHints'='false'" "'status.showUntrackedFiles'='no' 'advice.statusHints'='false'" "'core.quotePath'='false'"; do
  echo "status with $cfg"; with "$cfg" git status
  echo "status --porcelain with $cfg"; with "$cfg" git status --porcelain
done
with "'core.quotePath'='false'" git diff --cached --name-only
with "'diff.noprefix'='true'" git diff
with "'diff.noprefix'='true'" git log -p -1
git add -A && git reset -q --hard && git clean -q -f -d 2>/dev/null
with "'status.showUntrackedFiles'='no'" git status
with "'advice.statusHints'='false'" git status
echo u > u
with "'advice.statusHints'='false'" git status
with "'advice.statusHints'='false'" git commit -q -m x; echo "commit with nothing staged: $?"
with "'status.showUntrackedFiles'='no'" git commit -q -m x; echo "commit with untracked not listed: $?"
# `--no-pager` and `-P`, before or after `-C`: nothing is paged anyway.
git --no-pager log -1 --format=%s; echo "--no-pager: $?"
git -C . -P status --porcelain; echo "-P: $?"
