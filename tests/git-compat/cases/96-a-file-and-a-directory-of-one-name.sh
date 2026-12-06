# The index holds a name as a file or as a directory, never both: what is staged at a path takes
# the place of a file at one of its directories, and of every file below it (sixteenth round: a
# tracked file `b` that became a directory kept its entry beside `b/c` moved under it, and the
# next `add -A` and commit lost `b/c`; a directory `b` that became a file, added by a pattern,
# kept `b/x`, and the commit after had the empty tree).
t() { # <name> <setup> <then>
  git init -q -b main "$1" && cd "$1"
  eval "$2"
  echo "--- $1"
  eval "$3"
  git status --porcelain
  git commit -q -m two; git add -A; git commit -q -m three
  git log --format='%T %s' -1; git ls-tree -r --name-only HEAD; git status --porcelain
  git switch -q -c other HEAD~2 && git switch -q main && ls -F
  cd ..
}
file_then_dir='echo b > b; echo c > c; echo y > y; git add .; git commit -q -m one; rm b; mkdir b; echo x > b/x'
dir_then_file='mkdir b; echo x > b/x; echo y > y; git add .; git commit -q -m one; rm -r b; echo file > b'
t mv-into "$file_then_dir" 'git mv c b'
t add-below "$file_then_dir" 'git add b/x'
t add-pattern-below "$file_then_dir" "git add 'b/?'"
t add-question "$dir_then_file" "git add '?'"
t add-class "$dir_then_file" "git add '[b]'"
t add-dashes "$dir_then_file" "git add -- '?'"
t add-plain "$dir_then_file" 'git add b'
t add-star "$dir_then_file" "git add '*'"
t add-glob 'mkdir b.txt; echo x > b.txt/x; git add .; git commit -q -m one; rm -r b.txt; echo f > b.txt' "git add '*.txt'"
