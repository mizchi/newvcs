# A file gone on both sides of a merge, where Git finds no conflict in it: both moved it to the
# same name, one copied it and the other removed it, or one put something else at a new name that
# is no move of it. (Where one side moved it and the other removed it or moved it elsewhere, Git
# stops with a conflict nv does not keep, and nv refuses the merge: see tests/git_compat.rs.)
t() { # <name> <ours> <theirs>
  git init -q -b main "$1" && cd "$1"
  printf 'one\ntwo\nthree\nfour\n' > x && echo keep > k && git add -A && git commit -q -m base
  git branch other
  eval "$2"; git add -A && git commit -q -m ours
  git checkout -q other; eval "$3"; git add -A && git commit -q -m theirs
  git checkout -q main
  echo "--- $1"
  git merge -m merged other; echo "merge: $?"
  git status --porcelain; ls; git rev-parse HEAD
  cd ..
}
t same-move 'mv x y' 'mv x y; echo q > q'
t copied 'cp x y' 'rm x'
t no-move 'mv x y; printf "a\nb\nc\nd\ne\n" > y' 'rm x'
t both-removed 'rm x; echo o > o' 'rm x'
