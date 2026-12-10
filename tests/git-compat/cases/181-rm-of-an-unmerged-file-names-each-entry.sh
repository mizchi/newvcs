# `rm` of a file a merge left unmerged says it once for each entry Git's index has of it: one for
# each side that has the file, and one for the common ancestor (fortieth round: nv said it once).
conflicted() {
  git init -q -b main "$1" && cd "$1"
  printf 'a\nb\nc\n' > k && printf 'x\n' > m && git add -A && git commit -q -m base
  git checkout -q -b side
  printf 'a\nB side\nc\n' > k && git commit -q -a -m side
  git checkout -q main
  printf 'a\nB main\nc\n' > k && git commit -q -a -m main
  git merge -q side
}
(conflicted one
 git status --porcelain
 git rm -r --cached .
 git status --porcelain)
(conflicted two
 git rm k
 git status --porcelain
 git commit -q -m merged
 git log --oneline --name-status -1 | tail -n +2)
