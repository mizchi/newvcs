# Dates in the form mail writes them (RFC 2822), from the environment, as Git takes them
# (mizchi/newvcs#15: they were not read).
git init -q -b main repo && cd repo
n=0
for env in "GIT_AUTHOR_DATE=Thu, 07 Apr 2005 22:13:13 +0200" "GIT_AUTHOR_DATE=07 Apr 2005 22:13:13 +0200" \
  "GIT_AUTHOR_DATE=Thu, 7 Apr 2005 22:13:13 -0700" "GIT_AUTHOR_DATE=Thu, 07 Apr 2005 22:13:13 GMT" \
  "GIT_AUTHOR_DATE=Thu,07 Apr 2005 22:13:13 +0200" "GIT_AUTHOR_DATE=Thursday, 07 April 2005 22:13:13 +0200" \
  "GIT_AUTHOR_DATE=07 apr 2005 22:13:13 +02:00" "GIT_AUTHOR_DATE=07 Apr 2005 22:13:13 UTC" \
  "GIT_AUTHOR_DATE=07 Apr 2005 22:13:13 Z" "GIT_AUTHOR_DATE=07 Apr 99 22:13:13 +0200" \
  "GIT_AUTHOR_DATE=01 Jan 1970 00:00:00 +0000" "GIT_AUTHOR_DATE=31 Dec 2099 23:59:59 +0000" \
  "GIT_AUTHOR_DATE=Thu, 07 Apr 1969 22:13:13 +0200" "GIT_AUTHOR_DATE=07 Apr 2105 22:13:13 +0200"; do
  n=$((n + 1)); echo $n >> e.txt && git add e.txt
  env "$env" git commit -qm "c$n" 2>/dev/null; echo "$env: exit $?"
  git rev-parse HEAD; git cat-file -p HEAD | grep -E '^(author|committer) '
done
echo "--- with no zone, this machine's"
echo more >> e.txt && git add e.txt
GIT_AUTHOR_DATE="Thu, 07 Apr 2005 22:13:13" git commit -qm "no zone"; echo "exit $?"
git cat-file -p HEAD | grep -E '^author '
