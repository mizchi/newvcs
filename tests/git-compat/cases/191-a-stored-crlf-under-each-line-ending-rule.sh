# mizchi/newvcs#59 (A8, seventeenth round): a file stored with CRLF is clean or changed as Git
# says, under each way of asking for line endings to be converted, set after it was committed.
set -f
for how in "config core.autocrlf true" "config core.autocrlf input" "attr * text=auto" "attr * text" "attr * eol=crlf" "attr * eol=lf"; do
  rm -rf repo; git init -q -b main repo && cd repo || exit 99
  printf 'a\r\nb\r\n' > f.txt && printf 'x\n' > g.txt
  git add . && git commit -q -m one
  set -- $how
  if [ "$1" = config ]; then git config "$2" "$3"; else printf '%s %s\n' "$2" "$3" > .gitattributes && git add .gitattributes && git commit -q -m two 2> /dev/null; fi
  echo "-- $how"
  git status --porcelain || exit 1
  git diff --stat || exit 1
  cd ..
done
