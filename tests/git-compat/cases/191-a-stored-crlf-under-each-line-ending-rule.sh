# mizchi/newvcs#59 (A8, seventeenth round): a file stored with CRLF is clean or changed as Git
# says, under each rule of line endings set after it was committed. Its time is set apart from
# what the index has, so that both read it again: left as it was, whether Git reads it again
# turns on whether it was written in the same second as the index (Git compares whole seconds
# by default), and the answer is the clock's, not the rule's (macOS CI said `M` where Linux said
# nothing). `core.autocrlf` is not here: `nv git config` does not set it.
set -f
for rule in "* text=auto" "* text" "* eol=crlf" "* eol=lf"; do
  rm -rf repo; git init -q -b main repo && cd repo || exit 99
  printf 'a\r\nb\r\n' > f.txt && printf 'x\n' > g.txt
  git add . && git commit -q -m one
  printf '%s\n' "$rule" > .gitattributes && git add .gitattributes && git commit -q -m two 2> /dev/null
  touch -t 202001010000 f.txt g.txt
  echo "-- $rule"
  git status --porcelain || exit 1
  git diff --stat || exit 1
  cd ..
done
